//! A web request's body, as PHP's SAPI layer hands it out: each byte once,
//! to php://input or to what parses the body, whoever asks first.
//!
//! Reference: $PHP_SRC_PATH/main/SAPI.c (sapi_read_post_block,
//! sapi_read_standard_form_data), $PHP_SRC_PATH/ext/standard/php_fopen_wrapper.c
//! (php_stream_input_read, php_stream_input_seek)

use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a stream asks for at a time.
const CHUNK: usize = 8192;

/// What was read of a body and can be read again (PHP's request_body).
type Kept = Rc<RefCell<Vec<u8>>>;

/// One request's body.
#[derive(Default)]
pub struct Body {
    /// The request's Content-Type, if it has one.
    pub content_type: Option<Vec<u8>>,
    /// Its Content-Length.
    pub length: usize,
    /// It is a POST.
    pub post: bool,
    /// What nobody read yet: `bytes` from `at` on.
    bytes: RefCell<Vec<u8>>,
    at: Cell<usize>,
    /// How much was read, by anyone.
    read: Cell<usize>,
    /// What a php://input opened now starts with.
    kept: RefCell<Kept>,
}

/// What a parser did with the bytes it was given.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub enum Took {
    /// It refused before it read them.
    #[default]
    Nothing,
    /// It read them, and php://input gives them again.
    Kept,
    /// It read them, and they are gone.
    Gone,
}

impl Body {
    /// A body the start of its request did `took` with.
    pub fn new(content_type: Option<Vec<u8>>, post: bool, bytes: &[u8], took: Took) -> Body {
        let (unread, kept) = match took {
            Took::Nothing => (bytes.to_vec(), Vec::new()),
            Took::Kept => (Vec::new(), bytes.to_vec()),
            Took::Gone => (Vec::new(), Vec::new()),
        };
        Body { content_type, length: bytes.len(), post, read: Cell::new(bytes.len() - unread.len()), bytes: RefCell::new(unread), at: Cell::new(0), kept: RefCell::new(Rc::new(RefCell::new(kept))) }
    }

    /// Give what is left, and what was kept before, to `parse`; what it
    /// says it did with them is done.
    pub fn parse<R>(&self, parse: impl FnOnce(&[u8], &[u8]) -> (Took, R)) -> R {
        let (took, r) = {
            let (bytes, kept) = (self.bytes.borrow(), Rc::clone(&self.kept.borrow()));
            parse(&bytes[self.at.get()..], &kept.borrow())
        };
        if took != Took::Nothing {
            let mut rest = std::mem::take(&mut *self.bytes.borrow_mut());
            rest.drain(..self.at.replace(0));
            self.read.set(self.read.get() + rest.len());
            if took == Took::Kept {
                // (A stream opened before goes on with what it had.)
                *self.kept.borrow_mut() = Rc::new(RefCell::new(rest));
            }
        }
        r
    }

    /// One chunk more into `kept`, unless `to` bytes were read already.
    fn pull(&self, kept: &Kept, to: usize) {
        if self.read.get() >= to {
            return;
        }
        let bytes = self.bytes.borrow();
        let from = self.at.get();
        let end = (from + CHUNK).min(bytes.len());
        kept.borrow_mut().extend_from_slice(&bytes[from..end]);
        self.at.set(end);
        self.read.set(self.read.get() + end - from);
    }
}

/// An open php://input.
pub struct Input {
    body: Rc<Body>,
    kept: Kept,
    /// How far the stream has read ahead: at least to where the script is.
    filled: usize,
}

impl Input {
    pub fn new(body: Rc<Body>) -> Input {
        let kept = Rc::clone(&body.kept.borrow());
        Input { body, kept, filled: 0 }
    }

    /// Up to `n` bytes at `pos`: what was read ahead, and of one chunk
    /// more when that is not enough. And whether that chunk was the end.
    pub fn read(&mut self, pos: usize, n: usize) -> (Vec<u8>, bool) {
        let part = |from: usize, to: usize| self.kept.borrow().get(from..to).map(<[u8]>::to_vec).unwrap_or_default();
        let mut out = part(pos, pos + (self.filled - pos).min(n));
        if out.len() == n {
            return (out, false);
        }
        let from = self.filled;
        self.body.pull(&self.kept, from + CHUNK);
        let end = (from + CHUNK).min(self.kept.borrow().len()).max(from);
        out.extend(part(from, end.min(from + n - out.len())));
        self.filled = end;
        (out, end == from)
    }

    /// How many bytes were read ahead of `pos`.
    pub fn ahead(&self, pos: usize) -> usize {
        self.filled - pos
    }

    /// Where a seek from `pos` ends (its end is that of what was read so
    /// far). None: before the start.
    pub fn seek(&mut self, pos: usize, offset: i64, whence: i64) -> Option<usize> {
        let from = match whence {
            1 => pos,
            2 => self.kept.borrow().len(),
            _ => 0,
        };
        let to = usize::try_from(i64::try_from(from).ok()?.checked_add(offset)?).ok()?;
        // (Forward within what was read ahead, that stays.)
        if whence == 2 || to < pos || to > self.filled {
            self.filled = to;
        }
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_is_read_once_and_a_stream_keeps_what_it_read() {
        let bytes: Vec<u8> = (0..20000u32).map(|i| (i % 251) as u8).collect();
        let body = Rc::new(Body::new(None, false, &bytes, Took::Nothing));
        let mut input = Input::new(Rc::clone(&body));
        assert_eq!(input.read(0, 10), (bytes[..10].to_vec(), false));
        assert_eq!(input.ahead(10), CHUNK - 10);
        let rest = body.parse(|left, before| {
            assert_eq!(before, &bytes[..CHUNK]);
            (Took::Kept, left.to_vec())
        });
        assert_eq!(rest, &bytes[CHUNK..]);
        // The stream has its chunk and no more; one opened now has the rest.
        assert_eq!(input.read(10, 30000), (bytes[10..CHUNK].to_vec(), true));
        assert_eq!(Input::new(Rc::clone(&body)).read(0, 5), (bytes[CHUNK..CHUNK + 5].to_vec(), false));
        body.parse(|left, _| {
            assert!(left.is_empty());
            (Took::Gone, ())
        });
        assert_eq!(input.seek(10, 100_000, 1), Some(100_010));
        assert_eq!(input.read(100_010, 5), (Vec::new(), true));
        assert_eq!(input.seek(100_010, -1, 0), None);
    }
}
