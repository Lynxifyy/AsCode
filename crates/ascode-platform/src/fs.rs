//! A file-system abstraction so the workbench never talks to `std::fs`
//! directly. Remote and virtual providers (task 3 in `docs/roadmap.md`) plug in
//! behind this trait; today there is one local implementation.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What a caller needs to know about an entry without a platform-specific type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMeta {
    pub len: u64,
    pub is_dir: bool,
    pub modified: Option<SystemTime>,
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

impl FsEntry {
    fn from_dir_entry(entry: &std::fs::DirEntry) -> io::Result<Self> {
        let file_type = entry.file_type()?;
        Ok(FsEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path: entry.path(),
            is_dir: file_type.is_dir(),
        })
    }
}

/// Everything the workbench does to the file system.
///
/// Implementations must be safe to share across threads: the watcher, the
/// search index and the UI all reach for the same provider.
pub trait FileSystem: Send + Sync {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn write(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
    fn metadata(&self, path: &Path) -> io::Result<FileMeta>;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    fn exists(&self, path: &Path) -> bool {
        self.metadata(path).is_ok()
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.metadata(path).map(|m| m.is_dir).unwrap_or(false)
    }

    /// Read a text file, refusing files that look binary.
    fn read_text(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read(path)?;
        if bytes.iter().take(1024).any(|b| *b == 0) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "binary file"));
        }
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// The local file system. Writes go through the atomic temp-file rename in
/// `crate::write_atomic`, so a crash never leaves a half-written file.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFs;

impl FileSystem for LocalFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn write(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        crate::write_atomic(path, contents)
    }

    fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
        let meta = std::fs::metadata(path)?;
        Ok(FileMeta {
            len: meta.len(),
            is_dir: meta.is_dir(),
            modified: meta.modified().ok(),
        })
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            entries.push(FsEntry::from_dir_entry(&entry)?);
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_dir_all(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ascode-fs-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn local_fs_roundtrips_through_the_trait() {
        let dir = temp_dir("roundtrip");
        let fs = LocalFs;
        let file = dir.join("nested/notes.txt");
        assert!(!fs.exists(&file));
        fs.write(&file, b"hello").unwrap();
        assert_eq!(fs.read_text(&file).unwrap(), "hello");
        assert_eq!(fs.metadata(&file).unwrap().len, 5);
        assert!(fs.metadata(&file).unwrap().modified.is_some());
        assert!(fs.exists(&file));

        fs.write(&file, b"replaced").unwrap();
        assert_eq!(fs.read(&file).unwrap(), b"replaced");

        let entries = fs.read_dir(&dir.join("nested")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "notes.txt");
        assert!(!entries[0].is_dir);

        fs.rename(&file, &dir.join("nested/moved.txt")).unwrap();
        assert!(!fs.exists(&file));
        assert!(fs.exists(&dir.join("nested/moved.txt")));

        fs.remove_dir_all(&dir.join("nested")).unwrap();
        assert!(!fs.exists(&dir.join("nested")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_files_are_refused_as_text() {
        let dir = temp_dir("binary");
        let fs = LocalFs;
        let file = dir.join("image.bin");
        fs.write(&file, &[0x89, b'P', b'N', b'G', 0, 0, 0]).unwrap();
        let error = fs.read_text(&file).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn directories_report_as_directories() {
        let dir = temp_dir("dirs");
        let fs = LocalFs;
        fs.create_dir_all(&dir.join("a/b")).unwrap();
        assert!(fs.is_dir(&dir.join("a/b")));
        assert!(!fs.is_dir(&dir.join("a/b/../a")));
        assert!(fs.metadata(&dir.join("a")).unwrap().is_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
