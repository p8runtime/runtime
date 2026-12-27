//! The embedding API's promises: a context's output goes to its host, and
//! nothing a request leaves behind (globals, functions, constants, output
//! buffers) is seen by the next request on the same isolate.

#[derive(Default)]
struct Capture(Vec<u8>);

impl p8::Host for Capture {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
}

fn platform() -> p8::Platform {
    p8::Platform::new(&[p8::extensions::STANDARD])
}

/// Run `source` as one request on `isolate`; its exit status and output.
fn request(platform: &p8::Platform, isolate: &mut p8::Isolate, source: &str) -> (i32, String) {
    let mut host = Capture::default();
    let status = {
        let mut context = isolate.new_context(&mut host);
        match platform.compile(source.as_bytes(), "t.php") {
            Ok(script) => context.run(&script),
            Err(error) => context.fail(&error),
        }
    };
    (status, String::from_utf8(host.0).expect("utf-8"))
}

#[test]
fn output_goes_to_the_host() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    assert_eq!(request(&platform, &mut isolate, "<?php echo 1 + 2, \"\\n\";"), (0, "3\n".into()));
}

#[test]
fn requests_on_one_isolate_share_nothing() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let first = "<?php $x = 'kept?'; define('C', 1); function f() { return 1; } ob_start(); echo 'buffered';";
    let (status, out) = request(&platform, &mut isolate, first);
    // An open output buffer is flushed when the request ends.
    assert_eq!((status, out.as_str()), (0, "buffered"));

    let second = "<?php var_dump(isset($x), defined('C'), function_exists('f'));";
    let (status, out) = request(&platform, &mut isolate, second);
    assert_eq!(status, 0);
    assert_eq!(out, "bool(false)\nbool(false)\nbool(false)\n");
}

#[test]
fn a_script_compiled_once_runs_in_many_requests() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let script = platform.compile(b"<?php function f($n) { return $n * 2; } echo f(21);", "t.php").expect("compiles");
    for _ in 0..3 {
        let mut host = Capture::default();
        let status = isolate.new_context(&mut host).run(&script);
        assert_eq!((status, host.0.as_slice()), (0, b"42".as_slice()));
    }
}

#[test]
fn a_partial_application_is_compiled_once_per_function_it_applies() {
    // Program memory (APS 13): the closure a partial application makes is
    // compiled the first time its site applies a function, and shared by
    // every later call of the site, in this request and the next ones;
    // only the values bound are made each time.
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let source = b"<?php
        function add($a, $b) { return $a + $b; }
        function mul($a, $b) { return $a * $b; }
        $sum = 0;
        for ($i = 0; $i < 100; $i++) {
            $f = ($i % 2 ? 'add' : 'mul')($i, ?);
            $sum += $f(2);
        }
        echo $sum;";
    let script = platform.compile(source, "t.php").expect("compiles");
    for _ in 0..3 {
        let mut host = Capture::default();
        let status = isolate.new_context(&mut host).run(&script);
        assert_eq!((status, host.0.as_slice()), (0, b"7500".as_slice()));
    }
    assert_eq!(platform.compiled_partials(), 2, "one closure per function applied, not per call or request");
}

#[test]
fn a_files_literal_strings_are_program_memory_and_evals_are_not() {
    use p8_runtime::string::IStr;
    let (file, method, constant, evald) = ("a file literal, #324", "a method literal, #324", "a class constant, #324", "an eval() literal, #324");
    for s in [file, method, constant, evald] {
        assert!(IStr::lookup(s.as_bytes()).is_none());
    }
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let source = format!(
        "<?php class C {{ const K = '{constant}'; function m() {{ return '{method}'; }} }}
        $a = ['{file}' => 1]; $a['{file}'] .= 'x'; $s = '{file}'; $s .= '!';
        eval('$e = \"{evald}\"; $e .= \"?\";');
        echo isset($a['{file}']), (new C)->m() === '{method}' ? 'm' : '-', C::K === '{constant}' ? 'k' : '-', $s, $e;"
    );
    let (status, out) = request(&platform, &mut isolate, &source);
    assert_eq!((status, out), (0, format!("1mk{file}!{evald}?")));
    // One string for the process, for every request and isolate: the
    // file's, its functions' and its classes'. eval()'s code is made
    // again and again at run time: its literals are ordinary strings.
    for s in [file, method, constant] {
        assert!(IStr::lookup(s.as_bytes()).is_some(), "{s}");
    }
    assert!(IStr::lookup(evald.as_bytes()).is_none());
}

#[test]
fn literals_written_in_one_request_are_as_written_in_the_next() {
    // An isolate makes a script's literal strings and arrays once; every
    // request's writes go to copies.
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let source = b"<?php
        class C { const L = ['a' => [1]]; public $p = ['x' => ['y' => 1]]; public static $s = ['n' => 0]; public $t = 'abc'; }
        function f() { $a = ['k' => ['d' => 'v'], 'l' => [1, 2]]; $a['k']['d'] .= '!'; $a['l'][] = 3; $s = 'literal'; $s[0] = 'L'; return $a['k']['d'] . count($a['l']) . $s; }
        $c = new C; $c->p['x']['y']++; $c->t[0] = 'X'; C::$s['n']++; $l = C::L; $l['a'][] = 2;
        $g = fn() => ['v' => 'w']; $x = $g(); $x['v'] = 'changed';
        echo f(), f(), ' ', $c->p['x']['y'], $c->t, (new C)->t, C::$s['n'], count($l['a']), count(C::L['a']), $g()['v'], $x['v'];";
    let script = platform.compile(source, "t.php").expect("compiles");
    for _ in 0..3 {
        let mut host = Capture::default();
        let status = isolate.new_context(&mut host).run(&script);
        assert_eq!((status, String::from_utf8_lossy(&host.0).into_owned()), (0, "v!3Literalv!3Literal 2Xbcabc121wchanged".to_string()));
    }
}

#[test]
fn a_failed_request_leaves_the_isolate_usable() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let (status, out) = request(&platform, &mut isolate, "<?php $a = [1, 2]; echo intdiv_missing(1);");
    assert_eq!(status, 255);
    assert!(out.contains("Call to undefined function intdiv_missing()"), "{out}");
    assert_eq!(request(&platform, &mut isolate, "<?php echo isset($a) ? 'leak' : 'clean';"), (0, "clean".into()));
}

#[test]
fn compile_errors_are_reported_as_php_does() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let (status, out) = request(&platform, &mut isolate, "<?php echo 1 +;");
    assert_eq!(status, 255);
    assert!(out.starts_with("\nParse error: ") && out.ends_with(" in t.php on line 1\n"), "{out:?}");
}

/// What PHP refuses in `??=` when it compiles, and which of two errors it
/// names (#745): recorded from PHP 8.6.1.
#[test]
fn the_compile_errors_of_a_coalesce_assignment_are_phps() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    const READ: &str = "Cannot use [] for reading";
    const SELF: &str = "Cannot use \"self\" when no class scope is active";
    const BUILTIN: &str = "Cannot use result of built-in function in write context";
    for (code, message) in [
        ("function g() { $a[][self::class] ??= 1; }", READ),
        ("function g() { $a[self::class][] ??= 1; }", SELF),
        ("$a[1]->b[$b[]][] ??= $c[];", READ),
        ("strlen($b[])[self::class] ??= 1;", READ),
        ("strlen('a')[1] ??= $c[];", READ),
        ("array_slice([1], 0)['a'][] ??= 1;", READ),
        ("strlen('x')['a'] ??= 1;", BUILTIN),
        ("strlen('x')->a ??= 1;", BUILTIN),
        ("count([])->{'a' . 1} ??= 1;", BUILTIN),
        ("in_array(1, [1], true)['x'] ??= 1;", BUILTIN),
        ("implode('', [])->x ??= 1;", BUILTIN),
        ("min(1, 2)->x ??= 1;", BUILTIN),
        ("defined('MISSING')[0] ??= 1;", BUILTIN),
        ("defined(123)[0] ??= 1;", BUILTIN),
        ("defined('A' . 'B')[0] ??= 1;", BUILTIN),
        ("sprintf('%s', 'a')[0] ??= 1;", BUILTIN),
        ("sprintf('%' . 's', 'a')[0] ??= 1;", BUILTIN),
        ("sprintf(1 ? '%s' : '%d', 'a')[0] ??= 1;", BUILTIN),
        ("sprintf('%d', 1)[0] ??= 1;", BUILTIN),
        ("printf('hi')[0] ??= 1;", BUILTIN),
        ("printf('h' . 'i')[0] ??= 1;", BUILTIN),
        ("printf(1 ? 'hi' : 'no')[0] ??= 1;", BUILTIN),
        ("printf('%s', 'a')[0] ??= 1;", BUILTIN),
        ("\"abc\"[0] ??= 1;", "Cannot use temporary expression in write context"),
    ] {
        let (status, out) = request(&platform, &mut isolate, &format!("<?php {code} echo 'ran';"));
        assert_eq!((status, out), (255, format!("\nFatal error: {message} in t.php on line 1\n")), "{code}");
    }
}

#[test]
fn a_script_is_shared_by_isolates_on_many_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<p8::Script>();
    shared::<p8::Platform>();

    let platform = std::sync::Arc::new(platform());
    let script = std::sync::Arc::new(
        platform.compile(b"<?php function f($n) { return $n < 2 ? $n : f($n - 1) + f($n - 2); } echo f(15);", "t.php").expect("compiles"),
    );
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (platform, script) = (platform.clone(), script.clone());
            std::thread::spawn(move || {
                let mut isolate = platform.new_isolate();
                let mut host = Capture::default();
                let status = isolate.new_context(&mut host).run(&script);
                (status, host.0)
            })
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().expect("thread"), (0, b"610".to_vec()));
    }
}

/// A file kept compiled and wanted by isolates on many threads at once
/// (a server's workers, each the first to need it) is compiled once: one
/// thread compiles it, the others wait and take it (APS 13 §1).
#[test]
fn a_file_wanted_by_many_threads_at_once_is_compiled_once() {
    let platform = std::sync::Arc::new(platform().keep_compiled());
    // Big enough that compiling it takes long enough for the threads to meet.
    let source: String = std::iter::once("<?php ".to_string()).chain((0..3000).map(|i| format!("function f{i}($a, $b) {{ return $a * {i} + $b; }}\n"))).collect();
    let source = std::sync::Arc::new(source);
    let start = std::sync::Arc::new(std::sync::Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (platform, source, start) = (platform.clone(), source.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                platform.compile(source.as_bytes(), "/shared/t.php").expect("compiles");
                p8::compiled_on_this_thread()
            })
        })
        .collect();
    let by_thread: Vec<usize> = threads.into_iter().map(|t| t.join().expect("thread")).collect();
    assert_eq!(platform.compiled_files(), 1, "compiled by {by_thread:?}");
    assert_eq!(by_thread.iter().sum::<usize>(), 1, "each thread counts what it compiled itself: {by_thread:?}");
}

/// A small request with a call, under a 2M memory_limit.
const SMALL: &str = "<?php ini_set('memory_limit', '2M'); function g($n) { return $n ? g($n - 1) + 1 : 0; } echo g(100);";

/// After a deep request, the next one on the same isolate (a server's
/// worker) starts as on a fresh one: the register file the deep request
/// grew is let go at its end, as PHP frees a request's VM stack and starts
/// the next with one page, so a small request under a small limit runs.
#[test]
fn a_deep_request_leaves_its_isolate_as_a_fresh_one() {
    let platform = platform();
    let mut fresh = platform.new_isolate();
    assert_eq!(request(&platform, &mut fresh, SMALL), (0, "100".to_string()));
    let mut warm = platform.new_isolate();
    let deep = "<?php ini_set('memory_limit', '-1'); function f($n) { return $n ? f($n - 1) + 1 : 0; } echo f(200000);";
    assert_eq!(request(&platform, &mut warm, deep), (0, "200000".to_string()));
    assert_eq!(request(&platform, &mut warm, SMALL), (0, "100".to_string()));
}

/// A recursion that never ends, stopped by memory_limit (at the default,
/// 128M), leaves its isolate able to run the next request.
#[test]
fn a_recursion_stopped_by_memory_limit_leaves_its_isolate_usable() {
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let forever = "<?php function forever($n) { return forever($n + 1) + 1; } echo forever(0);";
    let (status, out) = request(&platform, &mut isolate, forever);
    assert_ne!(status, 0, "{out}");
    assert_eq!(request(&platform, &mut isolate, SMALL), (0, "100".to_string()));
}

#[test]
fn what_a_request_resolves_is_not_cached_for_the_next() {
    // The same compiled script, two requests: each defines C itself, so
    // each must see its own value (a resolution cached in shared code would
    // hand the second request the first one's).
    let platform = platform();
    let mut isolate = platform.new_isolate();
    let script = platform.compile(b"<?php define('C', hrtime(true)); echo C === hrtime(true) ? '' : C;", "t.php").expect("compiles");
    let mut outputs = Vec::new();
    for _ in 0..2 {
        let mut host = Capture::default();
        assert_eq!(isolate.new_context(&mut host).run(&script), 0);
        outputs.push(host.0);
    }
    assert_ne!(outputs[0], outputs[1], "the second request saw the first request's constant");
}

/// Run `source` while another thread interrupts it after 50 ms.
fn interrupted(platform: &p8::Platform, source: &str, interrupt: fn(&p8::InterruptHandle)) -> (i32, String, p8::Isolate) {
    let mut isolate = platform.new_isolate();
    let handle = isolate.interrupt_handle();
    let script = platform.compile(source.as_bytes(), "t.php").expect("compiles");
    let watchdog = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        interrupt(&handle);
    });
    let mut host = Capture::default();
    let status = isolate.new_context(&mut host).run(&script);
    watchdog.join().expect("watchdog");
    (status, String::from_utf8(host.0).expect("utf-8"), isolate)
}

#[test]
fn a_watchdog_stops_a_loop_running_in_the_fast_path() {
    let (status, out, _) = interrupted(&platform(), "<?php\n$i = 0;\nwhile (true) { $i++; }", |h| h.timeout(1));
    assert_eq!(status, 255);
    // With its stack trace, as fatal errors have since PHP 8.5.
    assert_eq!(out, "\nFatal error: Maximum execution time of 1 second exceeded in t.php on line 3\nStack trace:\n#0 {main}\n");
}

#[test]
fn a_watchdog_stops_loops_and_recursion_outside_the_fast_path() {
    let (status, out, _) = interrupted(&platform(), "<?php\n$s = '';\nwhile (true) { $s = 'a' . 'b'; }", |h| h.timeout(30));
    assert_eq!(
        (status, out.as_str()),
        (255, "\nFatal error: Maximum execution time of 30 seconds exceeded in t.php on line 3\nStack trace:\n#0 {main}\n")
    );

    let source = "<?php\nfunction f($n) { return $n < 1 ? 0 : f($n - 1) + f($n - 1); }\nf(60);";
    let (status, out, _) = interrupted(&platform(), source, |h| h.terminate());
    assert_eq!(status, 255);
    assert!(out.starts_with("\nFatal error: Execution was terminated by the host in t.php on line 2"), "{out:?}");
}

#[test]
fn an_interrupted_isolate_runs_the_next_request() {
    let platform = platform();
    let (status, _, mut isolate) = interrupted(&platform, "<?php while (true) {}", |h| h.terminate());
    assert_eq!(status, 255);
    assert_eq!(request(&platform, &mut isolate, "<?php for ($i = 0; $i < 3; $i++) echo $i;"), (0, "012".into()));
}

/// A broken heredoc fails to compile, in bounded time: compilation can't be
/// interrupted, so a lexer loop would stall the host for good.
#[test]
fn unterminated_heredoc_is_a_parse_error_not_a_hang() {
    for source in ["<?php\n\necho <<<END\n", "<?php\n$b = <<<EOT\n\\\nEOT;\n", "<?php\n$b = <<<'EOT'\nx\n"] {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let platform = platform();
            let _ = tx.send(platform.compile(source.as_bytes(), "t.php").err().map(|e| (e.kind, e.message)));
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("compile returned within 5 s");
        if source.contains("\\\n") {
            assert!(result.is_none(), "a backslash before the closing label is valid: {result:?}");
        } else {
            let (kind, message) = result.expect("a parse error");
            assert!(matches!(kind, p8::ErrorKind::Parse), "{kind:?}");
            assert_eq!(message, "syntax error, unexpected end of file");
        }
    }
}

/// A platform that keeps compiled files: a file included again runs as it
/// did the first time (its `static` variables start over, as in PHP with
/// or without opcache), and a file whose source changed between requests
/// runs its new code.
#[test]
fn kept_compiled_files_run_as_new_and_follow_changes() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("keep_compiled");
    std::fs::create_dir_all(&dir).expect("test dir");
    let part = dir.join("part.php");
    let main = format!("<?php include {0:?}; include {0:?}; echo \"\\n\";", part.to_str().expect("utf-8 path"));
    let platform = platform().keep_compiled();
    let mut isolate = platform.new_isolate();
    std::fs::write(&part, "<?php static $n = 0; echo ++$n;").expect("write part");
    assert_eq!(request(&platform, &mut isolate, &main), (0, "11\n".into()));
    assert_eq!(request(&platform, &mut isolate, &main), (0, "11\n".into()));
    std::fs::write(&part, "<?php static $n = 10; echo ++$n;").expect("rewrite part");
    assert_eq!(request(&platform, &mut isolate, &main), (0, "1111\n".into()));
}

/// An isolate that keeps its classes lets them go when a file it ran has
/// other code, and only then: not for a file written and run for the
/// first time (a template compiled when first shown), nor for one written
/// again with the same code.
#[test]
fn kept_classes_go_when_a_file_is_replaced_not_when_one_is_new() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("keep_classes");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    std::fs::write(dir.join("lib.php"), "<?php class A { } class B extends A { }").expect("write lib");
    // (One page, which is told what to show: another page would replace it.)
    let page = format!("<?php require '{0}/lib.php'; echo get_parent_class('B'); if ($view = file_get_contents('{0}/show')) {{ require '{0}/' . $view; }}", dir.display());
    let platform = platform().keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();
    let mut kept = |view: &str, printed: &str| {
        std::fs::write(dir.join("show"), view).expect("write show");
        assert_eq!(request(&platform, &mut isolate, &page), (0, printed.into()));
        isolate.kept_classes()
    };
    assert_eq!([kept("", "A"), kept("", "A")], [2, 2]);
    std::fs::write(dir.join("view.php"), "<?php class V { } echo 1;").expect("write view");
    assert_eq!([kept("view.php", "A1"), kept("", "A")], [3, 3]);
    std::fs::write(dir.join("view.php"), "<?php class V { } echo 1;").expect("write view again");
    assert_eq!([kept("view.php", "A1"), kept("", "A")], [3, 3]);
    // Replaced: seen while a request runs it, let go before the next.
    std::fs::write(dir.join("view.php"), "<?php class V { } echo 2;").expect("replace view");
    assert_eq!([kept("view.php", "A2"), kept("", "A"), kept("view.php", "A2")], [4, 2, 3]);
}

/// A file whose time changed but not its code is read again, and that is
/// all: the classes an isolate keeps stay, also in a request that does not
/// load them. Once the file has settled it is not read either.
#[test]
fn a_touched_files_classes_stay_kept() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("touched");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let lib = dir.join("lib.php");
    std::fs::write(&lib, "<?php class A { } class B extends A { }").expect("write lib");
    let platform = platform().keep_compiled().check_files(p8::PackageCheck::Stat);
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();
    let load = format!("<?php require '{}'; echo get_parent_class('B');", lib.display());
    let load = platform.compile(load.as_bytes(), "load.php").expect("compiles");
    let other = platform.compile(b"<?php echo 'other';", "other.php").expect("compiles");
    // What a request with `script` printed, the files it read, and the
    // classes kept after it.
    let mut kept = |script: &p8::Script| {
        let read = p8::read_on_this_thread();
        let mut host = Capture::default();
        isolate.new_context(&mut host).run(script);
        (String::from_utf8(host.0).expect("utf-8"), p8::read_on_this_thread() - read, isolate.kept_classes())
    };
    let settle = || std::thread::sleep(std::time::Duration::from_millis(2100));
    settle();
    assert_eq!([kept(&load), kept(&load)], [("A".into(), 1, 2), ("A".into(), 0, 2)]);
    std::fs::File::options().write(true).open(&lib).expect("open").set_modified(std::time::SystemTime::now()).expect("touch");
    assert_eq!([kept(&load), kept(&other)], [("A".into(), 1, 2), ("other".into(), 0, 2)]);
    settle();
    assert_eq!([kept(&load), kept(&load), kept(&other)], [("A".into(), 1, 2), ("A".into(), 0, 2), ("other".into(), 0, 2)]);
    // Other code: let go before the next request.
    std::fs::write(&lib, "<?php class A { } class B extends A { public $x; }").expect("edit");
    assert_eq!([kept(&load).0, kept(&other).0], ["A", "other"]);
    assert_eq!(kept(&other).2, 0);
}

/// opcache.file_cache: a second process (here: a second Platform, with
/// its own symbols) compiles nothing and runs the same; a changed file is
/// compiled again, and a damaged cache entry is compiled over.
#[test]
fn a_file_cache_serves_later_platforms() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("file_cache");
    let cache = dir.join("cache");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let part = dir.join("part.php");
    std::fs::write(&part, "<?php class P { const C = [1, 'two' => 2.5]; static function f(int $x): string { return __CLASS__ . $x . strtoupper('a'); } } echo P::f(1), P::C['two'], basename(__FILE__);").expect("write part");
    let main = format!("<?php include {:?}; echo ' ', (fn($y) => $y * 2)(21), \"\\n\";", part.to_str().expect("utf-8 path"));
    let run = || {
        // Another Platform interns other names first, so its symbols differ.
        let platform = p8::Platform::new(&[p8::extensions::STANDARD]).file_cache(&cache);
        let _ = platform.compile(b"<?php class Other {} function other() {}", "other.php");
        let before = platform.compiled_files();
        let mut isolate = platform.new_isolate();
        let out = request(&platform, &mut isolate, &main);
        (out, platform.compiled_files() - before)
    };
    let expected = ((0, "P1A2.5part.php 42\n".to_string()), 2);
    assert_eq!(run(), expected, "first run compiles both files");
    assert_eq!(run(), ((0, "P1A2.5part.php 42\n".to_string()), 0), "second run compiles nothing");
    // Without the cache, the same output.
    let platform = platform();
    let mut isolate = platform.new_isolate();
    assert_eq!(request(&platform, &mut isolate, &main), expected.0);
    // A changed file: compiled again, its entry written over (one per file).
    std::fs::write(&part, "<?php echo 'changed';").expect("rewrite part");
    assert_eq!(run(), ((0, "changed 42\n".to_string()), 1));
    assert_eq!(run(), ((0, "changed 42\n".to_string()), 0));
    // Damaged entries (cut short, one byte changed): compiled over.
    let entries: Vec<_> = std::fs::read_dir(&cache).expect("cache dir").map(|e| e.expect("entry").path()).collect();
    assert_eq!(entries.len(), 3, "other.php, t.php and part.php: {entries:?}");
    for (i, entry) in entries.iter().enumerate() {
        let mut bytes = std::fs::read(entry).expect("entry");
        if i % 2 == 0 {
            bytes.truncate(bytes.len() / 2);
        } else {
            let at = bytes.len() - 3;
            bytes[at] ^= 1;
        }
        std::fs::write(entry, bytes).expect("damage");
    }
    assert_eq!(run(), ((0, "changed 42\n".to_string()), 2));
    assert_eq!(run(), ((0, "changed 42\n".to_string()), 0));
}

/// opcache.file_cache_read_only: a cache made ahead of time is used and
/// never written: nothing is compiled from it, a file without an entry is
/// compiled every time, and no entry appears for it.
#[test]
fn a_read_only_file_cache_is_used_and_never_written() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("file_cache_read_only");
    let cache = dir.join("cache");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let part = dir.join("part.php");
    std::fs::write(&part, "<?php echo 'part';").expect("write part");
    let main = format!("<?php include {:?}; echo \"\\n\";", part.to_str().expect("utf-8 path"));
    let entries = || std::fs::read_dir(&cache).map(|d| d.count()).unwrap_or(0);
    let run = |platform: p8::Platform| {
        let before = platform.compiled_files();
        let mut isolate = platform.new_isolate();
        let out = request(&platform, &mut isolate, &main);
        (out, platform.compiled_files() - before)
    };
    let fresh = || p8::Platform::new(&[p8::extensions::STANDARD]);
    // Read only and empty: compiled each time, nothing written.
    assert_eq!(run(fresh().read_only_file_cache(&cache)), ((0, "part\n".to_string()), 2));
    assert_eq!(run(fresh().read_only_file_cache(&cache)), ((0, "part\n".to_string()), 2));
    assert_eq!(entries(), 0, "a read-only cache writes nothing");
    // Made by a writing cache, then read only: nothing compiled.
    assert_eq!(run(fresh().file_cache(&cache)), ((0, "part\n".to_string()), 2));
    let made = entries();
    assert_eq!(made, 2);
    assert_eq!(run(fresh().read_only_file_cache(&cache)), ((0, "part\n".to_string()), 0));
    // A changed file is compiled, and its stale entry stays as it was.
    std::fs::write(&part, "<?php echo 'changed';").expect("rewrite part");
    let entry_bytes = |c: &std::path::Path| {
        let mut all: Vec<Vec<u8>> = std::fs::read_dir(c).expect("cache dir").map(|e| std::fs::read(e.expect("entry").path()).expect("entry")).collect();
        all.sort();
        all
    };
    let before = entry_bytes(&cache);
    assert_eq!(run(fresh().read_only_file_cache(&cache)), ((0, "changed\n".to_string()), 1));
    assert_eq!(entry_bytes(&cache), before, "a stale entry is not written over");
}

/// Zend OPcache over the kept files, through the functions a script calls:
/// a file compiled once is a hit in the next request, invalidating it drops
/// it, and opcache_reset() empties the cache when the next request starts.
#[test]
fn opcache_functions_act_on_the_kept_files() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("opcache_functions");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let part = dir.join("part.php");
    std::fs::write(&part, "<?php return 1;").expect("write part");
    let real = std::fs::canonicalize(&part).expect("real path");
    let settings = |name: &str| match name {
        "opcache.enable" | "opcache.enable_cli" => Some("1".to_string()),
        // The file was just written: cache it anyway.
        "opcache.file_update_protection" => Some("0".to_string()),
        _ => None,
    };
    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled().opcache(p8::OpcacheSettings::from_ini(true, &settings));
    let mut isolate = platform.new_isolate();
    let report = format!(
        "$s = opcache_get_status(); $o = $s['opcache_statistics']; \
         echo $o['num_cached_scripts'] > 0 ? 'cached' : 'empty', ' hits=', $o['hits'], ' restarts=', $o['manual_restarts'], \
         ' part=', var_export(opcache_is_script_cached({0:?}), true), ' listed=', var_export(isset($s['scripts'][{0:?}]), true), \"\\n\";",
        real.to_str().expect("utf-8 path")
    );
    let include = format!("include {:?};", part.to_str().expect("utf-8 path"));
    let mut run = |body: &str| request(&platform, &mut isolate, &format!("<?php {include} {body} {report}")).1;
    let first = run("");
    assert!(first.contains("part=true listed=true"), "compiled and cached: {first}");
    assert!(first.contains("hits=0"), "nothing taken from the cache yet: {first}");
    let second = run("");
    assert!(!second.contains("hits=0"), "the next request takes part.php from the cache: {second}");
    let invalidated = run(&format!("var_dump(opcache_invalidate({:?}, true));", part.to_str().expect("utf-8 path")));
    assert!(invalidated.starts_with("bool(true)\n") && invalidated.contains("part=false"), "invalidated: {invalidated}");
    let reset = run("var_dump(opcache_reset());");
    assert!(reset.starts_with("bool(true)\n") && reset.contains("restarts=0") && reset.contains("part=true"), "reset waits for the next request: {reset}");
    let after = run("");
    assert!(after.contains("restarts=1") && after.contains("hits=0"), "the cache was emptied as the request started: {after}");
}

#[test]
#[should_panic(expected = "Platform that compiled it")]
fn a_script_runs_only_where_its_names_mean_the_same() {
    // Names compile to the compiling Platform's symbols: another
    // Platform's isolate would read them as other names.
    let (one, two) = (platform(), platform());
    let script = one.compile(b"<?php function f() {} f();", "t.php").expect("compiles");
    let mut isolate = two.new_isolate();
    let mut host = Capture::default();
    isolate.new_context(&mut host).run(&script);
}

/// Three-request end-to-end isolation with `keep_classes()` and compiled
/// includes: R1 warms caller + receiver method, R2 enters via the persisted
/// method hit and resolves different conditional function/class/const/static,
/// R3 omits them and verifies autoloader + clean undefined errors.
#[test]
fn kept_closures_three_request_persisted_method_hit_and_autoload() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept_closures_3req");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let shared = dir.join("shared.php");
    std::fs::write(
        &shared,
        "<?php
        class KeptWorker {
            public function run($mode) {
                global $g;
                if ($mode === 'all') {
                    $o = new DynDep();
                    return dyn_fn() . '|' . DYN_CONST . '|' . DynDep::K . '|' . DynDep::$s . '|' . $o->v . '|' . ($g ?? 'null');
                }
                if ($mode === 'fn') { return dyn_fn(); }
                if ($mode === 'const') { return DYN_CONST; }
                if ($mode === 'class') { return DynDep::K; }
                if ($mode === 'static') { return DynDep::$s; }
                return '';
            }
        }
        function call_worker($w, $mode) { return $w->run($mode); }",
    )
    .expect("write shared");
    let shared_path = shared.to_str().expect("utf-8");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    // R1: warm caller -> KeptWorker::run and all internal caches.
    let r1 = format!(
        "<?php
        include {shared_path:?};
        define('DYN_CONST', 'C1');
        function dyn_fn() {{ return 'F1'; }}
        class DynDep {{ public const K = 'K1'; public static $s = 'S1'; public $v = 'V1'; }}
        $g = 'G1';
        $w = new KeptWorker();
        echo call_worker($w, 'all'), ',', call_worker($w, 'all');"
    );
    assert_eq!(request(&platform, &mut isolate, &r1), (0, "F1|C1|K1|S1|V1|G1,F1|C1|K1|S1|V1|G1".into()));

    // R2: enter KeptWorker::run exclusively via persisted MethodSlot::user hit,
    // with completely different conditional definitions.
    let r2 = format!(
        "<?php
        include {shared_path:?};
        define('DYN_CONST', 'C2');
        function dyn_fn() {{ return 'F2'; }}
        class DynDep {{ public const K = 'K2'; public static $s = 'S2'; public $v = 'V2'; }}
        $g = 'G2';
        echo call_worker(new KeptWorker(), 'all');"
    );
    assert_eq!(request(&platform, &mut isolate, &r2), (0, "F2|C2|K2|S2|V2|G2".into()));

    // R3: omit declarations; autoloader must be invoked for DynDep, and fn/const must fail cleanly.
    let r3 = format!(
        "<?php
        include {shared_path:?};
        $loaded = [];
        spl_autoload_register(function ($name) use (&$loaded) {{
            $loaded[] = $name;
            if ($name === 'DynDep') {{
                eval('class DynDep {{ public const K = \"K3\"; public static $s = \"S3\"; public $v = \"V3\"; }}');
            }}
        }});
        $w = new KeptWorker();
        $out = [];
        foreach (['fn', 'const'] as $m) {{
            try {{ call_worker($w, $m); $out[] = 'LEAK'; }} catch (Error $e) {{ $out[] = $e->getMessage(); }}
        }}
        $out[] = call_worker($w, 'class');
        $out[] = call_worker($w, 'static');
        $out[] = implode('+', $loaded);
        echo implode(';', $out);"
    );
    assert_eq!(
        request(&platform, &mut isolate, &r3),
        (0, "Call to undefined function dyn_fn();Undefined constant \"DYN_CONST\";K3;S3;DynDep".into())
    );
}

/// Namespace fallback toggling across requests on a kept closure:
/// global builtin/constant in R1 -> namespaced override in R2 -> global in R3 -> undefined in R4.
#[test]
fn kept_closures_namespace_fallback_toggling() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept_closures_ns");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let ns_file = dir.join("ns.php");
    std::fs::write(
        &ns_file,
        "<?php
        namespace Demo;
        function probe() {
            return strlen('abcd') . ':' . NS_FALLBACK_K;
        }",
    )
    .expect("write ns");
    let ns_path = ns_file.to_str().expect("utf-8");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    let r1 = format!("<?php include {ns_path:?}; define('NS_FALLBACK_K', 'G1'); echo Demo\\probe(), ',', Demo\\probe();");
    assert_eq!(request(&platform, &mut isolate, &r1), (0, "4:G1,4:G1".into()));

    let r2 = format!(
        "<?php
        namespace Demo {{
            function strlen($s) {{ return 99; }}
            define('Demo\\NS_FALLBACK_K', 'NS2');
        }}
        namespace {{
            include {ns_path:?};
            define('NS_FALLBACK_K', 'G2');
            echo Demo\\probe(), ',', Demo\\probe();
        }}"
    );
    assert_eq!(request(&platform, &mut isolate, &r2), (0, "99:NS2,99:NS2".into()));

    let r3 = format!("<?php include {ns_path:?}; define('NS_FALLBACK_K', 'G3'); echo Demo\\probe();");
    assert_eq!(request(&platform, &mut isolate, &r3), (0, "4:G3".into()));

    let r4 = format!(
        "<?php
        include {ns_path:?};
        try {{ echo Demo\\probe(); }} catch (Error $e) {{ echo $e->getMessage(); }}"
    );
    assert_eq!(request(&platform, &mut isolate, &r4), (0, "Undefined constant \"Demo\\NS_FALLBACK_K\"".into()));
}

/// `class_alias` retargeting and trait aliases / `#676` copied trait methods
/// with independent per-class `static` variables across kept requests.
#[test]
fn kept_closures_class_alias_and_trait_aliases() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept_closures_aliases");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let lib = dir.join("lib.php");
    std::fs::write(
        &lib,
        "<?php
        class TargetA { public static function who() { return 'A'; } public $v = 'a'; }
        class TargetB { public static function who() { return 'B'; } public $v = 'b'; }
        function use_alias($obj) {
            $made = new MyAlias();
            return MyAlias::who() . ':' . $made->v . ':' . ($obj instanceof MyAlias ? '1' : '0');
        }
        trait CounterTrait {
            public function bump() {
                static $n = 0;
                return ++$n;
            }
        }
        class C1 { use CounterTrait { bump as bumpAlias; } }
        class C2 { use CounterTrait { bump as bumpAlias; } }",
    )
    .expect("write lib");
    let lib_path = lib.to_str().expect("utf-8");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    let r1 = format!(
        "<?php
        include {lib_path:?};
        class_alias('TargetA', 'MyAlias');
        $a = new TargetA();
        $c1 = new C1(); $c2 = new C2();
        echo use_alias($a), '|', $c1->bump(), ',', $c1->bump(), ',', $c1->bumpAlias(), ',', $c2->bump(), ',', $c2->bumpAlias();"
    );
    assert_eq!(request(&platform, &mut isolate, &r1), (0, "A:a:1|1,2,1,1,1".into()));

    let r2 = format!(
        "<?php
        include {lib_path:?};
        class_alias('TargetB', 'MyAlias');
        $a = new TargetA();
        $b = new TargetB();
        $c1 = new C1(); $c2 = new C2();
        echo use_alias($a), ',', use_alias($b), '|', $c1->bump(), ',', $c1->bumpAlias(), ',', $c2->bump();"
    );
    assert_eq!(request(&platform, &mut isolate, &r2), (0, "B:b:0,B:b:1|1,1,1".into()));

    let r3 = format!(
        "<?php
        include {lib_path:?};
        try {{ use_alias(new TargetA()); echo 'LEAK'; }} catch (Error $e) {{ echo $e->getMessage(); }}"
    );
    assert_eq!(request(&platform, &mut isolate, &r3), (0, "Class \"MyAlias\" not found".into()));
}

/// `bindTo`, suspended generators, repeated includes (resetting main statics),
/// `eval()`, fatal errors, and uncached deprecated constants across kept requests.
#[test]
fn kept_closures_bind_to_generators_includes_eval_fatal_and_deprecated_const() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept_closures_edge");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let lib = dir.join("lib.php");
    let inc = dir.join("inc.php");
    std::fs::write(
        &lib,
        "<?php
        class ScopeA { private $secret = 'secA'; }
        class ScopeB { private $secret = 'secB'; }
        function make_reader() { return function () { return $this->secret; }; }
        function gen_seq($tag) {
            static $calls = 0;
            $calls++;
            yield $tag . ':' . $calls . ':1';
            yield $tag . ':' . $calls . ':2';
        }
        function read_dep_const() { return E_STRICT; }",
    )
    .expect("write lib");
    std::fs::write(&inc, "<?php static $inc_n = 0; $inc_n++; echo $inc_n, '.';").expect("write inc");
    let lib_path = lib.to_str().expect("utf-8");
    let inc_path = inc.to_str().expect("utf-8");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    // R1: bindTo ScopeA + eval class, leave generator suspended mid-stream,
    // repeated include twice, read deprecated constant twice, then warm an eval function.
    let r1 = format!(
        "<?php
        include {lib_path:?};
        $warns = 0;
        set_error_handler(function ($no) use (&$warns) {{ if ($no === E_DEPRECATED) {{ $warns++; }} return true; }});
        $fn = make_reader();
        $fa = $fn->bindTo(new ScopeA(), ScopeA::class);
        eval('class EvalScope {{ private $secret = \"secE1\"; }} function ev_f() {{ return \"E1\"; }}');
        $fe = $fn->bindTo(new EvalScope(), 'EvalScope');
        $g = gen_seq('r1');
        $first_yield = $g->current();
        // Leave $g suspended (never advance to second yield).
        include {inc_path:?};
        include {inc_path:?};
        read_dep_const();
        read_dep_const();
        echo $fa(), '|', $fe(), '|', $first_yield, '|', ev_f(), '|w=', $warns;"
    );
    assert_eq!(request(&platform, &mut isolate, &r1), (0, "1.1.secA|secE1|r1:1:1|E1|w=2".into()));

    // R2: trigger a fatal error after warming caches (Cannot redeclare function).
    let r2_fatal = format!(
        "<?php
        include {lib_path:?};
        function dup_fn() {{ return 1; }}
        eval('function dup_fn() {{ return 2; }}');"
    );
    let (status, out) = request(&platform, &mut isolate, &r2_fatal);
    assert_ne!(status, 0, "redeclare must fatal: {out}");
    assert!(out.contains("Cannot redeclare function dup_fn"), "fatal output: {out}");

    // R3: bindTo ScopeB, fresh generator starts at call 1 yield 1, repeated include
    // still resets static to 1 each time, deprecated constant warns on every fetch,
    // and ev_f from R1 is NOT defined.
    let r3 = format!(
        "<?php
        include {lib_path:?};
        $warns = 0;
        set_error_handler(function ($no) use (&$warns) {{ if ($no === E_DEPRECATED) {{ $warns++; }} return true; }});
        $fn = make_reader();
        $fb = $fn->bindTo(new ScopeB(), ScopeB::class);
        $g = gen_seq('r3');
        $y1 = $g->current(); $g->next(); $y2 = $g->current();
        include {inc_path:?};
        include {inc_path:?};
        read_dep_const();
        read_dep_const();
        $ev_missing = !function_exists('ev_f') ? 'no_ev' : 'LEAK';
        echo $fb(), '|', $y1, ',', $y2, '|', $ev_missing, '|w=', $warns;"
    );
    assert_eq!(request(&platform, &mut isolate, &r3), (0, "1.1.secB|r3:1:1,r3:1:2|no_ev|w=2".into()));
}

/// 250 repeated requests on one `keep_classes()` isolate: exercises kept
/// closures, `MethodSlot::user`, kept `PropSite`, `const_sites` (including
/// enum cases), statics, globals, lambdas, generators, and `eval()`, verifying
/// exact output every time and flat `kept_classes()` count with no growth.
#[test]
fn kept_closures_250_repeated_requests_stay_stable() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kept_closures_250");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let app = dir.join("app.php");
    std::fs::write(
        &app,
        "<?php
        enum Color: string { case Red = 'red'; }
        class Item {
            public static $count = 0;
            public int $n = 0;
            public function bump(int $by): int {
                self::$count += $by;
                $this->n += $by;
                return $this->n + self::$count;
            }
        }
        function work(int $req): string {
            global $g;
            $g = $req;
            $item = new Item();
            $v = $item->bump(1) + $item->bump(2);
            $c = Color::Red;
            $fn = static fn(int $x) => $x + $req;
            return $v . ':' . APP_K . ':' . $c->value . ':' . $g . ':' . $fn(1);
        }",
    )
    .expect("write app");
    let app_path = app.to_str().expect("utf-8");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled();
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    let script = platform
        .compile(
            format!(
                "<?php
                include {app_path:?};
                define('APP_K', 'ok');
                echo work(3);"
            )
            .as_bytes(),
            "entry.php",
        )
        .expect("compiles");

    let mut after_first = 0;
    for i in 0..250 {
        let mut host = Capture::default();
        let status = isolate.new_context(&mut host).run(&script);
        assert_eq!((status, String::from_utf8(host.0).expect("utf-8")), (0, "8:ok:red:3:4".into()), "request {i}");
        if i == 0 {
            after_first = isolate.kept_classes();
            assert_eq!(after_first, 2, "Color and Item kept");
        } else {
            assert_eq!(isolate.kept_classes(), after_first, "kept_classes flat at request {i}");
        }
    }
}

/// ROADMAP #13 regression: rapid same-second same-size in-place edits of an
/// included absolute file (`require '/.../lib.php'`) are never masked by the
/// worker-local `LocalCache` (`Stamp::vouches_for` guard).
#[test]
fn rapid_included_file_edits_are_seen_immediately() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("rapid_inc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let lib = dir.join("lib.php");
    let entry = dir.join("entry.php");
    let lib_str = lib.to_str().expect("utf-8").to_string();
    std::fs::write(&lib, "<?php return 1000;").expect("write");
    std::fs::write(&entry, format!("<?php echo require {lib_str:?};")).expect("write");

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled().check_files(p8::PackageCheck::Stat);
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();
    let script = platform.compile(&std::fs::read(&entry).expect("read"), entry.to_str().expect("utf-8")).expect("compile");

    for n in 1001..1101 {
        std::fs::write(&lib, format!("<?php return {n};")).expect("edit");
        let mut host = Capture::default();
        let status = isolate.new_context(&mut host).run(&script);
        assert_eq!((status, String::from_utf8(host.0).expect("utf-8")), (0, n.to_string()), "edit {n}");
    }
}

/// ROADMAP #13 regression: `stream_wrapper_unregister("file")` and custom
/// `stream_wrapper_register("file", ...)` intercept absolute `include '/...'`
/// paths, and the next request on the same isolate uses built-in `file://` cleanly.
#[test]
fn file_wrapper_changes_bypass_include_fast_path() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("file_wrap");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let a = dir.join("a.php");
    std::fs::write(&a, "<?php echo 'REAL';").expect("write");
    let a_str = a.to_str().expect("utf-8").to_string();

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled().check_files(p8::PackageCheck::Stat);
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    let r1 = platform
        .compile(
            format!(
                r#"<?php
                include {a_str:?};
                echo '|';
                stream_wrapper_unregister('file');
                $ok = @include {a_str:?};
                echo $ok === false ? 'DISABLED' : 'BAD';
                echo '|';
                stream_wrapper_restore('file');
                include {a_str:?};
                echo '|';
                class FakeFile {{
                    public $context;
                    private $pos = 0;
                    private $data = '<?php echo "CUSTOM";';
                    public function stream_open($p, $m, $o, &$opened) {{ $opened = $p; return true; }}
                    public function stream_set_option($o, $a1, $a2) {{ return true; }}
                    public function stream_stat() {{ return ['size' => strlen($this->data)]; }}
                    public function stream_read($n) {{ $s = substr($this->data, $this->pos, $n); $this->pos += strlen($s); return $s; }}
                    public function stream_eof() {{ return $this->pos >= strlen($this->data); }}
                    public function stream_close() {{ return true; }}
                }}
                stream_wrapper_unregister('file');
                stream_wrapper_register('file', FakeFile::class);
                include {a_str:?};
                "#
            )
            .as_bytes(),
            "r1.php",
        )
        .expect("compile r1");
    let r2 = platform.compile(format!("<?php include {a_str:?};").as_bytes(), "r2.php").expect("compile r2");

    let mut host1 = Capture::default();
    assert_eq!(isolate.new_context(&mut host1).run(&r1), 0);
    assert_eq!(String::from_utf8(host1.0).expect("utf-8"), "REAL|DISABLED|REAL|CUSTOM");

    let mut host2 = Capture::default();
    assert_eq!(isolate.new_context(&mut host2).run(&r2), 0);
    assert_eq!(String::from_utf8(host2.0).expect("utf-8"), "REAL");
}

/// ROADMAP #13 regression: mid-request `ini_set('open_basedir', ...)` updates
/// `open_basedir_active`, and `opcache_invalidate` / `opcache_reset` never serve
/// stale entries from `LocalCache`.
#[test]
fn open_basedir_mid_request_and_opcache_invalidation() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ob_opcache");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir");
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).expect("mkdir");
    let a = sub.join("a.php");
    std::fs::write(&a, "<?php return 'v1';").expect("write");
    let a_str = a.to_str().expect("utf-8").to_string();
    let sub_str = sub.to_str().expect("utf-8").to_string();

    let platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled().check_files(p8::PackageCheck::Stat);
    let mut isolate = platform.new_isolate();
    isolate.keep_classes();

    let script = platform
        .compile(
            format!(
                r#"<?php
                echo include {a_str:?}, '|';
                ini_set('open_basedir', {sub_str:?});
                echo include {a_str:?};
                "#
            )
            .as_bytes(),
            "ob.php",
        )
        .expect("compile");
    let mut host = Capture::default();
    assert_eq!(isolate.new_context(&mut host).run(&script), 0);
    assert_eq!(String::from_utf8(host.0).expect("utf-8"), "v1|v1");

    // Verify opcache_invalidate / opcache_reset with OPcache enabled never serves stale code.
    let mut op_settings = p8::OpcacheSettings::from_ini(false, &|k| match k {
        "opcache.enable" => Some("1".into()),
        "opcache.validate_timestamps" => Some("0".into()),
        _ => None,
    });
    op_settings.file_update_protection = 0;
    let op_platform = p8::Platform::new(&[p8::extensions::STANDARD]).keep_compiled().opcache(op_settings);
    let mut op_iso = op_platform.new_isolate();
    op_iso.keep_classes();
    let op_run = op_platform.compile(format!("<?php echo include {a_str:?};").as_bytes(), "op_run.php").expect("compile");
    let op_inv = op_platform
        .compile(format!("<?php opcache_invalidate({a_str:?}, true); echo include {a_str:?};").as_bytes(), "op_inv.php")
        .expect("compile");

    let mut h1 = Capture::default();
    assert_eq!(op_iso.new_context(&mut h1).run(&op_run), 0);
    assert_eq!(String::from_utf8(h1.0).expect("utf-8"), "v1");

    std::fs::write(&a, "<?php return 'v2';").expect("edit");
    let mut h2 = Capture::default();
    assert_eq!(op_iso.new_context(&mut h2).run(&op_inv), 0);
    assert_eq!(String::from_utf8(h2.0).expect("utf-8"), "v2");
}
