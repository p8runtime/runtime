//! Call-site and property caches: what each site of a function resolved to
//! in this isolate (a feedback vector, in V8's terms), and the closures that
//! hold them.

use super::*;
use p8_bytecode::callee;

pub(crate) const DIRTY_EPHEMERAL_PROPS: u8 = 1 << 0;
pub(crate) const DIRTY_CLASS_CONSTS: u8 = 1 << 1;
pub(crate) const DIRTY_STATICS: u8 = 1 << 2;
pub(crate) const DIRTY_NEWS: u8 = 1 << 3;
pub(crate) const DIRTY_CLASS_REFS: u8 = 1 << 4;
pub(crate) const DIRTY_METHOD_SITES: u8 = 1 << 5;
pub(crate) const DIRTY_SITES: u8 = 1 << 6;
pub(crate) const DIRTY_GLOBALS: u8 = 1 << 7;

/// A function as one context runs it: the shared compiled code, plus its
/// constants as values and its inline caches (a feedback vector, in V8's
/// terms). When `Isolate::keep_classes` is enabled, declared functions' and
/// methods' closures persist across requests within one `Kept` epoch, with
/// request-scoped caches swept in place at request end.
pub struct Closure {
    pub(crate) code: Arc<Function>,
    pub(crate) consts: Box<[Value]>,
    pub(crate) sites: Box<[Cell<Option<Site>>]>,
    /// Where `$o->name` found its property last, one entry per constant
    /// (the name is one): PHP's runtime cache slot of FETCH_OBJ_R.
    pub(crate) props: Box<[Cell<PropSite>]>,
    /// What `$o->m()` called last, one entry per call site: PHP's cache
    /// slot of INIT_METHOD_CALL.
    pub(crate) methods: Box<[MethodSlot]>,
    /// Where this closure is in the context's `closures`, when it is a
    /// declared function's or method's (`closure_at` made it); u32::MAX
    /// for any other (a lambda, the main code).
    pub(crate) index: Cell<u32>,
    /// What `new` of each class the code names made last: the class and
    /// how to make its objects (instances.rs).
    pub(crate) news: Box<[RefCell<crate::instances::NewSite>]>,
    /// The class each named class reference (`C`, and `self`/`parent`
    /// in a class's code) resolved to: a name, once declared, is always
    /// the same class. Held weakly.
    pub(crate) class_refs: Box<[RefCell<std::rc::Weak<Class>>]>,
    /// Each parameter's default when it is a constant value, as a value
    /// (empty when none has one): put in place for an argument not passed
    /// as the frame is entered (`fill_defaults`), as PHP's RECV_INIT does
    /// for a constant default. The compiler leaves no code for a literal.
    pub(crate) defaults: Box<[Option<Value>]>,
    /// The class each declared type last accepted an object of (`quick`'s
    /// class test, an `instanceof` walk by name, made once per class):
    /// one per parameter, then the return type's; empty when no type
    /// names a class.
    pub(crate) type_memo: Box<[ClassMemo]>,
    /// Per parameter, the tags (`Value::tag_bit`) of the arguments it
    /// takes as they are with no test past the tag (`args_plain`): its
    /// type's `plain_tags` and an undefined value (an argument not
    /// passed, its default's to fill), every tag when it has no type.
    /// Empty when no parameter has a type; None when a variadic one has
    /// (each of its list's elements is checked) or when there are more
    /// parameters than the window holds.
    pub(crate) arg_tags: Option<Box<[u16]>>,
    /// The tags (`Value::tag_bit`) of the values the return type takes as
    /// they are (its `plain_tags`): the loop's VerifyReturn arm passes
    /// them on that one bit. Every tag when there is no return type; none
    /// for a generator (its return is not checked there).
    pub(crate) ret_tags: u16,
    /// `C::NAME`, a public constant that is not an enum case (or
    /// `C::class`): its value, as last read, by the name's constant (one
    /// entry per constant, as `props`), with the class it was read for
    /// (`ConstSite::key`; another class reads past it, and its read
    /// replaces the entry). A class's constants never change, and a name
    /// is always the same class (`class_refs`): PHP's runtime cache slot of
    /// FETCH_CLASS_CONSTANT, polymorphic as PHP's is for `static::`.
    pub(crate) class_consts: Box<[RefCell<ConstSite>]>,
    /// `C::$name`: the property's cell, as last read, by the name's
    /// constant (as `class_consts`), with the class and the scope it was
    /// read for (its visibility was checked from that scope): PHP's
    /// runtime cache slot of FETCH_STATIC_PROP. A class's static
    /// properties are its cells for good (a reference bound into one is a
    /// value in its cell).
    pub(crate) statics: Box<[RefCell<StaticSite>]>,
    /// `global $name` in a function: where the global's cell was found
    /// last, by the name's constant (as `props`); made at the first
    /// `global` the closure runs (none for the code that has none). PHP's
    /// runtime cache slot of ZEND_BIND_GLOBAL.
    pub(crate) globals: OnceCell<Box<[Cell<GlobalSite>]>>,
    /// What entering a frame of this code needs to know (`fast::bind`),
    /// worked out once, when the closure is made.
    pub(crate) shape: Shape,
    /// Which request-scoped cache slices on this closure were populated
    /// during the current request (`DIRTY_*`), set on cold fill paths so
    /// request-end cleanup only sweeps slices that were actually mutated.
    pub(crate) dirty: Cell<u8>,
}

/// What a call of a closure binds (`Closure::shape`): the numbers
/// `fast::bind` reads at every call, here beside the closure so that a
/// call reads them without going through its code.
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    /// The registers a frame needs from its base: the code's, and the
    /// loop's fixed window at least.
    pub(crate) need: u32,
    /// The parameters (the first compiled variables).
    pub(crate) nparams: u32,
    /// The compiled variables (`Function::ncv`).
    pub(crate) ncv: u32,
    /// The argument count of a call the loop makes with one test: the
    /// parameter count (so no required argument is missing, none is
    /// extra and no default is filled in), for code that is not a
    /// generator's; no count (`u32::MAX`) for a generator's.
    pub(crate) exact: u32,
    /// The registers `leave` empties from the base: the variables, and
    /// the temporaries unless the code frees each where it dies
    /// (`Function::frees_temps`), as PHP's are.
    pub(crate) clear: u32,
}

impl Shape {
    fn of(code: &Function) -> Shape {
        let nparams = code.params.len() as u32;
        Shape {
            need: u32::from(code.nregs).max(crate::fast::WINDOW as u32),
            nparams,
            ncv: u32::from(code.ncv),
            exact: if code.is_generator { u32::MAX } else { nparams },
            clear: if code.frees_temps { u32::from(code.ncv) } else { u32::from(code.nregs) },
        }
    }
}

/// A `global $name` cache entry (`Closure::globals`): the global's index
/// in `Context::globals` when the main script has no variable of that
/// name. Valid only while the main frame runs the code it was found for
/// (`main`, its address: which names are the main script's variables
/// depends on it) and while the entry at `index` has that name (a removal
/// moves the entries after it: the name is checked on use, as PHP checks
/// the bucket's key). `main` 0: empty.
#[derive(Clone, Copy, Default)]
pub(crate) struct GlobalSite {
    pub(crate) main: usize,
    pub(crate) index: usize,
}

/// A static property's cache entry (`Closure::statics`).
#[derive(Default)]
pub(crate) struct StaticSite {
    /// The class, as `ConstSite::key` (0: empty), and the scope's address.
    pub(crate) key: usize,
    pub(crate) scope: usize,
    /// (Held, never read: see `ConstSite::_keep`.)
    pub(crate) _keep: std::rc::Weak<Class>,
    pub(crate) cell: Option<Rc<RefCell<Value>>>,
}

/// A class constant's cache entry (`Closure::class_consts`).
#[derive(Default)]
pub(crate) struct ConstSite {
    /// The class it was read for: a named class reference, its index + 1;
    /// the called class (`static::`) or a trait's class, its address,
    /// which `_keep` keeps from being reused by another class. 0: empty.
    pub(crate) key: usize,
    /// (Held, never read: a weak handle keeps the class's allocation, so
    /// its address, from being reused while the entry names it.)
    pub(crate) _keep: std::rc::Weak<Class>,
    /// The scope it was read from (its class's address) for a private or
    /// protected constant, whose access depends on it; 0 for a public one
    /// (any scope).
    pub(crate) scope: usize,
    pub(crate) value: Value,
}

/// A class as a cache entry keys it (`ConstSite::key`), with the handle
/// that keeps the key's address its own.
pub(crate) type ClassKey = (usize, std::rc::Weak<Class>);

/// A class a declared type accepted (`Closure::type_memo`): its address,
/// compared; and a weak handle, which keeps the address from being reused
/// by another class while the memo holds it.
#[derive(Default)]
pub(crate) struct ClassMemo {
    addr: Cell<usize>,
    keep: Cell<std::rc::Weak<Class>>,
}

impl ClassMemo {
    /// `ty.quick(v)`, an object's class test answered by the memo when it
    /// is the class accepted last (an object's verdict depends on its
    /// class alone).
    #[inline(always)]
    pub(crate) fn quick(memo: Option<&ClassMemo>, ty: &p8_runtime::types::TypeDecl, v: &Value) -> bool {
        match (v.as_object(), memo) {
            (Some(o), Some(m)) => m.addr.get() == Rc::as_ptr(&o.class) as usize || m.learn(ty, o),
            _ => ty.quick(v),
        }
    }

    /// Whether `v` is an object of the class `memo` accepted last (`quick`
    /// is true for it), with nothing learned on a miss.
    #[inline(always)]
    pub(crate) fn hit(memo: Option<&ClassMemo>, v: &Value) -> bool {
        match (v.as_object(), memo) {
            (Some(o), Some(m)) => m.addr.get() == Rc::as_ptr(&o.class) as usize,
            _ => false,
        }
    }

    #[inline(never)]
    fn learn(&self, ty: &p8_runtime::types::TypeDecl, o: &Rc<Object>) -> bool {
        if !ty.quick_object(o) {
            return false;
        }
        self.addr.set(Rc::as_ptr(&o.class) as usize);
        self.keep.set(Rc::downgrade(&o.class));
        true
    }
}

impl Closure {
    /// A closure of `code` for this request, its constants the isolate's
    /// (made once: `Isolate::thaw`).
    pub(crate) fn new(code: Arc<Function>, isolate: &crate::Isolate) -> Rc<Closure> {
        let program = !code.eval;
        Closure::with_consts(code, |c| isolate.thaw(c, program))
    }

    fn with_consts(code: Arc<Function>, thaw: impl Fn(&p8_runtime::frozen::Frozen) -> Value) -> Rc<Closure> {
        let consts = code.consts.iter().map(&thaw).collect();
        let sites = code.sites.iter().map(|_| Cell::new(None)).collect();
        let props = code.consts.iter().map(|_| Cell::new(PropSite::default())).collect();
        let methods = code.sites.iter().map(|_| MethodSlot::default()).collect();
        let news = code.classes.iter().map(|_| RefCell::new(std::rc::Weak::new())).collect();
        let class_refs = code.classes.iter().map(|_| RefCell::new(std::rc::Weak::new())).collect();
        let defaults = if code.params.iter().any(|p| p.default.is_some()) {
            code.params
                .iter()
                .map(|p| {
                    let v = p.default.as_ref().map(&thaw)?;
                    // An int default of a `float` parameter is a float (the
                    // one conversion PHP makes of a default).
                    let float = p.ty.as_ref().is_some_and(|t| t.mask & p8_runtime::types::T_FLOAT != 0 && t.mask & p8_runtime::types::T_INT == 0);
                    Some(match v.as_int() {
                        Some(i) if float => Value::float(i as f64),
                        _ => v,
                    })
                })
                .collect()
        } else {
            Box::default()
        };
        let names_class = |t: &Option<p8_runtime::types::TypeDecl>| t.as_ref().is_some_and(|t| !t.lower.is_empty());
        let type_memo = if code.params.iter().any(|p| names_class(&p.ty)) || names_class(&code.ret_type) {
            (0..=code.params.len()).map(|_| ClassMemo::default()).collect()
        } else {
            Box::default()
        };
        let arg_tags = if code.params.len() > crate::fast::WINDOW || code.params.iter().any(|p| p.variadic && p.ty.is_some()) {
            None
        } else if code.params.iter().any(|p| p.ty.is_some()) {
            Some(code.params.iter().map(|p| p.ty.as_ref().map_or(u16::MAX, |t| t.plain_tags() | Value::tags_of(Kind::Undef))).collect())
        } else {
            Some(Box::default())
        };
        let ret_tags = match &code.ret_type {
            _ if code.is_generator => 0,
            Some(t) => t.plain_tags(),
            None => u16::MAX,
        };
        let class_consts = code.consts.iter().map(|_| RefCell::default()).collect();
        let statics = code.consts.iter().map(|_| RefCell::default()).collect();
        let shape = Shape::of(&code);
        Rc::new(Closure { code, consts, sites, props, methods, index: Cell::new(u32::MAX), news, class_refs, defaults, type_memo, arg_tags, ret_tags, class_consts, statics, globals: OnceCell::new(), shape, dirty: Cell::new(0) })
    }

    #[inline(always)]
    pub(crate) fn mark_dirty(&self, bit: u8) {
        self.dirty.set(self.dirty.get() | bit);
    }

    /// Reset all request-scoped caches populated during the request, keeping
    /// every backing slice allocation intact for the next request. Returns
    /// `false` if any `RefCell` is currently borrowed (defensive unwind guard).
    pub(crate) fn clear_request_caches(&self) -> bool {
        let dirty = self.dirty.replace(0);
        if dirty == 0 {
            return true;
        }
        if dirty & DIRTY_SITES != 0 {
            for s in &self.sites {
                s.set(None);
            }
        }
        if dirty & DIRTY_EPHEMERAL_PROPS != 0 {
            for p in &self.props {
                p.set(PropSite::default());
            }
        }
        if dirty & DIRTY_METHOD_SITES != 0 {
            for m in &self.methods {
                let Ok(mut slot) = m.try_borrow_mut() else { return false };
                if slot.is_some() {
                    *slot = None;
                }
            }
        }
        if dirty & DIRTY_NEWS != 0 {
            for n in &self.news {
                let Ok(mut slot) = n.try_borrow_mut() else { return false };
                *slot = std::rc::Weak::new();
            }
        }
        if dirty & DIRTY_CLASS_REFS != 0 {
            for c in &self.class_refs {
                let Ok(mut slot) = c.try_borrow_mut() else { return false };
                *slot = std::rc::Weak::new();
            }
        }
        if dirty & DIRTY_CLASS_CONSTS != 0 {
            for c in &self.class_consts {
                let Ok(mut slot) = c.try_borrow_mut() else { return false };
                if slot.key != 0 {
                    *slot = ConstSite::default();
                }
            }
        }
        if dirty & DIRTY_STATICS != 0 {
            for s in &self.statics {
                let Ok(mut slot) = s.try_borrow_mut() else { return false };
                if slot.key != 0 {
                    *slot = StaticSite::default();
                }
            }
        }
        if dirty & DIRTY_GLOBALS != 0
            && let Some(g) = self.globals.get()
        {
            for s in g {
                s.set(GlobalSite::default());
            }
        }
        true
    }

    /// The stand-in for a declared function or method whose closure has not
    /// been made yet (one per isolate, shared by every such slot): empty
    /// code, never run. A slot holds it until the function is first
    /// resolved (`Context::closure_at`).
    pub(crate) fn unbuilt(registry: &Registry) -> Rc<Closure> {
        let code = Function {
            name: p8_runtime::frozen::Text::from(""),
            sym: registry.symbols().intern(b""),
            ret_type: None,
            strict: false,
            classes: Vec::new(),
            class: None,
            is_static: false,
            params: Vec::new(),
            returns_ref: false,
            code: Vec::new(),
            insns: Vec::new(),
            lines: Vec::new(),
            consts: Vec::new(),
            ncv: 0,
            nregs: 0,
            frees_temps: true,
            cv_names: Vec::new(),
            sites: Vec::new(),
            file: Arc::from(""),
            required: 0,
            line: 0,
            handlers: Vec::new(),
            decls: Vec::new(),
            is_generator: false,
            eval: false,
            own_location: false,
            statics: 0,
            lambdas: Vec::new(),
            bound: Vec::new(),
            silences: Vec::new(),
            arg_vars: Vec::new(),
            meta: Default::default(),
            partials: Vec::new(),
            compile_diags: Vec::new(),
            native: None,
        };
        Closure::with_consts(Arc::new(code), |c| c.to_value())
    }
}

/// The context's tables of declared code (`Context::codes`,
/// `Context::closures`): a table that only grows. A call site keeps an
/// index into one (`Callee::User`, `UserMethod::code`), so nothing may
/// remove, move or replace the entry an index names, and this type has no
/// way to: it reads as a slice (no `DerefMut`), and its vector is private
/// to this module, so the two methods here are every write there is.
mod grow {
    use std::rc::Rc;

    pub(crate) struct GrowOnly<T>(Vec<T>);

    impl<T> Default for GrowOnly<T> {
        fn default() -> Self {
            GrowOnly(Vec::new())
        }
    }

    impl<T> GrowOnly<T> {
        /// A new table of `n` entries, each `entry`.
        pub(crate) fn filled(n: usize, entry: &T) -> Self
        where
            T: Clone,
        {
            GrowOnly(vec![entry.clone(); n])
        }

        /// One more entry, at the end.
        #[inline]
        pub(crate) fn push(&mut self, entry: T) {
            self.0.push(entry);
        }

        /// Clear the whole table between `Kept` epochs (`Kept::clear`).
        pub(crate) fn clear(&mut self) {
            self.0.clear();
        }
    }

    impl<T> GrowOnly<Rc<T>> {
        /// The entry at `i`, made first (`make`) if it is still `stand_in`,
        /// what an entry not made yet is pushed as: the one replacement
        /// there is, once per entry. A made entry stays what it is.
        /// Also reports whether `stand_in` was just replaced.
        #[inline]
        pub(crate) fn made_at(&mut self, i: usize, stand_in: &Rc<T>, make: impl FnOnce() -> Rc<T>) -> (&Rc<T>, bool) {
            let slot = &mut self.0[i];
            if Rc::ptr_eq(slot, stand_in) {
                *slot = make();
                (slot, true)
            } else {
                (slot, false)
            }
        }

        /// Between requests only: replace an `eval()` closure slot back with
        /// `stand_in` so heavy eval tables are not retained across requests.
        pub(crate) fn reset_to(&mut self, i: usize, stand_in: &Rc<T>) {
            if let Some(slot) = self.0.get_mut(i) {
                *slot = Rc::clone(stand_in);
            }
        }
    }

    impl<T> std::ops::Deref for GrowOnly<T> {
        type Target = [T];

        #[inline(always)]
        fn deref(&self) -> &[T] {
            &self.0
        }
    }
}
pub(crate) use grow::GrowOnly;

impl Context<'_> {
    /// Register a declared function's or method's code: its closure is
    /// made when it is first resolved, not now (most of a large
    /// application's functions are never called in a request). Returns
    /// its index in `closures` (and `codes`).
    /// Code the isolate kept from an earlier request has its index still.
    pub(crate) fn add_code(&mut self, func: Arc<Function>) -> u32 {
        let (index, new) = self.isolate.kept.add_code(func);
        if new {
            self.closures.push(Rc::clone(&self.isolate.unbuilt));
        }
        index
    }

    /// The compiled code at each index of `closures`, made or not.
    #[inline(always)]
    pub(crate) fn codes(&self) -> &[Arc<Function>] {
        self.isolate.kept.codes()
    }

    /// The code at `i` again, under an index of its own: what is kept by the
    /// code's address (its `static` variables) is the copy's own.
    pub(crate) fn copy_code(&mut self, i: u32) -> u32 {
        let from = self.written_at(i);
        let copy = self.add_code(Arc::new(Function::clone(&self.codes()[i as usize])));
        self.isolate.kept.copies.insert(copy, from);
        copy
    }

    /// The index code at `i` was first registered at (`copy_code`).
    pub(crate) fn written_at(&self, i: u32) -> u32 {
        self.isolate.kept.copies.get(&i).copied().unwrap_or(i)
    }

    /// The closure at `i`, made now if this is its first use. Every way
    /// code is reached for running (a call site's resolution, a method's
    /// frame, a callable) goes through here, so `fast` only ever finds
    /// made ones at the indices its call sites cached.
    pub(crate) fn closure_at(&mut self, i: u32) -> Rc<Closure> {
        let isolate = &*self.isolate;
        let (made, fresh) = self.closures.made_at(i as usize, &isolate.unbuilt, || {
            let made = Closure::new(Arc::clone(&isolate.kept.codes()[i as usize]), isolate);
            made.index.set(i);
            made
        });
        let made = Rc::clone(made);
        if fresh && self.isolate.kept.keep {
            self.isolate.kept.record_materialized(i);
        }
        made
    }
}

/// A property read's cache entry: objects of `class` (its address), read
/// from code in `scope` (0: any, for a public property), keep it at `slot`.
/// What it skips on a hit is the name lookup and the visibility check, as
/// PHP's does (zend_fetch_property_address / FETCH_OBJ_R's CACHED_PTR).
#[derive(Clone, Copy)]
pub(crate) struct PropSite {
    pub(crate) class: usize,
    pub(crate) scope: usize,
    /// `class` when a write the entry answers is a plain store, whatever
    /// the slot holds (`prop_entry`): the property is untyped, not
    /// readonly, with no set visibility, in a class without __set and its
    /// kin; else 0, no class's address. All of that is the class's, as
    /// the slot is, so the loop's write compares this with the object's
    /// class and asks nothing of the property (`assign_prop`).
    pub(crate) plain_write: usize,
    /// The slot (low 32 bits); then, for a write the entry answers that is
    /// no plain store, the tags (`Value::tag_bit`) of the values the
    /// property's type takes as they are (its `plain_tags`; every tag for
    /// an untyped one: `tags`), and what the write needs of the slot's
    /// state (`write`). One word: the loop reads it whole for the slot, and
    /// the rest costs nothing there until a write is a typed one.
    pub(crate) word: u64,
}

/// An entry that answers for no class (no class is at address 0). Its
/// `write` is 3, None as 0 is: an entry of all zero bytes made every
/// closure's entries with a memset, which cost more than the stores.
impl Default for PropSite {
    fn default() -> PropSite {
        PropSite { class: 0, scope: 0, plain_write: 0, word: 3 << 48 }
    }
}

impl PropSite {
    pub(crate) fn new(class: usize, scope: usize, slot: usize, plain_write: usize, tags: u16, write: Option<Plain>) -> PropSite {
        let write = match write {
            None => 0,
            Some(Plain::Any) => 1,
            Some(Plain::Unset) => 2,
        };
        PropSite { class, scope, plain_write, word: slot as u32 as u64 | u64::from(tags) << 32 | write << 48 }
    }

    /// The property's slot in the object.
    #[inline(always)]
    pub(crate) fn slot(self) -> usize {
        self.word as u32 as usize
    }

    /// The tags of the values a write stores with no test past its tag
    /// and the slot's state (`typed_write`).
    #[inline(always)]
    pub(crate) fn tags(self) -> u16 {
        (self.word >> 32) as u16
    }

    /// What a write that is no plain store needs of the slot's state
    /// (`slot_writable`), when the property's readonly state and set
    /// visibility let code in the entry's scope write it
    /// (`guarded_write`'s answer, made once); None: they do not, or the
    /// entry may not say (the full write's).
    #[inline(always)]
    pub(crate) fn write(self) -> Option<Plain> {
        match self.word >> 48 {
            1 => Some(Plain::Any),
            2 => Some(Plain::Unset),
            _ => None,
        }
    }
}

/// A method call's cache entry: on an object of `class` (its address),
/// from code in `scope`, the call runs this code with this declaring class.
/// Held weakly, so the cache keeps no function or class alive (a method
/// calling itself would otherwise hold its own code).
pub(crate) struct MethodSite {
    pub(crate) class: usize,
    pub(crate) scope: usize,
    pub(crate) code: MethodCode,
    pub(crate) declaring: std::rc::Weak<Class>,
    pub(crate) is_static: bool,
}

/// What `$o->m()` at one site found last when that was a PHP method called
/// on an object: plain numbers, read by the loop's arms (`InitMethod`,
/// which hands the answer on as the callee's word, and `MethodCallNow`)
/// with no borrow and nothing to upgrade, as a function call site keeps
/// its callee's index (`Callee::User`).
///
/// What makes a kept record safe to use with nothing but two compares:
///
/// - The classes are kept as their numbers (`ClassId`), never as
///   addresses: a number is never given twice, so a record can only match
///   the very class object it was made for, and that object is then alive
///   (the receiver holds it). A class made later where a freed one was
///   does not match.
/// - An answer for one class and scope never changes: a class's methods
///   are fixed once it is linked.
/// - `code` is an index in the running context's `closures`. A class with
///   PHP methods is linked in one context (its `Method::func` are indices
///   in that context's table, as `method_frame` uses them), so matching
///   the class is being in that context; and the table only grows: its
///   type (`GrowOnly`) can push an entry (`add_code`) and replace the
///   not-yet-made stand-in once (`closure_at`), nothing else, so nothing
///   removes or moves an entry. A record is only made of a made entry
///   (`remember_user_method`).
///
/// So an entry is only ever replaced, never cleared.
///
/// A static-syntax call's site (`C::m()`, `self::m()`, `parent::m()`,
/// `static::m()`) keeps the same record of the PHP method it ran last
/// (`for_static`, read by `is_static_for`): `class` is then the number of
/// the class the site names, marked (`STATIC_SYNTAX`), and `up` counts
/// from that class. The mark is what keeps the two kinds apart where a
/// function has so many sites that two calls share one (`own_site`): no
/// class has a marked number, so `is_for` never takes a static-syntax
/// call's record for an object's, nor `is_static_for` an object's for its
/// own. The same three points hold for it: the named class is alive when
/// the record matches (the site's reader holds it, or a frame does).
#[derive(Clone, Copy, Default)]
pub(crate) struct UserMethod {
    /// The receiver's class (its number; 0: nothing remembered) and the
    /// calling code's class (its number; 0 outside one).
    class: u64,
    scope: u64,
    /// The callee's word (`p8_bytecode::callee`): what InitMethod leaves
    /// beside the receiver for the sends and the call, made once, when the
    /// record is. It says which arguments go by reference (a bit each for
    /// the first `REF_BITS`; REST_REF for the ones after a by-reference
    /// variadic parameter, however many; ASK when the method declares more
    /// parameters than bits, and a send past them asks the code), and
    /// `code` and `up` again (FAST when `up` fits the word). A record made
    /// by `unentered` has only this: a method the loop does not enter (a
    /// builtin one, `__call`, a static method called on an object), whose
    /// word says so (no FAST) and carries what its sends need.
    pub(crate) word: i64,
    /// The method's code: its index in the context's `closures`.
    pub(crate) code: u32,
    /// The class that declares the method: this many parents up from the
    /// receiver's class (0: that class itself).
    pub(crate) up: u16,
    /// In a static-syntax call's record: the method is static (its frame
    /// has no `$this`). An instance method's frame takes the caller's.
    pub(crate) is_static: bool,
}

/// The by-reference part of a callee's word for a method whose parameter
/// `n` is by reference when `by_ref(n)`, of `params` declared parameters,
/// the last a by-reference variadic one when `rest`.
fn word_refs(params: usize, rest: bool, by_ref: impl Fn(usize) -> bool) -> i64 {
    use p8_bytecode::callee::{ASK, REF_BITS, REF_SHIFT, REST_REF};
    let bits = (0..REF_BITS as usize).filter(|&n| by_ref(n)).fold(0i64, |m, n| m | 1 << (REF_SHIFT as usize + n));
    bits | if rest { REST_REF } else { 0 } | if params > REF_BITS as usize { ASK } else { 0 }
}

impl UserMethod {
    /// The mark of a static-syntax call's record, in `class`: a bit no
    /// class's number has (`ClassId` counts up from 1).
    const STATIC_SYNTAX: u64 = 1 << 63;

    /// The record of `code` (at `index` in `closures`) as the method of
    /// `class` called from `scope`, declared `up` parents up; None when it
    /// does not fit (deeper than `up` holds).
    fn new(class: &Class, scope: Option<&Rc<Class>>, index: u32, up: usize, code: &Function) -> Option<UserMethod> {
        let rest_by_ref = code.params.last().is_some_and(|p| p.variadic && p.by_ref);
        let up = u16::try_from(up).ok()?;
        // FAST: the loop's call may push the frame from the word (a record
        // is only made of a PHP method run on the receiver as `$this`),
        // when the word has room for `up`; the argument count is the
        // call's to test.
        let enter = if u32::from(up) <= callee::UP_MAX { callee::FAST | i64::from(up) << callee::UP_SHIFT } else { 0 };
        let word = word_refs(code.params.len(), rest_by_ref, |n| code.param_by_ref(n)) | callee::USER | enter | i64::from(index);
        Some(UserMethod { class: class.id.get(), scope: scope.map_or(0, |c| c.id.get()), word, code: index, up, is_static: false })
    }

    /// The record of `code` as the method a static-syntax call on `target`
    /// from `scope` runs (the rest as `new`), static or not.
    fn for_static(target: &Class, scope: Option<&Rc<Class>>, index: u32, up: usize, code: &Function, is_static: bool) -> Option<UserMethod> {
        let of_class = Self::new(target, scope, index, up, code)?;
        Some(UserMethod { class: of_class.class | Self::STATIC_SYNTAX, is_static, ..of_class })
    }

    /// The record of a method found on an object of `class` from `scope`
    /// that the loop does not enter: only its word (never FAST), for
    /// InitMethod to hand on. `code` names nothing.
    fn unentered(class: &Class, scope: Option<&Rc<Class>>, word: i64) -> UserMethod {
        debug_assert!(word & callee::FAST == 0);
        UserMethod { class: class.id.get(), scope: scope.map_or(0, |c| c.id.get()), code: u32::MAX, word, ..UserMethod::default() }
    }

    /// Whether this is the record of a static-syntax call on `target` from
    /// code of `scope`.
    #[inline(always)]
    pub(crate) fn is_static_for(self, target: &Class, scope: Option<&Rc<Class>>) -> bool {
        self.class == target.id.get() | Self::STATIC_SYNTAX && self.scope == scope.map_or(0, |c| c.id.get())
    }

    /// Whether this is the record of a call on an object of `class` from
    /// code of `scope`.
    #[inline(always)]
    pub(crate) fn is_for(self, class: &Class, scope: Option<&Rc<Class>>) -> bool {
        self.class == class.id.get() && self.scope == scope.map_or(0, |c| c.id.get())
    }

    /// Whether argument `n` goes by reference, as the record's word tells
    /// a send (`callee::by_ref`); None: past the word's bits of a method
    /// with more parameters than bits, where a send asks the code.
    #[cfg(test)]
    fn by_ref(self, n: usize) -> Option<bool> {
        callee::by_ref(self.word, n)
    }
}

/// A method call site's cache: `user` for the loop's arms, and the full
/// entry (any method, native ones and static-syntax calls too) for
/// everything else, which this dereferences to.
///
/// The full entry first, in this order (`repr(C)`): the slot's address is
/// the full entry's, so a reader of it (a static-syntax call's
/// `cached_static`) adds nothing to reach it; the loop's arms read
/// `user` at a fixed offset either way.
#[derive(Default)]
#[repr(C)]
pub(crate) struct MethodSlot {
    site: RefCell<Option<MethodSite>>,
    pub(crate) user: Cell<UserMethod>,
}

impl std::ops::Deref for MethodSlot {
    type Target = RefCell<Option<MethodSite>>;

    #[inline(always)]
    fn deref(&self) -> &RefCell<Option<MethodSite>> {
        &self.site
    }
}

pub(crate) enum MethodCode {
    User(std::rc::Weak<Closure>),
    /// A builtin class's method, its name, and which of its first 64
    /// parameters its stub signature takes by reference (bit n: parameter
    /// n; looked up once, the first time a send asks: most calls never
    /// do, and a site that misses remembers its method again each time).
    Native(p8_runtime::object::Native, PhpStr, Cell<Option<u64>>),
}

/// The parameters (bit n: parameter n, the first 64) that builtin method
/// `name` declared by `declaring` takes by reference, from its stub
/// signature (as `method_takes_ref` finds it).
fn native_refs(declaring: &Class, name: &PhpStr) -> u64 {
    let stub = format!("{}::{}", String::from_utf8_lossy(declaring.name.as_bytes()), String::from_utf8_lossy(name.as_bytes()));
    p8_runtime::stubs::lookup(stub.as_bytes()).map_or(0, |s| s.params.iter().take(64).enumerate().filter(|(_, p)| p.by_ref).fold(0, |m, (i, _)| m | 1 << i))
}

/// The callee's word of builtin method `name` declared by `declaring`:
/// what its stub signature takes by reference.
fn native_word(declaring: &Class, name: &PhpStr) -> i64 {
    let stub = format!("{}::{}", String::from_utf8_lossy(declaring.name.as_bytes()), String::from_utf8_lossy(name.as_bytes()));
    // (No builtin method has a parameter past the word's bits to ask about.)
    p8_runtime::stubs::lookup(stub.as_bytes()).map_or(0, |s| word_refs(0, false, |n| s.params.get(n).is_some_and(|p| p.by_ref)))
}

/// A property read the cache answers: the same class, a scope that may
/// see it, an object not lazy, and a value there (an unset one takes the
/// full path: its warning, __get). Inline: the loop's property reads are
/// its most frequent instructions after moves and jumps, and a call
/// returned the value through memory. (An empty entry's class is 0, no
/// class's address: the class compare alone turns it away.)
///
/// `scope` gives the running code's class and is asked only for an entry
/// that names a scope (a public property's names none): handed over as a
/// value, the frame's class was loaded and compared for every read, the
/// public ones too. The slot's value is taken out and put back here, with no function
/// between (`Slot::peek` with one: the loop kept it out of line in the
/// register form's arm, a call per read with the value spilled around
/// it), and the plain test comes first: a plain value is two words
/// copied, and neither unset nor a reference is asked of anything else
/// before it. A value holding memory moves to a local of its own
/// (`held`), so only that one needs an address: the plain one stays in
/// registers.
#[inline(always)]
pub(crate) fn cached_prop<'a>(site: PropSite, o: &Rc<p8_runtime::object::Object>, scope: impl FnOnce() -> Option<&'a Rc<Class>>) -> Option<Value> {
    if site.class != Rc::as_ptr(&o.class) as usize || o.lazy.get() != 0 {
        return None;
    }
    if site.scope != 0 {
        match scope() {
            Some(c) if Rc::as_ptr(c) as usize == site.scope => {}
            _ => return None,
        }
    }
    let cell = o.slot_at(site.slot())?;
    let v = cell.replace(Value::UNDEF);
    if v.is_plain() {
        if v.is_undef() {
            // (Unset: the cell holds what it held.)
            return None;
        }
        let copy = v.clone();
        p8_runtime::object::put_slot(cell, v);
        Some(copy)
    } else {
        let held = v;
        let copy = match held.as_reference() {
            Some(r) => ref_copy(r),
            None => held.clone(),
        };
        p8_runtime::object::put_slot(cell, held);
        Some(copy)
    }
}

/// What `cached_pair` read.
pub(crate) enum Pair {
    /// The second property's value.
    Both(Value),
    /// The first property's, whose object the second's entry does not
    /// answer for (or it is no object).
    First(Value),
}

/// `$o->a->b` by the two names' entries: `cached_prop` for the first, and
/// for the second on the object found, which is looked at in its slot, not
/// copied out. (That slot is empty meanwhile, so an object that is its own
/// property, `$o->self->self`, is not found there: `First`.) A lazy `$o` is
/// left to the full path, as `cached_prop` leaves one: its slots may hold
/// values all the same (what a proxy's factory wrote before it threw), and
/// a read must run its initializer again.
#[inline(always)]
pub(crate) fn cached_pair<'a>(first: PropSite, then: PropSite, o: &Rc<p8_runtime::object::Object>, scope: impl Fn() -> Option<&'a Rc<Class>>) -> Option<Pair> {
    if first.class != Rc::as_ptr(&o.class) as usize || o.lazy.get() != 0 {
        return None;
    }
    if first.scope != 0 {
        match scope() {
            Some(c) if Rc::as_ptr(c) as usize == first.scope => {}
            _ => return None,
        }
    }
    let cell = o.slot_at(first.slot())?;
    let held = cell.replace(Value::UNDEF);
    if held.is_undef() {
        return None;
    }
    let found = match held.as_object().and_then(|inner| cached_prop(then, inner, &scope)) {
        Some(v) => Pair::Both(v),
        None => Pair::First(match held.as_reference() {
            Some(r) => ref_copy(r),
            None => held.clone(),
        }),
    };
    p8_runtime::object::put_slot(cell, held);
    Some(found)
}

/// A copy of the value a property's reference holds (`cached_prop`'s rare
/// case, out of line: the borrow's checks stay out of every arm).
#[inline(never)]
fn ref_copy(cell: &RefCell<Value>) -> Value {
    cell.borrow().clone()
}

/// The cache entry for property `name` of `o`'s class at `slot` (`prop`,
/// found visible from code in `scope`, its address): none for a hooked
/// one. Any scope may use a public property's entry, unless a parent's
/// private one of the same name is there too (which one a scope sees then
/// depends on it). `remember_prop` and the loop's refill share it.
pub(crate) fn prop_entry(o: &p8_runtime::object::Object, name: &[u8], slot: usize, prop: &p8_runtime::object::Property, scope: usize) -> Option<PropSite> {
    if prop.hooks != 0 {
        return None;
    }
    let shared = o.class.slots.get(name).is_some_and(|slots| slots.len() == 1);
    // (A readonly or set-visibility property's entry is its scope's alone:
    // whether a write is allowed depends on the scope, `write`.)
    let guarded = prop.readonly || prop.set_visibility.is_some();
    let scope = if prop.visibility == p8_runtime::object::Visibility::Public && shared && !guarded { 0 } else { scope };
    let class = Rc::as_ptr(&o.class) as usize;
    let plain = !guarded && prop.ty_decl.is_none() && o.class.flags & p8_runtime::object::CLASS_MAGIC_PROPS == 0;
    if plain {
        // (A plain store's entry: its write never asks `tags` or `write`.)
        return Some(PropSite::new(class, scope, slot, class, 0, None));
    }
    let write = if !guarded {
        Some(Plain::Any)
    } else if declared_in(o, prop, scope) {
        // (`guarded_write` from the declaring class: the scope is it.)
        Some(if prop.readonly { Plain::Unset } else { Plain::Any })
    } else {
        None
    };
    let tags = prop.ty_decl.as_ref().map_or(u16::MAX, |t| t.plain_tags());
    Some(PropSite::new(class, scope, slot, 0, tags, write))
}

/// Whether the class at address `scope` is the one declaring `prop` in
/// `o`'s chain (`guarded_write`'s test, by the class's name there: one
/// class has a name in a request).
fn declared_in(o: &p8_runtime::object::Object, prop: &p8_runtime::object::Property, scope: usize) -> bool {
    let mut c = Some(&o.class);
    while let Some(k) = c {
        if k.lower == prop.declaring {
            return Rc::as_ptr(k) as usize == scope;
        }
        c = k.parent.as_ref();
    }
    false
}

/// The declared slot of property `name` of `o` that code in `scope` sees
/// (`prop_slot`'s lookup and visibility test, the declaring class found
/// in the object's chain), from the class alone: None when it cannot say
/// (no such declared property, one this scope may not see: the full path,
/// with its error or magic).
pub(crate) fn visible_slot<'o>(o: &'o p8_runtime::object::Object, name: &[u8], scope: Option<&Rc<Class>>) -> Option<(usize, &'o p8_runtime::object::Property)> {
    let slot = o.class.slot(name, scope.map(|s| s.lower.as_slice()))?;
    let prop = &o.class.properties[slot];
    let mut c = Some(&o.class);
    let declaring = loop {
        let k = c?;
        if k.lower == prop.declaring {
            break k;
        }
        c = k.parent.as_ref();
    };
    p8_runtime::object::visible(prop.visibility, declaring, scope.map(|s| &**s)).then_some((slot, prop))
}

/// The entry a property access with the name in a register (`$o->$name`)
/// would have, made for this access alone (`visible_slot`, `prop_entry`):
/// the loop's dynamic-name arms read and write through it as the cached
/// ones do. None when the class alone cannot say.
#[inline(never)]
pub(crate) fn dyn_entry(o: &p8_runtime::object::Object, name: &Value, scope: Option<&Rc<Class>>) -> Option<PropSite> {
    let name = name.as_str()?;
    let (slot, prop) = visible_slot(o, name.as_bytes(), scope)?;
    prop_entry(o, name.as_bytes(), slot, prop, scope.map_or(0, |c| Rc::as_ptr(c) as usize))
}

/// A read of property `name` that is no declared one of `o`'s class: the
/// object's dynamic property of that name (a stdClass's, one added at run
/// time), when the class has no __get and its kin and the object is not
/// lazy. None for the rest (unset: the warning; magic: the full path).
#[cold]
#[inline(never)]
pub(crate) fn dynamic_prop(o: &p8_runtime::object::Object, name: &Value) -> Option<Value> {
    if o.class.flags & p8_runtime::object::CLASS_MAGIC_PROPS != 0 || o.lazy.get() != 0 {
        return None;
    }
    let name = name.as_str()?;
    if o.class.properties.iter().any(|p| p.name.as_bytes() == name.as_bytes()) {
        return None;
    }
    let v = o.dynamic().get_str(name)?.deref();
    (!v.is_undef()).then_some(v)
}

/// Store `entry` into `site` on `clo`, recording `DIRTY_EPHEMERAL_PROPS` if
/// either the receiver class or a nonzero scope class is not epoch-kept
/// (`CLASS_KEPT`) so request-end cleanup sweeps `clo.props` before those
/// class addresses can be freed and reused.
#[inline]
fn store_prop(clo: &Closure, site: &Cell<PropSite>, o: &p8_runtime::object::Object, scope: Option<&Rc<Class>>, entry: PropSite) {
    let kept_receiver = o.class.flags & p8_runtime::object::CLASS_KEPT != 0;
    let kept_scope = entry.scope == 0 || scope.is_some_and(|s| s.flags & p8_runtime::object::CLASS_KEPT != 0);
    if !(kept_receiver && kept_scope) {
        clo.mark_dirty(DIRTY_EPHEMERAL_PROPS);
    }
    site.set(entry);
}

/// `refill_prop` when the entry does not answer for `o`'s class and this
/// scope, for the hand arms that go on to their own path test.
#[inline(always)]
pub(crate) fn refill_if_missed(clo: &Closure, site: &Cell<PropSite>, o: &p8_runtime::object::Object, name: &Value, scope: Option<&Rc<Class>>) {
    let e = site.get();
    if e.class != Rc::as_ptr(&o.class) as usize || (e.scope != 0 && e.scope != scope.map_or(0, |c| Rc::as_ptr(c) as usize)) {
        let _ = refill_prop(clo, site, o, name, scope);
    }
}

/// A property access's cache entry `site` that does not answer for `o`'s
/// class or this scope (a method of a base class running on objects of
/// several subclasses): filled again for this class, from the class
/// alone (`prop_slot`'s lookup and visibility test, the declaring class
/// found in the object's chain), as the full path would fill it. False
/// when the entry answers already (the miss is something else: an unset
/// slot, a lazy object), or when the class alone cannot say (no such
/// declared property, a property this scope may not see: the full path,
/// with its error or magic).
#[cold]
#[inline(never)]
pub(crate) fn refill_prop(clo: &Closure, site: &Cell<PropSite>, o: &p8_runtime::object::Object, name: &Value, scope: Option<&Rc<Class>>) -> bool {
    let scope_addr = scope.map_or(0, |c| Rc::as_ptr(c) as usize);
    let e = site.get();
    if e.class == Rc::as_ptr(&o.class) as usize && (e.scope == 0 || e.scope == scope_addr) {
        return false;
    }
    let Some(name) = name.as_str() else { return false };
    let name = name.as_bytes();
    let Some((slot, prop)) = visible_slot(o, name, scope) else { return false };
    match prop_entry(o, name, slot, prop, scope_addr) {
        Some(entry) => {
            store_prop(clo, site, o, scope, entry);
            true
        }
        None => false,
    }
}

/// The declared slot a property write the cache answers goes to: as for
/// a read; an unset slot only in a class without __set and its kin (writing
/// one there may be theirs).
#[inline]
pub(crate) fn cached_slot(site: PropSite, o: &Rc<p8_runtime::object::Object>, scope: usize) -> Option<usize> {
    if site.class != Rc::as_ptr(&o.class) as usize || (site.scope != 0 && site.scope != scope) || o.lazy.get() != 0 {
        return None;
    }
    let slot = site.slot();
    let unset = p8_runtime::object::Slot::peek(o.slots().get(slot)?, Value::is_undef);
    (!unset || o.class.flags & p8_runtime::object::CLASS_MAGIC_PROPS == 0).then_some(slot)
}

/// The declared slot a property write the cache answers goes to when the
/// write is a plain store (`write_cached`'s test): `cached_slot`'s
/// conditions but the slot's own state (the caller looks at the slot
/// once, to write it), a defined value that is not a reference, and a
/// property untyped or plainly of its type. A property with a set
/// visibility only from code of its declaring class (`may_set`'s first
/// test, which every set visibility passes); a readonly one the same, and
/// only for its first write (`Plain::Unset`: the caller tests the slot is
/// unset) outside any clone's re-initialization (`reinit` empty):
/// `write_slot`'s rules where they pass with nothing to report. Everything
/// else is the full write's.
#[inline(always)]
pub(crate) fn plain_slot(site: PropSite, o: &p8_runtime::object::Object, scope: (usize, Option<&Class>), v: &Value, reinit: bool) -> Option<(usize, Plain)> {
    if site.class != Rc::as_ptr(&o.class) as usize || (site.scope != 0 && site.scope != scope.0) || o.lazy.get() != 0 {
        return None;
    }
    if v.is_undef() || v.is_reference() {
        return None;
    }
    let slot = site.slot();
    Some((slot, plain_prop(o, slot, scope.1, v, reinit)?))
}

/// `plain_slot`'s tests of the property itself, for a write whose entry,
/// object and value passed the others: untyped or plainly of its type,
/// its readonly state and set visibility (`guarded_write`). (The loop's
/// write asks its entry instead: `typed_write`.)
#[inline(always)]
pub(crate) fn plain_prop(o: &p8_runtime::object::Object, slot: usize, scope: Option<&Class>, v: &Value, reinit: bool) -> Option<Plain> {
    let prop = o.class.properties.get(slot)?;
    let mut plain = Plain::Any;
    if prop.readonly || prop.set_visibility.is_some() {
        plain = guarded_write(prop, scope, reinit)?;
    }
    // (Not `is_some_and`: a build kept that a call, the arm's registers
    // spilled around it.)
    if let Some(t) = &prop.ty_decl
        && !t.quick(v)
    {
        return None;
    }
    Some(plain)
}

/// `plain_prop`'s answer from the entry (`PropSite::write`, `tags`), for
/// a write whose entry, object and value passed the others (the loop's
/// write, on an entry that is no plain store's: `assign_prop`), and
/// slot `cell`'s state for it (`slot_writable`): a property this scope
/// may write (readonly: its first write, no clone re-initialized), a
/// value of a tag its type takes whole, else plainly of its type
/// (`typed_quick`, out of line).
#[inline(always)]
pub(crate) fn typed_write(e: PropSite, o: &p8_runtime::object::Object, cell: &Cell<Value>, v: &Value, reinit: bool) -> bool {
    let Some(plain) = e.write() else { return false };
    (plain == Plain::Any || !reinit) && (v.tag_bit() & e.tags() != 0 || typed_quick(o, e.slot(), v)) && crate::vmops::slot_writable(o, cell, plain)
}

/// `typed_write`'s value of no tag its property's type takes whole (an
/// object of a named class, a bool of `true`/`false`, a value to coerce):
/// the type's `quick`.
#[inline(never)]
fn typed_quick(o: &p8_runtime::object::Object, slot: usize, v: &Value) -> bool {
    o.class.properties.get(slot).and_then(|p| p.ty_decl.as_ref()).is_some_and(|t| t.quick(v))
}

/// What a plain write to a slot needs of the slot's state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plain {
    Any,
    /// A readonly property's first write: the slot must be unset.
    Unset,
}

/// `plain_slot`'s test of a readonly or set-visibility property: written
/// from its declaring class (and a readonly one with no clone being
/// re-initialized). Out of line: the common property has neither.
#[inline(never)]
fn guarded_write(prop: &p8_runtime::object::Property, scope: Option<&Class>, reinit: bool) -> Option<Plain> {
    let scope = scope?;
    if scope.lower != prop.declaring {
        return None;
    }
    if prop.readonly {
        return (!reinit).then_some(Plain::Unset);
    }
    Some(Plain::Any)
}

impl Context<'_> {
    /// The cell of static property `C::$name` for an instruction whose
    /// name is the constant `name_reg` names: the cell that constant's
    /// cache entry (`Closure::statics`, FETCH_STATIC_PROP's) holds for this
    /// class and scope, as PHP's runtime cache slot of
    /// ASSIGN_STATIC_PROP and FETCH_STATIC_PROP_W is; else `static_cell`'s,
    /// kept there. The class is not resolved for a hit: a named class
    /// reference is its index, `static` and `self` the frame's classes.
    pub(crate) fn static_cell_at(&mut self, clo: &Closure, class: u16, name_reg: Reg, name: &Value, w: &[Value]) -> Result<Rc<RefCell<Value>>, Throw> {
        let site = const_index(name_reg).and_then(|i| clo.statics.get(i));
        if let Some(site) = site
            && let Some(frame) = self.frames.last()
        {
            let key = match clo.code.classes[class as usize] {
                p8_bytecode::ClassRef::Named(..) | p8_bytecode::ClassRef::Forward(..) => Some(class as usize + 1),
                // As `class_key` (through `class_at` and `scope`): the called
                // class, `$this`'s class in a method entered with one.
                p8_bytecode::ClassRef::Static => frame.called_class().map(|c| Rc::as_ptr(c) as usize),
                p8_bytecode::ClassRef::Scope => frame.scope.as_ref().map(|c| Rc::as_ptr(c) as usize),
                p8_bytecode::ClassRef::ParentScope | p8_bytecode::ClassRef::Dynamic(_) => None,
            };
            let s = site.borrow();
            if let Some(cell) = &s.cell
                && key == Some(s.key)
                && s.scope == self.scope_addr()
            {
                return Ok(Rc::clone(cell));
            }
        }
        let cell = self.static_cell(&clo.code, class, name, w)?;
        if let Some(site) = site
            && let Some((_, (key, keep))) = self.class_key(clo, class, w)
        {
            clo.mark_dirty(DIRTY_STATICS);
            *site.borrow_mut() = StaticSite { key, scope: self.scope_addr(), _keep: keep, cell: Some(Rc::clone(&cell)) };
        }
        Ok(cell)
    }

    /// `class_of` through the closure's cache: a named class reference
    /// is looked up by name once.
    #[inline]
    pub(crate) fn class_at(&mut self, clo: &Closure, i: u16, w: &[Value]) -> Result<Rc<Class>, Throw> {
        let named = matches!(clo.code.classes[i as usize], p8_bytecode::ClassRef::Named(..) | p8_bytecode::ClassRef::Forward(..));
        if named && let Some(c) = clo.class_refs[i as usize].borrow().upgrade() {
            return Ok(c);
        }
        let c = self.class_of(&clo.code, i, w)?;
        if named {
            clo.mark_dirty(DIRTY_CLASS_REFS);
            *clo.class_refs[i as usize].borrow_mut() = Rc::downgrade(&c);
        }
        Ok(c)
    }

    /// Whether argument `n` of the call at `site` is passed by reference,
    /// when the site's cache knows the method it calls on `class` from
    /// this scope (the call made last time): no lookup by name.
    #[inline]
    pub(crate) fn cached_takes_ref(&self, site: &RefCell<Option<MethodSite>>, class: &Rc<Class>, n: usize) -> Option<bool> {
        let site = site.borrow();
        let s = site.as_ref()?;
        if s.class != Rc::as_ptr(class) as usize || s.scope != self.scope_addr() {
            return None;
        }
        match &s.code {
            MethodCode::User(c) => Some(c.upgrade()?.code.param_by_ref(n)),
            MethodCode::Native(_, name, refs) if n < 64 => {
                let bits = match refs.get() {
                    Some(bits) => bits,
                    None => {
                        let bits = native_refs(&*s.declaring.upgrade()?, name);
                        refs.set(Some(bits));
                        bits
                    }
                };
                Some(bits & 1 << n != 0)
            }
            MethodCode::Native(..) => None,
        }
    }

    /// Whether a static-syntax call's method takes its `n`th argument by
    /// reference (`C::m($a['k'])`, StaticArgByRef): the class known without
    /// a lookup (`static_target`), the method the site's cache has for it.
    /// Out of line: an inlined copy would hold registers through the
    /// loop's other arms.
    #[inline(never)]
    pub(crate) fn static_takes_ref_out(&self, clo: &Closure, class: u16, method: usize, n: usize) -> Option<bool> {
        let target = self.static_target(clo, class)?;
        self.cached_takes_ref(&clo.methods[method], &target, n)
    }

    /// The running code's class (its address; 0 outside one): what a
    /// private or protected property's cache entry is valid for.
    #[inline]
    pub(crate) fn scope_addr(&self) -> usize {
        self.scope_class().map_or(0, |c| Rc::as_ptr(c) as usize)
    }

    /// The running code's class itself (`scope_addr` is its address), as
    /// `cached_prop` takes it.
    #[inline]
    pub(crate) fn scope_class(&self) -> Option<&Rc<Class>> {
        self.frames.last().and_then(|f| f.scope.as_ref())
    }

    /// The frame a cached method call makes: the same class from the same
    /// scope, and its code and declaring class still there.
    #[inline]
    pub(crate) fn cached_method(&self, site: &RefCell<Option<MethodSite>>, o: &Rc<p8_runtime::object::Object>) -> Option<crate::classes::MethodFrame> {
        let site = site.borrow();
        let s = site.as_ref()?;
        if s.class != Rc::as_ptr(&o.class) as usize || s.scope != self.scope_addr() {
            return None;
        }
        let declaring = s.declaring.upgrade()?;
        let func = match &s.code {
            MethodCode::User(c) => crate::classes::Code::User(c.upgrade()?),
            MethodCode::Native(n, name, _) => crate::classes::Code::Native(*n, name.clone()),
        };
        let this = (!s.is_static).then(|| Rc::clone(o));
        Some(crate::classes::MethodFrame::method(func, this, declaring, Rc::clone(&o.class)))
    }

    /// After a full method lookup: remember an ordinary call on a closure's
    /// method slot, marking the closure dirty for request-end cleanup.
    pub(crate) fn remember_clo_method(&self, clo: &Closure, method: usize, o: &Rc<p8_runtime::object::Object>, m: &crate::classes::MethodFrame) {
        clo.mark_dirty(DIRTY_METHOD_SITES);
        self.remember_method(&clo.methods[method], o, m);
    }

    /// After a full method lookup: remember an ordinary call (the object's
    /// own class's method, not __call or a forwarded inner iterator's).
    pub(crate) fn remember_method(&self, site: &RefCell<Option<MethodSite>>, o: &Rc<p8_runtime::object::Object>, m: &crate::classes::MethodFrame) {
        let own_class = m.called.as_ref().is_some_and(|c| Rc::ptr_eq(c, &o.class));
        let on_this = m.this.as_ref().is_none_or(|t| Rc::ptr_eq(t, o));
        if m.trampoline.is_some() || !own_class || !on_this || m.closure.is_some() {
            return;
        }
        let Some(declaring) = &m.scope else { return };
        let code = match &m.func {
            crate::classes::Code::User(c) => MethodCode::User(Rc::downgrade(c)),
            crate::classes::Code::Native(n, name) => MethodCode::Native(*n, name.clone(), Cell::new(None)),
        };
        *site.borrow_mut() = Some(MethodSite {
            class: Rc::as_ptr(&o.class) as usize,
            scope: self.scope_addr(),
            code,
            declaring: Rc::downgrade(declaring),
            is_static: m.this.is_none(),
        });
    }

    /// After a full method lookup on object `o`: the same answer as plain
    /// numbers for the loop's arms (`UserMethod`), when it is an ordinary
    /// call of a PHP method with `$this` (what `remember_method` keeps,
    /// less native and static methods, which the arms do not run).
    pub(crate) fn remember_user_method(&self, slot: &MethodSlot, o: &Rc<p8_runtime::object::Object>, m: &crate::classes::MethodFrame) {
        let own_class = m.called.as_ref().is_some_and(|c| Rc::ptr_eq(c, &o.class));
        let on_this = m.this.as_ref().is_some_and(|t| Rc::ptr_eq(t, o));
        if m.trampoline.is_some() || !own_class || !on_this || m.closure.is_some() {
            return;
        }
        let (Some(declaring), crate::classes::Code::User(code)) = (&m.scope, &m.func) else { return };
        // (Its index: only a declared method's closure has one, and the
        // context's closure there is this one.)
        let index = code.index.get();
        if !self.closures.get(index as usize).is_some_and(|c| Rc::ptr_eq(c, code)) {
            return;
        }
        let (mut class, mut up) = (&o.class, 0);
        while !Rc::ptr_eq(class, declaring) {
            let Some(parent) = &class.parent else { return };
            (class, up) = (parent, up + 1);
        }
        let scope = self.frames.last().and_then(|f| f.scope.as_ref());
        if let Some(user) = UserMethod::new(&o.class, scope, index, up, &code.code) {
            slot.user.set(user);
        }
    }

    /// After a full method lookup on object `o` at InitMethod: the callee's
    /// word (`p8_bytecode::callee`) of method `m`, and the site's plain
    /// record left answering for this class and scope where they decide
    /// the method. The record is `remember_user_method`'s when the method
    /// is one the loop enters (its word says FAST). For the rest (a
    /// builtin method, `__call`, a static method called on an object, a
    /// PHP method the record has no room for) the word is made here, with
    /// what the sends need of it, and kept as a record of that word alone
    /// (`UserMethod::unentered`); not kept for a call an inner iterator
    /// takes, nor a Closure's `__invoke`: those are found again each time.
    pub(crate) fn callee_word(&self, slot: &MethodSlot, o: &Rc<p8_runtime::object::Object>, m: &crate::classes::MethodFrame) -> i64 {
        let scope = self.frames.last().and_then(|f| f.scope.as_ref());
        self.remember_user_method(slot, o, m);
        let q = slot.user.get();
        if q.is_for(&o.class, scope) {
            return q.word;
        }
        // `$closure->__invoke($x)`: the builtin method hands its arguments
        // to the closure's own code, so what that takes by reference is
        // what the call sends by reference (one per Closure object, never
        // the site's to keep).
        if let crate::classes::Code::Native(_, name) = &m.func
            && name.as_bytes().eq_ignore_ascii_case(b"__invoke")
            && let Some(f) = crate::callable::closure_data(o).and_then(|d| d.func.user())
        {
            let f = &*f.code;
            return word_refs(0, f.params.last().is_some_and(|p| p.variadic && p.by_ref), |n| f.param_by_ref(n));
        }
        let own_class = m.called.as_ref().is_some_and(|c| Rc::ptr_eq(c, &o.class));
        let on_this = m.this.as_ref().is_none_or(|t| Rc::ptr_eq(t, o));
        let word = match (&m.func, &m.scope) {
            // __call takes (name, [arguments]): everything by value.
            _ if m.trampoline.is_some() => 0,
            (crate::classes::Code::User(code), _) => {
                let f = &*code.code;
                let refs = word_refs(f.params.len(), f.params.last().is_some_and(|p| p.variadic && p.by_ref), |n| f.param_by_ref(n));
                // (Its index: only a declared method's closure has one,
                // and the context's closure there is this one. With none
                // to name it by there is nothing to ask past the bits.)
                let index = code.index.get();
                if self.closures.get(index as usize).is_some_and(|c| Rc::ptr_eq(c, code)) { refs | callee::USER | i64::from(index) } else { refs & !callee::ASK }
            }
            (crate::classes::Code::Native(_, name), Some(declaring)) => native_word(declaring, name),
            (crate::classes::Code::Native(..), None) => 0,
        };
        if own_class && on_this && m.closure.is_none() {
            slot.user.set(UserMethod::unentered(&o.class, scope, word));
        }
        word
    }

    /// After `static_frame` resolved the static-syntax call at site
    /// `method` of `clo` on `target`: the same answer as plain numbers for
    /// the loop's arms (`UserMethod::for_static`), when it is a PHP method
    /// that a class in `target`'s line declares (what `remember_static`
    /// keeps, less native methods, which the arms do not run). Never for a
    /// hook's `parent::$p::get()` site: that one is `static_call_ops`'s
    /// every time.
    pub(crate) fn remember_static_user(&self, clo: &Closure, method: usize, target: &Rc<Class>, m: &crate::classes::MethodFrame) {
        let of_trait = target.flags & p8_runtime::object::CLASS_TRAIT != 0;
        if m.trampoline.is_some() || m.closure.is_some() || of_trait || clo.code.sites[method].display.as_bytes().first() == Some(&b'$') {
            return;
        }
        let (Some(declaring), crate::classes::Code::User(code)) = (&m.scope, &m.func) else { return };
        // (Its index: as `remember_user_method` takes it.)
        let index = code.index.get();
        if !self.closures.get(index as usize).is_some_and(|c| Rc::ptr_eq(c, code)) {
            return;
        }
        let (mut class, mut up) = (target, 0);
        while !Rc::ptr_eq(class, declaring) {
            let Some(parent) = &class.parent else { return };
            (class, up) = (parent, up + 1);
        }
        let scope = self.frames.last().and_then(|f| f.scope.as_ref());
        if let Some(user) = UserMethod::for_static(target, scope, index, up, &code.code, m.this.is_none()) {
            clo.methods[method].user.set(user);
        }
    }

    /// For the loop's StaticCall: the PHP method the site's record
    /// (`UserMethod::for_static`) has for class reference `class` from
    /// this scope, as the parts of the frame the call pushes
    /// (`StaticHit`), with `$this` and the called class as
    /// `static_receiver` gives them (`cached_static` answers `step` the
    /// same call as a MethodFrame, by the same function). The class is the
    /// one the site names where that is known without a lookup
    /// (`static_target`'s cases: a named one resolved before, `self`,
    /// `parent`, `static`); it is matched by its number, and only what the
    /// frame keeps is counted. None for anything else: no record, a
    /// native method, another class or scope, an instance method with no
    /// `$this` of the class's kind (the error).
    ///
    /// In the arm itself (inline): out of line, a hit paid a call's
    /// register saves and its answer through memory, about a quarter of
    /// what it cost. A named class, what most such calls name, is tested
    /// first, with no table jump on the reference's kind.
    #[inline(always)]
    pub(crate) fn static_site(&self, clo: &Closure, class: u16, method: usize) -> Option<StaticHit> {
        use p8_bytecode::ClassRef;
        let q = clo.methods[method].user.get();
        let top = self.frames.last()?;
        let kind = &clo.code.classes[class as usize];
        let target = if let ClassRef::Named(..) | ClassRef::Forward(..) = kind {
            SiteClass::Named(clo.class_refs[class as usize].borrow().upgrade()?)
        } else {
            SiteClass::There(match kind {
                ClassRef::Scope => top.scope.as_ref()?,
                ClassRef::ParentScope => top.scope.as_ref()?.parent.as_ref()?,
                ClassRef::Static => top.called_class()?,
                ClassRef::Named(..) | ClassRef::Forward(..) | ClassRef::Dynamic(_) => return None,
            })
        };
        let named = target.class();
        if !q.is_static_for(named, top.scope.as_ref()) {
            return None;
        }
        let Receiver { this, called: kept } = static_receiver(Some(top), named, kind, q.is_static)?;
        let mut declaring = named;
        for _ in 0..q.up {
            declaring = declaring.parent.as_ref()?;
        }
        let scope = Rc::clone(declaring);
        let called = match kept {
            Some(class) => Rc::clone(class),
            None => target.counted(),
        };
        Some(StaticHit { code: q.code, this: this.cloned(), scope, called })
    }

    /// The class a static-syntax site's class reference names, when it is
    /// known without a lookup (a named class resolved before, the scope,
    /// its parent, the called class); None for the rest (a class in a
    /// register, a name not resolved yet).
    #[inline]
    pub(crate) fn static_target(&self, clo: &Closure, class: u16) -> Option<Rc<p8_runtime::object::Class>> {
        Some(match &clo.code.classes[class as usize] {
            p8_bytecode::ClassRef::Named(..) | p8_bytecode::ClassRef::Forward(..) => clo.class_refs[class as usize].borrow().upgrade()?,
            p8_bytecode::ClassRef::Scope => self.scope().0?,
            p8_bytecode::ClassRef::ParentScope => self.scope().0?.parent.clone()?,
            p8_bytecode::ClassRef::Static => self.scope().1?,
            p8_bytecode::ClassRef::Dynamic(_) => return None,
        })
    }

    pub(crate) fn cached_static(&self, site: &RefCell<Option<MethodSite>>, target: &Rc<p8_runtime::object::Class>, func: &Function, class: u16) -> Option<crate::classes::MethodFrame> {
        let site = site.borrow();
        let s = site.as_ref()?;
        if s.class != Rc::as_ptr(target) as usize || s.scope != self.scope_addr() {
            return None;
        }
        let declaring = s.declaring.upgrade()?;
        let code = match &s.code {
            MethodCode::User(c) => crate::classes::Code::User(c.upgrade()?),
            MethodCode::Native(n, name, _) => crate::classes::Code::Native(*n, name.clone()),
        };
        let Receiver { this, called: kept } = static_receiver(self.frames.last(), target, &func.classes[class as usize], s.is_static)?;
        Some(crate::classes::MethodFrame::method(code, this.cloned(), declaring, Rc::clone(kept.unwrap_or(target))))
    }

    /// After `static_frame` resolved a static-syntax call: remember the
    /// method for this target class and scope (not a __call/__callStatic
    /// trampoline).
    pub(crate) fn remember_static(&self, clo: &Closure, method: usize, target: &Rc<p8_runtime::object::Class>, m: &crate::classes::MethodFrame) {
        // (A trait's own is reported on each call: trait_static_deprecated.)
        if m.trampoline.is_some() || m.closure.is_some() || target.flags & p8_runtime::object::CLASS_TRAIT != 0 {
            return;
        }
        let Some(declaring) = &m.scope else { return };
        let code = match &m.func {
            crate::classes::Code::User(c) => MethodCode::User(Rc::downgrade(c)),
            crate::classes::Code::Native(n, name) => MethodCode::Native(*n, name.clone(), Cell::new(None)),
        };
        clo.mark_dirty(DIRTY_METHOD_SITES);
        *clo.methods[method].borrow_mut() = Some(MethodSite {
            class: Rc::as_ptr(target) as usize,
            scope: self.scope_addr(),
            code,
            declaring: Rc::downgrade(declaring),
            is_static: m.this.is_none(),
        });
    }

    /// After a full property read: remember where a declared, visible,
    /// hookless property of this class is, for the next read here.
    pub(crate) fn remember_prop(&self, clo: &Closure, site: &Cell<PropSite>, o: &Rc<p8_runtime::object::Object>, name: &Value) {
        let Some(name) = name.as_str() else { return };
        let Ok(Some((slot, prop))) = self.prop_slot(o, name.as_bytes()) else { return };
        let scope = self.scope_class();
        if let Some(entry) = prop_entry(o, name.as_bytes(), slot, prop, scope.map_or(0, |c| Rc::as_ptr(c) as usize)) {
            store_prop(clo, site, o, scope, entry);
        }
    }
}

/// Whether `class` is `target` or a subclass of it, by address (the
/// common case of `is_a`, with no names compared).
#[inline]
fn extends(class: &Rc<Class>, target: &Rc<Class>) -> bool {
    let mut c = Some(class);
    while let Some(k) = c {
        if Rc::ptr_eq(k, target) {
            return true;
        }
        c = k.parent.as_ref();
    }
    false
}

/// Which `$this` and which called class the frame of a static-syntax call
/// gets (`static_frame`'s rule, for a method found before): the call is
/// made from frame `top` on class `target`, which the site names as
/// `kind`, and the method is static or not. The one place that decides it,
/// for `step`'s answer (`cached_static`) and the loop's (`static_site`).
///
/// - A static method: no `$this`. `self::`, `parent::` and `static::` (and
///   a name that stands for one of them) keep the caller's called class
///   when it is of the target's kind; else the target is the called class.
/// - An instance method: the caller's `$this` when it is of the target's
///   kind, and its class as the called class; else None (the error, which
///   `static_frame` raises).
///
#[inline]
fn static_receiver<'a>(top: Option<&'a Frame>, target: &Rc<Class>, kind: &p8_bytecode::ClassRef, is_static: bool) -> Option<Receiver<'a>> {
    use p8_bytecode::ClassRef;
    if is_static {
        if !matches!(kind, ClassRef::Forward(..) | ClassRef::Static | ClassRef::Scope | ClassRef::ParentScope) {
            return Some(Receiver { this: None, called: None });
        }
        let called = top.and_then(|f| f.called_class()).filter(|c| extends(c, target) || c.is_a(&target.lower));
        return Some(Receiver { this: None, called });
    }
    let this = top.and_then(|f| f.this.as_ref()).filter(|t| extends(&t.class, target) || t.class.is_a(&target.lower))?;
    Some(Receiver { this: Some(this), called: Some(&this.class) })
}

/// What `static_receiver` answers, borrowed from the calling frame.
struct Receiver<'a> {
    this: Option<&'a Rc<p8_runtime::object::Object>>,
    /// None where the called class is the target itself: the caller has
    /// that one in hand, to keep or to count as it needs.
    called: Option<&'a Rc<Class>>,
}

/// The frame a static-syntax call's site answers (`static_site`): what
/// the loop's StaticCall pushes, each part moved into the frame.
pub(crate) struct StaticHit {
    /// The method's code: its index in the context's `closures`
    /// (`UserMethod::code`).
    pub(crate) code: u32,
    pub(crate) this: Option<Rc<p8_runtime::object::Object>>,
    /// The class that declares the method.
    pub(crate) scope: Rc<Class>,
    pub(crate) called: Rc<Class>,
}

/// The class a static-syntax site names, where `static_site` finds it: a
/// named class counted from the site's own weak handle, or one a frame
/// holds.
enum SiteClass<'a> {
    Named(Rc<Class>),
    There(&'a Rc<Class>),
}

impl SiteClass<'_> {
    #[inline(always)]
    fn class(&self) -> &Rc<Class> {
        match self {
            SiteClass::Named(class) => class,
            SiteClass::There(class) => class,
        }
    }

    /// The class itself, for a frame to keep: the named one as it was
    /// counted, a frame's counted now.
    #[inline(always)]
    fn counted(self) -> Rc<Class> {
        match self {
            SiteClass::Named(class) => class,
            SiteClass::There(class) => Rc::clone(class),
        }
    }
}

/// What a call site or constant fetch cached for the current request
/// (`Closure::sites`). `Copy` so it lives in `Cell<Option<Site>>` and
/// resets in place at request end without reallocating or touching `Rc`.
#[derive(Clone, Copy)]
pub(crate) enum Site {
    /// A user function: its closure's index in `Context::closures`.
    User(u32),
    /// A builtin function: its index in `Registry`.
    Builtin(u32),
    /// A resolved global constant: its index in `Context::const_sites`.
    Constant(u32),
}

/// What a function lookup or call site resolved to, in one context.
#[derive(Clone, Copy)]
pub(crate) enum Callee {
    /// A user function: its closure's index in the context's table (an
    /// index, not a reference: a recursive function's call site names the
    /// function itself, and a reference would be a cycle that is never
    /// freed).
    User(u32),
    Builtin(usize),
}

#[cfg(test)]
mod tests {
    use crate::tests::{Sink, compile};
    use crate::{Isolate, Registry};
    use std::rc::Rc;
    use std::sync::Arc;

    /// The code tables' one replacement (`GrowOnly::made_at`) is of the
    /// stand-in, once: a made entry is what every later ask gets, and
    /// nothing is made in its place (a call site kept its index).
    #[test]
    fn a_made_entry_of_a_code_table_is_never_replaced() {
        let stand_in = Rc::new("not made");
        let mut table = super::GrowOnly::filled(0, &stand_in);
        table.push(Rc::clone(&stand_in));
        table.push(Rc::clone(&stand_in));
        let (first, fresh) = table.made_at(1, &stand_in, || Rc::new("made"));
        let first = Rc::clone(first);
        assert!(fresh && !Rc::ptr_eq(&first, &stand_in) && *first == "made");
        let (again, fresh) = table.made_at(1, &stand_in, || panic!("a made entry is not made again"));
        let again = Rc::clone(again);
        assert!(!fresh && Rc::ptr_eq(&first, &again), "the entry is the one made first");
        // Naming something else as the stand-in replaces nothing either.
        let other = Rc::new("other");
        let (still, fresh) = table.made_at(1, &other, || panic!("only the stand-in is replaced"));
        let still = Rc::clone(still);
        assert!(!fresh && Rc::ptr_eq(&first, &still));
        assert!(Rc::ptr_eq(&table[0], &stand_in) && table.len() == 2, "the other entry is as pushed");
    }

    /// A declared function or method gets its closure when something first
    /// runs it (a call site, a method call, a callable, recursion), never
    /// when it is declared: what is only declared keeps the shared
    /// stand-in. (function_exists, method_exists and reflection read the
    /// code, not the closure: the kit's lazy-calls covers them.)
    #[test]
    fn closures_are_made_on_first_use() {
        let registry = Arc::new(Registry::default());
        let source = "<?php
            function called($n) { return $n < 1 ? 0 : called($n - 1) + 1; }
            function never_called() { return [1, 2, 3]; }
            function by_name() { return 'by name'; }
            class A {
                public function used() { return 'used'; }
                public function unused() { return 'unused'; }
                public static function as_callable() { return 'callable'; }
            }
            $r = called(3);
            $o = new A;
            $u = $o->used();
            $f = 'by_name';
            $b = $f();
            $c = ['A', 'as_callable'];
            $s = $c();
            if ($r !== 3 || $u !== 'used' || $b !== 'by name' || $s !== 'callable') { exit(3); }";
        let program = compile(source, &registry);
        let mut isolate = Isolate::new(Arc::clone(&registry));
        let mut host = Sink;
        let mut cx = isolate.new_context(&mut host);
        for f in &program.functions {
            cx.declare(Arc::clone(f)).expect("declares");
        }
        cx.declare_classes(&program.classes);
        assert_eq!(cx.run_main(Arc::clone(&program.main)), 0);
        let made = |name: &str| {
            let i = cx.codes().iter().position(|c| c.name.as_bytes().eq_ignore_ascii_case(name.as_bytes())).unwrap_or_else(|| panic!("{name} declared"));
            !Rc::ptr_eq(&cx.closures[i], &cx.isolate.unbuilt)
        };
        for name in ["called", "by_name", "used", "as_callable"] {
            assert!(made(name), "{name} ran, so it has its closure");
        }
        for name in ["never_called", "unused"] {
            assert!(!made(name), "{name} never ran: no closure made");
        }
    }

    /// A method call site's record (`UserMethod`) keeps its class as the
    /// class's number, and a number is never given twice. One request
    /// runs a call site and ends: its class A is freed. The next request
    /// on the isolate runs the same compiled code and links another class
    /// A (where the allocator likes: often where the freed one was). The
    /// first request's record is not a record of the second's class; the
    /// second request's site made its own.
    #[test]
    fn a_method_record_misses_a_class_made_after_its_own_was_freed() {
        let registry = Arc::new(Registry::default());
        let source = "<?php
            class A { public function m(&$x) { $x++; return $x; } }
            function run($o) { $v = 0; for ($i = 0; $i < 3; $i++) { $o->m($v); } return $v; }
            if (run(new A) !== 3) { exit(3); }";
        // One request: the record run()'s site made, its class A's number,
        // and the class (held weakly).
        fn request(isolate: &mut Isolate, program: &p8_compiler::Program) -> (super::UserMethod, u64, std::rc::Weak<p8_runtime::object::Class>) {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in &program.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            cx.declare_classes(&program.classes);
            assert_eq!(cx.run_main(Arc::clone(&program.main)), 0);
            let class = Rc::clone(cx.classes.values().find(|c| c.lower == b"a").expect("A linked"));
            let run = cx.closures.iter().find(|c| c.code.name.as_bytes() == b"run").expect("run declared");
            let records: Vec<_> = run.methods.iter().map(|m| m.user.get()).filter(|r| r.class != 0).collect();
            assert_eq!(records.len(), 1, "run()'s one method call site remembered its method");
            assert!(records[0].is_for(&class, None), "the site's record is of this request's A");
            assert_eq!((records[0].by_ref(0), records[0].by_ref(1)), (Some(true), Some(false)));
            (records[0], class.id.get(), Rc::downgrade(&class))
        }
        let program = compile(source, &registry);
        let mut isolate = Isolate::new(Arc::clone(&registry));
        let request = |isolate: &mut Isolate| request(isolate, &program);
        let (first, first_id, first_class) = request(&mut isolate);
        assert!(first_class.upgrade().is_none(), "the first request's class A is freed with the request");
        let (second, second_id, _) = request(&mut isolate);
        assert_ne!(first_id, second_id, "the second request's A has a number of its own");
        assert!(second_id > first_id, "numbers only go up");
        assert_ne!(first.class, second.class, "each request's site kept its own class's number");
        // Any class made from now on: never the first record's.
        for _ in 0..64 {
            let (later, later_id, _) = request(&mut isolate);
            assert!(later_id > second_id && later.class == later_id && first.class != later_id);
        }
    }

    /// A static-syntax call site's record (`UserMethod::for_static`) keeps
    /// the class its site names as that class's number too. The first
    /// request's records are not records of the second request's classes,
    /// wherever the allocator put those; and a static-syntax call's record
    /// is never an object's method's (`is_for`), nor the other way round.
    #[test]
    fn a_static_calls_record_misses_a_class_made_after_its_own_was_freed() {
        let registry = Arc::new(Registry::default());
        let source = "<?php
            class A {
                public static function m(&$x) { $x++; return self::n($x); }
                public static function n($x) { return $x; }
                public function o() { return 1; }
            }
            function run($o) { $v = 0; for ($i = 0; $i < 3; $i++) { A::m($v); $v += $o->o() - 1; } return $v; }
            if (run(new A) !== 3) { exit(3); }";
        // One request: the records of run()'s `A::m()` and `$o->o()` sites
        // and of m()'s `self::n()` site, class A's number, and the class
        // (held weakly).
        fn request(isolate: &mut Isolate, program: &p8_compiler::Program) -> ([super::UserMethod; 3], u64, std::rc::Weak<p8_runtime::object::Class>) {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in &program.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            cx.declare_classes(&program.classes);
            assert_eq!(cx.run_main(Arc::clone(&program.main)), 0);
            let class = Rc::clone(cx.classes.values().find(|c| c.lower == b"a").expect("A linked"));
            let records = |name: &[u8]| -> Vec<super::UserMethod> {
                let code = cx.closures.iter().find(|c| c.code.name.as_bytes().eq_ignore_ascii_case(name)).expect("made");
                code.methods.iter().map(|m| m.user.get()).filter(|r| r.class != 0).collect()
            };
            let (run, m) = (records(b"run"), records(b"m"));
            assert_eq!((run.len(), m.len()), (2, 1), "each call site remembered its method");
            let (named, object, own) = (run[0], run[1], m[0]);
            // `A::m()` from no class, `self::n()` from A: static methods of A.
            assert!(named.is_static_for(&class, None) && named.is_static && named.by_ref(0) == Some(true) && named.by_ref(1) == Some(false));
            assert!(own.is_static_for(&class, Some(&class)) && own.is_static && !own.is_static_for(&class, None));
            // A static-syntax call's record is no object's, an object's no
            // static-syntax call's.
            assert!(object.is_for(&class, None) && !object.is_static_for(&class, None));
            assert!(!named.is_for(&class, None) && !own.is_for(&class, Some(&class)));
            ([named, own, object], class.id.get(), Rc::downgrade(&class))
        }
        let program = compile(source, &registry);
        let mut isolate = Isolate::new(Arc::clone(&registry));
        let request = |isolate: &mut Isolate| request(isolate, &program);
        let (first, first_id, first_class) = request(&mut isolate);
        assert!(first_class.upgrade().is_none(), "the first request's class A is freed with the request");
        let (second, second_id, _) = request(&mut isolate);
        assert!(second_id > first_id, "the second request's A has a later number of its own");
        // Any class made from now on: never one the first request's
        // records are of.
        for _ in 0..64 {
            let (later, later_id, _) = request(&mut isolate);
            assert!(later_id > second_id);
            for (first, (second, later)) in first.iter().zip(second.iter().zip(&later)) {
                assert!(first.class != second.class && first.class != later.class && second.class != later.class, "each request's site kept its own class's number");
            }
        }
    }

    /// The record's by-reference answer (its word's) is
    /// `Function::param_by_ref`'s for every argument number, past the
    /// word's bits too: a by-reference variadic last parameter has its own
    /// flag. For a method with more declared parameters than bits, the
    /// word answers for the arguments it has bits for and says to ask the
    /// code for the others.
    #[test]
    fn a_method_record_answers_by_reference_as_the_code_does() {
        let registry = Arc::new(Registry::default());
        let params = |n: usize, last: &str| (0..n).map(|i| if i % 3 == 1 { format!("&$p{i}") } else { format!("$p{i}") }).chain([last.to_string()]).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ");
        let bits = usize::from(p8_bytecode::callee::REF_BITS);
        let shapes = [
            params(0, ""),
            params(0, "&...$rest"),
            params(2, "...$rest"),
            params(2, "&...$rest"),
            params(bits - 2, "&...$rest"),
            params(bits - 1, "&...$rest"),
            params(bits - 1, "...$rest"),
            params(bits, ""),
            params(bits, "&...$rest"),
            params(bits, "&$last"),
            params(64, "&...$rest"),
        ];
        let mut isolate = Isolate::new(Arc::clone(&registry));
        for shape in &shapes {
            let program = compile(&format!("<?php class A {{}} function f({shape}) {{}} new A;"), &registry);
            let code = program.functions.iter().find(|f| f.name.as_bytes() == b"f").expect("f compiled");
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            cx.declare_classes(&program.classes);
            assert_eq!(cx.run_main(Arc::clone(&program.main)), 0);
            let class = Rc::clone(cx.classes.values().find(|c| c.lower == b"a").expect("A linked"));
            let record = super::UserMethod::new(&class, None, 0, 0, code).unwrap_or_else(|| panic!("f({shape}) remembered"));
            for n in 0..200 {
                let asks = code.params.len() > bits && n >= bits;
                assert_eq!(record.by_ref(n), (!asks).then(|| code.param_by_ref(n)), "argument {n} of f({shape})");
            }
        }
    }
}
