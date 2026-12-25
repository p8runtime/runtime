//! Reads a .phpt file into its sections, byte for byte, as run-tests.php's
//! TestFile does: what a test holds need not be UTF-8.

use crate::matcher::trim;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum PhptError {
    IoError(std::io::Error),
    MissingSection(String),
    InvalidFormat(String),
}

impl From<std::io::Error> for PhptError {
    fn from(err: std::io::Error) -> Self {
        PhptError::IoError(err)
    }
}

impl std::fmt::Display for PhptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PhptError::IoError(e) => write!(f, "IO error: {}", e),
            PhptError::MissingSection(s) => write!(f, "Missing required section: {}", s),
            PhptError::InvalidFormat(s) => write!(f, "Invalid format: {}", s),
        }
    }
}

impl std::error::Error for PhptError {}

#[derive(Debug, Clone, Default)]
pub struct PhptTest {
    pub file_path: PathBuf,
    pub description: String,
    pub sections: PhptSections,
}

/// A `name=value` line, as bytes.
pub type Setting = (Vec<u8>, Vec<u8>);

#[derive(Debug, Clone, Default)]
pub struct PhptSections {
    pub file: Vec<u8>,
    pub expect: Option<Vec<u8>>,
    pub expectf: Option<Vec<u8>>,
    pub expectregex: Option<Vec<u8>>,
    pub skipif: Option<Vec<u8>>,
    pub ini: Vec<Setting>,
    pub env: Vec<Setting>,
    pub args: Option<Vec<u8>>,
    pub clean: Option<Vec<u8>>,
    /// `--XFAIL--` reason: php-src expects this test to fail.
    pub xfail: Option<String>,
    /// `--EXTENSIONS--`: extensions the test needs loaded.
    pub extensions: Vec<String>,
    /// `--FILE_EXTERNAL--`: the file holding the code (read into `file`).
    pub file_external: Option<String>,
    /// `--CONFLICTS--`: keys no other running test may hold at the same time.
    pub conflicts: Vec<String>,
    /// Sections this runner can't honour (CGI requests, stdin, external
    /// files); a test with any of them is skipped, not failed.
    pub unsupported: Vec<String>,
}

impl PhptTest {
    pub fn from_file(path: &Path) -> Result<Self, PhptError> {
        Self::from_bytes(&fs::read(path)?, path.to_path_buf())
    }

    pub fn from_bytes(content: &[u8], file_path: PathBuf) -> Result<Self, PhptError> {
        let mut description = String::new();
        let mut sections = PhptSections::default();
        let mut current: Option<(String, Vec<u8>)> = None;
        // Past the code's ===DONE=== line, which ends it.
        let mut done = false;

        for line in content.split_inclusive(|&b| b == b'\n') {
            if let Some(name) = marker(line) {
                if let Some((name, content)) = current.take() {
                    Self::save_section(&name, content, &mut sections, &mut description);
                }
                current = Some((name.to_owned(), Vec::new()));
                done = false;
            } else if let Some((name, content)) = &mut current
                && !done
            {
                content.extend_from_slice(line);
                done = name.starts_with("FILE") && line.strip_prefix(b"===DONE===").is_some_and(|rest| trim(rest).is_empty());
            }
        }
        if let Some((name, content)) = current {
            Self::save_section(&name, content, &mut sections, &mut description);
        }

        // --FILE_EXTERNAL--: the code is that file, next to the test.
        if let Some(name) = sections.file_external.take()
            && sections.file.is_empty()
        {
            let dir = file_path.parent().unwrap_or(Path::new("."));
            sections.file = fs::read(dir.join(name))?;
        }

        // Validate required sections
        if description.is_empty() {
            return Err(PhptError::MissingSection("TEST".to_string()));
        }
        if sections.file.is_empty() {
            return Err(PhptError::MissingSection("FILE".to_string()));
        }
        if sections.unsupported.is_empty()
            && sections.expect.is_none()
            && sections.expectf.is_none()
            && sections.expectregex.is_none()
        {
            return Err(PhptError::MissingSection("EXPECT/EXPECTF/EXPECTREGEX".to_string()));
        }

        Ok(PhptTest { file_path, description, sections })
    }

    fn save_section(name: &str, content: Vec<u8>, sections: &mut PhptSections, description: &mut String) {
        let text = || String::from_utf8_lossy(trim(&content)).into_owned();
        match name {
            "TEST" => *description = text(),
            "FILE" => sections.file = content,
            "FILEEOF" => {
                let end = content.iter().rposition(|b| !matches!(b, b'\r' | b'\n')).map_or(0, |i| i + 1);
                sections.file = content[..end].to_vec();
            }
            "FILE_EXTERNAL" => sections.file_external = Some(text()),
            "EXPECT" => sections.expect = Some(content),
            "EXPECTF" => sections.expectf = Some(content),
            "EXPECTREGEX" => sections.expectregex = Some(content),
            "SKIPIF" => sections.skipif = Some(content),
            "INI" => sections.ini = settings(&content),
            "ENV" => sections.env = settings(&content),
            "ARGS" => sections.args = Some(content),
            "CLEAN" => sections.clean = Some(content),
            "XFAIL" => sections.xfail = Some(text()),
            "EXTENSIONS" => sections.extensions = text().split_whitespace().map(str::to_string).collect(),
            "CONFLICTS" => sections.conflicts = parse_conflicts(&text()),
            "XLEAK" | "CREDITS" | "DESCRIPTION" | "FLAKY"
            | "CAPTURE_STDIO" | "WHITESPACE_SENSITIVE" => {}
            other => sections.unsupported.push(other.to_string()),
        }
    }
}

/// The section a line starts: `/^--([_A-Z]+)--/`, whatever follows on the line.
fn marker(line: &[u8]) -> Option<&str> {
    let rest = line.strip_prefix(b"--")?;
    let len = rest.iter().take_while(|&&b| b == b'_' || b.is_ascii_uppercase()).count();
    if len == 0 || !rest[len..].starts_with(b"--") {
        return None;
    }
    std::str::from_utf8(&rest[..len]).ok()
}

/// The `name=value` lines of an --INI-- or --ENV-- section.
fn settings(content: &[u8]) -> Vec<Setting> {
    content
        .split(|&b| b == b'\n')
        .filter_map(|line| {
            let at = line.iter().position(|&b| b == b'=')?;
            Some((trim(&line[..at]).to_vec(), trim(&line[at + 1..]).to_vec()))
        })
        .collect()
}

/// Conflict keys, one per line, `#` starting a comment (a CONFLICTS file or section).
pub fn parse_conflicts(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(content: &[u8]) -> PhptTest {
        PhptTest::from_bytes(content, PathBuf::from("test.phpt")).unwrap()
    }

    #[test]
    fn file_external_reads_the_named_file() {
        let dir = std::env::current_dir().unwrap().join(".tmp/phpt-file-external");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("code.inc"), b"<?php echo '\xfe';").unwrap();
        let test = PhptTest::from_bytes(b"--TEST--\nx\n--FILE_EXTERNAL--\ncode.inc\n--EXPECT--\n1\n", dir.join("t.phpt")).unwrap();
        assert_eq!(test.sections.file, b"<?php echo '\xfe';");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_parse_simple_phpt() {
        let test = parse(b"--TEST--\nSimple echo test\n--FILE--\n<?php echo \"Hello World\"; ?>\n--EXPECT--\nHello World\n");
        assert_eq!(test.description, "Simple echo test");
        assert_eq!(test.sections.file, b"<?php echo \"Hello World\"; ?>\n");
        assert_eq!(test.sections.expect.unwrap(), b"Hello World\n");
    }

    #[test]
    fn sections_keep_their_bytes() {
        let test = parse(b"--TEST--\nx\n--INI--\na=\xfe\n--ENV--\nB=\xfd\n--FILE--\n\n<?php\r\necho '\xff';\n--EXPECTF--\n\xff%s\n");
        assert_eq!(test.sections.file, b"\n<?php\r\necho '\xff';\n");
        assert_eq!(test.sections.expectf.unwrap(), b"\xff%s\n");
        assert_eq!(test.sections.ini, [(b"a".to_vec(), b"\xfe".to_vec())]);
        assert_eq!(test.sections.env, [(b"B".to_vec(), b"\xfd".to_vec())]);
    }

    #[test]
    fn sections_begin_and_end_where_run_tests_has_them() {
        // Text after a marker, a line that is not one, the end of the code.
        let test = parse(b"--TEST--\nx\n--FILE-- \n<?php\n--not--\n===DONE===\nnot code\n--EXPECT--\r\n===DONE===\nkept\n");
        assert_eq!(test.sections.file, b"<?php\n--not--\n===DONE===\n");
        assert_eq!(test.sections.expect.unwrap(), b"===DONE===\nkept\n");
        assert_eq!(parse(b"--TEST--\nx\n--FILEEOF--\n<?php 1;\n\n--EXPECT--\n").sections.file, b"<?php 1;");
    }

    #[test]
    fn test_parse_with_ini_and_env() {
        let test = parse(b"--TEST--\nTest with settings\n--INI--\nerror_reporting=E_ALL\ndisplay_errors=1\n--ENV--\nTEST_VAR=test_value\n--FILE--\n<?php echo getenv('TEST_VAR'); ?>\n--EXPECT--\ntest_value\n");
        assert_eq!(test.sections.ini, [(b"error_reporting".to_vec(), b"E_ALL".to_vec()), (b"display_errors".to_vec(), b"1".to_vec())]);
        assert_eq!(test.sections.env, [(b"TEST_VAR".to_vec(), b"test_value".to_vec())]);
    }
}
