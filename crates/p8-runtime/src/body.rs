//! A web request's body, as PHP's SAPI layer hands it out: each byte once,
//! to php://input or to what parses the body, whoever asks first.
//!
//! Reference: $PHP_SRC_PATH/main/SAPI.c (sapi_read_post_block,
//! sapi_read_standard_form_data), $PHP_SRC_PATH/ext/standard/php_fopen_wrapper.c
//! (php_stream_input_read, php_stream_input_seek)

use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What was read of a body and can be read again (PHP's request_body):
/// from `start` to `end` of its bytes. It grows as streams read on.
struct Kept {
    start: usize,
    end: Cell<usize>,
}

/// One request's body.
#[derive(Default)]
pub struct Body {
    /// The request's Content-Type, if it has one.
    pub content_type: Option<Vec<u8>>,
    /// Its Content-Length.
    pub length: usize,
    /// It is a POST.
    pub post: bool,
    /// The bytes (none when they went to a parser as the request began).
    bytes: Vec<u8>,
    /// How many were read, by anyone.
    read: Cell<usize>,
    /// What a php://input opened now starts with.
    kept: RefCell<Rc<Kept>>,
}

impl Default for Kept {
    fn default() -> Kept {
        Kept { start: 0, end: Cell::new(0) }
    }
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
        let body = Body { content_type, length: bytes.len(), post, bytes: if took == Took::Gone { Vec::new() } else { bytes.to_vec() }, ..Body::default() };
        body.took(took);
        body
    }

    /// What nobody read yet.
    fn unread(&self) -> &[u8] {
        &self.bytes[self.read.get()..]
    }

    fn took(&self, took: Took) {
        if took == Took::Nothing {
            return;
        }
        let start = self.read.replace(self.bytes.len());
        if took == Took::Kept {
            // (A stream opened before goes on with what it had.)
            *self.kept.borrow_mut() = Rc::new(Kept { start, end: Cell::new(self.bytes.len()) });
        }
    }

    /// Give what is left, and what was kept before, to `parse`; what it
    /// says it did with them is done.
    pub fn parse<R>(&self, parse: impl FnOnce(&[u8], &[u8]) -> (Took, R)) -> R {
        let kept = Rc::clone(&self.kept.borrow());
        let (took, r) = parse(self.unread(), &self.bytes[kept.start..kept.end.get()]);
        self.took(took);
        r
    }
}

/// An open php://input.
pub struct Input {
    body: Rc<Body>,
    kept: Rc<Kept>,
    /// How far the stream has read ahead: at least to where the script is.
    filled: usize,
    /// The size of its buffer: what a read into it asks for.
    room: usize,
}

impl Input {
    pub fn new(body: Rc<Body>) -> Input {
        let kept = Rc::clone(&body.kept.borrow());
        Input { body, kept, filled: 0, room: 0 }
    }

    /// The bytes from `from` to `to` of what can be read again.
    fn part(&self, from: usize, to: usize) -> &[u8] {
        self.body.bytes[self.kept.start..self.kept.end.get()].get(from..to).unwrap_or_default()
    }

    /// Up to `n` bytes at `pos`: what was read ahead, and of one read more
    /// when that is not enough (stream_set_chunk_size()'s `chunk`: the
    /// buffer grows by it when it is smaller, and 1 is no buffer). And
    /// whether that read found the end.
    pub fn read(&mut self, pos: usize, n: usize, chunk: usize) -> (Vec<u8>, bool) {
        let mut out = self.part(pos, pos + self.ahead(pos).min(n)).to_vec();
        if out.len() == n {
            return (out, false);
        }
        let left = n - out.len();
        let count = if chunk == 1 {
            left
        } else {
            if self.room < chunk {
                self.room += chunk;
            }
            self.room
        };
        // php_stream_input_read: more of the body when less than what this
        // read ends at was read of it, by anyone.
        let (from, read) = (self.filled, self.body.read.get());
        if read < from + count {
            let more = self.body.unread().len().min(count);
            if more > 0 {
                self.kept.end.set(self.kept.end.get() + more);
                self.body.read.set(read + more);
            }
        }
        let end = (from + count).min(self.kept.end.get() - self.kept.start).max(from);
        out.extend_from_slice(self.part(from, end.min(from + left)));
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
            2 => self.kept.end.get() - self.kept.start,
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

    const CHUNK: usize = 8192;

    #[test]
    fn a_byte_is_read_once_and_a_stream_keeps_what_it_read() {
        let bytes: Vec<u8> = (0..20000u32).map(|i| (i % 251) as u8).collect();
        let body = Rc::new(Body::new(None, false, &bytes, Took::Nothing));
        let mut input = Input::new(Rc::clone(&body));
        assert_eq!(input.read(0, 10, CHUNK), (bytes[..10].to_vec(), false));
        assert_eq!(input.ahead(10), CHUNK - 10);
        let rest = body.parse(|left, before| {
            assert_eq!(before, &bytes[..CHUNK]);
            (Took::Kept, left.to_vec())
        });
        assert_eq!(rest, &bytes[CHUNK..]);
        // The stream has its chunk and no more; one opened now has the rest.
        assert_eq!(input.read(10, 30000, CHUNK), (bytes[10..CHUNK].to_vec(), true));
        assert_eq!(Input::new(Rc::clone(&body)).read(0, 5, CHUNK), (bytes[CHUNK..CHUNK + 5].to_vec(), false));
        body.parse(|left, _| {
            assert!(left.is_empty());
            (Took::Gone, ())
        });
        assert_eq!(input.seek(10, 100_000, 1), Some(100_010));
        assert_eq!(input.read(100_010, 5, CHUNK), (Vec::new(), true));
        assert_eq!(input.seek(100_010, -1, 0), None);
    }
}
