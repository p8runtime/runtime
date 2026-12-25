//! Memory whose size PHP code decides (a length, a count, a width): asked
//! for here before it is allocated, so that a size that cannot be had ends
//! the request that asked, as PHP's memory manager ends it, and never the
//! process (Rust's allocation failure is an abort, which nothing catches).
//!
//! A size is what PHP asks its own allocator for: `n * each + extra`
//! ([`Size`]). One that overflows, or is more than memory_limit by itself,
//! is refused with PHP's error; what the request holds already is not
//! counted (p8 does not measure it).

use crate::array::PhpArray;
use crate::ext::{Ctx, Throw};
use crate::string::PhpStr;
use crate::value::Value;

/// How PHP makes an allocation, which decides how going past memory_limit
/// ends the request (zend_mm_check_limit).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// It may fail (PHP's `fallible` functions: femalloc,
    /// zend_string_safe_falloc): the fatal error, whatever the size.
    /// Shutdown functions run.
    MayFail,
    /// It may not (emalloc): the same up to the hard limit
    /// (memory_hard_limit_percent); past it the request ends there, as
    /// PHP's process does.
    MustSucceed,
}

/// An allocation of `n * each + extra` bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub n: usize,
    pub each: usize,
    pub extra: usize,
}

/// A zend_string's header and its NUL, aligned (`_ZSTR_STRUCT_SIZE(0)`).
const STRING: usize = 32;
/// The hash part of a packed array, and a page (array storage is sized as
/// PHP's, which `tried to allocate` shows).
const PACKED: usize = 8;
const PAGE: usize = 4096;
/// The most elements an array has (HT_MAX_SIZE).
pub const MAX_ARRAY: usize = 1 << 30;

impl Size {
    /// A string of `n` pieces of `each` bytes and `more`
    /// (zend_string_safe_alloc).
    pub fn string(n: usize, each: usize, more: usize) -> Size {
        Size { n, each, extra: more.saturating_add(STRING) }
    }

    /// A list of `n` values (a packed zend_array's storage).
    pub fn list(n: usize) -> Size {
        Size { n, each: size_of::<Value>(), extra: PACKED }
    }

    /// Its bytes; None when they overflow.
    pub fn bytes(self) -> Option<usize> {
        self.n.checked_mul(self.each)?.checked_add(self.extra)
    }

    /// The bytes PHP's allocator takes for it: whole pages, as every
    /// allocation big enough to be refused is (zend_mm_alloc_huge).
    fn taken(bytes: usize) -> usize {
        bytes.checked_next_multiple_of(PAGE).unwrap_or(usize::MAX)
    }
}

/// Why an allocation was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// `n * each + extra` overflows.
    Overflow(Size),
    /// Past memory_limit: the bytes "tried to allocate".
    Limit(usize),
    /// Within the limit (or there is none), but the system has not got it.
    System,
}

/// Whether `size` may be had under a memory_limit of `limit` bytes.
pub fn check(size: Size, limit: usize) -> Result<usize, Refused> {
    let bytes = size.bytes().ok_or(Refused::Overflow(size))?;
    // (No limit is isize::MAX: more than that no allocation can have.)
    if bytes > limit.min(isize::MAX as usize) {
        return Err(Refused::Limit(Size::taken(bytes)));
    }
    Ok(bytes)
}

/// An allocation from this size on is tried before it is granted ([`ask`]):
/// the allocator maps one this big by itself and gives it back at once, so
/// the try costs two system calls, no memory.
const TRIED: usize = 1 << 26;

/// `size` checked against memory_limit and, when it is big, against what
/// the system has, nothing kept: for what grows a buffer it already has,
/// or allocates in more than one piece.
#[inline]
pub fn ask(ctx: &mut dyn Ctx, size: Size, kind: Kind) -> Result<(), Throw> {
    match check(size, ctx.memory_limit()) {
        Ok(bytes) if bytes >= TRIED => buffer::<u8>(ctx, bytes, kind).map(drop),
        Ok(_) => Ok(()),
        Err(refused) => Err(ctx.out_of_memory(refused, kind)),
    }
}

/// An empty buffer for a string of `n` pieces of `each` bytes and `more`.
pub fn string(ctx: &mut dyn Ctx, n: usize, each: usize, more: usize, kind: Kind) -> Result<Vec<u8>, Throw> {
    ask(ctx, Size::string(n, each, more), kind)?;
    buffer(ctx, n * each + more, kind)
}

/// An empty buffer for `n` values.
pub fn list(ctx: &mut dyn Ctx, n: usize, kind: Kind) -> Result<Vec<Value>, Throw> {
    ask(ctx, Size::list(n), kind)?;
    buffer(ctx, n, kind)
}

/// An array of `n` elements to be filled: a list, or keyed.
pub fn array(ctx: &mut dyn Ctx, n: usize, keyed: bool, kind: Kind) -> Result<PhpArray, Throw> {
    // (zend_hash_check_size.)
    if n > MAX_ARRAY {
        return Err(ctx.out_of_memory(Refused::Overflow(Size { n, each: 32, extra: 32 }), kind));
    }
    if !keyed {
        return Ok(PhpArray::from_list(list(ctx, n, kind)?));
    }
    // (Buckets of 32 bytes and a 4-byte hash slot each, in a power of two.)
    let slots = n.max(8).checked_next_power_of_two().unwrap_or(usize::MAX);
    ask(ctx, Size { n: slots, each: 36, extra: 0 }, kind)?;
    // (Its own storage is made as it fills.)
    Ok(PhpArray::new())
}

/// `v` given room for `more` items, the bytes asked for first.
pub fn grow<T>(ctx: &mut dyn Ctx, v: &mut Vec<T>, more: usize, kind: Kind) -> Result<(), Throw> {
    if v.capacity() - v.len() >= more {
        return Ok(());
    }
    ask(ctx, Size { n: v.len().saturating_add(more), each: size_of::<T>(), extra: 0 }, kind)?;
    v.try_reserve(more).map_err(|_| ctx.out_of_memory(Refused::System, kind))
}

/// A text shorter than this is let grow without asking ([`more`]).
pub const BIG: usize = 1 << 20;

/// Before `more` bytes are added to `out`, a string whose length shows
/// only as it is made: its room is made here once it is big (a compare
/// until then).
#[inline(always)]
pub fn more(ctx: &mut dyn Ctx, out: &mut Vec<u8>, more: usize, kind: Kind) -> Result<(), Throw> {
    if out.len().saturating_add(more) < BIG {
        return Ok(());
    }
    big(ctx, out, more, kind)
}

#[cold]
#[inline(never)]
fn big(ctx: &mut dyn Ctx, out: &mut Vec<u8>, more: usize, kind: Kind) -> Result<(), Throw> {
    if let Err(refused) = check(Size::string(1, out.len(), more), ctx.memory_limit()) {
        return Err(ctx.out_of_memory(refused, kind));
    }
    // (Twice the buffer, as it always grows; when the system has not got
    // that, what is needed.)
    if out.try_reserve(more).is_err() && out.try_reserve_exact(more).is_err() {
        return Err(ctx.out_of_memory(Refused::System, kind));
    }
    Ok(())
}

/// An empty buffer for `parts` strings to be joined in (`.`, which PHP
/// cannot let fail), of `len` bytes together as `string_len_hint` counts
/// them: with a little more, for a float whose text is longer than that.
pub fn joined(ctx: &mut dyn Ctx, len: usize, parts: usize) -> Result<Vec<u8>, Throw> {
    match check(Size::string(1, len, 0), ctx.memory_limit()) {
        Ok(_) => buffer(ctx, if len < BIG { len } else { len + 8 * parts }, Kind::MustSucceed),
        Err(refused) => Err(ctx.out_of_memory(refused, Kind::MustSucceed)),
    }
}

/// Before `more` bytes are appended to `s` (`.=`): its room is made here
/// once it is big. Refused, `s` is as it was.
pub fn append(ctx: &mut dyn Ctx, s: &mut PhpStr, more: usize) -> Result<(), Throw> {
    if s.may_append(more) {
        return Ok(());
    }
    if let Err(refused) = check(Size::string(1, s.len(), more), ctx.memory_limit()) {
        return Err(ctx.out_of_memory(refused, Kind::MustSucceed));
    }
    if !s.make_room(more) {
        return Err(ctx.out_of_memory(Refused::System, Kind::MustSucceed));
    }
    Ok(())
}

/// An empty buffer of `n` items, whose size was checked.
fn buffer<T>(ctx: &mut dyn Ctx, n: usize, kind: Kind) -> Result<Vec<T>, Throw> {
    let mut v = Vec::new();
    match v.try_reserve_exact(n) {
        Ok(()) => Ok(v),
        Err(_) => Err(ctx.out_of_memory(Refused::System, kind)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_checked_without_overflowing() {
        let limit = 128 << 20;
        assert_eq!(check(Size::string(2, 10, 5), limit), Ok(57));
        // PHP 8.6.1: str_repeat("ab", 1 << 40), str_pad("a", PHP_INT_MAX),
        // array_fill(0, 1 << 30, 0), str_repeat("abcd", PHP_INT_MAX).
        assert_eq!(check(Size::string(1 << 40, 2, 0), limit), Err(Refused::Limit(2_199_023_259_648)));
        assert_eq!(check(Size::string(1, i64::MAX as usize, 0), limit), Err(Refused::Limit(9_223_372_036_854_779_904)));
        assert_eq!(check(Size::list(1 << 30), limit), Err(Refused::Limit(17_179_873_280)));
        let over = Size::string(i64::MAX as usize, 4, 0);
        assert_eq!(check(over, limit), Err(Refused::Overflow(over)));
        for size in [Size::string(usize::MAX, 1, usize::MAX), Size::list(usize::MAX), Size { n: usize::MAX, each: 1, extra: 0 }] {
            assert!(check(size, usize::MAX).is_err(), "{size:?}");
        }
    }
}
