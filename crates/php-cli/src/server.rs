//! `php -S`: PHP's built-in web server (sapi/cli/php_cli_server.c). One
//! request runs at a time, as in PHP: connections are read on their own
//! threads (so a client that connects and says nothing blocks no one), and
//! the requests they produce run one after the other on the thread that
//! owns the isolate. Every response closes its connection.
//!
//! `-S <addr> --stdio <client>` serves one request the same way, read from
//! stdin with its response written to stdout: how a host without sockets
//! (a WASI runtime) hands a connection's bytes over.

use crate::http::{self, HttpRequest, Parse};
use crate::mime_types::MIME_TYPES;
use crate::status_phrases::STATUS_PHRASES;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// php_cli_server_log_level: 1 process, 2 errors, 3 everything (default).
static LOG_LEVEL: AtomicU8 = AtomicU8::new(3);
const LOG_PROCESS: u8 = 1;
const LOG_ERROR: u8 = 2;
const LOG_MESSAGE: u8 = 3;

pub struct Config {
    pub address: String,
    pub docroot: Option<String>,
    pub router: Option<String>,
    /// `-q` given this many times.
    pub quiet: u8,
    /// `-d name=value` settings, in order.
    pub ini: Vec<(String, String)>,
    /// `p8 serve`: the project served (the document root) from its
    /// package; none for `php -S`.
    pub project: Option<Project>,
    /// `p8 serve`: how many requests run at once, each on a worker of its
    /// own (an isolate on its own thread, APS 8). `php -S` runs one.
    pub workers: usize,
}

/// What `p8 serve` adds to the built-in server: the project's package,
/// which files are taken from (compiled ahead by `p8 compile`, for this
/// server's engine), and a log that says how many files each request
/// read and how many it compiled from source.
pub struct Project {
    /// The package (`<dir>/.p8/package`); missing or not usable, the
    /// project is served from source, and stderr says so once.
    pub package: PathBuf,
    /// A native executable's own engine, which carries its package and
    /// machine code (`native::run`): used instead of the package's file.
    pub native: Option<p8::Platform>,
    /// How each request checks the files it uses.
    pub check: p8::PackageCheck,
}

/// `serve [dir] [--listen <addr>:<port>] [--workers N] [--package-check
/// hash|stat|trust] [-d name=value]...`: what `p8 serve` and a native
/// executable's `serve` take.
#[derive(Debug, PartialEq)]
pub struct Serve {
    pub dir: String,
    pub listen: String,
    /// Requests run at once (default: [`default_workers`]).
    pub workers: Option<usize>,
    /// How a file is seen to have changed (default: `Stat`; see
    /// [`p8::Platform::check_files`]).
    pub check: p8::PackageCheck,
    /// `-d name=value` settings for every request, in order.
    pub ini: Vec<(String, String)>,
}

/// Where `serve` listens unless `--listen` says otherwise.
pub const LISTEN: &str = "127.0.0.1:8000";

/// How many workers `serve` runs unless `--workers` says: two per core.
/// A PHP request blocks its thread while it waits (a database, a file, a
/// remote call), so more workers than cores keep the cores busy, as
/// php-fpm runs more children than cores (APS 8: its worker count, as
/// threads); an idle worker's isolate holds no heap of its own.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_mul(2).max(2)
}

/// A project's package: `<dir>/.p8/package`.
pub fn package_of(dir: &str) -> PathBuf {
    Path::new(dir).join(".p8").join("package")
}

impl Serve {
    /// The arguments after the word `serve`; none when they are not its.
    pub fn parse(mut args: impl Iterator<Item = String>) -> Option<Serve> {
        let (mut dir, mut listen, mut workers, mut check, mut ini) = (None, None, None, None, Vec::new());
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--listen" if listen.is_none() => listen = Some(args.next()?),
                "--workers" if workers.is_none() => workers = Some(args.next()?.parse().ok().filter(|&n: &usize| n > 0)?),
                "--package-check" if check.is_none() => check = Some(crate::package_check(&args.next()?)?),
                "-d" => ini.push(crate::setting(&args.next()?)),
                other if other.starts_with("-d") && other.len() > 2 => ini.push(crate::setting(&other[2..])),
                _ if !arg.starts_with('-') && dir.is_none() => dir = Some(arg),
                _ => return None,
            }
        }
        Some(Serve {
            dir: dir.unwrap_or_else(|| ".".to_string()),
            listen: listen.unwrap_or_else(|| LISTEN.to_string()),
            workers,
            check: check.unwrap_or(p8::PackageCheck::Stat),
            ini,
        })
    }

    /// Serve the project until a signal stops it: from its package, or
    /// with the engine of a native executable. Returns the exit status.
    pub fn run(self, native: Option<p8::Platform>) -> i32 {
        let Serve { dir, listen, workers, check, ini } = self;
        let project = Project { package: package_of(&dir), native, check };
        let workers = workers.unwrap_or_else(default_workers);
        let config = Config { address: listen, docroot: Some(dir), router: None, quiet: 0, ini, project: Some(project), workers };
        crate::on_deep_stack(move || run(config))
    }
}

impl Project {
    /// The native executable's engine, else `platform` taking compiled
    /// files from the package, when it can; `settings` then has it check
    /// them as `check` says (an edited or new file runs its new code: #382,
    /// #383).
    fn attach(&mut self, platform: p8::Platform) -> p8::Platform {
        if let Some(native) = self.native.take() {
            return native;
        }
        let shown = self.package.display();
        match platform.open_package(&self.package, p8::PackageCheck::Hash) {
            Ok(package) => return platform.with_package(package),
            Err(p8::PackageError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("p8: there is no compiled package at {shown}, so every file is compiled from source (`p8 compile` writes it).");
            }
            Err(p8::PackageError::Io(e)) => {
                eprintln!("p8: the package at {shown} could not be read ({}), so every file is compiled from source.", strerror(&e));
            }
            Err(p8::PackageError::OtherEngine) => {
                eprintln!("p8: the package at {shown} was written by another build of p8 or for other extensions, so every file is compiled from source (`p8 compile` writes it again).");
            }
            Err(e) => {
                eprintln!("p8: the package at {shown} cannot be used ({e}), so every file is compiled from source (`p8 compile` writes it again).");
            }
        }
        platform
    }
}

/// What `php -S` sets that differs from the CLI's own defaults: the CLI
/// hardcodes html_errors=0 and max_execution_time=0; the server keeps
/// PHP's (HTML errors, 30 seconds).
const SERVER_INI: &[(&str, &str)] = &[("html_errors", "1"), ("max_execution_time", "30")];

/// "Thu Oct 29 06:47:19 2026" (asctime) for a time in seconds, in UTC.
fn asctime(secs: u64) -> String {
    let (y, mo, d, h, mi, s, wd) = civil(secs);
    format!("{} {} {:2} {:02}:{:02}:{:02} {}", DAYS[wd], MONTHS[mo - 1], d, h, mi, s, y)
}

/// "Thu, 29 Oct 2026 06:47:19 GMT"
fn http_date(secs: u64) -> String {
    let (y, mo, d, h, mi, s, wd) = civil(secs);
    format!("{}, {:02} {} {} {:02}:{:02}:{:02} GMT", DAYS[wd], d, MONTHS[mo - 1], y, h, mi, s)
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// (year, month, day, hour, minute, second, weekday with Sunday 0) in UTC.
fn civil(secs: u64) -> (i64, usize, i64, u64, u64, u64, usize) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let wd = ((days + 4).rem_euclid(7)) as usize;
    (y, m as usize, d, rem / 3600, rem / 60 % 60, rem % 60, wd)
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// sapi_cli_server_log_write(): `[date] message` on stderr when the level allows.
fn log(level: u8, message: &str) {
    if LOG_LEVEL.load(Ordering::Relaxed) < level {
        return;
    }
    let _ = writeln!(std::io::stderr(), "[{}] {}", asctime(now_secs()), message);
}

/// strerror() text of an I/O error (std appends " (os error N)").
fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// php_cli_server_parse_addr(): `host:port` or `[host]:port`.
fn parse_addr(addr: &str) -> Option<(String, u16)> {
    let (host, rest) = if let Some(inner) = addr.strip_prefix('[') {
        let end = inner.find(']')?;
        let rest = inner[end + 1..].strip_prefix(':')?;
        (inner[..end].to_string(), rest)
    } else {
        let colon = addr.find(':')?;
        (addr[..colon].to_string(), &addr[colon + 1..])
    };
    // strtol(): a number, nothing after it.
    let digits = rest.strip_prefix(['-', '+']).unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let port: i64 = rest.parse().ok()?;
    if !(0..=65535).contains(&port) {
        return None;
    }
    Some((host, port as u16))
}

/// A connection with a request read off it (no stream: stdin and stdout).
struct Incoming {
    stream: Option<TcpStream>,
    peer: String,
    request: Box<HttpRequest>,
}

/// The limit the watchdog reports when it fires.
static LIMIT_SECONDS: AtomicU32 = AtomicU32::new(0);

/// A watchdog's deadline (none: disarmed) and whether it is to stop (its
/// isolate is gone), with the condition its thread waits on.
type WatchState = Arc<(Mutex<(Option<Instant>, bool)>, Condvar)>;

/// Stops the request that runs past max_execution_time, and leaves one
/// that finished alone. One per isolate (each worker's own).
struct Watchdog {
    state: WatchState,
}

impl Watchdog {
    /// Where there are no threads (WASI) nothing watches, and the limit is
    /// not kept, as in a PHP built without timers.
    fn start(handle: p8::InterruptHandle) -> Watchdog {
        let state: WatchState = Arc::new((Mutex::new((None, false)), Condvar::new()));
        let shared = Arc::clone(&state);
        let _ = std::thread::Builder::new().spawn(move || {
            let (lock, cv) = &*shared;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !state.1 {
                match state.0 {
                    None => state = cv.wait(state).unwrap_or_else(|e| e.into_inner()),
                    Some(at) => {
                        let now = Instant::now();
                        if now >= at {
                            state.0 = None;
                            handle.timeout(u64::from(LIMIT_SECONDS.load(Ordering::Relaxed)));
                        } else {
                            state = cv.wait_timeout(state, at - now).unwrap_or_else(|e| e.into_inner()).0;
                        }
                    }
                }
            }
        });
        Watchdog { state }
    }

    /// Stop the request in `seconds` (none: not at all) unless disarmed first.
    fn arm(&self, seconds: u64) {
        let (lock, cv) = &*self.state;
        lock.lock().unwrap_or_else(|e| e.into_inner()).0 = (seconds > 0).then(|| Instant::now() + Duration::from_secs(seconds));
        cv.notify_all();
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        lock.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        cv.notify_all();
    }
}

/// What a request needs from its connection while the script runs: the
/// response head waits until the first output or the end, so a router
/// that declines can still discard it.
struct Conn {
    out: std::io::BufWriter<Box<dyn Write>>,
    host: Option<Vec<u8>>,
    head_only: bool,
    protocol: u32,
    pending: Option<Vec<u8>>,
    sent: bool,
}

impl Conn {
    /// "HTTP/1.1 200 OK\r\n"
    fn status_line(protocol: u32, code: i64) -> String {
        let code = if code == 0 { 200 } else { code };
        format!("HTTP/{}.{} {} {}\r\n", protocol / 100, protocol % 100, code, status_phrase(code))
    }

    /// The headers every response starts with (append_essential_headers()).
    fn essential(&self, has_date: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(host) = &self.host {
            out.extend_from_slice(b"Host: ");
            out.extend_from_slice(host);
            out.extend_from_slice(b"\r\n");
        }
        if !has_date {
            out.extend_from_slice(format!("Date: {}\r\n", http_date(now_secs())).as_bytes());
        }
        out.extend_from_slice(b"Connection: close\r\n");
        out
    }

    fn send_pending(&mut self) {
        if let Some(head) = self.pending.take() {
            let _ = self.out.write_all(&head);
            self.sent = true;
        }
    }

    /// The end of the response: a head nobody sent yet goes now.
    fn finish(&mut self) {
        self.send_pending();
        let _ = self.out.flush();
    }

    /// The request died (the hard memory limit): what is still buffered
    /// here never goes out, and the connection is closed where it is, as a
    /// web server sees it when a php-fpm child exits mid-request.
    fn abandon(self) {
        let (_connection, _unsent) = self.out.into_parts();
    }
}

impl p8::Host for Conn {
    fn write(&mut self, bytes: &[u8]) {
        self.send_pending();
        if !self.head_only {
            let _ = self.out.write_all(bytes);
        }
    }

    fn flush(&mut self) {
        self.send_pending();
        let _ = self.out.flush();
    }

    fn head(&mut self, response: &p8::Response) {
        if self.sent {
            return;
        }
        let mut out = match &response.status_line {
            Some(line) => {
                let mut l = line.clone();
                l.extend_from_slice(b"\r\n");
                l
            }
            None => Conn::status_line(self.protocol, response.status).into_bytes(),
        };
        let has_date = response.headers.iter().any(|h| h.len() > 5 && h[..5].eq_ignore_ascii_case(b"Date:"));
        out.extend_from_slice(&self.essential(has_date));
        for h in response.headers.iter().filter(|h| !h.is_empty()) {
            out.extend_from_slice(h);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        self.pending = Some(out);
    }
}

fn status_phrase(code: i64) -> &'static str {
    STATUS_PHRASES.iter().find(|(c, _)| i64::from(*c) == code).map_or("Unknown Status Code", |(_, p)| p)
}

/// normalize_vpath(): percent-decode, collapse slashes, resolve . and ..
fn normalize_vpath(raw: &[u8]) -> Vec<u8> {
    // php_raw_url_decode
    let mut s = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() && raw[i + 1].is_ascii_hexdigit() && raw[i + 2].is_ascii_hexdigit() {
            let h = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            s.push(h(raw[i + 1]) << 4 | h(raw[i + 2]));
            i += 3;
        } else {
            s.push(raw[i]);
            i += 1;
        }
    }
    let mut end = s.len();
    let mut p = 0;
    if p < end && s[p] == b'/' {
        let mut n = p;
        while n < end && s[n] == b'/' {
            n += 1;
        }
        p += 1;
        s.copy_within(n..end, p);
        end -= n - p;
    }
    while p < end {
        let mut n = p;
        while n < end && s[n] != b'/' {
            n += 1;
        }
        if n - p == 2 && s[p] == b'.' && s[p + 1] == b'.' {
            if p > 0 {
                p -= 1;
                loop {
                    if p == 0 {
                        if s[p] == b'/' {
                            p += 1;
                        }
                        break;
                    }
                    p -= 1;
                    if s[p] == b'/' {
                        p += 1;
                        break;
                    }
                }
            }
            while n < end && s[n] == b'/' {
                n += 1;
            }
            s.copy_within(n..end, p);
            end -= n - p;
        } else if n - p == 1 && s[p] == b'.' {
            while n < end && s[n] == b'/' {
                n += 1;
            }
            s.copy_within(n..end, p);
            end -= n - p;
        } else if n < end {
            let mut nn = n;
            while nn < end && s[nn] == b'/' {
                nn += 1;
            }
            p = n + 1;
            s.copy_within(nn..end, p);
            end -= nn - p;
        } else {
            p = n;
        }
    }
    s.truncate(end);
    s
}

/// What a request's path resolves to under the document root.
#[derive(Default)]
struct Resolved {
    /// The path after resolving (an index file appended): SCRIPT_NAME.
    vpath: Vec<u8>,
    /// The file it names, if it names one.
    path_translated: Option<Vec<u8>>,
    path_info: Option<Vec<u8>>,
    size: u64,
}

fn to_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(target_os = "wasi")]
    use std::os::wasi::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// php_cli_server_request_translate_vpath(): the file a path names, found by
/// walking up until something exists; what was left over is PATH_INFO. A
/// directory means its index.php or index.html.
fn translate_vpath(docroot: &[u8], vpath: Vec<u8>) -> Resolved {
    let mut buf = docroot.to_vec();
    let start = buf.len();
    if !vpath.is_empty() {
        if vpath[0] != b'/' {
            buf.push(b'/');
        }
        buf.extend_from_slice(&vpath);
    }
    let full = buf.len();
    let mut q = full;
    let mut prev: Option<Vec<u8>> = None;
    let mut size = 0;
    while q > 0 {
        if let Ok(m) = std::fs::metadata(to_path(&buf[..q])) {
            if m.is_dir() {
                let mut dir = buf[..q].to_vec();
                if dir.last() != Some(&b'/') {
                    dir.push(b'/');
                }
                let mut found = None;
                for index in ["index.php", "index.html"] {
                    let mut candidate = dir.clone();
                    candidate.extend_from_slice(index.as_bytes());
                    if let Ok(im) = std::fs::metadata(to_path(&candidate))
                        && im.is_file()
                    {
                        found = Some((candidate, im.len()));
                        break;
                    }
                }
                let Some((candidate, len)) = found else {
                    return Resolved { vpath, ..Resolved::default() };
                };
                buf = candidate;
                q = buf.len();
                size = len;
            } else {
                size = m.len();
            }
            break;
        }
        // One component up; the rest is path info.
        loop {
            if q == 0 {
                break;
            }
            q -= 1;
            if buf[q] == b'/' {
                break;
            }
        }
        prev = Some(buf[q..full].to_vec());
    }
    let q = q.max(start);
    Resolved { vpath: buf[start..q].to_vec(), path_translated: Some(buf[..q].to_vec()), path_info: prev, size }
}

/// The extension a path ends in, the way the server takes it (after the last '.').
fn extension(vpath: &[u8]) -> &[u8] {
    match vpath.iter().rposition(|&c| c == b'.') {
        Some(i) => &vpath[i + 1..],
        None => &vpath[vpath.len()..],
    }
}

/// htmlspecialchars(ENT_QUOTES, double_encode=false) of a request URI; text
/// that is not UTF-8 gives nothing.
fn html_escape(uri: &[u8]) -> String {
    let Ok(s) = std::str::from_utf8(uri) else { return String::new() };
    let mut out = String::new();
    for (i, c) in s.char_indices() {
        match c {
            '&' if !is_entity(&s.as_bytes()[i..]) => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            c => out.push(c),
        }
    }
    out
}

/// Whether `s` starts with a complete entity (`&amp;`, `&#38;`, `&#x26;`):
/// double_encode=0 leaves those alone.
fn is_entity(s: &[u8]) -> bool {
    let Some(semi) = s.iter().position(|&c| c == b';') else { return false };
    match &s[1..semi] {
        [] => false,
        [b'#', b'x' | b'X', hex @ ..] => !hex.is_empty() && hex.iter().all(u8::is_ascii_hexdigit),
        [b'#', dec @ ..] => !dec.is_empty() && dec.iter().all(u8::is_ascii_digit),
        name => name.iter().all(u8::is_ascii_alphanumeric),
    }
}

const ERROR_CSS: &str = "<style>\nbody { background-color: #fcfcfc; color: #333333; margin: 0; padding:0; }\nh1 { font-size: 1.5em; font-weight: normal; background-color: #9999cc; min-height:2em; line-height:2em; border-bottom: 1px inset black; margin: 0; }\nh1, p { padding-left: 10px; }\ncode.url { background-color: #eeeeee; font-family:monospace; padding:0 2px;}\n</style>\n";

/// The address and the document root of `config`; none (after saying why)
/// when either is wrong.
fn address_and_docroot(config: &Config) -> Option<(String, u16, String)> {
    LOG_LEVEL.store(3u8.saturating_sub(config.quiet).max(1), Ordering::Relaxed);
    let Some((host, port)) = parse_addr(&config.address) else {
        eprintln!("Invalid address: {}", config.address);
        return None;
    };
    let docroot = match &config.docroot {
        Some(dir) => {
            let Ok(meta) = std::fs::metadata(dir) else {
                eprintln!("Directory {dir} does not exist.");
                return None;
            };
            if !meta.is_dir() {
                eprintln!("{dir} is not a directory.");
                return None;
            }
            p8::canonicalize(dir).map_or(dir.clone(), |p| p.to_string_lossy().into_owned())
        }
        None => std::env::current_dir().map_or(".".into(), |p| p.to_string_lossy().into_owned()),
    };
    Some((host, port, docroot))
}

/// What every worker of the server shares: one engine (a file is compiled
/// once per process, whichever worker needs it first, and every worker
/// runs that code: APS 13 §1) and the server's settings.
#[derive(Clone)]
struct Settings {
    platform: Arc<p8::Platform>,
    host: String,
    port: u16,
    docroot: String,
    router: Option<String>,
    ini: Vec<(String, String)>,
    limit: u64,
    /// `p8 serve`: the folder its package is in, which is never served.
    /// Each request's log line then says how many files it read (none,
    /// once they are known and until one changes) and how many it compiled
    /// from source (none, for a project served from its package).
    project: Option<PathBuf>,
    /// A native executable that serves: its own file, which holds the
    /// package and so is never served either.
    executable: Option<PathBuf>,
}

impl Settings {
    /// `p8 serve`: whether a request for `vpath` (normalized) is answered
    /// as if there were nothing there: a hidden name in the path, or a
    /// link to a hidden file of the served folder or to p8's package (in
    /// its folder, or in the native executable that serves). Links
    /// that leave the folder are followed: whoever made one meant to serve
    /// what it leads to (Laravel's public/storage). `php -S` hides nothing.
    fn hides(&self, vpath: &[u8], resolved: &Resolved) -> bool {
        let Some(package_dir) = &self.project else { return false };
        if is_hidden(vpath) {
            return true;
        }
        let Some(file) = &resolved.path_translated else { return false };
        let Ok(file) = p8::canonicalize(to_path(file)) else { return true };
        file.strip_prefix(&self.docroot).is_ok_and(|inside| is_hidden(inside.as_os_str().as_encoded_bytes()))
            || p8::canonicalize(package_dir).is_ok_and(|dir| file.starts_with(dir))
            || self.executable.as_ref().is_some_and(|exe| file == *exe)
    }
}

/// Whether a path under the served folder has a name that starts with a
/// dot (`.env`, `.git/config`). `/.well-known/` (RFC 8615) is public, but
/// not a hidden name inside it.
fn is_hidden(path: &[u8]) -> bool {
    let mut names = path.split(|&c| c == b'/').filter(|name| !name.is_empty()).peekable();
    names.next_if_eq(&b".well-known".as_slice());
    names.any(|name| name[0] == b'.')
}

/// The engine and the server's settings, for workers to run requests with.
fn settings(config: &mut Config, host: String, port: u16, docroot: String) -> Settings {
    let platform = p8::Platform::new(&crate::extensions(true))
        // Each file is compiled once, and again only when its source changes.
        .keep_compiled();
    let native = config.project.as_ref().is_some_and(|project| project.native.is_some());
    let executable = native.then(|| std::env::current_exe().ok()).flatten().and_then(|exe| p8::canonicalize(exe).ok());
    let platform = match &mut config.project {
        Some(project) => project.attach(platform).check_files(project.check),
        None => platform,
    };
    let mut ini: Vec<(String, String)> = SERVER_INI.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    ini.extend(config.ini.iter().cloned());
    // `p8 serve`: the package and the files kept by their source are its
    // cache (APS 8: by path and content), so an edited file runs its new
    // code at the next request (`check_files`); OPcache's rules (a file
    // checked by its time every revalidate_freq seconds) are php -S's only.
    let platform = match config.project {
        Some(_) => platform,
        None => {
            let platform = crate::file_cache(platform, &ini, false);
            // php -S is not the CLI: OPcache runs with opcache.enable alone, as in PHP.
            crate::opcache(platform, &ini, false)
        }
    };
    let limit = ini.iter().rev().find(|(n, _)| n == "max_execution_time").and_then(|(_, v)| v.trim().parse::<u32>().ok()).unwrap_or(0);
    LIMIT_SECONDS.store(limit, Ordering::Relaxed);
    let project = config.project.as_ref().and_then(|project| project.package.parent()).map(Path::to_path_buf);
    Settings { platform: Arc::new(platform), host, port, docroot, router: config.router.clone(), ini, limit: u64::from(limit), project, executable }
}

/// A worker: an isolate on this thread, its watchdog, and the settings.
fn worker(settings: &Settings) -> (Server, p8::Isolate) {
    let mut isolate = settings.platform.new_isolate();
    if settings.router.is_none() {
        isolate.keep_classes();
    }
    let watchdog = Watchdog::start(isolate.interrupt_handle());
    (Server { s: settings.clone(), watchdog, died: false }, isolate)
}

/// `php -S` for one request read from stdin, as from a connection from
/// `client`; the response goes to stdout. 1 when no request could be read.
pub fn run_stdio(mut config: Config, client: String) -> i32 {
    let Some((host, port, docroot)) = address_and_docroot(&config) else { return 1 };
    let mut buf = Vec::new();
    if let Err(e) = std::io::stdin().read_to_end(&mut buf) {
        log(LOG_ERROR, &format!("{client} Invalid request ({})", strerror(&e)));
        return 1;
    }
    let request = match http::parse(&buf) {
        Parse::Complete(request) => request,
        Parse::Incomplete => {
            if buf.iter().all(|&c| c == b'\r' || c == b'\n') {
                log(LOG_MESSAGE, &format!("{client} Closed without sending a request; it was probably just an unused speculative preconnection"));
            } else {
                log(LOG_ERROR, &format!("{client} Invalid request (Unexpected EOF)"));
            }
            return 1;
        }
        Parse::Malformed => {
            let why = if buf[0] & 0x80 != 0 || buf[0] == 0x16 { "Unsupported SSL request" } else { "Malformed HTTP request" };
            log(LOG_ERROR, &format!("{client} Invalid request ({why})"));
            return 1;
        }
    };
    log(LOG_MESSAGE, &format!("{client} Accepted"));
    let (mut server, mut isolate) = worker(&settings(&mut config, host, port, docroot));
    // (One request, and the process ends: nothing to replace.)
    let _ = server.handle(&mut isolate, Incoming { stream: None, peer: client, request });
    0
}

pub fn run(mut config: Config) -> i32 {
    let Some((host, port, docroot)) = address_and_docroot(&config) else { return 1 };
    // php_network_listen_socket(): the first address that binds.
    let shown = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let addrs: Vec<SocketAddr> = match (host.as_str(), port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => {
            log(LOG_ERROR, &format!("Failed to listen on {shown} (reason: {})", strerror(&e)));
            return 1;
        }
    };
    let mut listener = None;
    let mut last_error = None;
    for addr in &addrs {
        match TcpListener::bind(addr) {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => last_error = Some(e),
        }
    }
    let Some(listener) = listener else {
        let reason = last_error.map_or_else(|| "?".to_string(), |e| strerror(&e));
        log(LOG_ERROR, &format!("Failed to listen on {shown} (reason: {reason})"));
        return 1;
    };
    let port = listener.local_addr().map_or(port, |a| a.port());
    let shown = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    match &config.project {
        Some(_) => log(LOG_PROCESS, &format!("p8 {} serving {docroot} at http://{shown}", p8::P8_VERSION)),
        None => log(LOG_PROCESS, &format!("PHP {} Development Server (http://{shown}) started", p8::PHP_VERSION)),
    }

    let settings = settings(&mut config, host, port, docroot);
    let workers = if settings.project.is_some() { config.workers.max(1) } else { 1 };
    let (tx, rx) = mpsc::channel::<Incoming>();
    let flight = Arc::new(Flight::default());
    let done = Arc::clone(&flight);
    crate::pool::start(workers, rx, move || worker(&settings), move |state: &mut (Server, p8::Isolate), incoming: Incoming| {
        // Counted out however the request ends (a panic included).
        let _landed = Landed(&done);
        let (server, isolate) = state;
        // Past the hard limit the worker is replaced (pool.rs).
        server.handle(isolate, incoming) == Handled::Died
    });
    let (stop, stopped) = mpsc::channel::<()>();
    // `p8 serve` stops cleanly on SIGINT or SIGTERM; php -S ends as PHP's does.
    if config.project.is_some() {
        stop_on_signal(stop.clone());
    }
    let address = listener.local_addr().ok();
    let accepting = Arc::clone(&flight);
    std::thread::spawn(move || accept_loop(listener, tx, accepting));
    let _ = stopped.recv();
    drop(stop);
    // Stopping: no new request is taken; the ones taken finish, for as long
    // as max_execution_time lets a request run (and a little more).
    log(LOG_PROCESS, "p8 is stopping: the requests in progress finish first");
    let left = flight.close(Duration::from_secs(config_limit(&config) + 5));
    // The accept thread waits in accept(): a connection wakes it to stop.
    if let Some(address) = address {
        let _ = TcpStream::connect_timeout(&address, Duration::from_secs(1));
    }
    if left > 0 {
        log(LOG_PROCESS, &format!("p8 stopped with {left} request(s) unfinished"));
        return 1;
    }
    log(LOG_PROCESS, "p8 stopped");
    0
}

/// Send on `stop` when the process gets SIGINT or SIGTERM.
#[cfg(not(target_family = "wasm"))]
fn stop_on_signal(stop: mpsc::Sender<()>) {
    if let Err(e) = ctrlc::set_handler(move || {
        let _ = stop.send(());
    }) {
        log(LOG_ERROR, &format!("p8: stopping on a signal is not available ({e}); end the server by killing it"));
    }
}

/// WebAssembly has no signals.
#[cfg(target_family = "wasm")]
fn stop_on_signal(_: mpsc::Sender<()>) {}

/// The max_execution_time requests run with (the server's default, else
/// what `-d` set).
fn config_limit(config: &Config) -> u64 {
    let set = config.ini.iter().rev().find(|(n, _)| n == "max_execution_time").map(|(_, v)| v.as_str());
    let default = SERVER_INI.iter().find(|(n, _)| *n == "max_execution_time").map(|(_, v)| *v);
    set.or(default).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// The requests taken and not yet answered, and whether the server is
/// stopping (then none is taken).
#[derive(Default)]
struct Flight {
    state: Mutex<(usize, bool)>,
    changed: Condvar,
}

impl Flight {
    /// Take one more request: false when the server is stopping.
    fn take(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.1 {
            return false;
        }
        state.0 += 1;
        true
    }

    fn landed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = state.0.saturating_sub(1);
        self.changed.notify_all();
    }

    fn closing(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    /// Take no more requests, and wait (at most `bound`) for the ones
    /// taken; how many are left.
    fn close(&self, bound: Duration) -> usize {
        let until = Instant::now() + bound;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.1 = true;
        while state.0 > 0 {
            let now = Instant::now();
            if now >= until {
                break;
            }
            state = self.changed.wait_timeout(state, until - now).unwrap_or_else(|e| e.into_inner()).0;
        }
        state.0
    }
}

/// A request answered (or given up on), when dropped.
struct Landed<'a>(&'a Flight);

impl Drop for Landed<'_> {
    fn drop(&mut self) {
        self.0.landed();
    }
}

/// Accept connections; each is read on a thread of its own.
fn accept_loop(listener: TcpListener, tx: mpsc::Sender<Incoming>, flight: Arc<Flight>) {
    loop {
        let (stream, addr) = match listener.accept() {
            Ok(c) => c,
            Err(e) => {
                log(LOG_ERROR, &format!("Failed to accept a client (reason: {})", strerror(&e)));
                continue;
            }
        };
        if flight.closing() {
            return;
        }
        let peer = addr.to_string();
        log(LOG_MESSAGE, &format!("{peer} Accepted"));
        let (tx, flight) = (tx.clone(), Arc::clone(&flight));
        std::thread::spawn(move || read_request(stream, peer, tx, &flight));
    }
}

/// php_cli_server_client_read_request(): bytes in until a request is whole.
fn read_request(mut stream: TcpStream, peer: String, tx: mpsc::Sender<Incoming>, flight: &Flight) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16383];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e) => {
                log(LOG_ERROR, &format!("{peer} Invalid request ({})", strerror(&e)));
                close(&peer);
                return;
            }
        };
        if n == 0 {
            if buf.iter().all(|&c| c == b'\r' || c == b'\n') {
                log(LOG_MESSAGE, &format!("{peer} Closed without sending a request; it was probably just an unused speculative preconnection"));
            } else {
                log(LOG_ERROR, &format!("{peer} Invalid request (Unexpected EOF)"));
            }
            close(&peer);
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        match http::parse(&buf) {
            Parse::Complete(request) => {
                // A server that is stopping takes no new request: the
                // connection closes unanswered.
                if !flight.take() {
                    close(&peer);
                    return;
                }
                if tx.send(Incoming { stream: Some(stream), peer, request }).is_err() {
                    flight.landed();
                }
                return;
            }
            Parse::Incomplete => {}
            Parse::Malformed => {
                let why = if buf[0] & 0x80 != 0 || buf[0] == 0x16 { "Unsupported SSL request" } else { "Malformed HTTP request" };
                log(LOG_ERROR, &format!("{peer} Invalid request ({why})"));
                close(&peer);
                return;
            }
        }
    }
}

fn close(peer: &str) {
    log(LOG_MESSAGE, &format!("{peer} Closing"));
}


/// One worker's server: the shared settings, and the watchdog of its isolate.
struct Server {
    s: Settings,
    watchdog: Watchdog,
    /// The request being handled went past the hard memory limit: this
    /// worker is to be replaced (see `Server::handle`).
    died: bool,
}

/// How a script run ended.
struct Ran {
    /// The router said false: what it left of the request variables.
    declined: Option<p8::Carried>,
    status: i64,
    /// " - message in file on line N" when it ended with a fatal error.
    fatal: Option<String>,
}

/// How a request's handling ended, for the worker that ran it.
#[derive(PartialEq)]
enum Handled {
    /// Answered (or closed after a bad request): the worker goes on.
    Done,
    /// It went past the hard memory limit: the worker is replaced.
    Died,
}

/// Why a script could not be run.
enum CompileFailure {
    Source(p8::Error),
    Read,
}

impl Server {
    /// The compiled form of `path` (the platform keeps what it compiled
    /// while the source is the same; `p8 serve`'s reads it only if it has
    /// to).
    fn compile(&mut self, path: &Path) -> Result<Rc<p8::Script>, CompileFailure> {
        let file = p8::canonicalize(path).map_or_else(|_| path.to_string_lossy().into_owned(), |p| p.to_string_lossy().into_owned());
        if let Some(script) = self.s.platform.compile_file(&file) {
            return script.map(Rc::new).map_err(CompileFailure::Source);
        }
        let source = std::fs::read(path).map_err(|_| CompileFailure::Read)?;
        Ok(Rc::new(self.s.platform.compile(&source, &file).map_err(CompileFailure::Source)?))
    }

    /// $_SERVER as sapi_cli_server_register_variables() builds it.
    fn p8_request(&self, incoming: &Incoming, resolved: &Resolved, router_used: bool) -> p8::Request {
        let req = &incoming.request;
        let mut server: Vec<(Vec<u8>, Vec<u8>, bool)> = Vec::new();
        let mut known = |name: &str, value: &[u8]| server.push((name.as_bytes().to_vec(), value.to_vec(), true));
        known("DOCUMENT_ROOT", self.s.docroot.as_bytes());
        // addr_str is "ip:port" or "[ip]:port".
        let peer = incoming.peer.as_str();
        match peer.rfind(':') {
            Some(i) => {
                let addr = peer[..i].trim_start_matches('[').trim_end_matches(']');
                known("REMOTE_ADDR", addr.as_bytes());
                known("REMOTE_PORT", &peer.as_bytes()[i + 1..]);
            }
            None => known("REMOTE_ADDR", peer.as_bytes()),
        }
        known("SERVER_SOFTWARE", format!("PHP/{} (Development Server)", p8::PHP_VERSION).as_bytes());
        known("SERVER_PROTOCOL", format!("HTTP/{}.{}", req.protocol / 100, req.protocol % 100).as_bytes());
        known("SERVER_NAME", self.s.host.as_bytes());
        known("SERVER_PORT", self.s.port.to_string().as_bytes());
        known("REQUEST_URI", &req.request_uri);
        known("REQUEST_METHOD", req.method.as_bytes());
        known("SCRIPT_NAME", &resolved.vpath);
        if let Some(p) = &resolved.path_translated {
            known("SCRIPT_FILENAME", p);
        } else if let (true, Some(router)) = (router_used, &self.s.router) {
            known("SCRIPT_FILENAME", router.as_bytes());
        }
        if let Some(info) = &resolved.path_info {
            known("PATH_INFO", info);
        }
        let info = resolved.path_info.as_deref().unwrap_or_default();
        known("PHP_SELF", &[resolved.vpath.as_slice(), info].concat());
        if let Some(q) = &req.query {
            known("QUERY_STRING", q);
        }
        for (name, value) in &req.headers {
            let key: Vec<u8> = name.iter().map(|&c| if c == b'-' { b'_' } else { c.to_ascii_uppercase() }).collect();
            if key == b"CONTENT_TYPE" || key == b"CONTENT_LENGTH" {
                server.push((key.clone(), value.clone(), false));
            }
            server.push(([b"HTTP_".as_slice(), &key].concat(), value.clone(), false));
        }
        p8::Request {
            method: req.method.to_string(),
            query: req.query.clone(),
            headers: req.headers.clone(),
            headers_original: req.headers_original.clone(),
            server,
            body: req.body.clone(),
        }
    }

    /// Run a PHP file as a request of its own (the router, or the target).
    fn execute(&mut self, isolate: &mut p8::Isolate, conn: &mut Conn, file: &Path, request: &p8::Request, router: bool, carried: Option<p8::Carried>) -> Ran {
        let script = self.compile(file);
        self.watchdog.arm(self.s.limit);
        let mut context = isolate.new_context(conn);
        // The request starts in its script's folder, as PHP's servers start
        // it: php_execute_script changes to the primary script's directory
        // (VCWD_CHDIR_FILE, main/main.c:2592-2599) unless the SAPI says not
        // to, which php-fpm does not (fpm_main.c) and the CLI server does
        // only for its router (php_cli_server.c:2332, "Don't chdir to the
        // router script"), which then runs in the directory the server
        // started in. The directory is the request's own (#459, PHP's
        // virtual cwd): a chdir() in it is seen by no other request, on
        // this worker or another, and the process's never moves.
        if !router && let Some(dir) = file.parent() {
            context.set_working_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { dir });
        }
        for (name, value) in &self.s.ini {
            context.set_ini(name, value);
        }
        context.serve(request, carried);
        match script {
            Ok(script) => {
                let status = if router { context.run_router(&script) } else { context.run(&script) };
                // Past the hard limit PHP writes its line to stderr and the
                // process ends (zend_mm_hard_limit_error, Zend/zend_alloc.c:484,
                // `_exit(137)`): the line goes out here, the same one `p8
                // file.php` prints, and this worker dies (`Server::handle`).
                if status == p8::HARD_LIMIT_STATUS && context.hard_limit_error().is_some() {
                    crate::ended(&context, status);
                    self.died = true;
                }
            }
            Err(CompileFailure::Source(error)) => {
                context.fail(&error);
            }
            // PHP's "Failed opening required" is not reproduced: nothing runs.
            Err(CompileFailure::Read) => {}
        }
        self.watchdog.arm(0);
        let declined = context.declined();
        let status = context.status();
        const FATAL: i64 = 1 | 4 | 16 | 64 | 256 | 4096;
        let fatal = context.last_error().filter(|(level, ..)| level & FATAL != 0).map(|(_, m, f, l)| format!(" - {m} in {f} on line {l}"));
        Ran { declined, status, fatal }
    }

    fn handle(&mut self, isolate: &mut p8::Isolate, incoming: Incoming) -> Handled {
        let peer = incoming.peer.clone();
        let write_half: Box<dyn Write> = match &incoming.stream {
            Some(stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                let Ok(write_half) = stream.try_clone() else {
                    close(&peer);
                    return Handled::Done;
                };
                Box::new(write_half)
            }
            None => Box::new(std::io::stdout()),
        };
        let request = &incoming.request;
        let mut conn = Conn {
            out: std::io::BufWriter::with_capacity(16 * 1024, write_half),
            host: request.header("host").map(<[u8]>::to_vec),
            head_only: request.method == "HEAD",
            protocol: request.protocol,
            pending: None,
            sent: false,
        };
        // A request that fails inside p8 (a panic) gets PHP's error page,
        // if nothing was sent yet; its worker is then replaced (pool.rs).
        self.died = false;
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.dispatch(isolate, &incoming, &mut conn))).err();
        if self.died && failed.is_none() {
            // As when a php-fpm child exits mid-request: nothing more is
            // sent and the connection closes (a proxy in front answers
            // 502); the master logs the exit and starts a new child in its
            // place (fpm_children_bury, sapi/fpm/fpm/fpm_children.c:308,
            // :344), the other children untouched. Here the worker thread
            // drops its isolate (and with it the request's memory) and
            // makes a new one from the same compiled code (pool.rs).
            conn.abandon();
            close(&peer);
            if let Some(stream) = &incoming.stream {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            return Handled::Died;
        }
        if failed.is_some() && !conn.sent {
            conn.pending = None;
            self.error_page(&incoming, &mut conn, 500);
        }
        conn.finish();
        if let Some(panic) = failed {
            close(&peer);
            if let Some(stream) = &incoming.stream {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            log(LOG_ERROR, &format!("{peer} p8 failed running this request; its worker is replaced"));
            std::panic::resume_unwind(panic);
        }
        // Said before the connection closes, as PHP's server does: the
        // client may connect again as soon as it is closed, and that
        // connection's "Accepted" comes after this one's "Closing".
        close(&peer);
        if let Some(stream) = &incoming.stream {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        Handled::Done
    }

    /// The log line of a request that went past the hard memory limit (its
    /// worker is replaced), as php-fpm's master logs a child that exited
    /// (fpm_children.c:308: "child N exited with code 137").
    fn log_died(&self, incoming: &Incoming) {
        let req = &incoming.request;
        let uri = String::from_utf8_lossy(&req.request_uri);
        log(LOG_ERROR, &format!("{} [-]: {} {} - past the hard memory limit: nothing is sent, the connection is closed and a new worker takes this one's place", incoming.peer, req.method, uri));
    }

    /// php_cli_server_log_response()
    fn log_response(&self, incoming: &Incoming, status: i64, message: Option<&str>, fatal: Option<&str>) {
        let req = &incoming.request;
        let uri = String::from_utf8_lossy(&req.request_uri);
        let mut line = format!("{} [{}]: {} {}", incoming.peer, status, req.method, uri);
        if let Some(m) = message {
            line.push_str(" - ");
            line.push_str(m);
        }
        if let Some(f) = fatal {
            line.push_str(f);
        }
        log(LOG_MESSAGE, &line);
    }

    /// php_cli_server_dispatch()
    fn dispatch(&mut self, isolate: &mut p8::Isolate, incoming: &Incoming, conn: &mut Conn) {
        let req = &incoming.request;
        if req.not_implemented {
            self.error_page(incoming, conn, 501);
            return;
        }
        // What this request reads and compiles is counted on its worker's
        // thread: other workers compile alongside it.
        let (read, compiled) = (p8::read_on_this_thread(), p8::compiled_on_this_thread());
        let vpath = normalize_vpath(req.path.as_deref().unwrap_or_default());
        let resolved = translate_vpath(self.s.docroot.as_bytes(), vpath.clone());
        if self.s.hides(&vpath, &resolved) {
            self.error_page(incoming, conn, 404);
            return;
        }
        let ext = extension(&resolved.vpath).to_ascii_lowercase();
        let is_static = ext != b"php" || resolved.path_translated.is_none();
        let mut carried = None;
        if let Some(router) = self.s.router.clone() {
            let p8req = self.p8_request(incoming, &resolved, true);
            let ran = self.execute(isolate, conn, Path::new(&router), &p8req, true, None);
            if self.died {
                self.log_died(incoming);
                return;
            }
            if ran.declined.is_none() {
                return;
            }
            // The router said false: serve the request itself. A head it
            // built is dropped.
            conn.pending = None;
            carried = ran.declined;
        }
        if is_static {
            self.send_static(incoming, conn, &resolved, &ext);
            return;
        }
        // A PHP script.
        let Some(path) = resolved.path_translated.clone() else { return };
        if path.contains(&0) {
            self.error_page(incoming, conn, 400);
            return;
        }
        let p8req = self.p8_request(incoming, &resolved, false);
        let ran = self.execute(isolate, conn, &to_path(&path), &p8req, false, carried);
        if self.died {
            self.log_died(incoming);
            return;
        }
        let counted = self.s.project.is_some().then(|| {
            let files = |n: usize| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
            format!("{} read - {} compiled from source", files(p8::read_on_this_thread() - read), files(p8::compiled_on_this_thread() - compiled))
        });
        self.log_response(incoming, ran.status, counted.as_deref(), ran.fatal.as_deref());
    }

    /// php_cli_server_begin_send_static()
    fn send_static(&mut self, incoming: &Incoming, conn: &mut Conn, resolved: &Resolved, ext: &[u8]) {
        let req = &incoming.request;
        if matches!(req.method, "DELETE" | "PUT" | "PATCH") {
            self.error_page(incoming, conn, 405);
            return;
        }
        let Some(path) = &resolved.path_translated else {
            self.error_page(incoming, conn, 404);
            return;
        };
        if path.contains(&0) {
            self.error_page(incoming, conn, 400);
            return;
        }
        let Ok(mut file) = std::fs::File::open(to_path(path)) else {
            self.error_page(incoming, conn, 404);
            return;
        };
        let mime = std::str::from_utf8(ext).ok().and_then(|e| MIME_TYPES.iter().find(|(x, _)| *x == e)).map(|(_, m)| *m);
        let mut head = Conn::status_line(req.protocol, 200).into_bytes();
        head.extend_from_slice(&conn.essential(false));
        if let Some(mime) = mime {
            head.extend_from_slice(format!("Content-Type: {mime}{}\r\n", if mime.starts_with("text/") { "; charset=UTF-8" } else { "" }).as_bytes());
        }
        head.extend_from_slice(format!("Content-Length: {}\r\n\r\n", resolved.size).as_bytes());
        self.log_response(incoming, 200, None, None);
        let _ = conn.out.write_all(&head);
        conn.sent = true;
        if req.method != "HEAD" {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match file.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if conn.out.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// php_cli_server_send_error_page()
    fn error_page(&mut self, incoming: &Incoming, conn: &mut Conn, status: i64) {
        let req = &incoming.request;
        let phrase = status_phrase(status);
        let mut body = String::new();
        if req.method != "HEAD" {
            let uri = html_escape(&req.request_uri);
            let content = match status {
                400 => format!("<h1>{phrase}</h1><p>Your browser sent a request that this server could not understand.</p>"),
                404 => format!("<h1>{phrase}</h1><p>The requested resource <code class=\"url\">{uri}</code> was not found on this server.</p>"),
                405 => format!("<h1>{phrase}</h1><p>Requested method not allowed.</p>"),
                500 => format!("<h1>{phrase}</h1><p>The server is temporarily unavailable.</p>"),
                _ => format!("<h1>{phrase}</h1><p>Request method not supported.</p>"),
            };
            body = format!("<!doctype html><html><head><title>{status} {phrase}</title>{ERROR_CSS}</head><body>{content}</body></html>");
        }
        let mut head = Conn::status_line(req.protocol, status).into_bytes();
        head.extend_from_slice(&conn.essential(false));
        head.extend_from_slice(format!("X-Powered-By: {}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\n", p8::powered_by(), body.len()).as_bytes());
        if status == 405 {
            head.extend_from_slice(b"Allow: GET, HEAD, POST\r\n");
        }
        head.extend_from_slice(b"\r\n");
        let message = (status != 500).then_some("No such file or directory");
        self.log_response(incoming, status, message, None);
        let _ = conn.out.write_all(&head);
        let _ = conn.out.write_all(body.as_bytes());
        conn.sent = true;
    }
}
