//! ini values as PHP reads them.
//!
//! Reference: $PHP_SRC_PATH/Zend/zend_ini.c (zend_ini_parse_quantity)

/// A quantity ("128M", "8k", "0x10", "-1"): an integer, then an optional
/// K, M or G (any case) multiplying it by 1024, 1024² or 1024³. What does
/// not read as a number is 0.
pub fn quantity(text: &[u8]) -> i64 {
    read_quantity(text).0
}

/// [`quantity`], and what PHP warns of when the text is not quite one.
pub fn read_quantity(text: &[u8]) -> (i64, Option<String>) {
    let space = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c');
    let trimmed = |s: &'_ [u8]| -> (usize, usize) {
        let from = s.iter().position(|c| !space(c)).unwrap_or(s.len());
        (from, s.iter().rposition(|c| !space(c)).map_or(from, |e| e + 1))
    };
    let invalid = |why: &str| Some(format!("Invalid quantity \"{}\"{why} for backwards compatibility", escaped(text)));
    let (start, end) = trimmed(text);
    let s = &text[start..end];
    if s.is_empty() {
        return (0, None);
    }
    let negative = s[0] == b'-';
    let sign = usize::from(matches!(s[0], b'+' | b'-'));
    let digit = |at: usize| s.get(at).is_some_and(u8::is_ascii_digit);
    if !digit(sign) {
        return (0, invalid(": no valid leading digits, interpreting as \"0\""));
    }
    // (A leading 0 is octal, as strtoul's base 0 reads it.)
    let (radix, from) = match s.get(sign + 1) {
        Some(c) if s[sign] == b'0' && !c.is_ascii_digit() => match c {
            b'g' | b'G' | b'm' | b'M' | b'k' | b'K' => (10, sign),
            b'x' | b'X' => (16, sign + 2),
            b'o' | b'O' => (8, sign + 2),
            b'b' | b'B' => (2, sign + 2),
            c => return (0, Some(format!("Invalid prefix \"0{}\", interpreting as \"0\" for backwards compatibility", char::from(*c)))),
        },
        Some(_) if s[sign] == b'0' => (8, sign),
        _ => (10, sign),
    };
    let count = s[from..].iter().take_while(|c| char::from(**c).is_digit(radix)).count();
    if count == 0 {
        return (0, invalid(": no digits after base prefix, interpreting as \"0\""));
    }
    let mut overflow = false;
    let mut n: u64 = 0;
    for &c in &s[from..from + count] {
        let next = n.checked_mul(u64::from(radix)).and_then(|n| n.checked_add(u64::from(char::from(c).to_digit(radix).unwrap_or(0))));
        overflow |= next.is_none();
        n = next.unwrap_or(u64::MAX);
    }
    if overflow {
        n = u64::MAX;
    } else if negative && n <= 1 << 63 {
        n = n.wrapping_neg();
    } else if n > i64::MAX as u64 {
        overflow = true;
    }
    let digits_end = from + count;
    let rest = &s[digits_end..];
    let (gap, _) = trimmed(rest);
    let suffix = &rest[gap..];
    let Some(last) = suffix.last() else {
        return (n as i64, if overflow { invalid(": value is out of range, using overflow result") } else { None });
    };
    // (With the leading and inner whitespace, as PHP quotes it.)
    let read = escaped(&text[..start + digits_end + gap]);
    let shift = match last {
        b'g' | b'G' => 30,
        b'm' | b'M' => 20,
        b'k' | b'K' => 10,
        c => return (n as i64, invalid(&format!(": unknown multiplier \"{}\", interpreting as \"{read}\"", escaped(&[*c])))),
    };
    let scaled = (n as i64).wrapping_mul(1 << shift);
    overflow |= (n as i64).checked_mul(1 << shift).is_none();
    let message = if suffix.len() > 1 {
        invalid(&format!(", interpreting as \"{read}{}\"", char::from(*last)))
    } else if overflow {
        invalid(": value is out of range, using overflow result")
    } else {
        None
    };
    (scaled, message)
}

/// smart_str_append_escaped().
fn escaped(s: &[u8]) -> String {
    let mut out = String::new();
    for &c in s {
        match c {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0c => out.push_str("\\f"),
            0x0b => out.push_str("\\v"),
            b'\\' => out.push_str("\\\\"),
            0x1b => out.push_str("\\e"),
            32..=126 => out.push(char::from(c)),
            _ => out.push_str(&format!("\\x{c:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::quantity;

    #[test]
    fn quantities_read_as_php_reads_them() {
        assert_eq!(quantity(b"128M"), 128 << 20);
        assert_eq!(quantity(b"8k"), 8 << 10);
        assert_eq!(quantity(b" 2 "), 2);
        assert_eq!(quantity(b"-1"), -1);
        assert_eq!(quantity(b"0x10"), 16);
        assert_eq!(quantity(b"1G"), 1 << 30);
        assert_eq!(quantity(b"abc"), 0);
    }
}
