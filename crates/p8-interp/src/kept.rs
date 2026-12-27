//! What a server's isolate keeps of the code its requests declared: each
//! function's index, and the classes linked, so that a later request that
//! declares the same class takes it instead of linking it again.
//!
//! A request sees nothing of this. Every name a declaration has is still
//! looked up, in PHP's order, before a kept class is thought of; a class
//! is one of the request's only once its declaration ran; and a kept
//! class's static properties start each request as declared.
//!
//! It is all let go, never a part (a method's index is its place in the
//! table), and only between requests: when a file was compiled again
//! (`Isolate::forget_code`), and past the limits below. The next
//! request then links what it needs, as every request does without this.

use std::collections::hash_map::Entry;
use std::rc::Rc;
use std::sync::Arc;

use crate::sites::{Closure, GrowOnly};
use p8_bytecode::{ClassDef, Function};
use p8_runtime::fast::HashMap;
use p8_runtime::object::Class;

/// What a class declaration names, found (`Context::bases`).
pub(crate) struct Bases {
    pub(crate) parent: Option<Rc<Class>>,
    pub(crate) traits: Vec<Rc<Class>>,
    pub(crate) interfaces: Vec<Rc<Class>>,
}

impl Bases {
    /// Their numbers, no two classes' ever the same (`ClassId`).
    fn ids(&self) -> impl Iterator<Item = u64> {
        self.parent.iter().chain(&self.traits).chain(&self.interfaces).map(|c| c.id.get())
    }
}

/// The declared code by index (`Method::func`, `Context::functions`), and
/// the classes linked from it. Without `keep`, the running request's only.
#[derive(Default)]
pub(crate) struct Kept {
    /// It only grows while a context lives: an index a call site kept
    /// names the same code.
    codes: Vec<Arc<Function>>,
    /// The index of each, by its address (`codes` holds it, so the address
    /// stays its own), so that a kept class's methods and a function
    /// declared again have one index. Empty without `keep`.
    index: HashMap<usize, u32>,
    /// The indices that are copies of another index's code
    /// (`Context::copy_code`): a kept class's methods are among them.
    pub(crate) copies: HashMap<u32, u32>,
    /// The classes, by their declaration's address.
    classes: HashMap<usize, Vec<Linked>>,
    /// How many `classes` has, and how many of the functions and classes
    /// are eval()'d.
    linked: usize,
    evaled: usize,
    /// The classes with static properties of their own.
    with_statics: Vec<Rc<Class>>,
    /// The closures built for `codes` within the current epoch, lent out to
    /// `Context::closures` while a request runs and returned on drop. Empty
    /// without `keep`.
    closures: GrowOnly<Rc<Closure>>,
    /// Indices in `closures` that have been materialized (replaced `unbuilt`),
    /// each appended once on first materialization so request-end cleanup
    /// sweeps only materialized closures.
    materialized: Vec<u32>,
    /// Defensive pending-cleanup flag: set while a `keep` request is active,
    /// cleared by `cleanup_closures`, and checked in both `Context::drop` and
    /// `Kept::start_request` so early-drop/unwind paths never leak caches.
    pub(crate) needs_cleanup: bool,
    /// Keep them for the next request. Not where one hands objects on to
    /// the next (a router's): those still use the classes, and their
    /// static properties, that the next request's would be.
    pub(crate) keep: bool,
}

struct Linked {
    /// Held: its address is the key.
    _def: Arc<ClassDef>,
    /// What it was linked with. A declaration always names as many, of
    /// the same kinds.
    bases: Box<[u64]>,
    class: Rc<Class>,
}

/// The most functions and classes kept: several times what a large
/// application declares in all its pages together, and few enough that what
/// each request does for all that is kept (a pointer each in its own
/// `Context::closures`, and a class's static properties made as declared)
/// is little beside what a page then need not link.
const MOST: usize = 1 << 16;

/// The most of them eval()'d: that code is compiled anew each time, so no
/// later request declares it again.
const MOST_EVALED: usize = 1 << 10;

/// How the file of eval()'d code ends.
pub(crate) const EVALED: &str = " : eval()'d code";

impl Kept {
    pub(crate) fn codes(&self) -> &[Arc<Function>] {
        &self.codes
    }

    pub(crate) fn linked(&self) -> usize {
        self.linked
    }

    /// The index of `func`, and whether it is new.
    pub(crate) fn add_code(&mut self, func: Arc<Function>) -> (u32, bool) {
        let next = self.codes.len() as u32;
        if self.keep {
            match self.index.entry(Arc::as_ptr(&func) as usize) {
                Entry::Occupied(e) => return (*e.get(), false),
                Entry::Vacant(e) => e.insert(next),
            };
            self.evaled += usize::from(func.eval || func.file.ends_with(EVALED));
        }
        self.codes.push(func);
        (next, true)
    }

    /// Record that `closures[index]` was materialized for the first time in
    /// this epoch.
    #[inline]
    pub(crate) fn record_materialized(&mut self, index: u32) {
        self.materialized.push(index);
    }

    /// The class `def` was linked to with these very bases.
    pub(crate) fn find(&self, def: &Arc<ClassDef>, bases: &Bases) -> Option<Rc<Class>> {
        let linked = self.classes.get(&(Arc::as_ptr(def) as usize))?;
        linked.iter().find(|l| bases.ids().eq(l.bases.iter().copied())).map(|l| Rc::clone(&l.class))
    }

    /// `def`, in `file`, was linked to `class`.
    pub(crate) fn add_class(&mut self, def: &Arc<ClassDef>, file: &str, bases: &Bases, class: &mut Rc<Class>) {
        if !self.keep {
            return;
        }
        if file.ends_with(EVALED) {
            self.evaled += 1;
            return;
        }
        if let Some(c) = Rc::get_mut(class) {
            c.flags |= p8_runtime::object::CLASS_KEPT;
        }
        debug_assert!(class.flags & p8_runtime::object::CLASS_KEPT != 0);
        if class.statics.values().any(|s| s.declaring == class.lower) {
            self.with_statics.push(Rc::clone(class));
        }
        let linked = Linked { _def: Arc::clone(def), bases: bases.ids().collect(), class: Rc::clone(class) };
        self.classes.entry(Arc::as_ptr(def) as usize).or_default().push(linked);
        self.linked += 1;
    }

    /// Sweep every materialized closure in `closures`: drop heavy `eval()`
    /// closures back to `unbuilt`, and clear all dirty request-scoped caches
    /// on kept closures while keeping their backing allocations intact.
    pub(crate) fn cleanup_closures(&mut self, closures: &mut GrowOnly<Rc<Closure>>, unbuilt: &Rc<Closure>) -> bool {
        let mut ok = true;
        let mut write = 0;
        for read in 0..self.materialized.len() {
            let idx = self.materialized[read];
            let Some(clo) = closures.get(idx as usize) else {
                ok = false;
                continue;
            };
            if clo.code.eval || clo.code.file.ends_with(EVALED) {
                closures.reset_to(idx as usize, unbuilt);
                continue;
            }
            if !clo.clear_request_caches() {
                ok = false;
            }
            self.materialized[write] = idx;
            write += 1;
        }
        self.materialized.truncate(write);
        self.needs_cleanup = false;
        ok
    }

    /// Lend `closures` to a new `Context` (zero allocation when `keep`).
    pub(crate) fn take_closures(&mut self, unbuilt: &Rc<Closure>) -> GrowOnly<Rc<Closure>> {
        if !self.keep {
            return GrowOnly::filled(self.codes.len(), unbuilt);
        }
        while self.closures.len() < self.codes.len() {
            self.closures.push(Rc::clone(unbuilt));
        }
        self.needs_cleanup = true;
        std::mem::take(&mut self.closures)
    }

    /// Return `closures` from a dropping `Context`. Runs cleanup if the
    /// request ended without reaching `release_request` (early drop/unwind).
    pub(crate) fn return_closures(&mut self, mut closures: GrowOnly<Rc<Closure>>, unbuilt: &Rc<Closure>) {
        if !self.keep {
            return;
        }
        if self.needs_cleanup && !self.cleanup_closures(&mut closures, unbuilt) {
            self.clear();
            return;
        }
        if closures.len() != self.codes.len() {
            self.clear();
            return;
        }
        self.closures = closures;
    }

    /// Let go of all of it (no context may live).
    pub(crate) fn clear(&mut self) {
        self.codes.clear();
        self.index.clear();
        self.copies.clear();
        self.classes.clear();
        self.with_statics.clear();
        self.closures.clear();
        self.materialized.clear();
        self.needs_cleanup = false;
        (self.linked, self.evaled) = (0, 0);
    }

    /// A request is about to start, and no context is left of the last.
    pub(crate) fn start_request(&mut self, unbuilt: &Rc<Closure>) {
        if !self.keep || self.codes.len() + self.linked > MOST || self.evaled > MOST_EVALED {
            return self.clear();
        }
        if self.needs_cleanup {
            let mut closures = std::mem::take(&mut self.closures);
            if closures.len() == self.codes.len() && self.cleanup_closures(&mut closures, unbuilt) {
                self.closures = closures;
            } else {
                return self.clear();
            }
        }
        // (An inherited one is its declaring class's cell.)
        for class in &self.with_statics {
            for s in class.statics.values().filter(|s| s.declaring == class.lower) {
                s.reset();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MOST, MOST_EVALED};
    use crate::tests::{Sink, compile};
    use crate::{Isolate, Registry};
    use std::sync::Arc;

    /// Requests that each declare code of their own never keep more than
    /// the limit and one request's; the one after the limit starts over;
    /// and each runs its own.
    #[test]
    fn what_is_kept_has_a_limit() {
        let registry = Arc::new(Registry::default());
        let mut isolate = Isolate::new(Arc::clone(&registry));
        isolate.keep_classes();
        const EACH: usize = 1000;
        let (mut most, mut cleared) = (0, 0);
        for n in 0..2 * MOST / EACH + 2 {
            let methods: String = (0..EACH).map(|i| format!("function m{i}() {{ return {n}; }} ")).collect();
            let program = compile(&format!("<?php class A{} {{ public static $n = 1; {methods} }} if (A{}::$n++ !== 1 || (new A{})->m7() !== {n}) {{ exit(3); }}", n % 3, n % 3, n % 3), &registry);
            let before = isolate.kept.codes.len();
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            cx.declare_classes(&program.classes);
            assert_eq!(cx.run_main(Arc::clone(&program.main)), 0, "request {n}");
            drop(cx);
            let kept = isolate.kept.codes.len() + isolate.kept.linked;
            most = most.max(kept);
            cleared += usize::from(isolate.kept.codes.len() < before);
        }
        assert!(most > MOST && most <= MOST + 2 * (EACH + 1), "{most}");
        assert_eq!(cleared, 2);
    }

    /// eval()'d code has a limit of its own, which leaves room for a few
    /// requests' (a class and a function each here).
    #[test]
    fn what_is_kept_of_evaled_code_has_a_smaller_limit() {
        let mut kept = super::Kept { keep: true, ..Default::default() };
        let registry = Arc::new(Registry::default());
        let unbuilt = crate::sites::Closure::unbuilt(&registry);
        for n in 0..=MOST_EVALED {
            assert_eq!(kept.codes().len(), n);
            let program = compile("<?php function f() {}", &registry);
            let mut f = Arc::try_unwrap(program.functions.into_iter().next().expect("f")).unwrap_or_else(|_| panic!("held only here"));
            f.file = format!("t.php(1){}", super::EVALED).into();
            kept.add_code(Arc::new(f));
            if n < MOST_EVALED {
                kept.start_request(&unbuilt);
            }
        }
        kept.start_request(&unbuilt);
        assert_eq!(kept.codes().len(), 0);
    }

    /// With `keep_classes()`, materialized closures persist across requests
    /// (same `Rc<Closure>` pointers, persisted `MethodSlot::user` and kept
    /// `PropSite`), while all request-scoped caches and `const_sites` are
    /// swept at `release_request`; `forget_code()` drops them atomically.
    #[test]
    fn kept_closures_persist_across_requests_and_reset_request_caches() {
        let registry = Arc::new(Registry::default());
        let mut isolate = Isolate::new(Arc::clone(&registry));
        isolate.keep_classes();
        let source = "<?php
            class Holder {
                public const TAG = 3;
                public static $s = 1;
                public $v = 10;
                public function read_all($x) {
                    global $g;
                    $g = ($g ?? 0) + 1;
                    self::$s++;
                    return $this->v + $x + K_CONST + self::TAG + $g + self::$s;
                }
            }
            function drive($h) {
                $a = $h->read_all(1);
                $b = $h->read_all(2);
                return $a + $b;
            }
            $h = new Holder;
            if (drive($h) !== (10 + 1 + 5 + 3 + 1 + 2) + (10 + 2 + 5 + 3 + 2 + 3)) { exit(3); }";
        let program = compile(source, &registry);
        let run_once = |isolate: &mut Isolate| {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            p8_runtime::ext::Ctx::define(&mut cx, b"K_CONST", p8_runtime::value::Value::int(5));
            for f in &program.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            cx.declare_classes(&program.classes);
            assert_eq!(cx.run_main(Arc::clone(&program.main)), 0);
            let drive_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"drive").expect("drive");
            let read_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"read_all").expect("read_all");
            let drive = std::rc::Rc::clone(&cx.closures[drive_i]);
            let read = std::rc::Rc::clone(&cx.closures[read_i]);
            // After release_request: request-scoped caches are clean while
            // MethodSlot::user and kept PropSite remain warm.
            assert!(read.sites.iter().all(|s| s.get().is_none()), "sites cleared");
            assert!(read.class_refs.iter().all(|c| c.borrow().upgrade().is_none()), "class_refs cleared");
            assert!(read.news.iter().all(|n| n.borrow().upgrade().is_none()), "news cleared");
            assert!(read.class_consts.iter().all(|c| c.borrow().key == 0), "class_consts cleared");
            assert!(read.statics.iter().all(|s| s.borrow().key == 0), "statics cleared");
            assert!(read.methods.iter().all(|m| m.borrow().is_none()), "MethodSlot::site cleared");
            assert!(read.globals.get().is_none_or(|g| g.iter().all(|s| s.get().main == 0)), "globals cleared");
            assert!(drive.methods.iter().any(|m| m.user.get().word != 0), "MethodSlot::user persisted");
            assert!(read.props.iter().any(|p| p.get().class != 0), "kept PropSite persisted");
            assert!(cx.const_sites.is_empty(), "const_sites cleared");
            (drive, read)
        };
        let (drive1, read1) = run_once(&mut isolate);
        let (drive2, read2) = run_once(&mut isolate);
        assert!(std::rc::Rc::ptr_eq(&drive1, &drive2), "drive closure persisted across requests");
        assert!(std::rc::Rc::ptr_eq(&read1, &read2), "method closure persisted across requests");
        let (w_drive, w_read) = (std::rc::Rc::downgrade(&drive1), std::rc::Rc::downgrade(&read1));
        drop((drive1, read1, drive2, read2));
        assert!(w_drive.upgrade().is_some() && w_read.upgrade().is_some(), "kept in Isolate");
        isolate.forget_code();
        assert!(w_drive.upgrade().is_none() && w_read.upgrade().is_none(), "forget_code drops kept closures atomically");
    }

    /// Astra's mandatory 3-request regression test:
    /// R1 warms caller + cached receiver method (`MethodSlot::user`);
    /// R2 enters exclusively through the persisted `MethodSlot::user` hit
    /// and resolves a different conditional function, class, constant and static;
    /// R3 omits those declarations and must error cleanly with zero leak.
    #[test]
    fn astra_three_request_persisted_method_hit_isolation() {
        let registry = Arc::new(Registry::default());
        let mut isolate = Isolate::new(Arc::clone(&registry));
        isolate.keep_classes();

        let shared = compile(
            "<?php
            class Boxed {
                public function run($probe) {
                    global $g;
                    if ($probe === 'all') {
                        $o = new CondClass();
                        $is = ($o instanceof CondClass) ? '1' : '0';
                        return cond_fn() . '|' . COND_CONST . '|' . CondClass::VAL . '|' . CondClass::$st . '|' . $o->p . '|' . ($g ?? 'null') . '|' . $is;
                    }
                    if ($probe === 'fn') { return cond_fn(); }
                    if ($probe === 'const') { return COND_CONST; }
                    if ($probe === 'cconst') { return CondClass::VAL; }
                    if ($probe === 'static') { return CondClass::$st; }
                    if ($probe === 'new') { return new CondClass(); }
                    if ($probe === 'iof') { return ($this instanceof CondClass) ? 'yes' : 'no'; }
                    if ($probe === 'global') { return $g === null ? 'null' : $g; }
                    return '';
                }
            }
            function caller($b, $probe) {
                return $b->run($probe);
            }",
            &registry,
        );

        let r1 = compile(
            "<?php
            function cond_fn() { return 'fn1'; }
            class CondClass {
                public const VAL = 'cv1';
                public static $st = 's1';
                public $p = 'p1';
            }
            $g = 'g1';
            $b = new Boxed();
            $a = caller($b, 'all');
            $b2 = caller($b, 'all');
            if ($a !== 'fn1|c1|cv1|s1|p1|g1|1' || $b2 !== 'fn1|c1|cv1|s1|p1|g1|1') { exit(11); }",
            &registry,
        );

        let r2 = compile(
            "<?php
            function cond_fn() { return 'fn2'; }
            class CondClass {
                public const VAL = 'cv2';
                public static $st = 's2';
                public $p = 'p2';
            }
            $g = 'g2';
            $b = new Boxed();
            // Enter Boxed::run exclusively through caller()'s persisted MethodSlot::user hit.
            $got = caller($b, 'all');
            if ($got !== 'fn2|c2|cv2|s2|p2|g2|1') { exit(12); }",
            &registry,
        );

        let r3 = compile(
            "<?php
            $b = new Boxed();
            foreach (['fn' => 'Call to undefined function cond_fn()', 'const' => 'Undefined constant \"COND_CONST\"', 'cconst' => 'Class \"CondClass\" not found', 'static' => 'Class \"CondClass\" not found', 'new' => 'Class \"CondClass\" not found'] as $probe => $want) {
                $ok = false;
                try {
                    caller($b, $probe);
                } catch (Error $e) {
                    $ok = ($e->getMessage() === $want);
                }
                if (!$ok) { exit(13); }
            }
            if (caller($b, 'iof') !== 'no') { exit(14); }
            if (caller($b, 'global') !== 'null') { exit(15); }",
            &registry,
        );

        let run_req = |isolate: &mut Isolate, req: &p8_compiler::Program, cond_const: Option<&str>| {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            if let Some(val) = cond_const {
                p8_runtime::ext::Ctx::define(&mut cx, b"COND_CONST", p8_runtime::value::Value::str(val.as_bytes()));
            }
            for f in shared.functions.iter().chain(&req.functions) {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            cx.declare_classes(&shared.classes);
            cx.declare_classes(&req.classes);
            assert_eq!(cx.run_main(Arc::clone(&req.main)), 0);
            let caller_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"caller").expect("caller");
            let run_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"run").expect("run");
            assert!(cx.closures[caller_i].methods.iter().any(|m| m.user.get().code == run_i as u32), "caller cached Boxed::run");
            std::rc::Rc::clone(&cx.closures[run_i])
        };

        let run1 = run_req(&mut isolate, &r1, Some("c1"));
        let run2 = run_req(&mut isolate, &r2, Some("c2"));
        let run3 = run_req(&mut isolate, &r3, None);
        assert!(std::rc::Rc::ptr_eq(&run1, &run2) && std::rc::Rc::ptr_eq(&run2, &run3), "Boxed::run closure persisted across R1/R2/R3");
    }

    /// Dropping a `Context` early (without `release_request`) and the
    /// defensive `needs_cleanup` flag in `Kept::start_request` must both
    /// sweep dirty caches before the next request runs.
    #[test]
    fn early_drop_and_needs_cleanup_defensive_sweep() {
        let registry = Arc::new(Registry::default());
        let mut isolate = Isolate::new(Arc::clone(&registry));
        isolate.keep_classes();

        let shared = compile("<?php function get_k() { return K_EARLY; }", &registry);
        let r1 = compile("<?php if (get_k() !== 'v1') { exit(3); }", &registry);
        let r2 = compile(
            "<?php
            $failed = false;
            try { get_k(); } catch (Error $e) { $failed = ($e->getMessage() === 'Undefined constant \"K_EARLY\"'); }
            if (!$failed) { exit(4); }",
            &registry,
        );

        // Warm get_k in R1.
        {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            p8_runtime::ext::Ctx::define(&mut cx, b"K_EARLY", p8_runtime::value::Value::str("v1"));
            for f in &shared.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            assert_eq!(cx.run_main(Arc::clone(&r1.main)), 0);
        }

        // Simulate an early-dropped Context that dirtied a kept closure's site
        // without reaching `release_request`.
        {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in &shared.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            let idx = cx.codes().iter().position(|c| c.name.as_bytes() == b"get_k").expect("get_k");
            let clo = cx.closure_at(idx as u32);
            cx.const_sites.push(p8_runtime::value::Value::int(999));
            clo.mark_dirty(crate::sites::DIRTY_SITES);
            clo.sites[0].set(Some(crate::sites::Site::Constant(0)));
            // Drop cx WITHOUT calling run_main / release_request!
        }

        // Next request must not see the stale constant.
        {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in &shared.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            assert_eq!(cx.run_main(Arc::clone(&r2.main)), 0);
        }

        // Also exercise Kept::start_request's defensive needs_cleanup sweep directly.
        {
            let idx = isolate.kept.codes().iter().position(|c| c.name.as_bytes() == b"get_k").expect("get_k");
            isolate.kept.closures[idx].mark_dirty(crate::sites::DIRTY_SITES);
            isolate.kept.closures[idx].sites[0].set(Some(crate::sites::Site::Constant(0)));
            isolate.kept.needs_cleanup = true;
        }
        {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in &shared.functions {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            assert_eq!(cx.run_main(Arc::clone(&r2.main)), 0);
        }
    }

    /// Heavy `eval()` closures are reset back to `unbuilt` at request end,
    /// and a kept function that reads a property of a non-kept (`eval()`)
    /// class has its `props` swept while a kept function touching only kept
    /// classes keeps its warm `PropSite`.
    #[test]
    fn eval_closures_are_dropped_and_ephemeral_props_are_cleared() {
        let registry = Arc::new(Registry::default());
        let mut isolate = Isolate::new(Arc::clone(&registry));
        isolate.keep_classes();

        let kept_prog = compile(
            "<?php
            class KeptObj { public $x = 7; }
            function read_kept($o) { return $o->x; }
            function read_any($o) { return $o->x; }",
            &registry,
        );
        let eval_file = format!("t.php(1){}", super::EVALED);
        let eval_src = "<?php
            class EvalObj { public $x = 42; public function m() { return $this->x; } }
            function eval_fn() { return (new EvalObj)->m(); }";
        let eval_prog = {
            let arena = bumpalo::Bump::new();
            let mut parser = p8_syntax::parser::Parser::new(p8_syntax::lexer::Lexer::new(eval_src.as_bytes()), &arena);
            let parsed = parser.parse_program();
            assert!(parsed.errors.is_empty());
            let mut compiler = p8_compiler::Compiler::new(eval_src.as_bytes(), &eval_file, &registry);
            compiler.eval = true;
            compiler.compile(parsed.statements).expect("compiles eval")
        };
        let main = compile(
            "<?php
            if (read_kept(new KeptObj) !== 7) { exit(3); }
            if (read_any(new EvalObj) !== 42) { exit(4); }
            if (eval_fn() !== 42) { exit(5); }",
            &registry,
        );

        let (eval_fn_weak, eval_m_weak, read_kept_i, read_any_i) = {
            let mut host = Sink;
            let mut cx = isolate.new_context(&mut host);
            for f in kept_prog.functions.iter().chain(&eval_prog.functions) {
                cx.declare(Arc::clone(f)).expect("declares");
            }
            cx.declare_classes(&kept_prog.classes);
            cx.binding_file = Some(std::rc::Rc::from(&*eval_file));
            for def in &eval_prog.classes {
                cx.declare_class(def).expect("eval class");
            }
            cx.binding_file = None;
            // Grab weak handles to eval closures after running? First verify they
            // are materialized during the run, then dropped by release_request.
            assert_eq!(cx.run_main(Arc::clone(&main.main)), 0);
            let eval_fn_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"eval_fn").expect("eval_fn");
            let eval_m_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"m").expect("EvalObj::m");
            let read_kept_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"read_kept").expect("read_kept");
            let read_any_i = cx.codes().iter().position(|c| c.name.as_bytes() == b"read_any").expect("read_any");
            // Eval closure slots were reset back to `unbuilt` at release_request.
            assert!(std::rc::Rc::ptr_eq(&cx.closures[eval_fn_i], &cx.isolate.unbuilt), "eval_fn reset to unbuilt");
            assert!(std::rc::Rc::ptr_eq(&cx.closures[eval_m_i], &cx.isolate.unbuilt), "EvalObj::m reset to unbuilt");
            // Kept-only reader kept its PropSite; eval-object reader had props swept.
            assert!(cx.closures[read_kept_i].props.iter().any(|p| p.get().class != 0), "kept PropSite retained");
            assert!(cx.closures[read_any_i].props.iter().all(|p| p.get().class == 0), "ephemeral PropSite swept");
            (std::rc::Rc::downgrade(&cx.closures[eval_fn_i]), std::rc::Rc::downgrade(&cx.closures[eval_m_i]), read_kept_i, read_any_i)
        };
        // Both weak pointers point to `isolate.unbuilt` (still alive), and neither
        // eval index remains in `kept.materialized`.
        assert!(eval_fn_weak.upgrade().is_some_and(|c| std::rc::Rc::ptr_eq(&c, &isolate.unbuilt)));
        assert!(eval_m_weak.upgrade().is_some_and(|c| std::rc::Rc::ptr_eq(&c, &isolate.unbuilt)));
        assert!(isolate.kept.materialized.contains(&(read_kept_i as u32)));
        assert!(isolate.kept.materialized.contains(&(read_any_i as u32)));
        assert_eq!(isolate.kept.materialized.len(), 2, "eval indices removed from materialized");
    }
}
