//! `p8 compile` then `p8 serve` (#382): a request is answered with what
//! the CLI prints for the same script, and compiles nothing (each request's
//! log line counts the files it compiled from source); a file edited or
//! added after `p8 compile` is served with its new code; with no `.p8/`,
//! or a package another engine wrote, the project is still served, from
//! source, and stderr says so once.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A project: index.php includes lib.php and every plugins/*.php.
fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("p8_serve").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("plugins")).expect("test dir");
    std::fs::write(
        dir.join("index.php"),
        "<?php require __DIR__ . '/lib.php';\nforeach (glob(__DIR__ . '/plugins/*.php') as $p) { include $p; }\necho greet('p8'), ' ', eval('return 6 * 7;'), \"\\n\";\n",
    )
    .expect("index.php");
    std::fs::write(dir.join("lib.php"), "<?php function greet($who) { return \"hello $who\"; }\n").expect("lib.php");
    std::fs::write(dir.join("plugins/one.php"), "<?php echo 'one ';").expect("one.php");
    dir.canonicalize().expect("canonical")
}

fn run(exe: &str, args: &[&str]) -> Output {
    Command::new(exe).args(args).stdin(Stdio::null()).output().expect("run")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What `p8 <dir>/index.php` prints.
fn cli_output(dir: &Path) -> String {
    let out = run(env!("CARGO_BIN_EXE_p8"),&[dir.join("index.php").to_str().expect("utf-8")]);
    assert!(out.status.success() && out.stderr.is_empty(), "{}", text(&out.stderr));
    text(&out.stdout)
}

fn compile(dir: &Path) {
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    let stdout = text(&out.stdout);
    assert!(out.status.success() && stdout.starts_with("3 files compiled into ") && stdout.contains(".p8/package"), "{stdout}{}", text(&out.stderr));
}

/// A running `p8 serve` and what it has logged.
struct Serve {
    child: Child,
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
}

impl Serve {
    fn start(dir: &Path) -> Serve {
        Serve::start_with(dir, &[])
    }

    /// `p8 serve <dir>` on a free port, with options `extra`.
    fn start_with(dir: &Path, extra: &[&str]) -> Serve {
        let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
        command.args(["serve", dir.to_str().expect("utf-8"), "--listen", "127.0.0.1:0"]).args(extra);
        Serve::spawn(command)
    }

    /// `command` (a `p8 serve` or a `p8 -S` on port 0) started; its port
    /// read from the line the server logs when it listens.
    fn spawn(mut command: Command) -> Serve {
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("start the server");
        let stderr = child.stderr.take().expect("stderr");
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                // `p8 serve`: "… at http://127.0.0.1:PORT"; `p8 -S`: "… (http://127.0.0.1:PORT) started".
                let port = line.split(" at http://127.0.0.1:").nth(1).or_else(|| line.split("(http://127.0.0.1:").nth(1)).and_then(|rest| rest.trim().trim_end_matches(") started").parse::<u16>().ok());
                if let Some(port) = port {
                    let _ = tx.send(port);
                }
                shared.lock().expect("log").push(line);
            }
        });
        let port = rx.recv_timeout(Duration::from_secs(20)).expect("the server's serving line");
        Serve { child, port, log }
    }

    /// The body of the response to GET `path`, with the request's log
    /// line (which says how many files it compiled from source).
    fn get(&self, path: &str) -> (String, String) {
        let seen = self.log.lock().expect("log").len();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
        write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").expect("send");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("response");
        let response = text(&response);
        let (head, body) = response.split_once("\r\n\r\n").expect("a head and a body");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        let wanted = format!("[200]: GET {path} - ");
        let started = Instant::now();
        loop {
            if let Some(line) = self.log.lock().expect("log")[seen..].iter().find(|l| l.contains(&wanted)) {
                return (body.to_string(), line.clone());
            }
            assert!(started.elapsed() < Duration::from_secs(20), "no log line for {path}: {:?}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().expect("log").clone()
    }

    /// Wait (at most 20 s) until the log has `n` lines containing `wanted`;
    /// those lines.
    fn wait_for(&self, wanted: &str, n: usize) -> Vec<String> {
        let started = Instant::now();
        loop {
            let found: Vec<String> = self.log().into_iter().filter(|l| l.contains(wanted)).collect();
            if found.len() >= n {
                return found;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{n} log lines with {wanted:?} expected: {:?}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ask the server to stop, as a service manager does.
    fn terminate(&self) {
        let killed = Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status().expect("kill");
        assert!(killed.success());
    }

    /// The exit status of a server that is stopping (within 20 s).
    fn exit_code(&mut self) -> Option<i32> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status.code();
            }
            assert!(started.elapsed() < Duration::from_secs(20), "the server did not stop: {:?}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The lines that are not the date-stamped server log (what p8 says
    /// about the package).
    fn notes(&self) -> Vec<String> {
        self.log().into_iter().filter(|l| !l.starts_with('[')).collect()
    }
}

/// The head and the body of the response to GET `path` on `port`, and
/// when it had come in whole.
fn fetch(port: u16, path: &str) -> (String, String, Instant) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").expect("send");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("a whole response within 20 s");
    let at = Instant::now();
    let response = text(&response);
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    (head.to_string(), body.to_string(), at)
}

/// The number of files a request's log line says it compiled from source.
fn compiled(line: &str) -> usize {
    let count = line.rsplit(" - ").next().and_then(|s| s.split(' ').next()).expect("a count");
    count.parse().unwrap_or_else(|_| panic!("a count in {line:?}"))
}

/// The number of files a request's log line says it read.
fn read(line: &str) -> usize {
    let count = line.rsplit(" - ").nth(1).and_then(|s| s.split(' ').next()).expect("a count");
    count.parse().unwrap_or_else(|_| panic!("a count in {line:?}"))
}

/// A project of its own (`name`) holding `files` (name, source).
fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("p8_serve").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    for (file, source) in files {
        std::fs::write(dir.join(file), source).expect("write");
    }
    dir.canonicalize().expect("canonical")
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_compiled_project_is_served_from_its_package() {
    let dir = project("served");
    let expected = cli_output(&dir);
    assert_eq!(expected, "one hello p8 42\n");
    compile(&dir);
    let serve = Serve::start(&dir);
    // The package is used: nothing to say about it, and nothing compiled.
    assert_eq!(serve.notes(), Vec::<String>::new());
    let (body, line) = serve.get("/index.php");
    assert_eq!(body, expected);
    assert!(line.ends_with(" - 0 files compiled from source"), "{line}");
    // Served again: still nothing compiled.
    let (body, line) = serve.get("/");
    assert_eq!(body, expected);
    assert!(line.ends_with(" - 0 files compiled from source"), "{line}");
    // An edit after `p8 compile`: the next request runs the new code (that
    // one file compiled from source).
    std::fs::write(dir.join("lib.php"), "<?php function greet($who) { return \"howdy $who\"; }\n").expect("edit");
    let (body, line) = serve.get("/index.php");
    assert_eq!(body, "one howdy p8 42\n");
    assert!(line.ends_with(" - 1 file compiled from source"), "{line}");
    // A new file is served too.
    std::fs::write(dir.join("plugins/two.php"), "<?php echo 'two ';").expect("two.php");
    let (body, line) = serve.get("/index.php");
    assert_eq!(body, "one two howdy p8 42\n");
    assert!(line.ends_with(" - 1 file compiled from source"), "{line}");
    assert_eq!(body, cli_output(&dir));
}

#[test]
fn a_project_without_a_package_is_served_from_source() {
    let dir = project("unpackaged");
    compile(&dir);
    std::fs::remove_dir_all(dir.join(".p8")).expect("remove .p8");
    let serve = Serve::start(&dir);
    let (body, line) = serve.get("/index.php");
    assert_eq!(body, cli_output(&dir));
    assert!(line.ends_with(" - 3 files compiled from source"), "{line}");
    let package = dir.join(".p8/package");
    assert_eq!(
        serve.notes(),
        [format!("p8: there is no compiled package at {}, so every file is compiled from source (`p8 compile` writes it).", package.display())]
    );
}

#[test]
fn a_package_for_another_engine_is_not_used() {
    // `p8 compile --cli` writes a package for the CLI's extensions; the
    // server loads more (the built-in server's), so it is another engine's.
    let dir = project("cli_package");
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8"), "--cli"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let serve = Serve::start(&dir);
    let (body, line) = serve.get("/index.php");
    assert_eq!(body, cli_output(&dir));
    assert!(line.ends_with(" - 3 files compiled from source"), "{line}");
    let package = dir.join(".p8/package");
    assert_eq!(
        serve.notes(),
        [format!(
            "p8: the package at {} was written by another build of p8 or for other extensions, so every file is compiled from source (`p8 compile` writes it again).",
            package.display()
        )]
    );
}

/// `--workers 2`: a request that sleeps does not hold up one sent while it
/// runs; the second is answered first.
#[test]
fn requests_run_side_by_side() {
    let dir = site("side_by_side", &[("slow.php", "<?php sleep(2); echo 'slow';"), ("fast.php", "<?php echo 'fast';")]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    let slow = std::thread::spawn(move || fetch(port, "/slow.php"));
    std::thread::sleep(Duration::from_millis(300));
    let (_, fast_body, fast_at) = fetch(port, "/fast.php");
    let (_, slow_body, slow_at) = slow.join().expect("the slow request");
    assert_eq!((slow_body.as_str(), fast_body.as_str()), ("slow", "fast"));
    assert!(fast_at < slow_at, "the fast request was answered after the slow one: it waited for it");
}

/// Workers share one engine: three requests running at once on three
/// workers, each the first to need the project's three files, compile
/// each file once between them (one worker compiles it, the others wait
/// and take it).
#[test]
fn every_worker_runs_the_code_compiled_once() {
    let dir = project("shared");
    std::fs::write(dir.join("lib.php"), "<?php function greet($who) { usleep(500000); return \"hello $who\"; }\n").expect("lib.php");
    let serve = Serve::start_with(&dir, &["--workers", "3"]);
    let port = serve.port;
    let requests: Vec<_> = (0..3).map(|_| std::thread::spawn(move || fetch(port, "/index.php"))).collect();
    for request in requests {
        let (head, body, _) = request.join().expect("a request");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert_eq!(body, "one hello p8 42\n");
    }
    let lines = serve.wait_for("[200]: GET /index.php - ", 3);
    assert_eq!(lines.iter().map(|l| compiled(l)).sum::<usize>(), 3, "{lines:?}");
}

/// What one request leaves (globals, constants, functions, classes and
/// their statics, a function's statics, ini_set(), an open output buffer,
/// its session) is not seen by the next, on its worker or another.
#[test]
fn a_request_leaves_nothing_to_the_next() {
    let lib = "<?php function counter() { static $n = 0; return ++$n; }\n";
    let leak = "<?php require __DIR__ . '/lib.php';
$GLOBALS['leaked'] = 1; define('LEAKED', 1); function leaked_fn() {} class LeakedClass { public static $n = 0; } LeakedClass::$n = 5;
counter(); counter(); ini_set('precision', '3'); session_start(); $_SESSION['secret'] = 'leak';
ob_start(); echo 'left open'; usleep(500000);";
    let check = "<?php require __DIR__ . '/lib.php'; session_start();
echo isset($GLOBALS['leaked']) ? 1 : 0, defined('LEAKED') ? 1 : 0, function_exists('leaked_fn') ? 1 : 0, class_exists('LeakedClass') ? 1 : 0,
' ', ini_get('precision'), ' ', ob_get_level(), ' ', $_SESSION['secret'] ?? 'none', ' ', counter();";
    let dir = site("isolated", &[("lib.php", lib), ("leak.php", leak), ("check.php", check)]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    // What a request sees on a server nothing ran on yet.
    let fresh = fetch(port, "/check.php").1;
    assert!(fresh.starts_with("0000 14 ") && fresh.ends_with(" none 1"), "{fresh}");
    // Both at once: each worker runs one.
    let leaks: Vec<_> = (0..2).map(|_| std::thread::spawn(move || fetch(port, "/leak.php"))).collect();
    for leak in leaks {
        assert_eq!(leak.join().expect("a leaking request").1, "left open");
    }
    for _ in 0..4 {
        assert_eq!(fetch(port, "/check.php").1, fresh);
    }
}

/// A request past max_execution_time ends with PHP's fatal error, and its
/// worker (the only one) serves the next request; so does a request that
/// calls exit().
#[test]
fn a_request_past_its_time_ends_and_its_worker_goes_on() {
    let dir = site("time_limit", &[("loop.php", "<?php echo 'looping '; while (true) {}"), ("exit.php", "<?php echo 'bye'; exit(3);"), ("fast.php", "<?php echo 'fast';")]);
    let serve = Serve::start_with(&dir, &["--workers", "1", "-d", "max_execution_time=1"]);
    let started = Instant::now();
    let (_, body, _) = fetch(serve.port, "/loop.php");
    assert!(body.contains("Maximum execution time of 1 second exceeded"), "{body}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(fetch(serve.port, "/fast.php").1, "fast");
    assert_eq!(fetch(serve.port, "/exit.php").1, "bye");
    assert_eq!(fetch(serve.port, "/fast.php").1, "fast");
}

/// A recursion that never ends is stopped by memory_limit, and the worker
/// (the only one) then runs the next request as a fresh one would: the
/// register file the recursion grew is not kept against the next request,
/// so a small request under a small limit (8M) runs.
#[test]
fn a_runaway_recursion_leaves_its_worker_serving() {
    let forever = "<?php function forever($n) { return forever($n + 1) + 1; } echo forever(0);";
    // (100 calls deep: the call stack grows, so memory_limit is checked.)
    let fast = "<?php ini_set('memory_limit', '8M'); function down($n) { return $n ? down($n - 1) + 1 : 0; } echo 'fast ', down(100);";
    let dir = site("runaway", &[("forever.php", forever), ("fast.php", fast)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    let started = Instant::now();
    let _ = fetch(serve.port, "/forever.php");
    assert!(started.elapsed() < Duration::from_secs(15), "the runaway request took {:?}", started.elapsed());
    for _ in 0..2 {
        let (head, body, _) = fetch(serve.port, "/fast.php");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body == "fast 100", "{head}{body}");
    }
}

/// SIGTERM: the request in progress is answered in full, no new one is
/// taken, and the server exits with status 0.
#[test]
fn sigterm_lets_requests_in_progress_finish() {
    let dir = site("shutdown", &[("slow.php", "<?php sleep(2); echo 'slow';"), ("fast.php", "<?php echo 'fast';")]);
    let mut serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    let slow = std::thread::spawn(move || fetch(port, "/slow.php"));
    serve.wait_for("Accepted", 1);
    std::thread::sleep(Duration::from_millis(300));
    serve.terminate();
    let (head, body, _) = slow.join().expect("the slow request");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body == "slow", "{head}{body}");
    assert_eq!(serve.exit_code(), Some(0), "{:?}", serve.log());
    serve.wait_for("p8 stopped", 1);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "nothing listens after it stopped");
}

/// Folders `a`, `b` and `c` of a project, each with `data.txt` naming it;
/// `a/move.php` reads its folder's file, moves to `b` and reads again
/// (after a pause, so another request runs meanwhile); `*/read.php` read
/// their own folder's file. Each prints its working directory's name.
fn folders(name: &str) -> PathBuf {
    let read = "<?php echo basename(getcwd()), ':', file_get_contents('data.txt');";
    let dir = site(name, &[]);
    for sub in ["a", "b", "c"] {
        std::fs::create_dir(dir.join(sub)).expect("a folder");
        std::fs::write(dir.join(sub).join("data.txt"), sub.to_uppercase()).expect("data.txt");
        std::fs::write(dir.join(sub).join("read.php"), read).expect("read.php");
    }
    let mv = "<?php echo basename(getcwd()), ':', file_get_contents('data.txt'), ' '; chdir('../b'); usleep(800000); echo basename(getcwd()), ':', file_get_contents('data.txt');";
    std::fs::write(dir.join("a/move.php"), mv).expect("move.php");
    dir
}

/// Each request starts in its script's folder (as PHP's servers start it),
/// and a chdir() is its own: with two workers, a request running at the
/// same time on the other worker, and the next request on the same worker,
/// each start in their own script's folder.
#[test]
fn each_request_starts_in_its_scripts_folder_and_its_chdir_is_its_own() {
    let dir = folders("cwd_two");
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    let moving = std::thread::spawn(move || fetch(port, "/a/move.php"));
    std::thread::sleep(Duration::from_millis(300));
    // On the other worker while the first has moved to b.
    assert_eq!(fetch(port, "/c/read.php").1, "c:C");
    assert_eq!(moving.join().expect("the moving request").1, "a:A b:B");
    // Next requests, whichever worker takes them (the one that moved too).
    for _ in 0..3 {
        assert_eq!(fetch(port, "/a/read.php").1, "a:A");
    }
}

/// The same with one worker: the request after a chdir() starts in its own
/// script's folder, not where the last one moved.
#[test]
fn a_chdir_is_not_left_to_the_next_request_on_the_worker() {
    let dir = folders("cwd_one");
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    assert_eq!(fetch(serve.port, "/a/move.php").1, "a:A b:B");
    assert_eq!(fetch(serve.port, "/a/read.php").1, "a:A");
    assert_eq!(fetch(serve.port, "/c/read.php").1, "c:C");
}

/// `p8 -S` with a router: the router runs in the directory the server
/// started in (php_cli_server.c does not chdir for it), and a script's
/// request in its own folder; no request moves the process's directory, so
/// the router still sees the start directory after a script moved its own.
#[test]
fn the_cli_server_moves_no_process_directory() {
    let dir = folders("cwd_cli");
    let started = dir.join("started-here");
    std::fs::create_dir(&started).expect("the start folder");
    let router = dir.join("router.php");
    std::fs::write(&router, "<?php if ($_SERVER['REQUEST_URI'] === '/cwd') { echo getcwd(); return true; } return false;").expect("router.php");
    let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
    command.current_dir(&started).args(["-S", "127.0.0.1:0", "-t", dir.to_str().expect("utf-8"), router.to_str().expect("utf-8")]);
    let serve = Serve::spawn(command);
    assert_eq!(fetch(serve.port, "/cwd").1, started.display().to_string());
    assert_eq!(fetch(serve.port, "/a/move.php").1, "a:A b:B");
    assert_eq!(fetch(serve.port, "/cwd").1, started.display().to_string());
    assert_eq!(fetch(serve.port, "/c/read.php").1, "c:C");
}

/// The status of the response to GET `path`, and its body.
fn status(port: u16, path: &str) -> (u16, String) {
    let (head, body, _) = fetch(port, path);
    let code = head.split(' ').nth(1).and_then(|code| code.parse().ok());
    (code.unwrap_or_else(|| panic!("a status for {path}: {head:?}")), body)
}

/// A site with hidden files beside public ones, and a front controller.
/// Every hidden file holds "secret"; its script leaves a file when it runs.
fn with_hidden_files(name: &str) -> PathBuf {
    let dir = site(name, &[("index.php", "<?php echo 'app:', $_SERVER['PATH_INFO'] ?? '';"), (".env", "secret"), ("notes.v1.txt", "notes")]);
    let files = [
        ("sub/.env", "secret"),
        (".git/config", "secret"),
        (".git/run.php", "<?php touch(__DIR__ . '/ran'); echo 'secret';"),
        (".git/index.php", "<?php touch(__DIR__ . '/ran'); echo 'secret';"),
        (".well-known/security.txt", "contact"),
        (".well-known/hello.php", "<?php echo 'hello';"),
        (".well-known/.env", "secret"),
    ];
    for (file, source) in files {
        std::fs::create_dir_all(dir.join(file).parent().expect("a folder")).expect("folder");
        std::fs::write(dir.join(file), source).expect("write");
    }
    dir
}

/// `p8 serve` answers a request for a hidden name (one that starts with a
/// dot), however it is written, as it answers one for nothing: 404, and no
/// script runs. `/.well-known/` and every other name are served.
#[test]
fn hidden_files_are_not_served() {
    let dir = with_hidden_files("hidden");
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    assert!(out.status.success() && dir.join(".p8/package").is_file(), "{}", text(&out.stderr));
    let serve = Serve::start(&dir);
    let hidden = [
        "/.env",
        "/.env?a=b",
        "/%2eenv",
        "/%2Eenv",
        "//.env",
        "/%2f.env",
        "/./.env",
        "/sub/../.env",
        "/sub/.env",
        "/sub//%2e%65nv",
        "/.ENV",
        "/.env/",
        "/.env/more",
        "/.nothing",
        "/.git",
        "/.git/",
        "/.git/config",
        "/.git/run.php",
        "/.git/run.php/more",
        "/.p8",
        "/.p8/package",
        "/.P8/package",
        "/.well-known/.env",
        "/.Well-Known/security.txt",
        "/sub/.well-known/security.txt",
        "/index.php/.env",
    ];
    for path in hidden {
        let (code, body) = status(serve.port, path);
        assert_eq!(code, 404, "{path}: {body}");
        assert!(body.contains("was not found on this server"), "{path}: {body}");
    }
    assert!(!dir.join(".git/ran").exists(), "a script in a hidden folder ran");
    let public = [
        ("/notes.v1.txt", "notes"),
        ("/.well-known/security.txt", "contact"),
        ("/.well-known/hello.php", "hello"),
        ("/", "app:"),
        ("/some/page.v2", "app:/some/page.v2"),
        // Decoded once: a name that starts with a percent sign.
        ("/%252eenv", "app:/%2eenv"),
    ];
    for (path, expected) in public {
        assert_eq!(status(serve.port, path), (200, expected.to_string()), "{path}");
    }
}

/// A link to a hidden file of the folder, or to p8's package, is not
/// served; one that leaves the folder is followed (a site's own choice, as
/// Laravel's public/storage), hidden names behind it still not served.
#[cfg(unix)]
#[test]
fn links_are_followed_but_not_to_hidden_files() {
    use std::os::unix::fs::symlink;
    let outside = site("hidden_links_outside", &[("photo.txt", "photo"), (".env", "secret")]);
    let dir = with_hidden_files("hidden_links");
    // The package's folder is itself a link here, to one with a plain name.
    std::fs::create_dir(dir.join("cache")).expect("cache");
    symlink("cache", dir.join(".p8")).expect("link");
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    assert!(out.status.success() && dir.join("cache/package").is_file(), "{}", text(&out.stderr));
    symlink(".env", dir.join("env.txt")).expect("link");
    symlink(".git", dir.join("git")).expect("link");
    symlink("notes.v1.txt", dir.join("notes.txt")).expect("link");
    symlink(&outside, dir.join("storage")).expect("link");
    let serve = Serve::start(&dir);
    for path in ["/env.txt", "/git/config", "/git/run.php", "/git/", "/cache/package", "/storage/.env"] {
        let (code, body) = status(serve.port, path);
        assert_eq!(code, 404, "{path}: {body}");
    }
    assert!(!dir.join(".git/ran").exists(), "a script in a hidden folder ran");
    assert_eq!(status(serve.port, "/notes.txt"), (200, "notes".to_string()));
    assert_eq!(status(serve.port, "/storage/photo.txt"), (200, "photo".to_string()));
}

/// `p8 -S` is PHP's development server, which hides nothing: PHP 8.6
/// answers each of these the same.
#[test]
fn the_cli_server_serves_hidden_files_as_php_does() {
    let dir = with_hidden_files("hidden_cli");
    let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
    command.args(["-S", "127.0.0.1:0", "-t", dir.to_str().expect("utf-8")]);
    let serve = Serve::spawn(command);
    for path in ["/.env", "/%2eenv", "/sub/.env", "/.git/config", "/.git/run.php"] {
        assert_eq!(status(serve.port, path), (200, "secret".to_string()), "{path}");
    }
    assert_eq!(status(serve.port, "/index.php/.env"), (200, "app:/.env".to_string()));
}

/// Every byte the server sends for GET `path` before it closes the connection.
fn raw(port: u16, path: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").expect("send");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("the connection closes within 20 s");
    response
}

/// A recursion that never ends, under an 8M limit whose hard limit (twice
/// it) its fatal error's trace runs past. (It prints nothing first: with
/// implicit_flush on, as in PHP's CLI server, an echo goes to the client at
/// once, and a request that dies after it closes its connection there.)
const PAST_HARD: &str = "<?php ini_set('memory_limit', '8M'); function f($n) { return f($n + 1) + 1; } f(0);";

/// A request that grows its call stack (100 calls) under a small limit:
/// it runs only on a worker that holds none of an earlier request's memory.
const SMALL: &str = "<?php ini_set('memory_limit', '8M'); function down($n) { return $n ? down($n - 1) + 1 : 0; } echo 'small ', down(100);";

/// The lines of the server's stderr holding `wanted`.
fn count(serve: &Serve, wanted: &str) -> usize {
    serve.log().iter().filter(|l| l.contains(wanted)).count()
}

/// Past the hard memory limit, as under php-fpm when the child exits: PHP's
/// line goes to stderr once, nothing is sent (not even what the script
/// printed first) and the connection is closed, and the worker (the only
/// one) is replaced: the next requests are answered by a fresh one.
#[test]
fn a_request_past_the_hard_limit_gets_no_response_and_its_worker_is_replaced() {
    let dir = site("hard_limit", &[("hard.php", PAST_HARD), ("small.php", SMALL)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    let response = raw(serve.port, "/hard.php");
    assert!(response.is_empty(), "nothing is sent: {:?}", String::from_utf8_lossy(&response));
    let line = serve.wait_for("Hard memory limit of 16777216 bytes exhausted (tried to allocate", 1);
    assert!(line[0].starts_with("Hard memory limit of 16777216 bytes exhausted (tried to allocate ") && line[0].ends_with(&format!("in {}/hard.php on line 1", dir.display())), "{line:?}");
    serve.wait_for("GET /hard.php - past the hard memory limit", 1);
    for _ in 0..2 {
        let (head, body, _) = fetch(serve.port, "/small.php");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body == "small 100", "{head}{body}");
    }
    assert_eq!(count(&serve, "Hard memory limit of"), 1, "{:?}", serve.log());
}

/// With two workers: a request on the other worker, in flight while one
/// dies past the hard limit, completes with its whole body; then the pool
/// is two workers again (two slow requests run side by side).
#[test]
fn a_worker_dying_past_the_hard_limit_leaves_the_others_running() {
    let slow = "<?php sleep(2); echo 'slow';";
    let dir = site("hard_limit_two", &[("hard.php", PAST_HARD), ("slow.php", slow), ("small.php", SMALL)]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    let in_flight = std::thread::spawn(move || fetch(port, "/slow.php"));
    serve.wait_for("Accepted", 1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(raw(port, "/hard.php").is_empty());
    let (head, body, _) = in_flight.join().expect("the slow request");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body == "slow", "{head}{body}");
    let started = Instant::now();
    let both: Vec<_> = (0..2).map(|_| std::thread::spawn(move || fetch(port, "/slow.php"))).collect();
    for request in both {
        let (head, body, _) = request.join().expect("a slow request");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body == "slow", "{head}{body}");
    }
    assert!(started.elapsed() < Duration::from_millis(3500), "two workers again: the two ran side by side ({:?})", started.elapsed());
    assert_eq!(fetch(port, "/small.php").1, "small 100");
    assert_eq!(count(&serve, "Hard memory limit of"), 1, "{:?}", serve.log());
}

/// A static call's site (`C::m()`, `self::`, `parent::`, `static::`)
/// remembers the class it was answered for and the scope it ran in by
/// their addresses, and that belongs to the request that made it. One
/// worker answers request after request; each declares `Kid` (and once a
/// `Mid` under it) another way under the same names, so the classes one
/// request freed are where the next one's are made; and the same sites in
/// lib.php, run four times a request so that three answer from the cache,
/// call the request's own methods every time.
#[test]
fn a_static_calls_site_answers_for_its_own_requests_classes() {
    let lib = "<?php
class Base {
    static function label($x) { return \"Base$x\"; }
    static function make($x) { return static::label($x) . '/' . self::label($x); }
}
function calls() {
    for ($i = 0; $i < 4; $i++) {
        echo Kid::make($i), ' ', Kid::label($i), ' ', Kid::up($i), ' ', Base::make($i), \"\\n\";
    }
}
";
    let a = "<?php require __DIR__ . '/lib.php';
class Kid extends Base {
    static function label($x) { return \"KidA$x\"; }
    static function up($x) { return parent::label($x); }
}
calls();";
    let b = "<?php require __DIR__ . '/lib.php';
class Mid extends Base { static function label($x) { return \"MidB$x\"; } }
class Kid extends Mid { static function up($x) { return parent::label($x) . '+' . static::label($x); } }
calls();";
    let c = "<?php require __DIR__ . '/lib.php';
class Kid extends Base { static function up($x) { return self::label($x); } }
calls();";
    fn rows(row: impl Fn(u32) -> String) -> String {
        (0..4).map(|i| row(i) + "\n").collect()
    }
    let wanted = [
        ("/a.php", rows(|i| format!("KidA{i}/Base{i} KidA{i} Base{i} Base{i}/Base{i}"))),
        ("/b.php", rows(|i| format!("MidB{i}/Base{i} MidB{i} MidB{i}+MidB{i} Base{i}/Base{i}"))),
        ("/c.php", rows(|i| format!("Base{i}/Base{i} Base{i} Base{i} Base{i}/Base{i}"))),
    ];
    let dir = site("static_sites", &[("lib.php", lib), ("a.php", a), ("b.php", b), ("c.php", c)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for n in [0, 1, 2, 0, 2, 1, 1, 0, 2, 2, 0, 1] {
        let (path, body) = &wanted[n];
        assert_eq!(fetch(serve.port, path).1, *body, "{path}");
    }
}

/// The ordinary memory_limit fatal error ends the request, which is
/// answered, and the worker goes on: with display_errors on (the default)
/// the page shows the error; with it off, the response is a 500 and shows
/// nothing (php_error_cb). The server's log line holds the error either way.
#[test]
fn the_memory_limit_fatal_error_is_answered_and_its_worker_goes_on() {
    let soft = "<?php ini_set('memory_hard_limit_percent', '100000'); ini_set('memory_limit', '4M'); function f($n) { return f($n + 1) + 1; } f(0);";
    let dir = site("soft_limit", &[("soft.php", soft), ("small.php", SMALL)]);
    let shown = Serve::start_with(&dir, &["--workers", "1"]);
    let (head, body, _) = fetch(shown.port, "/soft.php");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && body.contains("<b>Fatal error</b>:  Allowed memory size of 4194304 bytes exhausted"), "{head}{body}");
    assert_eq!(fetch(shown.port, "/small.php").1, "small 100");
    drop(shown);
    let hidden = Serve::start_with(&dir, &["--workers", "1", "-d", "display_errors=0"]);
    let (head, body, _) = fetch(hidden.port, "/soft.php");
    assert!(head.starts_with("HTTP/1.1 500 Internal Server Error\r\n") && body.is_empty(), "{head}{body}");
    let line = hidden.wait_for("[500]: GET /soft.php", 1);
    assert!(line[0].contains("Allowed memory size of 4194304 bytes exhausted"), "{line:?}");
    assert_eq!(fetch(hidden.port, "/small.php").1, "small 100");
}

/// A size a script asks for that cannot be had ends its own request, with
/// PHP's fatal error and its shutdown functions: another worker answers
/// normal pages all the while, and the worker that ran it goes on. With no
/// memory_limit the system refuses it, and the request ends there.
#[test]
fn a_size_too_big_ends_its_request_and_no_other() {
    let ask = "<?php register_shutdown_function(function () { echo ' [shutdown]'; });
$n = 1 << 58; // More than any address space has.
switch ($_GET['f']) {
    case 'str_repeat': str_repeat('ab', $n); break;
    case 'str_pad': str_pad('a', $n); break;
    case 'array_fill': array_fill(0, 1 << 30, 0); break;
    case 'fixed': new SplFixedArray($n); break;
    case 'fread': fread(fopen(__FILE__, 'r'), $n); break;
    case 'memory': ftruncate(fopen('php://memory', 'w+'), $n); break;
    case 'overflow': str_repeat('abcd', PHP_INT_MAX); break;
}
echo 'NOT REFUSED';";
    let dir = site("sizes", &[("ask.php", ask), ("small.php", SMALL)]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let port = serve.port;
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let normal = std::thread::spawn(move || {
        let mut n = 0;
        while stopped.try_recv().is_err() {
            assert_eq!(fetch(port, "/small.php").1, "small 100");
            n += 1;
        }
        n
    });
    for f in ["str_repeat", "str_pad", "array_fill", "fixed", "fread", "memory", "overflow"] {
        let body = fetch(port, &format!("/ask.php?f={f}")).1;
        let wanted = if f == "overflow" { "Possible integer overflow in memory allocation (4 * 9223372036854775807 + 32)" } else { "Allowed memory size of 134217728 bytes exhausted (tried to allocate " };
        assert!(body.contains(wanted) && body.ends_with("[shutdown]") && !body.contains("NOT REFUSED"), "{f}: {body}");
    }
    stop.send(()).expect("the other requests go on");
    assert!(normal.join().expect("every normal page was answered") > 0);
    drop(serve);

    let unlimited = Serve::start_with(&dir, &["--workers", "1", "-d", "memory_limit=-1"]);
    for f in ["str_repeat", "fixed", "memory"] {
        assert!(raw(unlimited.port, &format!("/ask.php?f={f}")).is_empty(), "{f}");
        assert_eq!(fetch(unlimited.port, "/small.php").1, "small 100", "after {f}");
    }
    assert_eq!(count(&unlimited, "Out of memory"), 3, "{:?}", unlimited.log());
}

/// A method call site's cache is its request's: three pages run the same
/// compiled function (lib.php's `run`, compiled once for the worker) on a
/// class A of their own, one after another on one worker. Each request's
/// A is another class (freed with its request) whose `m` differs in what
/// it takes by reference and in who may call it; each page prints what
/// PHP prints, whatever the requests before it ran at that site.
#[test]
fn a_method_call_site_starts_over_with_each_requests_classes() {
    let lib = "<?php function run($o) { $out = ''; for ($i = 0; $i < 3; $i++) { $v = 'v'; $out .= $o->m($v) . \" $v \"; } return $out; }\n";
    let one = "<?php require __DIR__ . '/lib.php'; class A { public function m(&$x) { $x .= '+one'; return 'one'; } } echo run(new A);";
    let two = "<?php require __DIR__ . '/lib.php';
class A { private function m(&$x) { $x .= '+hidden'; return 'hidden'; } public function __call($n, $a) { $a[0] .= '?'; return 'two'; } } echo run(new A);";
    let three = "<?php require __DIR__ . '/lib.php'; class A { public function m($x) { $x .= '+three'; return 'three'; } } echo run(new A);";
    let dir = site("method_sites", &[("lib.php", lib), ("one.php", one), ("two.php", two), ("three.php", three)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for _ in 0..4 {
        assert_eq!(fetch(serve.port, "/one.php").1, "one v+one one v+one one v+one ");
        assert_eq!(fetch(serve.port, "/two.php").1, "two v two v two v ");
        assert_eq!(fetch(serve.port, "/three.php").1, "three v three v three v ");
    }
}

/// The resident memory of process `pid`, in KiB (`ps -o rss=`).
fn resident_kib(pid: u32) -> u64 {
    let out = run("ps", &["-o", "rss=", "-p", &pid.to_string()]);
    let rss = text(&out.stdout);
    rss.trim().parse().unwrap_or_else(|_| panic!("ps's resident size of {pid}: {rss:?}"))
}

/// A long-running server gives back what each request took: one worker
/// answers 2,000 requests, each running code compiled for it alone (an
/// eval of source no request ran before) beside code compiled once for
/// the worker (lib.php's interface, class, function and closure), and
/// each making values of its own (strings, objects, a closure). Its
/// resident memory after the last 1,500 is what it was after the first
/// 500, within 4 MiB: a server that kept each request's context grows by
/// about 50 MiB here.
#[test]
fn a_long_running_server_frees_each_requests_code() {
    let lib = "<?php interface Shape { public function area(): int; }
final class Square implements Shape { public function __construct(private int $side) {} public function area(): int { return $this->side * $this->side; } }
function total(array $shapes, Closure $f): int { return array_sum(array_map($f, $shapes)); }\n";
    let page = "<?php require __DIR__ . '/lib.php';
$n = (int) $_GET['n'];
$sum = eval(\"return $n * 2 + 1;\");
$words = []; for ($i = 0; $i < 2000; $i++) { $words[] = str_repeat(chr(97 + $i % 26), 40) . $n; }
$shapes = []; for ($i = 0; $i < 50; $i++) { $shapes[] = new Square($i); }
echo $sum, ' ', count($words), ' ', total($shapes, fn(Shape $s) => $s->area());";
    let dir = site("long_running", &[("lib.php", lib), ("page.php", page)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    let pid = serve.child.id();
    let mut request = |n: usize| assert_eq!(fetch(serve.port, &format!("/page.php?n={n}")).1, format!("{} 2000 40425", n * 2 + 1));
    (0..500).for_each(&mut request);
    let warm = resident_kib(pid);
    (500..2000).for_each(&mut request);
    let after = resident_kib(pid);
    eprintln!("resident: {warm} KiB after 500 requests, {after} KiB after 2,000");
    assert!(after <= warm + 4096, "resident memory grew from {warm} KiB to {after} KiB over 1,500 requests");
}

/// The objects a request leaves in cycles are freed when it ends, as PHP
/// empties its object table: one worker answers the same page again and
/// again, and its resident memory after the last request is what it was
/// after the first few, within 8 MiB (each page leaves about 2 MiB or
/// more). Whatever the objects are held by, and however the page ends.
#[test]
fn a_worker_frees_the_objects_each_request_leaves() {
    let cycles = "<?php class N { public $me; public $pad; public $cb; static $all = []; }
function plain() { for ($i = 0; $i < 6000; $i++) { $o = new N; $o->me = $o; $o->pad = [$i]; } }
function g($o) { yield $o; }
";
    let pages = [
        ("plain", "plain(); echo 'ok';", "ok"),
        ("closure", "for ($i = 0; $i < 6000; $i++) { $f = function () use (&$f, $i) {}; unset($f); } echo 'ok';", "ok"),
        ("bound", "for ($i = 0; $i < 6000; $i++) { $o = new N; $o->cb = (function () { return $this; })->bindTo($o); } echo 'ok';", "ok"),
        ("generator", "for ($i = 0; $i < 6000; $i++) { $o = new N; $o->cb = g($o); $o->cb->current(); } echo 'ok';", "ok"),
        // (Reached from their own class: PHP's singletons.)
        ("static", "for ($i = 0; $i < 6000; $i++) { $o = new N; $o->pad = [$i]; N::$all[] = $o; } echo 'ok';", "ok"),
        // (A destructor that keeps its object, which then keeps itself.)
        ("saved", "class S extends N { function __destruct() { $this->me = $this; } } for ($i = 0; $i < 6000; $i++) { $o = new S; $o->pad = [$i]; } echo 'ok';", "ok"),
        ("exit", "plain(); exit('ok');", "ok"),
        ("uncaught", "plain(); throw new Exception('thrown');", "thrown"),
        // (After a fatal error no destructor runs.)
        ("fatal", "class D extends N { function __destruct() { echo 'DESTRUCTED'; } } for ($i = 0; $i < 6000; $i++) { $o = new D; $o->me = $o; $o->pad = [$i]; } eval('function g() {}');", "Cannot redeclare function g()"),
    ];
    let files: Vec<(String, String)> = pages.iter().map(|(name, code, _)| (format!("{name}.php"), format!("{cycles}{code}"))).collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(n, c)| (n.as_str(), c.as_str())).collect();
    let dir = site("leaves", &files);
    for (name, _, wanted) in pages {
        let serve = Serve::start_with(&dir, &["--workers", "1"]);
        let request = |n: usize| {
            for _ in 0..n {
                let body = fetch(serve.port, &format!("/{name}.php")).1;
                assert!(body.contains(wanted) && !body.contains("DESTRUCTED"), "{name}: {body}");
            }
        };
        request(5);
        let warm = resident_kib(serve.child.id());
        request(30);
        let after = resident_kib(serve.child.id());
        assert!(after <= warm + 8192, "{name}: resident memory grew from {warm} KiB to {after} KiB over 30 requests");
    }
}

/// The same for a request that runs out of time (fewer of them, each
/// leaving more).
#[test]
fn a_worker_frees_the_objects_of_a_request_past_its_time() {
    let page = "<?php class N { public $me; public $pad; }
for ($i = 0; $i < 60000; $i++) { $o = new N; $o->me = $o; $o->pad = [$i]; } while (true) {}";
    let dir = site("leaves_time", &[("page.php", page)]);
    let serve = Serve::start_with(&dir, &["--workers", "1", "-d", "max_execution_time=1"]);
    let request = |n: usize| {
        for _ in 0..n {
            let body = fetch(serve.port, "/page.php").1;
            assert!(body.contains("Maximum execution time of 1 second exceeded"), "{body}");
        }
    };
    request(2);
    let warm = resident_kib(serve.child.id());
    request(4);
    let after = resident_kib(serve.child.id());
    assert!(after <= warm + 16384, "resident memory grew from {warm} KiB to {after} KiB over 4 requests");
}

/// What the worker keeps between requests is whole after a request whose
/// every object was emptied: compiled code and its constants, enum cases,
/// builtin classes. Each request sees its own, from the start.
#[test]
fn emptying_a_requests_objects_leaves_what_the_worker_keeps() {
    let lib = "<?php enum Suit: string { case Hearts = 'h'; case Spades = 's'; const Wild = self::Spades; }
const LIST_OF = ['a' => [1, 2, 'three'], 'suit' => Suit::Hearts];
final class Conf { const DEFAULTS = ['x' => ['y' => 'z']]; public static ?Conf $one = null; public array $seen = self::DEFAULTS; public Suit $suit = Suit::Hearts; public $self;
static function get(): Conf { return self::$one ??= new Conf; } }
function tally() { static $n = 0, $o = new ArrayObject; $o[] = ++$n; return count($o); }\n";
    let page = "<?php require __DIR__ . '/lib.php';
echo Conf::$one === null ? 'new ' : 'KEPT ';
$c = Conf::get(); $c->self = $c; $c->seen['x']['more'] = $c; $GLOBALS['c'] = $c;
echo json_encode(Conf::DEFAULTS), json_encode(LIST_OF), ' ', Suit::from('h')->name, ' ', Suit::Wild->value, ' ', $c->suit === Suit::Hearts ? 'same' : 'OTHER', ' ', tally(), tally(), ' ';
$f = fn(Suit $s = Suit::Spades) => $s->name; echo $f(), ' ', count(Suit::cases()), ' ';
$it = new ArrayIterator(['k' => 'v']); foreach ($it as $k => $v) { echo $k, $v; } echo ' ', (new DateTime('2001-02-03'))->format('Y');";
    let dir = site("keeps", &[("lib.php", lib), ("page.php", page)]);
    let want = r#"new {"x":{"y":"z"}}{"a":[1,2,"three"],"suit":"h"} Hearts s same 12 Spades 2 kv 2001"#;
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    for package in [true, false] {
        assert!(out.status.success(), "{}", text(&out.stderr));
        if !package {
            std::fs::remove_dir_all(dir.join(".p8")).expect("the package");
        }
        let serve = Serve::start_with(&dir, &["--workers", "1"]);
        for _ in 0..5 {
            assert_eq!(fetch(serve.port, "/page.php").1, want, "package: {package}");
        }
    }
}

/// What a request holds open in a cycle is closed when it ends: a
/// transaction is rolled back, so the next request can write; after a
/// fatal error too, where an archive is still written (as PHP 8.6.1 does).
#[test]
fn what_a_request_leaves_open_is_closed_when_it_ends() {
    let open = "<?php class Holder { public $me; public $h; static $all = []; function __construct($h) { $this->me = $this; $this->h = $h; self::$all[] = $this; } }
$db = new PDO('sqlite:' . __DIR__ . '/data.db'); $db->exec('CREATE TABLE IF NOT EXISTS t (n)'); $db->beginTransaction(); $db->exec('INSERT INTO t VALUES (1)');
new Holder($db); $z = new ZipArchive; $z->open(__DIR__ . '/a.zip', ZipArchive::CREATE | ZipArchive::OVERWRITE); $z->addFromString('a', $_GET['how']); new Holder($z);
new Holder($f = fopen(__DIR__ . '/a.txt', 'w')); fwrite($f, $_GET['how']); unset($db, $z, $f); echo 'open';
if ($_GET['how'] === 'fatal') { eval('class Holder {}'); }";
    let next = "<?php $db = new PDO('sqlite:' . __DIR__ . '/data.db', null, null, [PDO::ATTR_TIMEOUT => 0]);
echo $db->query('SELECT count(*) FROM t')->fetchColumn(), $db->exec('DELETE FROM t WHERE n = 2; INSERT INTO t VALUES (2); DELETE FROM t'), ' ';
$z = new ZipArchive; echo $z->open(__DIR__ . '/a.zip') === true ? $z->getFromName('a') : 'none', ' ', file_get_contents(__DIR__ . '/a.txt');";
    let dir = site("left_open", &[("open.php", open), ("next.php", next)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for how in ["end", "fatal", "end"] {
        let body = fetch(serve.port, &format!("/open.php?how={how}")).1;
        assert!(body.starts_with("open"), "{body}");
        let body = fetch(serve.port, "/next.php").1;
        assert!(body.starts_with('0') && body.ends_with(&format!(" {how} {how}")), "{how}: {body}");
    }
}

/// A million objects, each holding the next, left at the end of a
/// request: freed one after another, not one inside the other, which would
/// take the worker's whole native stack.
#[test]
fn a_long_list_left_at_the_end_leaves_the_worker_serving() {
    let list = "<?php class N { public $next; public $prev; static $kept; }
$head = $o = new N; for ($i = 1; $i < 1000000; $i++) { $x = new N; $o->next = $x; if (isset($_GET['both'])) $x->prev = $o; $o = $x; }
unset($x, $o); if (isset($_GET['static'])) { N::$kept = $head; unset($head); } echo 'built';";
    let closures = "<?php $f = null; for ($i = 0; $i < 300000; $i++) { $f = function () use ($f) {}; } echo 'built';";
    let dir = site("long_list", &[("list.php", list), ("closures.php", closures)]);
    let serve = Serve::start_with(&dir, &["--workers", "1", "-d", "memory_limit=-1"]);
    for path in ["/list.php", "/list.php?both", "/list.php?static", "/closures.php", "/list.php"] {
        assert_eq!(fetch(serve.port, path).1, "built", "{path}");
    }
}

/// `p8 -S`: what a router leaves in the request's arrays is there for the
/// script that serves the request, objects too, whole; what else the
/// router made is freed.
#[test]
fn what_a_router_hands_on_outlives_its_request() {
    let router = "<?php class Node { public $name; public $me; public $list; } $o = new Node; $o->name = 'from the router'; $o->me = $o; $o->list = [$o, 'x' => ['y']];
$_SERVER['handed'] = $o; $_GET['all'] = ['in' => [$o]]; $other = new Node; $other->me = $other; return false;";
    let page = "<?php $o = $_SERVER['handed'] ?? null; echo $o?->name, ' ', $o?->me === $o ? 'same' : 'OTHER', ' ', $o?->list['x'][0], ' ', ($_GET['all']['in'][0] ?? null) === $o ? 'same' : 'OTHER';";
    let dir = site("router_objects", &[("router.php", router), ("page.php", page)]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
    command.args(["-S", "127.0.0.1:0", "-t", dir.to_str().expect("utf-8"), dir.join("router.php").to_str().expect("utf-8")]);
    let serve = Serve::spawn(command);
    for _ in 0..3 {
        assert_eq!(fetch(serve.port, "/page.php").1, "from the router same y same");
    }
}

/// A native executable's workers free the objects each request leaves too.
#[test]
fn a_native_worker_frees_the_objects_each_request_leaves() {
    let page = "<?php class N { public $me; public $pad; public $cb; }
function cycle($i) { $o = new N; $o->me = $o; $o->pad = [$i]; $o->cb = function () use ($o) { return $this ?? $o; }; return $i; }
function leave($n) { $s = 0; for ($i = 0; $i < $n; $i++) { $s = $s + cycle($i); } return $s; }
echo leave(6000);";
    let dir = site("native_leaves", &[("index.php", page)]);
    let exe = dir.with_file_name("native-leaves-app");
    native_executable(&dir, &exe);
    let mut native = serve_native(&exe, &dir, &["--workers", "1"]);
    let port = native.port;
    let request = |n: usize| (0..n).for_each(|_| assert_eq!(fetch(port, "/").1, "17997000"));
    request(5);
    let warm = resident_kib(native.child.id());
    request(30);
    let after = resident_kib(native.child.id());
    assert!(after <= warm + 8192, "resident memory grew from {warm} KiB to {after} KiB over 30 requests");
    assert!(native_entries(&mut native) >= 35, "{:?}", native.log());
}

/// Pages whose main script ends with `return false;`: what a router says
/// to `p8 -S`, and nothing to a server that has none. One keeps objects in
/// its own class's static property, one in cycles.
const RETURNS_FALSE: [(&str, &str); 2] = [
    (
        "singleton.php",
        "<?php class One { static $it; static $all = []; static $n = 1; public $me; public $pad;
static function get() { return self::$it ??= new self; }
static function fill($n) { for ($i = 0; $i < $n; $i++) { $o = new One; $o->pad = [$i]; self::$all[] = $o; } return $n; } }
echo One::$n, count(One::$all), var_export(One::$it, true), isset($left) ? 'left' : 'new';
One::get()->me = One::get(); One::$n = One::fill(6000); $left = $_GET['left'] = One::get(); return false;",
    ),
    (
        "cycles.php",
        "<?php class Two { public $me; public $pad; static $n = 1; }
function leave($n) { for ($i = 0; $i < $n; $i++) { $o = new Two; $o->me = $o; $o->pad = [$i]; } return $n; }
echo Two::$n, isset($_GET['left']) ? 'left' : 'new'; Two::$n = leave(6000); $_GET['left'] = $o = new Two; $o->me = $o; return false;",
    ),
];

/// One worker of `serve` answers each of `RETURNS_FALSE` as if it were the
/// first, again and again, its resident memory staying what it was.
fn returning_false_leaves_nothing(serve: &Serve) {
    for (page, first) in [("/singleton.php", "10NULLnew"), ("/cycles.php", "1new")] {
        let request = |n: usize| (0..n).for_each(|_| assert_eq!(fetch(serve.port, page).1, first));
        request(5);
        let warm = resident_kib(serve.child.id());
        request(30);
        let after = resident_kib(serve.child.id());
        assert!(after <= warm + 8192, "{page}: resident memory grew from {warm} KiB to {after} KiB over 30 requests");
    }
}

#[test]
fn a_page_that_returns_false_leaves_nothing() {
    let dir = site("returns_false", &RETURNS_FALSE);
    returning_false_leaves_nothing(&Serve::start_with(&dir, &["--workers", "1"]));
    // (`p8 -S` without a router script has none to say it to either.)
    let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
    command.args(["-S", "127.0.0.1:0", "-t", dir.to_str().expect("utf-8")]);
    returning_false_leaves_nothing(&Serve::spawn(command));
}

#[test]
fn a_native_page_that_returns_false_leaves_nothing() {
    let dir = site("native_returns_false", &RETURNS_FALSE);
    let exe = dir.with_file_name("native-returns-false-app");
    native_executable(&dir, &exe);
    let mut native = serve_native(&exe, &dir, &["--workers", "1"]);
    returning_false_leaves_nothing(&native);
    assert!(native_entries(&mut native) >= 70, "{:?}", native.log());
}

/// `p8 compile <dir> --native <exe> --serve`, with the runtime library the
/// gates build beside p8.
fn native_executable(dir: &Path, exe: &Path) {
    let host = Path::new(env!("CARGO_BIN_EXE_p8")).with_file_name("libp8_native.a");
    assert!(host.is_file(), "{} is missing: build it with `cargo build --release --locked -p p8-native`", host.display());
    let path = |p: &Path| p.to_str().expect("utf-8").to_string();
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", &path(dir), "--native", &path(exe), "--serve", "--native-host", &path(&host)]);
    assert!(out.status.success() && exe.is_file(), "{}{}", text(&out.stdout), text(&out.stderr));
}

/// `<exe> serve <dir>` of a native executable, on a free port, which says
/// when it stops how much machine code ran.
fn serve_native(exe: &Path, dir: &Path, extra: &[&str]) -> Serve {
    let mut command = Command::new(exe);
    command.args(["--native-counts", "serve", dir.to_str().expect("utf-8"), "--listen", "127.0.0.1:0"]).args(extra);
    Serve::spawn(command)
}

/// Stop a native server: how many times its machine code was entered.
fn native_entries(serve: &mut Serve) -> u64 {
    serve.terminate();
    assert_eq!(serve.exit_code(), Some(0), "{:?}", serve.log());
    let line = &serve.wait_for("p8 native: ", 1)[0];
    line.split(", ").find_map(|part| part.strip_suffix(" entries")).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("no count in {line:?}"))
}

/// A native executable's `serve` is `p8 serve`: every byte of its answers
/// but the date is the same (pages, a posted form's page, errors, a
/// redirect, files, hidden files, nothing there), request after request,
/// compiling nothing, with the pages' functions run as machine code. What
/// one request leaves (statics, globals, classes) no other sees.
#[test]
fn a_native_executable_serves_what_p8_serve_does() {
    let lib = "<?php
class Counter { public static $n = 0; static function up() { return ++self::$n; } }
function seen() { static $calls = 0; return ++$calls; }
function total($n) { $s = 0; for ($i = 0; $i < $n; $i++) { $s = $s + $i; } return $s; }
function page($title) { return \"<h1>\" . htmlspecialchars($title) . '</h1>' . total(1000) . ' ' . Counter::up() . ' ' . seen() . ' ' . (isset($GLOBALS['left']) ? 'left' : 'clean'); }
function fails($x) { if ($x) { throw new RuntimeException('no ' . $x); } return $x; }
function away() { header('Location: /elsewhere', true, 303); exit; }
";
    let files = [
        ("lib.php", lib),
        ("index.php", "<?php require __DIR__ . '/lib.php'; echo page($_GET['t'] ?? '<home>'), $_SERVER['PATH_INFO'] ?? ''; $left = 1;"),
        ("fails.php", "<?php require __DIR__ . '/lib.php'; try { fails('a'); } catch (RuntimeException $e) { echo $e->getMessage(); } fails('b');"),
        ("away.php", "<?php require __DIR__ . '/lib.php'; away();"),
        ("style.css", "body { color: red }"),
        (".env", "secret"),
    ];
    let dir = site("native", &files);
    let exe = dir.with_file_name("native-app");
    native_executable(&dir, &exe);
    let plain = Serve::start(&dir);
    let mut native = serve_native(&exe, &dir, &[]);
    let answer = |port: u16, path: &str| {
        let response = text(&raw(port, path));
        response.lines().filter(|l| !l.starts_with("Date: ")).collect::<Vec<_>>().join("\n")
    };
    let paths = ["/", "/?t=a%26b", "/deep/path", "/fails.php", "/away.php", "/style.css", "/.env", "/.p8/package", "/lib.php", "/none.txt"];
    for path in paths.iter().chain(&paths) {
        assert_eq!(answer(native.port, path), answer(plain.port, path), "{path}");
    }
    assert!(answer(native.port, "/").ends_with("<h1>&lt;home&gt;</h1>499500 1 1 clean"), "{}", answer(native.port, "/"));
    assert!(answer(native.port, "/fails.php").contains("Uncaught RuntimeException: no b"));
    assert_eq!(status(native.port, "/.env").0, 404);
    let ran = native.wait_for(" files compiled from source", 1);
    assert!(ran.iter().all(|line| line.contains(" - 0 files compiled from source")), "{ran:?}");
    assert!(native_entries(&mut native) >= 20, "{:?}", native.log());
}

/// Many requests at once on a native executable's workers, which share its
/// machine code: each gets its own answer.
#[test]
fn a_native_executables_workers_share_its_code() {
    let page = "<?php function work($n) { $s = 0; for ($i = 0; $i < 20000; $i++) { $s = ($s * 31 + $i + $n) % 1000003; } return $s; }
function text($n) { $t = ''; for ($i = 0; $i < 200; $i++) { $t .= $n . ','; } return md5($t); }
echo work((int) $_GET['n']), ' ', text($_GET['n']);";
    let dir = site("native_workers", &[("index.php", page)]);
    let exe = dir.with_file_name("native-workers-app");
    native_executable(&dir, &exe);
    let plain = Serve::start(&dir);
    let mut native = serve_native(&exe, &dir, &["--workers", "4"]);
    let want: Vec<String> = (0..8).map(|n| fetch(plain.port, &format!("/?n={n}")).1).collect();
    let port = native.port;
    let threads: Vec<_> = (0..8).map(|n| std::thread::spawn(move || (0..10).map(|_| fetch(port, &format!("/?n={n}")).1).collect::<Vec<_>>())).collect();
    for (thread, want) in threads.into_iter().zip(&want) {
        assert!(thread.join().expect("a client").iter().all(|got| got == want));
    }
    assert!(native_entries(&mut native) >= 160, "{:?}", native.log());
}

/// What ends a request inside machine code ends that request only, on a
/// native executable's one worker: past max_execution_time, past the hard
/// limit in a runaway recursion (under the default limit and a small one:
/// nothing is sent, the worker is replaced), an exit().
#[test]
fn a_request_that_dies_in_machine_code_leaves_its_worker_serving() {
    let files = [
        ("loop.php", "<?php function spin() { $i = 0; while (true) { $i = $i + 1; } } echo 'looping '; spin();"),
        ("forever.php", "<?php function forever($n) { return forever($n + 1) + 1; } echo forever(0);"),
        ("hard.php", PAST_HARD),
        ("small.php", SMALL),
        ("exit.php", "<?php function leave($n) { if ($n) { return leave($n - 1); } echo 'bye'; exit(3); } leave(5);"),
    ];
    let dir = site("native_dies", &files);
    let exe = dir.with_file_name("native-dies-app");
    native_executable(&dir, &exe);
    let mut native = serve_native(&exe, &dir, &["--workers", "1", "-d", "max_execution_time=2"]);
    let port = native.port;
    let small = || assert_eq!(fetch(port, "/small.php").1, "small 100");
    let started = Instant::now();
    assert!(fetch(port, "/loop.php").1.contains("Maximum execution time of 2 seconds exceeded"));
    assert!(started.elapsed() < Duration::from_secs(10));
    small();
    for dies in ["/forever.php", "/hard.php"] {
        assert!(raw(port, dies).is_empty(), "{dies}");
        native.wait_for(&format!("GET {dies} - past the hard memory limit"), 1);
        small();
    }
    assert_eq!(fetch(port, "/exit.php").1, "bye");
    small();
    assert!(native_entries(&mut native) >= 400, "{:?}", native.log());
}

/// A file edited after `p8 compile` is served with its new code (never
/// machine code); the executable itself, inside the served folder, is not
/// served, nor is a link to it; and without `serve` it says how it is run.
#[test]
fn a_native_server_runs_edited_files_and_does_not_serve_itself() {
    let dir = site("native_edited", &[("index.php", "<?php function f() { return 'old'; } echo f();"), ("notes.txt", "notes")]);
    let exe = dir.join("app");
    native_executable(&dir, &exe);
    #[cfg(unix)]
    std::os::unix::fs::symlink("app", dir.join("link")).expect("link");
    let mut native = serve_native(&exe, &dir, &[]);
    assert_eq!(native.get("/index.php").0, "old");
    for path in ["/app", "/link", "/./app"] {
        assert_eq!(status(native.port, path).0, 404, "{path}");
    }
    assert_eq!(status(native.port, "/notes.txt"), (200, "notes".to_string()));
    std::fs::write(dir.join("index.php"), "<?php function f() { return 'new'; } echo f();").expect("edit");
    let (body, line) = native.get("/index.php");
    assert_eq!((body.as_str(), compiled(&line)), ("new", 1));
    assert_eq!(native_entries(&mut native), 1);
    for wrong in [&["index.php"][..], &["serve", "--workers", "0"], &[]] {
        let out = run(exe.to_str().expect("utf-8"), wrong);
        assert_eq!(out.status.code(), Some(64), "{wrong:?}");
        assert!(text(&out.stderr).starts_with("usage: <this executable> serve [dir]"), "{}", text(&out.stderr));
    }
}

/// What the page prints, how many files it read, how many it compiled.
fn page(serve: &Serve, path: &str) -> (String, usize, usize) {
    let (body, line) = serve.get(path);
    (body, read(&line), compiled(&line))
}

/// Past the time in which a file can change and keep its times.
fn settle() {
    std::thread::sleep(Duration::from_millis(2100));
}

/// `file` given the modification time `time`.
fn set_modified(file: &Path, time: std::time::SystemTime) {
    std::fs::File::options().write(true).open(file).expect("open").set_modified(time).expect("set the time");
}

const CHECKED: [(&str, &str); 2] = [("index.php", "<?php require __DIR__ . '/lib.php'; require_once __DIR__ . '/lib.php'; echo v();"), ("lib.php", "<?php function v() { return 'v1'; }")];

/// The site `CHECKED`, served by one worker as `serve` does unless told
/// otherwise: a request reads no file that is as it was, and runs the new
/// code of one that changed, however it changed.
fn changed_files_are_seen(serve: &Serve, dir: &Path) {
    let lib = dir.join("lib.php");
    let known = |what: &str, body: &str| {
        settle();
        let _ = serve.get("/");
        assert_eq!(page(serve, "/"), (body.to_string(), 0, 0), "{what}: known, so not read");
    };
    assert_eq!(serve.get("/").0, "v1");
    known("as it was at the start", "v1");

    std::fs::write(&lib, "<?php function v() { return 'version 2'; }").expect("edit");
    assert_eq!(page(serve, "/"), ("version 2".into(), 1, 1), "another size");
    known("another size", "version 2");

    let time = std::fs::metadata(&lib).expect("lib.php").modified().expect("a time");
    std::fs::write(&lib, "<?php function v() { return 'version 3'; }").expect("edit");
    assert_eq!(page(serve, "/"), ("version 3".into(), 1, 1), "the same size");
    known("the same size", "version 3");

    std::fs::write(&lib, "<?php function v() { return 'version 4'; }").expect("edit");
    set_modified(&lib, time);
    assert_eq!(page(serve, "/"), ("version 4".into(), 1, 1), "the same size and an old time");
    known("the same size and an old time", "version 4");

    // The same size and time from the start: only the inode (and its
    // ctime) is another.
    let new = dir.join("new");
    std::fs::write(&new, "<?php function v() { return 'version 5'; }").expect("write");
    set_modified(&new, time);
    std::fs::rename(&new, &lib).expect("replace");
    assert_eq!(page(serve, "/"), ("version 5".into(), 1, 1), "replaced by rename");
    known("replaced by rename", "version 5");

    // Written again as it was: read, but it is the same code.
    set_modified(&lib, std::time::SystemTime::now());
    assert_eq!(page(serve, "/"), ("version 5".into(), 1, 0), "touched");
    known("touched", "version 5");

    let source = std::fs::read(&lib).expect("lib.php");
    std::fs::remove_file(&lib).expect("delete");
    let body = serve.get("/").0;
    assert!(body.contains("Failed opening required") && !body.contains("version"), "deleted: {body}");
    std::fs::write(&lib, source).expect("put back");
    assert_eq!(page(serve, "/"), ("version 5".into(), 1, 0), "put back");
    known("put back", "version 5");

    // The page itself.
    std::fs::write(dir.join("index.php"), "<?php require __DIR__ . '/lib.php'; echo v(), '!';").expect("edit");
    assert_eq!(page(serve, "/"), ("version 5!".into(), 1, 1), "the script itself");
    known("the script itself", "version 5!");
}

#[test]
fn a_changed_file_is_seen_and_no_other_is_read() {
    // From the package, and from source.
    for packaged in [true, false] {
        let dir = site(&format!("checked_{packaged}"), &CHECKED);
        if packaged {
            let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
            assert!(out.status.success(), "{}", text(&out.stderr));
        }
        let serve = Serve::start_with(&dir, &["--workers", "1"]);
        assert_eq!(page(&serve, "/"), ("v1".into(), 2, if packaged { 0 } else { 2 }), "each is read once to begin with");
        changed_files_are_seen(&serve, &dir);
    }
}

#[test]
fn a_native_server_sees_a_changed_file_and_reads_no_other() {
    let dir = site("checked_native", &CHECKED);
    let exe = dir.with_file_name("checked_native_app");
    native_executable(&dir, &exe);
    changed_files_are_seen(&serve_native(&exe, &dir, &["--workers", "1"]), &dir);
}

/// A file edited as soon as it was read, again and again, its size the
/// same: the times of two edits can be one, so a file that just changed
/// is not taken by its times.
#[test]
fn an_edit_right_after_a_request_is_seen() {
    let source = |n: usize| format!("<?php echo {n};");
    let dir = site("edited_at_once", &[("index.php", &source(1000))]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    for n in 1001..1301 {
        std::fs::write(dir.join("index.php"), source(n)).expect("edit");
        assert_eq!(fetch(serve.port, "/").1, n.to_string());
    }
}

/// Same-second same-size in-place edits of an *included* absolute file
/// (`require __DIR__ . '/lib.php'`) on 1 worker are seen immediately.
#[test]
fn an_included_file_edited_right_after_a_request_is_seen() {
    let lib = |n: usize| format!("<?php return {n};");
    let dir = site("included_edited_at_once", &[("index.php", "<?php echo require __DIR__ . '/lib.php';"), ("lib.php", &lib(1000))]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for n in 1001..1101 {
        std::fs::write(dir.join("lib.php"), lib(n)).expect("edit");
        assert_eq!(fetch(serve.port, "/").1, n.to_string());
    }
}

/// `--package-check trust` serves packaged files from the package without
/// re-reading while still detecting immediate edits to unpackaged files.
#[test]
fn trust_package_keeps_packaged_and_sees_unpackaged_edits() {
    let dir = site(
        "trust_mixed",
        &[
            ("index.php", "<?php echo (require __DIR__ . '/pkg.php'), ':', (require __DIR__ . '/dyn.php');"),
            ("pkg.php", "<?php return 'pkg1';"),
        ],
    );
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    std::fs::write(dir.join("dyn.php"), "<?php return 'dyn1';").expect("write dyn");

    let serve = Serve::start_with(&dir, &["--workers", "1", "--package-check", "trust"]);
    assert_eq!(fetch(serve.port, "/").1, "pkg1:dyn1");

    // Edit both in place: packaged file stays pkg1 under trust; unpackaged file sees dyn2 immediately.
    std::fs::write(dir.join("pkg.php"), "<?php return 'pkg2';").expect("edit pkg");
    std::fs::write(dir.join("dyn.php"), "<?php return 'dyn2';").expect("edit dyn");
    assert_eq!(fetch(serve.port, "/").1, "pkg1:dyn2");

    std::fs::write(dir.join("dyn.php"), "<?php return 'dyn3';").expect("edit dyn");
    assert_eq!(fetch(serve.port, "/").1, "pkg1:dyn3");
}

/// A deploy: the link a site is reached through is switched to another
/// folder, whose files have the size and the times of the old ones.
#[cfg(unix)]
#[test]
fn a_link_switched_to_another_folder_is_followed_at_once() {
    let dir = site("switched", &[]);
    let time = std::time::SystemTime::now() - Duration::from_secs(1000);
    for release in ["a", "b"] {
        std::fs::create_dir(dir.join(release)).expect("release");
        for (file, source) in [("index.php", "<?php require 'lib.php'; echo basename(__DIR__), v();".to_string()), ("lib.php", format!("<?php function v() {{ return '{release}'; }}"))] {
            std::fs::write(dir.join(release).join(file), source).expect("write");
            set_modified(&dir.join(release).join(file), time);
        }
    }
    let switch = |release: &str| {
        std::os::unix::fs::symlink(release, dir.join("next")).expect("link");
        std::fs::rename(dir.join("next"), dir.join("current")).expect("switch");
    };
    switch("a");
    settle();
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    assert_eq!([page(&serve, "/current/index.php"), page(&serve, "/current/index.php")], [("aa".into(), 2, 2), ("aa".into(), 0, 0)]);
    switch("b");
    assert_eq!([page(&serve, "/current/index.php"), page(&serve, "/current/index.php")], [("bb".into(), 2, 2), ("bb".into(), 0, 0)]);
    switch("a");
    assert_eq!(page(&serve, "/current/index.php"), ("aa".into(), 0, 0), "back to files it knows");
}

/// Two folders whose files are the same files (hard links), so only the
/// path tells them apart, and `lib` a folder, then a link to the other one.
/// `swap` is what makes it one, as a shell runs it.
#[cfg(unix)]
fn two_libs(name: &str, index: &str) -> (PathBuf, String) {
    let dir = site(name, &[("index.php", index)]);
    for lib in ["lib", "lib2"] {
        std::fs::create_dir(dir.join(lib)).expect("folder");
    }
    std::fs::write(dir.join("lib/x.php"), "<?php echo basename(__DIR__), basename(dirname(__FILE__)), ' ';").expect("write");
    std::fs::hard_link(dir.join("lib/x.php"), dir.join("lib2/x.php")).expect("link");
    settle();
    let swap = format!("cd '{}' && mv lib old && ln -s lib2 lib", dir.display());
    (dir, swap)
}

/// What a request learnt of the folders is forgotten with it.
#[cfg(unix)]
#[test]
fn a_folder_replaced_between_two_requests_is_seen_by_the_next() {
    for packaged in [false, true] {
        let (dir, swap) = two_libs(if packaged { "replaced_packaged" } else { "replaced" }, "<?php foreach ([1, 2] as $n) include __DIR__ . '/lib/x.php';");
        if packaged {
            let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
            assert!(out.status.success(), "{}", text(&out.stderr));
        }
        let serve = Serve::start_with(&dir, &["--workers", "1"]);
        assert_eq!(serve.get("/").0, "liblib liblib ");
        assert!(run("sh", &["-c", &swap]).status.success());
        assert_eq!(serve.get("/").0, "lib2lib2 lib2lib2 ");
    }
}

/// A command may move any folder: as it runs, and long after it was
/// started. An include after one looks at every folder again.
#[cfg(unix)]
#[test]
fn a_folder_replaced_by_a_command_is_seen_in_the_same_request() {
    let index = |command: &str| {
        format!(
            r#"<?php
$x = __DIR__ . '/lib/x.php';
include $x;
$swap = file_get_contents(__DIR__ . '/swap');
{command}
for ($i = 0; $i < 1000 && !@readlink(__DIR__ . '/lib'); $i++) usleep(10000);
include $x;"#
        )
    };
    for (name, command) in [
        ("by_exec", "exec($swap);"),
        ("by_backticks", "`$swap`;"),
        // (Nothing it does is there yet at the include in between.)
        ("by_shell_later", "$p = proc_open('sleep 0.3; ' . $swap, [], $pipes); include $x;"),
        ("by_program_later", "$p = proc_open(['sh', '-c', 'sleep 0.3; ' . $swap], [], $pipes); include $x;"),
    ] {
        let (dir, swap) = two_libs(name, &index(command));
        std::fs::write(dir.join("swap"), swap).expect("write");
        let serve = Serve::start_with(&dir, &["--workers", "1"]);
        let between = if name.ends_with("later") { "liblib " } else { "" };
        assert_eq!(serve.get("/").0, format!("liblib {between}lib2lib2 "), "{name}");
    }
}

/// Another process moves the folder: seen once the script asks for it.
#[cfg(unix)]
#[test]
fn clearstatcache_true_has_the_folders_looked_at_again() {
    let (dir, swap) = two_libs(
        "cleared",
        "<?php
$x = __DIR__ . '/lib/x.php';
include $x;
touch(__DIR__ . '/ready');
for ($i = 0; $i < 1000 && !@readlink(__DIR__ . '/lib'); $i++) usleep(10000);
clearstatcache(true);
include $x;",
    );
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    let mover = std::thread::spawn({
        let ready = dir.join("ready");
        move || {
            let started = Instant::now();
            while !ready.exists() && started.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(run("sh", &["-c", &swap]).status.success());
        }
    });
    assert_eq!(serve.get("/").0, "liblib lib2lib2 ");
    mover.join().expect("moved");
}

/// Only a regular file is one to include: a pipe is not opened (nothing
/// would ever write to it).
#[cfg(unix)]
#[test]
fn a_pipe_is_not_included() {
    let dir = site("pipe", &[("index.php", "<?php var_dump(@include __DIR__ . '/pipe.php');")]);
    assert!(run("mkfifo", &[dir.join("pipe.php").to_str().expect("utf-8")]).status.success());
    assert_eq!(Serve::start(&dir).get("/").0, "bool(false)\n");
}

/// `--package-check hash` reads every file for every request; `trust`
/// looks at no packaged file (an edit isn't seen), and at others as `stat`.
#[test]
fn a_server_checks_its_files_as_it_is_told() {
    let mut files = CHECKED.to_vec();
    files.push(("more.php", "<?php echo 'more';"));
    let dir = site("told", &files);
    let out = run(env!("CARGO_BIN_EXE_p8"), &["compile", dir.to_str().expect("utf-8")]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    std::fs::write(dir.join("late.php"), "<?php echo 'late';").expect("a file the package has not");
    settle();
    let [hash, trust] = ["hash", "trust"].map(|check| Serve::start_with(&dir, &["--workers", "1", "--package-check", check]));
    for _ in 0..2 {
        assert_eq!(page(&hash, "/"), ("v1".into(), 2, 0));
        assert_eq!(page(&trust, "/"), ("v1".into(), 0, 0));
    }
    assert_eq!([page(&trust, "/late.php"), page(&trust, "/late.php")], [("late".into(), 1, 1), ("late".into(), 0, 0)]);
    std::fs::write(dir.join("lib.php"), "<?php function v() { return 'v2'; }").expect("edit");
    std::fs::write(dir.join("late.php"), "<?php echo 'edit';").expect("edit");
    assert_eq!(page(&hash, "/"), ("v2".into(), 2, 1));
    assert_eq!(page(&trust, "/"), ("v1".into(), 0, 0));
    assert_eq!(page(&trust, "/late.php"), ("edit".into(), 1, 1));
}

/// The cookie of a new session, under `p8 serve` and `p8 -S`: PHP 8.6's
/// defaults (a made-up id is replaced; HttpOnly; SameSite=Lax), each turned
/// off by `-d` and by session_start()'s options. The expected headers are
/// what `php -S` of PHP 8.6.1 sends for the same script and settings.
#[test]
fn a_session_cookie_has_php_8_6_s_defaults() {
    let script = "<?php session_id('made-up'); session_start(isset($_GET['off']) ? ['use_strict_mode' => 0, 'cookie_httponly' => 0, 'cookie_samesite' => ''] : []);
echo session_id(); session_destroy();";
    let dir = site("session_cookie", &[("index.php", script)]);
    let doc = dir.to_str().expect("utf-8");
    let start = |extra: &[&str]| {
        let mut built_in = Command::new(env!("CARGO_BIN_EXE_p8"));
        built_in.args(["-S", "127.0.0.1:0", "-t", doc]).args(extra);
        [Serve::start_with(&dir, extra), Serve::spawn(built_in)]
    };
    let cookie = |port: u16, path: &str| {
        let (head, id, _) = fetch(port, path);
        let cookies: Vec<&str> = head.lines().filter(|l| l.starts_with("Set-Cookie: ")).collect();
        assert_eq!(cookies.len(), 1, "{head}");
        (cookies[0].replace(&id, "ID"), id == "made-up")
    };
    let off = ("Set-Cookie: PHPSESSID=ID; path=/".to_string(), true);
    for serve in start(&[]) {
        assert_eq!(cookie(serve.port, "/index.php"), ("Set-Cookie: PHPSESSID=ID; path=/; HttpOnly; SameSite=Lax".to_string(), false));
        assert_eq!(cookie(serve.port, "/index.php?off=1"), off);
    }
    for serve in start(&["-d", "session.use_strict_mode=0", "-d", "session.cookie_httponly=0", "-d", "session.cookie_samesite="]) {
        assert_eq!(cookie(serve.port, "/index.php"), off);
    }
}

/// parse_str() and mb_parse_str() leave out the names that PHP leaves out,
/// in a request too.
#[test]
fn parse_str_reads_names_within_the_requests_limits() {
    let names = r#"<?php
function levels($v) { $n = 0; while (is_array($v)) { $n++; $v = reset($v); } return $n; }
foreach (['parse_str', 'mb_parse_str'] as $f) {
    $f(file_get_contents('php://input'), $o);
    echo implode(',', array_keys($o)), ' ', levels($o), "\n";
}
"#;
    let dir = site("names", &[("names.php", names), ("page.php", "<?php echo 'page';")]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    // What PHP 8.6.1's own server answers.
    for (levels, expected) in [(64, "a,z 65\na,z 65\n"), (65, "z 1\nz 1\n"), (200_000, "z 1\nz 1\n")] {
        let body = format!("a{}=1&z=2", "[]".repeat(levels));
        let mut stream = TcpStream::connect(("127.0.0.1", serve.port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
        write!(stream, "PUT /names.php HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}", body.len()).expect("send");
        assert_eq!(fetch(serve.port, "/page.php").1, "page");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("a whole response");
        assert_eq!(text(&response).split_once("\r\n\r\n").expect("a head and a body").1, expected, "{levels} levels");
    }
}

/// unserialize() keeps to unserialize_max_depth in a request too.
#[test]
fn unserialize_keeps_to_its_maximum_depth_in_a_request() {
    let read = r#"<?php
ini_set('display_errors', 0);
function levels($v) { $n = 0; while (is_array($v)) { $n++; $v = reset($v); } return $n; }
echo json_encode(levels(unserialize(file_get_contents('php://input')))), ' ', strlen(error_get_last()['message'] ?? '') > 0 ? 'refused' : 'read';
"#;
    let dir = site("max_depth", &[("read.php", read), ("page.php", "<?php echo 'page';")]);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    for (levels, expected) in [(4096, "4096 read"), (4097, "0 refused"), (200_000, "0 refused")] {
        let body = format!("{}i:1;{}", "a:1:{i:0;".repeat(levels), "}".repeat(levels));
        let mut stream = TcpStream::connect(("127.0.0.1", serve.port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
        write!(stream, "PUT /read.php HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).expect("send");
        assert_eq!(fetch(serve.port, "/page.php").1, "page");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("a whole response");
        assert_eq!(text(&response).split_once("\r\n\r\n").expect("a head and a body").1, expected, "{levels} levels");
    }
}

/// No built-in class of any extension p8 loads has a static property: a
/// worker keeps these classes from request to request, and what one
/// request wrote to a static property the next would read.
#[test]
fn no_built_in_class_has_a_static_property() {
    let mut isolate = p8::Platform::new(&php_cli::extensions(true)).new_isolate();
    let classes = isolate.built_in_statics();
    // (Always there, reflection's, two extensions', an enum: all are gone over.)
    for name in ["Closure", "ReflectionMethod", "DOMDocument", "PDO", "RoundingMode"] {
        assert!(classes.iter().any(|(n, _)| n == name), "{name} is not among {}", classes.len());
    }
    let wrong: Vec<_> = classes.iter().filter(|(_, statics)| *statics != Some(0)).collect();
    assert!(wrong.is_empty(), "static properties (None: the class cannot be made): {wrong:?}");
}

/// The built-in classes a request made (reflection's, the extensions':
/// made when first wanted) are its worker's from then on, and no request
/// can change what a later one sees of them: not by giving a name they
/// extend to a class of its own first, nor by writing to all it can reach
/// of them. `look.php` prints all a request can see of them; it is asked
/// for on a worker nothing ran on, and after each of the others.
#[test]
fn a_built_in_class_kept_for_the_next_request_is_as_new() {
    let look = r#"<?php
$out = '';
foreach (['ReflectionMethod', 'ReflectionNamedType', 'ReflectionEnumBackedCase', 'SplObjectStorage', 'ArrayObject', 'SplFixedArray', 'DateTimeImmutable', 'DatePeriod', 'DOMDocument', 'RoundingMode', 'Fiber', 'WeakMap', 'SplPriorityQueue', 'RecursiveArrayIterator', 'PDO'] as $name) {
    $c = new ReflectionClass($name);
    $out .= $c->getName() . ' < ' . implode(' < ', class_parents($name)) . ' : ' . implode(',', class_implements($name)) . "\n";
    foreach ($c->getMethods() as $m) $out .= $m->class . '::' . $m->name . $m->getNumberOfParameters() . ($m->isDeprecated() ? 'D' : '') . ' ';
    $out .= "\n" . var_export($c->isEnum() ? array_map(fn($x) => $x->name, $name::cases()) : $c->getConstants(), true);
    $out .= json_encode([$c->getDefaultProperties(), $c->getStaticProperties(), count($c->getAttributes()), $c->isFinal(), $c->isInternal(), get_class_vars($name)], JSON_PARTIAL_OUTPUT_ON_ERROR) . "\n";
}
$a = new ArrayObject([1, 2]); $s = new SplObjectStorage; $s[$a] = 1; $w = new WeakMap;
$out .= count($a) . count($s) . count($w) . json_encode(get_object_vars($a)) . (new DateTimeImmutable('2026-01-02 UTC'))->format(DateTimeInterface::ATOM);
echo $out, class_exists('Mine') || class_exists('Another') ? ' theirs' : ' ', implode(' ', array_filter(get_declared_classes(), fn($c) => !(new ReflectionClass($c))->isInternal()));
"#;
    let taken = r#"<?php
class Mine { public static $n = 1; public $mine = 'mine'; const MINE = 1; function mine() {} }
interface Marker { const MARK = 1; }
foreach (['ReflectionFunctionAbstract', 'ReflectionType', 'ReflectionClassConstant', 'DOMNode', 'ArrayIterator', 'SplHeap'] as $n) @class_alias('Mine', $n);
foreach (['Reflector', 'SplObserver', 'RecursiveIterator', 'SeekableIterator'] as $n) @class_alias('Marker', $n);
foreach (['ReflectionMethod', 'ReflectionNamedType', 'ReflectionEnumBackedCase', 'DOMDocument', 'RecursiveArrayIterator', 'SplPriorityQueue', 'SplMinHeap', 'SplObjectStorage'] as $n) class_exists($n);
echo implode(',', class_parents('ReflectionMethod')), ' ', implode(',', class_parents('DOMDocument'));
"#;
    let changed = r#"<?php
$refused = 0;
function attempt($f) { try { $f(); } catch (Throwable $e) { $GLOBALS['refused']++; } }
foreach (['ReflectionMethod', 'SplObjectStorage', 'ArrayObject', 'DateTimeImmutable', 'DatePeriod', 'RoundingMode', 'DOMDocument'] as $n) {
    $c = new ReflectionClass($n);
    attempt(function () use ($c) { $c->setStaticPropertyValue('x', 1); });
    attempt(function () use ($n) { $n::$x = 1; });
    foreach ($c->getConstants() as $v) { if (is_array($v)) { $v[] = 1; } elseif (is_string($v)) { $v[0] = 'X'; $v .= 'more'; } }
    $d = $c->getDefaultProperties(); foreach ($d as &$v) $v = 'changed'; unset($v);
}
#[AllowDynamicProperties] class Sub extends ArrayObject { public static $kept = []; public $own = 1; function count(): int { return 99; } const ATOM = 'mine'; }
Sub::$kept[] = new Sub([1]); Sub::$kept[0]->dynamic = Sub::$kept;
$s = new SplObjectStorage; $s[$s] = $s;
class_alias('ArrayObject', 'Another');
$f = new Fiber(function () { Fiber::suspend(1); }); $f->start();
$w = new WeakMap; $w[RoundingMode::HalfOdd] = $w; $w[$s] = 1;
echo $refused, ' ', count(Sub::$kept[0]), ' ', count($w);
"#;
    let dir = site("kept_built_ins", &[("look.php", look), ("taken.php", taken), ("changed.php", changed)]);
    let fresh = fetch(Serve::start_with(&dir, &["--workers", "1"]).port, "/look.php").1;
    assert!(fresh.contains("ReflectionMethod < ReflectionFunctionAbstract : Reflector\n") && fresh.ends_with("+00:00 "), "{fresh}");
    // `taken` first, on a worker that has made none of them yet; then both again on one that has.
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for _ in 0..2 {
        let parents = fetch(serve.port, "/taken.php").1;
        assert_eq!(fetch(serve.port, "/look.php").1, fresh);
        assert_eq!(parents, "ReflectionFunctionAbstract DOMNode");
        assert_eq!(fetch(serve.port, "/changed.php").1, "14 99 2");
        assert_eq!(fetch(serve.port, "/look.php").1, fresh);
    }
}

/// request_parse_body() against PHP 8.6.1: `request_parse_body/php.out` is
/// what its built-in server answered, each answer under the request
/// (`== METHOD TYPE QUERY`) it is for, all to `page.php`; from a line
/// `=== name=value` on, a server run with `-d name=value`; from
/// `=== router.php`, one with that router. A query's `body` is how long the
/// body is made (or `line`), its `to` a file asked for in place of `page.php`.
#[test]
fn a_page_parses_the_body_of_any_request() {
    let form = "x=1&y[]=2&y[]=3+4&z%5B1%5D=%26";
    let parts = |pad: usize| {
        let first = format!("one{}", "e".repeat(pad));
        let parts = [("name=\"a[k]\"", "", first.as_str()), ("name=\"b\"", "", "two"), ("name=\"f\"; filename=\"n.txt\"", "Content-Type: text/plain\r\n", "file data")];
        let parts: String = parts.iter().map(|(name, more, data)| format!("--XX\r\nContent-Disposition: form-data; {name}\r\n{more}\r\n{data}\r\n")).collect();
        parts + "--XX--\r\n"
    };
    let recorded = include_str!("request_parse_body/php.out");
    let dir = site("request_parse_body", &[("page.php", include_str!("request_parse_body/page.php")), ("router.php", include_str!("request_parse_body/router.php")), ("plain.txt", "plain\n")]);
    let page = dir.join("page.php").display().to_string();
    let start = |with: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_p8"));
        if with.contains('=') {
            command.args(["-d", with]);
        }
        command.args(["-S", "127.0.0.1:0", "-t"]).arg(&dir);
        if with.ends_with(".php") {
            command.arg(dir.join(with));
        }
        Serve::spawn(command)
    };
    let mut serve = start("");
    let mut answers = String::new();
    for line in recorded.lines() {
        if let Some(setting) = line.strip_prefix("=== ") {
            serve = start(setting);
            answers += &format!("{line}\n");
        }
        let Some(request) = line.strip_prefix("== ") else { continue };
        let (method, rest) = request.split_once(' ').expect("a method");
        let (content_type, query) = rest.rsplit_once(' ').expect("a type and a query");
        let of = |name: &str| query.split('&').find_map(|q| q.strip_prefix(name));
        let size = of("body=").filter(|n| *n != "line").map_or(0, |n| n.parse::<usize>().expect("a size"));
        let body = match size {
            _ if content_type.starts_with("multipart") => parts(size.saturating_sub(parts(0).len())),
            0 if of("body=").is_some() => format!("abc\n{}z=2", "a".repeat(8188)),
            0 => form.to_string(),
            n => format!("x=1&y={}&z=2", "a".repeat(n - 10)),
        };
        let path = of("to=").unwrap_or("page.php");
        let mut stream = TcpStream::connect(("127.0.0.1", serve.port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
        let length = body.len();
        write!(stream, "{method} /{path}?{query} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\r\n{body}").expect("send");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("a whole response within 20 s");
        let response = text(&response);
        let (_, body) = response.split_once("\r\n\r\n").expect("a head and a body");
        answers += &format!("== {request}\n{}", body.replace(&page, "PAGE"));
    }
    assert_eq!(answers, recorded);
}

/// A class a request linked is its worker's from then on, and each request
/// still sees it as its own declaration makes it: its static properties as
/// declared (those that code gives too: here by a constant and an enum
/// case of the request's own), its parent the one this request declared,
/// and not there before its declaration ran, however the last one ended.
#[test]
fn a_class_kept_for_the_next_request_is_as_declared() {
    let lib = r#"<?php
define('GIVEN', $_GET['given'] ?? 'none');
enum Suit { case Hearts; case Spades; public static function pick() { return GIVEN === 'b' ? self::Spades : self::Hearts; } }
trait Counts { public static $n = 1; public static $of = GIVEN; static function up() { static $calls = 0; return ++self::$n . ++$calls; } }
class Base { use Counts; public static $list = ['a']; public static ?object $o = null; public static int $typed; public static $case = Suit::Hearts; public $own = GIVEN; const C = GIVEN; }
class Sub extends Base { public static $mine = [GIVEN]; }
class Other { use Counts; }
"#;
    let look = r#"<?php
echo class_exists('Base', false) ? 'early ' : '';
require 'lib.php';
if (GIVEN === 'b') { class Which { const IS = 'first'; } } else { class Which extends Base { const IS = 'second'; } }
class Last extends Which { }
echo json_encode([Base::$n, Sub::$of, Base::$list, Sub::$o, isset(Base::$typed), Base::$case === Suit::Hearts, Sub::$mine, (new Sub)->own, Sub::C, Other::$n, Last::IS, class_parents('Last'), Sub::up(), Suit::pick()->name]);
Base::$n = 50; Sub::$of = 'changed'; Base::$list[] = new Sub; Sub::$o = new Sub; Base::$typed = 7; Base::$case = Sub::$o; Sub::$mine[0] = Base::$list; Other::$n = 9;
Base::$o->own = Base::$list;
if (isset($_GET['end'])) { return match ($_GET['end']) { 'false' => false, 'exit' => exit, 'fatal' => (function () { ini_set('display_errors', 0); undefined_function(); })(), 'compile' => (function () { ini_set('display_errors', 0); require 'broken.php'; })() }; }
"#;
    let dir = site("kept_classes", &[("lib.php", lib), ("look.php", look), ("broken.php", "<?php class {"), ("alone.php", "<?php echo (int) class_exists('Base'), (int) class_exists('Which');")]);
    let fresh = |path: &str| fetch(Serve::start_with(&dir, &["--workers", "1"]).port, path).1;
    let (a, b) = (fresh("/look.php?given=a"), fresh("/look.php?given=b"));
    assert_eq!(a, r#"[1,"a",["a"],null,false,true,["a"],"a","a",1,"second",{"Which":"Which","Base":"Base"},"21","Hearts"]"#);
    assert_eq!(b, r#"[1,"b",["a"],null,false,true,["b"],"b","b",1,"first",{"Which":"Which"},"21","Spades"]"#);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for end in ["", "&end=false", "&end=exit", "&end=fatal", "&end=compile", ""] {
        assert_eq!(fetch(serve.port, &format!("/look.php?given=a{end}")).1, a, "{end}");
        assert_eq!(fetch(serve.port, "/alone.php").1, "00", "{end}");
        assert_eq!(fetch(serve.port, &format!("/look.php?given=b{end}")).1, b, "{end}");
        fetch(serve.port, "/broken.php");
    }
    // An edited file's classes are new ones, and so are those that extend them.
    // (`a_kept_classes_code_runs_again_in_each_request` has what code gives.)
    std::fs::write(dir.join("lib.php"), lib.replace("['a']", "['edited']").replace("trait Counts { public static $n = 1", "trait Counts { public static $n = 5")).expect("edited");
    let edited = fetch(serve.port, "/look.php?given=a").1;
    assert_eq!(edited, a.replace(r#"[1,"a",["a"]"#, r#"[5,"a",["edited"]"#).replace(r#""a",1,"#, r#""a",5,"#).replace("21", "61"));
    assert_eq!(fetch(serve.port, "/look.php?given=a").1, edited);
}

/// What code gives a kept class is each request's own: an enum case is an
/// object of the request (emptied when it ends), and a constant can have
/// another value in the next. So the code of its static properties, class
/// constants and instance defaults, of its attributes' arguments and its
/// methods' defaults and static variables, runs again in each.
#[test]
fn a_kept_classes_code_runs_again_in_each_request() {
    let lib = r#"<?php
enum Suit: string { case Hearts = 'H'; case Spades = 'S'; const TOP = self::Spades; }
#[Attribute] class Tag { function __construct(public $case, public $foo) { } }
trait Holds { public static $traitCase = Suit::Hearts; public static $traitMap = [FOO => Suit::Spades]; public $traitOwn = [FOO => Suit::Hearts]; const TRAIT_MAP = [FOO => Suit::Spades]; }
#[Tag(Suit::Hearts, FOO)] class Base {
    use Holds;
    public static $case = Suit::Hearts; public static $map = [FOO => 1]; public static $cases = ['x' => [Suit::Hearts, FOO]];
    const CASE = Suit::Hearts; const MAP = [FOO => 1]; const CASES = [FOO => Suit::TOP];
    public $ownCase = Suit::Hearts; public $ownMap = [FOO => 1]; public $ownCases = [self::CASES, FOO];
    #[Tag(Suit::TOP, [FOO])] function f($case = Suit::Hearts, $map = [FOO => self::CASE]) { static $kept = [FOO => Suit::Spades]; $was = $kept; $kept = 'changed'; return [$case, $map, $was]; }
}
class Sub extends Base { public static $again = [parent::CASE, FOO]; const AGAIN = [parent::MAP, Suit::Hearts]; public $more = self::AGAIN; }
"#;
    let look = r#"<?php
define('FOO', $_GET['foo']);
require 'lib.php';
// Each case by its name and value, and whether it is this request's own.
function show($v) { return $v instanceof Suit ? $v->name . $v->value . ($v === constant('Suit::' . $v->name) ? '' : ' of another request') : (is_array($v) ? array_map('show', $v) : $v); }
function tag($r) { return array_map(fn($a) => [show($a->getArguments()), show(get_object_vars($a->newInstance()))], $r->getAttributes()); }
$out = [];
foreach (['Base', 'Sub'] as $c) {
    $r = new ReflectionClass($c); $o = new $c;
    $out[] = show([$r->getStaticProperties(), $r->getConstants(), get_object_vars($o), $o->f(), $r->getDefaultProperties(), get_class_vars($c)]);
    $out[] = [tag($r), tag($r->getMethod('f')), show($r->getMethod('f')->getParameters()[1]->getDefaultValue())];
}
echo json_encode($out);
Base::$case = Suit::Spades; Base::$map = Sub::$again = Base::$traitMap = [new Sub]; Base::$traitCase = &Base::$cases;
"#;
    let dir = site("kept_code", &[("lib.php", lib), ("look.php", look)]);
    let fresh = |foo: &str| fetch(Serve::start_with(&dir, &["--workers", "1"]).port, &format!("/look.php?foo={foo}")).1;
    let (a, b) = (fresh("one"), fresh("two"));
    assert!(a.contains(r#""case":"HeartsH","map":{"one":1},"cases":{"x":["HeartsH","one"]}"#) && a.contains(r#""AGAIN":[{"one":1},"HeartsH"]"#), "{a}");
    assert!(!a.contains("another request") && a != b && a.replace("one", "two") == b, "{a}\n{b}");
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for _ in 0..3 {
        assert_eq!(fetch(serve.port, "/look.php?foo=one").1, a);
        assert_eq!(fetch(serve.port, "/look.php?foo=two").1, b);
    }
}

/// The class, interface, trait and enum that classes in other files are
/// made of are edited one at a time while a server runs, 600 times: the
/// next request runs the new one, whatever its worker kept, and what the
/// old ones took is given back (two workers, which hold the same code: the
/// resident memory after the last 500 edits is what it was before them,
/// within 4 MiB).
#[test]
fn an_edited_files_classes_are_the_next_requests() {
    let filler: String = (0..40).map(|i| format!("public function f{i}($a = [{i}]) {{ return $a[0] + {i}; }} ")).collect();
    let part = |which: usize, n: usize| match which {
        0 => ("parent.php", format!("<?php class Root {{ public static $at = {n}; const C = {n}; public $p = {n}; function own() {{ return {n}; }} {filler} }}")),
        1 => ("face.php", format!("<?php interface Face {{ const F = {n}; }}")),
        2 => ("trait.php", format!("<?php trait Does {{ public static $t = {n}; function does() {{ return {n}; }} {} }}", filler.replace("function f", "function t"))),
        _ => ("enum.php", format!("<?php enum Kind: int {{ case One = {n}; const TOP = self::One; }}")),
    };
    let load = "<?php spl_autoload_register(function ($c) { require ['Root' => 'parent', 'Face' => 'face', 'Does' => 'trait', 'Kind' => 'enum', 'Child' => 'child', 'Last' => 'last'][$c] . '.php'; });
$o = new Last; Last::$t++; Child::$at++;
echo json_encode([$o->own(), Last::C, $o->p, Last::$at, Last::F, $o->does(), Last::$t, $o->kind->value, $o->f1(), $o->t2()]);";
    let child = "<?php class Child extends Root implements Face { use Does; public $kind = Kind::TOP; }";
    let mut now = [1; 4];
    let first: Vec<_> = (0..4).map(|which| part(which, 1)).collect();
    let mut files: Vec<(&str, &str)> = first.iter().map(|(file, code)| (*file, code.as_str())).collect();
    files.extend([("index.php", load), ("child.php", child), ("last.php", "<?php final class Last extends Child { }")]);
    let dir = site("edited_classes", &files);
    let serve = Serve::start_with(&dir, &["--workers", "2"]);
    let pid = serve.child.id();
    let mut warm = 0;
    for edit in 0..600 {
        let which = edit % 4;
        now[which] = edit + 2;
        let (file, code) = part(which, now[which]);
        std::fs::write(dir.join(file), code).expect("edited");
        let [root, face, does, kind] = now;
        let want = format!("[{root},{root},{root},{},{face},{does},{},{kind},2,4]", root + 1, does + 1);
        for _ in 0..3 {
            assert_eq!(fetch(serve.port, "/index.php").1, want, "edit {edit} of {file}");
        }
        if edit == 99 {
            warm = resident_kib(pid);
        }
    }
    let after = resident_kib(pid);
    eprintln!("resident: {warm} KiB after 100 edits, {after} KiB after 600");
    assert!(after <= warm + 4096, "resident memory grew from {warm} KiB to {after} KiB over 500 edits");
}

/// Machine code runs with kept classes: its call sites, resolved anew in
/// each request, find the classes, methods and properties of this one,
/// request after request on one worker, though a class now keeps its
/// number: two versions of a class declared by turns, static properties
/// and constants of the request's own, and a parent edited under them.
#[test]
fn machine_code_runs_with_kept_classes() {
    let index = "<?php
define('MODE', $_GET['m']);
require __DIR__ . '/root.php';
if (MODE === 'a') { require __DIR__ . '/a.php'; } else { require __DIR__ . '/b.php'; }
class Leaf extends Mid { public $n = 0; static $made = 0; static $mode = MODE; function step($i) { $this->n += $this->weight($i) + parent::base($i); static::$made++; return $this; } static function make() { return new static; } }
function drive($count) { $o = Leaf::make(); for ($i = 0; $i < $count; $i++) { $o->step($i); if ($o instanceof Extra) { $o->n += Leaf::EXTRA; } } return [$o->n, Leaf::$made, Leaf::$mode, Mid::$sum, $o->tag(), Leaf::KIND]; }
Mid::$sum = Mid::$sum + 1;
echo json_encode(drive(50));";
    let root = |n: usize| format!("<?php interface Extra {{ const EXTRA = 1000; }} class Root {{ static $sum = 10; const KIND = MODE . {n}; function base($i) {{ return {n}; }} function tag() {{ return static::class . {n}; }} }}");
    let a = "<?php class Mid extends Root { public $first = 1; function weight($i) { return $i; } }";
    let b = "<?php class Mid extends Root implements Extra { public $other = 2; public $first = 3; static $sum = 20; function weight($i) { return $this->other * $i; } function tag() { return 'b' . parent::tag(); } }";
    let dir = site("native_kept", &[("index.php", index), ("root.php", &root(1)), ("a.php", a), ("b.php", b)]);
    let exe = dir.with_file_name("native-kept-app");
    native_executable(&dir, &exe);
    let mut native = serve_native(&exe, &dir, &["--workers", "1"]);
    let port = native.port;
    let ask = |mode: &str| fetch(port, &format!("/index.php?m={mode}")).1;
    for turn in 0..10 {
        assert_eq!(ask("a"), r#"[1275,50,"a",11,"Leaf1","a1"]"#, "{turn}");
        assert_eq!(ask("b"), r#"[52500,50,"b",21,"bLeaf1","b1"]"#, "{turn}");
        assert_eq!(ask("b"), r#"[52500,50,"b",21,"bLeaf1","b1"]"#, "{turn}");
    }
    std::fs::write(dir.join("root.php"), root(2)).expect("edited");
    for turn in 0..3 {
        assert_eq!(ask("a"), r#"[1325,50,"a",11,"Leaf2","a2"]"#, "{turn}");
        assert_eq!(ask("b"), r#"[52550,50,"b",21,"bLeaf2","b2"]"#, "{turn}");
    }
    let entries = native_entries(&mut native);
    assert!(entries >= 36 * 50, "{entries}");
}

/// Each class that uses a trait has its own `static` variables of the
/// trait's methods, and a subclass its parent's, in every request on one
/// worker, whatever code and classes it has from the request before. The
/// expected output is PHP 8.6.1's.
#[test]
fn a_trait_methods_static_variables_are_each_classs_in_every_request() {
    let page = r#"<?php
trait T { static function up() { static $n = 0; return ++$n; } function inst() { static $n = 10; return ++$n; } static function named() { static $n = 0; return ++$n; } }
trait N { use T; }
class A { use T { named as other; } }
class B { use T { named as other; } }
class C extends A {}
class D extends A { use T; }
class E { use N; }
class F { use N; }
class P { static function f() { static $n = 0; return ++$n; } }
class Q extends P {}
echo 'trait ', A::up(), A::up(), B::up(), ' ', (new A)->inst(), (new A)->inst(), (new B)->inst(), "\n";
echo 'nested ', E::up(), E::up(), F::up(), "\n";
echo 'aliased ', A::other(), A::other(), A::named(), B::other(), "\n";
echo 'inherited ', C::up(), A::up(), D::up(), ' ', P::f(), Q::f(), P::f(), "\n";
if (isset($_GET['late'])) {
    class L { use T, N; }
    class M { use N; }
    echo 'late ', L::up(), L::up(), M::up(), "\n";
}
"#;
    let same = "trait 121 111211\nnested 121\naliased 1211\ninherited 341 123\n";
    let late = format!("{same}late 121\n");
    let dir = site("trait_statics", &[("page.php", page)]);
    let serve = Serve::start_with(&dir, &["--workers", "1"]);
    for (path, expected) in [("/page.php", same), ("/page.php", same), ("/page.php?late", &late), ("/page.php", same), ("/page.php?late", &late)] {
        assert_eq!(fetch(serve.port, path).1, expected, "{path}");
    }
}
