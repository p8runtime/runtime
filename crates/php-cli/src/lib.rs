#![forbid(unsafe_code)] // memory safety is the point of p8; see SECURITY.md
//! What p8 shares with the executables it builds (`p8 compile --native`,
//! whose runtime is the `p8-native` crate's library): the extensions it
//! loads (a package is used only by an engine with the same ones), how
//! OPcache starts, the terminal host, the web server ([`server`]), the deep
//! stack, and the native option itself ([`native`]).

use std::io::Write;

mod http;
mod mime_types;
pub mod native;
mod pool;
pub mod server;
mod status_phrases;

/// `opcache.file_cache=<dir>`: keep compiled files in that directory, for
/// the runs after this one (off unless set, as in PHP). It is OPcache's,
/// so it takes effect only when OPcache starts: in the CLI (`cli`) that
/// needs opcache.enable_cli=1 too, as in PHP 8.6.
pub fn file_cache(platform: p8::Platform, ini: &[(String, String)], cli: bool) -> p8::Platform {
    let value = |name: &str| ini.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.trim().to_string()).or_else(|| platform.ini_default(name));
    if !p8::OpcacheSettings::from_ini(cli, &value).started() {
        return platform;
    }
    let read_only = value("opcache.file_cache_read_only").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "on" | "yes" | "true"));
    match value("opcache.file_cache") {
        Some(dir) if !dir.is_empty() && read_only => platform.read_only_file_cache(dir),
        Some(dir) if !dir.is_empty() => platform.file_cache(dir),
        _ => platform,
    }
}

/// Zend OPcache over the kept files, started as PHP starts it from these
/// settings (`-d`, else the built-in defaults): the CLI (`cli`) needs
/// opcache.enable_cli as well as opcache.enable; php -S does not.
pub fn opcache(platform: p8::Platform, ini: &[(String, String)], cli: bool) -> p8::Platform {
    let value = |name: &str| ini.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone()).or_else(|| platform.ini_default(name));
    let settings = p8::OpcacheSettings::from_ini(cli, &value);
    platform.opcache(settings)
}

/// `--package-check`'s word, for a script's run and for `serve`.
pub fn package_check(word: &str) -> Option<p8::PackageCheck> {
    match word {
        "hash" => Some(p8::PackageCheck::Hash),
        "stat" => Some(p8::PackageCheck::Stat),
        "trust" => Some(p8::PackageCheck::Trust),
        _ => None,
    }
}

/// The extensions p8 loads (`server`: with what the built-in web server
/// adds). A WASI build has no sockets, so it is a PHP built without
/// mysqli, curl, pdo_mysql, sockets and pdo_pgsql: they are not loaded.
pub fn extensions(server: bool) -> Vec<p8::Extension> {
    use p8::extensions::*;
    let mut all = vec![STANDARD];
    if server {
        all.push(SERVER);
    }
    all.extend([
        XML,
        TOKENIZER,
        MBSTRING,
        PCRE,
        #[cfg(not(target_os = "wasi"))]
        MYSQLI,
        #[cfg(not(target_os = "wasi"))]
        CURL,
        GD,
        ZIP,
        FILEINFO,
        SESSION,
        PDO,
        PDO_SQLITE,
        #[cfg(not(target_os = "wasi"))]
        PDO_MYSQL,
        #[cfg(not(target_os = "wasi"))]
        SOCKETS,
        OPENSSL,
        INTL,
        #[cfg(not(target_os = "wasi"))]
        PDO_PGSQL,
    ]);
    all
}

/// `name=value` (a bare name is `name=1`), as php's `-d` takes it.
pub fn setting(text: &str) -> (String, String) {
    let (name, value) = text.split_once('=').unwrap_or((text, "1"));
    (name.trim().to_string(), value.trim().trim_matches('"').to_string())
}

/// Run `f` with a native stack deep enough for deep PHP recursion: on a
/// thread with a 64 MiB stack. WASI has no threads; there the binary's
/// own stack is that size (see build.rs).
#[cfg(not(target_os = "wasi"))]
pub fn on_deep_stack(f: impl FnOnce() -> i32 + Send + 'static) -> i32 {
    std::thread::Builder::new().stack_size(64 * 1024 * 1024).spawn(f).expect("interpreter thread").join().unwrap_or(255)
}

/// Run `f` with a native stack deep enough for deep PHP recursion: WASI
/// has no threads, so the binary's own stack is 64 MiB (see build.rs).
#[cfg(target_os = "wasi")]
pub fn on_deep_stack(f: impl FnOnce() -> i32 + Send + 'static) -> i32 {
    f()
}

/// A script's run ended: a request that went past the hard limit shows
/// PHP's line on stderr (zend_mm_hard_limit_error), its status 137 (the
/// run's: `p8::HARD_LIMIT_STATUS`). Returns `status`.
pub fn ended(context: &p8::Context, status: i32) -> i32 {
    if let Some(line) = context.hard_limit_error() {
        eprintln!("{line}");
    }
    status
}

/// The terminal: a request's output goes to stdout, written through on
/// every write as PHP's CLI does (sapi_cli_ub_write writes each piece to
/// fd 1; implicit_flush is on). Nothing waits in a buffer, so output stays
/// in order with STDERR, a prompt shows before reading STDIN, and
/// fwrite(STDOUT)/fflush(STDOUT) reach the reader at once.
pub struct Stdout(pub std::io::Stdout);

impl p8::Host for Stdout {
    fn write(&mut self, bytes: &[u8]) {
        let mut out = self.0.lock();
        let _ = out.write_all(bytes);
        let _ = out.flush();
    }

    fn flush(&mut self) {
        let _ = self.0.flush();
    }
}
