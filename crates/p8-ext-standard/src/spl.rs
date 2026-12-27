//! SPL's data structures: ArrayObject, ArrayIterator,
//! RecursiveArrayIterator, SplFixedArray, SplObjectStorage,
//! SplDoublyLinkedList (SplStack, SplQueue), SplHeap (SplMinHeap,
//! SplMaxHeap), SplPriorityQueue; the SPL interfaces; class_implements,
//! class_parents, class_uses.
//!
//! What PHP shows of them (var_dump) is a private property each keeps
//! (storage, dllist, heap...); other state is hidden ("\0..." properties).
//!
//! Reference: $PHP_SRC_PATH/ext/spl/spl_array.c, spl_fixedarray.c,
//! spl_observer.c, spl_dllist.c, spl_heap.c

use crate::arg;
use p8_runtime::array::{Key, PhpArray};
use p8_runtime::ext::{Builtin, ClassSpec, Constant, Ctx, Throw};
use p8_runtime::object::{CLASS_ABSTRACT, CLASS_INTERFACE, Native, Object, Slot, Visibility};
use p8_runtime::room;
use p8_runtime::string::PhpStr;
use p8_runtime::value::{Kind, Value};
use std::cell::RefCell;
use std::rc::Rc;

const PRIVATE: Visibility = Visibility::Private;
const PUBLIC: Visibility = Visibility::Public;

// ---------------------------------------------------------------------------
// Helpers

/// The slot of the property `name` (the class's own, or inherited).
pub(crate) fn slot(o: &Object, name: &str) -> Option<usize> {
    o.class.properties.iter().position(|p| p.name.as_bytes() == name.as_bytes())
}

pub(crate) fn get(o: &Object, name: &str) -> Value {
    slot(o, name).map_or(Value::NULL, |i| o.slots()[i].peek(Value::deref))
}

pub(crate) fn set(o: &Object, name: &str, v: Value) {
    if let Some(i) = slot(o, name) {
        o.slots()[i].set(v);
    }
}

pub(crate) fn int(o: &Object, name: &str) -> i64 {
    get(o, name).to_int()
}

pub(crate) fn array_of(v: Value) -> PhpArray {
    match v.into_array() {
        Ok(a) => Rc::unwrap_or_clone(a),
        Err(_) => PhpArray::new(),
    }
}

fn s(text: &str) -> Value {
    Value::str(text)
}

fn class_name(o: &Object) -> String {
    String::from_utf8_lossy(o.class.name.as_bytes()).into_owned()
}

fn shown_key(k: &Key) -> String {
    match k {
        Key::Int(i) => i.to_string(),
        Key::Str(s) => format!("\"{}\"", String::from_utf8_lossy(s.as_bytes())),
    }
}

/// A method of `this` by name, through the engine and whatever its
/// visibility (a subclass may override it: SplHeap::compare is protected).
pub(crate) fn call_this(ctx: &mut dyn Ctx, this: &Rc<Object>, name: &str, args: &mut [Value]) -> Result<Value, Throw> {
    let callee = p8_runtime::reflect::Callee::Method(Rc::clone(&this.class), PhpStr::from(name));
    ctx.invoke(&callee, Some(Rc::clone(this)), args)
}

/// A key as an array key (PHP's conversions; a bad one is a TypeError).
fn array_key(ctx: &mut dyn Ctx, k: &Value) -> Result<Key, Throw> {
    match Key::from_value(k) {
        Ok((key, _)) => Ok(key),
        Err(_) => Err(ctx.throw("TypeError", format!("Cannot access offset of type {} on array", k.type_name()))),
    }
}

// ---------------------------------------------------------------------------
// ArrayObject / ArrayIterator: the private "storage" (an array, or an
// object whose properties are the elements)

const STORAGE: (&str, Constant, Visibility) = ("storage", Constant::Null, PRIVATE);
const H_FLAGS: (&str, Constant, Visibility) = ("\0flags", Constant::Int(0), PUBLIC);
const H_ITCLASS: (&str, Constant, Visibility) = ("\0itclass", Constant::Str(b"ArrayIterator"), PUBLIC);
const H_POS: (&str, Constant, Visibility) = ("\0pos", Constant::Int(0), PUBLIC);

/// The array property `name`, moved out of its slot to be changed and then
/// put back with `set`: its slot was its only holder, so the change edits it
/// in place (a copy only when something else holds it too: SEPARATE_ARRAY).
fn take_array(o: &Object, name: &str) -> PhpArray {
    let Some(i) = slot(o, name) else { return PhpArray::new() };
    let v = o.slots()[i].take();
    if v.as_reference().is_some() {
        let inner = v.deref();
        o.slots()[i].set(v);
        return array_of(inner);
    }
    array_of(v)
}

/// The elements, to read: the storage array itself (a shared handle, as
/// spl_array_get_hash_table reads it in place), or the object's properties.
fn elements(o: &Object) -> Rc<PhpArray> {
    let storage = get(o, "storage");
    let Some(inner) = storage.as_object() else { return storage.into_array().unwrap_or_default() };
    let mut out = PhpArray::new();
    let slots = inner.slot_values();
    for (p, v) in inner.class.properties.iter().zip(slots.iter()) {
        if p.visibility == Visibility::Public && !p.is_internal() && !v.is_undef() {
            out.insert(Key::from_string(p.name.clone()), v.deref());
        }
    }
    for (k, v) in inner.dynamic().iter() {
        out.insert(k, v.deref());
    }
    Rc::new(out)
}

/// Change the elements (an object's properties are written back to it).
fn change<R>(o: &Object, f: impl FnOnce(&mut PhpArray) -> R) -> R {
    match get(o, "storage").into_object() {
        Ok(inner) => {
            let mut els = Rc::unwrap_or_clone(elements(o));
            let r = f(&mut els);
            let mut dynamic = PhpArray::new();
            for (k, v) in els.iter() {
                let declared = match &k {
                    Key::Str(n) => inner.class.slot(n.as_bytes(), None),
                    Key::Int(_) => None,
                };
                match declared {
                    Some(i) => inner.slots()[i].set(v.clone()),
                    None => dynamic.insert(k, v.clone()),
                }
            }
            *inner.dynamic_mut() = dynamic;
            r
        }
        Err(other) => {
            drop(other);
            let mut a = take_array(o, "storage");
            let r = f(&mut a);
            set(o, "storage", Value::array(a));
            r
        }
    }
}

/// spl_array_set_array (8.5): an object as the storage is deprecated, said
/// by `method` of ArrayObject or ArrayIterator (whichever `this` is).
fn object_storage_deprecated(ctx: &mut dyn Ctx, this: &Rc<Object>, method: &str) {
    let kind = if this.class.is_a(b"arrayiterator") { "ArrayIterator" } else { "ArrayObject" };
    ctx.deprecated(&format!(
        "{kind}::{method}(): Using an object as a backing array for {kind} is deprecated, as it allows violating class constraints and invariants"
    ));
}

/// What is stored for `storage`: an ArrayObject's or ArrayIterator's
/// elements, anything else itself.
fn ao_storage(storage: Value) -> Value {
    match storage.as_object() {
        Some(o) if slot(o, "storage").is_some() && (o.class.is_a(b"arrayobject") || o.class.is_a(b"arrayiterator")) => Value::array(elements(o)),
        _ => storage,
    }
}

fn ao_construct(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let storage = match arg(args, 0) {
        v if v.is_null_or_undef() => Value::array(PhpArray::new()),
        v if v.is_array() => v,
        v if v.is_object() => {
            object_storage_deprecated(ctx, this, "__construct");
            v
        }
        other => {
            let class = class_name(this);
            return Err(ctx.throw("TypeError", format!("{class}::__construct(): Argument #1 ($array) must be of type array, {} given", other.type_name())));
        }
    };
    set(this, "storage", ao_storage(storage));
    if args.len() > 1 {
        set(this, "\0flags", Value::int(arg(args, 1).to_int()));
    }
    if args.len() > 2 {
        set(this, "\0itclass", arg(args, 2));
    }
    set(this, "\0pos", Value::int(0));
    Ok(Value::NULL)
}

fn ao_offset_get(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let key = array_key(ctx, &arg(args, 0))?;
    match elements(this).get(&key) {
        Some(v) => Ok(v.deref()),
        None => {
            ctx.warn(&format!("Undefined array key {}", shown_key(&key)));
            Ok(Value::NULL)
        }
    }
}

fn ao_offset_set(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let v = arg(args, 1);
    match arg(args, 0) {
        k if k.is_null() => {
            change(this, |a| {
                let _ = a.push(v);
            });
        }
        k => {
            let key = array_key(ctx, &k)?;
            change(this, |a| a.insert(key, v));
        }
    }
    Ok(Value::NULL)
}

fn ao_offset_exists(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let key = array_key(ctx, &arg(args, 0))?;
    Ok(Value::bool(elements(this).get(&key).is_some_and(|v| !v.deref().is_null())))
}

fn ao_offset_unset(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let key = array_key(ctx, &arg(args, 0))?;
    change(this, |a| {
        a.remove(&key);
    });
    Ok(Value::NULL)
}

fn ao_append(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let v = arg(args, 0);
    change(this, |a| {
        let _ = a.push(v);
    });
    Ok(Value::NULL)
}

fn ao_count(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(elements(this).len() as i64))
}

fn ao_get_array_copy(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::array(elements(this)))
}

fn ao_exchange_array(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let old = elements(this);
    let new = match arg(args, 0) {
        v if v.is_array() => v,
        v if v.is_object() => {
            object_storage_deprecated(ctx, this, "exchangeArray");
            v
        }
        other => {
            return Err(ctx.throw("TypeError", format!("ArrayObject::exchangeArray(): Argument #1 ($array) must be of type array, {} given", other.type_name())));
        }
    };
    set(this, "storage", new);
    Ok(Value::array(old))
}

/// The object's own properties for Serializable's form: those a subclass
/// declares and the dynamic ones, by their mangled names.
fn members(o: &Object) -> PhpArray {
    let mut out = PhpArray::new();
    let slots = o.slot_values();
    for (p, v) in o.class.properties.iter().zip(slots.iter()) {
        let name = p.name.as_bytes();
        if name.starts_with(b"\0") || name == b"storage" || v.is_undef() {
            continue;
        }
        let key = match p.visibility {
            Visibility::Public => name.to_vec(),
            Visibility::Protected => [b"\0*\0".as_slice(), name].concat(),
            Visibility::Private => [b"\0".as_slice(), p.declaring_name.as_bytes(), b"\0", name].concat(),
        };
        out.insert(Key::from_string(PhpStr::new(key)), v.clone());
    }
    for (k, v) in o.dynamic().iter() {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// Serializable::serialize(): `x:i:FLAGS;STORAGE;m:MEMBERS` (spl_array_serialize).
fn ao_serialize(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let mut out = format!("x:i:{};", int(this, "\0flags")).into_bytes();
    out.extend(crate::serial::serialized(ctx, &get(this, "storage"))?);
    out.extend_from_slice(b";m:");
    out.extend(crate::serial::serialized(ctx, &Value::array(members(this)))?);
    Ok(Value::str(PhpStr::new(out)))
}

/// Serializable::unserialize(): what ao_serialize wrote, back.
fn ao_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = arg(args, 0).to_php_string().unwrap_or_else(PhpStr::empty);
    let bytes = data.as_bytes();
    if bytes.is_empty() {
        return Ok(Value::NULL);
    }
    let bad = |ctx: &mut dyn Ctx, at: usize| {
        Err(ctx.throw("UnexpectedValueException", format!("Error at offset {at} of {} bytes", bytes.len())))
    };
    let Some(rest) = bytes.strip_prefix(b"x:") else { return bad(ctx, 0) };
    let Some((flags, n)) = crate::serial::read_value(ctx, rest)? else { return bad(ctx, 2) };
    let Some(flags) = flags.as_int() else { return bad(ctx, 2) };
    let at = 2 + n;
    let Some((storage, n)) = crate::serial::read_value(ctx, &bytes[at..])? else { return bad(ctx, at) };
    let mut at = at + n;
    if bytes.get(at) == Some(&b';') {
        at += 1;
    }
    let Some(rest) = bytes[at..].strip_prefix(b"m:") else { return bad(ctx, at) };
    let Some((m, _)) = crate::serial::read_value(ctx, rest)? else { return bad(ctx, at + 2) };
    let Ok(m) = m.into_array() else { return bad(ctx, at + 2) };
    set(this, "\0flags", Value::int(flags));
    if storage.is_object() {
        object_storage_deprecated(ctx, this, "unserialize");
    }
    set(this, "storage", storage);
    for (k, v) in m.iter() {
        let key = match k {
            Key::Int(i) => i.to_string().into_bytes(),
            Key::Str(s) => s.as_bytes().to_vec(),
        };
        // A mangled name ("\0Class\0p", "\0*\0p") is a declared property's.
        let name = key.iter().rposition(|&c| c == 0).map_or(key.as_slice(), |i| &key[i + 1..]);
        if this.class.slots.contains_key(name) {
            this.class.write(this, name, this.class.name.as_bytes(), v.clone());
        } else {
            let k = Key::from_string(PhpStr::from(name));
            if !this.dynamic().contains_key(&k) {
                ctx.deprecated(&format!("Creation of dynamic property {}::${} is deprecated", String::from_utf8_lossy(this.class.name.as_bytes()), String::from_utf8_lossy(name)));
            }
            this.dynamic_mut().insert(k, v.clone());
        }
    }
    Ok(Value::NULL)
}

/// The bits of the flags that belong to the object, not to one value of
/// it (SPL_ARRAY_CLONE_MASK, less SPL_ARRAY_IS_SELF).
const AO_FLAGS: i64 = 0xFFFF;
/// SPL_ARRAY_IS_SELF: the object's own properties are its storage.
const AO_IS_SELF: i64 = 0x0100_0000;

/// The class that declares the storage: the one the messages and the
/// dumps name.
fn ao_base(o: &Object) -> &'static str {
    if o.class.is_a(b"arrayiterator") { "ArrayIterator" } else { "ArrayObject" }
}

/// ArrayObject::__serialize(): [flags, storage, other properties, the
/// iterator class unless it is ArrayIterator].
fn ao_magic_serialize(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let flags = int(this, "\0flags") & AO_FLAGS;
    let is_self = slot(this, "storage").is_some_and(|i| this.slots()[i].peek(Value::is_undef));
    let iterator = get(this, "\0itclass").to_php_string().filter(|c| !c.as_bytes().is_empty() && !c.as_bytes().eq_ignore_ascii_case(b"ArrayIterator"));
    Ok(Value::array(PhpArray::from_list(vec![
        Value::int(if is_self { flags | AO_IS_SELF } else { flags }),
        if is_self { Value::NULL } else { get(this, "storage") },
        Value::array(spl_members(this, ao_base(this).to_ascii_lowercase().as_bytes())),
        iterator.map_or(Value::NULL, Value::str),
    ])))
}

/// ArrayObject::__unserialize(array $data).
fn ao_magic_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = array_of(arg(args, 0));
    let at = |i: i64| data.get(&Key::Int(i)).map(Value::deref);
    let (flags, storage, members, iterator) = (at(0).and_then(|v| v.as_int()), at(1), at(2).and_then(|v| v.into_array().ok()), at(3).unwrap_or(Value::NULL));
    let (Some(flags), Some(storage), Some(members), true) = (flags, storage, members, iterator.is_null_or_undef() || iterator.as_str().is_some()) else {
        return Err(ctx.throw("UnexpectedValueException", "Incomplete or ill-typed serialization data".into()));
    };
    set(this, "\0flags", Value::int(flags & AO_FLAGS));
    if flags & AO_IS_SELF != 0 {
        set(this, "storage", Value::UNDEF);
    } else if storage.is_array() {
        set(this, "storage", storage);
    } else if storage.is_object() {
        object_storage_deprecated(ctx, this, "__unserialize");
        set(this, "storage", ao_storage(storage));
    } else {
        return Err(ctx.throw("InvalidArgumentException", "Passed variable is not an array or object".into()));
    }
    spl_restore_members(ctx, this, ao_base(this).to_ascii_lowercase().as_bytes(), &members)?;
    if let Some(name) = iterator.as_str() {
        let shown = String::from_utf8_lossy(name.as_bytes()).into_owned();
        let bad = |why: &str| format!("Cannot deserialize ArrayObject with iterator class '{shown}'; {why}");
        let Some(class) = ctx.class_load(name.as_bytes())? else {
            return Err(ctx.throw("UnexpectedValueException", bad("no such class exists")));
        };
        if !class.is_a(b"arrayiterator") {
            return Err(ctx.throw("UnexpectedValueException", bad("this class is not derived from ArrayIterator")));
        }
        set(this, "\0itclass", Value::str(class.name.clone()));
    }
    Ok(Value::NULL)
}

/// spl_array_get_debug_info: the properties, then the storage.
fn ao_info(o: &Object) -> PhpArray {
    let base = ao_base(o);
    let mut out = spl_members(o, base.to_ascii_lowercase().as_bytes());
    if slot(o, "storage").is_some_and(|i| !o.slots()[i].peek(Value::is_undef)) {
        out.insert(Key::from_string(PhpStr::from(format!("\0{base}\0storage").as_str())), get(o, "storage"));
    }
    out
}

fn ao_debug_info(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::array(ao_info(this)))
}

fn ao_get_flags(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(int(this, "\0flags")))
}

fn ao_set_flags(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    set(this, "\0flags", Value::int(arg(args, 0).to_int()));
    Ok(Value::NULL)
}

fn ao_get_iterator_class(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(get(this, "\0itclass"))
}

fn ao_set_iterator_class(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    set(this, "\0itclass", arg(args, 0));
    Ok(Value::NULL)
}

fn ao_get_iterator(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let name = get(this, "\0itclass").to_php_string().unwrap_or_else(|| PhpStr::from("ArrayIterator"));
    let Some(class) = ctx.class_load(name.as_bytes())? else {
        return Err(ctx.throw("Error", format!("Class \"{}\" not found", String::from_utf8_lossy(name.as_bytes()))));
    };
    let it = ctx.new_instance(&class, &mut [Value::array(elements(this))], true)?;
    Ok(Value::object(it))
}

/// The array sorts: the builtin of that name on the elements.
fn sorted(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value], builtin: &str) -> Result<Value, Throw> {
    let cell = Rc::new(RefCell::new(Value::array(elements(this))));
    let mut call_args = vec![Value::reference(Rc::clone(&cell))];
    call_args.extend(args.iter().map(Value::deref));
    let r = ctx.call(&s(builtin), &mut call_args)?;
    let sorted = array_of(cell.take());
    change(this, |a| *a = sorted);
    Ok(r)
}

fn ao_asort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "asort")
}

fn ao_ksort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "ksort")
}

fn ao_uasort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "uasort")
}

fn ao_uksort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "uksort")
}

fn ao_natsort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "natsort")
}

fn ao_natcasesort(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    sorted(ctx, this, args, "natcasesort")
}

// ArrayIterator: a position (a slot of the elements' hash) in "\0pos".

fn ai_current(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let els = elements(this);
    Ok(els.entry_at(int(this, "\0pos") as usize).map_or(Value::NULL, |(_, _, v)| v.deref()))
}

fn ai_key(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let els = elements(this);
    Ok(els.entry_at(int(this, "\0pos") as usize).map_or(Value::NULL, |(_, k, _)| k.into_value()))
}

fn ai_next(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let els = elements(this);
    let pos = els.entry_at(int(this, "\0pos") as usize).map_or(els.end_pos(), |(p, _, _)| p + 1);
    set(this, "\0pos", Value::int(pos as i64));
    Ok(Value::NULL)
}

fn ai_rewind(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    set(this, "\0pos", Value::int(0));
    Ok(Value::NULL)
}

fn ai_valid(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::bool(elements(this).entry_at(int(this, "\0pos") as usize).is_some()))
}

fn ai_seek(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let n = arg(args, 0).to_int();
    let els = elements(this);
    let mut pos = 0;
    for _ in 0..n.max(0) {
        match els.entry_at(pos) {
            Some((p, _, _)) => pos = p + 1,
            None => break,
        }
    }
    match els.entry_at(pos) {
        Some((p, _, _)) if n >= 0 => {
            set(this, "\0pos", Value::int(p as i64));
            Ok(Value::NULL)
        }
        _ => Err(ctx.throw("OutOfBoundsException", format!("Seek position {n} is out of range"))),
    }
}

// RecursiveArrayIterator

fn rai_has_children(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let els = elements(this);
    let child_arrays_only = int(this, "\0flags") & 4 != 0;
    Ok(Value::bool(match els.entry_at(int(this, "\0pos") as usize).map(|(_, _, v)| v.deref()) {
        Some(v) if v.is_array() => true,
        Some(v) if v.is_object() => !child_arrays_only,
        _ => false,
    }))
}

fn rai_get_children(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let els = elements(this);
    let child = els.entry_at(int(this, "\0pos") as usize).map_or(Value::NULL, |(_, _, v)| v.deref());
    if child.as_object().is_some_and(|o| o.class.is_a(b"recursivearrayiterator")) {
        return Ok(child);
    }
    // A new iterator of this one's class, with its flags.
    let class = Rc::clone(&this.class);
    let it = ctx.new_instance(&class, &mut [child, Value::int(int(this, "\0flags"))], true)?;
    Ok(Value::object(it))
}

// ---------------------------------------------------------------------------
// SplFixedArray: "\0data" (a list of its size); var_dump shows the elements.

const H_DATA: (&str, Constant, Visibility) = ("\0data", Constant::Null, PUBLIC);

fn fixed(o: &Object) -> PhpArray {
    array_of(get(o, "\0data"))
}

fn fixed_info(o: &Object) -> PhpArray {
    fixed(o)
}

/// An SplFixedArray index (spl_offset_convert_to_long), checked.
fn fixed_index(ctx: &mut dyn Ctx, o: &Object, k: &Value) -> Result<usize, Throw> {
    let k = k.deref();
    let i = match k.kind() {
        Kind::Int => k.as_int().expect("an int"),
        Kind::Bool => i64::from(k.as_bool().expect("a bool")),
        Kind::Float => k.as_float().expect("a float") as i64,
        Kind::Str => match p8_runtime::numeric::numeric_string(k.as_str().expect("a string").as_bytes()) {
            Some(p8_runtime::numeric::Number::Int(i)) => i,
            _ => return Err(ctx.throw("TypeError", "Cannot access offset of type string on SplFixedArray".into())),
        },
        _ => return Err(ctx.throw("TypeError", format!("Cannot access offset of type {} on SplFixedArray", k.type_name()))),
    };
    let len = fixed(o).len() as i64;
    if i < 0 || i >= len {
        return Err(ctx.throw("OutOfBoundsException", "Index invalid or out of range".into()));
    }
    Ok(i as usize)
}

/// `n` elements and `more`, all null (spl_fixedarray_init_non_empty_struct).
fn fixed_room(ctx: &mut dyn Ctx, n: usize, more: usize) -> Result<Vec<Value>, Throw> {
    let each = size_of::<Value>();
    room::ask(ctx, room::Size { n, each, extra: more * each }, room::Kind::MayFail)?;
    let mut list = room::list(ctx, n + more, room::Kind::MayFail)?;
    list.resize(n + more, Value::NULL);
    Ok(list)
}

fn fa_construct(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let n = if args.is_empty() { 0 } else { arg(args, 0).to_int() };
    if n < 0 {
        return Err(ctx.throw("ValueError", "SplFixedArray::__construct(): Argument #1 ($size) must be greater than or equal to 0".into()));
    }
    set(this, "\0data", Value::array(PhpArray::from_list(fixed_room(ctx, n as usize, 0)?)));
    Ok(Value::NULL)
}

fn fa_offset_get(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let i = fixed_index(ctx, this, &arg(args, 0))?;
    Ok(fixed(this).get_int(i as i64).map_or(Value::NULL, Value::deref))
}

fn fa_offset_set(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    if arg(args, 0).is_null() {
        return Err(ctx.throw("Error", "[] operator not supported for SplFixedArray".into()));
    }
    let i = fixed_index(ctx, this, &arg(args, 0))?;
    let mut data = fixed(this);
    data.insert(Key::Int(i as i64), arg(args, 1));
    set(this, "\0data", Value::array(data));
    Ok(Value::NULL)
}

fn fa_offset_exists(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let i = arg(args, 0).to_int();
    Ok(Value::bool(fixed(this).get_int(i).is_some_and(|v| !v.deref().is_null())))
}

fn fa_offset_unset(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let i = fixed_index(ctx, this, &arg(args, 0))?;
    let mut data = fixed(this);
    data.insert(Key::Int(i as i64), Value::NULL);
    set(this, "\0data", Value::array(data));
    Ok(Value::NULL)
}

fn fa_count(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(fixed(this).len() as i64))
}

fn fa_set_size(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let n = arg(args, 0).to_int();
    if n < 0 {
        return Err(ctx.throw("ValueError", "SplFixedArray::setSize(): Argument #1 ($size) must be greater than or equal to 0".into()));
    }
    let mut list = fixed_room(ctx, n as usize, 0)?;
    for (to, v) in list.iter_mut().zip(fixed(this).values()) {
        *to = v.clone();
    }
    set(this, "\0data", Value::array(PhpArray::from_list(list)));
    Ok(Value::TRUE)
}

fn fa_to_array(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::array(fixed(this)))
}

fn fa_from_array(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    let Ok(a) = arg(args, 0).into_array() else {
        return Err(ctx.throw("TypeError", "SplFixedArray::fromArray(): Argument #1 ($array) must be of type array".into()));
    };
    let keep = args.len() < 2 || arg(args, 1).to_bool();
    let list = if keep {
        let mut max = -1i64;
        for (k, _) in a.iter() {
            match k {
                Key::Int(i) if i >= 0 => max = max.max(i),
                _ => return Err(ctx.throw("ValueError", "array must contain only positive integer keys".into())),
            }
        }
        if max == i64::MAX {
            return Err(ctx.throw("ValueError", "integer overflow detected".into()));
        }
        let mut list = if max < 0 { Vec::new() } else { fixed_room(ctx, max as usize, 1)? };
        for (k, v) in a.iter() {
            if let Key::Int(i) = k {
                list[i as usize] = v.deref();
            }
        }
        list
    } else {
        a.values().map(Value::deref).collect()
    };
    let class = ctx.class(b"SplFixedArray").expect("SplFixedArray");
    let o = ctx.new_object(&class);
    set(&o, "\0data", Value::array(PhpArray::from_list(list)));
    Ok(Value::object(o))
}

fn fa_get_iterator(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let class = ctx.class(b"ArrayIterator").expect("ArrayIterator");
    let it = ctx.new_instance(&class, &mut [Value::array(fixed(this))], true)?;
    Ok(Value::object(it))
}

fn no_op(_: &mut dyn Ctx, _: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::NULL)
}

// ---------------------------------------------------------------------------
// SplObjectStorage: "\0map" (object id → [object, info]), "\0pos" (a
// slot of the map) and "\0index" (the iterator's key).

const H_MAP: (&str, Constant, Visibility) = ("\0map", Constant::Null, PUBLIC);
const H_INDEX: (&str, Constant, Visibility) = ("\0index", Constant::Int(0), PUBLIC);

/// The map, to read (a shared handle: no copy).
fn store(o: &Object) -> Rc<PhpArray> {
    get(o, "\0map").into_array().unwrap_or_default()
}

/// The map, to change and put back with `put_store` (in place: no copy).
fn take_store(o: &Object) -> PhpArray {
    take_array(o, "\0map")
}

fn put_store(o: &Object, map: PhpArray) {
    set(o, "\0map", Value::array(map));
}

fn store_info(o: &Object) -> PhpArray {
    let mut list = PhpArray::new();
    for v in store(o).values() {
        let pair = array_of(v.clone());
        let mut e = PhpArray::new();
        e.insert(Key::from_string(PhpStr::from("obj")), pair.get_int(0).cloned().unwrap_or(Value::NULL));
        e.insert(Key::from_string(PhpStr::from("inf")), pair.get_int(1).cloned().unwrap_or(Value::NULL));
        let _ = list.push(Value::array(e));
    }
    let mut out = PhpArray::new();
    out.insert(Key::from_string(PhpStr::from("\0SplObjectStorage\0storage")), Value::array(list));
    out
}

fn object_arg(ctx: &mut dyn Ctx, args: &[Value], method: &str) -> Result<Rc<Object>, Throw> {
    match arg(args, 0).into_object() {
        Ok(o) => Ok(o),
        Err(other) => Err(ctx.throw("TypeError", format!("SplObjectStorage::{method}(): Argument #1 ($object) must be of type object, {} given", other.type_name()))),
    }
}

fn os_attach_to(this: &Object, o: Rc<Object>, inf: Value) {
    let mut map = take_store(this);
    let pair = PhpArray::from_list(vec![Value::object(Rc::clone(&o)), inf]);
    map.insert(Key::Int(i64::from(o.id)), Value::array(pair));
    put_store(this, map);
}

/// SplObjectStorage::serialize(): "x:i:<count>;" then each "object,info;",
/// then "m:" and the other properties (spl_observer.c).
fn os_serialize(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let map = store(this);
    let mut s = crate::serial::Serializer::new(ctx);
    s.raw(b"x:");
    s.value(&Value::int(map.len() as i64))?;
    for pair in map.values() {
        let pair = array_of(pair.deref());
        s.value(&pair.get(&Key::Int(0)).map_or(Value::NULL, Value::deref))?;
        s.raw(b",");
        s.value(&pair.get(&Key::Int(1)).map_or(Value::NULL, Value::deref))?;
        s.raw(b";");
    }
    s.raw(b"m:");
    s.value(&Value::array(spl_members(this, b"splobjectstorage")))?;
    Ok(Value::str(PhpStr::new(s.finish())))
}

/// SplObjectStorage::unserialize(string): what serialize() wrote.
fn os_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = crate::str_arg(args, 0);
    let bytes = data.as_bytes();
    if bytes.is_empty() {
        return Ok(Value::NULL);
    }
    let bad = |ctx: &mut dyn Ctx, at: usize| ctx.throw("UnexpectedValueException", format!("Error at offset {at} of {} bytes", bytes.len()));
    if !bytes.starts_with(b"x:") {
        return Err(bad(ctx, 0));
    }
    let mut u = crate::serial::Unserializer::new(ctx, bytes);
    u.seek(2);
    let count = match u.value(ctx)?.ok().and_then(|v| v.as_int()) {
        Some(n) if n >= 0 => n,
        _ => return Err(bad(ctx, u.at())),
    };
    for _ in 0..count {
        let Some(o) = u.value(ctx)?.ok().and_then(|v| v.into_object().ok()) else { return Err(bad(ctx, u.at())) };
        if bytes.get(u.at()) != Some(&b',') {
            return Err(bad(ctx, u.at()));
        }
        u.seek(u.at() + 1);
        let Ok(inf) = u.value(ctx)? else { return Err(bad(ctx, u.at())) };
        if bytes.get(u.at()) != Some(&b';') {
            return Err(bad(ctx, u.at()));
        }
        u.seek(u.at() + 1);
        os_attach_to(this, o, inf);
    }
    if !bytes[u.at()..].starts_with(b"m:") {
        return Err(bad(ctx, u.at()));
    }
    u.seek(u.at() + 2);
    let Some(members) = u.value(ctx)?.ok().and_then(|v| v.into_array().ok()) else { return Err(bad(ctx, u.at())) };
    u.finish(ctx)?;
    spl_restore_members(ctx, this, b"splobjectstorage", &members)?;
    Ok(Value::NULL)
}

/// SplObjectStorage::__serialize(): [[object, info, ...], other properties].
fn os_magic_serialize(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let mut flat = Vec::new();
    for pair in store(this).values() {
        let pair = array_of(pair.deref());
        flat.push(pair.get(&Key::Int(0)).map_or(Value::NULL, Value::deref));
        flat.push(pair.get(&Key::Int(1)).map_or(Value::NULL, Value::deref));
    }
    let members = spl_members(this, b"splobjectstorage");
    Ok(Value::array(PhpArray::from_list(vec![Value::array(PhpArray::from_list(flat)), Value::array(members)])))
}

/// SplObjectStorage::__unserialize(array $data).
fn os_magic_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = array_of(arg(args, 0));
    let bad = |ctx: &mut dyn Ctx| ctx.throw("UnexpectedValueException", "Incomplete or ill-typed serialization data".into());
    let array_at = |i: i64| data.get(&Key::Int(i)).map(Value::deref).and_then(|v| v.into_array().ok());
    let (Some(pairs), Some(members)) = (array_at(0), array_at(1)) else {
        return Err(bad(ctx));
    };
    let items: Vec<Value> = pairs.values().map(Value::deref).collect();
    if !items.len().is_multiple_of(2) {
        return Err(ctx.throw("UnexpectedValueException", "Odd number of elements".into()));
    }
    for pair in items.chunks(2) {
        let Some(o) = pair[0].as_object() else {
            return Err(ctx.throw("UnexpectedValueException", "Non-object key".into()));
        };
        os_attach_to(this, Rc::clone(o), pair[1].clone());
    }
    spl_restore_members(ctx, this, b"splobjectstorage", &members)?;
    Ok(Value::NULL)
}

fn os_attach(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "attach")?;
    os_attach_to(this, o, arg(args, 1));
    Ok(Value::NULL)
}

fn os_detach(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "detach")?;
    let mut map = take_store(this);
    map.remove(&Key::Int(i64::from(o.id)));
    put_store(this, map);
    Ok(Value::NULL)
}

fn os_contains(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "contains")?;
    Ok(Value::bool(store(this).contains_key(&Key::Int(i64::from(o.id)))))
}

fn os_offset_exists(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "offsetExists")?;
    Ok(Value::bool(store(this).contains_key(&Key::Int(i64::from(o.id)))))
}

fn os_offset_get(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "offsetGet")?;
    match store(this).get(&Key::Int(i64::from(o.id))) {
        Some(pair) => Ok(pair.as_array().and_then(|p| p.get_int(1)).cloned().unwrap_or(Value::NULL)),
        None => Err(ctx.throw("UnexpectedValueException", "Object not found".into())),
    }
}

fn os_offset_set(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "offsetSet")?;
    os_attach_to(this, o, arg(args, 1));
    Ok(Value::NULL)
}

fn os_offset_unset(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    os_detach(ctx, this, args)
}

fn os_count(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let map = store(this);
    if arg(args, 0).to_int() == 1 {
        // COUNT_RECURSIVE: the stored objects' own counts too.
        let mut n = map.len() as i64;
        for v in map.values() {
            if let Some(inner) = v.as_array().and_then(|p| p.get_int(0)).and_then(Value::cloned_object)
                && inner.class.is_a(b"countable")
            {
                n += call_this(ctx, &inner, "count", &mut [])?.to_int();
            }
        }
        return Ok(Value::int(n));
    }
    Ok(Value::int(map.len() as i64))
}

fn storage_arg(ctx: &mut dyn Ctx, args: &[Value], method: &str) -> Result<Rc<Object>, Throw> {
    let other = arg(args, 0);
    match other.as_object() {
        Some(o) if o.class.is_a(b"splobjectstorage") => Ok(Rc::clone(o)),
        _ => Err(ctx.throw("TypeError", format!("SplObjectStorage::{method}(): Argument #1 ($storage) must be of type SplObjectStorage, {} given", other.type_name()))),
    }
}

fn os_add_all(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let other = storage_arg(ctx, args, "addAll")?;
    // (Theirs read first: `$s->addAll($s)` reads the map it changes.)
    let theirs = store(&other);
    let mut map = take_store(this);
    for (k, v) in theirs.iter() {
        map.insert(k, v.clone());
    }
    let n = map.len();
    put_store(this, map);
    Ok(Value::int(n as i64))
}

fn os_remove_all(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let other = storage_arg(ctx, args, "removeAll")?;
    let theirs = store(&other);
    let mut map = take_store(this);
    for (k, _) in theirs.iter() {
        map.remove(&k);
    }
    let n = map.len();
    put_store(this, map);
    Ok(Value::int(n as i64))
}

fn os_remove_all_except(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let other = storage_arg(ctx, args, "removeAllExcept")?;
    let keep = store(&other);
    let mut map = PhpArray::new();
    for (k, v) in store(this).iter() {
        if keep.contains_key(&k) {
            map.insert(k, v.clone());
        }
    }
    let n = map.len();
    put_store(this, map);
    Ok(Value::int(n as i64))
}

/// The entry at the position, if valid.
fn os_entry(o: &Object) -> Option<Rc<PhpArray>> {
    store(o).entry_at(int(o, "\0pos") as usize).map(|(_, _, v)| v.cloned_array().unwrap_or_default())
}

fn os_rewind(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    set(this, "\0pos", Value::int(0));
    set(this, "\0index", Value::int(0));
    Ok(Value::NULL)
}

fn os_valid(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::bool(os_entry(this).is_some()))
}

fn os_key(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(int(this, "\0index")))
}

fn os_current(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    match os_entry(this) {
        Some(pair) => Ok(pair.get_int(0).cloned().unwrap_or(Value::NULL)),
        None => Err(ctx.throw("RuntimeException", "Called current() on invalid iterator".into())),
    }
}

fn os_next(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let map = store(this);
    if let Some((p, _, _)) = map.entry_at(int(this, "\0pos") as usize) {
        set(this, "\0pos", Value::int(p as i64 + 1));
        set(this, "\0index", Value::int(int(this, "\0index") + 1));
    }
    Ok(Value::NULL)
}

/// SplObjectStorage::seek(int $offset): to the offset'th object, from
/// where the iterator is, or from the start when that is nearer.
fn os_seek(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let to = arg(args, 0).to_int();
    let map = store(this);
    if to < 0 || to >= map.len() as i64 {
        return Err(ctx.throw("OutOfBoundsException", format!("Seek position {to} is out of range")));
    }
    let (mut pos, index) = (int(this, "\0pos") as usize, int(this, "\0index"));
    let mut steps = to - index;
    if steps < 0 {
        // Back: as many before the current one, counted from the start.
        let mut before = 0;
        let mut at = 0;
        while let Some((p, _, _)) = map.entry_at(at).filter(|(p, _, _)| *p < pos) {
            (before, at) = (before + 1, p + 1);
        }
        steps = if -steps > to { to } else { before + steps };
        pos = 0;
    }
    for _ in 0..steps {
        let Some((p, _, _)) = map.entry_at(pos) else { break };
        pos = p + 1;
    }
    set(this, "\0pos", Value::int(pos as i64));
    set(this, "\0index", Value::int(to));
    Ok(Value::NULL)
}

fn os_get_info(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(os_entry(this).and_then(|p| p.get_int(1).cloned()).unwrap_or(Value::NULL))
}

fn os_set_info(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut map = take_store(this);
    if let Some((_, k, v)) = map.entry_at(int(this, "\0pos") as usize) {
        let mut pair = array_of(v.clone());
        pair.insert(Key::Int(1), arg(args, 0));
        map.insert(k, Value::array(pair));
    }
    put_store(this, map);
    Ok(Value::NULL)
}

fn os_get_hash(ctx: &mut dyn Ctx, _: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let o = object_arg(ctx, args, "getHash")?;
    Ok(Value::str(PhpStr::from(format!("{:032x}", o.id))))
}

// ---------------------------------------------------------------------------
// SplDoublyLinkedList (SplStack, SplQueue): private "flags" and "dllist";
// "\0pos" the iterator's index.

const IT_MODE_LIFO: i64 = 2;
const IT_MODE_DELETE: i64 = 1;
/// SplStack/SplQueue: the direction is fixed.
const IT_FIX: i64 = 4;

const DLL_FLAGS: (&str, Constant, Visibility) = ("flags", Constant::Int(0), PRIVATE);
const DLLIST: (&str, Constant, Visibility) = ("dllist", Constant::Null, PRIVATE);

/// Its flags (an SplStack's or SplQueue's fixed direction set the first time).
fn dll_flags(o: &Object) -> i64 {
    let f = int(o, "flags");
    if f & IT_FIX == 0 && (o.class.is_a(b"splstack") || o.class.is_a(b"splqueue")) {
        let f = if o.class.is_a(b"splstack") { IT_MODE_LIFO | IT_FIX } else { IT_FIX };
        set(o, "flags", Value::int(f));
        return f;
    }
    f
}

fn dll(o: &Object) -> Vec<Value> {
    dll_flags(o);
    array_of(get(o, "dllist")).values().cloned().collect()
}

fn put_dll(o: &Object, list: Vec<Value>) {
    set(o, "dllist", Value::array(PhpArray::from_list(list)));
}

/// The properties a subclass or its user added to an SPL object whose own
/// (declared by `own`) are internal, keyed as zend_std_get_properties keys them.
fn spl_members(o: &Object, own: &[u8]) -> PhpArray {
    let mut out = PhpArray::new();
    let slots = o.slot_values();
    for (i, p) in o.class.properties.iter().enumerate() {
        if p.declaring.as_slice() == own || p.name.as_bytes().starts_with(b"\0") || slots[i].is_undef() {
            continue;
        }
        let key = match p.visibility {
            Visibility::Public => p.name.as_bytes().to_vec(),
            Visibility::Protected => [b"\0*\0".as_slice(), p.name.as_bytes()].concat(),
            Visibility::Private => [b"\0".as_slice(), p.declaring_name.as_bytes(), b"\0", p.name.as_bytes()].concat(),
        };
        out.insert(Key::from_string(PhpStr::new(key)), p8_runtime::array::dup(&slots[i]));
    }
    drop(slots);
    for (k, v) in o.dynamic().iter() {
        out.insert(k, p8_runtime::array::dup(v));
    }
    out
}

/// The declared property object_properties_load finds for a member's name:
/// the one code in the class that name says it is private to sees (in the
/// builtin class `own`, where it says none or that class is gone), so one
/// saved with another visibility too. None: no such one (or it is `own`'s).
fn spl_member_slot(ctx: &mut dyn Ctx, o: &Object, own: &[u8], raw: &[u8]) -> Result<Option<usize>, Throw> {
    let (saved, name) = p8_runtime::object::unmangled(raw);
    let scope = match saved {
        Some(c) if c != b"*" => ctx.class_load(c)?,
        _ => None,
    };
    let Some(scope) = scope.or_else(|| ctx.class(own)) else { return Ok(None) };
    let Some(i) = o.class.slot(name, Some(&scope.lower)) else { return Ok(None) };
    let p = &o.class.properties[i];
    let sees = p8_runtime::object::ancestor(&o.class, &p.declaring).is_some_and(|c| p8_runtime::object::visible(p.visibility, c, Some(&scope)));
    Ok((sees && p.declaring.as_slice() != own && !p.is_internal()).then_some(i))
}

/// Restores __serialize's members (object_properties_load): a declared
/// property set as unserialize() sets one, anything else as a dynamic one
/// (deprecated, as any new dynamic property, where the class does not
/// allow them). One shared with something else stays shared.
fn spl_restore_members(ctx: &mut dyn Ctx, o: &Object, own: &[u8], members: &PhpArray) -> Result<(), Throw> {
    for (k, v) in members.iter() {
        let raw = match &k {
            Key::Str(s) => s.as_bytes().to_vec(),
            Key::Int(i) => i.to_string().into_bytes(),
        };
        let v = p8_runtime::array::dup(v);
        match spl_member_slot(ctx, o, own, &raw)? {
            Some(i) => {
                let p = &o.class.properties[i];
                if p.hooks & p8_runtime::object::HOOK_VIRTUAL != 0 {
                    return Err(ctx.throw(
                        "Error",
                        format!("Cannot unserialize value for virtual property {}::${}", String::from_utf8_lossy(p.declaring_name.as_bytes()), String::from_utf8_lossy(p.name.as_bytes())),
                    ));
                }
                crate::serial::set_slot(ctx, o, i, v)?;
            }
            None => {
                let name = p8_runtime::object::unmangled(&raw).1;
                if o.class.flags & p8_runtime::object::CLASS_ALLOW_DYNAMIC == 0 && !o.dynamic().contains_key(&k) {
                    let class = String::from_utf8_lossy(o.class.name.as_bytes()).into_owned();
                    ctx.deprecated(&format!("Creation of dynamic property {class}::${} is deprecated", String::from_utf8_lossy(name)));
                }
                o.dynamic_mut().insert(k, v);
            }
        }
    }
    Ok(())
}

/// SplDoublyLinkedList::serialize(): "i:<flags>;" then ":" and each
/// element serialized (spl_dllist.c).
fn dll_serialize(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let flags = dll_flags(this);
    let mut s = crate::serial::Serializer::new(ctx);
    s.raw(format!("i:{flags};").as_bytes());
    for v in dll(this) {
        s.raw(b":");
        s.value(&v)?;
    }
    Ok(Value::str(PhpStr::new(s.finish())))
}

/// SplDoublyLinkedList::unserialize(string): the elements serialize() wrote.
fn dll_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = crate::str_arg(args, 0);
    let bytes = data.as_bytes();
    if bytes.is_empty() {
        return Ok(Value::NULL);
    }
    let bad = |ctx: &mut dyn Ctx, at: usize| ctx.throw("UnexpectedValueException", format!("Error at offset {at} of {} bytes", bytes.len()));
    let mut u = crate::serial::Unserializer::new(ctx, bytes);
    let flags = match u.value(ctx)?.ok().and_then(|v| v.as_int()) {
        Some(f) => f,
        None => return Err(bad(ctx, 0)),
    };
    let mut list = Vec::new();
    while u.at() < bytes.len() {
        if bytes[u.at()] != b':' {
            return Err(bad(ctx, u.at()));
        }
        u.seek(u.at() + 1);
        match u.value(ctx)? {
            Ok(v) => list.push(v),
            Err(at) => return Err(bad(ctx, at)),
        }
    }
    u.finish(ctx)?;
    set(this, "flags", Value::int(flags));
    put_dll(this, list);
    Ok(Value::NULL)
}

/// SplDoublyLinkedList::__serialize(): [flags, elements, other properties].
fn dll_magic_serialize(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let flags = dll_flags(this);
    let list = Value::array(PhpArray::from_list(dll(this)));
    let members = Value::array(spl_members(this, b"spldoublylinkedlist"));
    Ok(Value::array(PhpArray::from_list(vec![Value::int(flags), list, members])))
}

/// SplDoublyLinkedList::__unserialize(array $data).
fn dll_magic_unserialize(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let data = array_of(arg(args, 0));
    let (flags, list, members) = (data.get(&Key::Int(0)).map(Value::deref), data.get(&Key::Int(1)).map(Value::deref), data.get(&Key::Int(2)).map(Value::deref));
    let (Some(flags), Some(list), Some(members)) =
        (flags.and_then(|v| v.as_int()), list.and_then(|v| v.into_array().ok()), members.and_then(|v| v.into_array().ok()))
    else {
        return Err(ctx.throw("UnexpectedValueException", "Incomplete or ill-typed serialization data".into()));
    };
    set(this, "flags", Value::int(flags));
    put_dll(this, list.values().map(Value::deref).collect());
    spl_restore_members(ctx, this, b"spldoublylinkedlist", &members)?;
    Ok(Value::NULL)
}

fn dll_push(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    l.push(arg(args, 0));
    put_dll(this, l);
    Ok(Value::NULL)
}

fn dll_unshift(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    l.insert(0, arg(args, 0));
    put_dll(this, l);
    Ok(Value::NULL)
}

fn dll_pop(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    let Some(v) = l.pop() else { return Err(ctx.throw("RuntimeException", "Can't pop from an empty datastructure".into())) };
    put_dll(this, l);
    Ok(v)
}

fn dll_shift(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    if l.is_empty() {
        return Err(ctx.throw("RuntimeException", "Can't shift from an empty datastructure".into()));
    }
    let v = l.remove(0);
    put_dll(this, l);
    Ok(v)
}

fn dll_top(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    match dll(this).last() {
        Some(v) => Ok(v.clone()),
        None => Err(ctx.throw("RuntimeException", "Can't peek at an empty datastructure".into())),
    }
}

fn dll_bottom(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    match dll(this).first() {
        Some(v) => Ok(v.clone()),
        None => Err(ctx.throw("RuntimeException", "Can't peek at an empty datastructure".into())),
    }
}

fn dll_is_empty(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::bool(dll(this).is_empty()))
}

fn dll_count(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(dll(this).len() as i64))
}

/// An index into the list (`what` names the method for the error).
fn dll_index(ctx: &mut dyn Ctx, len: usize, k: &Value, what: &str, inclusive: bool) -> Result<usize, Throw> {
    let k = k.deref();
    let i = match k.kind() {
        Kind::Int => k.as_int().expect("an int"),
        Kind::Str => match p8_runtime::numeric::numeric_string(k.as_str().expect("a string").as_bytes()) {
            Some(p8_runtime::numeric::Number::Int(i)) => i,
            _ => -1,
        },
        Kind::Float => k.as_float().expect("a float") as i64,
        Kind::Bool => i64::from(k.as_bool().expect("a bool")),
        _ => -1,
    };
    let limit = if inclusive { len as i64 } else { len as i64 - 1 };
    if i < 0 || i > limit {
        return Err(ctx.throw("OutOfRangeException", format!("SplDoublyLinkedList::{what}(): Argument #1 ($index) is out of range")));
    }
    Ok(i as usize)
}

fn dll_offset_exists(_: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let i = arg(args, 0).to_int();
    Ok(Value::bool(i >= 0 && (i as usize) < dll(this).len()))
}

fn dll_offset_get(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let l = dll(this);
    let i = dll_index(ctx, l.len(), &arg(args, 0), "offsetGet", false)?;
    Ok(l[i].clone())
}

fn dll_offset_set(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    match arg(args, 0) {
        k if k.is_null() => l.push(arg(args, 1)),
        k => {
            let i = dll_index(ctx, l.len(), &k, "offsetSet", false)?;
            l[i] = arg(args, 1);
        }
    }
    put_dll(this, l);
    Ok(Value::NULL)
}

fn dll_offset_unset(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    let i = dll_index(ctx, l.len(), &arg(args, 0), "offsetUnset", false)?;
    l.remove(i);
    put_dll(this, l);
    Ok(Value::NULL)
}

fn dll_add(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut l = dll(this);
    let i = dll_index(ctx, l.len(), &arg(args, 0), "add", true)?;
    l.insert(i, arg(args, 1));
    put_dll(this, l);
    Ok(Value::NULL)
}

fn dll_set_iterator_mode(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mode = arg(args, 0).to_int();
    let f = dll_flags(this);
    if f & IT_FIX != 0 && (f & IT_MODE_LIFO) != (mode & IT_MODE_LIFO) {
        return Err(ctx.throw("RuntimeException", "Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen".into()));
    }
    let new = (mode & (IT_MODE_LIFO | IT_MODE_DELETE)) | (f & IT_FIX);
    set(this, "flags", Value::int(new));
    Ok(Value::int(new))
}

fn dll_get_iterator_mode(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(dll_flags(this) & !IT_FIX))
}

fn dll_rewind(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let len = dll(this).len() as i64;
    let lifo = dll_flags(this) & IT_MODE_LIFO != 0;
    set(this, "\0pos", Value::int(if lifo { len - 1 } else { 0 }));
    Ok(Value::NULL)
}

fn dll_valid(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let pos = int(this, "\0pos");
    Ok(Value::bool(pos >= 0 && (pos as usize) < dll(this).len()))
}

fn dll_current(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let pos = int(this, "\0pos");
    Ok(if pos < 0 { Value::NULL } else { dll(this).get(pos as usize).cloned().unwrap_or(Value::NULL) })
}

fn dll_key(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(int(this, "\0pos")))
}

fn dll_step(this: &Object, forward: bool) {
    let f = dll_flags(this);
    let lifo = f & IT_MODE_LIFO != 0;
    let pos = int(this, "\0pos");
    if f & IT_MODE_DELETE != 0 {
        // Delete mode: the current element goes; the next is at the same
        // end.
        let mut l = dll(this);
        if pos >= 0 && (pos as usize) < l.len() {
            l.remove(pos as usize);
        }
        let len = l.len() as i64;
        put_dll(this, l);
        set(this, "\0pos", Value::int(if lifo { len - 1 } else { 0 }));
        return;
    }
    let step = if lifo == forward { -1 } else { 1 };
    set(this, "\0pos", Value::int(pos + step));
}

fn dll_next(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    dll_step(this, true);
    Ok(Value::NULL)
}

fn dll_prev(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    dll_step(this, false);
    Ok(Value::NULL)
}

// ---------------------------------------------------------------------------
// SplHeap (SplMinHeap, SplMaxHeap) and SplPriorityQueue: private "flags",
// "isCorrupted" and "heap" (a binary heap, in heap order). compare() is a
// method a subclass may override, so it is called as PHP code.

const HEAP_FLAGS: (&str, Constant, Visibility) = ("flags", Constant::Int(0), PRIVATE);
const PQ_FLAGS: (&str, Constant, Visibility) = ("flags", Constant::Int(1), PRIVATE);
const CORRUPTED: (&str, Constant, Visibility) = ("isCorrupted", Constant::Bool(false), PRIVATE);
const HEAP: (&str, Constant, Visibility) = ("heap", Constant::Null, PRIVATE);

fn heap(o: &Object) -> Vec<Value> {
    array_of(get(o, "heap")).values().cloned().collect()
}

fn put_heap(o: &Object, h: Vec<Value>) {
    set(o, "heap", Value::array(PhpArray::from_list(h)));
}

fn is_pq(o: &Object) -> bool {
    o.class.is_a(b"splpriorityqueue")
}

/// What compare() looks at: the element, or a queue entry's priority.
fn compared(o: &Object, v: &Value) -> Value {
    if is_pq(o) {
        array_of(v.clone()).get(&Key::from_string(PhpStr::from("priority"))).cloned().unwrap_or(Value::NULL)
    } else {
        v.clone()
    }
}

fn cmp(ctx: &mut dyn Ctx, this: &Rc<Object>, a: &Value, b: &Value) -> Result<i64, Throw> {
    let (x, y) = (compared(this, a), compared(this, b));
    match call_this(ctx, this, "compare", &mut [x, y]) {
        Ok(v) => Ok(v.to_int()),
        Err(e) => {
            set(this, "isCorrupted", Value::TRUE);
            Err(e)
        }
    }
}

fn check_heap(ctx: &mut dyn Ctx, this: &Object) -> Result<(), Throw> {
    if get(this, "isCorrupted").to_bool() {
        return Err(ctx.throw("RuntimeException", "Heap is corrupted, heap properties are no longer ensured.".into()));
    }
    Ok(())
}

fn heap_insert_value(ctx: &mut dyn Ctx, this: &Rc<Object>, v: Value) -> Result<(), Throw> {
    check_heap(ctx, this)?;
    let mut h = heap(this);
    h.push(v);
    let mut i = h.len() - 1;
    while i > 0 {
        let p = (i - 1) / 2;
        if cmp(ctx, this, &h[i], &h[p])? > 0 {
            h.swap(i, p);
            i = p;
        } else {
            break;
        }
    }
    put_heap(this, h);
    Ok(())
}

fn heap_extract_value(ctx: &mut dyn Ctx, this: &Rc<Object>) -> Result<Value, Throw> {
    check_heap(ctx, this)?;
    let mut h = heap(this);
    if h.is_empty() {
        return Err(ctx.throw("RuntimeException", "Can't extract from an empty heap".into()));
    }
    let top = h.swap_remove(0);
    let n = h.len();
    let mut i = 0;
    loop {
        let (l, r) = (2 * i + 1, 2 * i + 2);
        let mut best = i;
        if l < n && cmp(ctx, this, &h[l], &h[best])? > 0 {
            best = l;
        }
        if r < n && cmp(ctx, this, &h[r], &h[best])? > 0 {
            best = r;
        }
        if best == i {
            break;
        }
        h.swap(i, best);
        i = best;
    }
    put_heap(this, h);
    Ok(top)
}

/// A queue entry as its extract flags give it.
fn pq_out(this: &Object, entry: &Value) -> Value {
    let e = array_of(entry.clone());
    let data = e.get(&Key::from_string(PhpStr::from("data"))).cloned().unwrap_or(Value::NULL);
    let priority = e.get(&Key::from_string(PhpStr::from("priority"))).cloned().unwrap_or(Value::NULL);
    match int(this, "flags") & 3 {
        2 => priority,
        3 => entry.clone(),
        _ => data,
    }
}

fn heap_insert(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    heap_insert_value(ctx, this, arg(args, 0))?;
    Ok(Value::TRUE)
}

fn heap_extract(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    let v = heap_extract_value(ctx, this)?;
    Ok(if is_pq(this) { pq_out(this, &v) } else { v })
}

fn heap_top(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    check_heap(ctx, this)?;
    match heap(this).first() {
        Some(v) => Ok(if is_pq(this) { pq_out(this, v) } else { v.clone() }),
        None => Err(ctx.throw("RuntimeException", "Can't peek at an empty heap".into())),
    }
}

fn heap_count(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(heap(this).len() as i64))
}

fn heap_is_empty(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::bool(heap(this).is_empty()))
}

fn heap_valid(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::bool(!heap(this).is_empty()))
}

fn heap_current(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(heap(this).first().map_or(Value::NULL, |v| if is_pq(this) { pq_out(this, v) } else { v.clone() }))
}

fn heap_key(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(heap(this).len() as i64 - 1))
}

fn heap_next(ctx: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    if !heap(this).is_empty() {
        heap_extract_value(ctx, this)?;
    }
    Ok(Value::NULL)
}

fn heap_recover(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    set(this, "isCorrupted", Value::FALSE);
    Ok(Value::TRUE)
}

fn heap_is_corrupted(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(get(this, "isCorrupted"))
}

/// $a <=> $b (PHP's comparison).
fn spaceship(ctx: &mut dyn Ctx, a: &Value, b: &Value) -> Result<i64, Throw> {
    Ok(match p8_runtime::compare::order(ctx, a, b)? {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Equal) => 0,
        _ => 1,
    })
}

fn min_compare(ctx: &mut dyn Ctx, _: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(spaceship(ctx, &arg(args, 1), &arg(args, 0))?))
}

fn max_compare(ctx: &mut dyn Ctx, _: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(spaceship(ctx, &arg(args, 0), &arg(args, 1))?))
}

fn pq_insert(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let mut e = PhpArray::new();
    e.insert(Key::from_string(PhpStr::from("data")), arg(args, 0));
    e.insert(Key::from_string(PhpStr::from("priority")), arg(args, 1));
    heap_insert_value(ctx, this, Value::array(e))?;
    Ok(Value::TRUE)
}

fn pq_set_extract_flags(ctx: &mut dyn Ctx, this: &Rc<Object>, args: &mut [Value]) -> Result<Value, Throw> {
    let f = arg(args, 0).to_int() & 3;
    if f == 0 {
        return Err(ctx.throw("RuntimeException", "Must specify at least one extract flag".into()));
    }
    set(this, "flags", Value::int(f));
    Ok(Value::int(f))
}

fn pq_get_extract_flags(_: &mut dyn Ctx, this: &Rc<Object>, _: &mut [Value]) -> Result<Value, Throw> {
    Ok(Value::int(int(this, "flags")))
}

// ---------------------------------------------------------------------------
// Functions

/// The class an object or name gives (after autoloading when asked).
fn class_from(ctx: &mut dyn Ctx, v: &Value, autoload: bool, func: &str) -> Result<Option<Rc<p8_runtime::object::Class>>, Throw> {
    match v.as_object() {
        Some(o) => Ok(Some(Rc::clone(&o.class))),
        None => {
            let other = v;
            let name = other.to_php_string().unwrap_or_else(PhpStr::empty);
            let found = if autoload { ctx.class_load(name.as_bytes())? } else { ctx.class(name.as_bytes()) };
            if found.is_none() {
                let what = if autoload { " and could not be loaded" } else { "" };
                ctx.warn(&format!("{func}(): Class {} does not exist{what}", String::from_utf8_lossy(name.as_bytes())));
            }
            Ok(found)
        }
    }
}

/// class_implements(object|string $object_or_class, bool $autoload = true): name => name
fn class_implements(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    let autoload = args.len() < 2 || arg(args, 1).to_bool();
    let Some(class) = class_from(ctx, &arg(args, 0), autoload, "class_implements")? else { return Ok(Value::FALSE) };
    let mut out = PhpArray::new();
    for i in &class.interfaces {
        let name = ctx.class(i).map_or_else(|| PhpStr::from(&**i), |c| c.name.clone());
        out.insert(Key::from_string(name.clone()), Value::str(name));
    }
    Ok(Value::array(out))
}

/// class_parents(object|string $object_or_class, bool $autoload = true): name => name
fn class_parents(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    let autoload = args.len() < 2 || arg(args, 1).to_bool();
    let Some(class) = class_from(ctx, &arg(args, 0), autoload, "class_parents")? else { return Ok(Value::FALSE) };
    let mut out = PhpArray::new();
    let mut c = class.parent.clone();
    while let Some(p) = c {
        out.insert(Key::from_string(p.name.clone()), Value::str(p.name.clone()));
        c = p.parent.clone();
    }
    Ok(Value::array(out))
}

/// class_uses(object|string $object_or_class, bool $autoload = true): the
/// traits the class itself uses, name => name
fn class_uses(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    let autoload = args.len() < 2 || arg(args, 1).to_bool();
    let Some(class) = class_from(ctx, &arg(args, 0), autoload, "class_uses")? else { return Ok(Value::FALSE) };
    let mut out = PhpArray::new();
    for t in ctx.reflect_meta(&p8_runtime::reflect::Subject::Class(class)).traits {
        let name = ctx.class(t.as_bytes()).map_or(t, |c| c.name.clone());
        out.insert(Key::from_string(name.clone()), Value::str(name));
    }
    Ok(Value::array(out))
}

/// iterator_apply(Traversable $iterator, callable $callback, ?array $args = null): the count
fn iterator_apply(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    let Ok(it) = arg(args, 0).into_object() else {
        return Err(ctx.throw("TypeError", "iterator_apply(): Argument #1 ($iterator) must be of type Traversable".into()));
    };
    let callback = arg(args, 1);
    let call_args: Vec<Value> = match arg(args, 2).as_array() {
        Some(a) => a.values().cloned().collect(),
        None => Vec::new(),
    };
    call_this(ctx, &it, "rewind", &mut [])?;
    let mut n = 0;
    while call_this(ctx, &it, "valid", &mut [])?.to_bool() {
        n += 1;
        let mut a = call_args.clone();
        if !ctx.call(&callback, &mut a)?.to_bool() {
            break;
        }
        call_this(ctx, &it, "next", &mut [])?;
    }
    Ok(Value::int(n))
}

pub static BUILTINS: &[Builtin] = &[
    Builtin { name: "class_implements", run: class_implements, by_ref: &[] },
    Builtin { name: "class_parents", run: class_parents, by_ref: &[] },
    Builtin { name: "class_uses", run: class_uses, by_ref: &[] },
    Builtin { name: "iterator_apply", run: iterator_apply, by_ref: &[] },
];

/// They call PHP code (autoloaders, the callback).
pub const REENTER: &[&str] = &["class_implements", "class_parents", "class_uses", "iterator_apply"];

// ---------------------------------------------------------------------------
// The classes


const ARRAY_FLAGS: &[(&str, Constant)] = &[("STD_PROP_LIST", Constant::Int(1)), ("ARRAY_AS_PROPS", Constant::Int(2))];

const DLL_METHODS: &[(&str, Option<Native>)] = &[
    ("serialize", Some(Native::Method(dll_serialize))),
    ("unserialize", Some(Native::Method(dll_unserialize))),
    ("__serialize", Some(Native::Method(dll_magic_serialize))),
    ("__unserialize", Some(Native::Method(dll_magic_unserialize))),
    ("push", Some(Native::Method(dll_push))),
    ("pop", Some(Native::Method(dll_pop))),
    ("shift", Some(Native::Method(dll_shift))),
    ("unshift", Some(Native::Method(dll_unshift))),
    ("top", Some(Native::Method(dll_top))),
    ("bottom", Some(Native::Method(dll_bottom))),
    ("isEmpty", Some(Native::Method(dll_is_empty))),
    ("count", Some(Native::Method(dll_count))),
    ("offsetExists", Some(Native::Method(dll_offset_exists))),
    ("offsetGet", Some(Native::Method(dll_offset_get))),
    ("offsetSet", Some(Native::Method(dll_offset_set))),
    ("offsetUnset", Some(Native::Method(dll_offset_unset))),
    ("add", Some(Native::Method(dll_add))),
    ("setIteratorMode", Some(Native::Method(dll_set_iterator_mode))),
    ("getIteratorMode", Some(Native::Method(dll_get_iterator_mode))),
    ("rewind", Some(Native::Method(dll_rewind))),
    ("valid", Some(Native::Method(dll_valid))),
    ("current", Some(Native::Method(dll_current))),
    ("key", Some(Native::Method(dll_key))),
    ("next", Some(Native::Method(dll_next))),
    ("prev", Some(Native::Method(dll_prev))),
];

const HEAP_METHODS: &[(&str, Option<Native>)] = &[
    ("insert", Some(Native::Method(heap_insert))),
    ("extract", Some(Native::Method(heap_extract))),
    ("top", Some(Native::Method(heap_top))),
    ("count", Some(Native::Method(heap_count))),
    ("isEmpty", Some(Native::Method(heap_is_empty))),
    ("rewind", Some(Native::Method(no_op))),
    ("valid", Some(Native::Method(heap_valid))),
    ("current", Some(Native::Method(heap_current))),
    ("key", Some(Native::Method(heap_key))),
    ("next", Some(Native::Method(heap_next))),
    ("recoverFromCorruption", Some(Native::Method(heap_recover))),
    ("isCorrupted", Some(Native::Method(heap_is_corrupted))),
    ("compare", None),
];

const fn spec(name: &'static str, parent: Option<&'static str>, interfaces: &'static [&'static str], flags: u32) -> ClassSpec {
    ClassSpec { name, parent, interfaces, flags, properties: &[], methods: &[], constants: &[], debug_info: None }
}

pub static CLASSES: &[ClassSpec] = &[
    ClassSpec { methods: &[("serialize", None), ("unserialize", None)], ..spec("Serializable", None, &[], CLASS_INTERFACE) },
    ClassSpec { methods: &[("seek", None)], ..spec("SeekableIterator", None, &["Iterator"], CLASS_INTERFACE) },
    ClassSpec { methods: &[("hasChildren", None), ("getChildren", None)], ..spec("RecursiveIterator", None, &["Iterator"], CLASS_INTERFACE) },
    ClassSpec { methods: &[("getInnerIterator", None)], ..spec("OuterIterator", None, &["Iterator"], CLASS_INTERFACE) },
    ClassSpec { methods: &[("update", None)], ..spec("SplObserver", None, &[], CLASS_INTERFACE) },
    ClassSpec { methods: &[("attach", None), ("detach", None), ("notify", None)], ..spec("SplSubject", None, &[], CLASS_INTERFACE) },
    ClassSpec {
        properties: &[STORAGE, H_FLAGS, H_ITCLASS],
        methods: &[
            ("__construct", Some(Native::Method(ao_construct))),
            ("offsetExists", Some(Native::Method(ao_offset_exists))),
            ("offsetGet", Some(Native::Method(ao_offset_get))),
            ("offsetSet", Some(Native::Method(ao_offset_set))),
            ("offsetUnset", Some(Native::Method(ao_offset_unset))),
            ("append", Some(Native::Method(ao_append))),
            ("count", Some(Native::Method(ao_count))),
            ("getArrayCopy", Some(Native::Method(ao_get_array_copy))),
            ("exchangeArray", Some(Native::Method(ao_exchange_array))),
            ("getFlags", Some(Native::Method(ao_get_flags))),
            ("setFlags", Some(Native::Method(ao_set_flags))),
            ("getIterator", Some(Native::Method(ao_get_iterator))),
            ("getIteratorClass", Some(Native::Method(ao_get_iterator_class))),
            ("setIteratorClass", Some(Native::Method(ao_set_iterator_class))),
            ("asort", Some(Native::Method(ao_asort))),
            ("ksort", Some(Native::Method(ao_ksort))),
            ("uasort", Some(Native::Method(ao_uasort))),
            ("uksort", Some(Native::Method(ao_uksort))),
            ("natsort", Some(Native::Method(ao_natsort))),
            ("natcasesort", Some(Native::Method(ao_natcasesort))),
            ("serialize", Some(Native::Method(ao_serialize))),
            ("unserialize", Some(Native::Method(ao_unserialize))),
            ("__serialize", Some(Native::Method(ao_magic_serialize))),
            ("__unserialize", Some(Native::Method(ao_magic_unserialize))),
            ("__debugInfo", Some(Native::Method(ao_debug_info))),
        ],
        constants: ARRAY_FLAGS,
        debug_info: Some(ao_info),
        ..spec("ArrayObject", None, &["IteratorAggregate", "ArrayAccess", "Serializable", "Countable"], 0)
    },
    ClassSpec {
        properties: &[STORAGE, H_FLAGS, H_POS],
        methods: &[
            ("__construct", Some(Native::Method(ao_construct))),
            ("offsetExists", Some(Native::Method(ao_offset_exists))),
            ("offsetGet", Some(Native::Method(ao_offset_get))),
            ("offsetSet", Some(Native::Method(ao_offset_set))),
            ("offsetUnset", Some(Native::Method(ao_offset_unset))),
            ("append", Some(Native::Method(ao_append))),
            ("count", Some(Native::Method(ao_count))),
            ("getArrayCopy", Some(Native::Method(ao_get_array_copy))),
            ("getFlags", Some(Native::Method(ao_get_flags))),
            ("setFlags", Some(Native::Method(ao_set_flags))),
            ("asort", Some(Native::Method(ao_asort))),
            ("ksort", Some(Native::Method(ao_ksort))),
            ("uasort", Some(Native::Method(ao_uasort))),
            ("uksort", Some(Native::Method(ao_uksort))),
            ("natsort", Some(Native::Method(ao_natsort))),
            ("natcasesort", Some(Native::Method(ao_natcasesort))),
            ("serialize", Some(Native::Method(ao_serialize))),
            ("unserialize", Some(Native::Method(ao_unserialize))),
            ("__serialize", Some(Native::Method(ao_magic_serialize))),
            ("__unserialize", Some(Native::Method(ao_magic_unserialize))),
            ("__debugInfo", Some(Native::Method(ao_debug_info))),
            ("current", Some(Native::Method(ai_current))),
            ("key", Some(Native::Method(ai_key))),
            ("next", Some(Native::Method(ai_next))),
            ("rewind", Some(Native::Method(ai_rewind))),
            ("valid", Some(Native::Method(ai_valid))),
            ("seek", Some(Native::Method(ai_seek))),
        ],
        constants: ARRAY_FLAGS,
        debug_info: Some(ao_info),
        ..spec("ArrayIterator", None, &["SeekableIterator", "ArrayAccess", "Serializable", "Countable"], 0)
    },
    ClassSpec {
        methods: &[("hasChildren", Some(Native::Method(rai_has_children))), ("getChildren", Some(Native::Method(rai_get_children)))],
        constants: &[("CHILD_ARRAYS_ONLY", Constant::Int(4))],
        ..spec("RecursiveArrayIterator", Some("ArrayIterator"), &["RecursiveIterator"], 0)
    },
    ClassSpec {
        properties: &[H_DATA],
        methods: &[
            ("__construct", Some(Native::Method(fa_construct))),
            ("offsetExists", Some(Native::Method(fa_offset_exists))),
            ("offsetGet", Some(Native::Method(fa_offset_get))),
            ("offsetSet", Some(Native::Method(fa_offset_set))),
            ("offsetUnset", Some(Native::Method(fa_offset_unset))),
            ("count", Some(Native::Method(fa_count))),
            ("getSize", Some(Native::Method(fa_count))),
            ("setSize", Some(Native::Method(fa_set_size))),
            ("toArray", Some(Native::Method(fa_to_array))),
            ("jsonSerialize", Some(Native::Method(fa_to_array))),
            ("fromArray", Some(Native::Static(fa_from_array))),
            ("getIterator", Some(Native::Method(fa_get_iterator))),
            ("__wakeup", Some(Native::Method(no_op))),
        ],
        debug_info: Some(fixed_info),
        ..spec("SplFixedArray", None, &["IteratorAggregate", "ArrayAccess", "Countable", "JsonSerializable"], 0)
    },
    ClassSpec {
        properties: &[H_MAP, H_POS, H_INDEX],
        methods: &[
            ("attach", Some(Native::Method(os_attach))),
            ("serialize", Some(Native::Method(os_serialize))),
            ("unserialize", Some(Native::Method(os_unserialize))),
            ("__serialize", Some(Native::Method(os_magic_serialize))),
            ("__unserialize", Some(Native::Method(os_magic_unserialize))),
            ("detach", Some(Native::Method(os_detach))),
            ("contains", Some(Native::Method(os_contains))),
            ("addAll", Some(Native::Method(os_add_all))),
            ("removeAll", Some(Native::Method(os_remove_all))),
            ("removeAllExcept", Some(Native::Method(os_remove_all_except))),
            ("getInfo", Some(Native::Method(os_get_info))),
            ("setInfo", Some(Native::Method(os_set_info))),
            ("count", Some(Native::Method(os_count))),
            ("rewind", Some(Native::Method(os_rewind))),
            ("valid", Some(Native::Method(os_valid))),
            ("key", Some(Native::Method(os_key))),
            ("current", Some(Native::Method(os_current))),
            ("next", Some(Native::Method(os_next))),
            ("seek", Some(Native::Method(os_seek))),
            ("offsetExists", Some(Native::Method(os_offset_exists))),
            ("offsetGet", Some(Native::Method(os_offset_get))),
            ("offsetSet", Some(Native::Method(os_offset_set))),
            ("offsetUnset", Some(Native::Method(os_offset_unset))),
            ("getHash", Some(Native::Method(os_get_hash))),
        ],
        debug_info: Some(store_info),
        ..spec("SplObjectStorage", None, &["Countable", "SeekableIterator", "Serializable", "ArrayAccess"], 0)
    },
    ClassSpec {
        properties: &[DLL_FLAGS, DLLIST, H_POS],
        methods: DLL_METHODS,
        constants: &[("IT_MODE_LIFO", Constant::Int(2)), ("IT_MODE_FIFO", Constant::Int(0)), ("IT_MODE_DELETE", Constant::Int(1)), ("IT_MODE_KEEP", Constant::Int(0))],
        ..spec("SplDoublyLinkedList", None, &["Iterator", "Countable", "ArrayAccess", "Serializable"], 0)
    },
    ClassSpec { methods: &[("enqueue", Some(Native::Method(dll_push))), ("dequeue", Some(Native::Method(dll_shift)))], ..spec("SplQueue", Some("SplDoublyLinkedList"), &[], 0) },
    spec("SplStack", Some("SplDoublyLinkedList"), &[], 0),
    ClassSpec { properties: &[HEAP_FLAGS, CORRUPTED, HEAP], methods: HEAP_METHODS, ..spec("SplHeap", None, &["Iterator", "Countable"], CLASS_ABSTRACT) },
    ClassSpec { methods: &[("compare", Some(Native::Method(min_compare)))], ..spec("SplMinHeap", Some("SplHeap"), &[], 0) },
    ClassSpec { methods: &[("compare", Some(Native::Method(max_compare)))], ..spec("SplMaxHeap", Some("SplHeap"), &[], 0) },
    ClassSpec {
        properties: &[PQ_FLAGS, CORRUPTED, HEAP],
        methods: &[
            ("insert", Some(Native::Method(pq_insert))),
            ("extract", Some(Native::Method(heap_extract))),
            ("top", Some(Native::Method(heap_top))),
            ("count", Some(Native::Method(heap_count))),
            ("isEmpty", Some(Native::Method(heap_is_empty))),
            ("rewind", Some(Native::Method(no_op))),
            ("valid", Some(Native::Method(heap_valid))),
            ("current", Some(Native::Method(heap_current))),
            ("key", Some(Native::Method(heap_key))),
            ("next", Some(Native::Method(heap_next))),
            ("recoverFromCorruption", Some(Native::Method(heap_recover))),
            ("isCorrupted", Some(Native::Method(heap_is_corrupted))),
            ("setExtractFlags", Some(Native::Method(pq_set_extract_flags))),
            ("getExtractFlags", Some(Native::Method(pq_get_extract_flags))),
            ("compare", Some(Native::Method(max_compare))),
        ],
        constants: &[("EXTR_BOTH", Constant::Int(3)), ("EXTR_PRIORITY", Constant::Int(2)), ("EXTR_DATA", Constant::Int(1))],
        ..spec("SplPriorityQueue", None, &["Iterator", "Countable"], 0)
    },
];
