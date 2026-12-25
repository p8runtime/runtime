//! The v2 value: scalars held inline, strings and arrays shared until
//! written, a PHP reference (`&`) only where a variable is one. Conversions
//! and comparisons follow zend_operators.c for PHP 8.4. Objects and
//! resources join with the class model (milestone M4).
//!
//! `Value` is a newtype over a private `Repr`: nothing outside this file
//! can name a variant, so the accessor API below is the only way in and
//! the compiler (not a grep) keeps it that way.

use crate::array::PhpArray;
use crate::object::Object;
use crate::string::{IStr, PhpStr, StrHead};
use crate::numeric::{Number, leading_numeric, numeric_string};
use crate::number::{Precision, dval_to_lval, float_to_string};
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt;
use std::mem::{self, ManuallyDrop};
use std::rc::Rc;

/// A PHP value: 16 bytes, a tag and a payload, as a zval.
pub struct Value(Repr);

/// A handle inside the representation: the `Rc` (a string's, an array's,
/// a reference's, an object's) with no drop glue of its own, so that
/// `Repr` has none either and the one place a value is let go of is
/// [`Value`]'s `Drop`: a tag test inline, and only a value holding memory
/// makes the call that decrements and frees (PHP's `zval_ptr_dtor_nogc`:
/// `Z_REFCOUNTED`, then `i_zval_ptr_dtor`). Without this, every drop of a
/// value was the generic glue of a four-`Rc` enum, which the compiler
/// kept out of line (one call per value dropped, plain ones included:
/// 2.2M calls, 26M instructions, on one WordPress page).
///
/// Reading through it is free (`Deref`); consuming it is
/// `ManuallyDrop::into_inner`, which the release paths below do, and
/// nothing else may drop a heap `Repr` (it would leak): `Value` does.
type Handle<T> = ManuallyDrop<T>;

/// The representation. The values that hold nothing to release come
/// first (tags 0..=5) and the ones holding memory after, so "is there
/// anything to release" is one compare of the tag (PHP's
/// `Z_REFCOUNTED`): what `Drop` and `is_plain` test.
///
/// `repr(u64)` with explicit discriminants makes the tag a word with
/// exactly these values (the reference's primitive-representation
/// layout), so `is_plain` is `tag < 6` by definition, not by codegen.
/// A word, not a byte: the value is then two words with no padding, and
/// a copy of one is two moves. With a byte tag the seven bytes after it
/// are padding the compiler copies field by field (four more loads and
/// stores, through the stack, on every register copy).
///
/// # Invariant: one word in every variant (#391, #394)
///
/// Every variant holds exactly one 8-byte scalar at offset 8: the plain
/// ones an `i64` (an int, a float's bits by `to_bits`, a bool as 0 or 1,
/// a zero word for null and undefined), the program-memory string a
/// pointer, the heap ones an `Rc`'s pointer. rustc's ABI then treats the
/// value as a scalar pair: passed and returned in two registers, copied
/// as two moves. One variant with no payload, a narrower one (`f64` is a
/// float register class, `bool` a byte) or two fields, and the whole enum
/// becomes an aggregate, returned through a stack slot and reloaded as
/// 16 bytes after two 8-byte stores: a store-forwarding stall on every
/// copy (`assign` 34 cycles per iteration, against 19 with this layout,
/// #391). `tests::value_is_a_scalar_pair` guards it.
#[repr(u64)]
enum Repr {
    /// The word is 0 (only read through the tag).
    Null(i64) = 0,
    /// 0 or 1.
    Bool(i64) = 1,
    Int(i64) = 2,
    /// The float's bits (`f64::to_bits`): an `f64` payload would be of
    /// another register class, and break the scalar pair.
    Float(i64) = 3,
    /// A variable never assigned (only in registers; reads warn and give
    /// null). The word is 0.
    Undef(i64) = 4,
    /// A string in program memory (a compiled literal): a plain pointer,
    /// no count to keep, nothing to release (PHP's interned strings,
    /// which `Z_REFCOUNTED` is false for).
    IStr(&'static IStr) = 5,
    Str(Handle<PhpStr>) = 6,
    Array(Handle<Rc<PhpArray>>) = 7,
    /// A PHP reference: the shared cell `$a = &$b` makes.
    Ref(Handle<Rc<RefCell<Value>>>) = 8,
    /// An object: a shared handle (copying the value copies the handle).
    Object(Handle<Rc<Object>>) = 9,
}

/// What a value let go of is left as: plain, so its `Drop` does nothing.
const UNDEF_REPR: Repr = Repr::Undef(0);

/// A value seen as its kind and payload, for the code that dispatches on
/// both (conversions, comparisons): the float and the bool decoded from
/// their words once, here, so the representation stays private to the
/// few functions that copy, release and build.
#[derive(Debug)]
enum V<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Undef,
    IStr(&'static IStr),
    Str(&'a PhpStr),
    Array(&'a Rc<PhpArray>),
    Ref(&'a Rc<RefCell<Value>>),
    Object(&'a Rc<Object>),
}

/// The first tag holding memory: tags below it are plain.
const FIRST_HEAP_TAG: u8 = 6;

/// The tag word of each plain value (`Repr`'s discriminants), for code
/// that reads and writes values as their two words: the native code of a
/// p8-built executable (#402), which touches plain values only. The tag is
/// the first word and the payload the second (`repr(u64)`: the primitive
/// representation's layout); the boundary crate (`p8-native`) checks both
/// against live values before any native code runs.
pub mod tag {
    pub const NULL: u64 = 0;
    pub const BOOL: u64 = 1;
    pub const INT: u64 = 2;
    pub const FLOAT: u64 = 3;
    pub const UNDEF: u64 = 4;
    pub const ISTR: u64 = 5;
    /// Tags at or above this hold memory (a count to keep, a release).
    pub const FIRST_HEAP: u64 = 6;
}
const _: () = assert!(tag::FIRST_HEAP == FIRST_HEAP_TAG as u64);

// The layout the engine is tuned for: a zval's 16 bytes, and `Option<Value>`
// no bigger (the tag's spare values are its `None`).
const _: () = assert!(mem::size_of::<Value>() == 16);
const _: () = assert!(mem::size_of::<Option<Value>>() == 16);
// `Kind` mirrors the tags, so `kind()` is the tag itself except that both
// strings are `Kind::Str` (the program-memory one's tag, the last plain
// one): the heap tags 6..=9 keep their numbers but for Str's.
const _: () = {
    assert!(Kind::Null as u8 == 0);
    assert!(Kind::Bool as u8 == 1);
    assert!(Kind::Int as u8 == 2);
    assert!(Kind::Float as u8 == 3);
    assert!(Kind::Undef as u8 == 4);
    assert!(Kind::Str as u8 == FIRST_HEAP_TAG - 1);
    assert!(Kind::Array as u8 == FIRST_HEAP_TAG + 1);
    assert!(Kind::Ref as u8 == 8);
    assert!(Kind::Object as u8 == 9);
    assert!(mem::size_of::<Kind>() == 1);
};
// A program-memory string is a pointer: Copy, and shared by every thread.
const _: () = {
    const fn shared<T: Sync + 'static>() {}
    shared::<IStr>();
    assert!(mem::size_of::<&'static IStr>() == 8);
};

impl Default for Value {
    /// Null: what `mem::take` leaves.
    #[inline(always)]
    fn default() -> Value {
        Value::NULL
    }
}

impl fmt::Debug for Value {
    /// Through [`V`]: a float as itself, not as its bits.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.view().fmt(f)
    }
}

impl Drop for Value {
    /// Inline, as PHP's `zval_ptr_dtor_nogc`: one compare of the tag, and
    /// nothing else for a plain value (tags 0..=5). A value holding memory
    /// makes one call, out of line, which decrements its count and frees
    /// at zero (`release_heap`: PHP's `i_zval_ptr_dtor`, `GC_DELREF` then
    /// `rc_dtor_func`). The handles have no drop glue of their own
    /// ([`Handle`]), so this is the whole drop: no generic glue jumping
    /// on the type follows it. The `Rc` count still goes the same way at
    /// the same point, so a destructor is queued where it was and the
    /// collector sees the same counts.
    ///
    /// The interpreter's register overwrite (`fast::put`) tests the tag in
    /// the slot itself and releases through [`Value::release`], whose
    /// decrement is inline (measured better there, #324's PR); this is
    /// every other drop of a value: a slot overwritten by `*slot = v`, a
    /// temporary, an array's or an object's values when it goes.
    ///
    /// Being a `Drop` type also keeps a `Value` from being destructured by
    /// move: the `into_*` take the representation with `mem::replace`.
    #[inline(always)]
    fn drop(&mut self) {
        if !self.is_plain() {
            release_heap(&mut self.0);
        }
    }
}

/// A value holding memory is let go of (its `Value` is being dropped):
/// the count's decrement, and the free when this was the last handle.
/// One out-of-line function for every kind of handle, as PHP's
/// `i_zval_ptr_dtor`; what it leaves behind is plain (Undef). The count
/// is read in place, the same way for every kind of handle, so the
/// common case (a shared handle) is the decrement and the tag's store,
/// with nothing moved; only the last handle's free takes the
/// representation out.
#[inline(never)]
fn release_heap(r: &mut Repr) {
    let count = match &*r {
        Repr::Str(s) => s.count(),
        Repr::Array(a) => Rc::strong_count(a),
        Repr::Ref(c) => Rc::strong_count(c),
        Repr::Object(o) => Rc::strong_count(o),
        _ => return,
    };
    if count == 1 {
        free_last(mem::replace(r, UNDEF_REPR));
    } else {
        drop_shared(mem::replace(r, UNDEF_REPR));
    }
}

/// Let go of a representation taken out of its value (see
/// [`Value::release`]): the count read first, the same way for every
/// kind of handle (the `Rc` count, first in its allocation); the free out
/// of line when it is 1, else the decrement alone.
#[inline(always)]
fn release_repr(r: Repr) -> bool {
    let count = match &r {
        Repr::Str(s) => s.count(),
        Repr::Array(a) => Rc::strong_count(a),
        Repr::Ref(c) => Rc::strong_count(c),
        Repr::Object(o) => Rc::strong_count(o),
        _ => return false,
    };
    if count == 1 {
        // A string's free cannot run a destructor.
        let owns = !matches!(r, Repr::Str(_));
        free_last(r);
        owns
    } else {
        drop_shared(r);
        false
    }
}

/// The last handle of a string, array, reference or object goes: its
/// free, out of line, by its kind (PHP's `rc_dtor_func`). The count is
/// known to be 1 here, so each `Rc` drop is the free. An array's values
/// go in one walk of its buffer ([`crate::array::free`]: PHP's `zend_array_destroy`),
/// each a tag test and, for one holding memory, `release_heap`; the
/// buffer then goes back to its pool. (An explicit walk releasing each
/// value with the decrement inline was measured worse on WordPress:
/// +26M instructions over this glue, #361's PR.) An object's drop
/// releases its properties and queues its destructor.
#[cold]
#[inline(never)]
fn free_last(r: Repr) {
    match r {
        Repr::Str(s) => drop(ManuallyDrop::into_inner(s)),
        Repr::Array(a) => {
            crate::counts::bump(crate::counts::Count::ArrayFreed);
            crate::array::free(ManuallyDrop::into_inner(a))
        }
        Repr::Ref(c) => drop(ManuallyDrop::into_inner(c)),
        Repr::Object(o) => drop(ManuallyDrop::into_inner(o)),
        _ => {}
    }
}

/// A shared array made the handle's own before a write (`Value::array_mut`
/// found another holder): the copy, `Rc::make_mut`'s.
#[cold]
#[inline(never)]
fn separate(a: &mut Rc<PhpArray>) {
    Rc::make_mut(a);
}

/// A shared handle's drop: the count was just read and is known not to
/// reach zero, so the `Rc` drop is the decrement alone.
#[inline(always)]
fn drop_shared(r: Repr) {
    match r {
        Repr::Str(s) => drop(ManuallyDrop::into_inner(s)),
        Repr::Array(a) => drop(ManuallyDrop::into_inner(a)),
        Repr::Ref(c) => drop(ManuallyDrop::into_inner(c)),
        Repr::Object(o) => drop(ManuallyDrop::into_inner(o)),
        _ => {}
    }
}

impl Value {
    /// Let go of a value (PHP's `zval_ptr_dtor`): nothing for a plain one;
    /// for one holding memory its count's decrement, inline, and the free
    /// out of line only when this was the last handle (PHP's `GC_DELREF`,
    /// then `rc_dtor_func` at zero). Returns whether a handle that may own
    /// an object went (an array, a reference, an object): the free may
    /// have left a destructor due. A decrement that frees nothing, or a
    /// string's free, cannot have.
    ///
    /// The same as dropping the value, with the decrement inline (the
    /// interpreter's register writes are the hot case), and the answer.
    #[inline(always)]
    pub fn release(mut self) -> bool {
        // (What is left is plain: the drop of `self` that follows tests
        // its tag and does nothing.)
        release_repr(mem::replace(&mut self.0, UNDEF_REPR))
    }

    /// Whether letting this value go frees what it holds: it is the last
    /// handle of a string, an array, a reference or an object (`release`'s
    /// own test of the count). For a caller that hands the free to
    /// another function before it releases: a `release` straight after a
    /// false answer is the decrement alone.
    #[inline(always)]
    pub fn is_last(&self) -> bool {
        match &self.0 {
            Repr::Str(s) => s.count() == 1,
            Repr::Array(a) => Rc::strong_count(a) == 1,
            Repr::Ref(c) => Rc::strong_count(c) == 1,
            Repr::Object(o) => Rc::strong_count(o) == 1,
            _ => false,
        }
    }

    /// Whether `self` is `other` itself: the same scalar (a float by its
    /// bits) or the same handle (one string, array, reference or object,
    /// not equal contents). A register already holding a frame's constant
    /// this way needs no fresh copy of it.
    #[inline(always)]
    pub fn same_handle(&self, other: &Value) -> bool {
        match (&self.0, &other.0) {
            (Repr::Null(_), Repr::Null(_)) | (Repr::Undef(_), Repr::Undef(_)) => true,
            // (A float by its bits: the word is them.)
            (Repr::Bool(a), Repr::Bool(b)) | (Repr::Int(a), Repr::Int(b)) | (Repr::Float(a), Repr::Float(b)) => a == b,
            (Repr::IStr(a), Repr::IStr(b)) => std::ptr::eq(*a, *b),
            (Repr::Str(a), Repr::Str(b)) => PhpStr::ptr_eq(a, b),
            (Repr::Array(a), Repr::Array(b)) => Rc::ptr_eq(a, b),
            (Repr::Ref(a), Repr::Ref(b)) => Rc::ptr_eq(a, b),
            (Repr::Object(a), Repr::Object(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The value as its kind and decoded payload (see [`V`]).
    #[inline(always)]
    fn view(&self) -> V<'_> {
        match &self.0 {
            Repr::Null(_) => V::Null,
            Repr::Bool(w) => V::Bool(*w != 0),
            Repr::Int(w) => V::Int(*w),
            Repr::Float(w) => V::Float(f64::from_bits(*w as u64)),
            Repr::Undef(_) => V::Undef,
            Repr::IStr(s) => V::IStr(s),
            Repr::Str(s) => V::Str(s),
            Repr::Array(a) => V::Array(a),
            Repr::Ref(c) => V::Ref(c),
            Repr::Object(o) => V::Object(o),
        }
    }
}

impl Clone for Value {
    /// Inline: copying a value is on every register move.
    ///
    /// The plain test first (one compare of the tag, as `Drop`'s): the
    /// plain arms then fold into a copy of both words, as every plain
    /// payload is one word (an `i64` or a pointer, which LLVM unifies),
    /// and the heap arms into the count's increment. Written as one match
    /// over all ten, LLVM keeps a ten-entry jump table of it (#353's
    /// finding; #391's layout experiment).
    #[inline(always)]
    fn clone(&self) -> Self {
        if self.is_plain() {
            Value(match self.0 {
                Repr::Null(w) => Repr::Null(w),
                Repr::Bool(w) => Repr::Bool(w),
                Repr::Int(w) => Repr::Int(w),
                Repr::Float(w) => Repr::Float(w),
                Repr::Undef(w) => Repr::Undef(w),
                Repr::IStr(s) => Repr::IStr(s),
                _ => UNDEF_REPR,
            })
        } else {
            Value(match &self.0 {
                Repr::Str(s) => Repr::Str(s.clone()),
                Repr::Array(a) => Repr::Array(a.clone()),
                Repr::Ref(r) => Repr::Ref(r.clone()),
                Repr::Object(o) => Repr::Object(o.clone()),
                _ => UNDEF_REPR,
            })
        }
    }
}

/// The kind of a value: one per PHP type, and Undef. This is the tag code
/// outside this module dispatches on; it stays as it is when the
/// representation gains variants (a program-memory string is `Kind::Str`,
/// a program-memory array `Kind::Array`). In the representation's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    Null = 0,
    Bool = 1,
    Int = 2,
    Float = 3,
    Undef = 4,
    Str = 5,
    Array = 7,
    Ref = 8,
    Object = 9,
}

/// The accessor API: the only way code outside this module reads, writes
/// or builds a `Value` (the representation is private).
///
/// - Constructors: the consts and `bool`/`int`/`float`/`str`/`array`/
///   `object`/`reference`, and `From`.
/// - `kind()` for an exhaustive dispatch; `is_*` for one test.
/// - Borrowing views `as_*`: a scalar by value, a string as its
///   [`StrHead`], an array as the [`PhpArray`] behind its handle, an
///   object or a reference as its `Rc`. `as_int_mut` writes an int in
///   place; `array_mut` separates a shared array (`Rc::make_mut`) and
///   `str_mut`/`str_push` a shared string.
/// - `cloned_*`: an owned handle, the value kept.
/// - `into_*`: the handle out of a value being consumed (`mem::replace`
///   of the representation, which leaves Undef for `Drop`).
impl Value {
    pub const NULL: Value = Value(Repr::Null(0));
    pub const UNDEF: Value = Value(UNDEF_REPR);
    pub const TRUE: Value = Value(Repr::Bool(1));
    pub const FALSE: Value = Value(Repr::Bool(0));

    #[inline(always)]
    pub const fn bool(b: bool) -> Value {
        Value(Repr::Bool(b as i64))
    }

    #[inline(always)]
    pub const fn int(i: i64) -> Value {
        Value(Repr::Int(i))
    }

    #[inline(always)]
    pub const fn float(f: f64) -> Value {
        Value(Repr::Float(f.to_bits() as i64))
    }

    pub fn str(s: impl Into<PhpStr>) -> Value {
        Value(Repr::Str(Handle::new(s.into())))
    }

    /// A program-memory string's value (a compiled literal): no count,
    /// nothing to release.
    #[inline(always)]
    pub const fn istr(s: &'static IStr) -> Value {
        Value(Repr::IStr(s))
    }

    /// The program-memory string this value holds, if it holds one.
    #[inline(always)]
    pub fn as_istr(&self) -> Option<&'static IStr> {
        match self.0 {
            Repr::IStr(s) => Some(s),
            _ => None,
        }
    }

    /// An array value: from a `PhpArray` (one allocation for the handle)
    /// or an `Rc<PhpArray>` already shared.
    #[inline(always)]
    pub fn array(a: impl Into<Rc<PhpArray>>) -> Value {
        Value(Repr::Array(Handle::new(a.into())))
    }

    #[inline(always)]
    pub fn object(o: impl Into<Rc<Object>>) -> Value {
        Value(Repr::Object(Handle::new(o.into())))
    }

    /// A PHP reference to the cell `$a = &$b` shares.
    #[inline(always)]
    pub fn reference(cell: Rc<RefCell<Value>>) -> Value {
        Value(Repr::Ref(Handle::new(cell)))
    }

    /// A PHP reference to a fresh cell holding `v`.
    pub fn new_reference(v: Value) -> Value {
        Value(Repr::Ref(Handle::new(Rc::new(RefCell::new(v)))))
    }

    #[inline(always)]
    pub fn kind(&self) -> Kind {
        match self.0 {
            Repr::Null(_) => Kind::Null,
            Repr::Bool(_) => Kind::Bool,
            Repr::Int(_) => Kind::Int,
            Repr::Float(_) => Kind::Float,
            Repr::Undef(_) => Kind::Undef,
            Repr::IStr(_) | Repr::Str(_) => Kind::Str,
            Repr::Array(_) => Kind::Array,
            Repr::Ref(_) => Kind::Ref,
            Repr::Object(_) => Kind::Object,
        }
    }

    #[inline(always)]
    pub fn is_null(&self) -> bool {
        matches!(self.0, Repr::Null(_))
    }

    #[inline(always)]
    pub fn is_undef(&self) -> bool {
        matches!(self.0, Repr::Undef(_))
    }

    /// Null or undefined: what reads as null (isset is false, the type
    /// name is "null").
    #[inline(always)]
    pub fn is_null_or_undef(&self) -> bool {
        matches!(self.0, Repr::Null(_) | Repr::Undef(_))
    }

    #[inline(always)]
    pub fn is_bool(&self) -> bool {
        matches!(self.0, Repr::Bool(_))
    }

    #[inline(always)]
    pub fn is_int(&self) -> bool {
        matches!(self.0, Repr::Int(_))
    }

    #[inline(always)]
    pub fn is_float(&self) -> bool {
        matches!(self.0, Repr::Float(_))
    }

    /// An int or a float.
    #[inline(always)]
    pub fn is_number(&self) -> bool {
        matches!(self.0, Repr::Int(_) | Repr::Float(_))
    }

    #[inline(always)]
    pub fn is_str(&self) -> bool {
        matches!(self.0, Repr::IStr(_) | Repr::Str(_))
    }

    #[inline(always)]
    pub fn is_array(&self) -> bool {
        matches!(self.0, Repr::Array(_))
    }

    #[inline(always)]
    pub fn is_object(&self) -> bool {
        matches!(self.0, Repr::Object(_))
    }

    #[inline(always)]
    pub fn is_reference(&self) -> bool {
        matches!(self.0, Repr::Ref(_))
    }

    /// Whether the value holds nothing to release (null, a bool, an int,
    /// a float, undefined, a program-memory string): overwriting it is a
    /// store, copying it a copy. These are the representation's first
    /// tags, so this is one compare.
    #[inline(always)]
    pub fn is_plain(&self) -> bool {
        self.tag() < FIRST_HEAP_TAG
    }

    /// A plain value's two words as they are laid out (its tag, `tag::*`,
    /// then its payload: the int, the float's bits, the bool's 0 or 1,
    /// the program-memory string's address, 0 for null and undefined);
    /// None for a value holding memory. What the native-code boundary
    /// checks the layout it reads and writes by against (#402).
    pub fn plain_words(&self) -> Option<[u64; 2]> {
        match self.0 {
            Repr::Null(w) => Some([tag::NULL, w as u64]),
            Repr::Bool(w) => Some([tag::BOOL, w as u64]),
            Repr::Int(w) => Some([tag::INT, w as u64]),
            Repr::Float(w) => Some([tag::FLOAT, w as u64]),
            Repr::Undef(w) => Some([tag::UNDEF, w as u64]),
            Repr::IStr(s) => Some([tag::ISTR, std::ptr::from_ref(s) as usize as u64]),
            _ => None,
        }
    }

    /// The representation's tag (its `repr(u64)` discriminant).
    #[inline(always)]
    fn tag(&self) -> u8 {
        match self.0 {
            Repr::Null(_) => 0,
            Repr::Bool(_) => 1,
            Repr::Int(_) => 2,
            Repr::Float(_) => 3,
            Repr::Undef(_) => 4,
            Repr::IStr(_) => 5,
            Repr::Str(_) => 6,
            Repr::Array(_) => 7,
            Repr::Ref(_) => 8,
            Repr::Object(_) => 9,
        }
    }

    /// The tag as one bit (bit n for tag n), so a set of tags (`tags_of`)
    /// is tested in one instruction: a declared type's check of a value
    /// of a kind it takes whole (`TypeDecl::plain_tags`).
    #[inline(always)]
    pub fn tag_bit(&self) -> u16 {
        1 << self.tag()
    }

    /// The tag bits (`tag_bit`) of the values of `kind`: a string's two,
    /// the program-memory one and the counted one.
    pub fn tags_of(kind: Kind) -> u16 {
        match kind {
            Kind::Null => 1 << 0,
            Kind::Bool => 1 << 1,
            Kind::Int => 1 << 2,
            Kind::Float => 1 << 3,
            Kind::Undef => 1 << 4,
            Kind::Str => 1 << 5 | 1 << 6,
            Kind::Array => 1 << 7,
            Kind::Ref => 1 << 8,
            Kind::Object => 1 << 9,
        }
    }

    #[inline(always)]
    pub fn as_bool(&self) -> Option<bool> {
        match self.0 {
            Repr::Bool(w) => Some(w != 0),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn as_int(&self) -> Option<i64> {
        match self.0 {
            Repr::Int(i) => Some(i),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn as_float(&self) -> Option<f64> {
        match self.0 {
            Repr::Float(w) => Some(f64::from_bits(w as u64)),
            _ => None,
        }
    }

    /// The int, for writing in place.
    #[inline(always)]
    pub fn as_int_mut(&mut self) -> Option<&mut i64> {
        match &mut self.0 {
            Repr::Int(i) => Some(i),
            _ => None,
        }
    }

    /// The string, read through its head (bytes, length, hash). To own
    /// it, `cloned_str`; to consume the value, `into_str`.
    #[inline(always)]
    pub fn as_str(&self) -> Option<&StrHead> {
        match &self.0 {
            Repr::IStr(s) => Some(s),
            Repr::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The bytes this value's own allocation takes, when it has one: a
    /// string's (its head and bytes; none for one in program memory), an
    /// array's (the array and its table; the values in it are their own).
    /// Shared or not: it is what making the value allocated.
    pub fn alloc_bytes(&self) -> usize {
        // (An Rc's two counts.)
        const RC: usize = 2 * std::mem::size_of::<usize>();
        match &self.0 {
            Repr::Str(s) => RC + std::mem::size_of::<StrHead>() + s.heap_bytes(),
            Repr::Array(_) => {
                let a = self.as_array().expect("an array");
                RC + std::mem::size_of::<PhpArray>() + a.table_bytes()
            }
            _ => 0,
        }
    }

    /// The array, for reading. To write, `array_mut`.
    #[inline(always)]
    pub fn as_array(&self) -> Option<&PhpArray> {
        match &self.0 {
            Repr::Array(a) => Some(a),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn as_object(&self) -> Option<&Rc<Object>> {
        match &self.0 {
            Repr::Object(o) => Some(o),
            _ => None,
        }
    }

    /// The cell a PHP reference shares.
    #[inline(always)]
    pub fn as_reference(&self) -> Option<&Rc<RefCell<Value>>> {
        match &self.0 {
            Repr::Ref(cell) => Some(cell),
            _ => None,
        }
    }

    /// The array, for writing: separated first if shared (`Rc::make_mut`,
    /// PHP's SEPARATE_ARRAY). A program-memory array is copied here too.
    /// The test for "shared" is here, in the caller's code (three out of
    /// four writes find the array their own); only the copy is a call.
    #[inline(always)]
    pub fn array_mut(&mut self) -> Option<&mut PhpArray> {
        match &mut self.0 {
            Repr::Array(a) => {
                if Rc::get_mut(a).is_none() {
                    separate(a);
                }
                Rc::get_mut(a)
            }
            _ => None,
        }
    }

    /// Whether this is an array another holder shares (a write would copy
    /// it first, `array_mut`).
    #[inline(always)]
    pub fn is_shared_array(&self) -> bool {
        match &self.0 {
            Repr::Array(a) => Rc::strong_count(a) != 1 || Rc::weak_count(a) != 0,
            _ => false,
        }
    }

    /// The string's bytes, for writing: separated first if shared
    /// (`PhpStr::make_mut`).
    /// A program-memory string is copied out first (it is never written).
    pub fn str_mut(&mut self) -> Option<&mut Vec<u8>> {
        if let Repr::IStr(s) = self.0 {
            self.0 = Repr::Str(Handle::new(PhpStr::from(s.as_bytes())));
        }
        match &mut self.0 {
            Repr::Str(s) => Some(s.make_mut()),
            _ => None,
        }
    }

    /// Append to the string, as `.=` does (in place when it is the only
    /// holder). False, nothing done, when this is not a string, or a big
    /// one that has no room for them (`room::append` makes it).
    pub fn str_push(&mut self, bytes: &[u8]) -> bool {
        match &mut self.0 {
            Repr::Str(s) => {
                if !s.may_append(bytes.len()) {
                    return false;
                }
                s.push_bytes(bytes);
                true
            }
            // (One new string of both, as a shared one's append.)
            Repr::IStr(s) if s.len() + bytes.len() < crate::room::BIG => {
                self.0 = Repr::Str(Handle::new(PhpStr::concat(s.as_bytes(), bytes)));
                true
            }
            _ => false,
        }
    }

    /// The string as an owned handle. A program-memory string's is the
    /// thread's ordinary twin of it (a count, no copy); to read, `as_str`.
    #[inline(always)]
    pub fn cloned_str(&self) -> Option<PhpStr> {
        match &self.0 {
            Repr::Str(s) => Some(PhpStr::clone(s)),
            Repr::IStr(s) => Some(s.to_php_str()),
            _ => None,
        }
    }

    /// The array's handle (shared, not copied). Own one to write or to
    /// keep an array apart from the value; to read, `as_array`.
    #[inline(always)]
    pub fn cloned_array(&self) -> Option<Rc<PhpArray>> {
        match &self.0 {
            Repr::Array(a) => Some(Rc::clone(a)),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn cloned_object(&self) -> Option<Rc<Object>> {
        match &self.0 {
            Repr::Object(o) => Some(Rc::clone(o)),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn cloned_reference(&self) -> Option<Rc<RefCell<Value>>> {
        match &self.0 {
            Repr::Ref(cell) => Some(Rc::clone(cell)),
            _ => None,
        }
    }

    /// The string out of a value being consumed; the value back when it
    /// is not one.
    #[inline]
    pub fn into_str(mut self) -> Result<PhpStr, Value> {
        match mem::replace(&mut self.0, UNDEF_REPR) {
            Repr::Str(s) => Ok(ManuallyDrop::into_inner(s)),
            Repr::IStr(s) => Ok(s.to_php_str()),
            r => Err(Value(r)),
        }
    }

    #[inline]
    pub fn into_array(mut self) -> Result<Rc<PhpArray>, Value> {
        match mem::replace(&mut self.0, UNDEF_REPR) {
            Repr::Array(a) => Ok(ManuallyDrop::into_inner(a)),
            r => Err(Value(r)),
        }
    }

    #[inline]
    pub fn into_object(mut self) -> Result<Rc<Object>, Value> {
        match mem::replace(&mut self.0, UNDEF_REPR) {
            Repr::Object(o) => Ok(ManuallyDrop::into_inner(o)),
            r => Err(Value(r)),
        }
    }

    #[inline]
    pub fn into_reference(mut self) -> Result<Rc<RefCell<Value>>, Value> {
        match mem::replace(&mut self.0, UNDEF_REPR) {
            Repr::Ref(cell) => Ok(ManuallyDrop::into_inner(cell)),
            r => Err(Value(r)),
        }
    }
}

impl From<bool> for Value {
    #[inline(always)]
    fn from(b: bool) -> Value {
        Value::bool(b)
    }
}

impl From<i64> for Value {
    #[inline(always)]
    fn from(i: i64) -> Value {
        Value::int(i)
    }
}

impl From<f64> for Value {
    #[inline(always)]
    fn from(f: f64) -> Value {
        Value::float(f)
    }
}

impl From<PhpStr> for Value {
    #[inline(always)]
    fn from(s: PhpStr) -> Value {
        Value(Repr::Str(Handle::new(s)))
    }
}

impl From<Rc<PhpArray>> for Value {
    #[inline(always)]
    fn from(a: Rc<PhpArray>) -> Value {
        Value(Repr::Array(Handle::new(a)))
    }
}

impl From<PhpArray> for Value {
    #[inline(always)]
    fn from(a: PhpArray) -> Value {
        Value(Repr::Array(Handle::new(Rc::new(a))))
    }
}

impl From<Rc<Object>> for Value {
    #[inline(always)]
    fn from(o: Rc<Object>) -> Value {
        Value(Repr::Object(Handle::new(o)))
    }
}

impl From<Rc<RefCell<Value>>> for Value {
    #[inline(always)]
    fn from(cell: Rc<RefCell<Value>>) -> Value {
        Value(Repr::Ref(Handle::new(cell)))
    }
}

impl Value {
    /// The value itself, looking through a reference.
    #[inline]
    pub fn deref(&self) -> Value {
        match &self.0 {
            Repr::Ref(cell) => cell.borrow().clone(),
            _ => self.clone(),
        }
    }

    /// The type name PHP uses in messages (zend_zval_type_name): an
    /// object's is its class name.
    pub fn type_name(&self) -> Cow<'static, str> {
        Cow::Borrowed(match self.view() {
            V::Null | V::Undef => "null",
            V::Bool(_) => "bool",
            V::Int(_) => "int",
            V::Float(_) => "float",
            V::IStr(_) | V::Str(_) => "string",
            V::Array(_) => "array",
            V::Object(o) if o.class.flags & crate::object::CLASS_RESOURCE != 0 => "resource",
            V::Object(o) => return Cow::Owned(String::from_utf8_lossy(o.class.name.as_bytes()).into_owned()),
            V::Ref(cell) => return cell.borrow().type_name(),
        })
    }

    /// zend_is_true
    pub fn to_bool(&self) -> bool {
        match self.view() {
            V::Null | V::Undef => false,
            V::Bool(b) => b,
            V::Int(i) => i != 0,
            V::Float(f) => f != 0.0,
            V::IStr(s) => !(s.is_empty() || s.as_bytes() == b"0"),
            V::Str(s) => !(s.is_empty() || s.as_bytes() == b"0"),
            V::Array(a) => !a.is_empty(),
            V::Object(o) => o.class.cast_bool.is_none_or(|cast| cast(o)),
            V::Ref(cell) => cell.borrow().to_bool(),
        }
    }

    /// Whether this is a NAN float (through a reference): what PHP 8.5+
    /// warns about when it is coerced to bool, string, array or object.
    #[inline]
    pub fn is_nan(&self) -> bool {
        match self.view() {
            V::Float(f) => f.is_nan(),
            V::Ref(cell) => cell.borrow().is_nan(),
            _ => false,
        }
    }

    /// zval_get_long: floats wrap as zend_dval_to_lval does; numeric
    /// strings read their numeric prefix, saturating when out of range.
    pub fn to_int(&self) -> i64 {
        match self.view() {
            V::Null | V::Undef => 0,
            V::Bool(b) => i64::from(b),
            V::Int(i) => i,
            V::Float(f) => dval_to_lval(f),
            V::IStr(_) | V::Str(_) => match leading_numeric(self.as_str().expect("a string").as_bytes()) {
                Some((Number::Int(i), _)) => i,
                Some((Number::Float(f), _)) => dval_to_lval_cap(f),
                None => 0,
            },
            V::Array(a) => i64::from(!a.is_empty()),
            // A resource is its number.
            V::Object(o) if resource_number(o).is_some() => resource_number(o).expect("checked"),
            V::Object(o) if o.class.cast_int.is_some() => o.class.cast_int.expect("checked")(o),
            V::Object(o) if o.class.cast_string.is_some() => Value::str(o.class.cast_string.expect("checked")(o)).to_int(),
            // PHP warns "could not be converted to int" (the engine reports it).
            V::Object(_) => 1,
            V::Ref(cell) => cell.borrow().to_int(),
        }
    }

    /// zval_get_double
    pub fn to_float(&self) -> f64 {
        match self.view() {
            V::Null | V::Undef => 0.0,
            V::Bool(b) => f64::from(u8::from(b)),
            V::Int(i) => i as f64,
            V::Float(f) => f,
            V::IStr(_) | V::Str(_) => match leading_numeric(self.as_str().expect("a string").as_bytes()) {
                Some((Number::Int(i), _)) => i as f64,
                Some((Number::Float(f), _)) => f,
                None => 0.0,
            },
            V::Array(a) => f64::from(u8::from(!a.is_empty())),
            V::Object(o) if resource_number(o).is_some() => resource_number(o).expect("checked") as f64,
            V::Object(o) if o.class.cast_string.is_some() => Value::str(o.class.cast_string.expect("checked")(o)).to_float(),
            V::Object(_) => 1.0,
            V::Ref(cell) => cell.borrow().to_float(),
        }
    }

    /// The string a scalar converts to (zval_get_string); None for an array,
    /// which the engine reports ("Array to string conversion").
    pub fn to_php_string(&self) -> Option<PhpStr> {
        Some(match self.view() {
            V::Null | V::Undef => PhpStr::empty(),
            V::Bool(b) => if b { PhpStr::from("1") } else { PhpStr::empty() },
            V::Int(i) => PhpStr::from_int(i),
            V::Float(f) => PhpStr::from(float_to_string(f, Precision::ECHO, 'E')),
            V::Str(s) => PhpStr::clone(s),
            V::IStr(s) => s.to_php_str(),
            V::Object(o) if resource_number(o).is_some() => PhpStr::from(format!("Resource id #{}", resource_number(o).expect("checked"))),
            V::Object(o) if o.class.cast_string.is_some() => o.class.cast_string.expect("checked")(o),
            // An object's string comes from __toString, which the engine
            // calls; neither converts here.
            V::Array(_) | V::Object(_) => return None,
            V::Ref(cell) => return cell.borrow().to_php_string(),
        })
    }

    /// `to_php_string` to read: a string is lent as it is (no handle
    /// made, a program-memory one's included), anything else converted.
    #[inline]
    pub fn to_str_view(&self) -> Option<crate::string::StrView<'_>> {
        match self.as_str() {
            Some(s) => Some(crate::string::StrView::Borrowed(s)),
            None => self.to_php_string().map(crate::string::StrView::Owned),
        }
    }

    /// `===` where the two tags and one word decide it, which is all PHP's
    /// handlers look at inline (fast_is_identical_function): values of
    /// two kinds are not identical, null is null, two bools, two ints and
    /// two program-memory strings (one per bytes: the same bytes are the
    /// same pointer) are their words compared. None where the values
    /// themselves must be looked at: two floats (NAN is not itself, 0.0
    /// is -0.0), two strings with a heap one among them, two arrays, two
    /// objects, and a reference or an undefined variable on either side.
    #[inline(always)]
    pub fn identical_by_tag(&self, other: &Value) -> Option<bool> {
        match (&self.0, &other.0) {
            (Repr::Null(_), Repr::Null(_)) => Some(true),
            (Repr::Bool(a), Repr::Bool(b)) | (Repr::Int(a), Repr::Int(b)) => Some(a == b),
            (Repr::IStr(a), Repr::IStr(b)) => Some(std::ptr::eq(*a, *b)),
            _ => {
                // (The pair's kinds as a set, one bit per tag as `tag`
                // numbers them: undefined 4 and a reference 8, the two
                // strings 5 and 6.)
                const LOOK: u32 = 1 << 4 | 1 << 8;
                const STRINGS: u32 = 1 << 5 | 1 << 6;
                let (a, b) = (self.tag(), other.tag());
                let kinds = 1u32 << a | 1u32 << b;
                if a == b || kinds & LOOK != 0 || kinds == STRINGS { None } else { Some(false) }
            }
        }
    }

    /// `===` (zend_is_identical); None for two arrays whose elements must
    /// be looked at (`compare::identical`).
    pub fn identical_in_place(&self, other: &Value) -> Option<bool> {
        // (Two strings first: the branch handlers decide theirs before
        // they call, so what comes here is mostly in_array's needle
        // against a haystack of strings.)
        if let (Some(a), Some(b)) = (self.as_str(), other.as_str()) {
            return Some(a.same(b));
        }
        if let Some(same) = self.identical_by_tag(other) {
            return Some(same);
        }
        // (On the representation, not the view: a hot operator, and the
        // view's pair match measured +33 instructions per `===`.)
        Some(match (&self.0, &other.0) {
            (Repr::Ref(a), _) => return a.borrow().identical_in_place(other),
            (_, Repr::Ref(b)) => return self.identical_in_place(&b.borrow()),
            (Repr::Null(_) | Repr::Undef(_), Repr::Null(_) | Repr::Undef(_)) => true,
            // (As floats, not bits: NAN is not itself, 0.0 is -0.0.)
            (Repr::Float(a), Repr::Float(b)) => f64::from_bits(*a as u64) == f64::from_bits(*b as u64),
            (Repr::Array(a), Repr::Array(b)) => {
                if Rc::ptr_eq(a, b) || a.is_empty() && b.is_empty() {
                    true
                } else if a.len() != b.len() {
                    false
                } else {
                    return None;
                }
            }
            (Repr::Object(a), Repr::Object(b)) => Rc::ptr_eq(a, b),
            _ => false,
        })
    }

    /// A condition where the tag and one word decide it (i_zend_is_true's
    /// inline cases): a bool, an int (non-zero), null (false). None for
    /// what must be looked at (`to_bool`) or may warn.
    #[inline(always)]
    pub fn truth_by_tag(&self) -> Option<bool> {
        match self.0 {
            Repr::Bool(w) | Repr::Int(w) => Some(w != 0),
            Repr::Null(_) => Some(false),
            _ => None,
        }
    }

    /// `==` (zend_compare == 0, with strings compared as
    /// zend_fast_equal_strings); None as `compare_in_place`'s.
    pub fn equal_in_place(&self, other: &Value) -> Option<bool> {
        match (self.as_str(), other.as_str()) {
            (Some(a), Some(b)) => Some(str_loose_eq(a, b)),
            _ => self.compare_in_place(other).map(|o| o == Some(Ordering::Equal)),
        }
    }

    /// `<=>` (zend_compare), when the two values decide it by themselves:
    /// Some(None) for two that cannot be compared, which PHP treats as
    /// greater (1) and unequal. None for what must be walked or cast: two
    /// arrays, two objects of one class, an object beside a number or a
    /// string (`compare::order`).
    pub fn compare_in_place(&self, other: &Value) -> Option<Option<Ordering>> {
        use V::*;
        use crate::object::{CLASS_ENUM, CLASS_RESOURCE};
        Some(Some(match (self.view(), other.view()) {
            (Ref(a), _) => return a.borrow().compare_in_place(other),
            (_, Ref(b)) => return self.compare_in_place(&b.borrow()),
            // An object with a scalar cast against a scalar: compared as its string.
            (Object(o), x) if !matches!(x, Object(_) | Array(_) | Null | Undef | Bool(_)) && o.class.cast_string.is_some() => {
                return Value::str(o.class.cast_string.expect("checked")(o)).compare_in_place(other);
            }
            (x, Object(o)) if !matches!(x, Object(_) | Array(_) | Null | Undef | Bool(_)) && o.class.cast_string.is_some() => {
                return self.compare_in_place(&Value::str(o.class.cast_string.expect("checked")(o)));
            }
            (Undef, _) => return Value::NULL.compare_in_place(other),
            (_, Undef) => return self.compare_in_place(&Value::NULL),
            (Int(a), Int(b)) => a.cmp(&b),
            (Int(a), Float(b)) => float_cmp(a as f64, b),
            (Float(a), Int(b)) => float_cmp(a, b as f64),
            (Float(a), Float(b)) => float_cmp(a, b),
            (Array(a), Array(b)) => match a.len().cmp(&b.len()) {
                Ordering::Equal if std::ptr::eq(a, b) || a.is_empty() => Ordering::Equal,
                Ordering::Equal => return None,
                unequal => unequal,
            },
            // zend_std_compare_objects: the same object, or the same class
            // compared property by property; other classes can't be compared.
            (Object(a), Object(b)) => {
                if Rc::ptr_eq(a, b) {
                    return Some(Some(Ordering::Equal));
                }
                // A resource is no object to PHP: it compares as its number.
                if (a.class.flags | b.class.flags) & CLASS_RESOURCE != 0 {
                    return Some(compare_resource_pair(a, b));
                }
                // Other classes, and enum cases, can't be compared.
                if !Rc::ptr_eq(&a.class, &b.class) || a.class.flags & CLASS_ENUM != 0 {
                    return Some(None);
                }
                return None;
            }
            (Null, Null) => Ordering::Equal,
            (Null, Bool(b)) => false.cmp(&b),
            (Bool(a), Null) => a.cmp(&false),
            (Bool(a), Bool(b)) => a.cmp(&b),
            (Null, IStr(_) | Str(_)) => if other.as_str().expect("a string").is_empty() { Ordering::Equal } else { Ordering::Less },
            (IStr(_) | Str(_), Null) => if self.as_str().expect("a string").is_empty() { Ordering::Equal } else { Ordering::Greater },
            (IStr(_) | Str(_), IStr(_) | Str(_)) => smart_strcmp(self.as_str().expect("a string"), other.as_str().expect("a string")),
            (Bool(a), _) => a.cmp(&other.to_bool()),
            (_, Bool(b)) => self.to_bool().cmp(&b),
            (Null, _) => false.cmp(&other.to_bool()),
            (_, Null) => self.to_bool().cmp(&false),
            // NAN against a string is "greater" either way round (zend_compare)
            (Float(f), IStr(_) | Str(_)) | (IStr(_) | Str(_), Float(f)) if f.is_nan() => Ordering::Greater,
            (Int(_) | Float(_), IStr(_) | Str(_)) => compare_number_to_string(self, other.as_str().expect("a string")),
            (IStr(_) | Str(_), Int(_) | Float(_)) => compare_number_to_string(other, self.as_str().expect("a string")).reverse(),
            // An enum case compares with nothing but null and a bool (above).
            (Object(o), _) | (_, Object(o)) if o.class.flags & CLASS_ENUM != 0 => return Some(None),
            (Array(_), Object(o)) if resource_number(o).is_none() => Ordering::Less,
            (Object(o), Array(_)) if resource_number(o).is_none() => Ordering::Greater,
            (Array(_), _) => Ordering::Greater,
            (_, Array(_)) => Ordering::Less,
            // (What is left on the other side: an int, a float or a string.)
            (Object(o), _) => compare_numbers(Number::Int(resource_number(o)?), number_beside_resource(other)),
            (_, Object(o)) => compare_numbers(number_beside_resource(self), Number::Int(resource_number(o)?)),
        }))
    }
}

/// A resource's number (PHP's handle: what `(int) $resource` gives and
/// `Resource id #N` prints); None for any other object. The one place
/// that says what a resource is as a number: the casts read it here, and
/// so does `compare`, which every `==`, `<`, `<=>`, `switch`, sort and
/// search goes through.
#[inline]
fn resource_number(o: &Object) -> Option<i64> {
    (o.class.flags & crate::object::CLASS_RESOURCE != 0).then(|| i64::from(o.id))
}

/// A pair with a resource in it (zend_compare). Two resources compare as
/// their numbers, so they are `==` only when they are the same resource,
/// closed or not and of whatever kinds. Beside an object the object is
/// greater (zend_std_compare_objects: no object casts to a resource),
/// but an enum case compares with nothing.
#[inline(never)]
fn compare_resource_pair(a: &Object, b: &Object) -> Option<Ordering> {
    match (resource_number(a), resource_number(b)) {
        (Some(x), Some(y)) => Some(x.cmp(&y)),
        (Some(_), None) if b.class.flags & crate::object::CLASS_ENUM == 0 => Some(Ordering::Less),
        (None, Some(_)) if a.class.flags & crate::object::CLASS_ENUM == 0 => Some(Ordering::Greater),
        _ => None,
    }
}

/// What an int, a float or a string is beside a resource, which compares
/// as its number (zend_compare's _zendi_convert_scalar_to_number_silent):
/// a string is the number it begins with, whatever follows it, and 0 when
/// it begins with none. Not how an int meets a string (`5 == "5abc"` is
/// false; a resource numbered 5 `== "5abc"`).
#[inline(never)]
fn number_beside_resource(v: &Value) -> Number {
    match v.view() {
        V::Int(i) => Number::Int(i),
        V::Float(f) => Number::Float(f),
        V::IStr(_) | V::Str(_) => leading_numeric(v.as_str().expect("a string").as_bytes()).map_or(Number::Int(0), |(n, _)| n),
        _ => unreachable!("a resource meets only numbers and strings here"),
    }
}

/// `==` of two strings (zend_fast_equal_strings): the same head; two
/// numeric strings as numbers (zendi_smart_str_equals: the second string
/// is parsed only when the first is numeric, and a first byte above '9',
/// or none, is no number); anything else by its bytes.
#[inline]
pub fn str_loose_eq(a: &StrHead, b: &StrHead) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    if a.first_byte() <= b'9'
        && let Some(x) = numeric_string(a.as_bytes())
        && let Some(y) = numeric_string(b.as_bytes())
    {
        return compare_numbers(x, y) == Ordering::Equal;
    }
    a.content_eq(b)
}

/// zend_dval_to_lval_cap: a float from a numeric string saturates.
fn dval_to_lval_cap(d: f64) -> i64 {
    if !d.is_finite() {
        0
    } else if d >= i64::MAX as f64 {
        i64::MAX
    } else if d < i64::MIN as f64 {
        i64::MIN
    } else {
        d as i64
    }
}

/// ZEND_THREEWAY_COMPARE on doubles: NAN compares as "greater" both ways.
fn float_cmp(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Greater)
}

fn compare_numbers(a: Number, b: Number) -> Ordering {
    match (a, b) {
        (Number::Int(x), Number::Int(y)) => x.cmp(&y),
        (Number::Int(x), Number::Float(y)) => float_cmp(x as f64, y),
        (Number::Float(x), Number::Int(y)) => float_cmp(x, y as f64),
        (Number::Float(x), Number::Float(y)) => float_cmp(x, y),
    }
}

/// zendi_smart_strcmp: two numeric strings compare as numbers, anything
/// else byte by byte (then by length).
fn smart_strcmp(a: &StrHead, b: &StrHead) -> Ordering {
    match numeric_string(a.as_bytes()).and_then(|x| Some((x, numeric_string(b.as_bytes())?))) {
        Some((x, y)) => compare_numbers(x, y),
        None => a.as_bytes().cmp(b.as_bytes()),
    }
}

/// compare_longs_to_string / compare_doubles_to_string (PHP 8): a
/// numeric string compares as a number; otherwise the number is compared
/// as a string.
fn compare_number_to_string(number: &Value, s: &StrHead) -> Ordering {
    let n = match number.view() {
        V::Int(i) => Number::Int(i),
        V::Float(f) => Number::Float(f),
        _ => unreachable!("only numbers are compared to strings here"),
    };
    match numeric_string(s.as_bytes()) {
        Some(m) => compare_numbers(n, m),
        None => {
            let text = number.to_php_string().unwrap_or_else(PhpStr::empty);
            text.as_bytes().cmp(s.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_memory_string_is_a_plain_string() {
        let lit = Value::istr(IStr::intern(b"10 program-memory apples").expect("room"));
        let same = Value::str("10 program-memory apples");
        // Nothing to release, yet a string to everything that asks.
        assert!(lit.is_plain() && !same.is_plain());
        assert_eq!((lit.kind(), lit.is_str(), lit.type_name()), (Kind::Str, true, Cow::Borrowed("string")));
        assert!(lit.identical_in_place(&same) == Some(true) && same.identical_in_place(&lit) == Some(true) && lit.equal_in_place(&same) == Some(true));
        assert_eq!(lit.compare_in_place(&same), Some(Some(Ordering::Equal)));
        assert_eq!((lit.to_int(), lit.to_float(), lit.to_bool()), (10, 10.0, true));
        // (Not numeric: 9 compares as "9".)
        assert_eq!((lit.compare_in_place(&Value::int(9)), Value::int(9).compare_in_place(&lit)), (Some(Some(Ordering::Less)), Some(Some(Ordering::Greater))));
        assert!(lit.identical_in_place(&Value::istr(IStr::intern(b"other").expect("room"))) != Some(true));
        // A copy is the same pointer; owned handles are the thread's twin.
        let copy = lit.clone();
        assert!(std::ptr::eq(copy.as_str().expect("a string"), lit.as_str().expect("a string")));
        assert!(PhpStr::ptr_eq(&lit.cloned_str().expect("a string"), &copy.into_str().expect("a string")));
        // Writing one makes an ordinary string; program memory is unchanged.
        let mut w = lit.clone();
        assert!(w.str_push(b"!"));
        assert_eq!((w.as_str().expect("a string").as_bytes(), w.is_plain()), (&b"10 program-memory apples!"[..], false));
        let mut m = lit.clone();
        m.str_mut().expect("a string").clear();
        assert!(m.as_str().expect("a string").is_empty());
        assert_eq!(lit.as_str().expect("a string").as_bytes(), b"10 program-memory apples");
    }

    /// What the tags decide (`identical_by_tag`, `truth_by_tag`) is what
    /// the whole comparison says, and the pairs left to it are the ones
    /// documented: floats, a heap string, arrays, references, undefined.
    #[test]
    fn the_tags_decide_what_the_values_would() {
        let lit = |s: &[u8]| Value::istr(IStr::intern(s).expect("room"));
        let values = [
            Value::NULL,
            Value::UNDEF,
            Value::TRUE,
            Value::FALSE,
            Value::int(0),
            Value::int(1),
            Value::float(0.0),
            Value::float(-0.0),
            Value::float(1.0),
            Value::float(f64::NAN),
            lit(b""),
            lit(b"0"),
            lit(b"tags"),
            Value::str(""),
            Value::str("0"),
            Value::str("tags"),
            Value::array(PhpArray::new()),
            Value::new_reference(Value::int(1)),
            Value::new_reference(Value::NULL),
        ];
        let look = |v: &Value| matches!(v.0, Repr::Undef(_) | Repr::Ref(_));
        for x in &values {
            for y in &values {
                let expected = match (&x.0, &y.0) {
                    _ if look(x) || look(y) => None,
                    (Repr::Null(_), Repr::Null(_)) => Some(true),
                    (Repr::Bool(a), Repr::Bool(b)) | (Repr::Int(a), Repr::Int(b)) => Some(a == b),
                    (Repr::IStr(_), Repr::IStr(_)) => Some(x.as_str().map(StrHead::as_bytes) == y.as_str().map(StrHead::as_bytes)),
                    _ if x.is_str() && y.is_str() => None,
                    _ if mem::discriminant(&x.0) == mem::discriminant(&y.0) => None,
                    _ => Some(false),
                };
                assert_eq!(x.identical_by_tag(y), expected, "{x:?} === {y:?}");
                // The whole comparison, stated apart from it.
                let whole = match (x.deref().view(), y.deref().view()) {
                    (V::Null | V::Undef, V::Null | V::Undef) => true,
                    (V::Bool(a), V::Bool(b)) => a == b,
                    (V::Int(a), V::Int(b)) => a == b,
                    (V::Float(a), V::Float(b)) => a == b,
                    (V::Array(a), V::Array(b)) => a.is_empty() && b.is_empty(),
                    _ => match (x.deref().as_str(), y.deref().as_str()) {
                        (Some(a), Some(b)) => a.as_bytes() == b.as_bytes(),
                        _ => false,
                    },
                };
                assert_eq!(x.identical_in_place(y), Some(whole), "{x:?} === {y:?}");
                assert_eq!(expected.unwrap_or(whole), whole, "{x:?} === {y:?}");
            }
            let truth = match x.0 {
                Repr::Null(_) => Some(false),
                Repr::Bool(_) | Repr::Int(_) => Some(x.to_bool()),
                _ => None,
            };
            assert_eq!(x.truth_by_tag(), truth, "{x:?}");
        }
        // `==` of two strings: numbers when both are numeric, bytes otherwise.
        let eq = |a: &str, b: &str| Value::str(a).equal_in_place(&Value::str(b)) == Some(true);
        assert!(eq("1e1", "10") && eq(" 1", "1") && eq("0.0", "0") && eq("abc", "abc") && eq("", ""));
        assert!(!eq("abc", "ABC") && !eq("1", "1x") && !eq("", "0") && !eq("1 ", "1x") && !eq("a", " a"));
        assert!(lit(b"10").equal_in_place(&Value::str("1e1")) == Some(true) && lit(b"tags").equal_in_place(&Value::str("tags")) == Some(true) && !eq("0x1A", "26"));
    }

    /// A payload that keeps [`Repr`] a scalar pair to rustc: one 8-byte
    /// scalar of the integer register class (an integer or a pointer;
    /// rustc unifies the two). Implemented for exactly the payload types
    /// that are one; not for `f64` (another register class), `bool` or
    /// any narrower integer, a tuple, or an array.
    trait Word {}
    impl Word for i64 {}
    impl Word for &'static IStr {}
    impl Word for Handle<PhpStr> {}
    impl<T> Word for Handle<Rc<T>> {}
    // (A handle is one pointer: no fat pointer, no second field.)
    const _: () = assert!(
        mem::size_of::<PhpStr>() == 8
            && mem::size_of::<Rc<PhpArray>>() == 8
            && mem::size_of::<Rc<RefCell<Value>>>() == 8
            && mem::size_of::<Rc<Object>>() == 8
    );

    fn word<T: Word>(_: &T) {}

    /// The layout invariant on [`Repr`] (two registers, no stack slot):
    /// every variant binds one payload that is a [`Word`]. Checked by the
    /// compiler wherever the tests build (`cargo check --all-targets`
    /// included), not by a disassembly: a variant with no payload or two
    /// is a pattern error here, a new variant a non-exhaustive match, an
    /// `f64`/`bool`/`u32` payload an unsatisfied `Word` bound. Before
    /// loosening it, measure `assign` (cycles and
    /// `ld_blocks.store_forward`, #391): rustc's rule is that every
    /// variant holds one scalar at the same offset.
    fn one_word_per_variant(r: &Repr) {
        match r {
            Repr::Null(w) => word(w),
            Repr::Bool(w) => word(w),
            Repr::Int(w) => word(w),
            Repr::Float(w) => word(w),
            Repr::Undef(w) => word(w),
            Repr::IStr(s) => word(s),
            Repr::Str(s) => word(s),
            Repr::Array(a) => word(a),
            Repr::Ref(c) => word(c),
            Repr::Object(o) => word(o),
        }
    }

    #[test]
    fn value_is_a_scalar_pair() {
        let values = [
            Value::NULL,
            Value::UNDEF,
            Value::TRUE,
            Value::int(-7),
            Value::float(1.5),
            Value::istr(IStr::intern(b"a scalar pair").expect("room")),
            Value::str("heap"),
            Value::array(PhpArray::new()),
            Value::new_reference(Value::int(1)),
        ];
        for v in &values {
            one_word_per_variant(&v.0);
        }
        // Two words, the tag first: the payload at offset 8 in every variant.
        assert_eq!((mem::size_of::<Repr>(), mem::align_of::<Repr>()), (16, 8));
    }

    /// A value's tag bit is among its kind's (`tags_of`) and no other
    /// kind's: a set of kinds' tags tests exactly those kinds.
    #[test]
    fn a_tag_bit_is_its_kinds_alone() {
        let kinds = [Kind::Null, Kind::Bool, Kind::Int, Kind::Float, Kind::Undef, Kind::Str, Kind::Array, Kind::Ref, Kind::Object];
        let values = [
            Value::NULL,
            Value::UNDEF,
            Value::TRUE,
            Value::FALSE,
            Value::int(-7),
            Value::float(1.5),
            Value::istr(IStr::intern(b"a tag bit").expect("room")),
            Value::str("heap"),
            Value::array(PhpArray::new()),
            Value::new_reference(Value::int(1)),
        ];
        for v in &values {
            for k in kinds {
                assert_eq!(Value::tags_of(k) & v.tag_bit() != 0, k == v.kind(), "{:?} in {k:?}'s tags", v.kind());
            }
        }
        assert_eq!(kinds.iter().fold(0, |all, &k| all | Value::tags_of(k)).count_ones(), 10);
    }

    #[test]
    fn plain_payloads_round_trip_through_one_word() {
        for f in [0.0, -0.0, 1.5, -2.25e300, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE, 5e-324] {
            let v = Value::float(f);
            assert_eq!(v.as_float().map(f64::to_bits), Some(f.to_bits()));
            assert_eq!(v.clone().as_float().map(f64::to_bits), Some(f.to_bits()));
            assert!(v.is_plain() && v.is_float() && v.kind() == Kind::Float);
        }
        assert_eq!((Value::TRUE.as_bool(), Value::FALSE.as_bool(), Value::bool(true).as_bool()), (Some(true), Some(false), Some(true)));
        assert_eq!((Value::int(i64::MIN).as_int(), Value::int(-1).clone().as_int()), (Some(i64::MIN), Some(-1)));
        // The same payload word under other tags is never the same value.
        assert!(!Value::int(0).same_handle(&Value::NULL) && !Value::int(0).same_handle(&Value::FALSE));
        assert!(Value::int(1).identical_in_place(&Value::TRUE) != Some(true) && Value::float(0.0).identical_in_place(&Value::int(0)) != Some(true));
        assert!(!Value::NULL.same_handle(&Value::UNDEF) && Value::NULL.identical_in_place(&Value::UNDEF) == Some(true));
        // A float compares as a float, not as its bits.
        assert!(Value::float(0.0).identical_in_place(&Value::float(-0.0)) == Some(true) && Value::float(f64::NAN).identical_in_place(&Value::float(f64::NAN)) != Some(true));
        assert!(Value::float(f64::NAN).same_handle(&Value::float(f64::NAN)) && !Value::float(0.0).same_handle(&Value::float(-0.0)));
        assert_eq!(Value::float(-1.5).compare_in_place(&Value::float(1.0)), Some(Some(Ordering::Less)));
        assert_eq!((Value::float(2.5).to_int(), Value::float(0.0).to_bool(), Value::TRUE.to_float()), (2, false, 1.0));
        assert_eq!(format!("{:?}", Value::float(1.5)), "Float(1.5)");
    }
}
