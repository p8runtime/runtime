//! Isolates and contexts: what a host creates, and where a request's
//! output goes.

use super::*;

/// Where a context's output goes: the embedder's side of a request (a
/// terminal, an HTTP response).
pub trait Host {
    fn write(&mut self, bytes: &[u8]);
    fn flush(&mut self) {}
    /// The response head, once, before the first output reaches the host
    /// (or at the end of the request when there is none): for a context a
    /// host made a web request ([`Context::serve`]).
    fn head(&mut self, response: &p8_runtime::ext::Response) {
        let _ = response;
    }
}

/// A function's `static` variables, by index. The function is held: its
/// address is the key, and an eval'd function dropped while its statics
/// were kept would hand them to the next function allocated there. PHP
/// keeps eval'd code until the request ends, too.
pub(crate) struct FunctionStatics {
    _func: Arc<p8_bytecode::Function>,
    pub(crate) cells: HashMap<u16, Rc<RefCell<Value>>>,
}

impl FunctionStatics {
    pub(crate) fn new(func: &Arc<p8_bytecode::Function>) -> FunctionStatics {
        FunctionStatics { _func: Arc::clone(func), cells: HashMap::default() }
    }
}

/// An output buffer (ob_start): its contents, and the handler (PHP code)
/// that turns them into what is passed on.
pub(crate) struct Buffer {
    pub(crate) data: Vec<u8>,
    pub(crate) handler: Option<Value>,
    pub(crate) chunk: usize,
    /// The handler was called (later calls lack the START phase).
    pub(crate) started: bool,
    /// Something was written to it while a handler ran
    /// (PHP_OUTPUT_HANDLER_PRODUCED_OUTPUT): deprecated since 8.5.
    pub(crate) produced: bool,
    /// Skipped by writes (PHP_OUTPUT_HANDLER_DISABLED): while the
    /// deprecation about its handler's output is raised.
    pub(crate) disabled: bool,
}

/// Output, with output buffers (ob_start) stacked on top of the host.
pub(crate) struct Output<'i> {
    pub(crate) buffers: Vec<Buffer>,
    pub(crate) host: &'i mut dyn Host,
    /// Some output has reached the host (the headers are sent).
    pub(crate) started: bool,
    /// The response head the script builds, and whether the host has it.
    pub(crate) response: p8_runtime::ext::Response,
    pub(crate) head_sent: bool,
    /// The buffer whose handler is running (OG(running)).
    pub(crate) running: Option<usize>,
}

impl Output<'_> {
    pub(crate) fn write(&mut self, bytes: &[u8]) {
        if self.running.is_some() {
            return self.write_while_handling(bytes);
        }
        match self.buffers.last_mut() {
            Some(buffer) => buffer.data.extend_from_slice(bytes),
            None => self.write_host(bytes),
        }
    }

    /// Output while a handler runs (php_output_handler_op): what reaches
    /// the running handler's own buffer is dropped, a buffer under it (its
    /// own disabled) takes it; either way the buffer is marked as having
    /// had output from a handler (deprecated, see Context::ob_handle).
    #[cold]
    fn write_while_handling(&mut self, bytes: &[u8]) {
        match self.buffers.iter().rposition(|b| !b.disabled) {
            Some(i) => {
                self.buffers[i].produced = true;
                if Some(i) != self.running {
                    self.buffers[i].data.extend_from_slice(bytes);
                }
            }
            None => self.write_host(bytes),
        }
    }

    pub(crate) fn write_host(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.send_head();
        }
        self.started |= !bytes.is_empty();
        self.host.write(bytes);
    }

    /// Hand the host the response head, once (a web request only): the
    /// default Content-Type joins the headers when the script set none.
    pub(crate) fn send_head(&mut self) {
        if !self.response.server || self.head_sent {
            return;
        }
        self.head_sent = true;
        if let Some(default) = self.response.default_content_type.take() {
            let mut line = b"Content-type: ".to_vec();
            line.extend_from_slice(&default);
            self.response.headers.push(line);
        }
        self.host.head(&self.response);
    }

    /// Write to the level under the innermost buffer.
    pub(crate) fn write_below(&mut self, bytes: &[u8]) {
        let n = self.buffers.len();
        match n.checked_sub(2).and_then(|i| self.buffers.get_mut(i)) {
            Some(below) => below.data.extend_from_slice(bytes),
            None => self.write_host(bytes),
        }
    }

    /// Everything buffered goes out as it is (a fatal error's report).
    pub(crate) fn flush_all(&mut self) {
        while let Some(buffer) = self.buffers.pop() {
            self.write(&buffer.data);
        }
        self.host.flush();
    }
}

/// How ob_list_handlers() names a buffer's handler.
pub(crate) fn handler_name(handler: &Option<Value>) -> String {
    let Some(handler) = handler else { return "default output handler".into() };
    match handler.kind() {
        Kind::Str => String::from_utf8_lossy(handler.as_str().expect("a string").as_bytes()).into_owned(),
        Kind::Object => {
            let o = handler.as_object().expect("an object");
            if o.class.lower == b"closure" {
                // A closure of user code by its function's name ({closure:file:line}, 8.5+).
                match crate::callable::closure_data(o).and_then(|d| d.func.user()) {
                    Some(c) => String::from_utf8_lossy(c.code.name.as_bytes()).into_owned(),
                    None => "Closure::__invoke".into(),
                }
            } else {
                format!("{}::__invoke", String::from_utf8_lossy(o.class.name.as_bytes()))
            }
        }
        Kind::Array => {
            let a = handler.as_array().expect("an array");
            let parts: Vec<Value> = a.values().map(Value::deref).collect();
            let class = match parts.first() {
                Some(v) => match v.as_object() {
                    Some(o) => String::from_utf8_lossy(o.class.name.as_bytes()).into_owned(),
                    None => String::from_utf8_lossy(v.to_php_string().unwrap_or_else(PhpStr::empty).as_bytes()).into_owned(),
                },
                None => String::new(),
            };
            let method = parts.get(1).map_or_else(String::new, |m| String::from_utf8_lossy(m.to_php_string().unwrap_or_else(PhpStr::empty).as_bytes()).into_owned());
            format!("{class}::{method}")
        }
        _ => "???".into(),
    }
}

/// PHP_OUTPUT_HANDLER_* phases a handler is told.
pub(crate) const OB_START: i64 = 1;
pub(crate) const OB_CLEAN: i64 = 2;
pub(crate) const OB_FLUSH: i64 = 4;
pub(crate) const OB_FINAL: i64 = 8;

/// No interrupt pending.
/// How many names `Context::named_calls` holds.
pub(crate) const NAMED_CALLS: usize = 16;

pub(crate) const NO_INTERRUPT: u64 = 0;
/// InterruptHandle::terminate (other values: a timeout of that many seconds).
pub(crate) const TERMINATE: u64 = u64::MAX;
/// The call stack went past memory_limit (`StackLimit`).
pub(crate) const OUT_OF_MEMORY: u64 = u64::MAX - 1;

/// Stops the request an isolate is running, from any thread: what a host's
/// watchdog holds. The request ends with a fatal error at the next loop
/// iteration or call; the isolate stays usable for the next request.
#[derive(Clone)]
pub struct InterruptHandle(Arc<AtomicU64>);

impl InterruptHandle {
    /// End the request with PHP's max_execution_time error.
    pub fn timeout(&self, seconds: u64) {
        self.0.store(seconds.clamp(1, OUT_OF_MEMORY - 1), AtomicOrdering::Relaxed);
    }

    /// End the request (the host is shutting it down).
    pub fn terminate(&self) {
        self.0.store(TERMINATE, AtomicOrdering::Relaxed);
    }
}

/// One engine on one thread. It runs one context (request) at a time: a
/// context borrows it mutably for as long as it lives. What it keeps
/// between requests (the register file, buffers) stays allocated, so a warm
/// isolate starts the next request without allocating them again.
///
/// `!Send`: values are reference-counted without atomics, so an isolate
/// and everything in it stays on the thread that made it.
pub struct Isolate {
    /// The builtins and their constants (shared by every isolate).
    pub(crate) registry: Arc<Registry>,
    /// The running task's registers (task.rs; the request's first task's
    /// stay allocated between requests). While code runs, the interpreter
    /// holds the register file itself (taken out of here) so the hot loop
    /// works on a plain local slice.
    pub(crate) regs: Vec<Value>,
    /// Set by an InterruptHandle; cleared when a request starts.
    pub(crate) interrupt: Arc<AtomicU64>,
    /// The classes every request starts with.
    pub(crate) builtin_classes: builtin_classes::Table,
    /// The builtin classes declared when first wanted (reflection's, the
    /// extensions'), by name.
    pub(crate) on_demand: HashMap<Sym, &'static p8_runtime::ext::ClassSpec>,
    /// `builtin_classes` and those of `on_demand` made so far (`builtin`),
    /// for every request to come. Empty until the first is wanted.
    pub(crate) made: builtin_classes::Table,
    /// The symbols of classes the engine makes objects of itself.
    pub(crate) known: Known,
    /// The names this isolate looked up, by the bytes given (found with no
    /// lock, warm across requests); in front of the registry's symbols.
    pub(crate) names: Rc<p8_runtime::symbol::SymbolCache>,
    /// The ini defaults as strings, made once (ini_get() of a setting
    /// no request changed hands out the same string each time).
    pub(crate) ini_texts: RefCell<HashMap<(usize, usize), PhpStr>>,
    /// Compiled code's string and array constants as values, made once
    /// for the isolate (every request's closures and classes share them,
    /// as PHP's requests share opcache's interned literals): by the
    /// address of the constant's shared bytes or entries, the constant
    /// kept beside so the address stays its own. A value is never written
    /// in place (one holder more than a register's: a write copies).
    pub(crate) thawed: RefCell<HashMap<usize, (p8_runtime::frozen::Frozen, Value)>>,
    /// What a declared function's closure slot holds until the function
    /// is first resolved (sites.rs `Closure::unbuilt`).
    pub(crate) unbuilt: Rc<Closure>,
    /// Partial applications' closure code, compiled once for the isolate
    /// (per site and function applied) and shared by every request.
    pub(crate) partials: RefCell<HashMap<crate::partial::CacheKey, crate::partial::Compiled>>,
    /// The executable's native code, when it has some (`native.rs`).
    pub(crate) native: Option<&'static dyn crate::native::NativeCode>,
    /// The declared code and the classes linked, kept from one request to
    /// the next by a server's (`keep_classes`).
    pub(crate) kept: crate::kept::Kept,
    /// Backing storage for `Context::const_sites`, cleared between requests
    /// with capacity reused.
    pub(crate) const_sites: Vec<Value>,
    /// Reusable folder-cache table (entries cleared at every request end so
    /// directories are re-verified per request; bucket capacity is reused).
    pub(crate) folders: crate::folders::Folders,
    /// Reusable `Context::included` set (cleared between requests, capped).
    pub(crate) included: p8_runtime::fast::HashSet<std::path::PathBuf>,
    /// Reusable `Context::included_order` list (cleared between requests, capped).
    pub(crate) included_order: Vec<String>,
}

/// The names of classes the engine makes objects of itself (a closure, a
/// generator), looked up without going through the symbol table.
pub(crate) struct Known {
    pub(crate) closure: Sym,
    pub(crate) generator: Sym,
    pub(crate) stdclass: Sym,
    pub(crate) error: Sym,
    pub(crate) fiber: Sym,
}

/// The registers a new isolate's register file has room for.
pub(crate) const FIRST_REGS: usize = 1024;

/// The most registers a request leaves allocated for the next one: one
/// page of PHP's VM stack (ZEND_VM_STACK_PAGE_SLOTS, Zend/zend_execute.c:183),
/// which is what PHP starts every request with (zend_vm_stack_init,
/// zend_execute.c:191, from init_executor, zend_execute_API.c:151) after
/// freeing the last request's whole stack (zend_vm_stack_destroy,
/// zend_execute.c:217, from shutdown_executor, zend_execute_API.c:500).
pub(crate) const KEPT_REGS: usize = 16 * 1024;

impl Isolate {
    pub fn new(registry: Arc<Registry>) -> Isolate {
        let names = Rc::new(p8_runtime::symbol::SymbolCache::new(registry.symbols()));
        Isolate {
            regs: Vec::with_capacity(FIRST_REGS),
            interrupt: Arc::new(AtomicU64::new(NO_INTERRUPT)),
            builtin_classes: builtin_classes::build(&names),
            on_demand: builtin_classes::on_demand(&registry),
            made: builtin_classes::Table::default(),
            known: {
                let s = registry.symbols();
                Known { closure: s.intern(b"closure"), generator: s.intern(b"generator"), stdclass: s.intern(b"stdclass"), error: s.intern(b"error"), fiber: s.intern(b"fiber") }
            },
            names,
            ini_texts: RefCell::new(HashMap::default()),
            // Sized for an application's constants from the start (a
            // WordPress page thaws tens of thousands): the table grew
            // through 27 rehashes otherwise.
            thawed: RefCell::new(HashMap::with_capacity_and_hasher(1 << 15, Default::default())),
            unbuilt: Closure::unbuilt(&registry),
            partials: RefCell::new(HashMap::default()),
            native: None,
            kept: Default::default(),
            const_sites: Vec::new(),
            folders: crate::folders::Folders::default(),
            included: p8_runtime::fast::HashSet::default(),
            included_order: Vec::new(),
            registry,
        }
    }

    /// Keep the classes a request links for the next one that declares the
    /// same: for a server's isolate, before any request runs. Not for one
    /// that hands a request's arrays on to another (`Context::take_carry`).
    pub fn keep_classes(&mut self) {
        self.kept.keep = true;
    }

    /// How many linked classes are kept.
    pub fn kept_classes(&self) -> usize {
        self.kept.linked()
    }

    /// Let go of what was made of the code run so far (the classes kept,
    /// the literals): some of it is no longer what its file has. (Nothing
    /// of a changed file is ever found again; this is for the memory.)
    pub fn forget_code(&mut self) {
        self.kept.clear();
        self.thawed.borrow_mut().clear();
    }

    /// The class of `on_demand` named `key`, made the first time any
    /// request wants it: its parent and interfaces first. (Making them all
    /// at startup cost every run ~0.8M instructions.)
    ///
    /// It is made of the isolate's own classes only, never a request's: a
    /// request may have given a name it extends to a class of its own.
    /// Nothing in it changes once made: it has no static properties, its
    /// constants and defaults are values a write copies, and what a
    /// request adds to an object of it is the object's.
    pub(crate) fn builtin(&mut self, key: Sym) -> Option<Rc<Class>> {
        if self.made.is_empty() {
            self.made = self.builtin_classes.clone();
        }
        if let Some(class) = self.made.get(&key) {
            return Some(Rc::clone(class));
        }
        let spec: &'static p8_runtime::ext::ClassSpec = self.on_demand.get(&key)?;
        for dep in spec.parent.iter().chain(spec.interfaces.iter()) {
            let dep = self.names.find_lower(dep.as_bytes())?;
            self.builtin(dep)?;
        }
        let make_data = self
            .registry
            .data_maker(spec.name)
            .or_else(|| (spec.name == "Fiber").then_some(crate::fiber::make_fiber as p8_runtime::object::MakeData))
            .or_else(|| crate::reflection::data_maker(spec.name));
        let dtor = self.registry.native_dtor(spec.name).or_else(|| (spec.name == "Fiber").then_some(crate::fiber::destroy as p8_runtime::object::NativeMethod));
        builtin_classes::declare_spec(&mut builtin_classes::Classes { table: &mut self.made, symbols: &self.names }, spec, make_data, dtor);
        let class = self.made.get_mut(&key)?;
        debug_assert!(class.statics.is_empty(), "{}: a built-in class kept between requests has no state", spec.name);
        if let Some(h) = self.registry.class_hooks(spec.name)
            && let Some(c) = Rc::get_mut(class)
        {
            c.get_properties = h.get_properties;
            c.cast_bool = h.cast_bool;
            c.cast_string = h.cast_string;
            c.cast_int = h.cast_int;
            c.clone_data = h.clone_data;
            c.forward_calls = h.forward_calls;
        }
        Some(Rc::clone(class))
    }

    /// Every built-in class, made as a request would get it, and how many
    /// static properties it has: None for one that cannot be made. (For
    /// the test that none has any, which `builtin` relies on.)
    pub fn built_in_statics(&mut self) -> Vec<(String, Option<usize>)> {
        let wanted: Vec<(Sym, &str)> = self.on_demand.iter().map(|(key, spec)| (*key, spec.name)).collect();
        let mut all: Vec<_> = wanted.into_iter().map(|(key, name)| (name.to_string(), self.builtin(key).map(|c| c.statics.len()))).collect();
        all.extend(self.builtin_classes.values().map(|c| (String::from_utf8_lossy(c.name.as_bytes()).into_owned(), Some(c.statics.len()))));
        all
    }

    /// A constant of compiled code as a value: a string or an array made
    /// once for the isolate (see `thawed`), anything else as it is. A
    /// string of `program` code (a file's, not eval()'s) is the
    /// program-memory string of its bytes ([`IStr::intern`], one for the
    /// process; an ordinary string once the pool is full).
    ///
    /// [`IStr::intern`]: p8_runtime::string::IStr::intern
    pub(crate) fn thaw(&self, f: &p8_runtime::frozen::Frozen, program: bool) -> Value {
        use p8_runtime::frozen::Frozen;
        let at = match f {
            Frozen::Str(t) => t.as_bytes().as_ptr() as usize,
            Frozen::Array(entries) => entries.as_ptr() as usize,
            _ => return f.to_value(),
        };
        let mut thawed = self.thawed.borrow_mut();
        if let Some((_, v)) = thawed.get(&at) {
            return v.clone();
        }
        // (Code an isolate only evals, again and again, would grow this
        // without end: past a bound it starts over.)
        if thawed.len() >= 1 << 18 {
            thawed.clear();
        }
        let v = match f {
            Frozen::Str(t) if program => p8_runtime::string::IStr::intern(t.as_bytes()).map_or_else(|| f.to_value(), Value::istr),
            _ => f.to_value(),
        };
        thawed.insert(at, (f.clone(), v.clone()));
        v
    }

    /// An ini default (a registry's static text) as a string, shared.
    pub(crate) fn ini_text(&self, text: &'static [u8]) -> PhpStr {
        self.ini_texts.borrow_mut().entry((text.as_ptr() as usize, text.len())).or_insert_with(|| PhpStr::from(text)).clone()
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// A handle that stops this isolate's running request from another thread.
    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle(Arc::clone(&self.interrupt))
    }

    /// Start a request whose output goes to `host`. An interrupt left from
    /// an earlier request is cleared.
    pub fn new_context<'i>(&'i mut self, host: &'i mut dyn Host) -> Context<'i> {
        self.interrupt.store(NO_INTERRUPT, AtomicOrdering::Relaxed);
        // Here, not where a request ends: however it ended (one that did
        // not compile runs nothing at its end), this comes next.
        self.kept.start_request(&self.unbuilt);
        let stop = Arc::clone(&self.interrupt);
        let default = |name: &[u8]| self.registry.ini_default(name).flatten();
        let limit = StackLimit::new(Arc::clone(&stop), default(b"memory_limit"), default(b"memory_hard_limit_percent"));
        // The register file an earlier request left (at most one VM stack
        // page: `release_request`) is this request's storage from the
        // start, charged as such.
        let reg_bytes = self.regs.capacity() * std::mem::size_of::<Value>();
        let frames = Frames { limit: Some(Rc::new(limit)), reg_bytes, ..Frames::default() };
        let classes = self.builtin_classes.clone();
        let ids = Rc::new(Ids::default());
        let resource_ids = Rc::new(Ids::monotonic_beside(&ids));
        let user_calls = [b"call_user_func".as_slice(), b"call_user_func_array"].map(|n| self.registry.lookup(n).unwrap_or(usize::MAX));
        let user_call_twins = user_calls.map(|i| self.registry.twin(i).unwrap_or(usize::MAX));
        let closures = self.kept.take_closures(&self.unbuilt);
        let const_sites = std::mem::take(&mut self.const_sites);
        let folders = std::mem::take(&mut self.folders);
        let included = std::mem::take(&mut self.included);
        let included_order = std::mem::take(&mut self.included_order);
        let open_basedir_active = default(b"open_basedir").is_some_and(|v| !v.is_empty());
        Context {
            stop,
            isolate: self,
            frames,
            functions: HashMap::default(),
            closures,
            const_sites,
            constants: p8_runtime::fast::IndexMap::default(),
            globals: p8_runtime::fast::IndexMap::default(),
            main_cvs: None,
            out: Output { buffers: Vec::new(), host, started: false, response: Default::default(), head_sent: false, running: None },
            request: None,
            hands_on: false,
            carry: None,
            _leftovers: Leftovers { ids: Rc::clone(&ids), resources: Rc::clone(&resource_ids) },
            output_start: None,
            diags: Vec::new(),
            ini: HashMap::default(),
            error_level: E_DEFAULT,
            display_errors: true,
            open_basedir_active,
            pc: 0,
            classes,
            failed_call: None,
            failed_callee: None,
            class_defs: Vec::new(),
            declared: HashMap::default(),
            class_origins: HashMap::default(),
            defs_by_name: HashMap::default(),
            declared_order: Vec::new(),
            linking: Vec::new(),
            binding_file: None,
            loader: None,
            included,
            included_order,
            folders,
            ids,
            native_class: None,
            ext_state: HashMap::default(),
            request_body: None,
            header_callback_set: false,
            ended_globals: Vec::new(),
            resource_classes: HashMap::default(),
            resource_ids,
            enum_objects: HashMap::default(),
            resolved: p8_runtime::fast::HashSet::default(),
            stack_base: 0,
            ref_wanted: Vec::new(),
            named_extra: None,
            class_defaults: HashMap::default(),
            new_infos: HashMap::default(),
            iter_sites: HashMap::default(),
            last_new: None,
            const_cache: HashMap::default(),
            const_evaluating: Vec::new(),
            autoloaders: Vec::new(),
            autoload_tried: std::collections::HashSet::new(),
            autoload_retry: None,
            error_handlers: Vec::new(),
            exception_handlers: Vec::new(),
            shutdown: Vec::new(),
            shutdown_names: Vec::new(),
            ext_data: HashMap::default(),
            request_end: false,
            deprecated_made: Default::default(),
            pending_errors: Vec::new(),
            fatal_trace: Default::default(),
            hard_limit: Default::default(),
            last_error: None,
            in_handler: false,
            arg_buf: Vec::new(),
            key_path: Vec::new(),
            dim_keys: Vec::new(),
            lambdas: HashMap::default(),
            natives: Natives::default(),
            running_builtin: None,
            user_calls,
            user_call_twins,
            named_calls: std::array::from_fn(|_| (Value::UNDEF, 0)),
            statics: HashMap::default(),
            magic_guard: Vec::new(),
            reinit: Vec::new(),
            result_reg: 0,
            header_throw: None,
            fault: None,
            again_lent: false,
            deferred_write: None,
            fibers: Vec::new(),
            fiber_suspended: None,
            fiber_throw: None,
            fiber_exit: None,
            gc_runs: 0,
            gc_collected: 0,
            cfg: Vec::new(),
            ini_master: HashMap::default(),
            disabled: std::collections::HashSet::new(),
            argv: None,
            started: std::time::Instant::now(),
            cwd: p8_runtime::cwd::process_dir(),
        }
    }
}

/// One request: its declared functions, constants and globals, its output.
/// Dropping it ends the request.
pub struct Context<'i> {
    pub(crate) isolate: &'i mut Isolate,
    /// The isolate's interrupt flag (kept here: read on every step).
    pub(crate) stop: Arc<AtomicU64>,
    pub(crate) frames: Frames,
    /// Declared functions by (lowercase) name, as indices in `closures`
    /// (only ever grows, so call sites
    /// can cache what they resolve).
    pub(crate) functions: HashMap<Sym, u32>,
    /// The closure of every declared function and method, by index (call
    /// sites refer to them so). A slot is the isolate's `unbuilt` stand-in
    /// until the function is first resolved: `closure_at` makes it then.
    /// It only grows, as `codes()` does (`GrowOnly`): an index a call site
    /// kept names the same code for the context's life.
    pub(crate) closures: GrowOnly<Rc<Closure>>,
    /// Values resolved by `Op::FetchConst` (`Site::Constant(index)`), cleared
    /// at request end with capacity reused across requests.
    pub(crate) const_sites: Vec<Value>,
    /// Constants the script defined (define(), const).
    /// The script's own constants, in the order defined, by key
    /// (p8_runtime::ext::const_key): each with its name as defined.
    pub(crate) constants: p8_runtime::fast::IndexMap<Sym, (Sym, Value)>,
    /// Globals not held in the main frame's registers.
    /// In the order made, as PHP's symbol table ($GLOBALS, get_defined_vars).
    pub(crate) globals: p8_runtime::fast::IndexMap<Vec<u8>, Rc<RefCell<Value>>>,
    /// The main script's variables by name (its code, identified by its
    /// address): superglobal uses look a global up each time, as PHP does
    /// in its symbol table.
    pub(crate) main_cvs: Option<(usize, HashMap<Vec<u8>, usize>)>,
    pub(crate) out: Output<'i>,
    pub(crate) diags: Vec<Diag>,
    /// ini settings this request changed (ini_set, error_reporting()).
    pub(crate) ini: HashMap<Vec<u8>, Value>,
    /// error_reporting's level: which diagnostics are shown.
    pub(crate) error_level: i64,
    /// display_errors: whether diagnostics are shown at all.
    pub(crate) display_errors: bool,
    /// Whether `open_basedir` is currently non-empty (kept beside `ini` for
    /// the include fast path).
    pub(crate) open_basedir_active: bool,
    /// The running frame's pc (Frame.pc is written when it calls out).
    pub(crate) pc: usize,
    /// Linked classes by (lowercase) name.
    pub(crate) classes: HashMap<Sym, Rc<Class>>,
    /// The frame of a call that failed before it ran, for the trace of
    /// the error it raised (see `failed_call`).
    pub(crate) failed_call: Option<PhpArray>,
    /// The frame of a call a builtin made that failed before it ran (a
    /// callback given too few arguments): over `failed_call`'s, the
    /// builtin's, from no file, as PHP's callee frame shows ("[internal
    /// function]").
    pub(crate) failed_callee: Option<PhpArray>,
    /// The script's class declarations (DeclareClass indexes them), and
    /// which are linked.
    pub(crate) class_defs: Vec<Arc<ClassDef>>,
    /// Keyed by the declaration's address, holding it so that address
    /// is not reused by another file's class while it is remembered.
    pub(crate) declared: HashMap<usize, Arc<ClassDef>>,
    /// Where each class this request declared was declared (file, line),
    /// for "previously declared in"; and the file whose classes are being
    /// bound before it runs.
    pub(crate) class_origins: HashMap<Sym, (Rc<str>, u32)>,
    /// Each declared class's compiled declaration (reflection reads its metadata).
    pub(crate) defs_by_name: HashMap<Sym, Arc<ClassDef>>,
    /// The classes the script declared, in order, each by the name it is
    /// listed by (an alias by its lowercase name): get_declared_classes().
    pub(crate) declared_order: Vec<(PhpStr, Rc<Class>)>,
    /// The classes whose parent, traits and interfaces are being looked up
    /// (each one's autoloader may declare more), and the file of each.
    /// They have their names already and are not to be found by them, as
    /// PHP's class table holds a class not linked yet.
    pub(crate) linking: Vec<(Arc<ClassDef>, Rc<str>)>,
    pub(crate) binding_file: Option<Rc<str>>,
    /// Compiles the files `include` runs (the embedder's compiler).
    pub(crate) loader: Option<Rc<dyn Loader>>,
    /// Files included so far, for `_once` (resolved paths). Hashed as the
    /// name tables are (fast.rs), not with SipHash, which a framework's
    /// thousands of include_once paths paid for (#411).
    pub(crate) included: p8_runtime::fast::HashSet<std::path::PathBuf>,
    /// The files run so far, in order (get_included_files).
    pub(crate) included_order: Vec<String>,
    /// The folders the included files are under.
    pub(crate) folders: crate::folders::Folders,
    /// Object ids (handles), reused as PHP reuses them.
    pub(crate) ids: Rc<Ids>,
    /// A builtin's arguments while it runs (kept for its capacity).
    pub(crate) arg_buf: Vec<Value>,
    /// A dimension write's keys while it runs (kept for its capacity).
    pub(crate) key_path: Vec<Key>,
    /// A property dimension write's keys as written (AssignPropDim; kept
    /// for its capacity).
    pub(crate) dim_keys: Vec<Value>,
    /// Extensions' per-request state (Ctx::state).
    pub(crate) ext_state: HashMap<&'static str, Value>,
    /// The web request's body (Ctx::request_body).
    pub(crate) request_body: Option<Rc<p8_runtime::body::Body>>,
    /// Whether header_register_callback() was ever called here: until
    /// then a builtin call skips looking its callback up in `ext_state`.
    pub(crate) header_callback_set: bool,
    /// The main frame's globals as the script left them, kept until the
    /// request's end hooks have run.
    pub(crate) ended_globals: Vec<Value>,
    /// The class of each kind of resource (and whether it is a user-space
    /// wrapper's stream, which has a destructor), and their numbers.
    pub(crate) resource_classes: HashMap<(&'static str, bool), Rc<Class>>,
    pub(crate) resource_ids: Rc<Ids>,
    /// The class a static builtin method runs for (an enum's cases()).
    pub(crate) native_class: Option<Rc<Class>>,
    /// Enum case objects, one per (enum, case) in a request.
    pub(crate) enum_objects: HashMap<(Vec<u8>, Vec<u8>), Rc<Object>>,
    /// Result registers (absolute) of calls in a reference context: a
    /// function returning by reference returns the reference there.
    pub(crate) ref_wanted: Vec<usize>,
    /// Named arguments for the variadic parameter of the function being
    /// called (at this frame depth), by name.
    pub(crate) named_extra: Option<(usize, PhpArray)>,
    /// The native stack's address where the script started (0: unknown),
    /// to stop runaway nesting (PHP's "Maximum call stack size").
    pub(crate) stack_base: usize,
    /// Lazy classes (CLASS_LAZY) whose default code has run, by address.
    pub(crate) resolved: p8_runtime::fast::HashSet<usize>,
    /// A lazy class's computed instance defaults: (slot, value).
    pub(crate) class_defaults: HashMap<usize, Rc<Vec<(usize, Value)>>>,
    /// How to make each class's objects, by the class's address
    /// (instances.rs): worked out at its first `new`.
    pub(crate) new_infos: HashMap<usize, Rc<instances::NewInfo>>,
    /// foreach over an Iterator: the method each of `next`, `valid`,
    /// `current` and `key` (`call_known`) called last, by the class's
    /// address and the method's symbol, as a call site's cache keeps it
    /// (PHP keeps the four in the class: `zend_class_iterator_funcs`).
    pub(crate) iter_sites: HashMap<(usize, Sym), RefCell<Option<MethodSite>>>,
    /// The NewInfo the last `new` used: the Construct that follows finds
    /// its constructor there (unless a `new` in the arguments came between).
    pub(crate) last_new: Option<Rc<instances::NewInfo>>,
    /// Class constants computed by code: (declaring class, name) → value.
    pub(crate) const_cache: HashMap<(Vec<u8>, Vec<u8>), Value>,
    /// The ones being computed (a constant that needs itself is an error).
    pub(crate) const_evaluating: Vec<(Vec<u8>, Vec<u8>)>,
    /// spl_autoload_register's callables, and the classes they are being
    /// asked for (a lookup of one of those meanwhile fails: no recursion).
    pub(crate) autoloaders: Vec<Value>,
    pub(crate) autoload_tried: std::collections::HashSet<Vec<u8>>,
    /// The class whose autoloaders just ran: the instruction that asked
    /// runs again, and its lookup of the class (still missing) fails once.
    pub(crate) autoload_retry: Option<Vec<u8>>,
    /// set_error_handler's (callable, levels), innermost last.
    pub(crate) error_handlers: Vec<(Value, i64)>,
    pub(crate) exception_handlers: Vec<Value>,
    /// register_shutdown_function's (callable, arguments).
    pub(crate) shutdown: Vec<(Value, Vec<Value>)>,
    /// The name each of `shutdown` was registered under, if any
    /// (Ctx::shutdown_named).
    pub(crate) shutdown_names: Vec<Option<&'static str>>,
    /// Typed per-request state of the extensions (Ctx::ext_data).
    pub(crate) ext_data: HashMap<&'static str, Option<Box<dyn std::any::Any>>>,
    /// The constants an extension made while the request ran that are
    /// deprecated (SID), by constant key.
    pub(crate) deprecated_made: p8_runtime::fast::HashSet<Sym>,
    /// The request-end hooks of the extensions are running: what they
    /// report is located "Unknown" on line 0, as PHP words RSHUTDOWN's.
    pub(crate) request_end: bool,
    /// Diagnostics for the error handler, raised by the running instruction.
    pub(crate) pending_errors: Vec<(i64, String, Rc<str>, u32)>,
    /// The stack trace a fatal error was raised with (fatal_error_backtraces,
    /// 8.5+: EG(last_fatal_error_backtrace)), shown with it when it ends
    /// the request. Set where the Throw::Fatal is made, while its frames
    /// are still there.
    pub(crate) fatal_trace: std::cell::RefCell<Option<String>>,
    /// The request went past the hard limit (`StackLimit::hard`): PHP's
    /// line for it. PHP ends the process there (zend_mm_hard_limit_error,
    /// `_exit(137)`); here the request ends at once and the host is told
    /// (`Context::hard_limit_error`).
    pub(crate) hard_limit: std::cell::RefCell<Option<String>>,
    /// error_get_last(): the last error that reached the default handler.
    pub(crate) last_error: Option<(i64, String, String, u32)>,
    /// Where output first reached the host (headers_sent()).
    pub(crate) output_start: Option<(Rc<str>, u32)>,
    pub(crate) in_handler: bool,
    /// The closure of each function a Closure object runs (by its code).
    pub(crate) lambdas: HashMap<usize, Rc<Closure>>,
    /// Builtins running that may call back into PHP, innermost last.
    pub(crate) natives: Natives,
    /// The builtin running now, innermost (its name for its messages).
    pub(crate) running_builtin: Option<usize>,
    /// The builtins call_user_func and call_user_func_array (usize::MAX:
    /// not registered), which a call site runs on a function's name
    /// directly (`call_by_name`).
    pub(crate) user_calls: [usize; 2],
    /// Their twins (`Registry::add_twin`; usize::MAX: none): what a call
    /// site PHP compiles to ZEND_INIT_USER_CALL resolves to
    /// (`Site::user_call`), run by `user_call` with no frame of its own.
    pub(crate) user_call_twins: [usize; 2],
    /// The functions of PHP code `call_by_name` found by name, each with
    /// the string that named it (held, so its address names no other),
    /// by that address: a name called again (a hook's) is not looked up.
    pub(crate) named_calls: [(Value, u32); NAMED_CALLS],
    /// `static` variables, by function (its code's address) and index.
    pub(crate) statics: HashMap<usize, FunctionStatics>,
    /// The magic property methods running: (object, property, which), so
    /// a property access inside `__get('x')` is a plain one (zend's guards).
    pub(crate) magic_guard: Vec<(usize, PhpStr, crate::classes::Magic)>,
    /// Clones whose readonly properties may be written once more while
    /// their __clone or clone()'s updates run: (the clone, which slots
    /// still may), PHP's IS_PROP_REINITABLE. Innermost last.
    pub(crate) reinit: Vec<(Rc<p8_runtime::object::Object>, Vec<bool>)>,
    /// The register a running nested call's result lands in: destructors
    /// that run as its frame goes (after it returned) start above it.
    pub(crate) result_reg: usize,
    /// What header_register_callback's callback threw while a builtin's
    /// output sent the headers: the builtin's call ends with it.
    pub(crate) header_throw: Option<Throw>,
    /// What a builtin on the borrowed ABI raised (`Ctx::fault`), until
    /// its call takes it when the builtin returns `Err(Fault)`.
    pub(crate) fault: Option<Throw>,
    /// The Throw there says only that the frameless call is to be made
    /// again with the registers lent (`Ctx::run_again_lent`).
    pub(crate) again_lent: bool,
    /// A write held back until the error handler has run (`$undef op= v`).
    pub(crate) deferred_write: Option<(usize, Value)>,
    /// The fibers running, innermost last.
    pub(crate) fibers: Vec<fiber::FiberRun>,
    /// Fiber::suspend()'s value, while the running fiber is being left.
    pub(crate) fiber_suspended: Option<Value>,
    /// Fiber::throw()'s exception, raised where the fiber goes on.
    pub(crate) fiber_throw: Option<Rc<Object>>,
    /// The exit unwinding a fiber being destroyed (no catch matches it).
    pub(crate) fiber_exit: Option<Rc<Object>>,
    /// gc_status(): collections run, values they freed.
    pub(crate) gc_runs: i64,
    pub(crate) gc_collected: i64,
    /// The host's settings, as given (get_cfg_var).
    pub(crate) cfg: Vec<(Vec<u8>, String)>,
    /// The value each host setting gave a directive (its master value).
    pub(crate) ini_master: HashMap<Vec<u8>, Value>,
    /// The builtins disable_functions took away: they are undefined, and
    /// the script may declare functions of their names.
    pub(crate) disabled: std::collections::HashSet<Vec<u8>>,
    /// The command line, when the host gives one: $argv, $argc, $_SERVER.
    pub(crate) argv: Option<Vec<String>>,
    /// When the request started.
    pub(crate) started: std::time::Instant,
    /// The request's working directory (getcwd(), chdir()): where the
    /// process's was when the request started, unless the host set it
    /// (`set_cwd`). Relative paths resolve against it (p8_runtime::cwd).
    pub(crate) cwd: std::path::PathBuf,
    /// The request arrays a web host gives ([`Context::serve`]).
    pub(crate) request: Option<RequestGlobals>,
    /// Whether the main script is a router, whose request arrays go to the
    /// next script when it returns false ([`Context::hand_on`]).
    pub(crate) hands_on: bool,
    /// The request arrays as a router that returned false left them.
    pub(crate) carry: Option<RequestGlobals>,
    /// Last, so that it goes when everything else here has (never read:
    /// its drop is what it is for).
    pub(crate) _leftovers: Leftovers,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // Runs BEFORE fields (including `_leftovers`) drop, so kept closures
        // release all request-scoped references before reachability GC runs.
        self.const_sites.clear();
        if self.const_sites.capacity() <= KEPT_REGS {
            self.isolate.const_sites = std::mem::take(&mut self.const_sites);
        }
        self.folders.reset_for_reuse();
        self.isolate.folders = std::mem::take(&mut self.folders);
        self.included.clear();
        if self.included.capacity() <= 2048 {
            self.isolate.included = std::mem::take(&mut self.included);
        }
        self.included_order.clear();
        if self.included_order.capacity() <= 2048 {
            self.isolate.included_order = std::mem::take(&mut self.included_order);
        }
        if self.isolate.kept.keep {
            let closures = std::mem::take(&mut self.closures);
            self.isolate.kept.return_closures(closures, &self.isolate.unbuilt);
        }
    }
}

/// Frees the cycles left of a request whose objects `release_request` did
/// not empty (a router's whose arrays the host has, one that never ran).
/// For any other there is nothing left to look at.
pub(crate) struct Leftovers {
    pub(crate) ids: Rc<Ids>,
    pub(crate) resources: Rc<Ids>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        p8_runtime::gc::empty_unreachable(&self.ids, &self.resources);
    }
}

/// The request arrays of a web request: what a host parsed out of it.
pub struct RequestGlobals {
    pub server: PhpArray,
    pub get: PhpArray,
    pub post: PhpArray,
    pub cookie: PhpArray,
    pub files: PhpArray,
    pub request: PhpArray,
}
