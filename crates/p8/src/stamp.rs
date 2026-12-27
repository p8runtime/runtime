//! What the file system says of a file, for a server to know, without
//! reading it, that it is still the file it read
//! ([`crate::Platform::check_files`]).

use p8_runtime::os::MetadataExt;
use std::time::{SystemTime, UNIX_EPOCH};

/// A file as it was when it was looked at: which one it is (its device and
/// inode), its size, and when its contents (mtime) and anything of it
/// (ctime) last changed. An edit changes its times, even one that keeps
/// its size; one that then gives it its old modification time back still
/// changes its ctime, which no program can set; a file put in its place is
/// another inode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<&std::fs::Metadata> for Stamp {
    fn from(meta: &std::fs::Metadata) -> Stamp {
        Stamp {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// How long after a file changed it can change again and keep its times:
/// they are only as fine as the file system's clock (a few milliseconds
/// on Linux, a whole second or two on some file systems).
const SETTLES_NS: i128 = 2_000_000_000;

impl Stamp {
    /// Of the file at `file`; None when there is none to look at.
    pub(crate) fn of(file: &str) -> Option<Stamp> {
        Some(Stamp::from(&std::fs::metadata(file).ok()?))
    }

    /// Whether what is read now, `len` bytes, can be known by this stamp,
    /// taken just before, from now on: the file last changed long enough
    /// ago that another change gets another time. One whose size is not
    /// what was read (written meanwhile, or made up as it is read, as in
    /// /proc) can't.
    pub(crate) fn vouches_for(&self, len: usize, taken: SystemTime) -> bool {
        let now = taken.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i128);
        let changed = i128::from(self.changed.0) * 1_000_000_000 + i128::from(self.changed.1);
        self.size == len as u64 && now - changed > SETTLES_NS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_stamp_vouches_once_the_file_is_two_seconds_old() {
        let stamp = Stamp { device: 1, inode: 2, size: 10, modified: (0, 0), changed: (1_000, 500_000_000) };
        let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
        assert!(!stamp.vouches_for(10, at(1_000_500)), "changed as it was looked at");
        assert!(!stamp.vouches_for(10, at(1_002_500)), "two seconds ago");
        assert!(stamp.vouches_for(10, at(1_002_501)));
        assert!(!stamp.vouches_for(9, at(2_000_000)), "another length was read");
        assert!(!stamp.vouches_for(10, at(900_000)), "changed in the future: the clocks disagree");
    }
}
