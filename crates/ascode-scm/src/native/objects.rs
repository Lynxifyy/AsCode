//! Reading and writing git objects without a git binary.
//!
//! Objects live either loose (`objects/xx/yyyy…`, zlib) or in a pack with a
//! `.idx` beside it. Both are read here; writes always produce loose objects,
//! which is what `git gc` packs later.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use super::sha1::{hex, sha1};
use crate::GitError;

pub type Oid = [u8; 20];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Commit => "commit",
            Kind::Tree => "tree",
            Kind::Blob => "blob",
            Kind::Tag => "tag",
        }
    }

    fn from_type(number: u8) -> Option<Kind> {
        match number {
            1 => Some(Kind::Commit),
            2 => Some(Kind::Tree),
            3 => Some(Kind::Blob),
            4 => Some(Kind::Tag),
            _ => None,
        }
    }
}

/// Reads bytes at an offset of a file without loading the whole pack.
struct AtOffset<'a> {
    file: &'a File,
    position: u64,
}

impl Read for AtOffset<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = read_at(self.file, self.position, buf)?;
        self.position += read as u64;
        Ok(read)
    }
}

#[cfg(unix)]
fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}

struct Pack {
    file: File,
    index: Vec<u8>,
}

impl Pack {
    fn open(idx_path: &Path) -> io::Result<Pack> {
        let index = fs::read(idx_path)?;
        let pack_path = idx_path.with_extension("pack");
        Ok(Pack {
            file: File::open(pack_path)?,
            index,
        })
    }

    fn object_count(&self) -> Option<usize> {
        if self.index.len() < 8 + 256 * 4 || &self.index[..4] != b"\xfftOc" {
            return None;
        }
        let fanout = &self.index[8..];
        let last = u32::from_be_bytes(fanout[255 * 4..255 * 4 + 4].try_into().ok()?) as usize;
        Some(last)
    }

    /// Offset of `oid` inside the pack file.
    fn find(&self, oid: &Oid) -> Option<u64> {
        let count = self.object_count()?;
        let fanout = &self.index[8..8 + 256 * 4];
        let first = oid[0] as usize;
        let mut low = if first == 0 {
            0
        } else {
            u32::from_be_bytes(fanout[(first - 1) * 4..first * 4].try_into().ok()?) as usize
        };
        let mut high =
            u32::from_be_bytes(fanout[first * 4..first * 4 + 4].try_into().ok()?) as usize;
        let names = 8 + 256 * 4;
        while low < high {
            let mid = (low + high) / 2;
            let candidate = &self.index[names + mid * 20..names + mid * 20 + 20];
            match candidate.cmp(oid.as_slice()) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => {
                    let offsets = names + count * 20 + count * 4;
                    let raw = &self.index[offsets + mid * 4..offsets + mid * 4 + 4];
                    let value = u32::from_be_bytes(raw.try_into().ok()?);
                    if value & 0x8000_0000 == 0 {
                        return Some(value as u64);
                    }
                    let large = (value & 0x7fff_ffff) as usize;
                    let table = offsets + count * 4;
                    let bytes = self.index.get(table + large * 8..table + large * 8 + 8)?;
                    return Some(u64::from_be_bytes(bytes.try_into().ok()?));
                }
            }
        }
        None
    }

    fn read(&self, offset: u64, depth: u8) -> Result<(Kind, Vec<u8>), GitError> {
        if depth > 64 {
            return Err(GitError::Parse("pack delta chain too deep".into()));
        }
        let mut reader = AtOffset {
            file: &self.file,
            position: offset,
        };
        let mut first = [0u8; 1];
        reader.read_exact(&mut first)?;
        let kind_number = (first[0] >> 4) & 7;
        let mut _size = (first[0] & 0x0f) as u64;
        let mut shift = 4;
        let mut byte = first[0];
        while byte & 0x80 != 0 {
            reader.read_exact(&mut first)?;
            byte = first[0];
            _size |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
        }
        match kind_number {
            6 => {
                // OFS_DELTA: distance back to the base, seven bits per byte.
                reader.read_exact(&mut first)?;
                let mut byte = first[0];
                let mut distance = (byte & 0x7f) as u64;
                while byte & 0x80 != 0 {
                    reader.read_exact(&mut first)?;
                    byte = first[0];
                    distance = ((distance + 1) << 7) | (byte & 0x7f) as u64;
                }
                let base_offset = offset
                    .checked_sub(distance)
                    .ok_or_else(|| GitError::Parse("pack delta points before the pack".into()))?;
                let (kind, base) = self.read(base_offset, depth + 1)?;
                Ok((kind, apply_delta(&base, &inflate(&mut reader)?)?))
            }
            7 => {
                let mut base = [0u8; 20];
                reader.read_exact(&mut base)?;
                let (kind, base) = self.read_object(&base, depth + 1)?;
                Ok((kind, apply_delta(&base, &inflate(&mut reader)?)?))
            }
            number => {
                let kind = Kind::from_type(number)
                    .ok_or_else(|| GitError::Parse(format!("pack object type {number}")))?;
                Ok((kind, inflate(&mut reader)?))
            }
        }
    }

    fn read_object(&self, oid: &Oid, depth: u8) -> Result<(Kind, Vec<u8>), GitError> {
        let offset = self
            .find(oid)
            .ok_or_else(|| GitError::Parse(format!("object {} not in pack", hex(oid))))?;
        self.read(offset, depth)
    }
}

fn inflate(reader: &mut impl Read) -> Result<Vec<u8>, GitError> {
    let mut out = Vec::new();
    ZlibDecoder::new(reader).read_to_end(&mut out)?;
    Ok(out)
}

fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, GitError> {
    let mut cursor = 0usize;
    let varint = |cursor: &mut usize| -> Result<u64, GitError> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = *delta
                .get(*cursor)
                .ok_or_else(|| GitError::Parse("truncated delta header".into()))?;
            *cursor += 1;
            value |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
    };
    let _base_size = varint(&mut cursor)?;
    let result_size = varint(&mut cursor)? as usize;
    let mut out = Vec::with_capacity(result_size);
    while cursor < delta.len() {
        let opcode = delta[cursor];
        cursor += 1;
        if opcode & 0x80 != 0 {
            let mut offset = 0usize;
            let mut size = 0usize;
            for bit in 0..4 {
                if opcode & (1 << bit) != 0 {
                    let byte = *delta
                        .get(cursor)
                        .ok_or_else(|| GitError::Parse("truncated delta copy".into()))?;
                    cursor += 1;
                    offset |= (byte as usize) << (bit * 8);
                }
            }
            for bit in 0..3 {
                if opcode & (1 << (4 + bit)) != 0 {
                    let byte = *delta
                        .get(cursor)
                        .ok_or_else(|| GitError::Parse("truncated delta copy".into()))?;
                    cursor += 1;
                    size |= (byte as usize) << (bit * 8);
                }
            }
            if size == 0 {
                size = 0x10000;
            }
            let slice = base
                .get(offset..offset + size)
                .ok_or_else(|| GitError::Parse("delta copy outside base".into()))?;
            out.extend_from_slice(slice);
        } else if opcode != 0 {
            let size = opcode as usize;
            let slice = delta
                .get(cursor..cursor + size)
                .ok_or_else(|| GitError::Parse("truncated delta insert".into()))?;
            cursor += size;
            out.extend_from_slice(slice);
        } else {
            return Err(GitError::Parse("delta opcode 0".into()));
        }
    }
    if out.len() != result_size {
        return Err(GitError::Parse("delta produced the wrong size".into()));
    }
    Ok(out)
}

/// The object database of one repository.
pub struct Odb {
    dir: PathBuf,
    packs: Vec<Pack>,
    cache: std::cell::RefCell<HashMap<Oid, (Kind, Vec<u8>)>>,
}

impl Odb {
    pub fn open(git_dir: &Path) -> Result<Odb, GitError> {
        let dir = git_dir.join("objects");
        let mut packs = Vec::new();
        if let Ok(entries) = fs::read_dir(dir.join("pack")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "idx") {
                    packs.push(Pack::open(&path)?);
                }
            }
        }
        Ok(Odb {
            dir,
            packs,
            cache: std::cell::RefCell::new(HashMap::new()),
        })
    }

    pub fn read(&self, oid: &Oid) -> Result<(Kind, Vec<u8>), GitError> {
        if let Some(hit) = self.cache.borrow().get(oid) {
            return Ok(hit.clone());
        }
        let found = self.read_uncached(oid)?;
        if self.cache.borrow().len() > 256 {
            self.cache.borrow_mut().clear();
        }
        self.cache.borrow_mut().insert(*oid, found.clone());
        Ok(found)
    }

    fn read_uncached(&self, oid: &Oid) -> Result<(Kind, Vec<u8>), GitError> {
        let name = hex(oid);
        let loose = self.dir.join(&name[..2]).join(&name[2..]);
        if loose.exists() {
            let packed = fs::read(&loose)?;
            let raw = inflate(&mut packed.as_slice())?;
            let mut parts = raw.splitn(2, |byte| *byte == 0);
            let header = parts.next().unwrap_or(&[]);
            let body = parts
                .next()
                .ok_or_else(|| GitError::Parse("loose object without a header".into()))?;
            let header = String::from_utf8_lossy(header);
            let kind = match header.split(' ').next().unwrap_or("") {
                "commit" => Kind::Commit,
                "tree" => Kind::Tree,
                "blob" => Kind::Blob,
                "tag" => Kind::Tag,
                other => return Err(GitError::Parse(format!("object kind {other}"))),
            };
            return Ok((kind, body.to_vec()));
        }
        for pack in &self.packs {
            if let Some(offset) = pack.find(oid) {
                return pack.read(offset, 0);
            }
        }
        Err(GitError::Parse(format!("object {name} not found")))
    }

    pub fn has(&self, oid: &Oid) -> bool {
        self.read(oid).is_ok()
    }

    /// Write `data` as a loose object and return its id.
    pub fn write(&self, kind: Kind, data: &[u8]) -> Result<Oid, GitError> {
        let mut raw = format!("{} {}\0", kind.name(), data.len()).into_bytes();
        raw.extend_from_slice(data);
        let oid = sha1(&raw);
        if self.has(&oid) {
            return Ok(oid);
        }
        let name = hex(&oid);
        let folder = self.dir.join(&name[..2]);
        fs::create_dir_all(&folder)?;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw)?;
        let compressed = encoder.finish()?;
        let target = folder.join(&name[2..]);
        let staging = folder.join(format!("tmp_obj_{}", &name[2..10]));
        fs::write(&staging, compressed)?;
        fs::rename(&staging, target)?;
        Ok(oid)
    }
}
