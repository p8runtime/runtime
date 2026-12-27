//! A web request's variables: $_GET, $_POST, $_COOKIE, $_FILES and
//! $_REQUEST, parsed the way PHP's SAPI layer does, and
//! request_parse_body(), which parses the body of any other method.
//!
//! Reference: $PHP_SRC_PATH/main/php_variables.c (add_post_vars,
//! php_autoglobal_merge; the rest is `p8_runtime::input`),
//! $PHP_SRC_PATH/main/rfc1867.c (multipart/form-data and uploads),
//! $PHP_SRC_PATH/ext/standard/http.c (request_parse_body)

use crate::arg;
use p8_runtime::array::{Key, PhpArray};
use p8_runtime::body::Took;
use p8_runtime::ext::{Builtin, ClassSpec, Ctx, Throw};
use p8_runtime::input::{self, Over, c_str, is_space, register_variable, treat_data, url_decode};
use p8_runtime::string::PhpStr;
use p8_runtime::value::{Kind, Value};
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
    /// enable_post_data_reading: a POST is parsed as its request starts.
    pub reads_post: bool,
    pub upload_tmp_dir: Option<PathBuf>,
    pub variables_order: Vec<u8>,
    pub request_order: Option<Vec<u8>>,
}

impl Limits {
    /// The settings now.
    pub fn of(ctx: &dyn Ctx) -> Limits {
        let text = |name: &str| ctx.ini_get(name.as_bytes()).filter(|v| !v.is_null()).and_then(|v| v.to_php_string());
        let number = |name: &str, default: i64| text(name).map_or(default, |v| p8_runtime::ini::quantity(v.as_bytes()));
        Limits {
            post_max_size: number("post_max_size", 8 << 20),
            upload_max_filesize: number("upload_max_filesize", 2 << 20),
            max_file_uploads: number("max_file_uploads", 20),
            input: input::Limits::of(ctx),
            separators: input::separators(ctx),
            display_errors: input::displays_errors(ctx),
            max_multipart_body_parts: number("max_multipart_body_parts", -1),
            file_uploads: text("file_uploads").is_none_or(|v| flag(v.as_bytes())),
            reads_post: text("enable_post_data_reading").is_none_or(|v| flag(v.as_bytes())),
            upload_tmp_dir: text("upload_tmp_dir").filter(|d| !d.is_empty()).map(|d| PathBuf::from(String::from_utf8_lossy(d.as_bytes()).into_owned())),
            variables_order: text("variables_order").map_or_else(|| b"EGPCS".to_vec(), |v| v.as_bytes().to_vec()),
            request_order: text("request_order").filter(|o| !o.is_empty()).map(|o| o.as_bytes().to_vec()),
        }
    }
}

/// An ini flag: `1`, `On`, `true`, `yes`.
pub fn flag(text: &[u8]) -> bool {
    let t = String::from_utf8_lossy(text).trim().to_ascii_lowercase();
    matches!(t.as_str(), "on" | "true" | "yes") || t.parse::<i64>().is_ok_and(|n| n != 0)
}

/// Something PHP reports while it parses a body: how depends on what is
/// parsing it, the start of the request or request_parse_body().
pub enum Said {
    /// A warning at startup, an exception from the function
    /// (EMIT_WARNING_OR_ERROR).
    Refused(String),
    /// A warning of the function running (php_error_docref).
    Warned(String),
    /// The same, which startup's reader gives without its name.
    Unread(String),
    /// A warning that names no function (sapi_error).
    Plain(String),
}

impl Said {
    /// As the start of a request reports it.
    fn at_startup(self) -> String {
        match self {
            Said::Refused(m) | Said::Warned(m) => format!("{STARTUP}{m}"),
            Said::Unread(m) | Said::Plain(m) => m,
        }
    }
}

/// What parsing a request's input gives.
#[derive(Default)]
pub struct Parsed {
    pub get: PhpArray,
    pub post: PhpArray,
    pub cookie: PhpArray,
    pub files: PhpArray,
    pub request: PhpArray,
    /// What PHP reports while parsing.
    said: Vec<Said>,
    /// What became of the body.
    pub took: Took,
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

impl Parsed {
    /// The warnings of a request's start, complete.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.said).into_iter().map(Said::at_startup).collect()
    }
}

/// Report a limit of [`input`] passed.
fn say(over: Over, limits: &Limits, said: &mut Vec<Said>) {
    if matches!(over, Over::Variables(_)) || !limits.display_errors {
        said.push(Said::Warned(over.to_string()));
    }
}

/// Parse everything a request carries into the superglobals' arrays.
pub fn parse(input: &Input, limits: &Limits) -> Parsed {
    let mut out = Parsed::default();
    if let Some(query) = input.query.filter(|q| !q.is_empty()) {
        treat_data(&mut out.get, query, &limits.separators, false, limits.input, &mut |o| say(o, limits, &mut out.said));
    }
    if limits.reads_post && input.method == "POST" && let Some(ct) = input.content_type {
        post(&Sent { unread: input.body, read: b"", length: input.body.len(), content_type: ct, post: true }, limits, &mut out);
    }
    if let Some(cookie) = input.cookie.filter(|c| !c.is_empty()) {
        treat_data(&mut out.cookie, cookie, b";", true, limits.input, &mut |o| say(o, limits, &mut out.said));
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

/// The type a Content-Type names, up to the first of ";, ".
fn kind_of(content_type: &[u8]) -> Vec<u8> {
    let end = content_type.iter().position(|c| matches!(c, b';' | b',' | b' ')).unwrap_or(content_type.len());
    content_type[..end].to_ascii_lowercase()
}

/// A body to parse.
struct Sent<'a> {
    /// What of it nobody read yet.
    unread: &'a [u8],
    /// What php://input has of it already.
    read: &'a [u8],
    /// The Content-Length.
    length: usize,
    content_type: &'a [u8],
    /// It is a POST's.
    post: bool,
}

/// sapi_read_standard_form_data(): the rest of the body, which php://input
/// has from then on; None when it is past post_max_size, and stays unread.
fn read_form<'a>(sent: &Sent<'a>, limits: &Limits, out: &mut Parsed) -> Option<&'a [u8]> {
    if limits.post_max_size > 0 && sent.length as i64 > limits.post_max_size {
        out.said.push(Said::Unread(format!("POST Content-Length of {} bytes exceeds the limit of {} bytes", sent.length, limits.post_max_size)));
        return None;
    }
    out.took = Took::Kept;
    Some(sent.unread)
}

/// A body: urlencoded or multipart; any other of a POST is read for
/// php://input. False: the type is neither.
fn post(sent: &Sent, limits: &Limits, out: &mut Parsed) -> bool {
    match kind_of(sent.content_type).as_slice() {
        b"application/x-www-form-urlencoded" => {
            // (php_std_post_handler parses what php://input has.)
            let body = read_form(sent, limits, out).unwrap_or(sent.read);
            let mut count = 0u64;
            for pair in body.split(|&c| c == b'&').filter(|p| !p.is_empty()) {
                let (name, value) = match pair.iter().position(|&c| c == b'=') {
                    Some(e) => (&pair[..e], url_decode(&pair[e + 1..], false)),
                    None => (pair, Vec::new()),
                };
                let name = url_decode(name, false);
                if let Err(o) = register_variable(&mut out.post, &name, Value::str(PhpStr::new(value)), false, limits.input.nesting) {
                    say(o, limits, &mut out.said);
                }
                // (add_post_vars counts a variable once it has added it:
                // one more than the limit is there.)
                count += 1;
                if count > limits.input.variables as u64 {
                    say(Over::Variables(limits.input.variables), limits, &mut out.said);
                    break;
                }
            }
        }
        b"multipart/form-data" => multipart(sent, limits, out),
        _ => {
            if sent.post {
                read_form(sent, limits, out);
            }
            return false;
        }
    }
    true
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
    fn register(&self, dest: &mut PhpArray, name: &[u8], value: Value, override_protection: bool, limits: &Limits, said: &mut Vec<Said>) {
        if (override_protection || !self.protected.contains(&normalize_protected(name)))
            && let Err(o) = register_variable(dest, name, value, false, limits.input.nesting)
        {
            say(o, limits, said);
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
fn multipart(sent: &Sent, limits: &Limits, out: &mut Parsed) {
    let refuse = |out: &mut Parsed, m: &str| out.said.push(Said::Refused(m.into()));
    if limits.post_max_size > 0 && sent.length as i64 > limits.post_max_size {
        refuse(out, &format!("POST Content-Length of {} bytes exceeds the limit of {} bytes", sent.length, limits.post_max_size));
        return;
    }
    let body = sent.unread;
    let mut body_parts = limits.max_multipart_body_parts;
    if body_parts < 0 {
        body_parts = limits.input.variables.wrapping_add(limits.max_file_uploads);
    }
    // (PHP shows it as an int.)
    let body_parts_limit = body_parts as i32;
    // The boundary.
    let ct = sent.content_type;
    let lower = ct.to_ascii_lowercase();
    let Some(at) = find(ct, b"boundary").or_else(|| find(&lower, b"boundary")) else {
        refuse(out, "Missing boundary in multipart/form-data POST data");
        return;
    };
    let Some(eq) = ct[at..].iter().position(|&c| c == b'=') else {
        refuse(out, "Missing boundary in multipart/form-data POST data");
        return;
    };
    let mut boundary = &ct[at + eq + 1..];
    if boundary.first() == Some(&b'"') {
        boundary = &boundary[1..];
        match boundary.iter().position(|&c| c == b'"') {
            Some(e) => boundary = &boundary[..e],
            None => {
                refuse(out, "Invalid boundary in multipart/form-data POST data");
                return;
            }
        }
    } else if let Some(e) = boundary.iter().position(|&c| c == b',' || c == b';') {
        boundary = &boundary[..e];
    }
    let boundary = c_str(boundary);
    if boundary.len() > FILLUNIT - 4 {
        out.said.push(Said::Plain("Boundary too large in multipart/form-data POST data".into()));
        return;
    }
    out.took = Took::Gone;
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
        body_parts = body_parts.wrapping_sub(1);
        if body_parts < 0 {
            refuse(out, &format!("Multipart body parts limit exceeded {body_parts_limit}. To increase the limit change max_multipart_body_parts in php.ini."));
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
                if !uploads.protected.contains(&normalize_protected(param))
                    && let Err(o) = register_variable(&mut out.post, param, text(data), false, limits.input.nesting)
                {
                    say(o, limits, &mut out.said);
                }
            } else if count == limits.input.variables + 1 {
                refuse(out, &Over::Variables(limits.input.variables).to_string());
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
                refuse(out, "Maximum number of allowable file uploads has been exceeded");
            }
        }
        if param.is_none() && filename.is_none() {
            refuse(out, "File Upload Mime headers garbled");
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
                    refuse(out, "File upload error - unable to create a temporary file");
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
        let w = &mut out.said;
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

// ---- request_parse_body() ---------------------------------------------------

/// The temporary files of a web request's uploads, as context state: those
/// not moved go when the request ends.
pub const UPLOADED: &str = "rfc1867_uploaded_files";

pub static BUILTINS: &[Builtin] = &[Builtin { name: "request_parse_body", run: request_parse_body, by_ref: &[] }];

pub static CLASSES: &[ClassSpec] =
    &[ClassSpec { name: "RequestParseBodyException", parent: Some("Exception"), interfaces: &[], flags: 0, properties: &[], methods: &[], constants: &[], debug_info: None }];

/// Set what `$options` gives, for this call (cache_request_parse_body_options).
fn set_options(ctx: &mut dyn Ctx, options: &PhpArray, limits: &mut Limits) -> Result<(), Throw> {
    for (key, value) in options.iter() {
        let Key::Str(name) = &key else {
            return Err(ctx.throw("ValueError", "Invalid integer key in $options argument".into()));
        };
        if name.is_empty() {
            return Err(ctx.throw("ValueError", "Invalid empty string key in $options argument".into()));
        }
        let setting = match name.as_bytes().to_ascii_lowercase().as_slice() {
            b"max_file_uploads" => &mut limits.max_file_uploads,
            b"max_input_vars" => &mut limits.input.variables,
            b"max_multipart_body_parts" => &mut limits.max_multipart_body_parts,
            b"post_max_size" => &mut limits.post_max_size,
            b"upload_max_filesize" => &mut limits.upload_max_filesize,
            _ => return Err(ctx.throw("ValueError", format!("Invalid key \"{}\" in $options argument", String::from_utf8_lossy(name.as_bytes())))),
        };
        let value = value.deref();
        *setting = match value.kind() {
            Kind::Int => value.to_int(),
            Kind::Str => {
                let (n, warning) = p8_runtime::ini::read_quantity(value.as_str().expect("a string").as_bytes());
                if let Some(warning) = warning {
                    ctx.warn(&warning);
                }
                n
            }
            _ => {
                let given = p8_runtime::args::value_name(&value).into_owned();
                return Err(ctx.throw("ValueError", format!("Invalid {given} value in $options argument")));
            }
        };
    }
    Ok(())
}

/// request_parse_body(?array $options = null): array: the request's body
/// as `[$post, $files]`, whatever its method.
fn request_parse_body(ctx: &mut dyn Ctx, args: &mut [Value]) -> Result<Value, Throw> {
    const REFUSED: &str = "RequestParseBodyException";
    let mut limits = Limits::of(ctx);
    if let Some(options) = arg(args, 0).as_array() {
        set_options(ctx, options, &mut limits)?;
    }
    let body = ctx.request_body();
    let Some(content_type) = &body.content_type else {
        return Err(ctx.throw(REFUSED, "Request does not provide a content type".into()));
    };
    let mut out = Parsed::default();
    // (What php://input or an earlier parse took is not there again.)
    let supported = body.parse(|unread, read| {
        let supported = post(&Sent { unread, read, length: body.length, content_type, post: body.post }, &limits, &mut out);
        (out.took, supported)
    });
    // (Kept until the request ends, with those of its start.)
    if !out.uploads.is_empty() {
        let kept = ctx.state(UPLOADED);
        let mut all = std::mem::take(kept).into_array().map(std::rc::Rc::unwrap_or_clone).unwrap_or_default();
        for path in &out.uploads {
            let _ = all.push(text(path.to_string_lossy().as_bytes()));
        }
        *ctx.state(UPLOADED) = Value::array(all);
    }
    // Every refusal is an exception, each the previous one's of the next.
    let mut refused: Option<Throw> = None;
    let class = ctx.class_load(REFUSED.as_bytes())?;
    for said in out.said {
        match said {
            Said::Refused(message) => {
                let previous = match refused.take() {
                    Some(Throw::Object(o)) => Value::object(o),
                    _ => Value::NULL,
                };
                let Some(class) = &class else { return Err(ctx.throw("Error", message)) };
                refused = Some(Throw::Object(ctx.new_instance(class, &mut [text(message.as_bytes()), Value::int(0), previous], true)?));
            }
            Said::Warned(message) | Said::Unread(message) => ctx.warn(&format!("request_parse_body(): {message}")),
            Said::Plain(message) => ctx.warn(&message),
        }
    }
    if !supported {
        return Err(ctx.throw(REFUSED, format!("Content-Type \"{}\" is not supported", String::from_utf8_lossy(content_type))));
    }
    match refused {
        Some(thrown) => Err(thrown),
        None => Ok(Value::array(PhpArray::from_list(vec![Value::array(out.post), Value::array(out.files)]))),
    }
}
