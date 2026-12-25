//! Variables as text brings them (`a=1&b[c][]=2`): a request's query
//! string, body and cookies, and parse_str()'s string.
//!
//! Reference: $PHP_SRC_PATH/main/php_variables.c (php_default_treat_data,
//! php_register_variable_ex)

use crate::array::{Key, PhpArray};
use crate::ext::Ctx;
use crate::string::PhpStr;
use crate::value::Value;

/// The ini settings that bound them.
#[derive(Clone, Copy)]
pub struct Limits {
    /// max_input_vars
    pub variables: i64,
    /// max_input_nesting_level
    pub nesting: i64,
}

impl Limits {
    pub fn of(ctx: &dyn Ctx) -> Limits {
        let setting = |name: &[u8], default| ctx.ini_get(name).and_then(|v| v.to_php_string()).map_or(default, |s| crate::ini::quantity(s.as_bytes()));
        Limits { variables: setting(b"max_input_vars", 1000), nesting: setting(b"max_input_nesting_level", 64) }
    }
}

/// arg_separator.input: each of its bytes ends a pair.
pub fn separators(ctx: &dyn Ctx) -> Vec<u8> {
    ctx.ini_get(b"arg_separator.input").and_then(|v| v.to_php_string()).map_or_else(|| b"&".to_vec(), |s| s.as_bytes().to_vec())
}

/// Whether PG(display_errors) is on, `stderr` included.
pub fn displays_errors(ctx: &dyn Ctx) -> bool {
    ctx.ini_get(b"display_errors").and_then(|v| v.to_php_string()).is_some_and(|s| !matches!(s.as_bytes().to_ascii_lowercase().as_slice(), b"" | b"0" | b"off" | b"no" | b"false"))
}

/// A limit passed, for the caller to report as PHP does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Over {
    /// The variables from here on are left out.
    Variables(i64),
    /// This variable is left out. PHP says so only where errors are not
    /// displayed.
    Nesting(i64),
}

impl std::fmt::Display for Over {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (what, limit, setting) = match self {
            Over::Variables(n) => ("Input variables", n, "max_input_vars"),
            Over::Nesting(n) => ("Input variable nesting level", n, "max_input_nesting_level"),
        };
        write!(f, "{what} exceeded {limit}. To increase the limit change {setting} in php.ini.")
    }
}

/// Report `over` as the function `name` does.
pub fn warn(ctx: &mut dyn Ctx, name: &str, over: Over) {
    if matches!(over, Over::Variables(_)) || !displays_errors(ctx) {
        ctx.warn(&format!("{name}(): {over}"));
    }
}

/// The part of a string before its first NUL (what C sees).
pub fn c_str(s: &[u8]) -> &[u8] {
    &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]
}

fn key(bytes: &[u8]) -> Key {
    Key::from_string(PhpStr::from(bytes))
}

/// php_url_decode / php_raw_url_decode.
pub fn url_decode(s: &[u8], raw: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'+' if !raw => out.push(b' '),
            b'%' if i + 2 < s.len() && s[i + 1].is_ascii_hexdigit() && s[i + 2].is_ascii_hexdigit() => {
                let h = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                out.push(h(s[i + 1]) << 4 | h(s[i + 2]));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// php_default_treat_data() for the query string, cookies and parse_str():
/// `name=value` pairs split on `separators`.
pub fn treat_data(dest: &mut PhpArray, data: &[u8], separators: &[u8], cookie: bool, limits: Limits, over: &mut dyn FnMut(Over)) {
    let mut count = 0;
    for var in data.split(|c| separators.contains(c)).filter(|v| !v.is_empty()) {
        let mut var = c_str(var);
        if cookie {
            // Leading spaces go, needed for "a=1; b=2".
            while var.first().is_some_and(|&c| is_space(c)) {
                var = &var[1..];
            }
            if var.is_empty() || var.first() == Some(&b'=') {
                continue;
            }
        }
        let eq = var.iter().position(|&c| c == b'=');
        count += 1;
        if count > limits.variables {
            over(Over::Variables(limits.variables));
            break;
        }
        let (name, value) = match eq {
            Some(e) => (&var[..e], url_decode(&var[e + 1..], cookie)),
            None => (var, Vec::new()),
        };
        let name = if cookie { name.to_vec() } else { url_decode(name, false) };
        if let Err(o) = register_variable(dest, &name, Value::str(PhpStr::new(value)), cookie, limits.nesting) {
            over(o);
        }
    }
}

/// php_register_variable_ex(): `name` may be `a[b][]`. `cookie` marks the
/// cookie array (the first of a name wins).
pub fn register_variable(dest: &mut PhpArray, name: &[u8], value: Value, cookie: bool, max_nesting: i64) -> Result<(), Over> {
    let name = c_str(name);
    let name = &name[name.iter().position(|&c| c != b' ').unwrap_or(name.len())..];
    // No spaces or dots in the variable name (up to the first bracket).
    let mut var = name.to_vec();
    let mut bracket = None;
    for (i, c) in var.iter_mut().enumerate() {
        if *c == b' ' || *c == b'.' {
            *c = b'_';
        } else if *c == b'[' {
            bracket = Some(i);
            break;
        }
    }
    let base_len = bracket.unwrap_or(var.len());
    if base_len == 0 {
        return Ok(());
    }
    // `index` is a slice of `var`: the key in the current table.
    let mut index: Option<(usize, usize)> = Some((0, base_len));
    if let Some(open) = bracket
        && nesting_exceeded(&var, open, max_nesting)
    {
        // Too many levels: the variable goes, one of its name before too.
        dest.remove(&key(&var[..base_len]));
        return Err(Over::Nesting(max_nesting));
    }
    let mut table: &mut PhpArray = dest;
    let mut top = true;
    if let Some(mut ip) = bracket {
        loop {
            ip += 1;
            let index_s = ip;
            if ip < var.len() && is_space(var[ip]) {
                ip += 1;
            }
            let new_index: Option<(usize, usize)>;
            if var.get(ip) == Some(&b']') {
                new_index = None;
            } else {
                match var[ip.min(var.len())..].iter().position(|&c| c == b']') {
                    None => {
                        // Not an index: the bracket becomes an underscore and
                        // the rest is part of the name (an index before it
                        // has ended at its own bracket).
                        var[index_s - 1] = b'_';
                        for c in &mut var[index_s..] {
                            if matches!(*c, b' ' | b'.' | b'[') {
                                *c = b'_';
                            }
                        }
                        let name_or_index = if top { Some((0, var.len())) } else { index };
                        plain_var(table, &var, name_or_index, value, cookie && top, name);
                        return Ok(());
                    }
                    Some(rel) => {
                        let close = ip + rel;
                        new_index = Some((index_s, close));
                        ip = close;
                    }
                }
            }
            // Make (or find) the array at the current index.
            let k = index.map(|(s, e)| key(c_str(&var[s..e])));
            if let Some((s, e)) = index
                && forbidden_name(&var[s..e], name)
            {
                return Ok(());
            }
            let child = match child_array(table, k) {
                Some(c) => c,
                None => return Ok(()),
            };
            table = child;
            top = false;
            index = new_index;
            ip += 1;
            if var.get(ip) == Some(&b'[') {
                continue;
            }
            break;
        }
    }
    plain_var(table, &var, index, value, cookie && top, name);
    Ok(())
}

/// Whether `a[b][c]...` (the first `[` at `open`) nests deeper than
/// `max` levels, counting the way the parser walks it.
fn nesting_exceeded(var: &[u8], open: usize, max: i64) -> bool {
    let mut ip = open;
    let mut nest = 0;
    loop {
        nest += 1;
        if nest > max {
            return true;
        }
        ip += 1;
        if ip < var.len() && is_space(var[ip]) {
            ip += 1;
        }
        if var.get(ip) != Some(&b']') {
            match var[ip.min(var.len())..].iter().position(|&c| c == b']') {
                Some(rel) => ip += rel,
                None => return false,
            }
        }
        ip += 1;
        if var.get(ip) != Some(&b'[') {
            return false;
        }
    }
}

pub fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// php_is_forbidden_variable_name(): mangling must not make `__Host-` or
/// `__Secure-` out of something that was not.
fn forbidden_name(mangled: &[u8], pre: &[u8]) -> bool {
    [&b"__Host-"[..], &b"__Secure-"[..]].iter().any(|p| mangled.starts_with(p) && !pre.starts_with(p))
}

/// The array under `k` in `table` (appended when `k` is None), made if it
/// is not one.
fn child_array(table: &mut PhpArray, k: Option<Key>) -> Option<&mut PhpArray> {
    let k = match k {
        Some(k) => k,
        None => {
            let next = table.next_key().unwrap_or(0);
            table.push(Value::array(PhpArray::new())).ok()?;
            Key::Int(next)
        }
    };
    if !table.get(&k).is_some_and(Value::is_array) {
        table.insert(k.clone(), Value::array(PhpArray::new()));
    }
    table.get_mut(&k).and_then(Value::array_mut)
}

fn plain_var(table: &mut PhpArray, var: &[u8], index: Option<(usize, usize)>, value: Value, cookie_top: bool, pre: &[u8]) {
    match index {
        None => {
            let _ = table.push(value);
        }
        Some((s, e)) => {
            let name = c_str(&var[s..e]);
            if forbidden_name(name, pre) {
                return;
            }
            let k = key(name);
            // A cookie of the same name already seen wins (rfc2965: the
            // more specific path comes first).
            if cookie_top && table.contains_key(&k) {
                return;
            }
            table.insert(k, value);
        }
    }
}
