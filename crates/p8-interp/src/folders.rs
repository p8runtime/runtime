//! The folders an include's file is under, resolved once a request: a
//! framework's page includes hundreds of files from a few folders, and
//! realpath(3) reads every name of every path again. PHP keeps resolved
//! paths too, for longer (its realpath cache, which all requests share).
//!
//! Only includes ask here, and only for the ordinary case: an absolute
//! path to a regular file with no link on the way. Anything else is the
//! full resolution's (`p8_runtime::os::canonicalize`), so links, missing
//! files and refused folders are answered, and warned of, as they were.
//! No file is remembered, nor anything not found: the file itself is
//! looked at each time.

use p8_runtime::fast::HashMap;
use p8_runtime::os::{OsStrExt, OsStringExt};
use std::borrow::Cow;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a folder is taken to be what it was, for a script that runs
/// on while others change the files (realpath_cache_ttl's default).
const KEPT: Duration = Duration::from_secs(120);

/// How many names of folders are kept (a script may make them as it runs).
const MOST: usize = 4096;

/// PATH_MAX: the system refuses a path this long, however short it is
/// once resolved.
const TOO_LONG: usize = 4096;

/// The folders found so far in this request.
pub(crate) struct Folders {
    /// A folder as a path names it, and that folder's real path: each one
    /// exists, is a directory and no link, and so is every folder above it.
    /// (The root's is empty: a `/` comes before each name.)
    real: HashMap<Rc<[u8]>, Rc<[u8]>>,
    /// When the first of them was looked at.
    since: Option<Instant>,
    /// How long after that all are forgotten (`KEPT`).
    kept: Duration,
    /// Nothing is remembered from now on: a command the script started may
    /// change any folder at any time.
    off: bool,
}

impl Default for Folders {
    fn default() -> Folders {
        Folders { real: HashMap::default(), since: None, kept: KEPT, off: false }
    }
}

impl Folders {
    /// The script changed what is where: every folder is looked at again,
    /// and when `for_good`, for each include from now on.
    pub(crate) fn forget(&mut self, for_good: bool) {
        self.real.clear();
        self.since = None;
        self.off |= for_good;
    }

    /// Clear entries between requests while keeping bucket capacity (shrinking
    /// only if oversized) so the next request verifies directories fresh.
    pub(crate) fn reset_for_reuse(&mut self) {
        self.real.clear();
        if self.real.capacity() > MOST {
            self.real.shrink_to(MOST);
        }
        self.since = None;
        self.off = false;
    }

    /// The regular file at `path`, by its real path, and what the file
    /// system says of it now. None: to be resolved in full.
    ///
    /// On Linux only, where realpath(3) gives a name back as the path spells
    /// it: macOS gives the spelling the folder has (`Lib.php` for `lib.php`),
    /// and WASI's paths start at the folders it was given.
    pub(crate) fn file<'a>(&mut self, path: &'a Path) -> Option<(Cow<'a, Path>, Metadata)> {
        if !cfg!(target_os = "linux") || self.off {
            return None;
        }
        let bytes = path.as_os_str().as_bytes();
        if bytes.first() != Some(&b'/') || bytes.len() >= TOO_LONG {
            return None;
        }
        if self.since.is_some_and(|t| t.elapsed() > self.kept) || self.real.len() >= MOST {
            self.forget(false);
        }
        let (folder, name) = split(bytes)?;
        if matches!(name, b"" | b"." | b"..") {
            return None;
        }
        let resolved_folder = self.folder(folder)?;
        if *resolved_folder == *folder {
            // Folder is already canonical and `path == [folder, "/", name]`:
            // stat directly with zero allocations.
            let meta = std::fs::symlink_metadata(path).ok()?;
            return meta.is_file().then_some((Cow::Borrowed(path), meta));
        }
        let file = joined(&resolved_folder, name);
        let file = PathBuf::from(std::ffi::OsString::from_vec(file));
        let meta = std::fs::symlink_metadata(&file).ok()?;
        meta.is_file().then_some((Cow::Owned(file), meta))
    }

    /// The real path of the folder `path` names (absolute, or empty for the
    /// root), looked at now if it has not been.
    fn folder(&mut self, path: &[u8]) -> Option<Rc<[u8]>> {
        if let Some(real) = self.real.get(path) {
            return Some(Rc::clone(real));
        }
        let Some((above, name)) = split(path) else { return Some(Rc::from(&b""[..])) };
        let up = self.folder(above)?;
        let real = match name {
            b"" | b"." => up,
            // The folder above it, as `up` is no link. (Going through a
            // folder needs leave to search it, which looking at it did not.)
            b".." => {
                std::fs::symlink_metadata(as_path(&joined(&up, b"."))).ok()?;
                Rc::from(split(&up).map_or(&b""[..], |(above, _)| above))
            }
            _ => {
                let real: Rc<[u8]> = joined(&up, name).into();
                if !self.real.contains_key(&real) {
                    if !std::fs::symlink_metadata(as_path(&real)).ok()?.is_dir() {
                        return None;
                    }
                    self.since.get_or_insert_with(Instant::now);
                    self.real.insert(Rc::clone(&real), Rc::clone(&real));
                }
                real
            }
        };
        if *real != *path {
            self.real.insert(path.into(), Rc::clone(&real));
        }
        Some(real)
    }
}

/// A path's last name, and what is before its slash. None: it has no slash.
fn split(path: &[u8]) -> Option<(&[u8], &[u8])> {
    let slash = path.iter().rposition(|&b| b == b'/')?;
    Some((&path[..slash], &path[slash + 1..]))
}

fn joined(folder: &[u8], name: &[u8]) -> Vec<u8> {
    [folder, b"/", name].concat()
}

fn as_path(bytes: &[u8]) -> &Path {
    Path::new(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Site(PathBuf);

    impl Site {
        /// `lib/a.php`, `lib/deep/b.php`, and what a site has besides files.
        fn new(name: &str) -> Site {
            let dir = std::env::temp_dir().canonicalize().expect("temp").join(format!("p8-folders-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("lib/deep")).expect("folders");
            for file in ["top.php", "lib/a.php", "lib/deep/b.php"] {
                std::fs::write(dir.join(file), "<?php").expect("file");
            }
            symlink("lib/deep", dir.join("link")).expect("link");
            symlink("lib/a.php", dir.join("a-link.php")).expect("link");
            symlink("nowhere", dir.join("dangling")).expect("link");
            Site(dir)
        }

        fn finds(&self, folders: &mut Folders, path: &str) -> Option<String> {
            let full = format!("{}/{path}", self.0.display());
            let (file, meta) = folders.file(Path::new(&full))?;
            assert!(meta.is_file());
            Some(file.strip_prefix(&self.0).expect("in the site").display().to_string())
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_ordinary_file_is_found_as_realpath_finds_it() {
        let site = Site::new("plain");
        let folders = &mut Folders::default();
        for (path, real) in [
            ("top.php", "top.php"),
            ("lib/a.php", "lib/a.php"),
            ("lib/deep/../a.php", "lib/a.php"),
            ("lib/deep/../../lib/./deep//b.php", "lib/deep/b.php"),
        ] {
            assert_eq!(site.finds(folders, path).as_deref(), Some(real), "{path}");
            assert_eq!(site.0.join(path).canonicalize().expect(path), site.0.join(real));
        }
        let out = format!("/../..//{}/lib/../top.php", site.0.display());
        assert_eq!(folders.file(Path::new(&out)).expect("above the root").0, site.0.join("top.php"));
    }

    #[test]
    fn anything_else_is_left_to_the_full_resolution() {
        let site = Site::new("rest");
        let folders = &mut Folders::default();
        for path in [
            "link/b.php", "link/../a.php", "a-link.php", "dangling", "dangling/a.php", "lib/none.php", "none/../top.php", "lib/a.php/../a.php", "lib/a.php/", "lib/a.php/.",
            "lib", "lib/", "lib/.", "lib/deep/..",
        ] {
            assert_eq!(site.finds(folders, path), None, "{path}");
        }
        assert!(folders.file(Path::new("lib/a.php")).is_none(), "not absolute");
        assert!(folders.file(Path::new("/dev/null")).is_none(), "a device");
        let long = "lib/../".repeat(TOO_LONG / 7) + "top.php";
        assert_eq!(site.finds(folders, &long), None, "longer than the system takes");
    }

    #[test]
    fn a_folder_that_may_not_be_searched_is_not_gone_through() {
        let site = Site::new("shut");
        let shut = site.0.join("lib/deep");
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0)).expect("chmod");
        let superuser = std::fs::symlink_metadata(shut.join("b.php")).is_ok();
        let found = site.finds(&mut Folders::default(), "lib/deep/../a.php");
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(found.is_some(), superuser);
    }

    /// The folder is looked at once, until something is forgotten; the file
    /// every time.
    #[test]
    fn a_folder_is_remembered_until_it_is_forgotten() {
        let site = Site::new("kept");
        let folders = &mut Folders::default();
        let swap = || {
            std::fs::rename(site.0.join("lib"), site.0.join("old")).expect("away");
            symlink("old", site.0.join("lib")).expect("link");
        };
        assert!(site.finds(folders, "lib/a.php").is_some());
        swap();
        assert_eq!(site.finds(folders, "lib/a.php").as_deref(), Some("lib/a.php"), "not looked at again");
        assert_eq!(site.finds(folders, "lib/none.php"), None);
        folders.forget(false);
        assert_eq!(site.finds(folders, "lib/a.php"), None, "a link now");
        assert!(site.finds(folders, "old/a.php").is_some());
        folders.kept = Duration::from_millis(20);
        std::thread::sleep(Duration::from_millis(30));
        std::fs::rename(site.0.join("old"), site.0.join("older")).expect("away");
        symlink("older", site.0.join("old")).expect("link");
        assert_eq!(site.finds(folders, "old/a.php"), None, "looked at too long ago");
        folders.forget(true);
        assert_eq!(site.finds(folders, "top.php"), None, "nothing any more");
    }
}
