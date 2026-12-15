//! A chunked rope. Text is stored as a list of UTF-8 chunks that are always
//! split on line boundaries, so the total line count is the sum of per-chunk
//! line counts and line lookups never straddle a chunk.

use std::borrow::Cow;
use std::cmp;

const MAX_CHUNK: usize = 2048;
const MIN_CHUNK: usize = 512;

#[derive(Debug, Clone)]
struct Chunk {
    text: String,
    /// Byte offsets (relative to the chunk) where each line starts.
    starts: Vec<usize>,
}

impl Chunk {
    fn new(text: String) -> Self {
        let mut starts = Vec::with_capacity(8);
        starts.push(0);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Chunk { text, starts }
    }

    fn reindex(&mut self) {
        self.starts.clear();
        self.starts.push(0);
        for (i, b) in self.text.bytes().enumerate() {
            if b == b'\n' {
                self.starts.push(i + 1);
            }
        }
    }

    fn len(&self) -> usize {
        self.text.len()
    }

    fn lines(&self) -> usize {
        self.starts.len()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Rope {
    chunks: Vec<Chunk>,
    bytes: usize,
    lines: usize,
}

impl Rope {
    pub fn new(text: &str) -> Self {
        // `lines` counts newlines plus one, so chunk boundaries (always at a
        // newline) never double-count the empty line after a trailing newline.
        let mut rope = Rope {
            chunks: Vec::new(),
            bytes: 0,
            lines: 1,
        };
        if !text.is_empty() {
            for part in split_on_lines(text, MAX_CHUNK) {
                rope.push_chunk(part);
            }
        }
        rope
    }

    fn push_chunk(&mut self, text: String) {
        self.bytes += text.len();
        self.lines += text.bytes().filter(|&b| b == b'\n').count();
        self.chunks.push(Chunk::new(text));
    }

    pub fn len_bytes(&self) -> usize {
        self.bytes
    }

    pub fn len_lines(&self) -> usize {
        self.lines
    }

    pub fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// Find the chunk containing `offset` and the offset inside that chunk.
    /// An offset equal to the end of the rope maps to the last chunk's end.
    fn locate(&self, offset: usize) -> (usize, usize) {
        debug_assert!(!self.chunks.is_empty(), "locate on empty rope");
        let mut remaining = offset;
        for (idx, chunk) in self.chunks.iter().enumerate() {
            if remaining <= chunk.len() {
                return (idx, remaining);
            }
            remaining -= chunk.len();
        }
        let last = self.chunks.len() - 1;
        (last, self.chunks[last].len())
    }

    fn line_start_byte(&self, line: usize) -> usize {
        let mut base = 0usize;
        let mut byte = 0usize;
        for chunk in &self.chunks {
            let local = line.saturating_sub(base);
            if local < chunk.lines() {
                return byte + chunk.starts[local];
            }
            base += chunk.text.bytes().filter(|&b| b == b'\n').count();
            byte += chunk.len();
        }
        self.bytes
    }

    /// Byte offset of the start of `line` (clamped to the end of the rope).
    pub fn offset_of_line(&self, line: usize) -> usize {
        self.line_start_byte(line)
    }

    /// Line index containing `offset`.
    pub fn line_of_offset(&self, offset: usize) -> usize {
        if self.chunks.is_empty() {
            return 0;
        }
        let (idx, local) = self.locate(offset.min(self.bytes));
        let mut line = 0;
        for chunk in &self.chunks[..idx] {
            line += chunk.text.bytes().filter(|&b| b == b'\n').count();
        }
        let chunk = &self.chunks[idx];
        line + chunk
            .starts
            .partition_point(|&s| s <= local)
            .saturating_sub(1)
    }

    /// Text of `line` including its trailing newline, if any.
    pub fn line_with_newline(&self, line: usize) -> Cow<'_, str> {
        let start = self.line_start_byte(line);
        self.slice(start, self.line_start_byte(line + 1))
    }

    pub fn slice(&self, start: usize, end: usize) -> Cow<'_, str> {
        let end = cmp::min(end, self.bytes);
        let start = cmp::min(start, end);
        if start == end {
            return Cow::Borrowed("");
        }
        let (start_idx, start_local) = self.locate(start);
        let (end_idx, end_local) = self.locate(end);
        if start_idx == end_idx {
            return Cow::Borrowed(&self.chunks[start_idx].text[start_local..end_local]);
        }
        let mut out = String::with_capacity(end - start);
        out.push_str(&self.chunks[start_idx].text[start_local..]);
        for chunk in &self.chunks[start_idx + 1..end_idx] {
            out.push_str(&chunk.text);
        }
        out.push_str(&self.chunks[end_idx].text[..end_local]);
        Cow::Owned(out)
    }

    pub fn to_string_lossy(&self) -> String {
        let mut out = String::with_capacity(self.bytes);
        for chunk in &self.chunks {
            out.push_str(&chunk.text);
        }
        out
    }

    pub fn insert(&mut self, offset: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.chunks.is_empty() {
            for part in split_on_lines(text, MAX_CHUNK) {
                self.push_chunk(part);
            }
            return;
        }
        let offset = offset.min(self.bytes);
        let (idx, local) = self.locate(offset);
        {
            let chunk = &mut self.chunks[idx];
            chunk.text.insert_str(local, text);
            chunk.reindex();
            self.bytes += text.len();
            self.lines += text.bytes().filter(|&b| b == b'\n').count();
        }
        self.maybe_split(idx);
    }

    pub fn remove(&mut self, start: usize, end: usize) {
        let end = end.min(self.bytes);
        let start = start.min(end);
        if start == end {
            return;
        }
        let (start_idx, start_local) = self.locate(start);
        let (end_idx, end_local) = self.locate(end);
        let removed: String = self.slice(start, end).into_owned();
        self.bytes -= removed.len();
        self.lines -= removed.bytes().filter(|&b| b == b'\n').count();

        if start_idx == end_idx {
            self.chunks[start_idx]
                .text
                .replace_range(start_local..end_local, "");
            self.chunks[start_idx].reindex();
        } else {
            let tail = self.chunks[end_idx].text.split_off(end_local);
            self.chunks[start_idx].text.truncate(start_local);
            self.chunks[start_idx].text.push_str(&tail);
            self.chunks[start_idx].reindex();
            self.chunks.drain(start_idx + 1..=end_idx);
        }
        self.chunks.retain(|c| c.len() > 0);
        if self.chunks.is_empty() {
            self.chunks.push(Chunk::new(String::new()));
        }
        self.maybe_split(start_idx.min(self.chunks.len() - 1));
        if start_idx > 0 {
            self.maybe_merge(start_idx - 1);
        }
    }

    fn maybe_split(&mut self, idx: usize) {
        if idx >= self.chunks.len() || self.chunks[idx].len() <= MAX_CHUNK {
            return;
        }
        let text = self.chunks[idx].text.clone();
        let pieces = split_on_lines(&text, MAX_CHUNK);
        if pieces.len() <= 1 {
            return;
        }
        self.chunks.remove(idx);
        for (i, piece) in pieces.into_iter().enumerate() {
            self.chunks.insert(idx + i, Chunk::new(piece));
        }
    }

    fn maybe_merge(&mut self, idx: usize) {
        if idx + 1 >= self.chunks.len() {
            return;
        }
        if self.chunks[idx].len() + self.chunks[idx + 1].len() > MIN_CHUNK {
            return;
        }
        let next = self.chunks.remove(idx + 1);
        let chunk = &mut self.chunks[idx];
        chunk.text.push_str(&next.text);
        chunk.reindex();
    }

    #[cfg(test)]
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
}

/// Split `text` into pieces of at most `max` bytes, preferring newline boundaries.
fn split_on_lines(text: &str, max: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while rest.len() > max {
        let window = &rest[..max];
        let cut = window.rfind('\n').map(|i| i + 1).unwrap_or(max);
        let (head, tail) = rest.split_at(cut);
        pieces.push(head.to_string());
        rest = tail;
    }
    if !rest.is_empty() || pieces.is_empty() {
        pieces.push(rest.to_string());
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_rope_has_one_line() {
        let rope = Rope::new("");
        assert_eq!(rope.len_lines(), 1);
        assert_eq!(rope.len_bytes(), 0);
        assert_eq!(rope.line_with_newline(0), "");
    }

    #[test]
    fn counts_lines() {
        let rope = Rope::new("a\nb\nc");
        assert_eq!(rope.len_lines(), 3);
        assert_eq!(rope.line_with_newline(1), "b\n");
        assert_eq!(rope.line_with_newline(2), "c");
    }

    #[test]
    fn trailing_newline_creates_empty_line() {
        let rope = Rope::new("a\n");
        assert_eq!(rope.len_lines(), 2);
        assert_eq!(rope.line_with_newline(1), "");
    }

    #[test]
    fn insert_and_remove_roundtrip() {
        let mut rope = Rope::new("hello world");
        rope.insert(5, ",");
        assert_eq!(rope.to_string_lossy(), "hello, world");
        rope.remove(5, 6);
        assert_eq!(rope.to_string_lossy(), "hello world");
    }

    #[test]
    fn remove_across_chunks() {
        let big = "x".repeat(3000) + "\n" + &"y".repeat(3000) + "\n";
        let mut rope = Rope::new(&big);
        assert!(rope.chunk_count() > 1);
        rope.remove(2999, 3002);
        let mut expected = big.clone();
        expected.replace_range(2999..3002, "");
        assert_eq!(rope.to_string_lossy(), expected);
    }

    #[test]
    fn offset_and_line_mapping() {
        let rope = Rope::new("alpha\nbeta\ngamma");
        assert_eq!(rope.offset_of_line(0), 0);
        assert_eq!(rope.offset_of_line(1), 6);
        assert_eq!(rope.offset_of_line(2), 11);
        assert_eq!(rope.line_of_offset(0), 0);
        assert_eq!(rope.line_of_offset(6), 1);
        assert_eq!(rope.line_of_offset(11), 2);
        assert_eq!(rope.line_of_offset(rope.len_bytes()), 2);
    }

    #[test]
    fn many_small_inserts_stay_consistent() {
        let mut rope = Rope::new("");
        let mut model = String::new();
        for i in 0..500 {
            let text = format!("line {i}\n");
            rope.insert(rope.len_bytes(), &text);
            model.push_str(&text);
        }
        assert_eq!(rope.to_string_lossy(), model);
        assert_eq!(rope.len_lines(), 501);
        for (i, line) in model.lines().enumerate() {
            assert_eq!(rope.line_with_newline(i), format!("{line}\n"));
        }
    }

    #[test]
    fn splitting_prefers_newlines() {
        let pieces = split_on_lines(&("ab\n".repeat(2000)), 2048);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|p| p.len() <= 2048));
        assert!(pieces.iter().all(|p| p.ends_with('\n')));
    }
}
