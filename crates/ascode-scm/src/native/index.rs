//! The staging area: `.git/index`, version 2 and 3.

use std::fs;
use std::path::Path;

use super::sha1::{hex, sha1, unhex};
use super::objects::Oid;
use crate::GitError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub oid: Oid,
    /// `100644`, `100755`, `120000` or `160000`, as octal in the file.
    pub mode: u32,
    /// Stage number: 0 for a merged entry, 1..3 during a conflict.
    pub stage: u8,
    pub mtime: u32,
    pub mtime_nanos: u32,
    pub size: u32,
}

impl Entry {
    pub fn is_conflict(&self) -> bool {
        self.stage != 0
    }

    pub fn is_symlink(&self) -> bool {
        self.mode & 0o170000 == 0o120000
    }

    pub fn is_submodule(&self) -> bool {
        self.mode & 0o170000 == 0o160000
    }
}

#[derive(Debug, Clone, Default)]
pub struct Index {
    pub entries: Vec<Entry>,
}

impl Index {
    pub fn read(git_dir: &Path) -> Result<Index, GitError> {
        let path = git_dir.join("index");
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Index::default())
            }
            Err(error) => return Err(error.into()),
        };
        parse(&data)
    }

    pub fn find(&self, path: &str) -> Option<&Entry> {
        self.entries
            .binary_search_by(|entry| entry.path.as_str().cmp(path))
            .ok()
            .map(|index| &self.entries[index])
    }

    /// Replace (or add) the entry for `path`, keeping the list sorted.
    pub fn insert(&mut self, entry: Entry) {
        match self
            .entries
            .binary_search_by(|existing| existing.path.cmp(&entry.path))
        {
            Ok(index) => self.entries[index] = entry,
            Err(index) => self.entries.insert(index, entry),
        }
    }

    pub fn remove(&mut self, path: &str) {
        self.entries.retain(|entry| entry.path != path);
    }

    pub fn write(&self, git_dir: &Path) -> Result<(), GitError> {
        let mut out = Vec::new();
        out.extend_from_slice(b"DIRC");
        out.extend_from_slice(&2u32.to_be_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_be_bytes());
        let mut sorted = self.entries.clone();
        sorted.sort_by(|a, b| a.path.cmp(&b.path).then(a.stage.cmp(&b.stage)));
        for entry in &sorted {
            let start = out.len();
            out.extend_from_slice(&0u32.to_be_bytes()); // ctime seconds
            out.extend_from_slice(&0u32.to_be_bytes()); // ctime nanos
            out.extend_from_slice(&entry.mtime.to_be_bytes());
            out.extend_from_slice(&entry.mtime_nanos.to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes()); // dev
            out.extend_from_slice(&0u32.to_be_bytes()); // ino
            out.extend_from_slice(&entry.mode.to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes()); // uid
            out.extend_from_slice(&0u32.to_be_bytes()); // gid
            out.extend_from_slice(&entry.size.to_be_bytes());
            out.extend_from_slice(&entry.oid);
            let name_length = entry.path.len().min(0x0fff) as u16;
            let flags = (entry.stage as u16) << 12 | name_length;
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(entry.path.as_bytes());
            // The path plus enough NULs to reach a multiple of eight bytes,
            // with at least one NUL terminating the path itself.
            let length = out.len() - start;
            let padding = 8 - (length % 8);
            out.extend(std::iter::repeat(0u8).take(padding));
        }
        out.extend_from_slice(&sha1(&out));
        let staging = git_dir.join("index.ascode");
        fs::write(&staging, &out)?;
        fs::rename(staging, git_dir.join("index"))?;
        Ok(())
    }
}

fn parse(data: &[u8]) -> Result<Index, GitError> {
    if data.len() < 12 || &data[..4] != b"DIRC" {
        return Err(GitError::Parse("index: not a DIRC file".into()));
    }
    let version = u32::from_be_bytes(data[4..8].try_into().expect("4 bytes"));
    if version != 2 && version != 3 {
        return Err(GitError::Parse(format!("index version {version}")));
    }
    let count = u32::from_be_bytes(data[8..12].try_into().expect("4 bytes")) as usize;
    let mut entries = Vec::with_capacity(count);
    let mut cursor = 12usize;
    for _ in 0..count {
        let start = cursor;
        if cursor + 62 > data.len() {
            return Err(GitError::Parse("index: truncated entry".into()));
        }
        let field = |offset: usize| {
            u32::from_be_bytes(
                data[start + offset..start + offset + 4]
                    .try_into()
                    .expect("4 bytes"),
            )
        };
        let mtime = field(8);
        let mtime_nanos = field(12);
        let mode = field(24);
        let size = field(36);
        let oid = unhex(&hex(&data[start + 40..start + 60]))
            .ok_or_else(|| GitError::Parse("index: bad oid".into()))?;
        let flags = u16::from_be_bytes(data[start + 60..start + 62].try_into().expect("2 bytes"));
        let mut name_start = start + 62;
        if version >= 3 && flags & 0x4000 != 0 {
            name_start += 2;
        }
        let name_end = data[name_start..]
            .iter()
            .position(|byte| *byte == 0)
            .map(|offset| name_start + offset)
            .ok_or_else(|| GitError::Parse("index: unterminated path".into()))?;
        let path = String::from_utf8_lossy(&data[name_start..name_end]).to_string();
        entries.push(Entry {
            path,
            oid,
            mode,
            stage: ((flags >> 12) & 0x3) as u8,
            mtime,
            mtime_nanos,
            size,
        });
        // Entries are padded to a multiple of eight bytes from their start.
        cursor = name_end + 1;
        let used = cursor - start;
        let padding = (8 - (used % 8)) % 8;
        cursor += padding;
    }
    Ok(Index { entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entry must be a multiple of eight bytes long; git rejects the
    /// index outright when that slips.
    #[test]
    fn entries_stay_aligned_for_any_path_length() {
        let dir = std::env::temp_dir().join(format!("ascode-index-align-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let mut index = Index::default();
        for length in 1..=32 {
            let path: String = std::iter::repeat('x').take(length).collect();
            index.insert(Entry {
                path,
                oid: [length as u8; 20],
                mode: 0o100644,
                stage: 0,
                mtime: 0,
                mtime_nanos: 0,
                size: 0,
            });
        }
        index.write(&dir).expect("write");
        let data = fs::read(dir.join("index")).expect("read back");
        // 12-byte header, then entries, then the trailing hash.
        let mut cursor = 12;
        for length in 1..=32u32 {
            let entry_len = 62 + length as usize;
            cursor += entry_len + (8 - entry_len % 8);
            assert_eq!(cursor % 8, 12 % 8, "entry {length} misaligned");
        }
        assert_eq!(cursor, data.len() - 20);
        let read = Index::read(&dir).expect("parse");
        assert_eq!(read.entries.len(), 32);
        assert_eq!(read.find("xxx").map(|e| e.oid), Some([3u8; 20]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("ascode-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let mut index = Index::default();
        for (path, seed) in [("a.txt", 1u8), ("dir/b.rs", 2), ("dir/c.rs", 3)] {
            index.insert(Entry {
                path: path.to_string(),
                oid: [seed; 20],
                mode: 0o100644,
                stage: 0,
                mtime: 1700000000 + seed as u32,
                mtime_nanos: 0,
                size: seed as u32 * 10,
            });
        }
        index.write(&dir).expect("write");
        let read = Index::read(&dir).expect("read");
        assert_eq!(read.entries.len(), 3);
        assert_eq!(read.find("dir/b.rs").map(|e| e.oid), Some([2; 20]));
        assert_eq!(read.find("dir/b.rs").map(|e| e.size), Some(20));
        let _ = fs::remove_dir_all(&dir);
    }
}
