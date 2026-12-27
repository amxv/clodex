//! What a conversation has read, for the rule that a file must be read before
//! it is changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Hash of the full file content as last seen by Read, Edit or Write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadStamp {
    pub hash: [u8; 32],
    /// The read showed only part of the file (a `PARTIAL view`); it does not
    /// satisfy read-before-edit.
    pub partial: bool,
}

impl ReadStamp {
    /// The stamp of a file whose whole content is known.
    pub(crate) fn whole(content: &[u8]) -> Self {
        Self {
            hash: hash_bytes(content),
            partial: false,
        }
    }
}

pub(crate) fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The files one conversation has seen, by resolved path.
#[derive(Debug, Clone, Default)]
pub struct ReadLog {
    stamps: HashMap<PathBuf, ReadStamp>,
}

impl ReadLog {
    pub fn seen(&self, path: &Path) -> Option<ReadStamp> {
        self.stamps.get(path).copied()
    }

    /// Record the stamp a call returned; `None` changes nothing. A partial
    /// view does not take back an earlier full read of the same content.
    pub fn record(&mut self, path: &Path, stamp: Option<ReadStamp>) {
        let Some(stamp) = stamp else {
            return;
        };
        if stamp.partial
            && self
                .seen(path)
                .is_some_and(|earlier| !earlier.partial && earlier.hash == stamp.hash)
        {
            return;
        }
        self.stamps.insert(path.to_path_buf(), stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_view_keeps_an_earlier_full_read_of_the_same_content() {
        let path = Path::new("/f");
        let full = ReadStamp::whole(b"one");
        let partial = ReadStamp {
            partial: true,
            ..full
        };
        let changed = ReadStamp {
            partial: true,
            ..ReadStamp::whole(b"two")
        };
        let mut log = ReadLog::default();
        assert_eq!(log.seen(path), None);
        log.record(path, Some(partial));
        assert_eq!(log.seen(path), Some(partial));
        log.record(path, Some(full));
        log.record(path, Some(partial));
        log.record(path, None);
        assert_eq!(log.seen(path), Some(full));
        log.record(path, Some(changed));
        assert_eq!(log.seen(path), Some(changed));
    }
}
