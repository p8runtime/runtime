# php-src: the compatibility target

p8's correctness gate (APS 7) is php-src's own test suite, at the version p8
targets: PHP 8.6 (Sami, 4 Nov 2026: "p8's compatibility target moves from
PHP 8.4 to PHP 8.6"), at 8.6.1 since 25 Dec 2026 (8.6.0RC5 before). The
target and p8's recorded results live in
[addiscorp/p8-test-suite](https://github.com/addiscorp/p8-test-suite):

- `target.txt`: the **18,361 tests that real PHP 8.6.1 passes**. "100%" for
  p8 means passing every one. `make-target.sh` here regenerates it: it builds
  that PHP from the suite's `php-src.json` archive with `php-src.Dockerfile`
  (the official `php:<version>-cli` recipe plus mbstring, which the official
  8.6 images no longer include), runs php-src's `run-tests.php` with it, runs
  the failures again one at a time, and counts a test when a JUnit entry has
  no failure, error or skip. Moving to a new PHP release is: update
  `php-src.json` in the suite, run `make-target.sh`, record a run. The app
  harnesses (`crates/php-cli/tests`: the WordPress gate, the WordPress and
  MediaWiki suites, `apps/run.sh`) compare p8 with the same build:
  `reference.sh` builds it for both, and `php-ext.Dockerfile` adds what
  their images need to install extensions.
- `results.txt` and `run.json`: p8's state for each target test at a `main`
  commit. **A change may not lose a test that passes there.**
- `php-src.json`: the php-src release, which the checkout must be at.

p8-test-suite.addis.gg draws the results.

## Running it

Check out p8-test-suite and php-src (at the suite's `php-src.json` commit)
next to this repository, then:

```sh
cargo build --release -p php-test
cargo build --release -p php-cli --bin p8
target/release/php-test ../php-src --suite ../p8-test-suite --php target/release/p8
```

Every target test runs, compared with the suite's results: the tests gained
and lost, and a table of the areas that changed. A lost test makes it exit
1. A full run takes a few minutes; for quick feedback narrow it:

- `-f ext/zlib`: tests whose path contains the text (an area, one test).
- `--only fail` (or `pass`, `skip`): tests the suite records in that state.
  `--only pass` is a quick check that nothing was lost.
- `--outputs .tmp/out`: for every test that doesn't pass, what it expected
  and what p8 printed, as `.tmp/out/<test path>.exp` and `.out`.
- `-v`: print the expected and actual output of failures inline.

`--again` runs each test's script twice as two requests of one worker and
judges what the second printed. A test that passes only without it is one
whose script leaves something behind for itself: in a file or a database,
which PHP's second request would find too, or in p8's worker, which is a bug.
Compare it with a run of the same binary without it (`--outputs` for both).

Tests not run keep their recorded state in the target total.

`--write` records a full run in the suite's `results.txt` and `run.json`,
against this checkout's HEAD (it must be clean): a new p8-test-suite release
is a pull request with that change, tagged `results-<commit>` once merged.

## How tests run

- Like php-src's `run-tests.php -j`: a worker takes a batch of up to 32
  consecutive tests and runs them in order (neighbouring tests share files);
  `CONFLICTS` files and `--CONFLICTS--` sections keep tests with the same key
  apart; tests with the key `all` run last, alone.
- `php-test` spawns the engine once per test, as php-src's runner does, so
  one test can't crash or stall the others. Each test has a timeout and caps
  on memory and processes (`-j` at most half the cores).
- As in `run-tests.php`, scripts run in the root of the php-src checkout, not
  in the test's folder, and `--SKIPIF--` and `--CLEAN--` do not get the
  test's `--INI--` and `--ARGS--`.
- Tests write into the php-src checkout, so `--suite` resets it
  (`git checkout -- . && git clean -fd`) before and after a run.

## What counts as a pass

The output has to be what the test expects, compared as bytes the way
`run-tests.php` compares them. The exit status is not looked at: a PHP fatal
error is judged by what it printed. The run also has to be whole:

- A run that a signal ends (or that exits with 129 to 159, a shell's way to
  say so) gets `Termsig=N` added to its output, as in `run-tests.php`, and
  passes only when the expectation names `Termsig=`. `run-tests.php` also lets
  one pass when the expectation ends in `%A`; `php-test` allows that only for
  the kill PHP 8.6 announces itself ("Hard memory limit of N bytes exhausted").
- A run that panics (exit status 101), times out, goes over a cap or prints
  more than 16 MB fails, whatever it printed.
- A `--SKIPIF--` that prints anything but an answer (`skip`, `xfail`, `info`,
  `warn`, `xleak`, `flaky`, `nocache`), or does not finish, makes the test an
  error; so does a `--CLEAN--` that prints something. `run-tests.php` reports
  these as BORK.

`run-tests.php` runs a failed test again when it looks flaky (it uses
`sleep()`, `microtime()`, and so on). `php-test` never does.
