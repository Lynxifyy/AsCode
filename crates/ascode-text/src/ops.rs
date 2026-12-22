//! Editing operations shared by the desktop and Android front ends: line
//! moves, duplication, comment toggling, indentation and multi-cursor typing.

use crate::buffer::TextBuffer;
use crate::edit::{AppliedEdit, TextEdit};
use crate::selection::{CursorSet, Selection};
use crate::{Position, Range};

/// First and last line touched by the cursors. A selection that ends at
/// column 0 does not include its final line, matching editor convention.
pub fn selected_lines(cursors: &CursorSet) -> (u32, u32) {
    let mut start = u32::MAX;
    let mut end = 0;
    for selection in cursors.items() {
        let s = selection.start().line;
        let mut e = selection.end().line;
        if !selection.is_empty() && selection.end().character == 0 && e > s {
            e -= 1;
        }
        start = start.min(s);
        end = end.max(e);
    }
    if start == u32::MAX {
        (0, 0)
    } else {
        (start, end)
    }
}

fn block_bounds(buf: &TextBuffer, first: u32, last: u32) -> (usize, usize) {
    let start = buf.offset_of_line(first);
    let end = if last + 1 < buf.line_count() {
        buf.offset_of_line(last + 1)
    } else {
        buf.len_bytes()
    };
    (start, end)
}

fn shift_lines(cursors: &CursorSet, delta: i64) -> CursorSet {
    let mut items = Vec::with_capacity(cursors.len());
    for selection in cursors.items() {
        let shift = |p: Position| Position::new((p.line as i64 + delta).max(0) as u32, p.character);
        items.push(Selection::new(
            shift(selection.anchor),
            shift(selection.active),
        ));
    }
    CursorSet::new(items, cursors.primary_index())
}

/// Move the block of selected lines up by one line.
pub fn move_lines_up(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    if first == 0 {
        return cursors.clone();
    }
    let (block_start, block_end) = block_bounds(buf, first, last);
    let prev_start = buf.offset_of_line(first - 1);
    let prev = buf.slice(prev_start, block_start);
    let block = buf.slice(block_start, block_end);
    let text = format!("{block}{prev}");
    buf.replace_bytes(prev_start, block_end, &text);
    shift_lines(cursors, -1)
}

/// Move the block of selected lines down by one line.
pub fn move_lines_down(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    if last + 1 >= buf.line_count() {
        return cursors.clone();
    }
    let (block_start, block_end) = block_bounds(buf, first, last);
    let next_end = if last + 2 < buf.line_count() {
        buf.offset_of_line(last + 2)
    } else {
        buf.len_bytes()
    };
    let block = buf.slice(block_start, block_end);
    let next = buf.slice(block_end, next_end);
    let text = format!("{next}{block}");
    buf.replace_bytes(block_start, next_end, &text);
    shift_lines(cursors, 1)
}

/// Duplicate the selected lines below the block.
pub fn duplicate_lines(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let (start, end) = block_bounds(buf, first, last);
    let mut block = buf.slice(start, end);
    if !block.ends_with('\n') {
        block.push('\n');
    }
    buf.insert_bytes(end, &block);
    cursors.clone()
}

/// Delete every line touched by the cursors.
pub fn delete_lines(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let (start, end) = block_bounds(buf, first, last);
    buf.replace_bytes(start, end, "");
    let line = first.min(buf.line_count().saturating_sub(1));
    CursorSet::single(Selection::cursor(Position::new(line, 0)))
}

/// Indent (`delta = 1`) or outdent (`delta = -1`) each selected line.
pub fn indent_lines(
    buf: &mut TextBuffer,
    cursors: &CursorSet,
    unit: &str,
    delta: i32,
) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let mut edits = Vec::new();
    for line in first..=last {
        let content = buf.line(line);
        if delta > 0 {
            edits.push(TextEdit::insert(Position::new(line, 0), unit));
        } else {
            let strip = if content.starts_with(unit) {
                unit.len()
            } else {
                content
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .count()
                    .min(unit.len())
            };
            if strip > 0 {
                edits.push(TextEdit::delete(Range::new(
                    Position::new(line, 0),
                    Position::new(line, strip as u32),
                )));
            }
        }
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let _ = buf.apply_edits(edits);
    cursors.clone()
}

/// Comment or uncomment the selected lines with `token` (for example `//`).
pub fn toggle_comment(buf: &mut TextBuffer, cursors: &CursorSet, token: &str) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let lines: Vec<String> = (first..=last).map(|l| buf.line(l).to_string()).collect();
    let non_empty: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    let all_commented =
        !non_empty.is_empty() && non_empty.iter().all(|l| l.trim_start().starts_with(token));

    let mut edits = Vec::new();
    if all_commented {
        for (i, line) in lines.iter().enumerate() {
            let indent = line.len() - line.trim_start().len();
            let start = indent + token.len();
            let mut end = start;
            if line.as_bytes().get(end) == Some(&b' ') {
                end += 1;
            }
            edits.push(TextEdit::delete(Range::new(
                Position::new(first + i as u32, indent as u32),
                Position::new(first + i as u32, end as u32),
            )));
        }
    } else {
        let indent = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start().len())
            .min()
            .unwrap_or(0);
        for (i, line) in lines.iter().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            edits.push(TextEdit::insert(
                Position::new(first + i as u32, indent as u32),
                format!("{token} "),
            ));
        }
    }
    let _ = buf.apply_edits(edits);
    cursors.clone()
}

/// Replace every cursor/selection with `text`, returning the new cursors.
/// Add a cursor on the line `delta` away from each existing one, keeping the
/// column where the line is long enough. Used by Ctrl+Alt+Up/Down.
pub fn add_cursor(buf: &TextBuffer, cursors: &CursorSet, delta: i32) -> CursorSet {
    let mut set = cursors.clone();
    for selection in cursors.items() {
        let line = selection.active.line as i32 + delta;
        if line < 0 || line as u32 >= buf.line_count() {
            continue;
        }
        let line = line as u32;
        let character = selection.active.character.min(buf.line_len_utf16(line));
        let position = Position::new(line, character);
        if set
            .items()
            .iter()
            .all(|existing| existing.active != position)
        {
            set.add(Selection::cursor(position));
        }
    }
    set
}

/// A cursor at the end of every line a selection touches, the keyboard form of
/// a column selection. Existing cursors are kept.
pub fn line_end_cursors(buf: &TextBuffer, cursors: &CursorSet) -> CursorSet {
    let mut positions: Vec<Position> = Vec::new();
    for selection in cursors.items() {
        let first = selection.start().line;
        let mut last = selection.end().line;
        if !selection.is_empty() && selection.end().character == 0 && last > first {
            last -= 1;
        }
        for line in first..=last {
            let position = Position::new(line, buf.line_len_utf16(line));
            if !positions.contains(&position) {
                positions.push(position);
            }
        }
    }
    if positions.is_empty() {
        return cursors.clone();
    }
    let primary = positions.len() - 1;
    CursorSet::new(
        positions.into_iter().map(Selection::cursor).collect(),
        primary,
    )
}

pub fn insert_at_cursors(buf: &mut TextBuffer, cursors: &CursorSet, text: &str) -> CursorSet {
    let edits: Vec<TextEdit> = cursors
        .items()
        .iter()
        .map(|s| TextEdit::replace(Range::new(s.start(), s.end()), text))
        .collect();
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    let items = applied
        .iter()
        .map(|edit| {
            let end = buf.position_at(edit.end());
            Selection::cursor(end)
        })
        .collect();
    CursorSet::new(
        items,
        cursors.primary_index().min(applied.len().saturating_sub(1)),
    )
}

/// Backspace at every cursor: delete the selection, or the character before it.
pub fn backspace_at_cursors(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let mut edits = Vec::with_capacity(cursors.len());
    for selection in cursors.items() {
        if !selection.is_empty() {
            edits.push(TextEdit::delete(Range::new(
                selection.start(),
                selection.end(),
            )));
        } else if selection.active.character > 0 {
            let line = buf.line(selection.active.line);
            let byte = crate::utf16_col_to_byte(&line, selection.active.character);
            let prev = line[..byte]
                .chars()
                .next_back()
                .map(|c| c.len_utf8())
                .unwrap_or(0);
            let prev_col = crate::utf16_len(&line[..byte - prev]);
            edits.push(TextEdit::delete(Range::new(
                Position::new(selection.active.line, prev_col),
                selection.active,
            )));
        } else if selection.active.line > 0 {
            let line = selection.active.line;
            edits.push(TextEdit::delete(Range::new(
                Position::new(line - 1, buf.line_len_utf16(line - 1)),
                Position::new(line, 0),
            )));
        }
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    let items = carets_after(buf, &applied);
    CursorSet::new(items, 0)
}

/// Where each edit leaves its caret in the text as it stands now. The applied
/// edits carry offsets from before the batch, so every earlier edit shifts the
/// ones after it.
fn carets_after(buf: &TextBuffer, applied: &[AppliedEdit]) -> Vec<Selection> {
    let mut delta: i64 = 0;
    applied
        .iter()
        .map(|edit| {
            let at = (edit.start as i64 + delta).max(0) as usize;
            delta += edit.inserted.len() as i64 - edit.removed.len() as i64;
            Selection::cursor(buf.position_at(at))
        })
        .collect()
}

/// Delete forward at every cursor: delete the selection, or the character
/// after it, joining the next line when the caret ends a line.
pub fn delete_forward_at_cursors(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let mut edits = Vec::with_capacity(cursors.len());
    for selection in cursors.items() {
        if !selection.is_empty() {
            edits.push(TextEdit::delete(Range::new(
                selection.start(),
                selection.end(),
            )));
            continue;
        }
        let line = selection.active.line;
        let text = buf.line(line);
        let byte = crate::utf16_col_to_byte(&text, selection.active.character);
        match text[byte..].chars().next() {
            Some(next) => {
                let column = crate::utf16_len(&text[..byte + next.len_utf8()]);
                edits.push(TextEdit::delete(Range::new(
                    selection.active,
                    Position::new(line, column),
                )));
            }
            None if line + 1 < buf.line_count() => {
                edits.push(TextEdit::delete(Range::new(
                    Position::new(line, buf.line_len_utf16(line)),
                    Position::new(line + 1, 0),
                )));
            }
            None => {}
        }
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    let items = carets_after(buf, &applied);
    CursorSet::new(items, 0)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where Ctrl+Backspace stops: past the run of whitespace, then past one run
/// of the same class (word characters or punctuation), as VS Code does.
fn walk_back(chars: &[char], mut at: usize) -> usize {
    while at > 0 && chars[at - 1].is_whitespace() {
        at -= 1;
    }
    if at > 0 {
        let word = is_word_char(chars[at - 1]);
        while at > 0 && !chars[at - 1].is_whitespace() && is_word_char(chars[at - 1]) == word {
            at -= 1;
        }
    }
    at
}

/// The forward mirror of `walk_back`, for Ctrl+Delete.
fn walk_forward(chars: &[char], mut at: usize) -> usize {
    while at < chars.len() && chars[at].is_whitespace() {
        at += 1;
    }
    if at < chars.len() {
        let word = is_word_char(chars[at]);
        while at < chars.len() && !chars[at].is_whitespace() && is_word_char(chars[at]) == word {
            at += 1;
        }
    }
    at
}

/// Delete a word at every cursor: the selection, or one word beside the caret,
/// joining the next line when there is no word left to take.
pub fn delete_word_at_cursors(
    buf: &mut TextBuffer,
    cursors: &CursorSet,
    forward: bool,
) -> CursorSet {
    let mut edits = Vec::with_capacity(cursors.len());
    for selection in cursors.items() {
        if !selection.is_empty() {
            edits.push(TextEdit::delete(Range::new(
                selection.start(),
                selection.end(),
            )));
            continue;
        }
        let line = selection.active.line;
        let text = buf.line(line);
        let chars: Vec<char> = text.chars().collect();
        let byte = crate::utf16_col_to_byte(&text, selection.active.character);
        let col = text[..byte].chars().count();
        if forward {
            let at = walk_forward(&chars, col);
            if at > col {
                let column = crate::utf16_len(&chars[..at].iter().collect::<String>());
                edits.push(TextEdit::delete(Range::new(
                    selection.active,
                    Position::new(line, column),
                )));
            } else if line + 1 < buf.line_count() {
                edits.push(TextEdit::delete(Range::new(
                    Position::new(line, buf.line_len_utf16(line)),
                    Position::new(line + 1, 0),
                )));
            }
        } else {
            let at = walk_back(&chars, col);
            if at < col {
                let column = crate::utf16_len(&chars[..at].iter().collect::<String>());
                edits.push(TextEdit::delete(Range::new(
                    Position::new(line, column),
                    selection.active,
                )));
            } else if line > 0 {
                edits.push(TextEdit::delete(Range::new(
                    Position::new(line - 1, buf.line_len_utf16(line - 1)),
                    Position::new(line, 0),
                )));
            }
        }
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    let items = carets_after(buf, &applied);
    CursorSet::new(items, 0)
}

/// Text case applied by [`transform_case`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

fn clamp_position(buf: &TextBuffer, pos: Position) -> Position {
    let line = pos.line.min(buf.line_count().saturating_sub(1));
    Position::new(line, pos.character.min(buf.line_len_utf16(line)))
}

fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word_start = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if word_start {
                out.extend(ch.to_uppercase());
                word_start = false;
            } else {
                out.extend(ch.to_lowercase());
            }
        } else {
            out.push(ch);
            word_start = true;
        }
    }
    out
}

/// Copy the selected lines above themselves.
pub fn duplicate_lines_up(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let (start, end) = block_bounds(buf, first, last);
    let block = buf.slice(start, end);
    let copy = if block.ends_with('\n') {
        block
    } else {
        format!("{block}\n")
    };
    buf.insert_bytes(start, &copy);
    shift_lines(cursors, (last - first + 1) as i64)
}

/// Change the case of every selection, or of the word under a bare caret.
pub fn transform_case(buf: &mut TextBuffer, cursors: &CursorSet, case: Case) -> CursorSet {
    let mut edits = Vec::new();
    for selection in cursors.items() {
        let range = if selection.is_empty() {
            buf.word_range(selection.active)
        } else {
            Range::new(selection.start(), selection.end())
        };
        if range.is_empty() {
            continue;
        }
        let text = buf.slice(buf.offset_at(range.start), buf.offset_at(range.end));
        let changed = match case {
            Case::Upper => text.to_uppercase(),
            Case::Lower => text.to_lowercase(),
            Case::Title => title_case(&text),
        };
        if changed != text {
            edits.push(TextEdit::replace(range, changed));
        }
    }
    if edits.is_empty() || buf.apply_edits(edits).is_err() {
        return cursors.clone();
    }
    let items = cursors
        .items()
        .iter()
        .map(|s| Selection::new(clamp_position(buf, s.anchor), clamp_position(buf, s.active)))
        .collect();
    CursorSet::new(items, cursors.primary_index())
}

/// Sort the selected lines in place.
pub fn sort_lines(buf: &mut TextBuffer, cursors: &CursorSet, descending: bool) -> CursorSet {
    let (first, last) = selected_lines(cursors);
    let (start, end) = block_bounds(buf, first, last);
    let block = buf.slice(start, end);
    let trailing = block.ends_with('\n');
    let body = block.strip_suffix('\n').unwrap_or(&block);
    if !body.contains('\n') {
        return cursors.clone();
    }
    let mut lines: Vec<&str> = body.split('\n').collect();
    lines.sort_by(|a, b| if descending { b.cmp(a) } else { a.cmp(b) });
    let mut sorted = lines.join("\n");
    if trailing {
        sorted.push('\n');
    }
    if sorted == block {
        return cursors.clone();
    }
    buf.replace_bytes(start, end, &sorted);
    CursorSet::single(Selection::cursor(Position::new(first, 0)))
}

/// Join the selected lines into one, trimming the indentation between them.
pub fn join_lines(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let (first, mut last) = selected_lines(cursors);
    if last == first && first + 1 < buf.line_count() {
        last = first + 1;
    }
    if last == first {
        return cursors.clone();
    }
    let (start, end) = block_bounds(buf, first, last);
    let block = buf.slice(start, end);
    let trailing = block.ends_with('\n');
    let body = block.strip_suffix('\n').unwrap_or(&block);
    let mut joined = String::new();
    for (i, line) in body.split('\n').enumerate() {
        if i == 0 {
            joined.push_str(line.trim_end());
        } else if !line.trim().is_empty() {
            if !joined.is_empty() && !joined.ends_with(' ') {
                joined.push(' ');
            }
            joined.push_str(line.trim());
        }
    }
    let content = joined.len();
    if trailing {
        joined.push('\n');
    }
    buf.replace_bytes(start, end, &joined);
    let caret = buf.position_at(start + content);
    CursorSet::single(Selection::cursor(caret))
}

/// Strip trailing spaces and tabs from every line. Returns whether it changed.
pub fn trim_trailing_whitespace(buf: &mut TextBuffer) -> bool {
    let text = buf.text();
    let mut edits = Vec::new();
    for (number, line) in text.split('\n').enumerate() {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if trimmed.len() == line.len() {
            continue;
        }
        let keep = crate::utf16_len(trimmed);
        edits.push(TextEdit::delete(Range::new(
            Position::new(number as u32, keep),
            Position::new(number as u32, crate::utf16_len(line)),
        )));
    }
    if edits.is_empty() {
        return false;
    }
    buf.apply_edits(edits).is_ok()
}

/// Delete from the caret to the start (`forward = false`) or the end of its
/// line, joining lines when the caret already sits on the edge.
pub fn delete_to_line_edge(buf: &mut TextBuffer, cursors: &CursorSet, forward: bool) -> CursorSet {
    let mut edits = Vec::new();
    for selection in cursors.items() {
        if !selection.is_empty() {
            edits.push(TextEdit::delete(Range::new(
                selection.start(),
                selection.end(),
            )));
            continue;
        }
        let caret = selection.active;
        if forward {
            let end = buf.line_len_utf16(caret.line);
            if caret.character < end {
                edits.push(TextEdit::delete(Range::new(
                    caret,
                    Position::new(caret.line, end),
                )));
            } else if caret.line + 1 < buf.line_count() {
                edits.push(TextEdit::delete(Range::new(
                    caret,
                    Position::new(caret.line + 1, 0),
                )));
            }
        } else if caret.character > 0 {
            edits.push(TextEdit::delete(Range::new(
                Position::new(caret.line, 0),
                caret,
            )));
        } else if caret.line > 0 {
            let previous = caret.line - 1;
            edits.push(TextEdit::delete(Range::new(
                Position::new(previous, buf.line_len_utf16(previous)),
                caret,
            )));
        }
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    CursorSet::new(carets_after(buf, &applied), 0)
}

/// Swap the two characters around each caret, then step past them.
pub fn transpose_letters(buf: &mut TextBuffer, cursors: &CursorSet) -> CursorSet {
    let mut edits = Vec::new();
    for selection in cursors.items() {
        let line = selection.active.line;
        let text = buf.line(line).to_string();
        let chars: Vec<char> = text.chars().collect();
        if chars.len() < 2 {
            continue;
        }
        let byte = crate::utf16_col_to_byte(&text, selection.active.character);
        let column = text[..byte].chars().count();
        if column == 0 {
            continue;
        }
        let right = column.min(chars.len() - 1);
        let left = right - 1;
        let start = crate::utf16_len(&chars[..left].iter().collect::<String>());
        let end = crate::utf16_len(&chars[..=right].iter().collect::<String>());
        edits.push(TextEdit::replace(
            Range::new(Position::new(line, start), Position::new(line, end)),
            format!("{}{}", chars[right], chars[left]),
        ));
    }
    if edits.is_empty() {
        return cursors.clone();
    }
    let Ok(applied) = buf.apply_edits(edits) else {
        return cursors.clone();
    };
    let mut delta: i64 = 0;
    let items = applied
        .iter()
        .map(|edit| {
            let at = (edit.start as i64 + delta + edit.inserted.len() as i64).max(0) as usize;
            delta += edit.inserted.len() as i64 - edit.removed.len() as i64;
            Selection::cursor(buf.position_at(at))
        })
        .collect();
    CursorSet::new(items, 0)
}

/// Put a caret at the end of every line covered by a selection.
pub fn cursors_at_line_ends(buf: &TextBuffer, cursors: &CursorSet) -> CursorSet {
    let mut items = Vec::new();
    for selection in cursors.items() {
        if selection.is_empty() {
            items.push(*selection);
            continue;
        }
        let first = selection.start().line;
        let mut last = selection.end().line;
        if selection.end().character == 0 && last > first {
            last -= 1;
        }
        for line in first..=last {
            items.push(Selection::cursor(Position::new(
                line,
                buf.line_len_utf16(line),
            )));
        }
    }
    CursorSet::new(items, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(line: u32, ch: u32) -> CursorSet {
        CursorSet::single(Selection::cursor(Position::new(line, ch)))
    }

    #[test]
    fn line_end_cursors_follow_a_multi_line_selection() {
        let buf = TextBuffer::new("one\ntwo\nthree");
        let at = |set: &CursorSet, line: u32, character: u32| {
            set.items()
                .iter()
                .any(|selection| selection.active == Position::new(line, character))
        };
        let selection = Selection::new(Position::new(0, 0), Position::new(1, 2));
        let set = line_end_cursors(&buf, &CursorSet::single(selection));
        assert!(at(&set, 0, 3));
        assert!(at(&set, 1, 3));
        assert!(!at(&set, 2, 5), "lines outside the selection stay alone");
        // A selection that ends at column zero does not add the next line.
        let selection = Selection::new(Position::new(0, 0), Position::new(1, 0));
        let set = line_end_cursors(&buf, &CursorSet::single(selection));
        assert_eq!(set.len(), 1);
        assert!(at(&set, 0, 3));
    }

    #[test]
    fn add_cursor_keeps_the_column_and_clamps_to_short_lines() {
        let buf = TextBuffer::new("long line\nab\nc");
        let at = |set: &CursorSet, line: u32, character: u32| {
            set.items()
                .iter()
                .any(|selection| selection.active == Position::new(line, character))
        };
        let set = add_cursor(&buf, &cursor(0, 8), 1);
        assert_eq!(set.len(), 2);
        assert!(at(&set, 1, 2), "short line clamps the column");
        let set = add_cursor(&buf, &set, 1);
        assert_eq!(set.len(), 3);
        assert!(at(&set, 2, 1));
        let set = add_cursor(&buf, &set, 1);
        assert_eq!(set.len(), 3, "no cursor past the last line");
    }

    #[test]
    fn add_cursor_above_stops_at_the_first_line() {
        let buf = TextBuffer::new("a\nb");
        let set = add_cursor(&buf, &cursor(0, 0), -1);
        assert_eq!(set.len(), 1);
        let set = add_cursor(&buf, &cursor(1, 0), -1);
        assert_eq!(set.len(), 2);
        assert!(set
            .items()
            .iter()
            .any(|selection| selection.active == Position::new(0, 0)));
    }

    #[test]
    fn multi_cursor_insert_undoes_cleanly() {
        let mut buf = TextBuffer::new("aa\nbb");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 2)),
                Selection::cursor(Position::new(1, 2)),
            ],
            1,
        );
        buf.set_cursors(cursors.clone());
        insert_at_cursors(&mut buf, &cursors, "xy");
        assert_eq!(buf.text(), "aaxy\nbbxy");
        buf.undo().unwrap();
        assert_eq!(buf.text(), "aa\nbb");
        buf.redo().unwrap();
        assert_eq!(buf.text(), "aaxy\nbbxy");
    }

    #[test]
    fn move_line_up_swaps_with_previous() {
        let mut buf = TextBuffer::new("a\nb\nc");
        let cursors = move_lines_up(&mut buf, &cursor(1, 0));
        assert_eq!(buf.text(), "b\na\nc");
        assert_eq!(cursors.primary().active.line, 0);
    }

    #[test]
    fn move_line_up_at_top_is_noop() {
        let mut buf = TextBuffer::new("a\nb");
        move_lines_up(&mut buf, &cursor(0, 0));
        assert_eq!(buf.text(), "a\nb");
    }

    #[test]
    fn move_line_down_swaps_with_next() {
        let mut buf = TextBuffer::new("a\nb\nc");
        let cursors = move_lines_down(&mut buf, &cursor(0, 0));
        assert_eq!(buf.text(), "b\na\nc");
        assert_eq!(cursors.primary().active.line, 1);
    }

    #[test]
    fn duplicate_line_inserts_copy_below() {
        let mut buf = TextBuffer::new("a\nb");
        duplicate_lines(&mut buf, &cursor(0, 0));
        assert_eq!(buf.text(), "a\na\nb");
    }

    #[test]
    fn delete_lines_removes_block() {
        let mut buf = TextBuffer::new("a\nb\nc");
        let cursors = delete_lines(&mut buf, &cursor(1, 0));
        assert_eq!(buf.text(), "a\nc");
        assert_eq!(cursors.primary().active, Position::new(1, 0));
    }

    #[test]
    fn toggle_comment_adds_then_removes() {
        let mut buf = TextBuffer::new("fn main() {\n    body();\n}");
        let all = CursorSet::single(Selection::new(Position::new(0, 0), Position::new(2, 1)));
        toggle_comment(&mut buf, &all, "//");
        assert_eq!(buf.text(), "// fn main() {\n//     body();\n// }");
        toggle_comment(&mut buf, &all, "//");
        assert_eq!(buf.text(), "fn main() {\n    body();\n}");
    }

    #[test]
    fn indent_and_outdent_roundtrip() {
        let mut buf = TextBuffer::new("a\nb");
        let all = CursorSet::single(Selection::new(Position::new(0, 0), Position::new(1, 1)));
        indent_lines(&mut buf, &all, "    ", 1);
        assert_eq!(buf.text(), "    a\n    b");
        indent_lines(&mut buf, &all, "    ", -1);
        assert_eq!(buf.text(), "a\nb");
    }

    #[test]
    fn multi_cursor_insert_writes_everywhere() {
        let mut buf = TextBuffer::new("one\ntwo\nthree");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 0)),
                Selection::cursor(Position::new(1, 0)),
                Selection::cursor(Position::new(2, 0)),
            ],
            0,
        );
        let after = insert_at_cursors(&mut buf, &cursors, "> ");
        assert_eq!(buf.text(), "> one\n> two\n> three");
        assert_eq!(after.len(), 3);
        assert_eq!(after.items()[0].active, Position::new(0, 2));
    }

    #[test]
    fn backspace_joins_lines() {
        let mut buf = TextBuffer::new("ab\ncd");
        let after = backspace_at_cursors(&mut buf, &cursor(1, 0));
        assert_eq!(buf.text(), "abcd");
        assert_eq!(after.primary().active, Position::new(0, 2));
    }

    #[test]
    fn backspace_deletes_selection() {
        let mut buf = TextBuffer::new("hello world");
        let cursors = CursorSet::single(Selection::new(Position::new(0, 0), Position::new(0, 5)));
        backspace_at_cursors(&mut buf, &cursors);
        assert_eq!(buf.text(), " world");
    }

    #[test]
    fn backspace_deletes_at_every_cursor() {
        let mut buf = TextBuffer::new("ax\nbxy");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 2)),
                Selection::cursor(Position::new(1, 2)),
            ],
            0,
        );
        let after = backspace_at_cursors(&mut buf, &cursors);
        assert_eq!(buf.text(), "a\nby");
        assert_eq!(after.len(), 2);
        assert_eq!(after.items()[0].active, Position::new(0, 1));
        assert_eq!(after.items()[1].active, Position::new(1, 1));
    }

    #[test]
    fn forward_delete_removes_the_character_after_each_cursor() {
        let mut buf = TextBuffer::new("xa\nxb");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 0)),
                Selection::cursor(Position::new(1, 0)),
            ],
            0,
        );
        let after = delete_forward_at_cursors(&mut buf, &cursors);
        assert_eq!(buf.text(), "a\nb");
        assert_eq!(after.items()[0].active, Position::new(0, 0));
        assert_eq!(after.items()[1].active, Position::new(1, 0));
    }

    #[test]
    fn forward_delete_joins_the_next_line_at_the_end() {
        let mut buf = TextBuffer::new("ab\ncd");
        let after = delete_forward_at_cursors(&mut buf, &cursor(0, 2));
        assert_eq!(buf.text(), "abcd");
        assert_eq!(after.primary().active, Position::new(0, 2));
    }

    #[test]
    fn word_delete_takes_the_word_before_each_cursor() {
        let mut buf = TextBuffer::new("let alpha = 1;\nlet beta = 2;");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 9)),
                Selection::cursor(Position::new(1, 8)),
            ],
            0,
        );
        let after = delete_word_at_cursors(&mut buf, &cursors, false);
        assert_eq!(buf.text(), "let  = 1;\nlet  = 2;");
        assert_eq!(after.items()[0].active, Position::new(0, 4));
        assert_eq!(after.items()[1].active, Position::new(1, 4));
    }

    #[test]
    fn word_delete_skips_whitespace_then_a_word() {
        let mut buf = TextBuffer::new("alpha   beta");
        let after = delete_word_at_cursors(&mut buf, &cursor(0, 12), false);
        assert_eq!(buf.text(), "alpha   ");
        assert_eq!(after.primary().active, Position::new(0, 8));
    }

    #[test]
    fn word_delete_joins_the_previous_line_at_the_margin() {
        let mut buf = TextBuffer::new("ab\ncd");
        let after = delete_word_at_cursors(&mut buf, &cursor(1, 0), false);
        assert_eq!(buf.text(), "abcd");
        assert_eq!(after.primary().active, Position::new(0, 2));
    }

    #[test]
    fn forward_word_delete_takes_the_word_after_each_cursor() {
        let mut buf = TextBuffer::new("one two\nthree four");
        let cursors = CursorSet::new(
            vec![
                Selection::cursor(Position::new(0, 0)),
                Selection::cursor(Position::new(1, 0)),
            ],
            0,
        );
        let after = delete_word_at_cursors(&mut buf, &cursors, true);
        assert_eq!(buf.text(), " two\n four");
        assert_eq!(after.items()[0].active, Position::new(0, 0));
        assert_eq!(after.items()[1].active, Position::new(1, 0));
    }

    #[test]
    fn forward_delete_at_the_end_of_the_buffer_does_nothing() {
        let mut buf = TextBuffer::new("ab");
        let cursors = cursor(0, 2);
        let after = delete_forward_at_cursors(&mut buf, &cursors);
        assert_eq!(buf.text(), "ab");
        assert_eq!(after, cursors);
    }

    #[test]
    fn transform_case_covers_upper_lower_and_title() {
        let mut buf = TextBuffer::new("hello world\nsecond line");
        let set = CursorSet::single(Selection::new(Position::new(0, 0), Position::new(0, 11)));
        transform_case(&mut buf, &set, Case::Upper);
        assert_eq!(buf.line(0), "HELLO WORLD");
        transform_case(&mut buf, &set, Case::Title);
        assert_eq!(buf.line(0), "Hello World");
        transform_case(&mut buf, &set, Case::Lower);
        assert_eq!(buf.line(0), "hello world");
    }

    #[test]
    fn transform_case_falls_back_to_the_word_under_the_caret() {
        let mut buf = TextBuffer::new("let alpha = 1;");
        transform_case(&mut buf, &cursor(0, 6), Case::Upper);
        assert_eq!(buf.line(0), "let ALPHA = 1;");
    }

    #[test]
    fn sort_lines_orders_the_selected_block_both_ways() {
        let mut buf = TextBuffer::new("b\na\nc\n");
        let set = || CursorSet::single(Selection::new(Position::new(0, 0), Position::new(2, 1)));
        sort_lines(&mut buf, &set(), false);
        assert_eq!(buf.text(), "a\nb\nc\n");
        sort_lines(&mut buf, &set(), true);
        assert_eq!(buf.text(), "c\nb\na\n");
    }

    #[test]
    fn sort_lines_ignores_a_single_line() {
        let mut buf = TextBuffer::new("only\n");
        let set = CursorSet::single(Selection::cursor(Position::new(0, 1)));
        sort_lines(&mut buf, &set, false);
        assert_eq!(buf.text(), "only\n");
    }

    #[test]
    fn join_lines_trims_the_indentation_between_lines() {
        let mut buf = TextBuffer::new("fn main() {\n    let x = 1;\n}\n");
        let after = join_lines(&mut buf, &cursor(0, 0));
        assert_eq!(buf.text(), "fn main() { let x = 1;\n}\n");
        assert_eq!(after.primary().active, Position::new(0, 22));
    }

    #[test]
    fn trim_trailing_whitespace_reports_whether_it_changed() {
        let mut buf = TextBuffer::new("a  \nb\t\nc");
        assert!(trim_trailing_whitespace(&mut buf));
        assert_eq!(buf.text(), "a\nb\nc");
        assert!(!trim_trailing_whitespace(&mut buf));
    }

    #[test]
    fn delete_to_line_edge_stops_at_the_line_bounds() {
        let mut buf = TextBuffer::new("alpha beta\nsecond");
        delete_to_line_edge(&mut buf, &cursor(0, 5), false);
        assert_eq!(buf.line(0), " beta");
        let mut buf = TextBuffer::new("alpha beta\nsecond");
        delete_to_line_edge(&mut buf, &cursor(0, 5), true);
        assert_eq!(buf.line(0), "alpha");
    }

    #[test]
    fn delete_to_line_edge_joins_lines_at_column_zero() {
        let mut buf = TextBuffer::new("first\nsecond");
        let after = delete_to_line_edge(&mut buf, &cursor(1, 0), false);
        assert_eq!(buf.text(), "firstsecond");
        assert_eq!(after.primary().active, Position::new(0, 5));
    }

    #[test]
    fn transpose_letters_swaps_around_the_caret() {
        let mut buf = TextBuffer::new("abc");
        let after = transpose_letters(&mut buf, &cursor(0, 2));
        assert_eq!(buf.line(0), "acb");
        assert_eq!(after.primary().active, Position::new(0, 3));
    }

    #[test]
    fn transpose_letters_swaps_the_last_pair_at_the_line_end() {
        let mut buf = TextBuffer::new("ab");
        transpose_letters(&mut buf, &cursor(0, 2));
        assert_eq!(buf.line(0), "ba");
    }

    #[test]
    fn cursors_at_line_ends_covers_each_selected_line() {
        let buf = TextBuffer::new("aa\nbbb\nc");
        let set = cursors_at_line_ends(
            &buf,
            &CursorSet::single(Selection::new(Position::new(0, 0), Position::new(1, 2))),
        );
        assert_eq!(set.len(), 2);
        assert!(set.items().iter().any(|s| s.active == Position::new(0, 2)));
        assert!(set.items().iter().any(|s| s.active == Position::new(1, 3)));
    }

    #[test]
    fn duplicate_lines_up_copies_the_block_above() {
        let mut buf = TextBuffer::new("one\ntwo\nthree");
        let after = duplicate_lines_up(&mut buf, &cursor(1, 1));
        assert_eq!(buf.text(), "one\ntwo\ntwo\nthree");
        assert_eq!(after.primary().active, Position::new(2, 1));
    }
}
