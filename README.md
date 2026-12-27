# p8

A PHP 8.6 engine in safe Rust. It is embeddable. Its command is `p8`: it runs PHP with php's command line, and compiles and serves a project.

Not released yet. It is graded on php-src's own tests: [p8-test-suite.addis.gg](https://p8-test-suite.addis.gg).

## Run

```bash
cargo build -p php-cli --release
./target/release/p8 -r 'echo PHP_VERSION, "\n";'
./target/release/p8 -S 127.0.0.1:8080 -t .
```

A project compiled ahead and served from its package (`.p8/` beside the source):

```bash
./target/release/p8 compile path/to/site
./target/release/p8 serve path/to/site --listen 127.0.0.1:8000
```

`p8 serve` answers 404 for any path with a name that starts with a dot (`.env`,
`.git/`, p8's own `.p8/`), except under `/.well-known/`. A script in such a
folder doesn't run either. Every other file in the folder is public, so serve a
project's public folder (Laravel's `public/`), not its root.

Links are followed, including ones that lead out of the folder, as Laravel's
`public/storage` does. A link to a hidden file inside the folder, or to p8's
package, is not served.

An edited file runs its new code at the next request. Each request looks at
every PHP file it uses, and reads only the ones that changed since they were last
read: another size, modification time, change time (ctime) or inode. An edit that
leaves all four as they were isn't seen. An ordinary edit can't do that, but one
made after the machine's clock was set back can, and a network drive may show its
new times late. `--package-check` chooses the check:

- `stat` (the default): the one above. A server reads each file once after it
  starts, and again while it changed less than 2 seconds ago.
- `hash`: every request reads every file it uses.
- `trust`: files in the package aren't looked at, so an edited one runs as it was
  compiled; other files are checked as with `stat`. For a deploy that compiles and
  starts the server again.

Each request's log line says how many files it read and how many it compiled. The
served folder itself is found once, when the server starts: if it's a link that
each deploy switches, start the server again.

Each `p8 serve` worker keeps the classes it has set up for its next requests.
When a PHP file that already ran is replaced by one with other code, the
request after that sets them up again, once; a new file (a template compiled
when it is first shown) costs nothing.

`p8 -S` is PHP's development server and hides nothing, as in PHP.

## Test

php-src's own tests, with php-src checked out at the commit
[p8-test-suite](https://github.com/addiscorp/p8-test-suite) pins
([crates/php-test/php-src](crates/php-test/php-src/README.md)):

```bash
cargo build -p php-test --release
./target/release/php-test ../php-src --suite ../p8-test-suite --php target/release/p8
```

## Embed

Hosts talk only to the `p8` crate. `#![forbid(unsafe_code)]` is on the engine and the hosts. [SECURITY.md](SECURITY.md) is the rule.

```rust
let platform = p8::Platform::new(&[p8::extensions::STANDARD]);
let mut isolate = platform.new_isolate();
let script = platform.compile(b"<?php echo 1 + 2;", "a.php");
```

## See it

- [Playground](https://p8-tour.addis.gg), PHP in the browser.
- [WordPress](https://p8-wordpress.addis.gg), WordPress in the browser.

## License

MIT
