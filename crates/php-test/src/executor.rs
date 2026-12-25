//! Runs a parsed .phpt test the way php-src's run-tests.php does: each
//! section is written next to the test as `<name>.php` / `.skip.php` /
//! `.clean.php` and executed by the `php` binary in a child process, so a
//! crash or hang fails one test instead of the whole run.
//!
//! Each run is its own process group, watched while it runs: past its
//! memory or process limit, or its timeout, the whole group is killed, and
//! whatever it left running in the background is killed when it exits. A
//! runaway test (unbounded allocation, a command that never ends) froze the
//! build machine on 23 Oct before this.
//!
//! Matching output is a pass only from a run that ended by itself with all
//! its output read. As in run-tests.php, an exit status says nothing: a PHP
//! fatal error (255) is judged by what it printed.

use crate::matcher::{Expectation, find, match_output, replace, trim};
use crate::parser::PhptTest;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum TestResult {
    Passed,
    Failed { expected: Vec<u8>, actual: Vec<u8> },
    /// Failed, but the test is marked `--XFAIL--` in php-src.
    ExpectedFailure { reason: String },
    Skipped { reason: String },
    /// The test itself could not be used (run-tests.php's BORK), or not run.
    Error { error: String },
}

/// Output kept per test run. A run that prints more cannot pass: what it
/// printed past this is not known.
const MAX_OUTPUT: usize = 16 << 20;

/// The settings php-src's run-tests.php gives every test (its
/// `$ini_overwrites`, as of the target's release, 8.6); a test's --INI--
/// section comes after and wins.
const RUN_TESTS_INI: &[(&str, &str)] = &[
    ("output_handler", ""),
    ("open_basedir", ""),
    ("disable_functions", ""),
    ("output_buffering", "Off"),
    // run-tests.php passes E_ALL as the PHP running it has it: 30719 (8.4+).
    ("error_reporting", "30719"),
    // (8.5+) a test that wants fatal errors' traces asks for them.
    ("fatal_error_backtraces", "Off"),
    ("display_errors", "1"),
    ("display_startup_errors", "1"),
    ("error_include_args", "0"),
    ("log_errors", "0"),
    ("html_errors", "0"),
    ("track_errors", "0"),
    // (report_memleaks=1 is gone: the directive is deprecated since 8.5.)
    ("report_zend_debug", "0"),
    ("docref_root", ""),
    ("docref_ext", ".html"),
    ("error_prepend_string", ""),
    ("error_append_string", ""),
    ("auto_prepend_file", ""),
    ("auto_append_file", ""),
    ("ignore_repeated_errors", "0"),
    ("precision", "14"),
    ("serialize_precision", "-1"),
    ("memory_limit", "128M"),
    ("zend.assertions", "1"),
    ("zend.exception_ignore_args", "0"),
    ("zend.exception_string_param_max_len", "15"),
    ("short_open_tag", "0"),
    ("date.timezone", "UTC"),
];

/// What one test run (its php process and everything it starts) may use.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    /// Resident memory of the whole process group, in bytes.
    pub memory: u64,
    /// Processes in the group at once.
    pub processes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { timeout: Duration::from_secs(10), memory: 1 << 30, processes: 32 }
    }
}

/// How often a running test's memory and processes are checked.
const WATCH_EVERY: Duration = Duration::from_millis(200);

pub struct PhptExecutor {
    php: PathBuf,
    limits: Limits,
    loaded_extensions: HashSet<String>,
    /// Judge a test by its script's second run on one worker.
    again: bool,
}

struct Output {
    /// What it printed and, as run-tests.php adds it, `Termsig=N` when a
    /// signal ended it.
    text: Vec<u8>,
    ended: Ended,
}

/// How a run ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// By itself, whatever its exit status.
    Normally,
    /// By a signal, or as a shell reports one (128 + N). A few tests expect
    /// this: their expectation has a `Termsig=N` line.
    BySignal(i32),
    /// Its output is not a whole run's: the runner killed it, cut its output
    /// short, or the engine panicked.
    Broken(String),
}

/// The exit status of a Rust program whose main thread panicked.
const PANICKED: i32 = 101;

impl Ended {
    fn from_status(status: ExitStatus) -> Ended {
        match (status.signal(), status.code()) {
            (Some(signal), _) => Ended::BySignal(signal),
            (None, Some(code @ 129..160)) => Ended::BySignal(code - 128),
            (None, Some(PANICKED)) => Ended::Broken(format!("the engine panicked (exit status {PANICKED})")),
            _ => Ended::Normally,
        }
    }

    /// Why the output cannot stand for a whole run, unless it can.
    fn why(&self) -> Option<String> {
        match self {
            Ended::Normally => None,
            Ended::BySignal(signal) => Some(format!("ended by signal {signal}")),
            Ended::Broken(why) => Some(why.clone()),
        }
    }
}

/// What a --SKIPIF-- script's output says about its test.
#[derive(Debug, PartialEq, Eq)]
enum SkipAnswer {
    Run,
    Skip(String),
    /// The test is expected to fail, for this reason.
    XFail(String),
    /// Anything else it printed: run-tests.php runs no such test.
    Invalid,
}

fn skip_answer(output: &[u8]) -> SkipAnswer {
    let output = trim(output);
    let after = |word: &str| {
        let head = output.get(..word.len())?;
        head.eq_ignore_ascii_case(word.as_bytes()).then(|| String::from_utf8_lossy(trim(&output[word.len()..])).into_owned())
    };
    if output.is_empty() || output.starts_with(b"nocache") {
        return SkipAnswer::Run;
    }
    if let Some(reason) = after("skip") {
        return SkipAnswer::Skip(reason);
    }
    if let Some(reason) = after("xfail") {
        return SkipAnswer::XFail(reason);
    }
    // `warn` is a word of its own: PHP's "Warning: ..." is no answer.
    let warns = after("warn").is_some_and(|reason| !reason.is_empty()) && output[4].is_ascii_whitespace();
    if warns || after("info").is_some_and(|reason| !reason.is_empty()) || after("xleak").is_some() || after("flaky").is_some() {
        return SkipAnswer::Run;
    }
    SkipAnswer::Invalid
}

impl PhptExecutor {
    pub fn new(php: PathBuf, limits: Limits, again: bool) -> Self {
        // Absolute: each test runs in its own directory, and tests start it again.
        let php = std::fs::canonicalize(&php).unwrap_or(php);
        Self {
            php,
            limits,
            loaded_extensions: HashSet::new(),
            again,
        }
    }

    /// Ask the binary which of `names` it has loaded (one `extension_loaded`
    /// probe), so tests needing missing extensions are skipped, not failed.
    pub fn probe_extensions<'a>(
        &mut self,
        names: impl IntoIterator<Item = &'a str>,
        scratch: &Path,
    ) -> Result<(), String> {
        let names: Vec<&str> = names.into_iter().map(Self::module_name).collect();
        let mut code = String::from("<?php\necho 'Core', \"\\n\";\n");
        for name in &names {
            code.push_str(&format!("if (extension_loaded('{}')) echo '{}', \"\\n\";\n", name, name));
        }
        let probe = scratch.join("php-test-extensions.php");
        // Every run loads Core: an empty answer means the probe did not
        // finish (a loaded machine), and would skip every --EXTENSIONS-- test.
        for _ in 0..3 {
            let out = self.run_section(&PhptTest::default(), &probe, code.as_bytes(), Section::File)?;
            if out.ended == Ended::Normally && !trim(&out.text).is_empty() {
                self.loaded_extensions = String::from_utf8_lossy(&out.text).lines().map(str::to_string).collect();
                return Ok(());
            }
        }
        Err("the extension probe produced no output".into())
    }

    /// The module name an --EXTENSIONS-- entry stands for: run-tests.php
    /// loads `opcache` as the Zend extension "Zend OPcache".
    fn module_name(extension: &str) -> &str {
        match extension {
            "opcache" => "Zend OPcache",
            other => other,
        }
    }

    pub fn run_test(&self, test: &PhptTest) -> TestResult {
        // php-src's open_basedir suite counts on open_basedir to stop it:
        // without it, it chmods, unlinks and writes outside its directory
        // (it made php-src/tests unreadable).
        if find(&test.sections.file, b"open_basedir.inc").is_some() && test.sections.ini.iter().any(|(k, v)| k == b"open_basedir" && !v.is_empty()) {
            return TestResult::Skipped { reason: "open_basedir is not enforced yet".to_string() };
        }
        if let Some(section) = test.sections.unsupported.first() {
            return TestResult::Skipped {
                reason: format!("needs --{}--", section),
            };
        }
        if let Some(ext) = test
            .sections
            .extensions
            .iter()
            .find(|e| !self.loaded_extensions.contains(Self::module_name(e)))
        {
            return TestResult::Skipped {
                reason: format!("extension {} not loaded", ext),
            };
        }
        let base = match std::path::absolute(&test.file_path) {
            Ok(path) => path.with_extension(""),
            Err(e) => return TestResult::Error { error: e.to_string() },
        };

        let mut xfail = test.sections.xfail.clone();
        if let Some(code) = &test.sections.skipif {
            let path = sibling(&base, "skip.php");
            let out = match self.run_section(test, &path, code, Section::Skipif) {
                Ok(out) => out,
                Err(error) => return TestResult::Error { error },
            };
            if let Some(why) = out.ended.why() {
                return TestResult::Error { error: format!("--SKIPIF--: {why}\n{}", String::from_utf8_lossy(&out.text)) };
            }
            match skip_answer(&out.text) {
                SkipAnswer::Run => {}
                SkipAnswer::Skip(reason) => return TestResult::Skipped { reason },
                SkipAnswer::XFail(reason) => xfail = Some(reason),
                SkipAnswer::Invalid => {
                    return TestResult::Error { error: format!("invalid output from --SKIPIF--: {}", String::from_utf8_lossy(&out.text)) };
                }
            }
        }

        let path = sibling(&base, "php");
        let result = match self.run_section(test, &path, &test.sections.file, Section::File) {
            Ok(out) => judge(test, xfail, out),
            Err(e) => TestResult::Error { error: e },
        };

        if let Some(code) = &test.sections.clean {
            let out = self.run_section(test, &sibling(&base, "clean.php"), code, Section::Clean);
            if matches!(result, TestResult::Passed)
                && let Some(error) = clean_error(out)
            {
                return TestResult::Error { error };
            }
        }
        result
    }

    /// Write `code` to `path`, run it, delete it.
    fn run_section(&self, test: &PhptTest, path: &Path, code: &[u8], section: Section) -> Result<Output, String> {
        std::fs::write(path, code).map_err(|e| format!("write {}: {}", path.display(), e))?;
        let out = self.spawn(test, path, section);
        let _ = std::fs::remove_file(path);
        out
    }

    fn spawn(&self, test: &PhptTest, path: &Path, section: Section) -> Result<Output, String> {
        let (mut reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&self.php);
        // Its own process group, so everything it starts can be watched and killed.
        cmd.process_group(0);
        let dir = path.parent().map(|d| d.as_os_str().as_bytes()).unwrap_or_default();
        let bytes = |(k, v): &(&'static str, &'static str)| (k.as_bytes(), v.as_bytes());
        let mut settings: Vec<(&[u8], &[u8])> = RUN_TESTS_INI.iter().map(bytes).collect();
        match section {
            Section::File => settings.extend(test.sections.ini.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))),
            Section::Skipif => settings.push((b"display_startup_errors", b"0")),
            Section::Clean => {}
        }
        for (name, value) in settings {
            let setting = [name, b"=", &replace(value, b"{PWD}", dir)].concat();
            cmd.arg("-d").arg(std::ffi::OsString::from_vec(setting));
        }
        if self.again && section == Section::File {
            cmd.arg("--again");
        }
        cmd.arg(path).stdin(Stdio::null());
        // The test's stderr goes into its output, in order, as a terminal shows them.
        match section {
            Section::File => cmd.stderr(writer.try_clone().map_err(|e| e.to_string())?),
            Section::Skipif | Section::Clean => cmd.stderr(Stdio::null()),
        };
        cmd.stdout(writer);
        if let Some(dir) = working_dir(path) {
            cmd.current_dir(dir);
        }
        if let Some(args) = test.sections.args.as_ref().filter(|_| section == Section::File) {
            cmd.args(args.split(u8::is_ascii_whitespace).filter(|a| !a.is_empty()).map(OsStr::from_bytes));
        }
        if section == Section::Skipif {
            cmd.env("TEST_PHP_EVALUATING_SKIPIF", "1");
        }
        // As run-tests.php does: tests that start PHP again find it here.
        let php = self.php.to_string_lossy();
        cmd.env("TEST_PHP_EXECUTABLE", &*php)
            .env("TEST_PHP_EXECUTABLE_ESCAPED", format!("'{}'", php.replace('\'', "'\\''")));
        for (key, value) in &test.sections.env {
            cmd.env(OsStr::from_bytes(key), OsStr::from_bytes(value));
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn {}: {}", self.php.display(), e))?;
        // `cmd` holds the write ends; drop it so EOF arrives when the child exits.
        drop(cmd);

        // Keep at most MAX_OUTPUT bytes but keep draining, so a runaway test
        // can't fill memory or disk; the timeout still ends it.
        let collector = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut printed = 0;
            let mut chunk = [0u8; 64 * 1024];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                printed += n;
                let room = MAX_OUTPUT.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..n.min(room)]);
            }
            (buf, printed)
        });
        let group = child.id();
        let start = Instant::now();
        let mut watched = start;
        let mut ended;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    ended = Ended::from_status(status);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    kill_group(group);
                    let _ = child.wait();
                    return Err(e.to_string());
                }
            }
            let mut killed = None;
            if start.elapsed() >= self.limits.timeout {
                killed = Some(format!("timed out after {:?}", self.limits.timeout));
            } else if watched.elapsed() >= WATCH_EVERY {
                watched = Instant::now();
                killed = self.over_limit(group);
            }
            if let Some(why) = killed {
                kill_group(group);
                let _ = child.wait();
                ended = Ended::Broken(why);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Whatever it left running in the background goes too; until it
        // does, the output pipe stays open.
        kill_group(group);
        let (mut text, printed) = collector.join().map_err(|_| "reading the output failed".to_string())?;
        if let Ended::BySignal(signal) = ended {
            text.extend_from_slice(format!("\nTermsig={signal}\n").as_bytes());
        }
        if printed > MAX_OUTPUT && !matches!(ended, Ended::Broken(_)) {
            ended = Ended::Broken(format!("output cut short: {printed} bytes, {MAX_OUTPUT} kept"));
        }
        Ok(Output { text, ended })
    }

    /// Why the process group `group` must be stopped, if it is over a limit.
    fn over_limit(&self, group: u32) -> Option<String> {
        let (processes, memory) = group_usage(group)?;
        if memory > self.limits.memory {
            return Some(format!("killed: {} MB resident, over the {} MB limit", memory >> 20, self.limits.memory >> 20));
        }
        if processes > self.limits.processes {
            return Some(format!("killed: {processes} processes, over the limit of {}", self.limits.processes));
        }
        None
    }
}

/// Which section's script a run is. As in run-tests.php, only the test's own
/// code gets its --INI-- and --ARGS--, and only its stderr is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    File,
    Skipif,
    Clean,
}

fn judge(test: &PhptTest, xfail: Option<String>, out: Output) -> TestResult {
    let s = &test.sections;
    let expected = if let Some(e) = &s.expect {
        Expectation::Exact(e.clone())
    } else if let Some(e) = &s.expectf {
        Expectation::Format(e.clone())
    } else if let Some(e) = &s.expectregex {
        Expectation::Regex(e.clone())
    } else {
        return TestResult::Error {
            error: "no EXPECT/EXPECTF/EXPECTREGEX section".into(),
        };
    };
    // A signal passes only where the expectation names it (`%A` at its end
    // would match the Termsig line), or where the engine says it is ending
    // itself: PHP 8.6 does, with SIGKILL, at the hard memory limit.
    let signal_expected = match out.ended {
        Ended::BySignal(9) if find(&out.text, b"Hard memory limit of ").is_some() => true,
        Ended::BySignal(_) => find(expected.text(), b"Termsig=").is_some(),
        _ => false,
    };
    if let Some(why) = out.ended.why().filter(|_| !signal_expected) {
        return TestResult::Failed {
            expected: expected.text().to_vec(),
            actual: [why.as_bytes(), b"\n", &out.text].concat(),
        };
    }
    match match_output(&out.text, &expected) {
        Ok(true) => TestResult::Passed,
        Ok(false) => match xfail {
            Some(reason) => TestResult::ExpectedFailure { reason },
            None => TestResult::Failed { expected: expected.text().to_vec(), actual: out.text },
        },
        Err(error) => TestResult::Error { error },
    }
}

/// Why a test that passed does not count: its --CLEAN-- printed something
/// (run-tests.php: "invalid output from CLEAN") or did not finish.
fn clean_error(clean: Result<Output, String>) -> Option<String> {
    let out = match clean {
        Ok(out) => out,
        Err(e) => return Some(format!("--CLEAN--: {e}")),
    };
    if let Some(why) = out.ended.why() {
        return Some(format!("--CLEAN--: {why}"));
    }
    // (PHP's truth: "0" is no output.)
    if out.text.is_empty() || out.text == b"0" {
        return None;
    }
    Some(format!("invalid output from --CLEAN--: {}", String::from_utf8_lossy(&out.text)))
}

/// The processes in a process group and their resident memory in bytes,
/// as `ps` reports them.
fn group_usage(group: u32) -> Option<(usize, u64)> {
    let out = Command::new("ps").args(["-A", "-o", "pgid=,rss="]).stderr(Stdio::null()).output().ok()?;
    parse_usage(&String::from_utf8_lossy(&out.stdout), group)
}

/// `ps -o pgid=,rss=` lines (rss in KB) summed for `group`.
fn parse_usage(ps: &str, group: u32) -> Option<(usize, u64)> {
    let mut processes = 0;
    let mut memory = 0u64;
    for line in ps.lines() {
        let mut cols = line.split_whitespace();
        let (Some(pgid), Some(rss)) = (cols.next(), cols.next()) else { continue };
        if pgid.parse() == Ok(group) {
            processes += 1;
            memory += rss.parse::<u64>().unwrap_or(0) * 1024;
        }
    }
    Some((processes, memory))
}

/// SIGKILL every process in the group a test run started (its group id is
/// its php process's pid).
fn kill_group(group: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Where a test's scripts run: the php-src checkout's root, as run-tests.php
/// has it (a relative path that only works in the test's own folder is a
/// bug the test is there to find), or that folder outside a checkout.
fn working_dir(script: &Path) -> Option<&Path> {
    let folder = script.parent()?;
    Some(folder.ancestors().find(|dir| dir.join("run-tests.php").is_file()).unwrap_or(folder))
}

fn sibling(base: &Path, ext: &str) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(".");
    name.push(ext);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_sums_only_the_group() {
        let ps = "    1  26344\n  700   1000\n  700   2048\n  701  99999\n  bad line\n";
        assert_eq!(parse_usage(ps, 700), Some((2, 3048 * 1024)));
        assert_eq!(parse_usage(ps, 9), Some((0, 0)));
    }
}
