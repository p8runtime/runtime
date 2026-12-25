//! Compares a run's output with the test's expectation, byte for byte, as
//! php-src's run-tests.php does (its run_test() and expectf_to_regex()).

use regex::bytes::{Regex, RegexBuilder};

#[derive(Debug, Clone)]
pub enum Expectation {
    Exact(Vec<u8>),
    Format(Vec<u8>),
    Regex(Vec<u8>),
}

impl Expectation {
    pub fn text(&self) -> &[u8] {
        match self {
            Expectation::Exact(s) | Expectation::Format(s) | Expectation::Regex(s) => s,
        }
    }
}

/// Whether `actual` is what the test expects. An error means the
/// expectation is a pattern this runner cannot compile, so it has no answer.
pub fn match_output(actual: &[u8], expected: &Expectation) -> Result<bool, String> {
    let actual = normalize(actual);
    let wanted = normalize(expected.text());
    let pattern = match expected {
        Expectation::Exact(_) => return Ok(actual == wanted),
        Expectation::Format(_) => expectf_to_regex(&wanted)?,
        Expectation::Regex(_) => pcre(&wanted)?,
    };
    // As there: `'/^' . $wanted_re . '$/s'`, without a group around it.
    Ok(compile(&format!("^{pattern}$"))?.is_match(&actual))
}

/// trim(), then CRLF -> LF.
fn normalize(s: &[u8]) -> Vec<u8> {
    replace(trim(s), b"\r\n", b"\n")
}

/// PHP 8.6's trim(): the form feed is new in 8.6.
pub fn trim(s: &[u8]) -> &[u8] {
    let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | 0);
    let start = s.iter().position(|b| !blank(b)).unwrap_or(s.len());
    let end = s.iter().rposition(|b| !blank(b)).map_or(start, |i| i + 1);
    &s[start..end]
}

/// str_replace() on bytes.
pub fn replace(s: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = find(rest, from) {
        out.extend_from_slice(&rest[..at]);
        out.extend_from_slice(to);
        rest = &rest[at + from.len()..];
    }
    out.extend_from_slice(rest);
    out
}

pub fn find(s: &[u8], needle: &[u8]) -> Option<usize> {
    s.windows(needle.len()).position(|w| w == needle)
}

/// PHP's patterns have no /u: a byte is a character.
fn compile(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .unicode(false)
        .dot_matches_new_line(true)
        .octal(true)
        .size_limit(256 << 20)
        .build()
        .map_err(|e| format!("the runner cannot compile the expected pattern: {e}"))
}

/// expectf_to_regex(): everything outside `%r…%r` quoted, then the
/// placeholders replaced, inside `%r…%r` too.
fn expectf_to_regex(wanted: &[u8]) -> Result<String, String> {
    let mut pattern = String::new();
    let mut rest = wanted;
    loop {
        let section = find(rest, b"%r").and_then(|start| find(&rest[start + 2..], b"%r").map(|len| (start, len)));
        // (An unbalanced %r is text, as is everything after it.)
        let Some((start, len)) = section else {
            quote(rest, &mut pattern);
            break;
        };
        quote(&rest[..start], &mut pattern);
        pattern.push('(');
        pattern.push_str(&pcre(&rest[start + 2..start + 2 + len])?);
        pattern.push(')');
        rest = &rest[start + 2 + len + 2..];
    }
    Ok(placeholders(&pattern))
}

/// preg_quote(). `%` stays as it is, for `placeholders`.
fn quote(text: &[u8], pattern: &mut String) {
    for &b in text {
        match b {
            b'%' | b' ' | b'\n' | b'_' => pattern.push(b as char),
            _ if b.is_ascii_alphanumeric() => pattern.push(b as char),
            _ => pattern.push_str(&format!("\\x{b:02x}")),
        }
    }
}

fn placeholders(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let piece = match rest.as_bytes().get(at + 1) {
            Some(b'e') => "/",
            Some(b's') => r"[^\r\n]+",
            Some(b'S') => r"[^\r\n]*",
            Some(b'a') => r".+?",
            Some(b'A') => r".*?",
            Some(b'w') => r"\s*",
            Some(b'i') => r"[+-]?\d+",
            Some(b'd') => r"\d+",
            Some(b'x') => r"[0-9a-fA-F]+",
            // There: [+-]?(?:\d+|(?=\.\d))(?:\.\d+)?(?:[Ee][+-]?\d+)?
            Some(b'f') => r"[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:[Ee][+-]?\d+)?",
            Some(b'c') => r".",
            Some(b'0') => r"\x00",
            _ => {
                out.push('%');
                rest = &rest[at + 1..];
                continue;
            }
        };
        out.push_str(piece);
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// A PCRE pattern in the regex crate's syntax: bytes past ASCII as escapes,
/// and what PCRE reads as text but the crate does not. Lookaround and
/// backreferences have no equivalent there.
fn pcre(pattern: &[u8]) -> Result<String, String> {
    let mut out = String::with_capacity(pattern.len());
    let mut class = false;
    let mut i = 0;
    while let Some(&b) = pattern.get(i) {
        let next = pattern.get(i + 1).copied();
        i += 1;
        match b {
            b'\\' => {
                i += 1;
                match next {
                    Some(b'1'..=b'9') if !class => {
                        return Err("the runner cannot compile the expected pattern: it has a backreference".into());
                    }
                    // Word boundaries in the crate, plain characters in PCRE.
                    Some(c @ (b'<' | b'>')) => out.push(c as char),
                    Some(b'e') => out.push_str(r"\x1b"),
                    Some(c) if c.is_ascii() => {
                        out.push('\\');
                        out.push(c as char);
                    }
                    Some(c) => out.push_str(&format!("\\x{c:02x}")),
                    None => out.push('\\'),
                }
            }
            _ if !b.is_ascii() => out.push_str(&format!("\\x{b:02x}")),
            b'[' if class && next != Some(b':') => out.push_str(r"\["),
            b'[' if !class => {
                class = true;
                out.push('[');
                if pattern.get(i) == Some(&b'^') {
                    out.push('^');
                    i += 1;
                }
                // A first `]` is a member.
                if pattern.get(i) == Some(&b']') {
                    out.push_str(r"\]");
                    i += 1;
                }
            }
            b'[' => {
                // [:name:]
                let end = find(&pattern[i..], b":]").map_or(pattern.len(), |n| i + n + 2);
                out.push('[');
                out.push_str(&String::from_utf8_lossy(&pattern[i..end]));
                i = end;
            }
            b']' if class => {
                class = false;
                out.push(']');
            }
            // Set operations in the crate.
            b'&' | b'~' if class => {
                out.push('\\');
                out.push(b as char);
            }
            b'{' if !class && !is_quantifier(&pattern[i..]) => out.push_str(r"\{"),
            _ => out.push(b as char),
        }
    }
    Ok(out)
}

/// Whether what follows a `{` makes it a repetition: `n}`, `n,}` or `n,m}`.
fn is_quantifier(after: &[u8]) -> bool {
    let Some(end) = after.iter().position(|&b| b == b'}') else { return false };
    let mut parts = after[..end].splitn(2, |&b| b == b',');
    let digits = |p: &[u8]| p.iter().all(u8::is_ascii_digit);
    parts.next().is_some_and(|p| !p.is_empty() && digits(p)) && parts.next().is_none_or(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(actual: &[u8], expected: &[u8]) -> bool {
        match_output(actual, &Expectation::Exact(expected.to_vec())).unwrap()
    }

    fn format(actual: impl AsRef<[u8]>, expected: impl AsRef<[u8]>) -> bool {
        match_output(actual.as_ref(), &Expectation::Format(expected.as_ref().to_vec())).unwrap()
    }

    fn regex(actual: impl AsRef<[u8]>, expected: impl AsRef<[u8]>) -> bool {
        match_output(actual.as_ref(), &Expectation::Regex(expected.as_ref().to_vec())).unwrap()
    }

    #[test]
    fn exact_match_trims_and_joins_line_ends() {
        assert!(exact(b"Hello World", b"Hello World"));
        assert!(exact(b"\0\x0b Hello\r\nWorld\x0c\n", b"Hello\nWorld"));
        assert!(!exact(b"Hello", b"Hello World"));
        // Not whitespace to PHP: a no-break space.
        assert!(!exact("a\u{a0}".as_bytes(), b"a"));
    }

    #[test]
    fn bytes_that_are_not_utf8_are_told_apart() {
        assert!(exact(b"a\xfe", b"a\xfe"));
        assert!(!exact(b"a\xfe", b"a\xff"));
        assert!(!exact(b"a\xfe", "a\u{fffd}".as_bytes()));
        assert!(format(b"a\xfe 1", b"a\xfe %d"));
        assert!(!format(b"a\xff 1", b"a\xfe %d"));
        assert!(regex(b"a\xfe1", b"a\xfe\\d"));
        assert!(!regex(b"a\xff1", b"a\xfe\\d"));
        assert!(regex(b"\xfe", b"[\xfd-\xfe]"));
    }

    #[test]
    fn a_placeholder_takes_bytes() {
        assert!(format(b"\xfe", "%c"));
        assert!(!format("é", "%c"));
        assert!(format(b"x \xff\xfe y", "x %s y"));
        // ٣ is a digit in Unicode only.
        assert!(!format("٣", "%d"));
    }

    #[test]
    fn placeholders_match_what_run_tests_matches() {
        assert!(format("Error: file not found at line 42", "Error: %s at line %d"));
        assert!(!format("Error: 123 at line abc", "Error: %s at line %d"));
        // %s is one or more non-newline chars; %a spans lines; %d is unsigned
        assert!(!format("xy", "x%sy"));
        assert!(format("xy", "x%Sy"));
        assert!(!format("a\nb", "%s"));
        assert!(format("a\nb", "%a"));
        assert!(!format("-1", "%d"));
        assert!(format("-1", "%i"));
        assert!(!format("abc", "%i"));
        assert!(format("a/b", "a%eb"));
        assert!(!format("a\\b", "a%eb"));
        assert!(format("50% x", "50% x"));
        assert!(format("a\0b", "a%0b"));
    }

    #[test]
    fn floats() {
        for good in ["3.14159", "3", "1.5E+25", "-.5", "+2e3"] {
            assert!(format(good, "%f"), "{good}");
        }
        for bad in ["3.", ".", "e3", "abc"] {
            assert!(!format(bad, "%f"), "{bad}");
        }
    }

    #[test]
    fn regex_sections() {
        assert!(format("v1.2", r"v%r\d\.\d%r"));
        assert!(!format("v1x2", r"v%r\d\.\d%r"));
        // Placeholders work inside a section too.
        assert!(format("string(3) \"abc\"", "%r(NULL|string\\(%d\\) \"%s\")%r"));
        // An unbalanced one is text.
        assert!(format("100%r 5", "100%r %d"));
        assert!(format("a\0b", r"a%r\0%rb"));
    }

    #[test]
    fn regex_match() {
        let date = r"^\d{4}-\d{2}-\d{2}$";
        assert!(regex("2024-01-15", date));
        assert!(!regex("2024-1-15", date));
        // No group around the pattern: each end anchors its own alternative.
        assert!(regex("a and more", "a|b"));
        assert!(!regex("more a", "a|b"));
    }

    #[test]
    fn pcre_text_the_crate_reads_as_syntax() {
        assert!(regex("array(1) {\n}", r"array\(1\) {\n}"));
        assert!(regex("<b>", r"\<b\>"));
        assert!(regex("[&&]", r"[[]&&[]]"));
        assert!(regex("a1", "[[:alpha:]][[:digit:]]"));
        assert!(regex("\x1b[0m", r"\e\[0m"));
    }

    #[test]
    fn a_pattern_it_cannot_compile_is_an_error() {
        for bad in [r"(a)\1", "(?=a)a", "("] {
            assert!(match_output(b"aa", &Expectation::Regex(bad.into())).is_err(), "{bad}");
        }
    }
}
