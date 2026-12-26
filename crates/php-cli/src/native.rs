//! The native option (#402, Phase 4), in one place: `p8 compile [dir]
//! --native <exe>` writes an executable holding the runtime, the package
//! and the package's functions as machine code ([`write`]); that
//! executable's runtime runs a script with them, or serves a project
//! (`--serve`) as `p8 serve` does ([`run`], called by the `p8-native`
//! boundary crate).

use std::path::Path;

/// The runtime library a native executable is linked with, beside this
/// executable unless `--native-host` names it.
pub const HOST_LIBRARY: &str = "libp8_native.a";

/// Write the executable `exe`: the package at `package` (which `platform`
/// wrote), its functions compiled where they can be, linked with the
/// runtime library. Says what it wrote.
#[cfg(all(feature = "native", not(target_family = "wasm")))]
pub fn write(platform: &p8::Platform, package: &Path, host: Option<&str>, exe: &str) -> Result<String, String> {
    let host = match host {
        Some(h) => std::path::PathBuf::from(h),
        None => std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(HOST_LIBRARY),
    };
    if !host.is_file() {
        return Err(format!("no runtime library at {} (it is built with `cargo build --release -p p8-native`; --native-host names another)", host.display()));
    }
    let functions = platform.packaged_functions(package).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(package).map_err(|e| e.to_string())?;
    let inputs: Vec<p8_native_gen::Input> = functions.iter().map(|f| p8_native_gen::Input { file: f.file, index: f.index, function: &f.function }).collect();
    let built = p8_native_gen::build(&inputs, &bytes, platform.engine_key())?;
    p8_native_gen::link(&built.object, &host, Path::new(exe))?;
    let mut names = built.names.iter().take(12).map(String::as_str).collect::<Vec<_>>().join(", ");
    if built.names.len() > 12 {
        names.push_str(", ...");
    }
    Ok(format!("{exe}: the package, with {} of its {} functions as machine code ({names})", built.native.len(), functions.len()))
}

/// Without the native backend (built with `--no-default-features`, or
/// for wasm).
#[cfg(not(all(feature = "native", not(target_family = "wasm"))))]
pub fn write(_: &p8::Platform, _: &Path, _: Option<&str>, _: &str) -> Result<String, String> {
    Err("this build has no native backend (the `native` feature)".to_string())
}

/// What a native executable carries: its machine code, which package
/// function each native function is (by id: file, function), the package.
pub struct Embedded {
    pub code: &'static dyn p8::native::NativeCode,
    pub keys: Vec<(u32, u32)>,
    pub package: Vec<u8>,
    /// The build of p8 that made the machine code (its engine key).
    pub engine: [u8; 16],
}

/// Run a native executable: a server's (`p8 compile --native --serve`)
/// takes `serve` and `p8 serve`'s arguments, any other a script's. Which
/// one it is, its machine code's engine says: a server loads other
/// extensions than a script's run.
pub fn run(args: Vec<String>, native: Embedded) -> i32 {
    // Machine code from another build of p8 (another runtime library named
    // by --native-host) is not run: its layouts and templates may differ.
    let engine = |server| Some(p8::Platform::new(&crate::extensions(server)).keep_compiled()).filter(|platform| platform.engine_key() == native.engine);
    let (platform, server) = match (engine(false), engine(true)) {
        (Some(platform), _) => (platform, false),
        (None, Some(platform)) => (platform, true),
        (None, None) => {
            eprintln!("this executable's machine code was made by another build of p8 than its runtime library");
            return 70;
        }
    };
    let package = match platform.package_from_bytes(native.package, p8::PackageCheck::Hash) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("this executable's package is not for its own engine: {e}");
            return 70;
        }
    };
    let platform = platform.with_package(package).with_native(native.code, &native.keys);
    if server { serve(args, platform) } else { script(args, platform) }
}

/// `serve [dir] [--listen <addr>:<port>] [--workers N] [--package-check
/// hash|stat|trust] [-d name=value]...`: `p8 serve`'s server, on `platform`.
fn serve(args: Vec<String>, platform: p8::Platform) -> i32 {
    let mut args = args.into_iter();
    let serve = args.next().filter(|word| word == "serve").and_then(|_| crate::server::Serve::parse(args));
    let Some(serve) = serve else {
        eprintln!("usage: <this executable> serve [dir] [--listen <addr>:<port>] [--workers N] [--package-check hash|stat|trust] [-d name=value]...");
        return 64;
    };
    serve.run(Some(platform))
}

/// `[-d name=value]... <file> [args...]`, as p8 runs a script with a
/// package, on `platform`: the package's functions that have machine code
/// run as it.
fn script(args: Vec<String>, platform: p8::Platform) -> i32 {
    let mut args = args.into_iter().peekable();
    let mut ini = Vec::new();
    while let Some(arg) = args.next_if(|a| a.starts_with("-d")) {
        ini.push(crate::setting(&if arg == "-d" { args.next().unwrap_or_default() } else { arg[2..].to_string() }));
    }
    let Some(path) = args.next() else {
        eprintln!("usage: <this executable> [-d name=value]... <file> [args...]");
        return 64;
    };
    let source = match std::fs::read(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Could not open input file: {path} ({e})");
            return 1;
        }
    };
    let value = |name: &str| ini.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone()).or_else(|| platform.ini_default(name));
    let settings = p8::OpcacheSettings::from_ini(true, &value);
    let platform = platform.opcache(settings);
    let file = p8::canonicalize(&path).map_or(path.clone(), |p| p.to_string_lossy().into_owned());
    let argv: Vec<String> = std::iter::once(path).chain(args).collect();
    crate::on_deep_stack(move || {
        let mut isolate = platform.new_isolate();
        let mut stdout = crate::Stdout(std::io::stdout());
        let mut context = isolate.new_context(&mut stdout);
        for (name, value) in &ini {
            context.set_ini(name, value);
        }
        context.set_args(argv);
        let status = match platform.compile(&source, &file) {
            Ok(script) => context.run(&script),
            Err(error) => context.fail(&error),
        };
        crate::ended(&context, status)
    })
}
