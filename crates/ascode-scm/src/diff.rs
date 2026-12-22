//! Unified diff parsing for the diff view.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Add,
    Remove,
    /// `\ No newline at end of file`
    Marker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    pub fn summary(&self) -> String {
        format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_lines, self.new_start, self.new_lines
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    pub fn display_path(&self) -> &str {
        if self.new_path.is_empty() || self.new_path == "/dev/null" {
            &self.old_path
        } else {
            &self.new_path
        }
    }

    pub fn added(&self) -> u32 {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == DiffLineKind::Add)
            .count() as u32
    }

    pub fn removed(&self) -> u32 {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == DiffLineKind::Remove)
            .count() as u32
    }

    /// A unified patch for the selected hunks, shaped for `git apply`.
    ///
    /// Hunks keep their absolute line numbers, so any subset applies on its
    /// own; `git apply --recount` tolerates the counts as long as that holds.
    pub fn patch(&self, hunks: &[usize]) -> String {
        let side = |path: &str, prefix: &str| {
            if path.is_empty() || path == "/dev/null" {
                "/dev/null".to_string()
            } else {
                format!("{prefix}/{path}")
            }
        };
        let mut patch = format!(
            "--- {}\n+++ {}\n",
            side(&self.old_path, "a"),
            side(&self.new_path, "b")
        );
        for &index in hunks {
            let Some(hunk) = self.hunks.get(index) else {
                continue;
            };
            if hunk.header.is_empty() {
                patch.push_str(&hunk.summary());
            } else {
                patch.push_str(&hunk.header);
            }
            patch.push('\n');
            for line in &hunk.lines {
                match line.kind {
                    DiffLineKind::Marker => {
                        patch.push_str(&line.text);
                    }
                    DiffLineKind::Add => {
                        patch.push('+');
                        patch.push_str(&line.text);
                    }
                    DiffLineKind::Remove => {
                        patch.push('-');
                        patch.push_str(&line.text);
                    }
                    DiffLineKind::Context => {
                        patch.push(' ');
                        patch.push_str(&line.text);
                    }
                }
                patch.push('\n');
            }
        }
        patch
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn added(&self) -> u32 {
        self.files.iter().map(|f| f.added()).sum()
    }

    pub fn removed(&self) -> u32 {
        self.files.iter().map(|f| f.removed()).sum()
    }
}

pub(crate) fn parse(text: &str) -> Diff {
    let mut diff = Diff::default();
    let mut current: Option<FileDiff> = None;
    let mut hunk: Option<Hunk> = None;
    let mut old_line = 0u32;
    let mut new_line = 0u32;

    for line in text.lines() {
        if line.starts_with("diff --git ") {
            finish_hunk(&mut hunk, &mut current);
            if let Some(file) = current.take() {
                diff.files.push(file);
            }
            let (old_path, new_path) = split_git_header(line);
            current = Some(FileDiff {
                old_path,
                new_path,
                binary: false,
                hunks: Vec::new(),
            });
            continue;
        }
        if current.is_none() {
            continue;
        }
        if line.starts_with("@@") {
            finish_hunk(&mut hunk, &mut current);
            let (old_start, old_lines, new_start, new_lines, header) = parse_hunk_header(line);
            old_line = old_start;
            new_line = new_start;
            hunk = Some(Hunk {
                old_start,
                old_lines,
                new_start,
                new_lines,
                header,
                lines: Vec::new(),
            });
            continue;
        }
        if hunk.is_none() {
            let file = current.as_mut().expect("current checked above");
            if let Some(path) = line.strip_prefix("--- ") {
                file.old_path = clean_path(path);
            } else if let Some(path) = line.strip_prefix("+++ ") {
                file.new_path = clean_path(path);
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                file.binary = true;
            } else if let Some(rest) = line.strip_prefix("rename from ") {
                file.old_path = rest.to_string();
            } else if let Some(rest) = line.strip_prefix("rename to ") {
                file.new_path = rest.to_string();
            }
            continue;
        }
        let hunk_ref = hunk.as_mut().expect("hunk is open");
        let (kind, text) = match line.chars().next() {
            Some('+') => (DiffLineKind::Add, &line[1..]),
            Some('-') => (DiffLineKind::Remove, &line[1..]),
            Some(' ') => (DiffLineKind::Context, &line[1..]),
            Some('\\') => (DiffLineKind::Marker, line),
            None => (DiffLineKind::Context, ""),
            _ => (DiffLineKind::Context, line),
        };
        let (old_no, new_no) = match kind {
            DiffLineKind::Context => {
                let pair = (Some(old_line), Some(new_line));
                old_line += 1;
                new_line += 1;
                pair
            }
            DiffLineKind::Remove => {
                let old = Some(old_line);
                old_line += 1;
                (old, None)
            }
            DiffLineKind::Add => {
                let new = Some(new_line);
                new_line += 1;
                (None, new)
            }
            DiffLineKind::Marker => (None, None),
        };
        hunk_ref.lines.push(DiffLine {
            kind,
            text: text.to_string(),
            old_line: old_no,
            new_line: new_no,
        });
    }
    finish_hunk(&mut hunk, &mut current);
    if let Some(file) = current.take() {
        diff.files.push(file);
    }
    diff
}

fn finish_hunk(hunk: &mut Option<Hunk>, current: &mut Option<FileDiff>) {
    if let (Some(hunk), Some(file)) = (hunk.take(), current.as_mut()) {
        file.hunks.push(hunk);
    }
}

fn split_git_header(line: &str) -> (String, String) {
    let rest = line.trim_start_matches("diff --git ");
    // `a/path b/path`, where either side can be quoted.
    if let Some(index) = rest.find(" b/") {
        let old = rest[..index].trim_start_matches("a/").to_string();
        let new = rest[index + 1..].trim_start_matches("b/").to_string();
        (unquote(&old), unquote(&new))
    } else {
        (String::new(), String::new())
    }
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        text[1..text.len() - 1].to_string()
    } else {
        text.to_string()
    }
}

fn clean_path(text: &str) -> String {
    let path = text.split('\t').next().unwrap_or(text).trim();
    let path = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path);
    unquote(path)
}

fn parse_hunk_header(line: &str) -> (u32, u32, u32, u32, String) {
    let header = line.to_string();
    let mut old_start = 0;
    let mut old_lines = 1;
    let mut new_start = 0;
    let mut new_lines = 1;
    for token in line.split_whitespace() {
        if let Some(range) = token.strip_prefix('-') {
            let (start, lines) = parse_range(range);
            old_start = start;
            old_lines = lines;
        } else if let Some(range) = token.strip_prefix('+') {
            let (start, lines) = parse_range(range);
            new_start = start;
            new_lines = lines;
        }
    }
    (old_start, old_lines, new_start, new_lines, header)
}

fn parse_range(range: &str) -> (u32, u32) {
    let mut parts = range.split(',');
    let start = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let lines = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1);
    (start, lines)
}
