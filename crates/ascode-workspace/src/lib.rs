//! Workspace model: open documents, file tree, text search and git status.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ascode_text::TextBuffer;

pub mod projects;
pub mod watch;
pub use projects::{Folder, ProjectInfo, RecentProjects, WorkspaceFile};
pub use watch::{is_ignored, WorkspaceWatcher};

#[derive(Debug)]
pub struct Document {
    pub uri: String,
    pub path: PathBuf,
    pub language: String,
    pub buffer: TextBuffer,
    pub version: i32,
}

impl Document {
    pub fn open(uri: &str, path: impl Into<PathBuf>, language: &str, text: &str) -> Self {
        Document {
            uri: uri.to_string(),
            path: path.into(),
            language: language.to_string(),
            buffer: TextBuffer::new(text),
            version: 1,
        }
    }

    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.uri.clone())
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty()
    }
}

#[derive(Debug, Default)]
pub struct DocumentStore {
    docs: BTreeMap<String, Document>,
    active: Option<String>,
}

impl DocumentStore {
    pub fn new() -> Self {
        DocumentStore::default()
    }

    pub fn open(
        &mut self,
        uri: &str,
        path: impl Into<PathBuf>,
        language: &str,
        text: &str,
    ) -> &Document {
        self.docs
            .entry(uri.to_string())
            .or_insert_with(|| Document::open(uri, path, language, text));
        self.active = Some(uri.to_string());
        self.docs.get(uri).unwrap()
    }

    pub fn get(&self, uri: &str) -> Option<&Document> {
        self.docs.get(uri)
    }

    pub fn get_mut(&mut self, uri: &str) -> Option<&mut Document> {
        self.docs.get_mut(uri)
    }

    pub fn close(&mut self, uri: &str) -> Option<Document> {
        if self.active.as_deref() == Some(uri) {
            self.active = None;
        }
        self.docs.remove(uri)
    }

    pub fn active(&self) -> Option<&Document> {
        self.active.as_ref().and_then(|uri| self.docs.get(uri))
    }

    pub fn set_active(&mut self, uri: &str) {
        if self.docs.contains_key(uri) {
            self.active = Some(uri.to_string());
        }
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn dirty(&self) -> Vec<&Document> {
        self.docs.values().filter(|d| d.is_dirty()).collect()
    }

    pub fn uris(&self) -> impl Iterator<Item = &str> {
        self.docs.keys().map(|s| s.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub children: Vec<TreeEntry>,
}

#[derive(Debug, Clone)]
pub struct TreeOptions {
    pub excludes: Vec<String>,
    pub max_depth: usize,
    pub max_entries: usize,
}

impl Default for TreeOptions {
    fn default() -> Self {
        TreeOptions {
            excludes: Vec::new(),
            max_depth: 32,
            max_entries: 20_000,
        }
    }
}

/// Build a sorted file tree (directories first, then case-insensitive names).
pub fn file_tree(root: &Path, options: &TreeOptions) -> std::io::Result<TreeEntry> {
    let mut budget = options.max_entries;
    walk(root, options, 0, &mut budget)
}

fn walk(
    dir: &Path,
    options: &TreeOptions,
    depth: usize,
    budget: &mut usize,
) -> std::io::Result<TreeEntry> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.display().to_string());
    let mut children = Vec::new();
    if depth < options.max_depth {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort_by(|a, b| {
            let a_dir = a.is_dir();
            let b_dir = b.is_dir();
            b_dir.cmp(&a_dir).then_with(|| {
                a.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
                    .cmp(
                        &b.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_lowercase(),
                    )
            })
        });
        for path in entries {
            if *budget == 0 {
                break;
            }
            let relative = path
                .strip_prefix(dir.parent().unwrap_or(dir))
                .unwrap_or(&path);
            let rel_str = relative.to_string_lossy().replace('\\', "/");
            if options
                .excludes
                .iter()
                .any(|pattern| glob_match(pattern, &rel_str))
            {
                continue;
            }
            if options.excludes.iter().any(|pattern| {
                glob_match(
                    pattern,
                    &format!(
                        "**/{}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                )
            }) {
                continue;
            }
            *budget -= 1;
            if path.is_dir() {
                children.push(walk(&path, options, depth + 1, budget)?);
            } else {
                children.push(TreeEntry {
                    name: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    path,
                    is_dir: false,
                    children: Vec::new(),
                });
            }
        }
    }
    Ok(TreeEntry {
        path: dir.to_path_buf(),
        name,
        is_dir: true,
        children,
    })
}

/// Glob matching with `*` (segment), `**` (any depth) and `?` (one char).
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let path: Vec<char> = path.chars().collect();
    glob_inner(&pattern, &path)
}

fn glob_inner(pattern: &[char], path: &[char]) -> bool {
    if pattern.is_empty() {
        return path.is_empty();
    }
    match pattern[0] {
        '*' => {
            // `**` as two stars means any depth including separators.
            if pattern.len() > 1 && pattern[1] == '*' {
                let rest = if pattern.len() > 2 && pattern[2] == '/' {
                    &pattern[3..]
                } else {
                    &pattern[2..]
                };
                for i in 0..=path.len() {
                    if glob_inner(rest, &path[i..]) {
                        return true;
                    }
                }
                return false;
            }
            for i in 0..=path.len() {
                if i > 0 && path[i - 1] == '/' {
                    break;
                }
                if glob_inner(&pattern[1..], &path[i..]) {
                    return true;
                }
            }
            false
        }
        '?' => !path.is_empty() && glob_inner(&pattern[1..], &path[1..]),
        c => !path.is_empty() && path[0] == c && glob_inner(&pattern[1..], &path[1..]),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub excludes: Vec<String>,
    pub max_results: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            excludes: vec![
                "**/target".into(),
                "**/.git".into(),
                "**/node_modules".into(),
            ],
            max_results: 500,
        }
    }
}

/// Search a directory tree. Literal matching is built in; regex mode uses a
/// tiny subset (`^`, `$`, `.`, `*`, character classes) so no external engine
/// is needed on Android.
pub fn search(
    root: &Path,
    query: &str,
    options: &SearchOptions,
) -> std::io::Result<Vec<SearchMatch>> {
    let mut results = Vec::new();
    if query.is_empty() {
        return Ok(results);
    }
    let matcher = Matcher::new(query, options);
    search_dir(root, root, &matcher, options, &mut results)?;
    Ok(results)
}

fn search_dir(
    root: &Path,
    dir: &Path,
    matcher: &Matcher,
    options: &SearchOptions,
    results: &mut Vec<SearchMatch>,
) -> std::io::Result<()> {
    if results.len() >= options.max_results {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        if results.len() >= options.max_results {
            break;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if options.excludes.iter().any(|p| glob_match(p, &rel)) {
            continue;
        }
        if path.is_dir() {
            search_dir(root, &path, matcher, options, results)?;
            continue;
        }
        let Ok(metadata) = path.metadata() else {
            continue;
        };
        if metadata.len() > 4 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(1024).any(|b| *b == 0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for (line_no, line) in text.lines().enumerate() {
            for (start, end) in matcher.matches(line) {
                results.push(SearchMatch {
                    path: path.clone(),
                    line: line_no as u32,
                    column: line[..start].chars().count() as u32,
                    preview: line.trim().chars().take(200).collect(),
                });
                if results.len() >= options.max_results {
                    return Ok(());
                }
                let _ = end;
            }
        }
    }
    Ok(())
}

enum Matcher {
    Literal {
        needle: String,
        case_sensitive: bool,
        whole_word: bool,
    },
    Regex {
        source: String,
        case_sensitive: bool,
    },
}

impl Matcher {
    fn new(query: &str, options: &SearchOptions) -> Matcher {
        if options.use_regex {
            Matcher::Regex {
                source: query.to_string(),
                case_sensitive: options.case_sensitive,
            }
        } else {
            Matcher::Literal {
                needle: if options.case_sensitive {
                    query.to_string()
                } else {
                    query.to_lowercase()
                },
                case_sensitive: options.case_sensitive,
                whole_word: options.whole_word,
            }
        }
    }

    fn matches(&self, line: &str) -> Vec<(usize, usize)> {
        match self {
            Matcher::Literal {
                needle,
                case_sensitive,
                whole_word,
            } => {
                let hay = if *case_sensitive {
                    line.to_string()
                } else {
                    line.to_lowercase()
                };
                let mut out = Vec::new();
                let mut from = 0;
                while let Some(pos) = hay[from..].find(needle.as_str()) {
                    let start = from + pos;
                    let end = start + needle.len();
                    let boundary_ok = !*whole_word || is_whole_word(line, start, end);
                    if boundary_ok {
                        out.push((start, end));
                    }
                    from = end.max(start + 1);
                    if from >= hay.len() {
                        break;
                    }
                }
                out
            }
            Matcher::Regex {
                source,
                case_sensitive,
            } => {
                let hay = if *case_sensitive {
                    line.to_string()
                } else {
                    line.to_lowercase()
                };
                let pattern = if *case_sensitive {
                    source.clone()
                } else {
                    source.to_lowercase()
                };
                regex_lite(&pattern, &hay)
            }
        }
    }
}

fn is_whole_word(text: &str, start: usize, end: usize) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let before = text[..start]
        .chars()
        .next_back()
        .map(|c| !is_word(c))
        .unwrap_or(true);
    let after = text[end..]
        .chars()
        .next()
        .map(|c| !is_word(c))
        .unwrap_or(true);
    before && after
}

/// Minimal regex: supports literals, `.`, `*`, `+`, `?`, `^`, `$`, `[...]`
/// and `\` escapes. Returns byte ranges of matches.
pub fn regex_lite(pattern: &str, text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut byte_offsets = Vec::with_capacity(chars.len() + 1);
    let mut offset = 0;
    for ch in &chars {
        byte_offsets.push(offset);
        offset += ch.len_utf8();
    }
    byte_offsets.push(offset);

    let anchored_start = pattern.starts_with('^');
    let anchored_end = pattern.ends_with('$') && !pattern.ends_with("\\$");
    let core = pattern
        .trim_start_matches('^')
        .strip_suffix('$')
        .unwrap_or(pattern.trim_start_matches('^'));
    let tokens = compile_pattern(core);

    let mut out = Vec::new();
    let mut start = 0;
    while start <= chars.len() {
        if let Some(end) = match_here(&tokens, &chars, start, anchored_end) {
            if end > start || !core.is_empty() {
                out.push((byte_offsets[start], byte_offsets[end]));
                start = if end > start { end } else { start + 1 };
            } else {
                start += 1;
            }
        } else {
            start += 1;
        }
        if anchored_start && !out.is_empty() {
            break;
        }
        if out.len() > 1000 {
            break;
        }
    }
    out
}

#[derive(Debug, Clone)]
enum PatternToken {
    Literal(char),
    Any,
    Predicate(fn(char) -> bool),
    Class { chars: Vec<char>, negated: bool },
    Star(Box<PatternToken>),
    Plus(Box<PatternToken>),
    Optional(Box<PatternToken>),
}

fn compile_pattern(pattern: &str) -> Vec<PatternToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let token = match chars[i] {
            '\\' if i + 1 < chars.len() => {
                i += 1;
                match chars[i] {
                    's' => PatternToken::Predicate(|c| c.is_whitespace()),
                    'S' => PatternToken::Predicate(|c| !c.is_whitespace()),
                    'w' => PatternToken::Predicate(|c| c.is_alphanumeric() || c == '_'),
                    'W' => PatternToken::Predicate(|c| !(c.is_alphanumeric() || c == '_')),
                    'd' => PatternToken::Predicate(|c| c.is_ascii_digit()),
                    'D' => PatternToken::Predicate(|c| !c.is_ascii_digit()),
                    other => PatternToken::Literal(other),
                }
            }
            '.' => PatternToken::Any,
            '[' => {
                let mut j = i + 1;
                let negated = j < chars.len() && chars[j] == '^';
                if negated {
                    j += 1;
                }
                let mut set = Vec::new();
                while j < chars.len() && chars[j] != ']' {
                    if j + 2 < chars.len() && chars[j + 1] == '-' && chars[j + 2] != ']' {
                        let (a, b) = (chars[j], chars[j + 2]);
                        for c in a..=b {
                            set.push(c);
                        }
                        j += 3;
                    } else {
                        set.push(chars[j]);
                        j += 1;
                    }
                }
                i = j;
                PatternToken::Class {
                    chars: set,
                    negated,
                }
            }
            c => PatternToken::Literal(c),
        };
        i += 1;
        let token = if i < chars.len() {
            match chars[i] {
                '*' => {
                    i += 1;
                    PatternToken::Star(Box::new(token))
                }
                '+' => {
                    i += 1;
                    PatternToken::Plus(Box::new(token))
                }
                '?' => {
                    i += 1;
                    PatternToken::Optional(Box::new(token))
                }
                _ => token,
            }
        } else {
            token
        };
        tokens.push(token);
    }
    tokens
}

fn token_matches(token: &PatternToken, ch: char) -> bool {
    match token {
        PatternToken::Literal(c) => *c == ch,
        PatternToken::Any => ch != '\n',
        PatternToken::Predicate(f) => f(ch),
        PatternToken::Class { chars, negated } => chars.contains(&ch) != *negated,
        _ => false,
    }
}

fn match_here(
    tokens: &[PatternToken],
    text: &[char],
    pos: usize,
    anchored_end: bool,
) -> Option<usize> {
    if tokens.is_empty() {
        return if anchored_end && pos != text.len() {
            None
        } else {
            Some(pos)
        };
    }
    match &tokens[0] {
        PatternToken::Star(inner) => {
            let mut max = pos;
            while max < text.len() && token_matches(inner, text[max]) {
                max += 1;
            }
            for i in (pos..=max).rev() {
                if let Some(end) = match_here(&tokens[1..], text, i, anchored_end) {
                    return Some(end);
                }
            }
            None
        }
        PatternToken::Plus(inner) => {
            let mut max = pos;
            while max < text.len() && token_matches(inner, text[max]) {
                max += 1;
            }
            if max == pos {
                return None;
            }
            for i in (pos + 1..=max).rev() {
                if let Some(end) = match_here(&tokens[1..], text, i, anchored_end) {
                    return Some(end);
                }
            }
            None
        }
        PatternToken::Optional(inner) => {
            if pos < text.len() && token_matches(inner, text[pos]) {
                if let Some(end) = match_here(&tokens[1..], text, pos + 1, anchored_end) {
                    return Some(end);
                }
            }
            match_here(&tokens[1..], text, pos, anchored_end)
        }
        token => {
            if pos < text.len() && token_matches(token, text[pos]) {
                match_here(&tokens[1..], text, pos + 1, anchored_end)
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChange {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEntry {
    pub path: String,
    pub change: GitChange,
    pub staged: bool,
}

/// Parse `git status --porcelain=v1 -z` output.
pub fn parse_git_status(output: &[u8]) -> Vec<GitEntry> {
    let mut entries = Vec::new();
    for chunk in output.split(|b| *b == 0) {
        if chunk.len() < 4 {
            continue;
        }
        let x = chunk[0] as char;
        let y = chunk[1] as char;
        let path = String::from_utf8_lossy(&chunk[3..]).to_string();
        if path.is_empty() {
            continue;
        }
        let change = match (x, y) {
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => GitChange::Conflicted,
            ('?', '?') => GitChange::Untracked,
            ('R', _) | (_, 'R') => GitChange::Renamed,
            ('A', _) => GitChange::Added,
            ('D', _) | (_, 'D') => GitChange::Deleted,
            _ => GitChange::Modified,
        };
        entries.push(GitEntry {
            path,
            change,
            staged: x != ' ' && x != '?',
        });
    }
    entries
}

pub fn git_status(root: &Path) -> std::io::Result<Vec<GitEntry>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1", "-z"])
        .output()?;
    Ok(parse_git_status(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("ascode-ws-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(dir: &Path) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::write(dir.join("README.md"), "# AsCode\n").unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("node_modules/pkg/index.js"),
            "function nothing() {}\n",
        )
        .unwrap();
        std::fs::write(dir.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    }

    #[test]
    fn tree_is_sorted_with_dirs_first_and_excludes() {
        let tmp = TempDir::new("tree");
        fixture(&tmp.0);
        let options = TreeOptions {
            excludes: vec!["**/node_modules".into()],
            ..Default::default()
        };
        let tree = file_tree(&tmp.0, &options).unwrap();
        assert!(tree.children[0].is_dir);
        assert!(tree.children.iter().any(|c| c.name == "README.md"));
        assert!(!tree.children.iter().any(|c| c.name == "node_modules"));
        let src = tree.children.iter().find(|c| c.name == "src").unwrap();
        assert_eq!(src.children.len(), 2);
    }

    #[test]
    fn glob_semantics() {
        assert!(glob_match("**/target", "a/target"));
        assert!(glob_match("**/target", "target"));
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("src/*.rs", "src/main.rs"));
        assert!(glob_match("**/*.rs", "src/deep/main.rs"));
        assert!(glob_match("?.md", "a.md"));
    }

    #[test]
    fn search_finds_literal_matches_and_skips_binary() {
        let tmp = TempDir::new("search");
        fixture(&tmp.0);
        let results = search(&tmp.0, "fn ", &SearchOptions::default()).unwrap();
        let paths: Vec<String> = results
            .iter()
            .map(|r| r.path.to_string_lossy().to_string())
            .collect();
        assert!(paths.iter().any(|p| p.ends_with("main.rs")));
        assert!(paths.iter().any(|p| p.ends_with("lib.rs")));
        assert!(!paths.iter().any(|p| p.contains("node_modules")));
        assert!(!paths.iter().any(|p| p.ends_with("blob.bin")));
        assert!(results[0].preview.contains("fn"));
    }

    #[test]
    fn search_respects_case_and_whole_word() {
        let tmp = TempDir::new("search2");
        std::fs::write(tmp.0.join("a.txt"), "Foo foo food\n").unwrap();
        let mut options = SearchOptions {
            case_sensitive: true,
            ..Default::default()
        };
        assert_eq!(search(&tmp.0, "Foo", &options).unwrap().len(), 1);
        options.case_sensitive = false;
        options.whole_word = true;
        assert_eq!(search(&tmp.0, "foo", &options).unwrap().len(), 2);
    }

    #[test]
    fn regex_lite_supports_classes_and_anchors() {
        assert_eq!(regex_lite("^fn\\s+\\w+", "fn main() {}"), vec![(0, 7)]);
        assert_eq!(regex_lite("[0-9]+", "a12b345"), vec![(1, 3), (4, 7)]);
        assert!(regex_lite("^x", "abc").is_empty());
        assert_eq!(regex_lite("a.c", "abc adc"), vec![(0, 3), (4, 7)]);
    }

    #[test]
    fn git_status_parser_handles_common_codes() {
        let output = b" M src/main.rs\0?? new.txt\0A  added.rs\0R  old.rs\0";
        let entries = parse_git_status(output);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].change, GitChange::Modified);
        assert!(!entries[0].staged);
        assert_eq!(entries[1].change, GitChange::Untracked);
        assert!(entries[2].staged);
        assert_eq!(entries[3].change, GitChange::Renamed);
    }

    #[test]
    fn document_store_tracks_active_and_dirty() {
        let mut store = DocumentStore::new();
        store.open("file:///a.rs", "/a.rs", "rust", "fn a() {}");
        assert_eq!(store.len(), 1);
        store
            .get_mut("file:///a.rs")
            .unwrap()
            .buffer
            .insert(ascode_text::Position::new(0, 0), "// x\n");
        assert_eq!(store.dirty().len(), 1);
        assert_eq!(store.active().unwrap().title(), "a.rs");
        assert!(store.close("file:///a.rs").is_some());
        assert!(store.active().is_none());
    }
}
