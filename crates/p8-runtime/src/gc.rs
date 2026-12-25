//! Finding garbage cycles (gc_collect_cycles): objects only other garbage
//! refers to, which reference counting never frees.
//!
//! The graph is the live objects and the arrays, references and native
//! state ([`NativeData`]) reachable from them. A node's count minus the
//! references from other nodes is how many come from outside (registers,
//! globals); nodes with any, and what they reach, are alive. The rest is
//! garbage. A reference kept where the walk can't see only makes more
//! nodes look alive: nothing reachable is ever counted as garbage, as long
//! as no native state lists a handle it does not hold.
//!
//! Resources are not nodes, as in PHP: one that only garbage held closes
//! when that garbage goes, by its count.
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_gc.c (the same trial deletion, here
//! over every live object at once)

use crate::array::PhpArray;
use crate::object::{CLASS_RESOURCE, Ids, NativeData, Object, Slot};
use crate::value::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

enum Node {
    Object(Rc<Object>),
    Array(Rc<PhpArray>),
    Cell(Rc<RefCell<Value>>),
    /// An object's native state (clones of the object may share it), or
    /// what several of those share (PDO's connection).
    Native(Rc<dyn NativeData>),
}

/// The counted handles something holds: what [`NativeData::holds`] fills.
#[derive(Default)]
pub struct Holds(Vec<Node>, /* resources too */ bool);

impl Holds {
    /// A value (one that holds nothing counted here, a string say, adds
    /// nothing).
    pub fn value(&mut self, v: &Value) {
        if let Some(o) = v.as_object() {
            self.object(o);
        } else if let Some(a) = v.cloned_array() {
            self.0.push(Node::Array(a));
        } else if let Some(c) = v.cloned_reference() {
            self.0.push(Node::Cell(c));
        }
    }

    pub fn values<'v>(&mut self, values: impl IntoIterator<Item = &'v Value>) {
        for v in values {
            self.value(v);
        }
    }

    pub fn object(&mut self, o: &Rc<Object>) {
        if self.1 || o.class.flags & CLASS_RESOURCE == 0 {
            self.0.push(Node::Object(Rc::clone(o)));
        }
    }

    pub fn array(&mut self, a: &Rc<PhpArray>) {
        self.0.push(Node::Array(Rc::clone(a)));
    }

    pub fn cell(&mut self, c: &Rc<RefCell<Value>>) {
        self.0.push(Node::Cell(Rc::clone(c)));
    }

    /// State this one shares with others: it lists what it holds itself.
    pub fn shared(&mut self, d: &Rc<impl NativeData>) {
        let d: Rc<dyn NativeData> = Rc::clone(d) as _;
        self.0.push(Node::Native(d));
    }
}

impl Node {
    fn key(&self) -> usize {
        match self {
            Node::Object(o) => Rc::as_ptr(o) as *const u8 as usize,
            Node::Array(a) => Rc::as_ptr(a) as *const u8 as usize,
            Node::Cell(c) => Rc::as_ptr(c) as *const u8 as usize,
            Node::Native(d) => Rc::as_ptr(d) as *const u8 as usize,
        }
    }

    fn strong(&self) -> usize {
        match self {
            Node::Object(o) => Rc::strong_count(o),
            Node::Array(a) => Rc::strong_count(a),
            Node::Cell(c) => Rc::strong_count(c),
            Node::Native(d) => Rc::strong_count(d),
        }
    }

    /// The nodes this one refers to.
    fn children(&self, out: &mut Holds) {
        match self {
            Node::Object(o) => {
                for c in o.slots() {
                    c.peek(|v| out.value(v));
                }
                out.values(o.dynamic().values());
                if let Some(l) = o.lazy_info().as_ref() {
                    out.value(&l.initializer);
                    if let Some(i) = &l.instance {
                        out.object(i);
                    }
                }
                if let Some(d) = &o.data {
                    out.0.push(Node::Native(Rc::clone(&d.0)));
                }
            }
            Node::Array(a) => out.values(a.values()),
            // (Being written right now: what it holds looks alive.)
            Node::Cell(c) => {
                if let Ok(v) = c.try_borrow() {
                    out.value(&v);
                }
            }
            Node::Native(d) => d.holds(out),
        }
    }
}

/// What only garbage cycles hold: the objects, oldest first, the
/// references and native state, and how many values (objects and arrays)
/// there are in all.
pub struct Garbage {
    pub objects: Vec<Rc<Object>>,
    cells: Vec<Rc<RefCell<Value>>>,
    natives: Vec<Rc<dyn NativeData>>,
    pub count: usize,
}

impl Garbage {
    /// Breaks every cycle, so that all of it is freed: the objects'
    /// properties go, the references empty, the native state lets go of
    /// what it holds. No destructor runs any more.
    pub fn free(self) {
        // (All marked first: what goes with one object may be another.)
        for o in &self.objects {
            o.destructed.set(true);
        }
        for o in &self.objects {
            clear(o);
        }
        for d in &self.natives {
            d.release();
        }
        for c in &self.cells {
            drop(c.replace(Value::NULL));
        }
    }
}

/// The end of a request, once its last PHP code has run: every object and
/// resource still alive lets go of all it holds, oldest first, whoever
/// refers to it, as PHP empties its object table
/// (zend_objects_store_free_object_storage). No destructor runs any more:
/// one still due was left so by a fatal error.
///
/// All of them are held here until every one is empty, so none is freed
/// from inside another: a list of a million objects takes no more of the
/// native stack than one object.
pub fn empty_all(ids: &Ids, resources: &Ids) {
    let mut live = ids.all_live();
    live.extend(resources.all_live());
    drop(ids.take_pending());
    for o in &live {
        o.destructed.set(true);
    }
    for o in &live {
        clear(o);
        if let Some(d) = &o.data {
            d.0.release();
        }
    }
}

/// The same when the host keeps some of the request's values: only what
/// nothing outside refers to is emptied.
pub fn empty_unreachable(ids: &Ids, resources: &Ids) {
    // (Letting go of an object whose destructor was due may bring the next.)
    while ids.has_pending() {
        drop(ids.take_pending());
    }
    let mut live = ids.all_live();
    live.extend(resources.all_live());
    if !live.is_empty() {
        cycles(live, true).free();
    }
    while ids.has_pending() {
        drop(ids.take_pending());
    }
}

pub fn find_cycles(ids: &Ids) -> Garbage {
    cycles(ids.all_live(), false)
}

fn cycles(live: Vec<Rc<Object>>, resources: bool) -> Garbage {
    let mut nodes: Vec<Node> = Vec::new();
    let mut index: HashMap<usize, usize> = HashMap::new();
    for o in live {
        let n = Node::Object(o);
        index.insert(n.key(), nodes.len());
        nodes.push(n);
    }
    // Walk out from the objects, numbering each node once.
    let mut edges: Vec<Vec<usize>> = Vec::new();
    let mut i = 0;
    let mut kids = Holds(Vec::new(), resources);
    while i < nodes.len() {
        nodes[i].children(&mut kids);
        let mut out = Vec::with_capacity(kids.0.len());
        for k in kids.0.drain(..) {
            let key = k.key();
            let j = match index.get(&key) {
                Some(&j) => j,
                None => {
                    let j = nodes.len();
                    index.insert(key, j);
                    nodes.push(k);
                    j
                }
            };
            out.push(j);
        }
        edges.push(out);
        i += 1;
    }
    // References from outside the graph: the count less this walk's own
    // hold and the references from other nodes.
    let mut outside: Vec<i64> = nodes.iter().map(|n| n.strong() as i64 - 1).collect();
    for out in &edges {
        for &j in out {
            outside[j] -= 1;
        }
    }
    // Alive: reachable from a node referred to from outside.
    let mut alive = vec![false; nodes.len()];
    let mut stack: Vec<usize> = (0..nodes.len()).filter(|&i| outside[i] > 0).collect();
    while let Some(i) = stack.pop() {
        if alive[i] {
            continue;
        }
        alive[i] = true;
        stack.extend(edges[i].iter().copied().filter(|&j| !alive[j]));
    }
    let mut garbage = Garbage { objects: Vec::new(), cells: Vec::new(), natives: Vec::new(), count: 0 };
    for (i, n) in nodes.into_iter().enumerate() {
        if alive[i] {
            continue;
        }
        match n {
            Node::Object(o) => {
                garbage.count += 1;
                garbage.objects.push(o);
            }
            // (PHP's empty array is one constant, never counted.)
            Node::Array(a) => garbage.count += usize::from(!a.is_empty()),
            Node::Cell(c) => garbage.cells.push(c),
            Node::Native(d) => garbage.natives.push(d),
        }
    }
    garbage.objects.sort_by_key(|o| o.id);
    garbage
}

/// A garbage object's properties go.
fn clear(o: &Object) {
    // (The slots stay, Undef: their number is the class's.)
    let slots: Vec<Value> = o.slots().iter().map(|c| c.replace(Value::UNDEF)).collect();
    let dynamic = o.take_dynamic();
    let lazy = o.take_lazy_info();
    drop((slots, dynamic, lazy));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Key;
    use crate::object::{Class, Ids};
    use crate::string::PhpStr;

    fn class() -> Rc<Class> {
        Rc::new(Class::stub("stdClass"))
    }

    fn link(from: &Rc<Object>, to: &Rc<Object>, name: &str) {
        from.dynamic_mut().insert(Key::from_string(PhpStr::from(name)), Value::object(Rc::clone(to)));
    }

    #[test]
    fn a_cycle_nothing_else_holds_is_garbage() {
        let ids = Rc::new(Ids::default());
        let c = class();
        let a = Object::new(Rc::clone(&c), &ids);
        let b = Object::new(Rc::clone(&c), &ids);
        link(&a, &b, "b");
        link(&b, &a, "a");
        // Held from outside: alive.
        let g = find_cycles(&ids);
        assert!(g.objects.is_empty());
        // Only the cycle holds them.
        let (wa, wb) = (Rc::downgrade(&a), Rc::downgrade(&b));
        drop((a, b));
        let g = find_cycles(&ids);
        assert_eq!(g.objects.len(), 2);
        g.free();
        assert!(wa.upgrade().is_none() && wb.upgrade().is_none());
    }

    #[derive(Default)]
    struct Bag(RefCell<Vec<Value>>);

    impl NativeData for Bag {
        fn holds(&self, out: &mut Holds) {
            if let Ok(values) = self.0.try_borrow() {
                out.values(&*values);
            }
        }

        fn release(&self) {
            drop(self.0.take());
        }
    }

    fn put(o: &Object, v: Value) {
        o.native::<Bag>().expect("a bag").0.borrow_mut().push(v);
    }

    #[test]
    fn a_cycle_through_native_state_is_garbage_once_nothing_else_holds_it() {
        let ids = Rc::new(Ids::default());
        let bag = || Object::with_data(class(), &ids, Some(Rc::new(Bag::default())));
        // Through an array and a reference in the state, and itself.
        let (a, b) = (bag(), bag());
        put(&a, Value::array(PhpArray::from_list(vec![Value::object(Rc::clone(&b))])));
        put(&b, Value::new_reference(Value::object(Rc::clone(&a))));
        put(&b, Value::object(Rc::clone(&b)));
        // A clone shares the state: what it holds is still held once.
        let twin = a.copy();
        assert!(find_cycles(&ids).objects.is_empty());
        let weak = [Rc::downgrade(&a), Rc::downgrade(&b), Rc::downgrade(&twin)];
        drop(a);
        // (The twin alone keeps the state, and so all of it.)
        assert!(find_cycles(&ids).objects.is_empty());
        put(&b, Value::object(Rc::clone(&twin)));
        drop(b);
        assert!(find_cycles(&ids).objects.is_empty());
        drop(twin);
        let g = find_cycles(&ids);
        assert_eq!((g.objects.len(), g.count), (3, 4));
        g.free();
        assert!(weak.iter().all(|w| w.upgrade().is_none()));
    }

    #[test]
    fn state_in_use_keeps_what_it_holds() {
        let ids = Rc::new(Ids::default());
        let a = Object::with_data(class(), &ids, Some(Rc::new(Bag::default())));
        put(&a, Value::object(Rc::clone(&a)));
        let data = Rc::clone(&a.data.as_ref().expect("state").0);
        drop(a);
        // (The handle taken above is one from outside too.)
        assert!(find_cycles(&ids).objects.is_empty());
        drop(data);
        assert_eq!(find_cycles(&ids).objects.len(), 1);
    }

    #[test]
    fn what_a_live_object_reaches_is_alive() {
        let ids = Rc::new(Ids::default());
        let c = class();
        let root = Object::new(Rc::clone(&c), &ids);
        let a = Object::new(Rc::clone(&c), &ids);
        let b = Object::new(Rc::clone(&c), &ids);
        link(&root, &a, "a");
        link(&a, &b, "b");
        link(&b, &a, "a");
        drop((a, b));
        assert!(find_cycles(&ids).objects.is_empty());
        // Through an array and a reference too.
        let arr = Rc::new(crate::array::PhpArray::from_list(vec![Value::object(Rc::clone(&root))]));
        let cell = Rc::new(RefCell::new(Value::array(Rc::clone(&arr))));
        link(&root, &root, "self");
        root.dynamic_mut().insert(Key::from_string(PhpStr::from("r")), Value::reference(Rc::clone(&cell)));
        drop((arr, cell));
        assert!(find_cycles(&ids).objects.is_empty());
        drop(root);
        assert_eq!(find_cycles(&ids).objects.len(), 3);
    }
}
