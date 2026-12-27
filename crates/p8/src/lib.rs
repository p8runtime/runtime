#![forbid(unsafe_code)] // memory safety is the point of p8; see SECURITY.md
//! p8: an embeddable PHP 8.4 engine (APS 3 in p8runtime/aps: engine and
//! hosts). Hosts use this crate only; the
//! crates behind it (syntax, compiler, bytecode, runtime, interpreter,
//! extensions) are not part of the API.
//!
//! ```no_run
//! struct Stdout;
//! impl p8::Host for Stdout {
//!     fn write(&mut self, bytes: &[u8]) {
//!         use std::io::Write;
//!         let _ = std::io::stdout().write_all(bytes);
//!     }
//! }
//!
//! let platform = p8::Platform::new(&[p8::extensions::STANDARD]); // once per process
//! let mut isolate = platform.new_isolate();                      // once per thread
//! let script = platform.compile(b"<?php echo 1 + 2;", "a.php");
//! let mut host = Stdout;
//! let mut context = isolate.new_context(&mut host);              // once per request
//! let status = match &script {
//!     Ok(script) => context.run(script),
//!     Err(error) => context.fail(error),
//! };
//! ```

use p8_runtime::array::{Key, PhpArray};
use p8_runtime::ext::{Ctx, Registry};
use p8_runtime::string::PhpStr;
use p8_runtime::value::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

mod file_cache;
mod opcache;
pub use opcache::OpcacheSettings;
mod package;
pub use package::{Package, PackageCheck, PackageError};
mod stamp;
use stamp::Stamp;

/// Native code (#402): what a p8-built executable gives the engine to run
/// some of its package's functions as machine code
/// ([`Platform::with_native`]), and what its code generator reads
/// ([`Platform::packaged_functions`]).
pub mod native {
    pub use crate::package::PackagedFunction;
    pub use p8_interp::native::{Exit, Help, HelpOp, NativeCode, NativeFrame};
}

pub use p8_interp::{HARD_LIMIT_STATUS, Host, InterruptHandle};
pub use p8_ext_standard::{P8_VERSION, PHP_VERSION, powered_by};
pub use p8_runtime::ext::Response;
pub use p8_runtime::ext::Extension;
/// realpath(3) as p8 resolves a script's path (WASI has none; p8 walks the
/// path as PHP's tsrm_realpath() does).
pub use p8_runtime::os::canonicalize;

/// The extensions p8 ships.
pub mod extensions {
    pub use p8_ext_standard::EXTENSION as STANDARD;
    pub use p8_ext_xml::EXTENSION as XML;
    pub use p8_ext_tokenizer::EXTENSION as TOKENIZER;
    pub use p8_ext_mbstring::EXTENSION as MBSTRING;
    pub use p8_ext_pcre::EXTENSION as PCRE;
    // Not in a WASI build (wasm32-wasip1 has no sockets): mysqli, curl,
    // sockets, pdo_pgsql and pdo_mysql, as a PHP built without them.
    #[cfg(not(target_os = "wasi"))]
    pub use p8_ext_mysqli::EXTENSION as MYSQLI;
    #[cfg(not(target_os = "wasi"))]
    pub use p8_ext_curl::EXTENSION as CURL;
    pub use p8_ext_gd::EXTENSION as GD;
    pub use p8_ext_zip::EXTENSION as ZIP;
    pub use p8_ext_fileinfo::EXTENSION as FILEINFO;
    pub use p8_ext_session::EXTENSION as SESSION;
    /// PDO's core; register it before the drivers.
    pub use p8_ext_pdo::EXTENSION as PDO;
    pub use p8_ext_pdo_sqlite::EXTENSION as PDO_SQLITE;
    #[cfg(not(target_os = "wasi"))]
    pub use p8_ext_sockets::EXTENSION as SOCKETS;
    pub use p8_ext_openssl::EXTENSION as OPENSSL;
    pub use p8_ext_intl::EXTENSION as INTL;
    #[cfg(not(target_os = "wasi"))]
    pub use p8_ext_pdo_pgsql::EXTENSION as PDO_PGSQL;
    #[cfg(not(target_os = "wasi"))]
    pub use p8_ext_pdo_mysql::EXTENSION as PDO_MYSQL;
    /// What the built-in web server adds (register it after STANDARD).
    pub use p8_ext_standard::server::EXTENSION as SERVER;
}

/// Process-wide state shared by every isolate: the registered extensions,
/// and the compiled files when the host keeps them.
pub struct Platform {
    compiler: Arc<Compiler>,
}

impl Platform {
    pub fn new(extensions: &[Extension]) -> Platform {
        Platform {
            compiler: Arc::new(Compiler {
                registry: Arc::new(Registry::new(extensions)),
                cache: None,
                let_go: AtomicU64::new(0),
                loading: Mutex::default(),
                files: None,
                package: None,
                check: None,
                compiled: AtomicUsize::new(0),
                opcache: None,
                partials: AtomicUsize::new(0),
                native: None,
            }),
        }
    }

    /// Run natively the package functions `code` has machine code for:
    /// `keys` names them by id, each (file, function) as
    /// [`Platform::packaged_functions`] numbered them for the package this
    /// Platform takes its files from (set first, [`Platform::with_package`]:
    /// the executable's own). Code compiled from source is never native.
    pub fn with_native(self, code: &'static dyn native::NativeCode, keys: &[(u32, u32)]) -> Platform {
        let compiler = Arc::try_unwrap(self.compiler).unwrap_or_else(|_| panic!("native code is set before the Platform is shared"));
        let package = compiler.package.map(|p| p.with_native(keys));
        Platform { compiler: Arc::new(Compiler { package, native: Some(code), ..compiler }) }
    }

    /// Every function of every file in the package at `path` (by file, in
    /// the package's order, then by its place in the file's functions), as
    /// the native backend compiles them.
    pub fn packaged_functions(&self, path: impl AsRef<std::path::Path>) -> Result<Vec<native::PackagedFunction>, PackageError> {
        let package = self.open_package(path, PackageCheck::Trust)?;
        Ok(package.functions(self.compiler.registry.symbols()))
    }

    /// What a package must have been written by to be used by this
    /// Platform: this engine with these extensions.
    fn engine(&self) -> [u8; 16] {
        package::engine(self.compiler.registry.modules())
    }

    /// This build of p8 with these extensions, as 16 bytes (what its
    /// packages carry): a native executable's image is stamped with the
    /// key of the p8 that made it, and its runtime library runs it only
    /// when that is its own (#402).
    pub fn engine_key(&self) -> [u8; 16] {
        self.engine()
    }

    /// The package in the file at `path`, if this engine wrote it and it is
    /// sound (see [`Package`]); `check` is how a run checks each packaged
    /// file against the file on disk.
    pub fn open_package(&self, path: impl AsRef<std::path::Path>, check: PackageCheck) -> Result<Package, PackageError> {
        Package::open(path.as_ref(), &self.engine(), check)
    }

    /// The package appended to the running executable ([`Platform::bake`]):
    /// Ok(None) when it has none.
    pub fn executable_package(&self, check: PackageCheck) -> Result<Option<Package>, PackageError> {
        let exe = std::env::current_exe().map_err(PackageError::Io)?;
        Package::appended(&exe, &self.engine(), check)
    }

    /// A package held in memory.
    pub fn package_from_bytes(&self, bytes: Vec<u8>, check: PackageCheck) -> Result<Package, PackageError> {
        Package::in_memory(bytes, &self.engine(), check)
    }

    /// Take compiled files from `package`: a file it has, unchanged, is
    /// neither parsed nor compiled; any other file, and eval()'d code,
    /// compiles as without it.
    pub fn with_package(self, package: Package) -> Platform {
        let compiler = Arc::try_unwrap(self.compiler).unwrap_or_else(|_| panic!("a package is set before the Platform is shared"));
        Platform { compiler: Arc::new(Compiler { package: Some(package), ..compiler }) }
    }

    /// Compile every PHP file under `root` (`.php`, `.inc`, `.phtml`, not in
    /// hidden folders) and write them as one package to `out`, replacing
    /// it whole. A file that does not compile is left out (a run compiles
    /// it, and reports its error, as without a package).
    pub fn write_package(&self, root: &std::path::Path, out: &std::path::Path) -> std::io::Result<Packed> {
        let symbols = self.compiler.registry.symbols();
        let mut failed = Vec::new();
        let (files, bytes) = package::replace(out, None, |file| {
            let mut writer = package::Writer::new(std::io::BufWriter::new(file))?;
            let mut seen = std::collections::HashSet::new();
            for path in package::sources(root) {
                let Ok(real) = canonicalize(&path) else { continue };
                let file = real.to_string_lossy().into_owned();
                let (Ok(source), Ok(meta)) = (std::fs::read(&real), std::fs::metadata(&real)) else { continue };
                if !seen.insert(file.clone()) {
                    continue;
                }
                match compile(&self.compiler.registry, &source, &file, false) {
                    Ok(program) => writer.add(file, package::modified(&meta).unwrap_or((0, 0)), &source, &p8_bytecode::serial::encode(&program, symbols))?,
                    Err(e) => failed.push(e),
                }
            }
            let (out, files, bytes) = writer.finish(&self.engine())?;
            Ok((out.into_inner().map_err(|e| e.into_error())?, (files, bytes)))
        })?;
        Ok(Packed { files, failed, bytes })
    }

    /// Write to `out` a copy of the running executable with the package at
    /// `package` appended: run, the copy takes its compiled files from it
    /// ([`Platform::executable_package`]). A package the running engine
    /// would not use is refused; a package the executable already carries
    /// is replaced.
    pub fn bake(&self, package: &std::path::Path, out: &std::path::Path) -> Result<(), PackageError> {
        let bytes = std::fs::read(package).map_err(PackageError::Io)?;
        self.package_from_bytes(bytes.clone(), PackageCheck::Hash)?;
        let exe = std::env::current_exe().map_err(PackageError::Io)?;
        let mut program = std::fs::read(&exe).map_err(PackageError::Io)?;
        program.truncate(package::executable_len(&program));
        package::replace(out, Some(&exe), |mut file| {
            use std::io::Write;
            for piece in [&program[..], &bytes, &package::tail(&bytes)] {
                file.write_all(piece)?;
            }
            Ok((file, ()))
        })
        .map_err(PackageError::Io)
    }

    /// Report the cache this Platform keeps (keep_compiled, file_cache) as
    /// Zend OPcache, started with `settings`: the `opcache_*` functions act
    /// on it, and while OPcache runs it caches by OPcache's rules (see the
    /// `opcache` module).
    pub fn opcache(self, settings: OpcacheSettings) -> Platform {
        let compiler = Arc::try_unwrap(self.compiler).unwrap_or_else(|_| panic!("opcache() is set before the Platform is shared"));
        Platform { compiler: Arc::new(Compiler { opcache: Some(opcache::Opcache::new(settings)), ..compiler }) }
    }

    /// An ini directive's built-in default (for a host reading its own
    /// settings over the defaults).
    pub fn ini_default(&self, name: &str) -> Option<String> {
        self.compiler.registry.ini_default(name.as_bytes()).flatten().map(|v| String::from_utf8_lossy(v).into_owned())
    }

    /// Keep every file compiled (the script and what it includes), for
    /// every isolate, and compile a file again only when its source has
    /// changed: what opcache is to PHP. Nothing a script can see changes;
    /// the cost is memory: each kept file's source and code, never let go.
    pub fn keep_compiled(self) -> Platform {
        let files = self.compiler.files.clone();
        self.with(Some(Mutex::new(HashMap::new())), files)
    }

    /// Look at every file as a server does that runs the same ones again
    /// and again (it keeps them, [`Platform::keep_compiled`], and has its
    /// package, [`Platform::with_package`], if it has one). Each time a
    /// file is loaded, by [`Platform::compile_file`] or an include, it is
    /// checked by `check`:
    ///
    /// - `Hash`: it is read, and compiled again when its source is not the
    ///   one it was compiled from.
    /// - `Stat`: it is looked at (one `stat`), and read only when it is
    ///   not the file that was read last: another inode or size, or a time
    ///   that changed (its contents' or its own, mtime and ctime). Then it
    ///   goes as with `Hash`. The first time it is always read, a packaged
    ///   file too, and again while it had changed less than 2 seconds
    ///   before it was read, as it could change once more and keep its
    ///   times.
    /// - `Trust`: a packaged file is not looked at; any other is checked
    ///   as with `Stat`.
    ///
    /// Not while OPcache runs ([`Platform::opcache`]), which checks files
    /// by its own rules.
    pub fn check_files(self, check: PackageCheck) -> Platform {
        let compiler = Arc::try_unwrap(self.compiler).unwrap_or_else(|_| panic!("a Platform is configured before it is shared"));
        let package = compiler.package.map(|p| p.checked_by(check));
        Platform { compiler: Arc::new(Compiler { package, check: Some(check), ..compiler }) }
    }

    /// Keep every compiled file on disk in `dir` (made if missing), and
    /// read it back instead of compiling it again, in this process or any
    /// later one: what `opcache.file_cache` is to PHP. A file is found by
    /// its source and path with this build of p8, so a changed file or a
    /// rebuilt engine compiles again; an entry that is damaged or not
    /// p8's is compiled over. Without an executable to tell builds apart
    /// by (WASI), nothing is kept.
    pub fn file_cache(self, dir: impl Into<PathBuf>) -> Platform {
        self.file_cache_with(dir.into(), false)
    }

    /// A file cache in `dir` that is only read (`opcache.file_cache_read_only`):
    /// entries made ahead of time are used, nothing is written or removed,
    /// a file without a sound entry is compiled each time.
    pub fn read_only_file_cache(self, dir: impl Into<PathBuf>) -> Platform {
        self.file_cache_with(dir.into(), true)
    }

    fn file_cache_with(self, dir: PathBuf, read_only: bool) -> Platform {
        let files = file_cache::FileCache::new(dir, self.compiler.registry.modules(), read_only).map(Arc::new);
        let cache = self.compiler.cache.as_ref().map(|_| Mutex::new(HashMap::new()));
        self.with(cache, files)
    }

    fn with(self, cache: Option<Mutex<HashMap<String, Kept>>>, files: Option<Arc<file_cache::FileCache>>) -> Platform {
        let compiler = Arc::try_unwrap(self.compiler).unwrap_or_else(|_| panic!("a Platform is configured before it is shared"));
        Platform { compiler: Arc::new(Compiler { cache, files, compiled: AtomicUsize::new(0), partials: AtomicUsize::new(0), ..compiler }) }
    }

    /// How many files this Platform has compiled from their source (not
    /// taken from what it keeps in memory or on disk).
    pub fn compiled_files(&self) -> usize {
        self.compiler.compiled.load(Ordering::Relaxed)
    }

    /// How many partial applications' closures this Platform has compiled
    /// (one per site and function applied, for each isolate: a call of
    /// the site again only binds its values).
    pub fn compiled_partials(&self) -> usize {
        self.compiler.partials.load(Ordering::Relaxed)
    }

    /// An engine for the calling thread.
    pub fn new_isolate(&self) -> Isolate {
        let mut inner = p8_interp::Isolate::new(Arc::clone(&self.compiler.registry));
        if let Some(code) = self.compiler.native {
            inner.set_native(code);
        }
        let compiler = Arc::clone(&self.compiler);
        let loader = Rc::new(Load { compiler: Arc::clone(&compiler), local: RefCell::new(LocalCache::default()) });
        Isolate { inner, compiler, loader, let_go: 0 }
    }

    /// Compile a file's source.
    pub fn compile(&self, source: &[u8], file: &str) -> Result<Script, Error> {
        self.compiler.file(source, file, None).map(|program| self.script(program))
    }

    /// The file at `file` (a resolved path) compiled, and read only if it
    /// has to be ([`Platform::check_files`]). None: this Platform does not
    /// look at files itself, or could not read this one; the host reads
    /// it, and has it compiled ([`Platform::compile`]).
    pub fn compile_file(&self, file: &str) -> Option<Result<Script, Error>> {
        if !self.compiler.loads_files() {
            return None;
        }
        Some(self.compiler.load_file(file, None)?.map(|program| self.script(program)))
    }

    fn script(&self, program: Arc<p8_bytecode::Program>) -> Script {
        Script { program, registry: Arc::clone(&self.compiler.registry) }
    }

    /// A script's bytecode, as text (for `--dump`).
    pub fn disassemble(&self, script: &Script) -> String {
        disassemble(&script.program)
    }
}

thread_local! {
    /// Files compiled from source on this thread, by any Platform.
    static COMPILED_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Files read to check them, on this thread ([`Platform::check_files`]).
    static READ_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many files have been compiled from their source on the calling
/// thread, by any Platform (a server's worker counts what its own
/// requests compiled; [`Platform::compiled_files`] counts every thread's).
pub fn compiled_on_this_thread() -> usize {
    COMPILED_HERE.with(|n| n.get())
}

/// How many PHP files have been read on the calling thread by Platforms
/// that check them ([`Platform::check_files`]): the ones that had to be.
pub fn read_on_this_thread() -> usize {
    READ_HERE.with(|n| n.get())
}

/// What compiles a script and the files it includes.
struct Compiler {
    registry: Arc<Registry>,
    cache: Option<Mutex<HashMap<String, Kept>>>,
    /// How many times `cache` let a program go.
    let_go: AtomicU64,
    /// The files being loaded now, each with the lock its loader holds
    /// (see `Compiler::file`).
    loading: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Where compiled files are kept on disk, if anywhere.
    files: Option<Arc<file_cache::FileCache>>,
    /// The project's files compiled ahead of time, if there are.
    package: Option<Package>,
    /// How a server checks its files ([`Platform::check_files`]).
    check: Option<PackageCheck>,
    /// Files compiled from source.
    compiled: AtomicUsize,
    /// Zend OPcache over the cache, when the host reports one.
    opcache: Option<opcache::Opcache>,
    /// Partial applications' closures compiled.
    partials: AtomicUsize,
    /// The executable's native code ([`Platform::with_native`]).
    native: Option<&'static dyn native::NativeCode>,
}

/// A compiled file kept by its path: what it is checked by when it is
/// loaded again, and what OPcache knows of it.
struct Kept {
    source: Source,
    /// The file as it was when `source` was read, if that tells it from
    /// any later one ([`Platform::check_files`]).
    stamp: Option<Stamp>,
    program: Arc<p8_bytecode::Program>,
    stats: opcache::ScriptStats,
}

/// What a kept file was made from.
enum Source {
    /// The source it was compiled (or read from the file cache) for.
    Bytes(Vec<u8>),
    /// A packaged file's source, by its length and hash (the package
    /// holds no source, and none is copied).
    Hash(usize, [u8; 16]),
    /// A packaged file taken without its source being read, of this
    /// length: the package checks it again each time it is loaded.
    Unread(u64),
}

impl Source {
    /// Whether `source` is the source this was made from.
    fn is(&self, source: &[u8]) -> bool {
        match self {
            Source::Bytes(bytes) => bytes.as_slice() == source,
            Source::Hash(len, hash) => *len == source.len() && xxhash_rust::xxh3::xxh3_128(source).to_le_bytes() == *hash,
            Source::Unread(_) => false,
        }
    }

    fn len(&self) -> usize {
        match self {
            Source::Bytes(bytes) => bytes.len(),
            Source::Hash(len, _) => *len,
            Source::Unread(len) => *len as usize,
        }
    }
}

/// `Compiler::loading`'s entry for a file, taken out when its loader is done.
struct Leave<'a> {
    loading: &'a Mutex<HashMap<String, Arc<Mutex<()>>>>,
    file: &'a str,
    gate: &'a Arc<Mutex<()>>,
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let mut loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        if loading.get(self.file).is_some_and(|g| Arc::ptr_eq(g, self.gate)) {
            loading.remove(self.file);
        }
    }
}

impl Compiler {
    /// The program of `file`, whose source is `source`; `stamp` is the
    /// file as it was when that was read, if it is to be known by it.
    fn file(&self, source: &[u8], file: &str, stamp: Option<Stamp>) -> Result<Arc<p8_bytecode::Program>, Error> {
        let Some(cache) = &self.cache else { return self.load(source, file).map(|(program, _)| program) };
        if let Some(program) = self.kept(cache, source, file, &stamp) {
            return Ok(program);
        }
        // Isolates on other threads may want the same file now: one loads
        // it, the others wait for it and take what it kept (APS 13 §1:
        // built once per file version), while other files load alongside.
        let gate = Arc::clone(self.loading.lock().unwrap_or_else(|e| e.into_inner()).entry(file.to_string()).or_default());
        // The gate leaves the table when this call ends, a panic included,
        // and only if it is still this call's (a later call may have put a
        // new one there for a changed file).
        let _leave = Leave { loading: &self.loading, file, gate: &gate };
        let _held = gate.lock().unwrap_or_else(|e| e.into_inner());
        match self.kept(cache, source, file, &stamp) {
            Some(program) => Ok(program),
            None => self.load_and_keep(cache, source, file, stamp),
        }
    }

    /// What `cache` keeps of `file` for this source, if it is still valid
    /// (from now on known by `stamp`, if there is one).
    fn kept(&self, cache: &Mutex<HashMap<String, Kept>>, source: &[u8], file: &str, stamp: &Option<Stamp>) -> Option<Arc<p8_bytecode::Program>> {
        // While OPcache runs, a file it caches is checked by its rules (so,
        // as in PHP, a changed file can run as it was until revalidated);
        // anything else p8 keeps is used again only while its source is
        // the same, which no script can tell from compiling it again.
        let opcache = self.opcache.as_ref().filter(|o| o.active());
        {
            let mut kept = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = kept.get_mut(file) {
                let valid = match opcache {
                    Some(o) if entry.stats.opcache => o.still_valid(file, &mut entry.stats),
                    // One OPcache would not cache: a miss each time it is
                    // loaded, while it still would not (else it is
                    // compiled again, to be cached now).
                    Some(o) => entry.source.is(source)
                        && match o.refusal(file, source.len()) {
                            Some(refusal) => {
                                o.miss(refusal == opcache::Refusal::Blacklisted);
                                true
                            }
                            None => false,
                        },
                    None => entry.source.is(source),
                };
                if valid {
                    if let Some(o) = opcache.filter(|_| entry.stats.opcache) {
                        o.hit(&mut entry.stats);
                    }
                    if stamp.is_some() {
                        entry.stamp.clone_from(stamp);
                    }
                    return Some(Arc::clone(&entry.program));
                }
                kept.remove(file);
                self.let_go();
            }
        }
        None
    }

    /// A kept program was let go (its file changed): every isolate lets go
    /// of what it made of it (`Isolate::new_context`).
    fn let_go(&self) {
        self.let_go.fetch_add(1, Ordering::Release);
    }

    /// `file` loaded (from the package, the file cache, or compiled), and
    /// kept in `cache`.
    fn load_and_keep(&self, cache: &Mutex<HashMap<String, Kept>>, source: &[u8], file: &str, stamp: Option<Stamp>) -> Result<Arc<p8_bytecode::Program>, Error> {
        let opcache = self.opcache.as_ref().filter(|o| o.active());
        let (program, packaged) = self.load(source, file)?;
        let stats = match opcache {
            Some(o) => match o.refusal(file, source.len()) {
                Some(refusal) => {
                    o.miss(refusal == opcache::Refusal::Blacklisted);
                    opcache::ScriptStats::default()
                }
                None => {
                    o.miss(false);
                    o.new_stats(file)
                }
            },
            None => opcache::ScriptStats::default(),
        };
        let source = match packaged {
            Some(hash) => Source::Hash(source.len(), hash),
            None => Source::Bytes(source.to_vec()),
        };
        cache.lock().unwrap_or_else(|e| e.into_inner()).insert(file.to_string(), Kept { source, stamp, program: Arc::clone(&program), stats });
        Ok(program)
    }

    /// The program of the file at `file` (a resolved path), which is read
    /// only if it has to be ([`Platform::check_files`], or the check a run
    /// opened its package with). None: it is to be read, and loaded with
    /// `file` (or it can't be read). `seen`: what the file system just said
    /// of it.
    fn load_file(&self, file: &str, seen: Option<&std::fs::Metadata>) -> Option<Result<Arc<p8_bytecode::Program>, Error>> {
        self.load_file_validated(file, seen, None).map(|r| r.map(|(p, _)| p))
    }

    /// Like `load_file`, also returning a post-validation cache token for an
    /// isolate's lock-free `LocalCache` (only when `Stamp::vouches_for` passed
    /// or `PackageCheck::Trust` served a packaged `Source::Unread` entry).
    fn load_file_validated(
        &self,
        file: &str,
        seen: Option<&std::fs::Metadata>,
        precomputed: Option<Stamp>,
    ) -> Option<Result<LoadedFile, Error>> {
        let Some(check) = self.check else {
            let trust = self.package.as_ref().is_some_and(|p| p.check() == PackageCheck::Trust);
            return self.file_unread(file).map(|p| Ok((p, trust.then_some(LocalValid::TrustUnread))));
        };
        if check == PackageCheck::Trust
            && let Some(program) = self.file_unread(file)
        {
            return Some(Ok((program, Some(LocalValid::TrustUnread))));
        }
        let stamp = if check == PackageCheck::Hash {
            None
        } else {
            precomputed.or_else(|| seen.map(Stamp::from).or_else(|| Stamp::of(file)))
        };
        if let (Some(cache), Some(st)) = (&self.cache, stamp)
            && let Some(entry) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(file)
            && entry.stamp == Some(st)
        {
            return Some(Ok((Arc::clone(&entry.program), Some(LocalValid::Stat(st)))));
        }
        // (The stamp is older than the source: a change between the two
        // gives the file another one.)
        let taken = std::time::SystemTime::now();
        let source = std::fs::read(file).ok()?;
        READ_HERE.with(|n| n.set(n.get() + 1));
        let vouched = stamp.filter(|s| s.vouches_for(source.len(), taken));
        Some(self.file(&source, file, vouched).map(|p| (p, vouched.map(LocalValid::Stat))))
    }

    /// The program of the file at `file` (a resolved path) when the
    /// package vouches for it without its source being read (see
    /// [`PackageCheck`]); None: its source is to be read and loaded.
    fn file_unread(&self, file: &str) -> Option<Arc<p8_bytecode::Program>> {
        let package = self.package.as_ref()?;
        if !package.vouches(file) {
            return None;
        }
        if let Some(cache) = &self.cache
            && let Some(entry) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(file)
        {
            // Kept from its source (read when the package did not vouch
            // for it): loaded that way again.
            return matches!(entry.source, Source::Unread(_)).then(|| Arc::clone(&entry.program));
        }
        let (program, len) = package.unread(file, self.registry.symbols())?;
        let program = Arc::new(program);
        if let Some(cache) = &self.cache {
            let kept = Kept { source: Source::Unread(len), stamp: None, program: Arc::clone(&program), stats: opcache::ScriptStats::default() };
            cache.lock().unwrap_or_else(|e| e.into_inner()).insert(file.to_string(), kept);
        }
        Some(program)
    }

    /// Whether `load_file` is to be asked for a file before it is read: a
    /// server's files are checked there, and so are those of a package
    /// that checks files by their size and time, or trusts itself (not
    /// while OPcache, which checks files by its own rules, runs).
    fn loads_files(&self) -> bool {
        (self.check.is_some() || self.package.as_ref().is_some_and(|p| p.check() != PackageCheck::Hash)) && !self.opcache.as_ref().is_some_and(|o| o.active())
    }

    /// A request starts: OPcache's pending restart (opcache_reset())
    /// empties the cache now.
    fn begin_request(&self) {
        if let Some(o) = &self.opcache
            && o.begin_request()
            && let Some(cache) = &self.cache
        {
            cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.let_go();
        }
    }

    /// A file's program: from the package (with its source's hash), else
    /// from the file cache, else compiled (and kept there).
    fn load(&self, source: &[u8], file: &str) -> Result<(Arc<p8_bytecode::Program>, Option<[u8; 16]>), Error> {
        let symbols = self.registry.symbols();
        if let Some(package) = &self.package
            && let Some((program, hash)) = package.load(source, file, symbols)
        {
            return Ok((Arc::new(program), Some(hash)));
        }
        if let Some(files) = &self.files
            && let Some(program) = files.load(source, file, symbols)
        {
            return Ok((Arc::new(program), None));
        }
        self.compiled.fetch_add(1, Ordering::Relaxed);
        COMPILED_HERE.with(|n| n.set(n.get() + 1));
        let program = compile(&self.registry, source, file, false)?;
        if let Some(files) = &self.files {
            files.store(source, file, &program, symbols);
        }
        Ok((program, None))
    }
}

fn load_error(e: Error) -> p8_interp::LoadError {
    p8_interp::LoadError { parse: e.kind == ErrorKind::Parse, message: e.message, line: e.line }
}

/// How an entry in a worker's lock-free `LocalCache` is validated on hit.
#[derive(Clone, Copy)]
enum LocalValid {
    /// Settled filesystem stamp that passed `Stamp::vouches_for`: hit only
    /// when the current stat matches byte-for-byte.
    Stat(Stamp),
    /// Packaged `Source::Unread` entry under effective `PackageCheck::Trust`.
    TrustUnread,
}

type LoadedFile = (Arc<p8_bytecode::Program>, Option<LocalValid>);

const LOCAL_CACHE_MOST: usize = 4096;

#[derive(Default)]
struct LocalCache {
    epoch: u64,
    entries: p8_runtime::fast::HashMap<Box<str>, (LocalValid, Arc<p8_bytecode::Program>)>,
}

/// What compiles the files a context's script includes.
struct Load {
    compiler: Arc<Compiler>,
    local: RefCell<LocalCache>,
}

impl p8_interp::Loader for Load {
    fn load(&self, source: &[u8], file: &str) -> Result<Arc<p8_bytecode::Program>, p8_interp::LoadError> {
        self.compiler.file(source, file, None).map_err(load_error)
    }

    fn code_cache(&self) -> Option<Arc<dyn p8_runtime::opcache::CodeCache>> {
        self.compiler.opcache.as_ref()?;
        Some(Arc::clone(&self.compiler) as Arc<dyn p8_runtime::opcache::CodeCache>)
    }

    fn loads_files(&self) -> bool {
        self.compiler.loads_files()
    }

    fn load_file(&self, file: &str, seen: Option<&std::fs::Metadata>) -> Option<Result<Arc<p8_bytecode::Program>, p8_interp::LoadError>> {
        let use_local = self.compiler.opcache.as_ref().is_none_or(|o| !o.settings.started()) && self.compiler.check != Some(PackageCheck::Hash);
        if !use_local {
            return Some(self.compiler.load_file(file, seen)?.map_err(load_error));
        }
        let epoch = self.compiler.let_go.load(Ordering::Acquire);
        let mut precomputed = None;
        {
            let mut local = self.local.borrow_mut();
            if local.epoch != epoch {
                local.entries.clear();
                local.epoch = epoch;
            }
            if let Some((valid, program)) = local.entries.get(file) {
                match *valid {
                    LocalValid::TrustUnread => return Some(Ok(Arc::clone(program))),
                    LocalValid::Stat(s) => {
                        let st = seen.map(Stamp::from).or_else(|| Stamp::of(file));
                        precomputed = st;
                        if st == Some(s) {
                            return Some(Ok(Arc::clone(program)));
                        }
                    }
                }
            }
        }
        match self.compiler.load_file_validated(file, seen, precomputed) {
            None => {
                self.local.borrow_mut().entries.remove(file);
                None
            }
            Some(Ok((program, Some(valid)))) => {
                if self.compiler.let_go.load(Ordering::Acquire) == epoch {
                    let mut local = self.local.borrow_mut();
                    if local.epoch == epoch {
                        if local.entries.len() >= LOCAL_CACHE_MOST && !local.entries.contains_key(file) {
                            local.entries.clear();
                        }
                        local.entries.insert(Box::from(file), (valid, Arc::clone(&program)));
                    }
                }
                Some(Ok(program))
            }
            Some(Ok((program, None))) => {
                self.local.borrow_mut().entries.remove(file);
                Some(Ok(program))
            }
            Some(Err(e)) => {
                self.local.borrow_mut().entries.remove(file);
                Some(Err(load_error(e)))
            }
        }
    }

    fn load_eval(&self, code: &[u8], file: &str) -> Result<Arc<p8_bytecode::Program>, p8_interp::LoadError> {
        let source = [b"<?php ".as_slice(), code].concat();
        match compile(&self.compiler.registry, &source, file, true) {
            Ok(program) => Ok(program),
            Err(e) => Err(p8_interp::LoadError { parse: e.kind == ErrorKind::Parse, message: e.message, line: e.line }),
        }
    }

    fn load_partial(&self, source: &[u8], file: &str, name: &[u8], class: Option<&[u8]>, is_static: bool) -> Result<Arc<p8_bytecode::Function>, p8_interp::LoadError> {
        self.compiler.partials.fetch_add(1, Ordering::Relaxed);
        let program = compile(&self.compiler.registry, source, file, false).map_err(|e| p8_interp::LoadError { parse: e.kind == ErrorKind::Parse, message: e.message, line: e.line })?;
        // A program just compiled is held only here: its one closure is
        // taken out of it and given the partial application's name.
        let unshared = || p8_interp::LoadError { parse: false, message: "partial application: the closure's code is shared".into(), line: 0 };
        let program = Arc::try_unwrap(program).map_err(|_| unshared())?;
        let main = Arc::try_unwrap(program.main).map_err(|_| unshared())?;
        let closure = main.lambdas.into_iter().next().ok_or_else(unshared)?;
        let mut closure = Arc::try_unwrap(closure).map_err(|_| unshared())?;
        closure.name = p8_runtime::frozen::Text::from(name);
        closure.class = class.map(p8_runtime::frozen::Text::from);
        closure.is_static = is_static;
        Ok(Arc::new(closure))
    }
}

fn compile(registry: &Registry, source: &[u8], file: &str, eval: bool) -> Result<Arc<p8_bytecode::Program>, Error> {
    let arena = bumpalo::Bump::new();
    let lexer = p8_syntax::lexer::Lexer::new(source);
    let mut parser = p8_syntax::parser::Parser::new(lexer, &arena);
    let program = parser.parse_program();
    if let Some(error) = program.errors.first() {
        let line = error.span.line_info(source).map_or(1, |info| info.line as u32);
        return Err(Error { kind: ErrorKind::Parse, message: error.message.to_string(), file: file.into(), line });
    }
    let mut compiler = p8_compiler::Compiler::new(source, file, registry);
    compiler.eval = eval;
    match compiler.compile(program.statements) {
        Ok(program) => Ok(Arc::new(program)),
        Err(e) => Err(Error { kind: ErrorKind::Fatal, message: e.message, file: file.into(), line: e.line }),
    }
}

fn disassemble(program: &p8_bytecode::Program) -> String {
    let mut out = String::new();
    for f in std::iter::once(&program.main).chain(&program.functions) {
        out.push_str(&format!(
            "function {} (regs {}, {} variables, consts {:?})\n",
            String::from_utf8_lossy(f.name.as_bytes()),
            f.nregs,
            f.ncv,
            f.consts
        ));
        for (pc, instr) in f.code.iter().enumerate() {
            out.push_str(&format!("  {pc:4} L{:<4} {instr:?}\n", f.lines[pc]));
        }
    }
    out
}

/// A compiled file: immutable, and `Send + Sync`, so one compile serves
/// every isolate on every thread of the Platform that compiled it (its
/// names are that Platform's symbols).
pub struct Script {
    program: Arc<p8_bytecode::Program>,
    registry: Arc<Registry>,
}

/// What [`Platform::write_package`] wrote.
#[derive(Debug)]
pub struct Packed {
    /// Files compiled into the package.
    pub files: usize,
    /// Files that do not compile, left out.
    pub failed: Vec<Error>,
    /// The package's size.
    pub bytes: u64,
}

/// A file that does not compile.
#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// PHP's "Parse error".
    Parse,
    /// PHP's "Fatal error" raised while compiling.
    Fatal,
}

/// One engine on one thread; it runs one context (request) at a time.
pub struct Isolate {
    inner: p8_interp::Isolate,
    compiler: Arc<Compiler>,
    /// Persistent per-isolate loader holding the lock-free `LocalCache`.
    loader: Rc<Load>,
    /// `Compiler::let_go` when it last did too.
    let_go: u64,
}

impl Isolate {
    /// A handle that stops this isolate's running request from any thread
    /// (a host's watchdog holds one).
    pub fn interrupt_handle(&self) -> InterruptHandle {
        self.inner.interrupt_handle()
    }

    /// Keep the classes a request links for the next one that declares the
    /// same: for a server's worker, before any request. (Not one that runs
    /// a router script, whose request hands its arrays on to the next.)
    ///
    /// When a PHP file that already ran is replaced by one with other code,
    /// the next request links its classes again, once; a file written for
    /// the first time (a template compiled when first shown) costs nothing.
    pub fn keep_classes(&mut self) {
        self.inner.keep_classes();
    }

    /// How many linked classes this isolate keeps now.
    pub fn kept_classes(&self) -> usize {
        self.inner.kept_classes()
    }

    /// Every built-in class and how many static properties it has (None:
    /// it could not be made). An isolate keeps these classes from request
    /// to request, so each must have none: hosts test their extensions
    /// with this.
    pub fn built_in_statics(&mut self) -> Vec<(String, Option<usize>)> {
        self.inner.built_in_statics()
    }

    /// Start a request whose output goes to `host`. The context borrows the
    /// isolate until it is dropped, which ends the request.
    pub fn new_context<'i>(&'i mut self, host: &'i mut dyn Host) -> Context<'i> {
        self.compiler.begin_request();
        let let_go = self.compiler.let_go.load(Ordering::Acquire);
        if self.let_go != let_go {
            self.let_go = let_go;
            self.inner.forget_code();
        }
        let mut inner = self.inner.new_context(host);
        inner.set_loader(Rc::clone(&self.loader) as Rc<dyn p8_interp::Loader>);
        Context { inner, warnings: Vec::new() }
    }
}

/// One request.
pub struct Context<'i> {
    inner: p8_interp::Context<'i>,
    /// What parsing a web request's input warned about, shown when it runs.
    warnings: Vec<String>,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // The uploads' temporary files, those the script did not move.
        remove_uploads(Ctx::state(&mut self.inner, p8_ext_standard::request::UPLOADED));
    }
}

/// Delete the files a request's state lists as its uploads.
fn remove_uploads(uploads: &Value) {
    for path in uploads.as_array().into_iter().flat_map(|a| a.values()).filter_map(Value::to_php_string) {
        let _ = std::fs::remove_file(String::from_utf8_lossy(path.as_bytes()).as_ref());
    }
}

impl Context<'_> {
    /// Set an ini setting for this request (`php -d name=value`); false
    /// when p8 has no such setting.
    pub fn set_ini(&mut self, name: &str, value: &str) -> bool {
        self.inner.set_ini(name.as_bytes(), value)
    }

    /// The command line the script sees: `$argv` (the script's path
    /// first), `$argc`, and `$_SERVER` with them, as the CLI sets them.
    pub fn set_args(&mut self, argv: Vec<String>) {
        self.inner.set_args(argv);
    }

    /// Where this request starts: its working directory (getcwd(), and
    /// what its relative paths, includes and child processes resolve
    /// against) is `dir`, as a server sets the script's folder before the
    /// script runs. A request otherwise starts in the process's working
    /// directory as it was when the request began. A relative `dir` is
    /// taken against that. Each request has its own: a script's chdir()
    /// moves only its request's, never the process's or another
    /// request's. Call it before [`Context::run`].
    pub fn set_working_dir(&mut self, dir: impl AsRef<std::path::Path>) {
        self.inner.set_working_dir(dir.as_ref());
    }

    /// The request's working directory now (what getcwd() returns).
    pub fn working_dir(&self) -> &std::path::Path {
        self.inner.working_dir()
    }

    /// Make this request a web request: the script sees `request`'s
    /// variables ($_SERVER, $_GET, $_POST, $_COOKIE, $_FILES, $_REQUEST,
    /// php://input), and the response head it builds (header(),
    /// http_response_code()) goes to [`Host::head`] with the first output.
    /// Call it after the settings are made. Needs the [`extensions::SERVER`]
    /// extension for `PHP_SAPI` and `getallheaders()`.
    pub fn serve(&mut self, request: &Request, carried: Option<Carried>) {
        use p8_ext_standard::request::{self, Input, Limits};
        let ini = |inner: &p8_interp::Context, name: &str| match Ctx::ini_get(inner, name.as_bytes()) {
            Some(v) if v.is_str() => Some(String::from_utf8_lossy(v.as_str().expect("a string").as_bytes()).into_owned()),
            Some(v) if v.is_null() => None,
            None => None,
            Some(v) => v.to_php_string().map(|s| String::from_utf8_lossy(s.as_bytes()).into_owned()),
        };
        let limits = Limits::of(&self.inner);
        let header = |name: &str| request.headers.iter().find(|(k, _)| k == name.as_bytes()).map(|(_, v)| v.as_slice());
        let content_type = header("content-type");
        // (A router that declined the request had it parsed, once.)
        let mut parsed = match &carried {
            Some(_) => request::Parsed::default(),
            None => request::parse(&Input { method: &request.method, query: request.query.as_deref(), cookie: header("cookie"), content_type, body: &request.body }, &limits),
        };
        self.warnings = parsed.take_warnings();

        // $_SERVER: the host's variables, the authentication ones, the time, argv.
        let mut server = PhpArray::new();
        for (name, value, known) in &request.server {
            let value = Value::str(PhpStr::from(value.as_slice()));
            if *known {
                server.insert(Key::Str(PhpStr::from(name.as_slice())), value);
            } else {
                let _ = p8_runtime::input::register_variable(&mut server, name, value, false, limits.input.nesting);
            }
        }
        if let Some(auth) = header("authorization") {
            if auth.len() >= 6 && auth[..6].eq_ignore_ascii_case(b"Basic ") {
                if let Some(decoded) = request::base64_decode(&auth[6..])
                    && let Some(colon) = decoded.iter().position(|&c| c == b':')
                {
                    server.insert(Key::Str(PhpStr::from("PHP_AUTH_USER")), Value::str(PhpStr::from(&decoded[..colon])));
                    if colon + 1 < decoded.len() {
                        server.insert(Key::Str(PhpStr::from("PHP_AUTH_PW")), Value::str(PhpStr::from(&decoded[colon + 1..])));
                    }
                }
            } else if auth.len() > 7 && auth[..7].eq_ignore_ascii_case(b"Digest ") {
                server.insert(Key::Str(PhpStr::from("PHP_AUTH_DIGEST")), Value::str(PhpStr::from(&auth[7..])));
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        server.insert(Key::Str(PhpStr::from("REQUEST_TIME_FLOAT")), Value::float(now.as_secs_f64()));
        server.insert(Key::Str(PhpStr::from("REQUEST_TIME")), Value::int(now.as_secs() as i64));
        let register_argv = !matches!(ini(&self.inner, "register_argc_argv").as_deref(), Some("" | "0" | "off" | "no" | "false"));
        if register_argv {
            // php_build_argv(): the query string split on '+'.
            let argv: Vec<Value> = match request.query.as_deref() {
                Some(q) if !q.is_empty() => q.split(|&c| c == b'+').map(|a| Value::str(PhpStr::from(a))).collect(),
                _ => Vec::new(),
            };
            let argc = argv.len() as i64;
            server.insert(Key::Str(PhpStr::from("argv")), Value::array(PhpArray::from_list(argv)));
            server.insert(Key::Str(PhpStr::from("argc")), Value::int(argc));
        }
        let mut globals = p8_interp::RequestGlobals { server, get: parsed.get, post: parsed.post, cookie: parsed.cookie, files: parsed.files, request: parsed.request };
        // The body and the uploads: this request's, or as a router that
        // declined it left them, with its arrays.
        let (body, uploads) = match carried {
            Some(mut left) => {
                if let Some(old) = left.globals.take() {
                    globals = old;
                }
                (Rc::clone(&left.body), std::mem::replace(&mut left.uploads, Value::NULL))
            }
            None => (
                Rc::new(p8_runtime::body::Body::new(content_type.map(<[u8]>::to_vec), request.method == "POST", &request.body, parsed.took)),
                Value::array(PhpArray::from_list(parsed.uploads.iter().map(|p| Value::str(PhpStr::from(p.to_string_lossy().as_ref()))).collect())),
            ),
        };
        self.inner.set_request_body(body);
        self.inner.set_state(request::UPLOADED, uploads);
        let mut headers = PhpArray::new();
        for (name, value) in &request.headers_original {
            headers.insert(Key::from_string(PhpStr::from(name.as_slice())), Value::str(PhpStr::from(value.as_slice())));
        }
        self.inner.set_state(p8_ext_standard::server::REQUEST_HEADERS, Value::array(headers));

        let mut headers = Vec::new();
        if ini(&self.inner, "expose_php").is_none_or(|v| request::flag(v.as_bytes())) {
            headers.push(format!("X-Powered-By: {}", powered_by()).into_bytes());
        }
        // The CLI server's proto_num is 101 for HTTP/1.1, never > 1000, so
        // a redirect is never 303.
        self.inner.serve(globals, 200, headers, false);
    }

    /// Whether the router script run ([`Context::run_router`]) returned
    /// `false`, declining the request: the request arrays it left, the
    /// uploads and what nobody read of the body, for the script that serves
    /// the request instead ([`Context::serve`]).
    pub fn declined(&mut self) -> Option<Carried> {
        let globals = Some(self.inner.take_carry()?);
        let uploads = std::mem::replace(Ctx::state(&mut self.inner, p8_ext_standard::request::UPLOADED), Value::NULL);
        Some(Carried { globals, body: Ctx::request_body(&self.inner), uploads })
    }

    /// The last error that reached PHP's default handler: type, message,
    /// file and line (what the built-in server's log adds for a fatal one).
    pub fn last_error(&self) -> Option<(i64, String, String, u32)> {
        self.inner.last_error().cloned()
    }

    /// The response status so far (200 for a web request until the script
    /// changes it).
    pub fn status(&self) -> i64 {
        self.inner.response().status
    }

    /// [`Context::run`] for a router script (`php -S`'s): when it returns
    /// `false`, the request arrays outlive it, with the objects they hold,
    /// for [`Context::declined`]. A script run any other way leaves nothing,
    /// whatever it returns.
    pub fn run_router(&mut self, script: &Script) -> i32 {
        self.inner.hand_on();
        self.run(script)
    }

    /// Run a script's top-level code; returns the exit status. The script
    /// must come from this isolate's Platform.
    pub fn run(&mut self, script: &Script) -> i32 {
        assert!(Arc::ptr_eq(&script.registry, self.inner.registry()), "a Script runs on an isolate of the Platform that compiled it");
        self.inner.startup_diagnostics();
        for warning in std::mem::take(&mut self.warnings) {
            self.inner.startup_warning(&warning);
        }
        for f in &script.program.functions {
            if let Err(message) = self.inner.declare(Arc::clone(f)) {
                self.inner.echo_and_flush(format!("\nFatal error: {message} in {}\n", f.file).as_bytes());
                self.inner.finish_response();
                return 255;
            }
        }
        self.inner.declare_classes(&script.program.classes);
        self.inner.run_main(Arc::clone(&script.program.main))
    }

    /// When the request went past the hard limit (memory_hard_limit_percent
    /// of memory_limit, while its out-of-memory error was being reported):
    /// PHP's line for it, `Hard memory limit of N bytes exhausted (tried to
    /// allocate M bytes) in F on line L`. The request ended there, with
    /// [`HARD_LIMIT_STATUS`] and nothing shown: PHP writes this line to
    /// stderr and ends its process; what a host does with it is the host's
    /// (the isolate stays usable).
    pub fn hard_limit_error(&self) -> Option<String> {
        self.inner.hard_limit_error()
    }

    /// Report a file that did not compile, as PHP does; returns the exit status.
    pub fn fail(&mut self, error: &Error) -> i32 {
        let label = match error.kind {
            ErrorKind::Parse => "Parse error",
            ErrorKind::Fatal => "Fatal error",
        };
        let text = self.inner.error_text(label, &error.message, &error.file, error.line, true);
        self.inner.echo_and_flush(text.as_bytes());
        self.inner.finish_response();
        255
    }
}

/// A web request, for [`Context::serve`]: what the host read off the
/// connection, and the `$_SERVER` entries its server software defines.
pub struct Request {
    pub method: String,
    /// The query string, if the request had one.
    pub query: Option<Vec<u8>>,
    /// The headers by lowercase name (a repeated one joined with ", "), for
    /// the cookies, the content type and authentication.
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// The headers as the client wrote their names (getallheaders()).
    pub headers_original: Vec<(Vec<u8>, Vec<u8>)>,
    /// The `$_SERVER` entries, in order: name, value, and whether the name
    /// is one the server defines (not mangled like a variable from the
    /// client, which a header name may be).
    pub server: Vec<(Vec<u8>, Vec<u8>, bool)>,
    pub body: Vec<u8>,
}

/// What a router script that declined a request left of the request: its
/// variables, its body and its uploads. The script that serves the request
/// then sees them as they were left ([`Context::serve`]); when none does,
/// the uploads go with this.
pub struct Carried {
    globals: Option<p8_interp::RequestGlobals>,
    body: Rc<p8_runtime::body::Body>,
    uploads: Value,
}

impl Drop for Carried {
    fn drop(&mut self) {
        remove_uploads(&self.uploads);
    }
}
