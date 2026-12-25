//! String escaping through mysqli and PDO, end to end: escape.php run by p8
//! against a server on this machine that speaks just enough of MySQL's
//! protocol, and what that server was sent. It must be what PHP 8.6.1
//! (x86-64, mysqli and pdo_mysql on mysqlnd) printed and sent.
//!
//! To record the .out files again, run the test with P8_ESCAPE_RECORD set
//! to a real PHP's path: it runs that and writes them.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

const NO_BACKSLASH_ESCAPES: u16 = 0x200;

fn send(s: &mut TcpStream, seq: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut p = (payload.len() as u32).to_le_bytes()[..3].to_vec();
    p.push(seq);
    p.extend_from_slice(payload);
    s.write_all(&p)
}

fn recv(s: &mut TcpStream) -> Option<Vec<u8>> {
    let mut h = [0u8; 4];
    s.read_exact(&mut h).ok()?;
    let mut p = vec![0; u32::from_le_bytes([h[0], h[1], h[2], 0]) as usize];
    s.read_exact(&mut p).ok()?;
    Some(p)
}

/// One connection: any login is let in, and every command answered with an
/// OK whose status has the SQL mode, as the last SET left it (`status`
/// before any). Each COM_QUERY goes to `sent`.
fn serve(mut s: TcpStream, mut status: u16, sent: &Mutex<Vec<Vec<u8>>>) -> std::io::Result<()> {
    let mut g = b"\x0a8.4.0\0\x07\0\0\0abcdefgh\0".to_vec();
    // Every capability but TLS and compression.
    g.extend_from_slice(&(!0x0820u16).to_le_bytes());
    g.push(45);
    g.extend_from_slice(&status.to_le_bytes());
    g.extend_from_slice(&0x000fu16.to_le_bytes());
    g.push(21);
    g.extend_from_slice(&[0; 10]);
    g.extend_from_slice(b"ijklmnopqrst\0mysql_native_password\0");
    let ok = |status: u16| [&[0, 0, 0][..], &status.to_le_bytes(), &[0, 0]].concat();
    send(&mut s, 0, &g)?;
    let Some(_login) = recv(&mut s) else { return Ok(()) };
    send(&mut s, 2, &ok(status))?;
    while let Some(command) = recv(&mut s) {
        match command.split_first() {
            Some((0x01, _)) | None => break,
            Some((0x03, sql)) => {
                match sql {
                    b"SET sql_mode='NO_BACKSLASH_ESCAPES'" => status |= NO_BACKSLASH_ESCAPES,
                    b"SET sql_mode=''" => status &= !NO_BACKSLASH_ESCAPES,
                    _ => {}
                }
                sent.lock().expect("sent").push(sql.to_vec());
            }
            Some(_) => {}
        }
        send(&mut s, 1, &ok(status))?;
    }
    Ok(())
}

/// What `engine` prints for escape.php against a server whose connections
/// start with `status`, then the queries that server was sent, in hex.
fn run(engine: &str, status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("its address").port();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&sent);
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let _ = serve(s, status, &log);
        }
    });
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mysqlnd_escape/escape.php");
    let out = Command::new(engine).arg(script).arg(port.to_string()).output().expect("run the engine");
    assert!(out.status.success(), "{}: {}{}", out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let mut got = String::from_utf8(out.stdout).expect("text");
    for sql in sent.lock().expect("sent").iter() {
        got.push_str("sent ");
        for b in sql {
            got.push_str(&format!("{b:02x}"));
        }
        got.push('\n');
    }
    got
}

fn check(name: &str, status: u16) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mysqlnd_escape").join(name);
    if let Ok(php) = std::env::var("P8_ESCAPE_RECORD") {
        std::fs::write(&file, run(&php, status)).expect("write the expected output");
        return;
    }
    let want = std::fs::read_to_string(&file).expect("expected output");
    let got = run(env!("CARGO_BIN_EXE_p8"), status);
    for (i, (g, w)) in got.lines().zip(want.lines()).enumerate() {
        assert_eq!(g, w, "{name}, line {}", i + 1);
    }
    assert_eq!(got.lines().count(), want.lines().count(), "{name}: lines");
}

/// The mode off when the connection starts, then turned on and off again.
#[test]
fn escapes_as_php_does() {
    check("escape.out", 2);
}

/// The mode on from the connection's start.
#[test]
fn escapes_as_php_does_in_a_mode_set_from_the_start() {
    check("mode_from_the_start.out", 2 | NO_BACKSLASH_ESCAPES);
}
