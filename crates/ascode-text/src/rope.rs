//! A chunked rope with a logarithmic line index. Text is stored as a list of
//! UTF-8 chunks that are split on line boundaries when they grow, so a line
//! rarely straddles a chunk. Two Fenwick trees over the chunks turn
//! offset -> line and line -> offset into O(log n) lookups even for a
//! million-line file, and each chunk caches a hash per line for the gutter and
//! the minimap.

use std::borrow::Cow;
use std::cmp;

const MAX_CHUNK: usize = 2048;
const MIN_CHUNK: usize = 512;

/// FNV-1a, so a line hash is stable across runs and platforms.
fn hash_line(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A Fenwick tree over per-chunk metrics: prefix sums, and "which element
/// contains this prefix value", both in O(log n).
#[derive(Debug, Clone, Default)]
struct Fenwick {
    tree: Vec<usize>,
}

impl Fenwick {
    fn from_values(values: impl IntoIterator<Item = usize>) -> Self {
        let mut tree: Vec<usize> = values.into_iter().collect();
        for i in 1..=tree.len() {
            let parent = i + (i & i.wrapping_neg());
            if parent <= tree.len() {
                tree[parent - 1] += tree[i - 1];
            }
        }
        Fenwick { tree }
    }

    /// Append one element, keeping the tree valid.
    fn push(&mut self, value: usize) {
        let index = self.tree.len() + 1;
        let low = index & index.wrapping_neg();
        let sum = self.prefix(index - 1) - self.prefix(index - low) + value;
        self.tree.push(sum);
    }

    fn add(&mut self, index: usize, delta: isize) {
        let mut i = index + 1;
        while i <= self.tree.len() {
            self.tree[i - 1] = self.tree[i - 1].wrapping_add_signed(delta);
            i += i & i.wrapping_neg();
        }
    }

    /// Sum of the elements before `end`.
    fn prefix(&self, end: usize) -> usize {
        let mut sum = 0usize;
        let mut i = end.min(self.tree.len());
        while i > 0 {
            sum += self.tree[i - 1];
            i -= i & i.wrapping_neg();
        }
        sum
    }

    /// Largest index `i` with `prefix(i) <= value`, plus `value - prefix(i)`.
    ///
    /// With `value` inside element `i` this returns `(i, offset_into_i)`. Ties
    /// (elements of size zero) resolve to the later element, which is what the
    /// line index wants: a chunk that owns no line start still begins the line
    /// whose start the following chunk records.
    fn find(&self, value: usize) -> (usize, usize) {
        let mut index = 0usize;
        let mut rest = value;
        let mut bit = if self.tree.is_empty() {
            0
        } else {
            1usize << (usize::BITS - 1 - self.tree.len().leading_zeros())
        };
        while bit > 0 {
            let next = index + bit;
            if next <= self.tree.len() && self.tree[next - 1] <= rest {
                rest -= self.tree[next - 1];
                index = next;
            }
            bit >>= 1;
        }
        (index, rest)
    }
}

#[derive(Debug, Clone)]
struct Chunk {
    text: String,
    /// Byte offsets (relative to the chunk) where each line starts.
    starts: Vec<usize>,
    /// Hash of each line's content, without its terminator.
    hashes: Vec<u64>,
    /// False when the chunk begins in the middle of a line, which happens when
    /// a single line is longer than `MAX_CHUNK`.
    starts_at_line: bool,
}

impl Chunk {
    fn new(text: String, starts_at_line: bool) -> Self {
        let mut chunk = Chunk {
            text,
            starts: Vec::with_capacity(8),
            hashes: Vec::with_capacity(8),
            starts_at_line,
        };
        chunk.reindex();
        chunk
    }

    fn reindex(&mut self) {
        self.starts.clear();
        self.starts.push(0);
        for (i, b) in self.text.bytes().enumerate() {
            if b == b'\n' {
                self.starts.push(i + 1);
            }
        }
        self.hashes.clear();
        for (i, &start) in self.starts.iter().enumerate() {
            let end = self.starts.get(i + 1).copied().unwrap_or(self.text.len());
            let mut line = &self.text[start..end];
            if let Some(stripped) = line.strip_suffix('\n') {
                line = stripped;
            }
            if let Some(stripped) = line.strip_suffix('\r') {
                line = stripped;
            }
            self.hashes.push(hash_line(line.as_bytes()));
        }
    }

    fn len(&self) -> usize {
        self.text.len()
    }

    /// Line starts this chunk is responsible for. It keeps `starts[0]` only if
    /// it begins a line, and drops the trailing start that belongs to the next
    /// chunk when its text ends with a newline and another chunk follows.
    /// Ownership always sums to the document's line count.
    fn owned_lines(&self, last: bool) -> usize {
        self.starts.len()
            - usize::from(!last && self.text.ends_with('\n'))
            - usize::from(!self.starts_at_line)
    }

    fn first_owned(&self) -> usize {
        usize::from(!self.starts_at_line)
    }
}

#[derive(Debug, Clone)]
pub struct Rope {
    chunks: Vec<Chunk>,
    bytes: usize,
    lines: usize,
    byte_index: Fenwick,
    line_index: Fenwick,
}

impl Default for Rope {
    fn default() -> Self {
        Rope::new("")
    }
}

impl Rope {
    pub fn new(text: &str) -> Self {
        let mut rope = Rope {
            chunks: Vec::new(),
            bytes: 0,
            lines: 1,
            byte_index: Fenwick::default(),
            line_index: Fenwick::default(),
        };
        let mut starts_at_line = true;
        for part in split_on_lines(text, MAX_CHUNK) {
            starts_at_line = rope.push_chunk(part, starts_at_line);
        }
        rope
    }

    /// Append a chunk; returns whether the next chunk would start a line.
    fn push_chunk(&mut self, text: String, starts_at_line: bool) -> bool {
        let ends_line = text.ends_with('\n');
        self.bytes += text.len();
        self.lines += text.bytes().filter(|&b| b == b'\n').count();
        if let Some(previous) = self.chunks.last() {
            if previous.text.ends_with('\n') {
                // The previous chunk is no longer last, so the start it
                // recorded past its final newline now belongs to this chunk.
                self.line_index.add(self.chunks.len() - 1, -1);
            }
        }
        self.chunks.push(Chunk::new(text, starts_at_line));
        let index = self.chunks.len() - 1;
        let chunk = &self.chunks[index];
        self.byte_index.push(chunk.len());
        self.line_index.push(chunk.owned_lines(true));
        ends_line
    }

    fn rebuild_index(&mut self) {
        let last = self.chunks.len().saturating_sub(1);
        self.byte_index = Fenwick::from_values(self.chunks.iter().map(|c| c.len()));
        self.line_index = Fenwick::from_values(
            self.chunks
                .iter()
                .enumerate()
                .map(|(i, c)| c.owned_lines(i == last)),
        );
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
        if self.chunks.is_empty() {
            return (0, 0);
        }
        let offset = offset.min(self.bytes);
        let (index, local) = self.byte_index.find(offset);
        if index >= self.chunks.len() {
            let last = self.chunks.len() - 1;
            return (last, self.chunks[last].len());
        }
        (index, local)
    }

    /// Byte offset of the start of `line` (clamped to the end of the rope).
    pub fn offset_of_line(&self, line: usize) -> usize {
        self.line_start_byte(line)
    }

    fn line_start_byte(&self, line: usize) -> usize {
        if self.chunks.is_empty() {
            return 0;
        }
        if line >= self.lines {
            return self.bytes;
        }
        let (mut index, rest) = self.line_index.find(line);
        if index >= self.chunks.len() {
            index = self.chunks.len() - 1;
        }
        let chunk = &self.chunks[index];
        let local = (chunk.first_owned() + rest).min(chunk.starts.len() - 1);
        self.byte_index.prefix(index) + chunk.starts[local]
    }

    /// Line index containing `offset`.
    pub fn line_of_offset(&self, offset: usize) -> usize {
        if self.chunks.is_empty() {
            return 0;
        }
        let (index, local) = self.locate(offset.min(self.bytes));
        let chunk = &self.chunks[index];
        let raw = chunk
            .starts
            .partition_point(|&s| s <= local)
            .saturating_sub(1);
        let before = self.line_index.prefix(index);
        if chunk.starts_at_line {
            before + raw
        } else if raw == 0 {
            // The chunk begins mid-line, so this offset is still part of the
            // line that started in an earlier chunk.
            before.saturating_sub(1)
        } else {
            before + raw - 1
        }
    }

    /// Hash of `line` without its terminator, or 0 when out of range.
    pub fn line_hash(&self, line: usize) -> u64 {
        if self.chunks.is_empty() || line >= self.lines {
            return 0;
        }
        let (mut index, rest) = self.line_index.find(line);
        if index >= self.chunks.len() {
            index = self.chunks.len() - 1;
        }
        let chunk = &self.chunks[index];
        let local = (chunk.first_owned() + rest).min(chunk.hashes.len() - 1);
        chunk.hashes[local]
    }

    /// Hash of every line in the document, in order. O(lines).
    pub fn line_hashes(&self) -> Vec<u64> {
        let mut out = Vec::with_capacity(self.lines);
        for (index, chunk) in self.chunks.iter().enumerate() {
            let last = index + 1 == self.chunks.len();
            let start = chunk.first_owned();
            let end = if last {
                chunk.hashes.len()
            } else {
                chunk.hashes.len() - 1
            };
            out.extend_from_slice(&chunk.hashes[start..end.max(start)]);
        }
        out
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
            let mut starts_at_line = true;
            for part in split_on_lines(text, MAX_CHUNK) {
                starts_at_line = self.push_chunk(part, starts_at_line);
            }
            return;
        }
        let offset = offset.min(self.bytes);
        let (idx, local) = self.locate(offset);
        let newlines = text.bytes().filter(|&b| b == b'\n').count();
        let chunk = &mut self.chunks[idx];
        chunk.text.insert_str(local, text);
        chunk.reindex();
        self.bytes += text.len();
        self.lines += newlines;
        self.byte_index.add(idx, text.len() as isize);
        self.line_index.add(idx, newlines as isize);
        self.maybe_split(idx);
    }

    pub fn remove(&mut self, start: usize, end: usize) {
        let end = end.min(self.bytes);
        let start = start.min(end);
        if start == end {
            return;
        }
        let before = self.chunks.len();
        let (start_idx, start_local) = self.locate(start);
        let (end_idx, end_local) = self.locate(end);
        let removed: String = self.slice(start, end).into_owned();
        let removed_newlines = removed.bytes().filter(|&b| b == b'\n').count();
        self.bytes -= removed.len();
        self.lines -= removed_newlines;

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
            self.chunks.push(Chunk::new(String::new(), true));
            self.lines = 1;
        }
        if self.chunks.len() != before {
            self.rebuild_index();
        } else {
            self.byte_index.add(start_idx, -(removed.len() as isize));
            self.line_index.add(start_idx, -(removed_newlines as isize));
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
        let mut at_line = self.chunks[idx].starts_at_line;
        self.chunks.remove(idx);
        for (i, piece) in pieces.into_iter().enumerate() {
            let chunk = Chunk::new(piece, at_line);
            at_line = chunk.text.ends_with('\n');
            self.chunks.insert(idx + i, chunk);
        }
        self.rebuild_index();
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
        self.rebuild_index();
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

    /// Every conversion must agree with a naive scan, including after edits
    /// that split and merge chunks.
    #[test]
    fn index_matches_naive_scan_across_chunk_boundaries() {
        let mut rope = Rope::new("");
        let mut model = String::new();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound.max(1) as u64) as usize
        };
        for _ in 0..400 {
            let at = next(model.len() + 1);
            let len = next(80);
            let text: String = (0..len)
                .map(|_| if next(4) == 0 { '\n' } else { 'a' })
                .collect();
            rope.insert(at, &text);
            model.insert_str(at, &text);
        }
        for _ in 0..200 {
            if model.is_empty() {
                break;
            }
            let start = next(model.len());
            let end = (start + next(120)).min(model.len());
            rope.remove(start, end);
            model.replace_range(start..end, "");
        }
        assert_eq!(rope.to_string_lossy(), model);

        let mut starts = vec![0usize];
        for (i, b) in model.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        assert_eq!(rope.len_lines(), starts.len());
        for (line, &start) in starts.iter().enumerate() {
            assert_eq!(rope.offset_of_line(line), start, "line {line}");
        }
        for offset in (0..=model.len()).step_by(7) {
            let line = starts.partition_point(|&s| s <= offset).saturating_sub(1);
            assert_eq!(rope.line_of_offset(offset), line, "offset {offset}");
        }
    }

    #[test]
    fn line_hashes_follow_the_edited_line() {
        let mut rope = Rope::new("alpha\nbeta\ngamma\n");
        let before = rope.line_hashes();
        assert_eq!(before.len(), 4);
        assert_eq!(rope.line_hash(1), before[1]);
        assert_ne!(before[0], before[1]);
        rope.insert(6, "X");
        let after = rope.line_hashes();
        assert_eq!(after.len(), 4);
        assert_eq!(after[0], before[0]);
        assert_ne!(after[1], before[1]);
        assert_eq!(after[2], before[2]);
        // A line's hash ignores its terminator, so CRLF and LF agree.
        assert_eq!(
            Rope::new("abc\n").line_hash(0),
            Rope::new("abc\r\n").line_hash(0)
        );
    }

    #[test]
    fn long_single_line_spans_chunks() {
        let mut rope = Rope::new(&"x".repeat(9000));
        assert!(rope.chunk_count() > 1);
        assert_eq!(rope.len_lines(), 1);
        assert_eq!(rope.offset_of_line(0), 0);
        assert_eq!(rope.line_of_offset(8999), 0);
        rope.insert(4500, "\n");
        assert_eq!(rope.len_lines(), 2);
        assert_eq!(rope.offset_of_line(1), 4501);
        assert_eq!(rope.line_of_offset(4501), 1);
        assert_eq!(rope.line_of_offset(4500), 0);
        assert_eq!(rope.line_with_newline(0).len(), 4501);
    }

    #[test]
    fn large_document_lookups_stay_logarithmic() {
        let text = "line\n".repeat(200_000);
        let rope = Rope::new(&text);
        assert_eq!(rope.len_lines(), 200_001);
        let start = std::time::Instant::now();
        let mut checksum = 0usize;
        for line in (0..rope.len_lines()).step_by(97) {
            checksum += rope.offset_of_line(line);
        }
        for offset in (0..rope.len_bytes()).step_by(1013) {
            checksum += rope.line_of_offset(offset);
        }
        let elapsed = start.elapsed();
        assert!(checksum > 0);
        // A linear scan over 200k lines per lookup would take minutes; keep a
        // generous ceiling so this measures the index, not the machine.
        assert!(elapsed.as_millis() < 400, "lookups took {elapsed:?}");
    }
}
