//! Lengths, counts and widths a script gives a builtin, too big to be had:
//! the request ends as PHP 8.6.1 ends it, and p8's process never does
//! (Rust's own answer to a refused allocation is an abort).

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// `code` as an expression, run by the CLI with `memory_limit`, after a
/// shutdown function that prints `[shutdown]`.
fn run(name: &str, code: &str, memory_limit: &str) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("p8_sizes");
    std::fs::create_dir_all(&dir).expect("test dir");
    let file = dir.join(format!("{name}_{memory_limit}.php"));
    let script = format!("<?php register_shutdown_function(function () {{ echo ' [shutdown]'; }});\ntry {{ echo json_encode({code}); }} catch (Throwable $e) {{ echo get_class($e), ': ', $e->getMessage(); }}\n");
    std::fs::write(&file, script).expect("the script");
    let limit = format!("memory_limit={memory_limit}");
    Command::new(env!("CARGO_BIN_EXE_p8")).args(["-d", &limit]).arg(&file).stdin(Stdio::null()).output().expect("run p8")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const ALLOWED: &str = "Allowed memory size of 134217728 bytes exhausted (tried to allocate ";

/// PHP's fatal error, with the size it says it tried (its shutdown
/// functions run, its status is 255); an empty size is one that depends on
/// how each engine grows a buffer.
#[test]
fn a_size_past_the_memory_limit_is_phps_fatal_error() {
    let cases = [
        ("str_repeat", "str_repeat('ab', 1 << 40)", "2199023259648"),
        ("str_pad", "str_pad('a', 1 << 40)", "1099511631872"),
        ("str_pad_max", "str_pad('a', PHP_INT_MAX)", "9223372036854779904"),
        ("str_pad_both", "str_pad(str_repeat('x', 1 << 25), 1 << 40, 'ab', STR_PAD_BOTH)", "1099511631872"),
        ("array_fill", "array_fill(0, 1 << 30, 0)", "17179873280"),
        ("array_pad", "array_pad([1], 1 << 30, 0)", "17179873280"),
        ("implode", "implode(str_repeat('x', 1 << 20), array_fill(0, 200000, ''))", "209714155520"),
        ("chunk_split", "chunk_split(str_repeat('x', 1 << 20), 1, str_repeat('x', 1 << 20))", "1099512680448"),
        ("wordwrap", "wordwrap(str_repeat('x', 1 << 20), 1, str_repeat('x', 1 << 20), true)", "1099513729024"),
        ("str_replace", "str_replace('x', str_repeat('y', 1 << 20), str_repeat('x', 1 << 20))", "1099511631872"),
        ("strtr", "strtr(str_repeat('x', 1 << 20), ['x' => str_repeat('y', 1 << 20)])", "1099511631872"),
        ("preg_replace", "preg_replace('/x/', str_repeat('y', 1 << 20), str_repeat('x', 1 << 20))", ""),
        ("fread", "fread(fopen(__FILE__, 'r'), 1 << 40)", "1099511631872"),
        ("fread_max", "fread(fopen(__FILE__, 'r'), PHP_INT_MAX)", "9223372036854779904"),
        ("ftruncate", "ftruncate(fopen('php://memory', 'w+'), 1 << 40)", "1099511631872"),
        ("fwrite", "(function () { $f = fopen('php://memory', 'w+'); fseek($f, 1 << 40); return fwrite($f, 'x'); })()", "1099511631872"),
        ("device", "file_get_contents('/dev/zero')", ""),
        ("fixed", "new SplFixedArray(1 << 40)", "17592186044416"),
        ("fixed_set", "(new SplFixedArray(1))->setSize(1 << 40)", "17592186044416"),
        ("fixed_from", "SplFixedArray::fromArray([1 << 40 => 1])", "17592186048512"),
    ];
    for (name, code, tried) in cases {
        let out = run(name, code, "128M");
        let got = text(&out.stdout);
        assert!(got.starts_with(&format!("\nFatal error: {ALLOWED}{tried}")) && got.ends_with(" [shutdown]"), "{name}: {got}{}", text(&out.stderr));
        assert!(tried.is_empty() || got.contains(&format!("{ALLOWED}{tried} bytes)")), "{name}: {got}");
        assert_eq!(out.status.code(), Some(255), "{name}");
    }
}

/// A size whose computation overflows.
#[test]
fn a_size_that_overflows_is_phps_fatal_error() {
    let cases = [
        ("str_repeat_overflow", "str_repeat('abcd', PHP_INT_MAX)", "4 * 9223372036854775807 + 32"),
        ("fixed_overflow", "new SplFixedArray(PHP_INT_MAX)", "9223372036854775807 * 16 + 0"),
        ("array_fill_keyed", "array_fill(5, 1 << 30, 0)", "1073741829 * 32 + 32"),
    ];
    for (name, code, size) in cases {
        let out = run(name, code, "128M");
        let got = text(&out.stdout);
        assert!(got.starts_with(&format!("\nFatal error: Possible integer overflow in memory allocation ({size})")) && got.ends_with(" [shutdown]"), "{name}: {got}{}", text(&out.stderr));
        assert_eq!(out.status.code(), Some(255), "{name}");
    }
}

/// What PHP allocates without a way to fail goes past the hard limit
/// (twice memory_limit): its line on stderr, status 137, nothing more run.
#[test]
fn a_size_past_the_hard_limit_ends_the_script() {
    let cases = [
        ("random_bytes", "random_bytes(1 << 40)", "1099511631872"),
        ("random_bytes_max", "random_bytes(PHP_INT_MAX)", "9223372036854779904"),
        ("sprintf", "sprintf('%2000000000s', 'a')", ""),
        ("pack", "pack('x2000000000')", "2000003072"),
        ("fgets", "fgets(fopen(__FILE__, 'r'), PHP_INT_MAX)", "9223372036854779904"),
        ("number_format", "number_format(1e300, 0, '', str_repeat('s', 1 << 25))", "3355447296"),
        ("offset", "(function () { $s = 'a'; $s[1 << 40] = 'b'; return $s; })()", "1099511631872"),
        ("pbkdf2", "hash_pbkdf2('sha256', 'a', 'b', 1, 1 << 40)", "549755813888"),
    ];
    for (name, code, tried) in cases {
        let out = run(name, code, "128M");
        let got = text(&out.stderr);
        assert!(got.starts_with(&format!("Hard memory limit of 268435456 bytes exhausted (tried to allocate {tried}")), "{name}: {got}{}", text(&out.stdout));
        assert!(out.stdout.is_empty(), "{name}: {}", text(&out.stdout));
        assert_eq!(out.status.code(), Some(137), "{name}");
    }
}

/// With no memory_limit, a size the system refuses ends the script with
/// PHP's line. (PHP then aborts its process, status 134.)
#[test]
fn a_size_the_system_refuses_ends_the_script() {
    // (More than any address space has.)
    for (name, code) in [("str_repeat", "str_repeat('ab', 1 << 58)"), ("fixed", "new SplFixedArray(1 << 58)"), ("random_bytes", "random_bytes(1 << 58)")] {
        let out = run(name, code, "-1");
        assert!(text(&out.stderr).starts_with("Out of memory"), "{name}: {}{}", text(&out.stdout), text(&out.stderr));
        assert!(out.stdout.is_empty(), "{name}: {}", text(&out.stdout));
        assert_eq!(out.status.code(), Some(137), "{name}");
    }
}

/// Sizes PHP's functions refuse themselves.
#[test]
fn a_size_a_function_refuses_is_its_value_error() {
    let cases = [
        ("array_fill_count", "array_fill(0, 1 << 40, 0)", "array_fill(): Argument #2 ($count) is too large"),
        ("array_pad_length", "array_pad([1], 1 << 40, 0)", "array_pad(): Argument #2 ($length) must not exceed the maximum allowed array size"),
        (
            "range",
            "range(0, 1 << 40)",
            "The supplied range exceeds the maximum array size by 1098437885953 elements: start=0, end=1099511627776, step=1. Calculated size: 1099511627776. Maximum size: 1073741824.",
        ),
        ("number_format_places", "number_format(1.5, 1 << 40)", "number_format(): Argument #2 ($decimals) must be between -2147483648 and 2147483647"),
        ("sprintf_width", "sprintf('%2147483647s', 'a')", "Width must be between 0 and 2147483647"),
    ];
    for (name, code, message) in cases {
        let out = run(name, code, "128M");
        assert_eq!(text(&out.stdout), format!("ValueError: {message} [shutdown]"), "{name}: {}", text(&out.stderr));
    }
}

/// `.`, `.=` and interpolation, whatever they write to: refused as a
/// builtin's size is, and the string that was there is still there. (PHP
/// tries only the 73400320 bytes of growth where it can extend the string
/// in place, and reports the soft limit an instruction later.)
#[test]
fn a_concatenation_past_the_limits_ends_the_script() {
    let cases = [
        ("two", "$t = $s . $s", "146804736"),
        ("append", "$s .= $s", "146804736"),
        ("append_to", "$t = 'x'; $t .= $s . 'y'; $t .= $s", "146804736"),
        ("reference", "$r = &$s; $r .= $s", "146804736"),
        ("interpolated", "$t = \"$s-$s\"", "146804736"),
        ("property", "$o = new C; $o->o = $s; $o->o .= $s", "146804736"),
        ("static_property", "C::$p = $s; C::$p .= $s", "146804736"),
        ("element", "$a = [$s]; $a[0] .= $s", "146804736"),
        ("object", "$o = new class { function __toString() { return $GLOBALS['s']; } }; $t = $o . $o", "146804736"),
        ("hard", "$t = \"$s$s$s$s\"", "293605376"),
    ];
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("p8_sizes");
    std::fs::create_dir_all(&dir).expect("test dir");
    for (name, code, tried) in cases {
        let file = dir.join(format!("concat_{name}.php"));
        let script = format!("<?php register_shutdown_function(function () {{ global $s; echo ' [shutdown ', strlen($s), ']'; }});\nclass C {{ public static $p; public $o; }}\n$s = str_repeat('a', 70 << 20); {code};\necho 'NOT REFUSED';");
        std::fs::write(&file, script).expect("the script");
        let out = Command::new(env!("CARGO_BIN_EXE_p8")).args(["-d", "memory_limit=128M"]).arg(&file).stdin(Stdio::null()).output().expect("run p8");
        let (got, err) = (text(&out.stdout), text(&out.stderr));
        if name == "hard" {
            assert!(err.starts_with(&format!("Hard memory limit of 268435456 bytes exhausted (tried to allocate {tried} bytes)")) && got.is_empty(), "{name}: {got}{err}");
            continue;
        }
        assert!(got.starts_with(&format!("\nFatal error: {ALLOWED}{tried} bytes)")) && got.ends_with(" [shutdown 73400320]"), "{name}: {got}{err}");
    }
    // Below the limits nothing changes: a string grown past a million bytes, by every form.
    let grown = "(function () { $s = str_repeat('a', 3 << 20); for ($i = 0; $i < 100000; $i++) { $s .= 'xy'; } $t = $s . 'b' . 1 . 'c'; $u = \"$s-$t\"; $o = [$s]; $o[0] .= 'z'; return [strlen($s), strlen($t), strlen($u), md5($u . $o[0])]; })()";
    assert_eq!(text(&run("concat_grown", grown, "128M").stdout), "[3345728,3345731,6691460,\"6ca61327939a4706f0323995acc5bb00\"] [shutdown]");
}

/// A body another server sends, read by the http:// wrapper and by curl:
/// one past the limits ends the script, others come out as they were sent.
#[test]
fn a_body_past_the_memory_limit_ends_the_script() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let mut sock = sock.expect("a connection");
            let mut lines = BufReader::new(sock.try_clone().expect("clone")).lines();
            let first = lines.next().expect("a request").expect("its line");
            while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
            // (A client that has had enough hangs up: no error here.)
            if first.contains("/chunks") {
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\none\r\n8;x=y\r\n\r\ntwo\r\n!\r\n0\r\n\r\n");
            } else {
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                let piece = vec![b'x'; 1 << 20];
                for _ in 0..200 {
                    if sock.write_all(&piece).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let curl = |path: &str| format!("(function () {{ $c = curl_init('http://127.0.0.1:{port}/{path}'); curl_setopt($c, CURLOPT_RETURNTRANSFER, true); return curl_exec($c); }})()");
    let plain = |path: &str| format!("file_get_contents('http://127.0.0.1:{port}/{path}')");
    for (name, code) in [("http", plain("big")), ("http_stream", format!("stream_get_contents(fopen('http://127.0.0.1:{port}/big', 'r'))")), ("curl", curl("big"))] {
        let out = run(name, &code, "128M");
        let got = text(&out.stdout);
        assert!(got.starts_with(&format!("\nFatal error: {ALLOWED}")) && got.ends_with(" [shutdown]"), "{name}: {}{}", &got[..got.len().min(300)], text(&out.stderr));
    }
    for (name, code) in [("http_chunks", plain("chunks")), ("curl_chunks", curl("chunks"))] {
        assert_eq!(text(&run(name, &code, "128M").stdout), "\"one\\r\\ntwo\\r\\n!\" [shutdown]", "{name}");
    }
}
