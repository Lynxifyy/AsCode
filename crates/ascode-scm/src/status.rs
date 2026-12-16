//! `git status --porcelain=v2 -z` parsing.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Conflicted,
    Untracked,
}

impl ChangeKind {
    pub fn letter(self) -> char {
        match self {
            ChangeKind::Added => 'A',
            ChangeKind::Modified => 'M',
            ChangeKind::Deleted => 'D',
            ChangeKind::Renamed => 'R',
            ChangeKind::Copied => 'C',
            ChangeKind::TypeChanged => 'T',
            ChangeKind::Conflicted => 'U',
            ChangeKind::Untracked => '?',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ChangeKind::Added => "Added",
            ChangeKind::Modified => "Modified",
            ChangeKind::Deleted => "Deleted",
            ChangeKind::Renamed => "Renamed",
            ChangeKind::Copied => "Copied",
            ChangeKind::TypeChanged => "Type changed",
            ChangeKind::Conflicted => "Conflict",
            ChangeKind::Untracked => "Untracked",
        }
    }

    fn from_status(letter: char) -> Option<ChangeKind> {
        match letter {
            'A' => Some(ChangeKind::Added),
            'M' => Some(ChangeKind::Modified),
            'D' => Some(ChangeKind::Deleted),
            'R' => Some(ChangeKind::Renamed),
            'C' => Some(ChangeKind::Copied),
            'T' => Some(ChangeKind::TypeChanged),
            'U' => Some(ChangeKind::Conflicted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub original: Option<String>,
    pub kind: ChangeKind,
}

impl FileChange {
    pub fn new(path: impl Into<String>, kind: ChangeKind) -> Self {
        FileChange {
            path: path.into(),
            original: None,
            kind,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changes recorded in the index.
    pub staged: Vec<FileChange>,
    /// Work tree changes not yet staged.
    pub unstaged: Vec<FileChange>,
    pub untracked: Vec<FileChange>,
    pub conflicted: Vec<FileChange>,
}

impl Status {
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty()
            && self.unstaged.is_empty()
            && self.untracked.is_empty()
            && self.conflicted.is_empty()
    }

    pub fn total(&self) -> usize {
        self.staged.len() + self.unstaged.len() + self.untracked.len() + self.conflicted.len()
    }
}

pub(crate) fn parse(bytes: &[u8]) -> Status {
    let text = String::from_utf8_lossy(bytes);
    let mut chunks: Vec<&str> = text.split('\0').collect();
    if chunks.last().is_some_and(|c| c.is_empty()) {
        chunks.pop();
    }

    let mut status = Status::default();
    let mut index = 0;
    while index < chunks.len() {
        let record = chunks[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        if let Some(header) = record.strip_prefix("# ") {
            let mut parts = header.splitn(2, ' ');
            match parts.next().unwrap_or("") {
                "branch.head" => {
                    let name = parts.next().unwrap_or("");
                    status.branch = if name == "(detached)" {
                        None
                    } else {
                        Some(name.to_string())
                    };
                }
                "branch.upstream" => {
                    status.upstream = Some(parts.next().unwrap_or("").to_string());
                }
                "branch.ab" => {
                    for token in parts.next().unwrap_or("").split_whitespace() {
                        if let Some(ahead) = token.strip_prefix('+') {
                            status.ahead = ahead.parse().unwrap_or(0);
                        } else if let Some(behind) = token.strip_prefix('-') {
                            status.behind = behind.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        let mut parts = record.splitn(10, ' ');
        match parts.next().unwrap_or("") {
            "1" => {
                let xy = parts.next().unwrap_or("..");
                let _sub = parts.next();
                let _mh = parts.next();
                let _mi = parts.next();
                let _mw = parts.next();
                let _hh = parts.next();
                let _hi = parts.next();
                let path = record.splitn(9, ' ').nth(8).unwrap_or("").to_string();
                push_change(&mut status, xy, path, None);
            }
            "2" => {
                let xy = parts.next().unwrap_or("..");
                let _sub = parts.next();
                let _mh = parts.next();
                let _mi = parts.next();
                let _mw = parts.next();
                let _hh = parts.next();
                let _hi = parts.next();
                let _score = parts.next();
                let path = record.splitn(10, ' ').nth(9).unwrap_or("").to_string();
                let original = chunks.get(index).map(|s| s.to_string());
                if original.is_some() {
                    index += 1;
                }
                push_change(&mut status, xy, path, original);
            }
            "u" => {
                let path = record.splitn(11, ' ').nth(10).unwrap_or("").to_string();
                status
                    .conflicted
                    .push(FileChange::new(path, ChangeKind::Conflicted));
            }
            "?" => {
                let path = record[1..].trim_start().to_string();
                status
                    .untracked
                    .push(FileChange::new(path, ChangeKind::Untracked));
            }
            _ => {}
        }
    }
    status
}

fn push_change(status: &mut Status, xy: &str, path: String, original: Option<String>) {
    if path.is_empty() {
        return;
    }
    let mut letters = xy.chars();
    let index = letters.next().unwrap_or('.');
    let work = letters.next().unwrap_or('.');
    if let Some(kind) = ChangeKind::from_status(index) {
        status.staged.push(FileChange {
            path: path.clone(),
            original: original.clone(),
            kind,
        });
    }
    if let Some(kind) = ChangeKind::from_status(work) {
        if kind == ChangeKind::Conflicted {
            status.conflicted.push(FileChange {
                path,
                original,
                kind,
            });
        } else {
            status.unstaged.push(FileChange {
                path,
                original,
                kind,
            });
        }
    }
}
