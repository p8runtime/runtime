//! Generators: calling a function that yields makes a Generator holding
//! its frame's registers; resuming one runs that frame (above the running
//! ones, in a nested `execute`) to its next `yield` or its return. Also
//! foreach over objects (generators, Iterator, IteratorAggregate, plain
//! objects' properties).
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_generators.c,
//! $PHP_SRC_PATH/Zend/zend_execute.c (ZEND_YIELD, ZEND_YIELD_FROM,
//! ZEND_FE_RESET_R / ZEND_FE_FETCH_R on objects)

use crate::classes::{Code, MethodFrame};
use crate::{Closure, Context, NO_RET, Next};
use p8_bytecode::Reg;
use p8_runtime::array::{Key, PhpArray};
use p8_runtime::ext::Throw;
use p8_runtime::gc::Holds;
use p8_runtime::object::{Class, NativeData, Object, Slot};
use p8_runtime::symbol::{Sym, known};
use p8_runtime::value::Value;
use std::cell::RefCell;
use std::rc::Rc;

/// What `yield from` is going through.
enum Delegate {
    Array(Rc<PhpArray>, usize),
    Generator(Rc<Object>),
    /// An Iterator (an IteratorAggregate's), and whether it is on its
    /// first element (rewound, not moved on yet).
    Iterator(Rc<Object>, bool),
}

pub(crate) struct GenState {
    func: Rc<Closure>,
    /// The frame's registers while it is suspended.
    regs: Vec<Value>,
    pc: u32,
    argc: u32,
    this: Option<Rc<Object>>,
    scope: Option<Rc<Class>>,
    called: Option<Rc<Class>>,
    /// The Closure object it was made by calling, if it was: kept while
    /// the generator lives, and Closure::getCurrent() in its code (PHP's
    /// generator keeps its frame's closure the same way: ZEND_CALL_CLOSURE,
    /// released in zend_generator_close).
    closure: Option<Rc<Object>>,
    current: Value,
    key: Value,
    /// The largest int key yielded (the next auto key is one more).
    largest: i64,
    started: bool,
    /// Resumed past its first yield (rewind() then fails).
    advanced: bool,
    finished: bool,
    running: bool,
    returned: Option<Value>,
    /// Where send()'s value goes when it goes on.
    resume_dst: Option<Reg>,
    delegate: Option<Delegate>,
    /// What it was resumed with while stopped in a `yield from`: the value
    /// sent (Ok) or the exception thrown in (Err), which its YieldFrom
    /// passes on to the generator it goes through (PHP sends to and
    /// throws into the innermost one, zend_generator_get_current).
    passed: Option<Result<Value, Rc<Object>>>,
    /// The frame's Extra while it is suspended: the arguments past the
    /// parameters (a variadic's, func_get_args()'s) and its run-time
    /// variables, given to the frame each time it resumes.
    extra: Option<Box<crate::frames::Extra>>,
}

/// Ordered `(key, value)` pairs for `foreach` over an object whose unmangled
/// property keys collide (e.g. an incomplete object holding both a parent's
/// and a child's private property of the same name).
struct PropList {
    entries: RefCell<Vec<(Value, Value)>>,
    pos: std::cell::Cell<usize>,
}

impl NativeData for PropList {
    fn holds(&self, out: &mut Holds) {
        let Ok(e) = self.entries.try_borrow() else { return };
        for (k, v) in e.iter() {
            out.value(k);
            out.value(v);
        }
    }

    fn release(&self) {
        if let Ok(mut e) = self.entries.try_borrow_mut() {
            e.clear();
        }
    }
}

pub(crate) struct Gen(RefCell<GenState>);

pub(crate) fn gen_of(o: &Object) -> Option<&Gen> {
    o.native::<Gen>()
}

/// (While it runs its frame has the registers, `$this` and the rest: they
/// are held from the call stack then.)
impl NativeData for Gen {
    fn holds(&self, out: &mut Holds) {
        let Ok(s) = self.0.try_borrow() else { return };
        out.values(&s.regs);
        out.values([&s.current, &s.key]);
        out.values(&s.returned);
        for o in [&s.this, &s.closure].into_iter().flatten() {
            out.object(o);
        }
        match &s.delegate {
            Some(Delegate::Array(a, _)) => out.array(a),
            Some(Delegate::Generator(o) | Delegate::Iterator(o, _)) => out.object(o),
            None => {}
        }
        match &s.passed {
            Some(Ok(v)) => out.value(v),
            Some(Err(o)) => out.object(o),
            None => {}
        }
        if let Some(e) = &s.extra {
            e.holds(out);
        }
    }

    fn release(&self) {
        let Ok(mut state) = self.0.try_borrow_mut() else { return };
        let s = &mut *state;
        s.finished = true;
        let values = (std::mem::take(&mut s.regs), std::mem::take(&mut s.current), std::mem::take(&mut s.key), s.returned.take());
        let rest = (s.this.take(), s.closure.take(), s.delegate.take(), s.passed.take(), s.extra.take());
        drop(state);
        drop((values, rest));
    }
}

/// The Closure object a Generator was made by calling, if any.
pub(crate) fn closure_of(generator: &Object) -> Option<Rc<Object>> {
    gen_of(generator).and_then(|g| g.0.borrow().closure.clone())
}

/// Which Generator method runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Current,
    Key,
    Next,
    Send,
    Valid,
    Rewind,
    GetReturn,
    Throw,
}

impl Context<'_> {
    /// A call of a generator function: the Generator, its frame's
    /// registers set up from the arguments at `args`.
    pub(crate) fn make_generator(&mut self, regs: &mut [Value], m: MethodFrame, func: Rc<Closure>, args: usize, argc: usize) -> Rc<Object> {
        let code = &func.code;
        let mut window = vec![Value::UNDEF; code.nregs as usize];
        let nparams = code.params.len();
        let mut extra = None;
        if argc > nparams {
            let mut e = Box::<crate::frames::Extra>::default();
            e.args = regs[args + nparams..args + argc].iter_mut().map(|r| std::mem::replace(r, Value::UNDEF)).collect();
            extra = Some(e);
        }
        for (i, r) in regs[args..args + argc.min(nparams)].iter_mut().enumerate() {
            window[i] = std::mem::replace(r, Value::UNDEF);
        }
        if argc < nparams && !func.defaults.is_empty() {
            crate::fast::fill_defaults(&func.defaults, &mut window[..nparams], argc);
        }
        // A closure's `use` values, from the Closure called.
        if let Some(data) = m.closure.as_deref().and_then(crate::callable::closure_data) {
            for (r, v) in code.bound.iter().zip(data.captured.borrow().iter()) {
                window[*r as usize] = v.clone();
            }
        }
        let state = GenState {
            func,
            regs: window,
            pc: 0,
            argc: argc.min(nparams) as u32,
            this: m.this,
            scope: m.scope,
            called: m.called,
            closure: m.closure,
            current: Value::NULL,
            key: Value::NULL,
            largest: -1,
            started: false,
            advanced: false,
            finished: false,
            running: false,
            returned: None,
            resume_dst: None,
            delegate: None,
            passed: None,
            extra,
        };
        let class = Rc::clone(&self.classes[&self.isolate.known.generator]);
        Object::with_data(class, &self.ids, Some(Rc::new(Gen(RefCell::new(state)))))
    }

    /// Run the generator to its next yield (or its end): `sent` is what
    /// the yield it stopped at gives; `throw` is thrown there instead.
    pub(crate) fn resume(&mut self, regs: &mut Vec<Value>, object: &Rc<Object>, sent: Value, mut throw: Option<Rc<Object>>) -> Result<(), Throw> {
        let state = gen_of(object).expect("a Generator");
        let (func, pc, argc, this, scope, called, extra) = {
            let mut s = state.0.borrow_mut();
            if s.finished {
                return match throw {
                    Some(e) => Err(Throw::Object(e)),
                    None => Ok(()),
                };
            }
            if s.running {
                return Err(self.throw("Error", "Cannot resume an already running generator"));
            }
            s.running = true;
            if s.started {
                s.advanced = true;
            }
            s.started = true;
            (Rc::clone(&s.func), s.pc, s.argc, s.this.clone(), s.scope.clone(), s.called.clone(), s.extra.take())
        };
        let at = match self.frames.last() {
            Some(top) => top.base as usize + top.func.code.nregs as usize,
            None => 0,
        };
        let nregs = func.code.nregs as usize;
        if regs.len() < at + nregs {
            regs.resize(at + nregs, Value::UNDEF);
        }
        {
            let mut s = state.0.borrow_mut();
            for (i, v) in std::mem::take(&mut s.regs).into_iter().enumerate() {
                regs[at + i] = v;
            }
            if let Some(d) = s.resume_dst.take() {
                regs[at + d as usize] = sent;
            } else if s.delegate.is_some() {
                // Stopped in a `yield from`: the value or the exception is
                // its YieldFrom's to pass on (it runs again, at `pc`).
                s.passed = Some(match throw.take() {
                    Some(e) => Err(e),
                    None => Ok(sent),
                });
            }
        }
        let (saved_pc, saved_floor) = (self.pc, self.frames.floor);
        let caller_pc = self.frames.last().map(|f| f.pc);
        self.frames.push(&func, at, argc as usize, NO_RET);
        let index = self.frames.len() - 1;
        {
            let frame = self.frames.last_mut().expect("the generator's frame");
            frame.pc = pc;
            frame.this = this;
            frame.scope = scope;
            frame.called = called;
            frame.extra = extra;
            frame.owner = Some(Rc::clone(object));
        }
        self.frames.floor = index;
        let mut r = Ok(());
        if let Some(e) = throw {
            // Thrown where it stopped, as if by its yield.
            self.pc = pc as usize;
            match self.unwind(regs, Throw::Object(e), (pc as usize).saturating_sub(1)) {
                Ok(target) => self.frames.last_mut().expect("the generator's frame").pc = target as u32,
                Err(t) => r = Err(t),
            }
        }
        if r.is_ok() {
            r = self.execute(regs);
        }
        self.frames.floor = saved_floor;
        self.pc = saved_pc;
        if let (Some(caller), Some(pc)) = (self.frames.last_mut(), caller_pc) {
            caller.pc = pc;
        }
        self.frames.slots[index].owner = None;
        let mut s = state.0.borrow_mut();
        s.running = false;
        if r.is_err() {
            s.finished = true;
            s.current = Value::NULL;
            s.key = Value::NULL;
            s.regs.clear();
            s.delegate = None;
            s.passed = None;
        }
        r
    }

    /// `yield`: the generator's frame stops at `resume_pc`, keeping its
    /// registers; it gives `value` (under `key`, or the next int key).
    pub(crate) fn suspend(&mut self, regs: &mut [Value], value: Value, key: Option<Value>, resume_pc: usize, dst: Option<Reg>) -> Next {
        let frame = self.frames.pop();
        let generator = frame.owner.take().expect("a generator's frame");
        let base = frame.base as usize;
        let nregs = frame.func.code.nregs as usize;
        frame.this = None;
        frame.scope = None;
        frame.called = None;
        let extra = frame.extra.take();
        let state = gen_of(&generator).expect("a Generator");
        let mut s = state.0.borrow_mut();
        s.extra = extra;
        s.regs = regs[base..base + nregs].iter_mut().map(|r| std::mem::replace(r, Value::UNDEF)).collect();
        s.pc = resume_pc as u32;
        s.resume_dst = dst;
        s.key = match key {
            Some(k) => {
                if let Some(i) = k.as_int()
                    && i > s.largest
                {
                    s.largest = i;
                }
                k
            }
            None => {
                s.largest += 1;
                Value::int(s.largest)
            }
        };
        s.current = value;
        Next::Switch
    }

    /// A generator's frame returns: it is finished.
    pub(crate) fn finish(&mut self, generator: &Rc<Object>, value: Value) {
        let state = gen_of(generator).expect("a Generator");
        let mut s = state.0.borrow_mut();
        s.finished = true;
        s.returned = Some(value);
        s.current = Value::NULL;
        s.key = Value::NULL;
        s.delegate = None;
    }

    /// `yield from src` at `at`: the next element of what it goes through
    /// (the frame stops, to run this again), or Ok(Some(result)) when
    /// that is done.
    pub(crate) fn yield_from(&mut self, regs: &mut Vec<Value>, base: usize, src: Reg, at: usize) -> Result<Result<Next, Value>, Throw> {
        let generator = self.frames.last().and_then(|f| f.owner.clone()).expect("yield in a generator");
        let state = gen_of(&generator).expect("a Generator");
        let first = state.0.borrow().delegate.is_none();
        if first {
            let delegate = match regs[base + src as usize].deref().into_array() {
                Ok(a) => Delegate::Array(a, 0),
                Err(v) => match v.into_object() {
                    Ok(o) if gen_of(&o).is_some() => {
                        if Rc::ptr_eq(&o, &generator) {
                            return Err(self.throw("Error", "Impossible to yield from the Generator being currently run"));
                        }
                        Delegate::Generator(o)
                    }
                    Ok(o) if o.class.is_a(b"traversable") => self.iterator_delegate(regs, o)?,
                    _ => return Err(self.throw("Error", "Can use \"yield from\" only with arrays and Traversables")),
                },
            };
            state.0.borrow_mut().delegate = Some(delegate);
        }
        // What the generator was resumed with: sent on to an inner
        // generator, thrown into it; an array or an Iterator takes no
        // value, and an exception is thrown here, at the `yield from`.
        let passed = state.0.borrow_mut().passed.take();
        let (sent, thrown) = match passed {
            Some(Err(e)) if !matches!(state.0.borrow().delegate, Some(Delegate::Generator(_))) => {
                state.0.borrow_mut().delegate = None;
                return Err(Throw::Object(e));
            }
            Some(Err(e)) => (Value::NULL, Some(e)),
            Some(Ok(v)) => (v, None),
            None => (Value::NULL, None),
        };
        let iterator = match &mut state.0.borrow_mut().delegate {
            Some(Delegate::Iterator(o, first)) => Some((Rc::clone(o), std::mem::replace(first, false))),
            _ => None,
        };
        if let Some((it, first)) = iterator {
            let item = self.iter_object_next(regs, &it, first)?;
            let Some((value, key)) = item else {
                state.0.borrow_mut().delegate = None;
                return Ok(Err(Value::NULL));
            };
            let largest = state.0.borrow().largest;
            let next = self.suspend(regs, value, Some(key), at, None);
            state.0.borrow_mut().largest = largest;
            return Ok(Ok(next));
        }
        let step = match &mut state.0.borrow_mut().delegate {
            Some(Delegate::Array(a, pos)) => match a.entry_at(*pos) {
                Some((p, k, v)) => {
                    *pos = p + 1;
                    Ok((v.deref(), k.into_value()))
                }
                None => Err(None),
            },
            Some(Delegate::Generator(inner)) => Err(Some(Rc::clone(inner))),
            Some(Delegate::Iterator(..)) | None => unreachable!("set above"),
        };
        let item = match step {
            Ok(item) => Some(item),
            Err(None) => None,
            Err(Some(inner)) => {
                let started = gen_of(&inner).expect("a Generator").0.borrow().started;
                // An exception out of the inner generator: thrown here, and
                // a later `yield from` starts afresh.
                if (!started || !first)
                    && let Err(t) = self.resume(regs, &inner, sent, thrown)
                {
                    state.0.borrow_mut().delegate = None;
                    return Err(t);
                }
                let s = gen_of(&inner).expect("a Generator").0.borrow();
                if s.finished {
                    let r = s.returned.clone().unwrap_or(Value::NULL);
                    drop(s);
                    state.0.borrow_mut().delegate = None;
                    return Ok(Err(r));
                }
                Some((s.current.clone(), s.key.clone()))
            }
        };
        match item {
            Some((value, key)) => {
                // Keys come from what it goes through; the auto key does not move.
                let next = {
                    let largest = state.0.borrow().largest;
                    let n = self.suspend(regs, value, Some(key), at, None);
                    state.0.borrow_mut().largest = largest;
                    n
                };
                Ok(Ok(next))
            }
            None => {
                state.0.borrow_mut().delegate = None;
                Ok(Err(Value::NULL))
            }
        }
    }

    /// What `yield from` goes through for a Traversable object: an
    /// IteratorAggregate's iterator (in turn), rewound; a generator as one.
    fn iterator_delegate(&mut self, regs: &mut Vec<Value>, mut object: Rc<Object>) -> Result<Delegate, Throw> {
        loop {
            if gen_of(&object).is_some() {
                return Ok(Delegate::Generator(object));
            }
            if object.class.is_a(b"iterator") {
                self.call_known(regs, &object, known::REWIND, b"rewind")?;
                return Ok(Delegate::Iterator(object, true));
            }
            match self.call_known(regs, &object, known::GET_ITERATOR, b"getIterator")?.into_object() {
                Ok(o) if o.class.is_a(b"traversable") => object = o,
                _ => {
                    return Err(self.throw(
                        "Exception",
                        format!(
                            "Objects returned by {}::getIterator() must be traversable or implement interface Iterator",
                            String::from_utf8_lossy(object.class.name.as_bytes())
                        ),
                    ));
                }
            }
        }
    }

    /// Run a not yet started generator to its first yield.
    fn start(&mut self, regs: &mut Vec<Value>, object: &Rc<Object>) -> Result<(), Throw> {
        let started = gen_of(object).expect("a Generator").0.borrow().started;
        if !started {
            self.resume(regs, object, Value::NULL, None)?;
        }
        Ok(())
    }

    /// A Generator method.
    pub(crate) fn generator_op(&mut self, regs: &mut Vec<Value>, object: &Rc<Object>, op: Op, arg: Value) -> Result<Value, Throw> {
        fn state(o: &Rc<Object>) -> &Gen {
            gen_of(o).expect("a Generator")
        }
        match op {
            Op::Current | Op::Key | Op::Valid => {
                self.start(regs, object)?;
                // In a `yield from` of a generator still running: the value
                // and key are the innermost one's, as it is now (it may
                // have been moved on directly too).
                let mut leaf = Rc::clone(object);
                loop {
                    let inner = match &state(&leaf).0.borrow().delegate {
                        Some(Delegate::Generator(g)) if !state(g).0.borrow().finished => Rc::clone(g),
                        _ => break,
                    };
                    leaf = inner;
                }
                let s = if op == Op::Valid { state(object) } else { state(&leaf) }.0.borrow();
                Ok(match op {
                    Op::Current => s.current.clone(),
                    Op::Key => s.key.clone(),
                    _ => Value::bool(!s.finished),
                })
            }
            Op::Next => {
                let started = state(object).0.borrow().started;
                if started {
                    self.resume(regs, object, Value::NULL, None)?;
                } else {
                    // PHP's next() on a new generator: to its first yield, then on.
                    self.start(regs, object)?;
                    self.resume(regs, object, Value::NULL, None)?;
                }
                Ok(Value::NULL)
            }
            Op::Send => {
                self.start(regs, object)?;
                self.resume(regs, object, arg, None)?;
                Ok(state(object).0.borrow().current.clone())
            }
            Op::Rewind => {
                self.start(regs, object)?;
                if state(object).0.borrow().advanced {
                    return Err(self.throw("Exception", "Cannot rewind a generator that was already run"));
                }
                Ok(Value::NULL)
            }
            Op::GetReturn => {
                let s = state(object).0.borrow();
                match (&s.returned, s.finished) {
                    (Some(v), true) => Ok(v.clone()),
                    _ => {
                        drop(s);
                        Err(self.throw("Exception", "Cannot get return value of a generator that hasn't returned"))
                    }
                }
            }
            Op::Throw => {
                let Ok(e) = arg.into_object() else { return Ok(Value::NULL) };
                let started = state(object).0.borrow().started;
                if !started {
                    // Not started: thrown as if at the start, and not caught there.
                    let mut s = state(object).0.borrow_mut();
                    s.started = true;
                    s.finished = true;
                    drop(s);
                    return Err(Throw::Object(e));
                }
                self.resume(regs, object, Value::NULL, Some(e))?;
                Ok(state(object).0.borrow().current.clone())
            }
        }
    }

    /// Call method `name` of an object with no arguments (Iterator's,
    /// IteratorAggregate's), by its fixed symbol ([`known`]): the name is
    /// not looked up (it is for the messages).
    ///
    /// [`known`]: p8_runtime::symbol::known
    pub(crate) fn call_known(&mut self, regs: &mut Vec<Value>, object: &Rc<Object>, sym: Sym, name: &[u8]) -> Result<Value, Throw> {
        let m = self.iter_method(object, sym, name)?;
        if let Code::Native(native, _) = m.func {
            // Lent the registers: it may call PHP (SplHeap's compare()).
            std::mem::swap(&mut self.isolate.regs, regs);
            let r = self.run_native(native, m.this.as_ref(), &mut []);
            std::mem::swap(&mut self.isolate.regs, regs);
            return r;
        }
        self.run_nested(regs, m, &mut [])
    }

    /// The frame for method `sym` of `object`, found as a call site finds
    /// it (`cached_method`), from `iter_sites`: the lookup by name
    /// (`method_frame`) runs only when the class or the scope is not the
    /// one the entry was made for, and is remembered then as a call site
    /// remembers it (`remember_method`).
    fn iter_method(&mut self, object: &Rc<Object>, sym: Sym, name: &[u8]) -> Result<MethodFrame, Throw> {
        let at = (Rc::as_ptr(&object.class) as usize, sym);
        if let Some(m) = self.iter_sites.get(&at).and_then(|site| self.cached_method(site, object)) {
            return Ok(m);
        }
        let m = self.method_frame(&Value::object(Rc::clone(object)), Some(sym), name)?;
        let site = RefCell::new(None);
        self.remember_method(&site, object, &m);
        if site.borrow().is_some() {
            self.iter_sites.insert(at, site);
        }
        Ok(m)
    }

    /// foreach over an object: what the iterator register holds, or None
    /// when there is nothing to go through. Generators and Iterators
    /// are gone through as they are; an IteratorAggregate's iterator is;
    /// any other object's visible properties are.
    pub(crate) fn iter_object(&mut self, regs: &mut Vec<Value>, object: Rc<Object>) -> Result<Option<Value>, Throw> {
        // A lazy object is initialized first; a proxy iterates its instance.
        let mut object = if object.lazy.get() != 0 { self.lazy_init(regs, &object)? } else { object };
        loop {
            if gen_of(&object).is_some() {
                self.generator_op(regs, &object, Op::Rewind, Value::NULL)?;
                let valid = self.generator_op(regs, &object, Op::Valid, Value::NULL)?;
                return Ok(valid.to_bool().then_some(Value::object(object)));
            }
            if object.class.is_a(b"iterator") {
                self.call_known(regs, &object, known::REWIND, b"rewind")?;
                let valid = self.call_known(regs, &object, known::VALID, b"valid")?;
                return Ok(valid.to_bool().then_some(Value::object(object)));
            }
            if object.class.is_a(b"iteratoraggregate") {
                match self.call_known(regs, &object, known::GET_ITERATOR, b"getIterator")?.into_object() {
                    Ok(o) if o.class.is_a(b"traversable") => {
                        object = o;
                        continue;
                    }
                    _ => {
                        return Err(self.throw(
                            "Exception",
                            format!(
                                "Objects returned by {}::getIterator() must be traversable or implement interface Iterator",
                                String::from_utf8_lossy(object.class.name.as_bytes())
                            ),
                        ));
                    }
                }
            }
            let mut props = self.visible_props(&object);
            // A property's name is a string, a numeric one too (a property
            // table's keys are): foreach gives "3", not 3. And it is the
            // name alone of one unserialize() read as private.
            if props.iter().any(|(k, _)| matches!(&k, Key::Int(_)) || matches!(&k, Key::Str(s) if s.as_bytes().first() == Some(&0))) {
                let mut named = PhpArray::hashed(props.len());
                let mut dup = false;
                for (k, v) in props.iter() {
                    let nk = prop_name_key(k);
                    if named.contains_key(&nk) {
                        dup = true;
                        break;
                    }
                    named.insert(nk, v.clone());
                }
                if dup {
                    let entries: Vec<(Value, Value)> = props.iter().map(|(k, v)| (prop_name_key(k).into_value(), v.clone())).collect();
                    return Ok((!entries.is_empty()).then(|| {
                        Value::object(Object::with_data(
                            Rc::clone(&object.class),
                            &self.ids,
                            Some(Rc::new(PropList { entries: RefCell::new(entries), pos: std::cell::Cell::new(0) })),
                        ))
                    }));
                }
                props = named;
            }
            return Ok((!props.is_empty()).then(|| Value::array(props)));
        }
    }

    /// The next element of an object being gone through (after the first,
    /// it is moved on first): (value, key), or None at the end.
    pub(crate) fn iter_object_next(&mut self, regs: &mut Vec<Value>, object: &Rc<Object>, first: bool) -> Result<Option<(Value, Value)>, Throw> {
        if let Some(list) = object.native::<PropList>() {
            if !first {
                list.pos.set(list.pos.get() + 1);
            }
            let entries = list.entries.borrow();
            return Ok(entries.get(list.pos.get()).map(|(k, v)| (v.clone(), k.clone())));
        }
        if gen_of(object).is_some() {
            if !first {
                self.generator_op(regs, object, Op::Next, Value::NULL)?;
            }
            if !self.generator_op(regs, object, Op::Valid, Value::NULL)?.to_bool() {
                return Ok(None);
            }
            let value = self.generator_op(regs, object, Op::Current, Value::NULL)?;
            let key = self.generator_op(regs, object, Op::Key, Value::NULL)?;
            return Ok(Some((value, key)));
        }
        if !first {
            self.call_known(regs, object, known::NEXT, b"next")?;
        }
        if !self.call_known(regs, object, known::VALID, b"valid")?.to_bool() {
            return Ok(None);
        }
        let value = self.call_known(regs, object, known::CURRENT, b"current")?;
        let key = self.call_known(regs, object, known::KEY, b"key")?;
        Ok(Some((value, key)))
    }

    /// Everything foreach would give for `v`.
    pub(crate) fn iterate_all(&mut self, regs: &mut Vec<Value>, v: &Value) -> Result<Vec<(Value, Value)>, Throw> {
        let v = v.deref();
        if let Some(a) = v.as_array() {
            return Ok(a.iter().map(|(k, v)| (k.into_value(), v.deref())).collect());
        }
        let it = match v.into_object() {
            Ok(o) => self.iter_object(regs, o)?,
            Err(_) => None,
        };
        let Some(it) = it else { return Ok(Vec::new()) };
        if let Some(a) = it.as_array() {
            return Ok(a.iter().map(|(k, v)| (k.into_value(), v.deref())).collect());
        }
        match it.into_object() {
            Ok(o) => {
                let mut out = Vec::new();
                let mut first = true;
                while let Some((v, k)) = self.iter_object_next(regs, &o, first)? {
                    out.push((k, v));
                    first = false;
                }
                Ok(out)
            }
            Err(_) => Ok(Vec::new()),
        }
    }

    /// foreach by reference over an object (`state`: the object and the names
    /// its visible properties had at the start): the property at position
    /// `pos` or after that still exists, made a reference.
    pub(crate) fn next_prop_ref(&self, state: &PhpArray, pos: usize) -> Option<(usize, Key, crate::refs::Cell)> {
        let o = state.get(&Key::Int(0)).and_then(Value::as_object)?;
        let names = state.get(&Key::Int(1)).and_then(Value::as_array)?;
        let scope = self.scope().0;
        let names: Vec<Value> = names.values().cloned().collect();
        for (p, name) in names.iter().enumerate().skip(pos) {
            let key = match name.as_int() {
                Some(i) => Key::Int(i),
                None => Key::from_string(name.to_php_string().unwrap_or_else(p8_runtime::string::PhpStr::empty)),
            };
            let declared = match &key {
                Key::Str(n) => o.class.slot(n.as_bytes(), scope.as_ref().map(|c| c.lower.as_slice())),
                Key::Int(_) => None,
            };
            if let Some(i) = declared
                && !o.slots()[i].peek(Value::is_undef)
            {
                let cell = o.slots()[i].modify(crate::refs::make_ref);
                return Some((p, key, cell));
            }
            if let Some(slot) = o.dynamic_mut().get_mut(&key) {
                let cell = crate::refs::make_ref(slot);
                return Some((p, prop_name_key(key), cell));
            }
        }
        None
    }

    /// An object's properties the running code can see, by name.
    pub(crate) fn visible_props(&self, o: &Object) -> PhpArray {
        let scope = self.scope().0;
        let mut out = PhpArray::new();
        let slots = o.slot_values();
        for (i, p) in o.class.properties.iter().enumerate() {
            if slots[i].is_undef() || p.is_internal() {
                continue;
            }
            if o.class.slot(p.name.as_bytes(), scope.as_ref().map(|s| s.lower.as_slice())) != Some(i) {
                continue;
            }
            let declaring = self.class_named(&p.declaring).cloned();
            let visible = match &declaring {
                Some(d) => p8_runtime::object::visible(p.visibility, d, scope.as_deref()),
                None => true,
            };
            if visible {
                out.insert(Key::from_string(p.name.clone()), slots[i].deref());
            }
        }
        for (k, v) in o.dynamic().iter() {
            out.insert(k, v.deref());
        }
        out
    }
}

/// A property's key as foreach names it: a numeric one's name as a
/// string, as the property table holds it ("3", where the object keeps 3),
/// and a private or protected one's without the rest of its key.
fn prop_name_key(k: Key) -> Key {
    match k {
        Key::Int(i) => Key::Str(p8_runtime::string::PhpStr::from(i.to_string())),
        Key::Str(s) if s.as_bytes().first() == Some(&0) => Key::Str(p8_runtime::string::PhpStr::from(p8_runtime::object::unmangled(s.as_bytes()).1)),
        k => k,
    }
}
