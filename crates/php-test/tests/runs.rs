//! What the runner makes of a run, by how the run ends and what it prints.
//! The engine is a shell (`sh-engine`), so each test's code is a shell script.

use php_test::executor::Limits;
use php_test::{PhptExecutor, PhptTest, TestResult};
use std::path::Path;
use std::time::Duration;

/// Runs a test made of `sections`; `name` keeps its files apart.
fn run(name: &str, sections: &[u8]) -> TestResult {
    run_with(name, sections, false)
}

fn run_with(name: &str, sections: &[u8], again: bool) -> TestResult {
    let dir = std::env::current_dir().unwrap().join(".tmp/php-test-runs").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let test = PhptTest::from_bytes(&[b"--TEST--\nx\n", sections].concat(), dir.join("t.phpt")).unwrap();
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sh-engine");
    let limits = Limits { timeout: Duration::from_secs(20), ..Limits::default() };
    let result = PhptExecutor::new(engine, limits, again).run_test(&test);
    std::fs::remove_dir_all(&dir).unwrap();
    result
}

fn passes(name: &str, sections: &[u8]) {
    let result = run(name, sections);
    assert!(matches!(result, TestResult::Passed), "{result:?}");
}

/// The test fails, and what is reported for it contains `why`.
fn fails(name: &str, sections: &[u8], why: &str) {
    match run(name, sections) {
        TestResult::Failed { actual, .. } => {
            let actual = String::from_utf8_lossy(&actual[..actual.len().min(200)]).into_owned();
            assert!(actual.contains(why), "{actual}");
        }
        other => panic!("{other:?}"),
    }
}

fn errs(name: &str, sections: &[u8], why: &str) {
    match run(name, sections) {
        TestResult::Error { error } => assert!(error.contains(why), "{error}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn output_is_compared_as_bytes() {
    passes("same-byte", b"--FILE--\nprintf '\\376'\n--EXPECT--\n\xfe\n");
    fails("other-byte", b"--FILE--\nprintf '\\376'\n--EXPECT--\n\xff\n", "");
    // The code reaches the engine as it is in the file.
    passes("code-byte", b"--FILE--\nprintf '\xfe'\n--EXPECT--\n\xfe\n");
}

#[test]
fn a_fatal_error_is_judged_by_its_output() {
    passes("fatal", b"--FILE--\necho 'Fatal error: no'; exit 255\n--EXPECTF--\nFatal error: %s\n");
    fails("fatal-other", b"--FILE--\necho 'Fatal error: no'; exit 255\n--EXPECT--\ndone\n", "Fatal error: no");
}

#[test]
fn matching_output_does_not_excuse_a_signal() {
    fails("signal", b"--FILE--\necho done; kill -SEGV $$\n--EXPECT--\ndone\n", "ended by signal 11");
    fails("signal-open-end", b"--FILE--\necho done; kill -SEGV $$\n--EXPECTF--\ndone%A\n", "ended by signal 11");
    fails("signal-status", b"--FILE--\necho done; exit 134\n--EXPECTF--\ndone%A\n", "ended by signal 6");
    fails("panic", b"--FILE--\necho done; exit 101\n--EXPECT--\ndone\n", "panicked");
}

#[test]
fn a_test_can_expect_a_signal() {
    passes("termsig", b"--FILE--\necho out of memory; kill -KILL $$\n--EXPECTF--\nout of %s\n\nTermsig=9\n");
    fails("termsig-other", b"--FILE--\necho out of memory; kill -SEGV $$\n--EXPECTF--\nout of %s\n\nTermsig=9\n", "Termsig=11");
    fails("termsig-missing", b"--FILE--\necho out of memory\n--EXPECTF--\nout of %s\n\nTermsig=9\n", "out of memory");
}

#[test]
fn a_kill_the_engine_announces_is_judged_by_its_output() {
    let hard_limit = "--FILE--\necho 'Hard memory limit of 5 bytes exhausted'; kill -KILL $$\n--EXPECTF--\n";
    passes("hard-limit", format!("{hard_limit}Hard%A\n").as_bytes());
    fails("hard-limit-other", format!("{hard_limit}done\n").as_bytes(), "Termsig=9");
    fails("kill-unannounced", b"--FILE--\necho done; kill -KILL $$\n--EXPECTF--\ndone%A\n", "ended by signal 9");
}

#[test]
fn a_test_runs_in_the_root_of_its_php_src_checkout() {
    let root = std::env::current_dir().unwrap().join(".tmp/php-test-root");
    std::fs::create_dir_all(root.join("ext/x/tests")).unwrap();
    std::fs::write(root.join("run-tests.php"), "").unwrap();
    let test = b"--TEST--\nx\n--FILE--\nls run-tests.php\n--EXPECT--\nrun-tests.php\n";
    let test = PhptTest::from_bytes(test, root.join("ext/x/tests/t.phpt")).unwrap();
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sh-engine");
    let result = PhptExecutor::new(engine, Limits::default(), false).run_test(&test);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(matches!(result, TestResult::Passed), "{result:?}");
    // Outside a checkout: in the test's own folder.
    passes("own-folder", b"--FILE--\nbasename \"$PWD\"\n--EXPECT--\nown-folder\n");
}

#[test]
fn output_that_was_cut_short_does_not_pass() {
    // 17 MB of a, then what the pattern does not allow.
    let print = |bytes: usize| format!("--FILE--\nhead -c {bytes} /dev/zero | tr '\\0' a; echo WRONG\n--EXPECTREGEX--\na+\n");
    fails("cut-short", print(17 << 20).as_bytes(), "output cut short");
    fails("past-1mb", print(1 << 20).as_bytes(), "aaa");
}

#[test]
fn a_skipif_answer_is_read_as_run_tests_reads_it() {
    let with = |answer: &str| format!("--SKIPIF--\n{answer}\n--FILE--\necho 1\n--EXPECT--\n1\n").into_bytes();
    passes("skipif-none", &with(":"));
    passes("skipif-info", &with("echo info slow"));
    passes("skipif-warn", &with("echo warn slow"));
    match run("skipif-skip", &with("echo ' SKIP no network'")) {
        TestResult::Skipped { reason } => assert_eq!(reason, "no network"),
        other => panic!("{other:?}"),
    }
    // A character across byte 4.
    errs("skipif-char", &with("echo 'abcé'"), "invalid output from --SKIPIF--: abcé");
    errs("skipif-text", &with("echo 'Warning: x'"), "invalid output from --SKIPIF--");
    errs("skipif-signal", &with("kill -SEGV $$"), "--SKIPIF--: ended by signal 11");
}

#[test]
fn only_the_code_gets_the_ini_and_args_and_has_its_stderr_read() {
    let report = "echo \"${settings##* } $# ${TEST_PHP_EVALUATING_SKIPIF-unset}\"; echo err >&2";
    let ini_and_args = "--INI--\nx.y=1\n--ARGS--\na b\n";
    passes("section-file", format!("{ini_and_args}--FILE--\n{report}\n--EXPECT--\nx.y=1 2 unset\nerr\n").as_bytes());
    let skipif = format!("{ini_and_args}--SKIPIF--\necho \"skip $({report})\"\n--FILE--\n:\n--EXPECT--\n");
    match run("section-skipif", skipif.as_bytes()) {
        TestResult::Skipped { reason } => assert_eq!(reason, "display_startup_errors=0 0 1"),
        other => panic!("{other:?}"),
    }
    let clean = format!("{ini_and_args}--FILE--\n:\n--CLEAN--\n{report}\n--EXPECT--\n");
    errs("section-clean", clean.as_bytes(), "--CLEAN--: date.timezone=UTC 0 unset\n");
}

#[test]
fn only_the_code_runs_again() {
    let test = b"--SKIPIF--\necho \"$again\"\n--FILE--\necho \"[$again]\"\n--CLEAN--\nprintf \"$again\"\n--EXPECT--\n[yes]\n";
    let result = run_with("again", test, true);
    assert!(matches!(result, TestResult::Passed), "{result:?}");
    fails("not-again", test, "[]");
}

#[test]
fn a_skipif_can_say_the_test_is_expected_to_fail() {
    let result = run("skipif-xfail", b"--SKIPIF--\necho xfail not yet\n--FILE--\necho 2\n--EXPECT--\n1\n");
    assert!(matches!(&result, TestResult::ExpectedFailure { reason } if reason == "not yet"), "{result:?}");
}

#[test]
fn a_clean_section_must_finish_and_print_nothing() {
    let with = |clean: &str| format!("--FILE--\necho 1\n--CLEAN--\n{clean}\n--EXPECT--\n1\n").into_bytes();
    passes("clean", &with(":"));
    passes("clean-stderr", &with("echo gone >&2"));
    errs("clean-output", &with("echo 'Warning: unlink'"), "invalid output from --CLEAN--: Warning: unlink");
    errs("clean-signal", &with("kill -SEGV $$"), "--CLEAN--: ended by signal 11");
}
