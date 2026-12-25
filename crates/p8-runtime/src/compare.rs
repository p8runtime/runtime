//! Comparing two values as PHP does (zend_compare, zend_is_identical):
//! what the two decide by themselves is `Value::compare_in_place`'s and
//! `Value::identical_in_place`'s; here is the rest, which walks arrays and
//! objects, runs an object's `__toString()` beside a string, gives PHP's
//! notice for one beside a number, and stops at a value that contains
//! itself.
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_operators.c (zend_compare),
//! $PHP_SRC_PATH/Zend/zend_object_handlers.c (zend_std_compare_objects),
//! $PHP_SRC_PATH/Zend/zend_hash.c (zend_hash_compare).

use crate::array::PhpArray;
use crate::ext::{Ctx, Throw};
use crate::object::{Object, Slot};
use crate::string::PhpStr;
use crate::value::Value;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;

/// `a <=> b`. None for two values that cannot be compared (objects of two
/// classes, arrays with other keys), which are unequal, and neither less
/// nor greater: `<=>` says 1.
#[inline]
pub fn order(ctx: &mut dyn Ctx, a: &Value, b: &Value) -> Result<Option<Ordering>, Throw> {
    match a.compare_in_place(b) {
        Some(o) => Ok(o),
        None => Walk::new(Some(ctx)).order(&a.deref(), &b.deref()).map_err(Halt::thrown),
    }
}

/// `order` with no Ctx, for two that `compare_in_place` left: None when it
/// takes one (an object to be cast, a value inside itself), and then
/// nothing was run or said.
pub fn order_alone(a: &Value, b: &Value) -> Option<Option<Ordering>> {
    Walk::new(None).order(&a.deref(), &b.deref()).ok()
}

/// `a == b`.
#[inline]
pub fn equal(ctx: &mut dyn Ctx, a: &Value, b: &Value) -> Result<bool, Throw> {
    match a.equal_in_place(b) {
        Some(same) => Ok(same),
        None => Ok(order(ctx, a, b)? == Some(Ordering::Equal)),
    }
}

/// `a === b`.
#[inline]
pub fn identical(ctx: &mut dyn Ctx, a: &Value, b: &Value) -> Result<bool, Throw> {
    match a.identical_in_place(b) {
        Some(same) => Ok(same),
        None => Walk::new(Some(ctx)).identical(&a.deref(), &b.deref()).map_err(Halt::thrown),
    }
}

/// `identical` with no Ctx, as `order_alone`.
pub fn identical_alone(a: &Value, b: &Value) -> Option<bool> {
    Walk::new(None).identical(&a.deref(), &b.deref()).ok()
}

/// Why a comparison stopped.
enum Halt {
    /// What a `__toString()` threw, or the error for a value inside itself.
    Threw(Throw),
    /// It takes a Ctx, and has none.
    NoCtx,
}

impl From<Throw> for Halt {
    fn from(t: Throw) -> Self {
        Halt::Threw(t)
    }
}

impl Halt {
    /// The Throw of a walk that has a Ctx.
    fn thrown(self) -> Throw {
        match self {
            Halt::Threw(t) => t,
            Halt::NoCtx => unreachable!("a walk with a Ctx goes on to the end"),
        }
    }
}

/// One comparison, and the arrays and objects of its left side it is in.
struct Walk<'c> {
    ctx: Option<&'c mut dyn Ctx>,
    path: Vec<usize>,
    /// Those of `path` from the `NEAR`th on, once it is that long.
    far: HashSet<usize>,
}

/// How many levels are looked through one by one for one met again.
const NEAR: usize = 16;

impl<'c> Walk<'c> {
    #[cold]
    #[inline(never)]
    fn new(ctx: Option<&'c mut dyn Ctx>) -> Walk<'c> {
        Walk { ctx, path: Vec::new(), far: HashSet::new() }
    }

    fn ctx(&mut self) -> Result<&mut (dyn Ctx + 'c), Halt> {
        self.ctx.as_deref_mut().ok_or(Halt::NoCtx)
    }

    /// Into the array or object at `at` (its address); Err when the walk
    /// is in it already.
    fn enter<T>(&mut self, at: *const T) -> Result<(), Halt> {
        let at = at as usize;
        let near = &self.path[..self.path.len().min(NEAR)];
        if near.contains(&at) || self.path.len() >= NEAR && !self.far.insert(at) {
            return Err(self.ctx()?.throw("Error", "Nesting level too deep - recursive dependency?".into()).into());
        }
        self.path.push(at);
        Ok(())
    }

    fn leave(&mut self) {
        let at = self.path.pop().expect("entered");
        if self.path.len() >= NEAR {
            self.far.remove(&at);
        }
    }

    /// Two elements or properties. (Copies when they are walked: PHP code
    /// a `__toString()` runs may change where they came from.)
    fn pair(&mut self, a: &Value, b: &Value) -> Result<Option<Ordering>, Halt> {
        match a.compare_in_place(b) {
            Some(o) => Ok(o),
            None => self.order(&a.deref(), &b.deref()),
        }
    }

    /// Two values that `compare_in_place` left, no references.
    fn order(&mut self, a: &Value, b: &Value) -> Result<Option<Ordering>, Halt> {
        if let (Some(x), Some(y)) = (a.as_array(), b.as_array()) {
            self.enter(std::ptr::from_ref(x))?;
            let o = self.arrays(x, y)?;
            self.leave();
            return Ok(o);
        }
        match (a.as_object(), b.as_object()) {
            (Some(x), Some(y)) => {
                self.enter(Rc::as_ptr(x))?;
                let o = self.objects(x, y)?;
                self.leave();
                Ok(o)
            }
            (Some(x), None) => Ok(match self.cast(x, b)? {
                Some(x) => x.compare_in_place(b).flatten(),
                None => Some(Ordering::Greater),
            }),
            (None, Some(y)) => Ok(match self.cast(y, a)? {
                Some(y) => a.compare_in_place(&y).flatten(),
                None => Some(Ordering::Less),
            }),
            (None, None) => unreachable!("compared in place"),
        }
    }

    /// zend_compare_arrays: by count, then by the left's keys in order;
    /// None when a key of the left is missing on the right.
    fn arrays(&mut self, a: &PhpArray, b: &PhpArray) -> Result<Option<Ordering>, Halt> {
        match a.len().cmp(&b.len()) {
            Ordering::Equal => self.elements(a, b),
            unequal => Ok(Some(unequal)),
        }
    }

    fn elements(&mut self, a: &PhpArray, b: &PhpArray) -> Result<Option<Ordering>, Halt> {
        for (key, value) in a.iter() {
            let Some(theirs) = b.get(&key) else { return Ok(None) };
            match self.pair(value, theirs)? {
                Some(Ordering::Equal) => {}
                unequal => return Ok(unequal),
            }
        }
        Ok(Some(Ordering::Equal))
    }

    /// Two objects of one class, property by property. With properties
    /// added at run time PHP compares the two as arrays: by count first,
    /// and those not initialised are not there.
    fn objects(&mut self, a: &Rc<Object>, b: &Rc<Object>) -> Result<Option<Ordering>, Halt> {
        // (Copies, as in `pair`.)
        let added = |o: &Rc<Object>| (!o.dynamic().is_empty()).then(|| o.dynamic().clone());
        let (x, y) = (added(a), added(b));
        let as_arrays = x.is_some() || y.is_some();
        if as_arrays {
            let count = |o: &Rc<Object>, more: &Option<PhpArray>| o.slots().iter().filter(|s| !s.peek(Value::is_undef)).count() + more.as_ref().map_or(0, PhpArray::len);
            match count(a, &x).cmp(&count(b, &y)) {
                Ordering::Equal => {}
                unequal => return Ok(Some(unequal)),
            }
        }
        for (p, q) in a.slots().iter().zip(b.slots().iter()) {
            let (p, q) = (p.cloned(), q.cloned());
            match (p.is_undef(), q.is_undef()) {
                (true, true) => continue,
                (true, false) if as_arrays => continue,
                (false, false) => {}
                _ => return Ok(None),
            }
            match self.pair(&p, &q)? {
                Some(Ordering::Equal) => {}
                unequal => return Ok(unequal),
            }
        }
        match (x, y) {
            (Some(x), Some(y)) => self.elements(&x, &y),
            (Some(_), None) => Ok(None),
            _ => Ok(Some(Ordering::Equal)),
        }
    }

    /// `o` as the type of `other`, a number or a string; None for one that
    /// is no string (it is the greater).
    fn cast(&mut self, o: &Rc<Object>, other: &Value) -> Result<Option<Value>, Halt> {
        if other.is_str() && o.class.method(b"__tostring").is_none() {
            return Ok(None);
        }
        // (Before anything is said or run.)
        let ctx = self.ctx()?;
        if !ctx.registers_lent() {
            return Err(ctx.run_again_lent().into());
        }
        if other.is_str() {
            let method = Value::array(PhpArray::from_list(vec![Value::object(Rc::clone(o)), Value::str("__toString")]));
            return Ok(Some(Value::str(ctx.call(&method, &mut [])?.to_php_string().unwrap_or_else(PhpStr::empty))));
        }
        let (name, one) = if other.as_int().is_some() { ("int", Value::int(1)) } else { ("float", Value::float(1.0)) };
        ctx.notice(&format!("Object of class {} could not be converted to {name}", String::from_utf8_lossy(o.class.name.as_bytes())));
        Ok(Some(one))
    }

    /// Two arrays that `identical_in_place` left: the same keys in the same
    /// order, with identical values.
    fn identical(&mut self, a: &Value, b: &Value) -> Result<bool, Halt> {
        let (Some(a), Some(b)) = (a.as_array(), b.as_array()) else { unreachable!("two arrays") };
        self.enter(std::ptr::from_ref(a))?;
        for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()) {
            let same = ka == kb
                && match va.identical_in_place(vb) {
                    Some(same) => same,
                    None => self.identical(&va.deref(), &vb.deref())?,
                };
            if !same {
                self.leave();
                return Ok(false);
            }
        }
        self.leave();
        Ok(true)
    }
}
