//! `.gitignore` matching, enough of it to keep build output out of the
//! untracked list.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Rule {
    /// Directory the `.gitignore` lives in, relative to the work tree, with a
    /// trailing `/` (empty for the root).
    base: String,
    pattern: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
}

impl Rule {
    fn parse(base: &str, line: &str) -> Option<Rule> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (negated, body) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let (dir_only, body) = match body.strip_suffix('/') {
            Some(rest) => (true, rest),
            None => (false, body),
        };
        let anchored = body.contains('/');
        let pattern = body.trim_start_matches('/').to_string();
        if pattern.is_empty() {
            return None;
        }
        Some(Rule {
            base: base.to_string(),
            pattern,
            negated,
            dir_only,
            anchored,
        })
    }

    fn matches(&self, path: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let Some(rest) = path.strip_prefix(self.base.as_str()) else {
            return false;
        };
        if self.anchored {
            return glob(self.pattern.as_bytes(), rest.as_bytes());
        }
        // Unanchored: match the basename at any depth.
        let name = rest.rsplit('/').next().unwrap_or(rest);
        glob(self.pattern.as_bytes(), name.as_bytes())
    }
}

/// Glob match with `*` (no `/`), `**` (any depth), `?` and `[...]` classes.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    match pattern[0] {
        b'*' if pattern.get(1) == Some(&b'*') => {
            let rest = if pattern.get(2) == Some(&b'/') {
                &pattern[3..]
            } else {
                &pattern[2..]
            };
            for index in 0..=text.len() {
                if (index == 0 || text[index - 1] == b'/') && glob(rest, &text[index..]) {
                    return true;
                }
            }
            false
        }
        b'*' => {
            for index in 0..=text.len() {
                if glob(&pattern[1..], &text[index..]) {
                    return true;
                }
                if index < text.len() && text[index] == b'/' {
                    break;
                }
            }
            false
        }
        b'?' => !text.is_empty() && text[0] != b'/' && glob(&pattern[1..], &text[1..]),
        b'[' => {
            let Some(close) = pattern.iter().position(|byte| *byte == b']') else {
                return false;
            };
            if text.is_empty() {
                return false;
            }
            let class = &pattern[1..close];
            let (negated, class) = match class.first() {
                Some(b'!') | Some(b'^') => (true, &class[1..]),
                _ => (false, class),
            };
            let mut hit = false;
            let mut index = 0;
            while index < class.len() {
                if index + 2 < class.len() && class[index + 1] == b'-' {
                    if class[index] <= text[0] && text[0] <= class[index + 2] {
                        hit = true;
                    }
                    index += 3;
                } else {
                    if class[index] == text[0] {
                        hit = true;
                    }
                    index += 1;
                }
            }
            if hit == negated {
                return false;
            }
            glob(&pattern[close + 1..], &text[1..])
        }
        byte => !text.is_empty() && text[0] == byte && glob(&pattern[1..], &text[1..]),
    }
}

/// Ignore rules for one work tree, loaded lazily per directory.
pub struct Ignores {
    worktree: std::path::PathBuf,
    cache: HashMap<String, Vec<Rule>>,
}

impl Ignores {
    pub fn new(worktree: &Path, git_dir: &Path) -> Ignores {
        let mut ignores = Ignores {
            worktree: worktree.to_path_buf(),
            cache: HashMap::new(),
        };
        let mut rules = Vec::new();
        if let Ok(text) = fs::read_to_string(git_dir.join("info/exclude")) {
            rules.extend(text.lines().filter_map(|line| Rule::parse("", line)));
        }
        ignores.cache.insert(String::new(), rules);
        ignores.load("", Some(&worktree.join(".gitignore")));
        ignores
    }

    fn load(&mut self, base: &str, file: Option<&Path>) {
        let rules = self.cache.entry(base.to_string()).or_default();
        if let Some(path) = file {
            if let Ok(text) = fs::read_to_string(path) {
                rules.extend(text.lines().filter_map(|line| Rule::parse(base, line)));
            }
        }
    }

    /// Rules for `dir` (relative, with trailing slash), reading its
    /// `.gitignore` the first time it is seen.
    fn rules_for(&mut self, dir: &str) -> &[Rule] {
        if !self.cache.contains_key(dir) {
            let path = if dir.is_empty() {
                self.worktree.join(".gitignore")
            } else {
                self.worktree.join(dir).join(".gitignore")
            };
            self.load(dir, Some(&path));
        }
        self.cache.get(dir).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_ignored(&mut self, path: &str, is_dir: bool) -> bool {
        if path.split('/').any(|part| part == ".git") {
            return true;
        }
        let mut ignored = false;
        let mut prefix = String::new();
        loop {
            let rules = self.rules_for(&prefix);
            for rule in rules {
                if rule.matches(path, is_dir) {
                    ignored = !rule.negated;
                }
            }
            let rest = &path[prefix.len()..];
            match rest.find('/') {
                Some(index) => prefix.push_str(&rest[..index + 1]),
                None => break,
            }
        }
        ignored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str) -> Rule {
        Rule::parse("", pattern).expect("rule")
    }

    #[test]
    fn globs() {
        assert!(glob(b"*.rs", b"main.rs"));
        assert!(!glob(b"*.rs", b"main.py"));
        assert!(!glob(b"*.rs", b"dir/main.rs"));
        assert!(glob(b"**/*.rs", b"dir/main.rs"));
        assert!(glob(b"**/target", b"a/b/target"));
        assert!(glob(b"t?st", b"test"));
        assert!(glob(b"[abc]x", b"bx"));
        assert!(!glob(b"[!abc]x", b"bx"));
        assert!(glob(b"a/**/b", b"a/x/y/b"));
    }

    #[test]
    fn rules_apply_to_subprojects() {
        assert!(rule("target").matches("target", true));
        assert!(rule("target/").matches("target", true));
        assert!(!rule("target/").matches("target", false));
        assert!(rule("/build").matches("build", true));
        assert!(!rule("/build").matches("sub/build", true));
        assert!(rule("node_modules/").matches("app/node_modules", true));
    }
}
