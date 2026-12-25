//! A web request's variables: $_GET, $_POST, $_COOKIE, $_FILES and
//! $_REQUEST, parsed the way PHP's SAPI layer does.
//!
//! Reference: $PHP_SRC_PATH/main/php_variables.c (add_post_vars,
//! php_autoglobal_merge; the rest is `p8_runtime::input`),
//! $PHP_SRC_PATH/main/rfc1867.c (multipart/form-data and uploads)

use p8_runtime::array::PhpArray;
use p8_runtime::input::{self, Over, c_str, is_space, register_variable, treat_data, url_decode};
use p8_runtime::string::PhpStr;
use p8_runtime::value::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// The ini settings that shape parsing.
pub struct Limits {
    pub post_max_size: i64,
    pub upload_max_filesize: i64,
    pub max_file_uploads: i64,
    pub input: input::Limits,
    /// arg_separator.input
    pub separators: Vec<u8>,
    pub display_errors: bool,
    pub max_multipart_body_parts: i64,
    pub file_uploads: bool,
    pub upload_tmp_dir: Option<PathBuf>,
    pub variables_order: Vec<u8>,
    pub request_order: Option<Vec<u8>>,
}

/// What parsing a request's input gives.
#[derive(Default)]
pub struct Parsed {
    pub get: PhpArray,
    pub post: PhpArray,
    pub cookie: PhpArray,
    pub files: PhpArray,
    pub request: PhpArray,
    /// Warnings PHP raises while parsing (at request startup), complete.
    pub warnings: Vec<String>,
    /// The temporary files made for uploads.
    pub uploads: Vec<PathBuf>,
}

/// What a request is, for parsing.
pub struct Input<'a> {
    pub method: &'a str,
    pub query: Option<&'a [u8]>,
    pub cookie: Option<&'a [u8]>,
    pub content_type: Option<&'a [u8]>,
    pub body: &'a [u8],
}

const STARTUP: &str = "PHP Request Startup: ";

/// Report a limit of [`input`] passed while the request starts.
fn say(over: Over, limits: &Limits, warnings: &mut Vec<String>) {
    if matches!(over, Over::Variables(_)) || !limits.display_errors {
        warnings.push(format!("{STARTUP}{over}"));
    }
}

/// Parse everything a request carries into the superglobals' arrays.
pub fn parse(input: &Input, limits: &Limits) -> Parsed {
    let mut out = Parsed::default();
    if let Some(query) = input.query.filter(|q| !q.is_empty()) {
        treat_data(&mut out.get, query, &limits.separators, false, limits.input, &mut |o| say(o, limits, &mut out.warnings));
    }
    if input.method == "POST" && let Some(ct) = input.content_type {
        post(input, ct, limits, &mut out);
    }
    if let Some(cookie) = input.cookie.filter(|c| !c.is_empty()) {
        treat_data(&mut out.cookie, cookie, b";", true, limits.input, &mut |o| say(o, limits, &mut out.warnings));
    }
    let order = limits.request_order.as_deref().unwrap_or(&limits.variables_order);
    let mut seen = [false; 3];
    for c in order {
        let (i, source) = match c.to_ascii_uppercase() {
            b'G' => (0, &out.get),
            b'P' => (1, &out.post),
            b'C' => (2, &out.cookie),
            _ => continue,
        };
        if !std::mem::replace(&mut seen[i], true) {
            autoglobal_merge(&mut out.request, source);
        }
    }
    out
}

/// php_autoglobal_merge(): arrays merge, anything else replaces.
fn autoglobal_merge(dest: &mut PhpArray, src: &PhpArray) {
    for (key, value) in src.iter() {
        if let Some(s) = value.as_array()
            && let Some(d) = dest.get_mut(&key).and_then(Value::array_mut)
        {
            autoglobal_merge(d, s);
            continue;
        }
        dest.insert(key, value.clone());
    }
}

/// POST: urlencoded or multipart; anything else is left for php://input.
fn post(input: &Input, content_type: &[u8], limits: &Limits, out: &mut Parsed) {
    // The type ends at the first of ";, ".
    let end = content_type.iter().position(|c| matches!(c, b';' | b',' | b' ')).unwrap_or(content_type.len());
    let kind = content_type[..end].to_ascii_lowercase();
    let too_big = limits.post_max_size > 0 && input.body.len() as i64 > limits.post_max_size;
    match kind.as_slice() {
        b"application/x-www-form-urlencoded" => {
            if too_big {
                out.warnings.push(format!(
                    "POST Content-Length of {} bytes exceeds the limit of {} bytes",
                    input.body.len(),
                    limits.post_max_size
                ));
                return;
            }
            let mut count = 0;
            for pair in input.body.split(|&c| c == b'&').filter(|p| !p.is_empty()) {
                let (name, value) = match pair.iter().position(|&c| c == b'=') {
                    Some(e) => (&pair[..e], url_decode(&pair[e + 1..], false)),
                    None => (pair, Vec::new()),
                };
                count += 1;
                if count > limits.input.variables {
                    say(Over::Variables(limits.input.variables), limits, &mut out.warnings);
                    break;
                }
                let name = url_decode(name, false);
                if let Err(o) = register_variable(&mut out.post, &name, Value::str(PhpStr::new(value)), false, limits.input.nesting) {
                    say(o, limits, &mut out.warnings);
                }
            }
        }
        b"multipart/form-data" => multipart(input.body, content_type, limits, too_big, out),
        _ => {}
    }
}

// ---- multipart/form-data -------------------------------------------------

const FILLUNIT: usize = 5 * 1024;

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The next LF-terminated line at `*pos` (CRLF or LF removed).
fn next_line<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let rest = &data[*pos..];
    let lf = rest.iter().position(|&c| c == b'\n')?;
    let line = if lf > 0 && rest[lf - 1] == b'\r' { &rest[..lf - 1] } else { &rest[..lf] };
    *pos += lf + 1;
    Some(line)
}

/// php_ap_getword(): up to `stop`, quotes protecting it; `line` moves past it.
fn getword(line: &mut &[u8], stop: u8) -> Vec<u8> {
    let s = *line;
    let mut pos = 0;
    while pos < s.len() && s[pos] != stop {
        let quote = s[pos];
        if quote == b'"' || quote == b'\'' {
            pos += 1;
            while pos < s.len() && s[pos] != quote {
                if s[pos] == b'\\' && s.get(pos + 1) == Some(&quote) {
                    pos += 2;
                } else {
                    pos += 1;
                }
            }
            if pos < s.len() {
                pos += 1;
            }
        } else {
            pos += 1;
        }
    }
    if pos >= s.len() {
        *line = &s[s.len()..];
        return s.to_vec();
    }
    let res = s[..pos].to_vec();
    while pos < s.len() && s[pos] == stop {
        pos += 1;
    }
    *line = &s[pos..];
    res
}

/// php_ap_getword_conf(): a word, quoted or up to whitespace.
fn getword_conf(s: &[u8]) -> Vec<u8> {
    let s = &s[s.iter().position(|&c| !is_space(c)).unwrap_or(s.len())..];
    let (text, quote) = match s.first() {
        None => return Vec::new(),
        Some(&q @ (b'"' | b'\'')) => (&s[1..], Some(q)),
        Some(_) => (&s[..s.iter().position(|&c| is_space(c)).unwrap_or(s.len())], None),
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() && Some(text[i]) != quote {
        if text[i] == b'\\' && (text.get(i + 1) == Some(&b'\\') || quote.is_some() && text.get(i + 1) == quote.as_ref()) {
            i += 1;
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// php_ap_basename(): after the last / or \.
fn ap_basename(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|&c| c == b'/' || c == b'\\') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// normalize_protected_variable(): the name as an array index path.
fn normalize_protected(name: &[u8]) -> Vec<u8> {
    let name = c_str(name);
    let mut v: Vec<u8> = name[name.iter().position(|&c| c != b' ').unwrap_or(name.len())..].to_vec();
    let end = v.iter().position(|&c| c == b'[').unwrap_or(v.len());
    for c in &mut v[..end] {
        if *c == b' ' || *c == b'.' {
            *c = b'_';
        }
    }
    let Some(open) = v.iter().position(|&c| c == b'[') else { return v };
    let mut out = v[..=open].to_vec();
    let mut i = open + 1;
    loop {
        while i < v.len() && matches!(v[i], b' ' | b'\r' | b'\n' | b'\t') {
            i += 1;
        }
        let close = v[i..].iter().position(|&c| c == b']').map(|p| i + p + 1).unwrap_or(v.len());
        out.extend_from_slice(&v[i..close]);
        i = close;
        if v.get(i) == Some(&b'[') {
            out.push(b'[');
            i += 1;
        } else {
            break;
        }
    }
    out
}

struct Uploads {
    protected: HashSet<Vec<u8>>,
}

impl Uploads {
    fn register(&self, dest: &mut PhpArray, name: &[u8], value: Value, override_protection: bool, limits: &Limits, warnings: &mut Vec<String>) {
        if override_protection || !self.protected.contains(&normalize_protected(name)) {
            if let Err(o) = register_variable(dest, name, value, false, limits.input.nesting) {
                say(o, limits, warnings);
            }
        }
    }
}

fn text(s: &[u8]) -> Value {
    Value::str(PhpStr::from(s))
}

/// A temporary file for an upload: `php` and six random letters or digits.
fn temp_file(dir: &std::path::Path) -> Option<(std::fs::File, PathBuf)> {
    use std::hash::{BuildHasher, Hasher};
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    const BASE32: &[u8] = b"0123456789abcdefghijklmnopqrstuv";
    // php_do_open_temporary_file(): "php", 13 characters of a random
    // number in base 32, then what mkstemp() adds.
    let random = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(u64::from(p8_runtime::os::process_id().unwrap_or(0)) ^ salt);
        h.finish()
    };
    for attempt in 0..100 {
        let mut r = random(attempt);
        let prefix: String = (0..13)
            .map(|_| {
                let c = BASE32[(r % 32) as usize] as char;
                r /= 32;
                c
            })
            .collect();
        let mut n = random(attempt + 1000);
        let suffix: String = (0..6)
            .map(|_| {
                let c = CHARS[(n % 62) as usize] as char;
                n /= 62;
                c
            })
            .collect();
        let path = dir.join(format!("php{prefix}{suffix}"));
        if let Ok(f) = create_private(&path) {
            return Some((f, path));
        }
    }
    None
}

/// A new file only its owner may read or write (mode 0600).
#[cfg(unix)]
fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

/// A new file: WASI has no permission bits.
#[cfg(target_os = "wasi")]
fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// The system temporary directory, as sys_get_temp_dir() has it.
pub fn system_temp_dir() -> PathBuf {
    match std::env::var_os("TMPDIR") {
        Some(d) if !d.is_empty() => {
            let s = d.to_string_lossy().into_owned();
            PathBuf::from(if s.len() > 1 { s.trim_end_matches('/').to_string() } else { s })
        }
        _ => PathBuf::from("/tmp"),
    }
}

const UPLOAD_ERR_INI_SIZE: i64 = 1;
const UPLOAD_ERR_FORM_SIZE: i64 = 2;
const UPLOAD_ERR_PARTIAL: i64 = 3;
const UPLOAD_ERR_NO_FILE: i64 = 4;
const UPLOAD_ERR_NO_TMP_DIR: i64 = 6;
const UPLOAD_ERR_CANT_WRITE: i64 = 7;

/// rfc1867_post_handler(): the form fields into $_POST, the uploads into
/// $_FILES (each in a temporary file).
fn multipart(body: &[u8], content_type: &[u8], limits: &Limits, too_big: bool, out: &mut Parsed) {
    let warn_startup = |out: &mut Parsed, m: &str| out.warnings.push(format!("{STARTUP}{m}"));
    if too_big {
        warn_startup(out, &format!("POST Content-Length of {} bytes exceeds the limit of {} bytes", body.len(), limits.post_max_size));
        return;
    }
    let mut body_parts = limits.max_multipart_body_parts;
    if body_parts < 0 {
        body_parts = limits.input.variables + limits.max_file_uploads;
    }
    let body_parts_limit = body_parts;
    // The boundary.
    let ct = content_type;
    let lower = ct.to_ascii_lowercase();
    let Some(at) = find(ct, b"boundary").or_else(|| find(&lower, b"boundary")) else {
        warn_startup(out, "Missing boundary in multipart/form-data POST data");
        return;
    };
    let Some(eq) = ct[at..].iter().position(|&c| c == b'=') else {
        warn_startup(out, "Missing boundary in multipart/form-data POST data");
        return;
    };
    let mut boundary = &ct[at + eq + 1..];
    if boundary.first() == Some(&b'"') {
        boundary = &boundary[1..];
        match boundary.iter().position(|&c| c == b'"') {
            Some(e) => boundary = &boundary[..e],
            None => {
                warn_startup(out, "Invalid boundary in multipart/form-data POST data");
                return;
            }
        }
    } else if let Some(e) = boundary.iter().position(|&c| c == b',' || c == b';') {
        boundary = &boundary[..e];
    }
    let boundary = c_str(boundary);
    if boundary.len() > FILLUNIT - 4 {
        out.warnings.push("Boundary too large in multipart/form-data POST data".into());
        return;
    }
    let first_line = [b"--".as_slice(), boundary].concat();
    let next_boundary = [b"\n--".as_slice(), boundary].concat();
    let tmp_dir = limits.upload_tmp_dir.clone().unwrap_or_else(system_temp_dir);

    let mut uploads = Uploads { protected: HashSet::new() };
    let mut upload_cnt = limits.max_file_uploads;
    let mut max_file_size: i64 = 0;
    let mut count = 0;
    let mut anonymous = 0u32;
    let mut pos = 0;
    loop {
        if pos >= body.len() {
            break;
        }
        // find_boundary(): lines up to the boundary line.
        let mut found = false;
        while let Some(line) = next_line(body, &mut pos) {
            if line == first_line.as_slice() {
                found = true;
                break;
            }
        }
        if !found {
            break;
        }
        // The headers: Content-Disposition and Content-Type, the first of each.
        let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut current: Option<(Vec<u8>, Vec<u8>)> = None;
        while let Some(line) = next_line(body, &mut pos) {
            if line.is_empty() {
                break;
            }
            let colon = if is_space(line[0]) { None } else { line.iter().position(|&c| c == b':') };
            match colon {
                Some(c) => {
                    if let Some(done) = current.take() {
                        headers.push(done);
                    }
                    let name = &line[..c];
                    let wanted = (name.eq_ignore_ascii_case(b"Content-Disposition") || name.eq_ignore_ascii_case(b"Content-Type")) && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
                    if wanted {
                        let mut v = &line[c + 1..];
                        while let [first, rest @ ..] = v
                            && is_space(*first)
                        {
                            v = rest;
                        }
                        current = Some((name.to_vec(), v.to_vec()));
                    }
                }
                None => {
                    if let Some((_, v)) = current.as_mut() {
                        v.extend_from_slice(line);
                    }
                }
            }
        }
        if let Some(done) = current.take() {
            headers.push(done);
        }
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name.as_bytes())).map(|(_, v)| v.clone());
        let Some(cd) = header("Content-Disposition") else { continue };
        body_parts -= 1;
        if body_parts < 0 {
            warn_startup(out, &format!("Multipart body parts limit exceeded {body_parts_limit}. To increase the limit change max_multipart_body_parts in php.ini."));
            break;
        }
        // name= and filename=
        let mut cd_rest: &[u8] = &cd[cd.iter().position(|&c| !is_space(c)).unwrap_or(cd.len())..];
        let (mut param, mut filename): (Option<Vec<u8>>, Option<Vec<u8>>) = (None, None);
        while !cd_rest.is_empty() {
            let pair = getword(&mut cd_rest, b';');
            while let [first, rest @ ..] = cd_rest
                && is_space(*first)
            {
                cd_rest = rest;
            }
            if pair.contains(&b'=') {
                let mut p: &[u8] = &pair;
                let k = getword(&mut p, b'=');
                if k.eq_ignore_ascii_case(b"name") {
                    param = Some(getword_conf(p));
                } else if k.eq_ignore_ascii_case(b"filename") {
                    filename = Some(getword_conf(p));
                }
            }
        }
        // The data of this part: up to the next boundary.
        let (data, end, next_pos) = match find(&body[pos..], &next_boundary) {
            Some(i) => {
                let mut d = &body[pos..pos + i];
                if d.last() == Some(&b'\r') {
                    d = &d[..d.len() - 1];
                }
                (d, true, pos + i)
            }
            None => (&body[pos..], false, body.len()),
        };
        pos = next_pos;
        // A normal form field.
        if filename.is_none() && let Some(param) = &param {
            count += 1;
            if count <= limits.input.variables {
                if !uploads.protected.contains(&normalize_protected(param)) {
                    if let Err(o) = register_variable(&mut out.post, param, text(data), false, limits.input.nesting) {
                        say(o, limits, &mut out.warnings);
                    }
                }
            } else if count == limits.input.variables + 1 {
                say(Over::Variables(limits.input.variables), limits, &mut out.warnings);
            }
            if param.eq_ignore_ascii_case(b"MAX_FILE_SIZE") {
                let t = String::from_utf8_lossy(data);
                let digits: String = t.trim_start().chars().enumerate().take_while(|(i, c)| c.is_ascii_digit() || *i == 0 && (*c == '-' || *c == '+')).map(|(_, c)| c).collect();
                max_file_size = digits.parse().unwrap_or(0);
            }
            continue;
        }
        let mut skip = false;
        if !limits.file_uploads {
            skip = true;
        } else if upload_cnt <= 0 {
            skip = true;
            if upload_cnt == 0 {
                upload_cnt -= 1;
                warn_startup(out, "Maximum number of allowable file uploads has been exceeded");
            }
        }
        if param.is_none() && filename.is_none() {
            warn_startup(out, "File Upload Mime headers garbled");
            break;
        }
        let param = param.unwrap_or_else(|| {
            anonymous += 1;
            (anonymous - 1).to_string().into_bytes()
        });
        let filename = filename.unwrap_or_default();
        if !skip {
            // Brackets must be balanced and nothing may follow a ] but a [.
            let mut depth = 0i64;
            for (i, &c) in param.iter().enumerate() {
                if c == b'[' {
                    depth += 1;
                } else if c == b']' {
                    depth -= 1;
                    if param.get(i + 1).is_some_and(|&n| n != b'[') {
                        skip = true;
                        break;
                    }
                }
                if depth < 0 {
                    skip = true;
                    break;
                }
            }
            if depth != 0 {
                skip = true;
            }
        }
        if skip {
            continue;
        }
        let mut cancel = 0;
        let mut temp: Option<PathBuf> = None;
        let mut total: i64 = 0;
        if filename.is_empty() {
            cancel = UPLOAD_ERR_NO_FILE;
        } else {
            match temp_file(&tmp_dir) {
                None => {
                    upload_cnt -= 1;
                    warn_startup(out, "File upload error - unable to create a temporary file");
                    cancel = UPLOAD_ERR_NO_TMP_DIR;
                }
                Some((mut file, path)) => {
                    use std::io::Write;
                    upload_cnt -= 1;
                    if limits.upload_max_filesize > 0 && data.len() as i64 > limits.upload_max_filesize {
                        cancel = UPLOAD_ERR_INI_SIZE;
                    } else if max_file_size != 0 && data.len() as i64 > max_file_size {
                        cancel = UPLOAD_ERR_FORM_SIZE;
                    } else if file.write_all(data).is_err() {
                        cancel = UPLOAD_ERR_CANT_WRITE;
                    } else {
                        total = data.len() as i64;
                    }
                    if cancel == 0 && !end {
                        cancel = UPLOAD_ERR_PARTIAL;
                    }
                    drop(file);
                    if cancel != 0 {
                        let _ = std::fs::remove_file(&path);
                    } else {
                        out.uploads.push(path.clone());
                        temp = Some(path);
                    }
                }
            }
        }
        // $_FILES: [name], [full_path], [type], [tmp_name], [error], [size].
        let is_arr = param.contains(&b'[') && param.last() == Some(&b']');
        let (abuf, array_index): (Vec<u8>, Vec<u8>) = if is_arr {
            let open = param.iter().position(|&c| c == b'[').unwrap_or(0);
            (param[..open].to_vec(), param[open + 1..param.len() - 1].to_vec())
        } else {
            (param.clone(), Vec::new())
        };
        let field = |what: &str| -> Vec<u8> {
            let mut v = abuf.clone();
            v.extend_from_slice(format!("[{what}]").as_bytes());
            if is_arr {
                v.push(b'[');
                v.extend_from_slice(&array_index);
                v.push(b']');
            }
            v
        };
        let files = &mut out.files;
        let w = &mut out.warnings;
        uploads.register(files, &field("name"), text(ap_basename(&filename)), false, limits, w);
        uploads.register(files, &field("full_path"), text(&filename), false, limits, w);
        let ctype = if cancel != 0 {
            Vec::new()
        } else {
            match header("Content-Type") {
                Some(v) => v[..v.iter().position(|&c| c == b';').unwrap_or(v.len())].to_vec(),
                None => Vec::new(),
            }
        };
        uploads.register(files, &field("type"), text(&ctype), false, limits, w);
        uploads.protected.insert(normalize_protected(&param));
        let tmp_name = field("tmp_name");
        uploads.protected.insert(normalize_protected(&tmp_name));
        let tmp_value = temp.as_ref().map_or_else(Vec::new, |p| p.to_string_lossy().into_owned().into_bytes());
        uploads.register(files, &tmp_name, text(&tmp_value), true, limits, w);
        uploads.register(files, &field("error"), Value::int(cancel), false, limits, w);
        uploads.register(files, &field("size"), Value::int(if cancel != 0 { 0 } else { total }), false, limits, w);
    }
}

/// base64_decode(): None when `s` has characters outside the alphabet.
pub fn base64_decode(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
