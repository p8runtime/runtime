//! What a server's isolate keeps of the code its requests declared: each
//! function's index, and the classes linked, so that a later request that
//! declares the same class takes it instead of linking it again.
//!
//! A request sees nothing of this. Every name a declaration has is still
//! looked up, in PHP's order, before a kept class is thought of; a class
//! is one of the request's only once its declaration ran; and a kept
//! class's static properties start each request as declared.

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
    /// The classes, by their declaration's address.
    classes: HashMap<usize, Vec<Linked>>,
    /// Those with static properties of their own.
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

/// The most functions kept. Code that is new in every request (eval's)
/// would grow the table without end: past this it starts over.
const MOST: usize = 1 << 17;

impl Kept {
    pub(crate) fn codes(&self) -> &[Arc<Function>] {
        &self.codes
    }

    /// The index of `func`, and whether it is new.
    pub(crate) fn add_code(&mut self, func: Arc<Function>) -> (u32, bool) {
        let next = self.codes.len() as u32;
        if self.keep {
            match self.index.entry(Arc::as_ptr(&func) as usize) {
                Entry::Occupied(e) => return (*e.get(), false),
                Entry::Vacant(e) => e.insert(next),
            };
        }
        self.codes.push(func);
        (next, true)
    }

    /// The class `def` was linked to with these very bases.
    pub(crate) fn find(&self, def: &Arc<ClassDef>, bases: &Bases) -> Option<Rc<Class>> {
        let linked = self.classes.get(&(Arc::as_ptr(def) as usize))?;
        linked.iter().find(|l| bases.ids().eq(l.bases.iter().copied())).map(|l| Rc::clone(&l.class))
    }

    /// `def` was linked to `class`.
    pub(crate) fn add_class(&mut self, def: &Arc<ClassDef>, bases: &Bases, class: &Rc<Class>) {
        if !self.keep {
            return;
        }
        if class.statics.values().any(|s| s.declaring == class.lower) {
            self.with_statics.push(Rc::clone(class));
        }
        let linked = Linked { _def: Arc::clone(def), bases: bases.ids().collect(), class: Rc::clone(class) };
        self.classes.entry(Arc::as_ptr(def) as usize).or_default().push(linked);
    }

    /// A request is about to start, and no context is left of the last.
    pub(crate) fn start_request(&mut self) {
        if !self.keep || self.codes.len() > MOST {
            self.codes.clear();
            self.index.clear();
            self.classes.clear();
            self.with_statics.clear();
            return;
        }
        // (An inherited one is its declaring class's cell.)
        for class in &self.with_statics {
            for s in class.statics.values().filter(|s| s.declaring == class.lower) {
                s.reset();
            }
        }
    }
}
