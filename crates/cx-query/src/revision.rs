//! Sources a fetch reads, read again to tell whether they moved.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

/// A source a fetch reads. Its stamp is read when the fetch names it and
/// again at each check; the entry is fetched again only when one moved.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Revision(Source);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Source {
    File(PathBuf),
    Folder(PathBuf),
    Fixed,
}

impl Revision {
    /// A file, by its size and modification time.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self(Source::File(path.into()))
    }

    /// A folder's entries (not their contents), by name, size and
    /// modification time: an added or removed file moves it.
    pub fn folder(path: impl Into<PathBuf>) -> Self {
        Self(Source::Folder(path.into()))
    }

    /// A source that never moves: a fetch that reads nothing outside other
    /// queries names this one.
    pub fn fixed() -> Self {
        Self(Source::Fixed)
    }

    /// The source's stamp now.
    pub(crate) fn read(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        match &self.0 {
            Source::File(path) => stamp_file(path, &mut hasher),
            Source::Folder(path) => match std::fs::read_dir(path) {
                Ok(entries) => {
                    let mut names: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                    names.sort();
                    for name in names {
                        name.hash(&mut hasher);
                        stamp_file(&name, &mut hasher);
                    }
                }
                Err(_) => "missing".hash(&mut hasher),
            },
            Source::Fixed => {}
        }
        hasher.finish()
    }
}

fn stamp_file(path: &std::path::Path, hasher: &mut DefaultHasher) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            meta.len().hash(hasher);
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .hash(hasher);
        }
        Err(_) => "missing".hash(hasher),
    }
}
