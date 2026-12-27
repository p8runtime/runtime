//! Classes as one request links them, and objects (APS 4).
//!
//! A class is linked once per request from its compiled declaration: its
//! parent, every interface it implements, its method table (inherited
//! methods included), its instance property layout (inherited slots first,
//! so a parent's code finds its properties at the same index in every
//! subclass), its constants and its static properties.
//!
//! An object is a shared, mutable handle: `Rc<Object>`, its declared
//! properties in slots, others in an ordered map. Object ids are reused
//! after an object is freed, most recently freed first, as PHP's handles
//! are.
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_object_handlers.c,
//! $PHP_SRC_PATH/Zend/zend_objects_API.c

use crate::array::PhpArray;
use crate::ext::{Ctx, Throw};
use crate::string::PhpStr;
use crate::symbol::{Sym, SymbolCache};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// A class's members by name ([`Sym`]), in the order they were added:
/// methods (`FOLD`: names in any case), constants and properties (names
/// as written). Compiled code looks members up by symbol; a name given as
/// bytes (a builtin's, a dynamic one) is found through the isolate's
/// symbol cache the table holds: no allocation, and no lock for a name
/// the isolate has seen.
#[derive(Debug, Clone)]
pub struct Names<V, const FOLD: bool> {
    map: crate::fast::IndexMap<Sym, V>,
    symbols: Rc<SymbolCache>,
}

impl<V, const FOLD: bool> Names<V, FOLD> {
    pub fn new(symbols: &Rc<SymbolCache>) -> Self {
        Self::with_capacity(symbols, 0)
    }

    pub fn with_capacity(symbols: &Rc<SymbolCache>, n: usize) -> Self {
        Names { map: crate::fast::IndexMap::with_capacity_and_hasher(n, Default::default()), symbols: Rc::clone(symbols) }
    }

    /// An empty table on the same symbols.
    pub fn empty_like(&self) -> Self {
        Self::new(&self.symbols)
    }

    pub fn symbols(&self) -> &Rc<SymbolCache> {
        &self.symbols
    }

    /// The symbol a member named `name` would have, if any code named it.
    pub fn find(&self, name: &[u8]) -> Option<Sym> {
        crate::counts::bump(crate::counts::Count::MemberLookup);
        if FOLD { self.symbols.find_lower(name) } else { self.symbols.find(name) }
    }

    /// The symbol of `name`, interned.
    pub fn intern(&self, name: &[u8]) -> Sym {
        if FOLD { self.symbols.intern_lower(name) } else { self.symbols.intern(name) }
    }

    /// The name a symbol stands for (lowercase for methods).
    pub fn name(&self, s: Sym) -> Arc<[u8]> {
        self.symbols.name(s)
    }

    pub fn get(&self, name: &[u8]) -> Option<&V> {
        self.map.get(&self.find(name)?)
    }

    pub fn get_mut(&mut self, name: &[u8]) -> Option<&mut V> {
        let s = self.find(name)?;
        self.map.get_mut(&s)
    }

    pub fn contains_key(&self, name: &[u8]) -> bool {
        self.get(name).is_some()
    }

    #[inline]
    pub fn get_sym(&self, s: Sym) -> Option<&V> {
        self.map.get(&s)
    }

    pub fn get_sym_mut(&mut self, s: Sym) -> Option<&mut V> {
        self.map.get_mut(&s)
    }

    pub fn insert(&mut self, name: impl AsRef<[u8]>, v: V) -> Option<V> {
        let s = self.intern(name.as_ref());
        self.map.insert(s, v)
    }

    pub fn insert_sym(&mut self, s: Sym, v: V) -> Option<V> {
        self.map.insert(s, v)
    }

    pub fn entry(&mut self, s: Sym) -> indexmap::map::Entry<'_, Sym, V> {
        self.map.entry(s)
    }

    pub fn shift_remove(&mut self, name: &[u8]) -> Option<V> {
        let s = self.find(name)?;
        self.map.shift_remove(&s)
    }

    pub fn iter(&self) -> indexmap::map::Iter<'_, Sym, V> {
        self.map.iter()
    }

    pub fn iter_mut(&mut self) -> indexmap::map::IterMut<'_, Sym, V> {
        self.map.iter_mut()
    }

    pub fn keys(&self) -> indexmap::map::Keys<'_, Sym, V> {
        self.map.keys()
    }

    pub fn values(&self) -> indexmap::map::Values<'_, Sym, V> {
        self.map.values()
    }

    pub fn values_mut(&mut self) -> indexmap::map::ValuesMut<'_, Sym, V> {
        self.map.values_mut()
    }

    pub fn get_index(&self, i: usize) -> Option<(&Sym, &V)> {
        self.map.get_index(i)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl<V, const FOLD: bool> Extend<(Sym, V)> for Names<V, FOLD> {
    fn extend<I: IntoIterator<Item = (Sym, V)>>(&mut self, entries: I) {
        self.map.extend(entries);
    }
}

impl<V, const FOLD: bool> IntoIterator for Names<V, FOLD> {
    type Item = (Sym, V);
    type IntoIter = indexmap::map::IntoIter<Sym, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.map.into_iter()
    }
}

impl<V, const FOLD: bool> std::ops::Index<&[u8]> for Names<V, FOLD> {
    type Output = V;

    fn index(&self, name: &[u8]) -> &V {
        self.get(name).expect("a member of that name")
    }
}

impl<'a, V, const FOLD: bool> IntoIterator for &'a Names<V, FOLD> {
    type Item = (&'a Sym, &'a V);
    type IntoIter = indexmap::map::Iter<'a, Sym, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

/// Who may see a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Public,
    Protected,
    Private,
}

impl Visibility {
    pub fn word(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::Protected => "protected",
            Visibility::Private => "private",
        }
    }

    /// How narrow it is: public 0, protected 1, private 2.
    pub fn rank(self) -> u8 {
        match self {
            Visibility::Public => 0,
            Visibility::Protected => 1,
            Visibility::Private => 2,
        }
    }
}

pub const CLASS_ABSTRACT: u32 = 1;
pub const CLASS_FINAL: u32 = 2;
pub const CLASS_INTERFACE: u32 = 4;
pub const CLASS_TRAIT: u32 = 8;
pub const CLASS_ENUM: u32 = 16;
pub const CLASS_READONLY: u32 = 32;
/// A resource's class (see `stream::Resource`): not a PHP class.
pub const CLASS_RESOURCE: u32 = 64;
/// The class has a `__destruct` (its own or inherited).
pub const CLASS_DESTRUCTOR: u32 = 128;
/// Some property default is code to run before the class is first used
/// (a constant expression naming other constants).
pub const CLASS_LAZY: u32 = 256;
/// Some property has hooks (get/set run as methods `$name::get`, `$name::set`).
pub const CLASS_HOOKS: u32 = 512;
/// A builtin class (not written in PHP).
pub const CLASS_INTERNAL: u32 = 1024;
/// `clone` throws (a native class with no clone handler; its subclasses too).
pub const CLASS_UNCLONEABLE: u32 = 2048;
/// serialize() and unserialize() refuse it (a native class's state).
pub const CLASS_NOT_SERIALIZABLE: u32 = 4096;
/// Has __get, __set, __isset or __unset (its own or inherited).
pub const CLASS_MAGIC_PROPS: u32 = 8192;
/// #[AllowDynamicProperties] (its own or a parent's): no deprecation for
/// creating a dynamic property.
pub const CLASS_ALLOW_DYNAMIC: u32 = 16384;
/// Retained across requests by the isolate (built-in classes in
/// `Isolate::builtin_classes`/`made`, and user classes stored in
/// `Kept::classes`): its `Rc<Class>` address stays exclusively its own for
/// the entire `Kept` epoch (until `Kept::clear()`).
pub const CLASS_KEPT: u32 = 32768;

/// A property's hooks (Property::hooks): a get hook, a set hook, and
/// whether it is virtual (no stored value: no hook uses `$this->name`).
pub const HOOK_GET: u8 = 1;
pub const HOOK_SET: u8 = 2;
pub const HOOK_VIRTUAL: u8 = 4;

/// The code a declaration's value comes from, run when PHP evaluates it
/// (the interpreter's compiled function; opaque here).
#[derive(Clone)]
pub struct Thunk(pub Rc<dyn std::any::Any>);

impl std::fmt::Debug for Thunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Thunk")
    }
}

/// An instance property's declaration, at its slot.
#[derive(Debug, Clone)]
pub struct Property {
    pub name: PhpStr,
    /// The value a new object starts with; Undef for a typed property
    /// with no default (uninitialized until assigned).
    pub default: Value,
    pub visibility: Visibility,
    /// Who may write it (`private(set)`, `protected(set)`), when narrower
    /// than `visibility`; None: whoever may read it.
    pub set_visibility: Option<Visibility>,
    /// The class that declares it (lowercase), for private access.
    pub declaring: Vec<u8>,
    /// As declared, for messages and var_dump.
    pub declaring_name: PhpStr,
    pub readonly: bool,
    pub is_final: bool,
    /// The declared type as written (`int`, `?Foo`), if typed.
    pub ty: Option<PhpStr>,
    /// The declared type, checked when a value is stored.
    pub ty_decl: Option<Rc<crate::types::TypeDecl>>,
    /// The default is this code's value (computed once per class).
    pub init: Option<Thunk>,
    /// HOOK_GET | HOOK_SET | HOOK_VIRTUAL (0: a plain property).
    pub hooks: u8,
}

impl Property {
    /// A builtin class's hidden state (a name starting with NUL): never
    /// listed (var_dump, get_object_vars, foreach, serialize, (array), json).
    pub fn is_internal(&self) -> bool {
        self.name.as_bytes().first() == Some(&0)
    }
}

/// A method written in Rust (a builtin class's): `$this`, the arguments.
pub type NativeMethod = fn(&mut dyn Ctx, &Rc<Object>, &mut [Value]) -> Result<Value, Throw>;
/// A static method written in Rust: the arguments.
pub type NativeStatic = fn(&mut dyn Ctx, &mut [Value]) -> Result<Value, Throw>;

/// A builtin class's method in Rust.
#[derive(Debug, Clone, Copy)]
pub enum Native {
    Method(NativeMethod),
    Static(NativeStatic),
}

/// A property's name in an object's property table, taken apart
/// (zend_unmangle_property_name): `\0*\0p` is protected, `\0C\0p` private
/// to C (which may have a NUL itself, an anonymous class's), any other
/// public. The class (`*`), and the name alone.
pub fn unmangled(key: &[u8]) -> (Option<&[u8]>, &[u8]) {
    match key.strip_prefix(b"\0").and_then(|rest| rest.iter().rposition(|&c| c == 0).map(|at| (&rest[..at], &rest[at + 1..]))) {
        Some((class, name)) => (Some(class), name),
        None => (None, key),
    }
}

/// The class of what unserialize() reads of a class that isn't there
/// (ext/standard/incomplete_class.c): what it holds is kept, not used.
pub const INCOMPLETE_CLASS: &[u8] = b"__php_incomplete_class";

/// The property that has the name of the class an object of
/// [`INCOMPLETE_CLASS`] was serialized as (MAGIC_MEMBER).
pub const INCOMPLETE_NAME: &str = "__PHP_Incomplete_Class_Name";

/// That name, of an object of [`INCOMPLETE_CLASS`].
pub fn incomplete_name(o: &Object) -> Option<PhpStr> {
    o.dynamic().get(&crate::array::Key::from_string(PhpStr::from(INCOMPLETE_NAME))).map(Value::deref).filter(Value::is_str).and_then(|v| v.to_php_string())
}

/// What PHP says of `tried` ("access a property", "modify a property",
/// "call a method") on an object of [`INCOMPLETE_CLASS`]. None: `o` is
/// not one.
pub fn incomplete(o: &Object, tried: &str) -> Option<String> {
    if o.class.lower != INCOMPLETE_CLASS {
        return None;
    }
    let name = incomplete_name(o);
    let name = name.as_ref().map(|n| String::from_utf8_lossy(n.as_bytes()));
    Some(format!(
        "The script tried to {tried} on an incomplete object. Please ensure that the class definition \"{}\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition",
        name.as_deref().unwrap_or("unknown")
    ))
}

/// A class's methods by lowercase name, in declaration order (inherited
/// ones first): PHP reports and lists them in that order. A subclass's
/// table shares its parent's entries (zend_duplicate_function: the same
/// op_array, its refcount bumped); only a method the subclass declares,
/// overrides or takes from a trait is a new one.
pub type Methods = Names<Rc<Method>, true>;

/// A method in a class's table.
#[derive(Debug, Clone)]
pub struct Method {
    /// As declared.
    pub name: PhpStr,
    /// What runs: the context's closure of the method's code (unused for
    /// a native or abstract builtin method).
    pub func: u32,
    pub native: Option<Native>,
    pub visibility: Visibility,
    pub is_static: bool,
    pub is_abstract: bool,
    pub is_final: bool,
    /// The class that declares it (lowercase / as declared), shared by
    /// all the methods it declares.
    pub declaring: Rc<[u8]>,
    pub declaring_name: PhpStr,
    /// What calling it raises, for a builtin method PHP declares
    /// #[\Deprecated] ("Method C::m() is deprecated since 8.x, …"); looked
    /// up once, when the class is made.
    pub deprecation: Option<Rc<str>>,
}

/// A class's constants by name, in the order they were declared; shared
/// with the parent and interfaces as methods are.
/// (By name as bytes: a constant fetch's name is an operand, not a
/// symbol, so a symbol key would cost a symbol lookup per fetch.)
pub type Constants = crate::fast::IndexMap<Vec<u8>, Rc<Constant>>;

/// Each property name's slots (see [`Class::slots`]); by name as bytes,
/// as constants are.
pub type Slots = crate::fast::HashMap<Vec<u8>, Vec<usize>>;

/// A class with up to this many properties finds a property's slot by
/// going through them ([`Class::slot`]) rather than through `slots`.
const SCAN_PROPERTIES: usize = 8;

/// A class constant.
#[derive(Debug, Clone)]
pub struct Constant {
    /// For an enum case: its backing value (null for a pure enum's).
    pub value: Value,
    pub visibility: Visibility,
    pub declaring_name: PhpStr,
    /// An enum case: the constant is the case's object (one per request).
    pub is_case: bool,
    /// The value is this code's (computed when first read).
    pub init: Option<Thunk>,
}

/// A static property.
#[derive(Debug, Clone)]
pub struct Static {
    /// What it holds, shared with the subclasses that don't redeclare it.
    pub cell: Rc<RefCell<Value>>,
    pub visibility: Visibility,
    /// The declaring class, lowercase.
    pub declaring: Vec<u8>,
    pub default: StaticDefault,
}

/// What a static property was declared with, whatever it holds by now
/// (zend's default_static_members_table).
#[derive(Debug, Clone)]
pub enum StaticDefault {
    /// UNDEF: a typed one declared with nothing.
    Is(Value),
    /// What its code gives, once it ran (`Class::static_inits`): UNDEF
    /// until then.
    Code(Rc<RefCell<Value>>),
}

impl Static {
    /// A new one of class `declaring`, holding `default` (what its code
    /// `init` gives comes later).
    pub fn new(default: Value, init: bool, visibility: Visibility, declaring: Vec<u8>) -> Static {
        let cell = Rc::new(RefCell::new(default.clone()));
        let default = if init { StaticDefault::Code(Rc::new(RefCell::new(Value::UNDEF))) } else { StaticDefault::Is(default) };
        Static { cell, visibility, declaring, default }
    }

    /// The declared value: UNDEF for none (or code that has not run).
    pub fn default(&self) -> Value {
        match &self.default {
            StaticDefault::Is(v) => v.clone(),
            StaticDefault::Code(v) => v.borrow().clone(),
        }
    }

    /// As declared again, for a new request: what its code gave is the
    /// old one's (it may hold an object, or follow a constant).
    pub fn reset(&self) {
        if let StaticDefault::Code(default) = &self.default {
            drop(default.replace(Value::UNDEF));
        }
        drop(self.cell.replace(self.default()));
    }

    /// Its declared value came out as `v`: it holds that now.
    pub fn initialize(&self, v: Value) {
        if let StaticDefault::Code(default) = &self.default {
            // (A class's code runs once: the first value stays.)
            let first = default.borrow().kind() == crate::value::Kind::Undef;
            if first {
                drop(default.replace(v.clone()));
            }
        }
        *self.cell.borrow_mut() = v;
    }
}

/// A class's number: no two classes of the process ever have the same
/// one, so a number that was kept (a call site's cache) can only ever
/// match the class it was taken from, never a later class, not even one
/// that the allocator put where a freed class was. It cannot be copied:
/// the only way to have one is to take a new one (`ClassId::fresh`), and
/// `Class` is not `Clone`.
#[derive(Debug)]
pub struct ClassId(u64);

impl ClassId {
    /// The next number, from 1 (0 is no class). The counter is the
    /// process's and only goes up (64 bits: it does not come round).
    pub fn fresh() -> ClassId {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        ClassId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    /// The number (never 0).
    #[inline(always)]
    pub fn get(&self) -> u64 {
        self.0
    }
}

/// A class as linked for one request.
#[derive(Debug)]
pub struct Class {
    /// Its number, unlike any other class's (`ClassId`).
    pub id: ClassId,
    /// As declared.
    pub name: PhpStr,
    pub lower: Vec<u8>,
    pub flags: u32,
    pub parent: Option<Rc<Class>>,
    /// Every interface this class implements, its parent's included
    /// (lowercase), for instanceof; the names are shared with the parent's.
    pub interfaces: Vec<Rc<[u8]>>,
    /// Instance property slots, the parent's first.
    pub properties: Vec<Property>,
    /// Each property name's slots; more than one when a parent's private
    /// property shares a name with a subclass's.
    pub slots: Slots,
    /// Lowercase name → method, inherited ones included.
    pub methods: Methods,
    /// Those of a builtin class's methods that PHP deprecates
    /// (`Method::deprecation`): what each call of one looks through.
    pub deprecated_methods: Vec<Rc<Method>>,
    /// In declaration order (reflection lists them so).
    pub constants: Constants,
    /// Static properties: a subclass shares its parent's cell unless it
    /// redeclares the property. In PHP's order (as `property_order`): the
    /// class's own as declared, then its parent's, then its traits'.
    pub statics: crate::fast::IndexMap<Vec<u8>, Static>,
    /// Every property name, static or not, in the order PHP keeps them
    /// (zend_do_inheritance's properties_info): the class's own as
    /// declared, then its parent's that it does not redeclare (not the
    /// parent's private ones), then those its traits add. Reflection and
    /// get_class_vars() list properties in this order.
    pub property_order: Vec<PhpStr>,
    /// What var_dump and print_r show of an object instead of its
    /// properties (a Closure's name, file, bindings).
    pub debug_info: Option<fn(&Object) -> PhpArray>,
    /// A native class's properties as PHP sees them ((array), var_dump,
    /// get_object_vars, json_encode): zend's get_properties handler.
    pub get_properties: Option<fn(&Object) -> PhpArray>,
    /// `(bool)` of its objects: zend's cast_object to bool (an empty
    /// SimpleXML element is false). None: always true.
    pub cast_bool: Option<fn(&Object) -> bool>,
    /// Its objects as a scalar (zend's cast_object to string): what
    /// `(int)`, `(float)`, arithmetic and comparisons with scalars read. None:
    /// no such cast.
    pub cast_string: Option<fn(&Object) -> PhpStr>,
    /// `(int)` of its objects when the class casts to int itself (zend's
    /// cast_object to IS_LONG: a CurlHandle is its object id). None: as
    /// cast_string reads, else 1.
    pub cast_int: Option<fn(&Object) -> i64>,
    /// The native state a clone gets (zend's clone_obj for internal
    /// classes): None shares the original's.
    pub clone_data: Option<CloneData>,
    /// Where a call to a method the class lacks goes (zend's get_method
    /// handler of the SPL iterators: their inner iterator).
    pub forward_calls: Option<ForwardCalls>,
    /// A native class's per-object Rust state, made for each new object
    /// (of it or a subclass): see [`Data`].
    pub make_data: Option<MakeData>,
    /// A native class's cleanup when an object is destroyed (before any
    /// __destruct, as PHP's internal dtor_obj): what libxml flushes on
    /// free, say.
    pub native_dtor: Option<NativeMethod>,
    /// An enum: its cases in order, and its backing type ("int", "string").
    pub enum_cases: Vec<PhpStr>,
    pub enum_backing: Option<PhpStr>,
    /// The class's own static properties whose default is code (run
    /// before the class is first used).
    pub static_inits: Vec<(Vec<u8>, Thunk)>,
}

impl Class {
    /// A plain class with nothing declared (for tests).
    #[cfg(test)]
    pub(crate) fn stub(name: &str) -> Class {
        let symbols = Rc::new(SymbolCache::new(&Arc::new(crate::symbol::Symbols::default())));
        Class {
            id: ClassId::fresh(),
            name: PhpStr::from(name),
            lower: name.to_ascii_lowercase().into_bytes(),
            flags: 0,
            parent: None,
            interfaces: Vec::new(),
            properties: Vec::new(),
            slots: Slots::default(),
            methods: Methods::new(&symbols),
            deprecated_methods: Vec::new(),
            constants: Constants::default(),
            statics: crate::fast::IndexMap::default(),
            property_order: Vec::new(),
            debug_info: None,
            get_properties: None,
            cast_bool: None,
            cast_string: None,
            cast_int: None,
            clone_data: None,
            forward_calls: None,
            make_data: None,
            native_dtor: None,
            enum_cases: Vec::new(),
            enum_backing: None,
            static_inits: Vec::new(),
        }
    }

    /// The name as PHP prints it with "%s": up to a NUL (an anonymous
    /// class's name goes on with where it was declared).
    pub fn shown(&self) -> &[u8] {
        let n = self.name.as_bytes();
        n.iter().position(|&b| b == 0).map_or(n, |i| &n[..i])
    }

    /// Whether this class is `other` or extends or implements it
    /// (`other` lowercase).
    pub fn is_a(&self, other: &[u8]) -> bool {
        let mut class = Some(self);
        while let Some(c) = class {
            if c.lower == other {
                return true;
            }
            class = c.parent.as_deref();
        }
        self.interfaces.iter().any(|i| **i == *other)
    }

    /// The slot of property `name` as code in class `scope` (lowercase,
    /// None outside any class) sees it: the scope's own private
    /// property first, then the visible declaration.
    pub fn slot(&self, name: &[u8], scope: Option<&[u8]>) -> Option<usize> {
        if self.properties.len() <= SCAN_PROPERTIES {
            return self.slot_scan(name, scope);
        }
        crate::counts::bump(crate::counts::Count::MemberLookup);
        let slots = self.slots.get(name)?;
        if let Some(scope) = scope
            && let Some(&i) = slots.iter().find(|&&i| {
                let p = &self.properties[i];
                p.visibility == Visibility::Private && p.declaring == scope
            })
        {
            return Some(i);
        }
        slots.iter().rev().copied().find(|&i| self.properties[i].visibility != Visibility::Private).or_else(|| slots.last().copied())
    }

    /// `slot` of a class with few properties: its properties gone through
    /// in order (a length compare each, the bytes only on an equal
    /// length), cheaper than hashing the name. The same answer: `slots`
    /// lists each name's slots in this order.
    fn slot_scan(&self, name: &[u8], scope: Option<&[u8]>) -> Option<usize> {
        let (mut visible, mut last) = (None, None);
        for (i, p) in self.properties.iter().enumerate() {
            if p.name.as_bytes() != name {
                continue;
            }
            if p.visibility == Visibility::Private {
                if scope.is_some_and(|s| p.declaring == s) {
                    return Some(i);
                }
            } else {
                visible = Some(i);
            }
            last = Some(i);
        }
        visible.or(last)
    }

    pub fn method(&self, lower: &[u8]) -> Option<&Method> {
        self.methods.get(lower).map(|m| &**m)
    }

    /// The method whose (lowercase) name is `sym`.
    #[inline]
    pub fn method_sym(&self, sym: Sym) -> Option<&Method> {
        self.methods.get_sym(sym).map(|m| &**m)
    }

    /// The value of the property `name` as code in class `scope` sees it
    /// (Undef when there is none).
    pub fn read(&self, object: &Object, name: &[u8], scope: &[u8]) -> Value {
        match self.slot(name, Some(scope)) {
            Some(i) => object.slots()[i].peek(Value::deref),
            None => Value::UNDEF,
        }
    }

    /// Set property `name` (as code in class `scope` sees it), if declared.
    pub fn write(&self, object: &Object, name: &[u8], scope: &[u8], value: Value) {
        if let Some(i) = self.slot(name, Some(scope)) {
            object.slots()[i].set(value);
        }
    }
}

/// Whether code in class `scope` (None outside any class) may use a
/// member of `visibility` declared by `declaring` (zend_check_protected:
/// protected members are visible when either class extends the other).
pub fn visible(visibility: Visibility, declaring: &Class, scope: Option<&Class>) -> bool {
    match (visibility, scope) {
        (Visibility::Public, _) => true,
        (_, None) => false,
        (Visibility::Private, Some(scope)) => scope.lower == declaring.lower,
        (Visibility::Protected, Some(scope)) => scope.is_a(&declaring.lower) || declaring.is_a(&scope.lower),
    }
}

/// The class in `class`'s chain named `lower` (the declaring class of an
/// inherited member).
pub fn ancestor<'c>(class: &'c Class, lower: &[u8]) -> Option<&'c Class> {
    let mut c = Some(class);
    while let Some(k) = c {
        if k.lower == lower {
            return Some(k);
        }
        c = k.parent.as_deref();
    }
    None
}

/// Ids of live objects. A freed object's id goes back here and the next
/// object takes the most recently freed one, as PHP's object store does.
#[derive(Debug, Default)]
pub struct Ids {
    next: Cell<u32>,
    free: RefCell<Vec<u32>>,
    /// Never reuse a number (resources: PHP numbers them up only).
    monotonic: bool,
    /// Objects whose last reference went and whose destructor is due, in
    /// the order they went (each one revived to run it).
    pending: RefCell<std::collections::VecDeque<Rc<Object>>>,
    /// How many are pending (read on hot paths: one load).
    due: Cell<u32>,
    /// Every object, by id (an id is one live object's at a time), as
    /// zend_objects_store's table: gc_collect_cycles walks them, and the
    /// ones with a destructor the script leaves alive are destructed at
    /// its end from here, oldest (lowest id) first. An object empties its
    /// entry as it goes, so its memory is freed then (a weak reference
    /// left behind would keep the block until the id was taken again,
    /// after the next object's allocation: never the block just freed).
    all: RefCell<Vec<std::rc::Weak<Object>>>,
    /// What an object without a [`Cold`] part reads as its own: nothing
    /// (never borrowed mutably: writes make the object's own).
    empty: Cold,
    /// Where these objects' destructors are queued, when not here (a
    /// resource's: with the objects', which the interpreter runs).
    queue: Option<Rc<Ids>>,
    /// Destructors queued and destructors run, ever: positions in the
    /// queue's history.
    queued: Cell<u64>,
    ran: Cell<u64>,
    /// Ids of objects freed while destructors were due: each goes back
    /// once the destructors queued up to its position have run, as PHP
    /// frees an object's handle after those (which run right where their
    /// objects go, its properties' among them) freed theirs.
    parked: RefCell<std::collections::VecDeque<(u64, u32)>>,
}

impl Ids {
    /// Numbers that only go up.
    pub fn monotonic() -> Ids {
        Ids { monotonic: true, ..Ids::default() }
    }

    /// Numbers that only go up, for objects whose destructors queue with
    /// `objects`' (resources: a user-space stream is closed when it goes).
    pub fn monotonic_beside(objects: &Rc<Ids>) -> Ids {
        Ids { monotonic: true, queue: Some(Rc::clone(objects)), ..Ids::default() }
    }

    #[inline]
    pub fn take(&self) -> u32 {
        if let Some(id) = self.free.borrow_mut().pop() {
            return id;
        }
        let id = self.next.get() + 1;
        self.next.set(id);
        id
    }

    fn give_back(&self, id: u32) {
        if !self.monotonic {
            self.free.borrow_mut().push(id);
        }
    }

    /// An object went while destructors are due: its id waits for them.
    #[cold]
    #[inline(never)]
    fn park(&self, id: u32) {
        self.parked.borrow_mut().push_back((self.queued.get(), id));
    }

    /// One queued destructor has run (the object it ran on let go): the
    /// ids parked behind it go back.
    pub fn destructor_ran(&self) {
        self.ran.set(self.ran.get() + 1);
        loop {
            let next = self.parked.borrow().front().copied();
            match next {
                Some((after, id)) if after <= self.ran.get() => {
                    self.parked.borrow_mut().pop_front();
                    self.give_back(id);
                }
                _ => break,
            }
        }
    }

    /// Whether a destructor is due.
    #[inline(always)]
    pub fn has_pending(&self) -> bool {
        self.due.get() != 0
    }

    /// Every object whose destructor is due now, in the order they went,
    /// the queue left empty. The interpreter runs them as one batch, each
    /// destructor to its end before the next: a destructor runs PHP code
    /// (a nested run that also runs what is due), and so sees only what it
    /// frees itself, which it destroys within, as PHP does.
    pub fn take_pending(&self) -> std::collections::VecDeque<Rc<Object>> {
        let batch = std::mem::take(&mut *self.pending.borrow_mut());
        self.due.set(self.due.get() - batch.len() as u32);
        batch
    }

    /// Objects a batch did not get to (a destructor threw): due again,
    /// ahead of any queued since.
    pub fn requeue(&self, mut rest: std::collections::VecDeque<Rc<Object>>) {
        let mut pending = self.pending.borrow_mut();
        rest.append(&mut pending);
        *pending = rest;
        self.due.set(pending.len() as u32);
    }

    /// The objects with a destructor still alive and not yet destructed,
    /// oldest (lowest id) first.
    pub fn undestructed(&self) -> Vec<Rc<Object>> {
        // (By id: the table's order.)
        self.all
            .borrow()
            .iter()
            .filter_map(|w| w.upgrade().filter(|o| o.class.flags & CLASS_DESTRUCTOR != 0 && !o.destructed.get()))
            .collect()
    }

    /// Whether there are any of those.
    pub fn has_undestructed(&self) -> bool {
        self.all.borrow().iter().any(|w| w.upgrade().is_some_and(|o| o.class.flags & CLASS_DESTRUCTOR != 0 && !o.destructed.get()))
    }

    /// Every object still alive (for the cycle collector).
    pub fn all_live(&self) -> Vec<Rc<Object>> {
        self.all.borrow().iter().filter_map(std::rc::Weak::upgrade).collect()
    }

    /// A new object's id, its entry in the table pointing at `me` (the
    /// object's block, its value being made: see [`Object::made`]).
    #[inline(always)]
    fn enter(&self, me: &std::rc::Weak<Object>) -> u32 {
        let id = self.take();
        let mut all = self.all.borrow_mut();
        let i = id as usize;
        if all.len() <= i {
            all.resize(i + 1, std::rc::Weak::new());
        }
        // (What it replaces is empty: the object that had the id emptied it.)
        all[i] = me.clone();
        id
    }

    /// Object `id` of these (not monotonic) numbers went, its properties
    /// gone: its entry empties ([`Ids::untrack`]), and its id goes back,
    /// unless a destructor not yet run (one its properties queued, or one
    /// queued before) would in PHP have run, and freed its object's handle,
    /// before this one goes: then the id waits for those.
    #[inline(always)]
    fn gone(&self, id: u32) {
        self.untrack(id);
        if self.due.get() == 0 {
            self.free.borrow_mut().push(id);
        } else {
            self.park(id);
        }
    }

    /// Object `id` went: its entry empties, so its memory goes with it.
    #[inline]
    fn untrack(&self, id: u32) {
        self.track(id, std::rc::Weak::new());
    }

    /// Object `id`'s entry is `w`.
    #[inline]
    fn track(&self, id: u32, w: std::rc::Weak<Object>) {
        // (Not while the table is being read: the block then waits for the
        // id to be taken again, as it did before.)
        if let Ok(mut all) = self.all.try_borrow_mut()
            && let Some(at) = all.get_mut(id as usize)
        {
            *at = w;
        }
    }
}

/// What few objects have, kept out of the object itself so the hot part
/// (class, native state, declared properties, id) is small: properties
/// added at run time, and a lazy object's state. Made by the first write.
#[derive(Debug, Default)]
pub struct Cold {
    /// Properties added at run time (`$o->new = 1`), in order.
    dynamic: RefCell<PhpArray>,
    /// A lazy object's initializer and state (see [`Lazy`]).
    lazy_info: RefCell<Option<Box<Lazy>>>,
}

/// What an object of a builtin class holds beyond its properties (a
/// Closure's function and bindings), for the code that knows its type.
pub struct Data(pub Rc<dyn NativeData>);

/// A native class's per-object state, as the cycle collector (gc.rs) needs
/// to know it: which PHP values it keeps. Neither method has a default, so
/// that every type answers; one that keeps none says so with
/// [`holds_nothing!`](crate::holds_nothing).
pub trait NativeData: std::any::Any {
    /// Lists every counted handle the state holds, once per handle: an
    /// object, array or reference, in a [`Value`] or by itself, and state
    /// it shares with others. One left out only makes what it holds look
    /// in use; one listed that is not held would have the collector free
    /// something in use. State being written right now (its RefCell
    /// borrowed) lists nothing.
    fn holds(&self, out: &mut crate::gc::Holds);

    /// Lets go of what it lists, as far as it can change it: only called
    /// when nothing but garbage uses the state. (What it cannot change was
    /// there when it was made, so a cycle through it also goes through
    /// something that can.) No PHP code runs here.
    fn release(&self);
}

/// `holds_nothing!(A, B)`: native state that keeps no object, array or
/// reference (see [`NativeData`]).
#[macro_export]
macro_rules! holds_nothing {
    ($($t:ty),+ $(,)?) => {$(
        impl $crate::object::NativeData for $t {
            fn holds(&self, _: &mut $crate::gc::Holds) {}
            fn release(&self) {}
        }
    )+};
}

/// Makes a new object's [`Data`] (a native class's state).
pub type MakeData = fn() -> Rc<dyn NativeData>;

/// The object's initialization is deferred until a lazy property is used.
pub const LAZY_UNINIT: u8 = 1;
/// A lazy proxy: once initialized, its properties are its instance's.
pub const LAZY_PROXY: u8 = 2;

/// A lazy object's state (zend_lazy_object_info).
#[derive(Debug)]
pub struct Lazy {
    /// The initializer (ghost) or factory (proxy) callable.
    pub initializer: Value,
    /// ReflectionClass::SKIP_* options given.
    pub options: i64,
    /// Which declared property slots are still lazy.
    pub lazy_slots: Vec<bool>,
    /// A proxy's real instance, once its factory ran.
    pub instance: Option<Rc<Object>>,
}

impl Object {
    /// Uninitialized (ghost or proxy).
    pub fn is_uninit_lazy(&self) -> bool {
        self.lazy.get() & LAZY_UNINIT != 0
    }

    /// Slot `i` is lazy (not yet initialized, initialization pending).
    pub fn lazy_slot(&self, i: usize) -> bool {
        self.lazy.get() != 0 && self.lazy_info().as_ref().is_some_and(|l| l.lazy_slots.get(i).copied().unwrap_or(false))
    }

    /// An initialized proxy's real instance.
    pub fn proxy_instance(&self) -> Option<Rc<Object>> {
        if self.lazy.get() & (LAZY_PROXY | LAZY_UNINIT) != LAZY_PROXY {
            return None;
        }
        self.lazy_info().as_ref().and_then(|l| l.instance.clone())
    }

    /// The cold part, if it has one; else the empty one its id space
    /// keeps (read only).
    #[inline(always)]
    fn cold(&self) -> &Cold {
        self.cold.get().map_or(&self.ids.empty, |c| c)
    }

    /// The cold part, made if it has none (a write).
    #[inline]
    fn cold_mut(&self) -> &Cold {
        self.cold.get_or_init(Box::default)
    }

    /// Properties added at run time (`$o->new = 1`), in order.
    #[inline]
    pub fn dynamic(&self) -> std::cell::Ref<'_, PhpArray> {
        self.cold().dynamic.borrow()
    }

    /// Properties added at run time, to change.
    #[inline]
    pub fn dynamic_mut(&self) -> std::cell::RefMut<'_, PhpArray> {
        self.cold_mut().dynamic.borrow_mut()
    }

    /// The properties added at run time, taken (none left).
    pub fn take_dynamic(&self) -> PhpArray {
        self.cold.get().map(|c| std::mem::take(&mut *c.dynamic.borrow_mut())).unwrap_or_default()
    }

    /// A lazy object's initializer and state (see [`Lazy`]).
    #[inline]
    pub fn lazy_info(&self) -> std::cell::Ref<'_, Option<Box<Lazy>>> {
        self.cold().lazy_info.borrow()
    }

    /// A lazy object's state, to change.
    #[inline]
    pub fn lazy_info_mut(&self) -> std::cell::RefMut<'_, Option<Box<Lazy>>> {
        self.cold_mut().lazy_info.borrow_mut()
    }

    /// A lazy object's state, taken (none left).
    pub fn take_lazy_info(&self) -> Option<Box<Lazy>> {
        self.cold.get().and_then(|c| c.lazy_info.borrow_mut().take())
    }
}

/// The object a call to a missing method goes to (see [`Class::forward_calls`]).
pub type ForwardCalls = fn(&Object) -> Option<Rc<Object>>;

/// A native class's state for a clone (see [`Class::clone_data`]).
pub type CloneData = fn(&Object) -> Rc<dyn NativeData>;

impl std::fmt::Debug for Data {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Data")
    }
}

/// How many declared properties live inside the object itself.
const INLINE_PROPS: usize = 4;

/// An object's declared properties, one value per slot. Up to
/// INLINE_PROPS of them are kept in the object (one allocation for the
/// object and its properties, as zend_object's properties_table is); more
/// in a buffer of their own.
#[derive(Debug, Clone)]
pub struct Props(PropsRepr);

#[derive(Debug, Clone)]
enum PropsRepr {
    Inline { len: u8, values: [Value; INLINE_PROPS] },
    Heap(Vec<Value>),
}

impl Default for Props {
    fn default() -> Self {
        Props(PropsRepr::Inline { len: 0, values: Default::default() })
    }
}

impl Props {
    /// Copies of `values`.
    pub fn from_slice(values: &[Value]) -> Props {
        // One copy of the block, as object_properties_init's of the
        // default properties table: in place, or into one buffer.
        if values.len() > INLINE_PROPS {
            let mut heap = crate::array::values_buffer(values.len());
            heap.extend_from_slice(values);
            return Props(PropsRepr::Heap(heap));
        }
        let mut inline: [Value; INLINE_PROPS] = Default::default();
        inline[..values.len()].clone_from_slice(values);
        Props(PropsRepr::Inline { len: values.len() as u8, values: inline })
    }

    /// Every value gone (none left).
    pub fn clear(&mut self) {
        match &mut self.0 {
            PropsRepr::Inline { len, values } => {
                for v in &mut values[..*len as usize] {
                    *v = Value::UNDEF;
                }
                *len = 0;
            }
            PropsRepr::Heap(v) => v.clear(),
        }
    }
}

impl FromIterator<Value> for Props {
    fn from_iter<I: IntoIterator<Item = Value>>(iter: I) -> Props {
        let mut iter = iter.into_iter();
        let mut values: [Value; INLINE_PROPS] = Default::default();
        for (n, slot) in values.iter_mut().enumerate() {
            match iter.next() {
                Some(v) => *slot = v,
                None => return Props(PropsRepr::Inline { len: n as u8, values }),
            }
        }
        match iter.next() {
            None => Props(PropsRepr::Inline { len: INLINE_PROPS as u8, values }),
            Some(v) => {
                // (In a kept buffer when there is one of its size.)
                let mut heap: Vec<Value> = crate::array::values_buffer(INLINE_PROPS + 1 + iter.size_hint().0);
                heap.extend(values);
                heap.push(v);
                heap.extend(iter);
                Props(PropsRepr::Heap(heap))
            }
        }
    }
}

impl From<Vec<Value>> for Props {
    fn from(values: Vec<Value>) -> Props {
        if values.len() <= INLINE_PROPS { values.into_iter().collect() } else { Props(PropsRepr::Heap(values)) }
    }
}

impl std::ops::Deref for Props {
    type Target = [Value];
    #[inline]
    fn deref(&self) -> &[Value] {
        match &self.0 {
            PropsRepr::Inline { len, values } => &values[..*len as usize],
            PropsRepr::Heap(v) => v,
        }
    }
}

impl std::ops::DerefMut for Props {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Value] {
        match &mut self.0 {
            PropsRepr::Inline { len, values } => &mut values[..*len as usize],
            PropsRepr::Heap(v) => v,
        }
    }
}

/// One declared property's slot: a `Cell`, so reading or writing it is a
/// move in and out of the object, with no borrow to take and none left
/// open while a destructor, `__get` or `__set` runs (zend_object's
/// properties_table is plain zvals; a `RefCell` per object was two borrow
/// checks per write and a panic on reentry).
///
/// A value is looked at by moving it out and back (`peek`): code given
/// the value must not touch the same slot meanwhile (it would find it
/// Undef). Writes go through `Cell::set`/`replace`, which put the new
/// value in before the old one is dropped, as PHP's ASSIGN frees the old
/// value after the store.
pub trait Slot {
    /// `f` of the value in the slot.
    fn peek<R>(&self, f: impl FnOnce(&Value) -> R) -> R;
    /// A copy of the value in the slot.
    fn cloned(&self) -> Value;
    /// `f` of the value in the slot, which it may change in place.
    fn modify<R>(&self, f: impl FnOnce(&mut Value) -> R) -> R;
    /// Store `v` as an assignment does: into the reference the slot
    /// holds, if it holds one, else into the slot. The old value goes
    /// after the store.
    fn assign(&self, v: Value);
}

/// Put `v` back into a slot that holds the Undef its look left there.
/// What comes out is that Undef, so it is forgotten rather than dropped:
/// `Cell::set` would reload the slot and test its tag again, because the
/// code in between (a clone's count increment, a release) may have
/// written memory the compiler cannot tell apart from the slot. That
/// reload and branch were most of what a `Cell` look cost over a borrow.
/// (Code that broke `peek`'s contract and wrote the slot meanwhile would
/// only leak that value: still safe.)
#[inline(always)]
fn put_back(slot: &Cell<Value>, v: Value) {
    let undef = slot.replace(v);
    debug_assert!(undef.is_undef());
    std::mem::forget(undef);
}

impl Slot for Cell<Value> {
    #[inline(always)]
    fn peek<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        let v = self.replace(Value::UNDEF);
        let r = f(&v);
        put_back(self, v);
        r
    }

    #[inline(always)]
    fn cloned(&self) -> Value {
        self.peek(Value::clone)
    }

    #[inline(always)]
    fn modify<R>(&self, f: impl FnOnce(&mut Value) -> R) -> R {
        let mut v = self.replace(Value::UNDEF);
        let r = f(&mut v);
        put_back(self, v);
        r
    }

    #[inline(always)]
    fn assign(&self, v: Value) {
        let old = self.replace(v);
        if let Some(cell) = old.as_reference() {
            // (The reference back in the slot, the value into it.)
            let v = self.replace(Value::UNDEF);
            let prev = std::mem::replace(&mut *cell.borrow_mut(), v);
            put_back(self, old);
            drop(prev);
        }
    }
}

/// [`Slot::modify`]'s put-back, for the interpreter's own write arms
/// that take a slot's value out themselves (`Cell::replace(Value::UNDEF)`).
#[inline(always)]
pub fn put_slot(slot: &Cell<Value>, v: Value) {
    put_back(slot, v);
}

/// An object's declared property slots: up to INLINE_PROPS inside the
/// object (one allocation for the object and its properties), more in a
/// buffer of their own. Fixed in number once made.
enum SlotCells {
    Inline { len: u8, cells: [Cell<Value>; INLINE_PROPS] },
    Heap(Vec<Cell<Value>>),
}

impl std::fmt::Debug for SlotCells {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // (Ids only: a value's Debug may lead back to this object.)
        write!(f, "{} slots", self.cells().len())
    }
}

impl Default for SlotCells {
    fn default() -> Self {
        SlotCells::Inline { len: 0, cells: Default::default() }
    }
}

impl From<Props> for SlotCells {
    #[inline]
    fn from(p: Props) -> SlotCells {
        match p.0 {
            PropsRepr::Inline { len, values } => SlotCells::Inline { len, cells: values.map(Cell::new) },
            // (Collected in place: the same buffer, the values as cells.)
            PropsRepr::Heap(v) => SlotCells::Heap(v.into_iter().map(Cell::new).collect()),
        }
    }
}

impl SlotCells {
    /// Copies of `values`, made in place: one copy per slot, as
    /// object_properties_init's of the default properties table (no
    /// [`Props`] in between to move).
    #[inline]
    fn copied(values: &[Value]) -> SlotCells {
        if values.len() > INLINE_PROPS {
            let mut heap = crate::array::values_buffer(values.len());
            heap.extend_from_slice(values);
            return SlotCells::Heap(heap.into_iter().map(Cell::new).collect());
        }
        // (By count: each copy a straight store, no per-cell bounds test.)
        let c = |v: &Value| Cell::new(v.clone());
        let u = || Cell::new(Value::UNDEF);
        let cells = match values {
            [] => [u(), u(), u(), u()],
            [a] => [c(a), u(), u(), u()],
            [a, b] => [c(a), c(b), u(), u()],
            [a, b, d] => [c(a), c(b), c(d), u()],
            [a, b, d, e, ..] => [c(a), c(b), c(d), c(e)],
        };
        SlotCells::Inline { len: values.len() as u8, cells }
    }

    #[inline(always)]
    fn cells(&self) -> &[Cell<Value>] {
        match self {
            SlotCells::Inline { len, cells } => &cells[..*len as usize],
            SlotCells::Heap(v) => v,
        }
    }

    /// Cell `i` ([`Object::slot_at`]): of the ones in the object, any of
    /// the INLINE_PROPS there, the padding past the count included (Null
    /// as [`Props`] makes it, Undef as `copied` does), which no slot
    /// number of the object's class names.
    #[inline(always)]
    fn at(&self, i: usize) -> Option<&Cell<Value>> {
        match self {
            SlotCells::Inline { cells, .. } => cells.get(i),
            SlotCells::Heap(v) => v.get(i),
        }
    }

    /// Every value gone, and a buffer of their own kept for the next
    /// object or array (see [`crate::array::keep_values_buffer`]).
    #[inline(always)]
    fn release(&mut self) {
        match self {
            SlotCells::Heap(v) => crate::array::keep_values_buffer(std::mem::take(v).into_iter().map(Cell::into_inner).collect()),
            SlotCells::Inline { len, cells } => {
                for c in &mut cells[..*len as usize] {
                    *c.get_mut() = Value::UNDEF;
                }
                *len = 0;
            }
        }
    }
}

/// A PHP object.
#[derive(Debug)]
pub struct Object {
    pub class: Rc<Class>,
    pub data: Option<Data>,
    /// Declared properties by slot; Undef where unset or uninitialized.
    slots: SlotCells,
    ids: Rc<Ids>,
    /// Dynamic properties and lazy state, for the few objects that have
    /// them (see [`Cold`]; [`Object::dynamic`], [`Object::lazy_info`]).
    cold: std::cell::OnceCell<Box<Cold>>,
    pub id: u32,
    /// Its destructor ran, or must not (its constructor threw).
    pub destructed: Cell<bool>,
    /// LAZY_UNINIT / LAZY_PROXY (PHP 8.4 lazy objects): 0 for a plain object.
    pub lazy: Cell<u8>,
}

// The hot part (#396): 200 bytes before the cold part moved out.
#[cfg(target_pointer_width = "64")]
const _: () =assert!(std::mem::size_of::<Object>() == 120);

impl Object {
    /// The declared property slots, one per declared property in slot
    /// order (see [`Slot`] for reading and writing one).
    #[inline(always)]
    pub fn slots(&self) -> &[Cell<Value>] {
        self.slots.cells()
    }

    /// Declared property slot `i`, for a read by a slot number that is
    /// the class's own (a cache entry's, from [`Class::slot`]): the same
    /// cell `slots().get(i)` gives, without reading the count of the ones
    /// kept in the object, so the common object's read is one compare
    /// with a constant. The object has one slot per property of its
    /// class (`with_slots`, `with_defaults`), so a slot number of the
    /// class never reaches the padding past the count; `slots()` is the
    /// way to see every slot there is.
    #[inline(always)]
    pub fn slot_at(&self, i: usize) -> Option<&Cell<Value>> {
        self.slots.at(i)
    }

    /// A copy of every declared property's value, in slot order.
    pub fn slot_values(&self) -> Props {
        self.slots().iter().map(Slot::cloned).collect()
    }

    /// Every declared property set from `values` (one per slot, in slot
    /// order; slots past the end of `values` become Undef). The old
    /// values go after all the new ones are in.
    pub fn set_slot_values(&self, values: &[Value]) {
        let old: Vec<Value> = self.slots().iter().enumerate().map(|(i, c)| c.replace(values.get(i).cloned().unwrap_or(Value::UNDEF))).collect();
        drop(old);
    }

    /// A new object of `class` with its properties' defaults.
    pub fn new(class: Rc<Class>, ids: &Rc<Ids>) -> Rc<Object> {
        let data = class.make_data.map(|make| make());
        Object::with_data(class, ids, data)
    }

    /// A new object of `class` beside this one (same id space), holding
    /// `data`: for native code that has an object but no context.
    pub fn sibling(&self, class: Rc<Class>, data: Option<Rc<dyn NativeData>>) -> Rc<Object> {
        Object::with_data(class, &self.ids, data)
    }

    /// This object's native state, if it is a `T`.
    #[inline]
    pub fn native<T: NativeData>(&self) -> Option<&T> {
        self.data.as_ref().and_then(|d| (&*d.0 as &dyn std::any::Any).downcast_ref::<T>())
    }

    /// A new object holding `data` (see [`Data`]).
    pub fn with_data(class: Rc<Class>, ids: &Rc<Ids>, data: Option<Rc<dyn NativeData>>) -> Rc<Object> {
        let slots: Props = class.properties.iter().map(|p| p.default.clone()).collect();
        Object::with_slots(class, ids, data, slots)
    }

    /// A new object whose slots start as `slots` (one value per declared
    /// property).
    pub fn with_slots(class: Rc<Class>, ids: &Rc<Ids>, data: Option<Rc<dyn NativeData>>, slots: Props) -> Rc<Object> {
        debug_assert_eq!(slots.len(), class.properties.len());
        Object::made(class, ids, data, || SlotCells::from(slots))
    }

    /// A new object whose slots start as copies of `defaults` (one value
    /// per declared property: the class's defaults, prepared once by
    /// whoever makes many), copied straight into it.
    #[inline]
    pub fn with_defaults(class: Rc<Class>, ids: &Rc<Ids>, data: Option<Rc<dyn NativeData>>, defaults: &[Value]) -> Rc<Object> {
        debug_assert_eq!(defaults.len(), class.properties.len());
        Object::made(class, ids, data, || SlotCells::copied(defaults))
    }

    /// The object, made in its block (which is there first: `slots` is
    /// called there, so the slots are written in place, not copied in),
    /// its table entry taken with it.
    #[inline(always)]
    fn made(class: Rc<Class>, ids: &Rc<Ids>, data: Option<Rc<dyn NativeData>>, slots: impl FnOnce() -> SlotCells) -> Rc<Object> {
        Rc::new_cyclic(|me| Object {
            class,
            data: data.map(Data),
            slots: slots(),
            ids: Rc::clone(ids),
            cold: std::cell::OnceCell::new(),
            id: ids.enter(me),
            destructed: Cell::new(false),
            lazy: Cell::new(0),
        })
    }

    /// A shallow copy (clone): same class, the properties copied, a new id.
    pub fn copy(&self) -> Rc<Object> {
        Rc::new_cyclic(|me| Object {
            class: Rc::clone(&self.class),
            data: match self.class.clone_data {
                Some(clone) => Some(Data(clone(self))),
                None => self.data.as_ref().map(|d| Data(Rc::clone(&d.0))),
            },
            // A property once passed by reference (ksort($this->a)) is a
            // plain value again in the clone, not shared with it.
            slots: SlotCells::from(self.slots().iter().map(|c| c.peek(crate::array::dup)).collect::<Props>()),
            ids: Rc::clone(&self.ids),
            cold: match self.cold.get() {
                Some(c) if !c.dynamic.borrow().is_empty() => {
                    std::cell::OnceCell::from(Box::new(Cold { dynamic: RefCell::new(c.dynamic.borrow().clone()), lazy_info: RefCell::new(None) }))
                }
                _ => std::cell::OnceCell::new(),
            },
            id: self.ids.enter(me),
            destructed: Cell::new(false),
            lazy: Cell::new(0),
        })
    }
}

impl Object {
    /// The drop of an object whose destructor is due: it lives on (same
    /// id, same properties, its own cold part, minus any lazy state) until
    /// the interpreter has run it. Out of line: most objects' classes have
    /// no destructor, and their drop stays small.
    #[cold]
    #[inline(never)]
    fn revive(&mut self) {
        let cold = std::mem::take(&mut self.cold);
        let lazy = cold.get().and_then(|c| c.lazy_info.borrow_mut().take());
        let revived = Rc::new(Object {
            class: Rc::clone(&self.class),
            data: self.data.take(),
            slots: std::mem::take(&mut self.slots),
            ids: Rc::clone(&self.ids),
            cold,
            id: self.id,
            destructed: Cell::new(true),
            lazy: Cell::new(0),
        });
        // (Its entry in the table is the revived object's now: no weak
        // reference is left to keep this memory once it has gone, and the
        // object is still found if its destructor saves it.)
        self.ids.track(self.id, Rc::downgrade(&revived));
        let queue = self.ids.queue.as_deref().unwrap_or(&self.ids);
        queue.pending.borrow_mut().push_back(revived);
        queue.due.set(queue.due.get() + 1);
        queue.queued.set(queue.queued.get() + 1);
        drop(lazy);
    }

    /// The dynamic properties and lazy state of a dropped object that has
    /// a cold part: the dynamic ones emptied (before the declared, as
    /// zend_object_std_dtor destroys `properties` before walking
    /// `properties_table`), the lazy state handed back to go with `data`.
    #[cold]
    #[inline(never)]
    fn drop_cold(cold: &mut Cold) -> Option<Box<Lazy>> {
        let dynamic = cold.dynamic.get_mut();
        if !dynamic.is_empty() {
            drop(std::mem::take(dynamic));
        }
        cold.lazy_info.get_mut().take()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // A lazy object's destructor never runs (an initialized proxy's real
        // instance has its own), as zend_objects_destroy_object skips them.
        if self.class.flags & CLASS_DESTRUCTOR != 0 && !self.destructed.get() && self.lazy.get() == 0 {
            self.revive();
            return;
        }
        if self.ids.monotonic {
            self.ids.untrack(self.id);
            return;
        }
        // Its properties go before its id does (PHP frees an object, and
        // runs the destructors that brings, before its handle is free):
        // emptied in place, their storage freed with the object after.
        // (A buffer of their own kept for the next object or array.) The
        // dynamic ones first, then the declared.
        let lazy = match self.cold.get_mut() {
            Some(cold) => Object::drop_cold(cold),
            None => None,
        };
        self.slots.release();
        if self.data.is_some() || lazy.is_some() {
            drop((self.data.take(), lazy));
        }
        // Its entry in the table emptied (no weak reference left to keep
        // this memory once it has gone; nothing upgrades the entry of an
        // object being dropped, so emptying it last is the same as first),
        // and its id back.
        self.ids.gone(self.id);
    }
}

#[cfg(test)]
mod props_tests {
    use super::*;

    #[test]
    fn a_few_properties_live_in_the_object_more_in_a_buffer() {
        for n in [0, 1, 3, 4, 5, 9] {
            let values: Vec<Value> = (0..n).map(Value::int).collect();
            let mut p = Props::from_slice(&values);
            assert_eq!((p.len(), matches!(p.0, PropsRepr::Inline { .. })), (n as usize, n <= INLINE_PROPS as i64));
            assert!(p.iter().map(Value::to_int).eq(0..n));
            assert!(Props::from(values.clone()).iter().map(Value::to_int).eq(0..n));
            if n > 0 {
                p[n as usize - 1] = Value::int(99);
                assert_eq!(p.last().map(Value::to_int), Some(99));
            }
            let copy = p.clone();
            p.clear();
            assert_eq!((p.len(), copy.len()), (0, n as usize));
        }
    }

    #[test]
    fn slots_are_cells_inline_or_in_a_buffer() {
        for n in [0usize, 1, 4, 5, 9] {
            let values: Vec<Value> = (0..n as i64).map(Value::int).collect();
            let mut s = SlotCells::from(Props::from_slice(&values));
            assert_eq!((s.cells().len(), matches!(s, SlotCells::Inline { .. })), (n, n <= INLINE_PROPS));
            assert!(s.cells().iter().map(|c| c.peek(Value::to_int)).eq(0..n as i64));
            if n > 0 {
                // A write through a shared view (no borrow to take).
                let cells = s.cells();
                let old = cells[n - 1].replace(Value::int(99));
                assert_eq!((old.to_int(), cells[n - 1].cloned().to_int()), (n as i64 - 1, 99));
            }
            s.release();
            assert_eq!(s.cells().len(), 0);
        }
    }

    /// `at` is `cells().get()` for every slot there is, however the slots
    /// were made, and None from INLINE_PROPS on (from the count on, in a
    /// buffer of their own); between the count and INLINE_PROPS it gives
    /// the padding, which holds no slot's value. After a release every
    /// slot there was is Undef.
    #[test]
    fn a_slot_by_number_is_the_cell_or_nothing_set() {
        for n in [0usize, 1, 3, 4, 5, 9] {
            let values: Vec<Value> = (0..n as i64).map(|i| Value::int(i + 10)).collect();
            for mut s in [SlotCells::from(Props::from_slice(&values)), SlotCells::copied(&values)] {
                assert_eq!(s.cells().len(), n);
                for i in 0..n {
                    assert!(std::ptr::eq(s.at(i).expect("a slot"), &s.cells()[i]));
                    assert_eq!(s.at(i).map(|c| c.peek(Value::to_int)), Some(i as i64 + 10));
                }
                let end = if n > INLINE_PROPS { n } else { INLINE_PROPS };
                assert!((end..end + 6).all(|i| s.at(i).is_none()), "{n} slots");
                assert!((n..end).all(|i| s.at(i).is_some_and(|c| c.peek(|v| v.is_undef() || v.is_null()))), "{n} slots, the padding");
                s.release();
                assert!((0..n).all(|i| s.at(i).is_none_or(|c| c.peek(Value::is_undef))), "{n} slots released");
            }
        }
    }

    #[test]
    fn assign_writes_through_a_reference_and_peek_puts_back() {
        let r = Rc::new(RefCell::new(Value::int(1)));
        let slot = Cell::new(Value::reference(Rc::clone(&r)));
        slot.assign(Value::int(2));
        // The reference stays in the slot; its value changed.
        assert!(slot.peek(Value::is_reference));
        assert_eq!(r.borrow().to_int(), 2);
        let plain = Cell::new(Value::int(1));
        plain.assign(Value::int(3));
        assert_eq!(plain.cloned().to_int(), 3);
        // A look leaves the value where it was.
        assert_eq!(plain.modify(|v| std::mem::replace(v, Value::int(4)).to_int()), 3);
        assert_eq!(plain.peek(Value::to_int), 4);
    }
}
