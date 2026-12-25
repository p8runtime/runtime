//! Declared types of user code (parameters, return values, properties):
//! the check PHP makes when a value is passed, returned or stored, with
//! the weak-mode conversions (or only int to float under strict_types).
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_execute.c - zend_check_type_slow,
//! zend_verify_scalar_type_hint, zend_verify_weak_scalar_type_hint

use crate::args::{Accept, accepts, convert};
use crate::frozen::Text;
use crate::object::Object;
use crate::value::{Kind, Value};
pub use p8_stubs::{T_ARRAY, T_BOOL, T_CALLABLE, T_FALSE, T_FLOAT, T_INT, T_MIXED, T_NEVER, T_NULL, T_OBJECT, T_STATIC, T_STRING, T_TRUE, T_VOID};

/// A declared type: p8_stubs' T_* bits, and class names (resolved, but
/// `self`, `parent` as written; `static` is T_STATIC).
#[derive(Debug, Clone, PartialEq)]
pub struct TypeDecl {
    pub mask: u32,
    pub classes: Vec<Text>,
    /// `classes` lowercased, as checks compare them (zend_compile_typename
    /// lowercases the names in a function's arg_info once, at compile time).
    pub lower: Vec<Text>,
    /// The class names as written (`self` stays `self`), for messages.
    pub written: Vec<Text>,
    /// How many of `classes`, in order, each member of the type names, when
    /// one is an intersection: `C|(A&B)` is [1, 2]. The classes past them
    /// (all of them, when there is none) are members alone.
    pub groups: Vec<u16>,
}

/// What a check found.
pub enum Verdict {
    /// Accepted; the value to use when it was converted.
    Accepted(Option<Value>),
    /// Accepted with this deprecation (a fractional float to int).
    Deprecated(String, Option<Value>),
    Refused,
}

impl TypeDecl {
    pub fn new(mask: u32, classes: Vec<Text>, written: Vec<Text>, groups: Vec<u16>) -> TypeDecl {
        let lower = classes.iter().map(|c| Text::from(c.as_bytes().to_ascii_lowercase().as_slice())).collect();
        TypeDecl { mask, classes, lower, written, groups }
    }

    /// The type's members that name classes, each the part of `names` (one
    /// per class, in order) that is its own: one class, or an
    /// intersection's.
    pub fn members<'a, T>(&'a self, names: &'a [T]) -> impl Iterator<Item = &'a [T]> {
        let (mut rest, mut sizes) = (names, self.groups.iter());
        std::iter::from_fn(move || {
            let n = sizes.next().map_or(1, |&n| usize::from(n)).min(rest.len());
            let (member, after) = rest.split_at(n);
            rest = after;
            (n > 0).then_some(member)
        })
    }

    /// Whether the type is one intersection and nothing else (`A&B`).
    pub fn is_intersection(&self) -> bool {
        self.mask == 0 && self.groups.first().is_some_and(|&n| usize::from(n) == self.classes.len())
    }

    /// Whether an object is of a class this type names, `is_a` telling for
    /// one (lowercased) name: any member, all the classes of an
    /// intersection.
    #[inline]
    fn names_class_of(&self, is_a: impl Fn(&Text) -> bool) -> bool {
        if self.groups.is_empty() { self.lower.iter().any(is_a) } else { self.members(&self.lower).any(|all| all.iter().all(&is_a)) }
    }

    /// As PHP prints it for a property (`self` as written).
    pub fn shown(&self) -> String {
        self.render(&self.written)
    }

    /// As PHP prints it for an argument or return value (`self` resolved).
    pub fn shown_resolved(&self) -> String {
        self.render(&self.classes)
    }

    fn render(&self, classes: &[Text]) -> String {
        let names: Vec<String> = classes.iter().map(|c| String::from_utf8_lossy(c.as_bytes()).into_owned()).collect();
        self.render_names(&names)
    }

    /// The type with `names` (one per class, in order) as its classes'
    /// names: an intersection beside other members in parentheses.
    pub fn render_names(&self, names: &[String]) -> String {
        let alone = self.is_intersection();
        let members: Vec<String> = self.members(names).map(|all| if all.len() > 1 && !alone { format!("({})", all.join("&")) } else { all.join("&") }).collect();
        let refs: Vec<&str> = members.iter().map(String::as_str).collect();
        p8_stubs::type_to_string(self.mask, &refs)
    }

    /// Whether `v` is plainly of this type, needing no conversion: its
    /// kind's bit is set, or an object is an instance of the named
    /// class(es) (ZEND_TYPE_CONTAINS_CODE, then instanceof_function).
    /// False only means the full check (`verify`) decides.
    #[inline]
    pub fn quick(&self, v: &Value) -> bool {
        match v.kind() {
            Kind::Bool => self.mask & (T_BOOL | T_MIXED | if v.as_bool().expect("a bool") { T_TRUE } else { T_FALSE }) != 0,
            // A named class or interface the object's class is or extends
            // (`self`/`parent` never match a class name here: `verify`
            // resolves them), or a Closure where a callable is wanted.
            Kind::Object => self.quick_object(v.as_object().expect("an object")),
            k => self.takes_whole(k),
        }
    }

    /// Whether `quick` takes every value of `kind` by its kind alone (no
    /// bool's value, no object's class): its bit, or mixed. Never an
    /// undefined value or a reference.
    #[inline(always)]
    fn takes_whole(&self, kind: Kind) -> bool {
        let bit = match kind {
            Kind::Null => T_NULL,
            Kind::Bool => T_BOOL,
            Kind::Int => T_INT,
            Kind::Float => T_FLOAT,
            Kind::Str => T_STRING,
            Kind::Array => T_ARRAY,
            Kind::Object => T_OBJECT,
            Kind::Undef | Kind::Ref => return false,
        };
        self.mask & (bit | T_MIXED) != 0
    }

    /// The tags (`Value::tags_of`) of the kinds `quick` takes whole: a
    /// value whose tag bit is among them is plainly of this type, with no
    /// test past its tag (a check made once per function, then one bit
    /// test per value). Any other value is `quick`'s to decide.
    pub fn plain_tags(&self) -> u16 {
        [Kind::Null, Kind::Bool, Kind::Int, Kind::Float, Kind::Str, Kind::Array, Kind::Object, Kind::Undef, Kind::Ref]
            .into_iter()
            .filter(|&k| self.takes_whole(k))
            .fold(0, |tags, k| tags | Value::tags_of(k))
    }

    /// `quick` of an object: its verdict depends on the object's class
    /// alone (callers may remember it per class).
    pub fn quick_object(&self, o: &Object) -> bool {
        self.takes_whole(Kind::Object)
            || (self.mask & T_CALLABLE != 0 && o.class.lower.as_slice() == b"closure")
            || self.names_class_of(|c| o.class.is_a(c.as_bytes()))
    }

    /// What a property of this type holds once its compound assignment's
    /// operation threw (`$o->f /= 0`, `$o->i <<= -1`): the operation leaves
    /// its result undefined, and zend_binary_assign_op_typed_prop stores it
    /// if the type takes it. In weak mode zend_verify_weak_scalar_type_hint
    /// takes it as 0 where int is taken (mixed too), else as 0.0 where
    /// float is; string and bool see the pending exception and refuse it.
    /// None (the property keeps its value) for any other type, and under
    /// strict_types.
    pub fn after_failed_op(&self, strict: bool) -> Option<Value> {
        if strict {
            None
        } else if self.mask & (T_INT | T_MIXED) != 0 {
            Some(Value::int(0))
        } else if self.mask & T_FLOAT != 0 {
            Some(Value::float(0.0))
        } else {
            None
        }
    }

    /// An int where this type takes a float and no int: the float, in
    /// either mode (the one conversion strict_types makes; in weak mode
    /// float is the first scalar such a type takes an int as). None for
    /// anything else (a reference included).
    #[inline]
    pub fn widened(&self, v: &Value) -> Option<Value> {
        let i = v.as_int()?;
        (self.mask & (T_FLOAT | T_INT) == T_FLOAT).then(|| Value::float(i as f64))
    }

    /// Check `v`. `is_a(o, class)`: whether object `o` is an instance of
    /// a class this type names (the caller resolves self/parent/static).
    /// `callable`: whether `v` can be called from the checking code (the
    /// caller asks the engine, zend_is_callable, when the type takes a
    /// callable; a Closure is one already, by `quick`).
    pub fn verify(&self, v: &Value, strict: bool, is_a: &dyn Fn(&Object, &[u8]) -> bool, static_ok: &dyn Fn(&Object) -> bool, callable: bool) -> Verdict {
        let v = v.deref();
        if self.mask & T_MIXED != 0 {
            return Verdict::Accepted(None);
        }
        let exact = match v.kind() {
            Kind::Null | Kind::Undef => self.mask & T_NULL != 0,
            Kind::Bool => self.mask & T_BOOL != 0 || self.mask & if v.as_bool().expect("a bool") { T_TRUE } else { T_FALSE } != 0,
            Kind::Int => self.mask & T_INT != 0,
            Kind::Float => self.mask & T_FLOAT != 0,
            Kind::Str => self.mask & T_STRING != 0,
            Kind::Array => self.mask & T_ARRAY != 0,
            Kind::Object => {
                let o = v.as_object().expect("an object");
                self.mask & T_OBJECT != 0
                    || self.mask & T_STATIC != 0 && static_ok(o)
                    || self.names_class_of(|c| is_a(o, c.as_bytes()))
            }
            Kind::Ref => false,
        };
        if exact {
            return Verdict::Accepted(None);
        }
        // A callable: one the engine found it can call.
        if self.mask & T_CALLABLE != 0 && callable && matches!(v.kind(), Kind::Str | Kind::Array | Kind::Object) {
            return Verdict::Accepted(None);
        }
        if let Some(f) = self.widened(&v) {
            return Verdict::Accepted(Some(f));
        }
        let scalars = T_BOOL | T_TRUE | T_FALSE | T_INT | T_FLOAT | T_STRING;
        if strict {
            return Verdict::Refused;
        }
        // Weak mode: scalars (not null) convert to a scalar type.
        if !matches!(v.kind(), Kind::Bool | Kind::Int | Kind::Float | Kind::Str) || self.mask & scalars == 0 {
            // A Stringable object to a string.
            return Verdict::Refused;
        }
        // A fractional float to int|string (no float): int, with the
        // precision deprecation (as PHP 8.4 does for user types).
        if let Some(f) = v.as_float()
            && self.mask & T_INT != 0
            && self.mask & T_STRING != 0
            && self.mask & T_FLOAT == 0
            && f.fract() != 0.0
            && (-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&f)
        {
            let shown = crate::number::float_to_string(f, crate::number::Precision::SERIALIZE, 'E');
            return Verdict::Deprecated(format!("Implicit conversion from float {shown} to int loses precision"), Some(Value::int(f as i64)));
        }
        let param = p8_stubs::Param { name: "", mask: self.mask & (scalars | T_NULL), classes: &[], by_ref: false, variadic: false, default: None };
        match accepts(&param, &v) {
            Accept::Yes => Verdict::Accepted(convert(param.mask, &v)),
            Accept::Deprecated(m) => Verdict::Deprecated(m, convert(param.mask, &v)),
            Accept::NullDeprecated | Accept::No => Verdict::Refused,
        }
    }

    /// `void`
    pub fn is_void(&self) -> bool {
        self.mask == T_VOID
    }
}
