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
            self.evaled += usize::from(func.file.ends_with(EVALED));
        }
        self.codes.push(func);
        (next, true)
    }

    /// The class `def` was linked to with these very bases.
    pub(crate) fn find(&self, def: &Arc<ClassDef>, bases: &Bases) -> Option<Rc<Class>> {
        let linked = self.classes.get(&(Arc::as_ptr(def) as usize))?;
        linked.iter().find(|l| bases.ids().eq(l.bases.iter().copied())).map(|l| Rc::clone(&l.class))
    }

    /// `def`, in `file`, was linked to `class`.
    pub(crate) fn add_class(&mut self, def: &Arc<ClassDef>, file: &str, bases: &Bases, class: &Rc<Class>) {
        if !self.keep {
            return;
        }
        if class.statics.values().any(|s| s.declaring == class.lower) {
            self.with_statics.push(Rc::clone(class));
        }
        let linked = Linked { _def: Arc::clone(def), bases: bases.ids().collect(), class: Rc::clone(class) };
        self.classes.entry(Arc::as_ptr(def) as usize).or_default().push(linked);
        self.linked += 1;
        self.evaled += usize::from(file.ends_with(EVALED));
    }

    /// Let go of all of it (no context may live).
    pub(crate) fn clear(&mut self) {
        self.codes.clear();
        self.index.clear();
        self.copies.clear();
        self.classes.clear();
        self.with_statics.clear();
        (self.linked, self.evaled) = (0, 0);
    }

    /// A request is about to start, and no context is left of the last.
    pub(crate) fn start_request(&mut self) {
        if !self.keep || self.codes.len() + self.linked > MOST || self.evaled > MOST_EVALED {
            return self.clear();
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
        for n in 0..=MOST_EVALED {
            assert_eq!(kept.codes().len(), n);
            let program = compile("<?php function f() {}", &registry);
            let mut f = Arc::try_unwrap(program.functions.into_iter().next().expect("f")).unwrap_or_else(|_| panic!("held only here"));
            f.file = format!("t.php(1){}", super::EVALED).into();
            kept.add_code(Arc::new(f));
            if n < MOST_EVALED {
                kept.start_request();
            }
        }
        kept.start_request();
        assert_eq!(kept.codes().len(), 0);
    }
}
