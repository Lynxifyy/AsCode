//! A git implementation for platforms with no `git` binary.
//!
//! Android ships no git, and cross-compiling the C one into the APK would add
//! a libc-dependent binary. This module reads and writes the same on-disk
//! format directly: loose objects, packfiles, the index, refs and the config.
//! Network operations (fetch, push, clone) and blame stay with the binary.

mod ignore;
mod index;
mod objects;
mod sha1;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::diff::{self, Diff};
use crate::status::{ChangeKind, FileChange, Status};
use crate::{Branch, Commit, GitError};
use ignore::Ignores;
use index::{Entry, Index};
use objects::{Kind, Odb, Oid};
use sha1::hex;

/// A repository rooted at a work tree.
#[derive(Debug, Clone)]
pub struct NativeRepo {
    worktree: PathBuf,
    git_dir: PathBuf,
}

impl NativeRepo {
    pub fn discover(start: &Path) -> Option<NativeRepo> {
        let mut dir = if start.is_file() {
            start.parent()?.to_path_buf()
        } else {
            start.to_path_buf()
        };
        if dir.is_relative() {
            dir = std::env::current_dir().ok()?.join(dir);
        }
        let dir = dir.canonicalize().unwrap_or(dir);
        let mut probe = dir.as_path();
        loop {
            let dot_git = probe.join(".git");
            if dot_git.is_dir() {
                return Some(NativeRepo {
                    worktree: probe.to_path_buf(),
                    git_dir: dot_git,
                });
            }
            if dot_git.is_file() {
                let text = fs::read_to_string(&dot_git).ok()?;
                let target = text.trim().strip_prefix("gitdir:")?.trim();
                let resolved = if Path::new(target).is_absolute() {
                    PathBuf::from(target)
                } else {
                    probe.join(target)
                };
                return Some(NativeRepo {
                    worktree: probe.to_path_buf(),
                    git_dir: resolved,
                });
            }
            probe = probe.parent()?;
        }
    }

    /// Create the `.git` directory for `root`. Like `git init`, this is a
    /// no-op when a repository is already there.
    pub fn init(root: &Path) -> Result<(), GitError> {
        let git = root.join(".git");
        if git.exists() {
            return Ok(());
        }
        fs::create_dir_all(root)?;
        for dir in [
            "objects/pack",
            "objects/info",
            "refs/heads",
            "refs/tags",
            "info",
        ] {
            fs::create_dir_all(git.join(dir))?;
        }
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
        fs::write(
            git.join("config"),
            "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n",
        )?;
        fs::write(git.join("description"), "AsCode workspace\n")?;
        Ok(())
    }

    /// Point a new branch at the current commit without switching to it.
    pub fn create_branch(&self, name: &str) -> Result<(), GitError> {
        let name = name.trim();
        if name.is_empty()
            || name.starts_with('/')
            || name.ends_with('/')
            || name.contains("..")
            || name.contains(' ')
            || name.contains('~')
            || name.contains('^')
            || name.contains(':')
        {
            return Err(GitError::Parse(format!(
                "{name:?} is not a valid branch name"
            )));
        }
        if self.resolve_ref(&format!("refs/heads/{name}")).is_some() {
            return Err(GitError::Parse(format!("branch {name} already exists")));
        }
        let oid = self
            .head_oid()
            .ok_or_else(|| GitError::Parse("commit something before branching".into()))?;
        let target = self.git_dir.join("refs/heads").join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(target, format!("{}\n", hex(&oid)))?;
        Ok(())
    }

    /// Switch branches when the work tree is clean, rewriting both the files on
    /// disk and the index to match the branch tip.
    pub fn checkout(&self, branch: &str) -> Result<(), GitError> {
        let target_oid = self
            .resolve_ref(&format!("refs/heads/{branch}"))
            .ok_or_else(|| GitError::Parse(format!("no branch named {branch}")))?;
        if self.current_branch()? == branch {
            return Ok(());
        }
        let odb = self.odb()?;
        let status = self.status()?;
        if !status.staged.is_empty() || !status.unstaged.is_empty() {
            return Err(GitError::Parse(
                "commit or discard your changes before switching branches".into(),
            ));
        }
        let before = self.index()?;
        let target = self.commit_tree(&odb, &target_oid)?;
        for entry in &before.entries {
            if !target.contains_key(&entry.path) {
                let _ = fs::remove_file(self.worktree.join(&entry.path));
            }
        }
        let mut index = Index::default();
        for (path, (oid, mode)) in &target {
            let (_, data) = odb.read(oid)?;
            let full = self.worktree.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            write_blob(&full, &data, *mode)?;
            let (mtime, nanos) = fs::symlink_metadata(&full)
                .map(|metadata| mtime_of(&metadata))
                .unwrap_or((0, 0));
            index.insert(Entry {
                path: path.clone(),
                oid: *oid,
                mode: *mode,
                stage: 0,
                mtime,
                mtime_nanos: nanos,
                size: data.len() as u32,
            });
        }
        index.write(&self.git_dir)?;
        fs::write(
            self.git_dir.join("HEAD"),
            format!("ref: refs/heads/{branch}\n"),
        )?;
        Ok(())
    }

    pub fn open(worktree: &Path) -> NativeRepo {
        NativeRepo {
            worktree: worktree.to_path_buf(),
            git_dir: worktree.join(".git"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.worktree
    }

    fn odb(&self) -> Result<Odb, GitError> {
        Odb::open(&self.git_dir)
    }

    fn index(&self) -> Result<Index, GitError> {
        Index::read(&self.git_dir)
    }

    // ------------------------------------------------------------ references

    fn read_loose_ref(&self, name: &str) -> Option<Oid> {
        let text = fs::read_to_string(self.git_dir.join(name)).ok()?;
        let text = text.trim();
        if let Some(target) = text.strip_prefix("ref: ") {
            if target == name {
                return None;
            }
            return self.resolve_ref(target.trim());
        }
        sha1::unhex(text)
    }

    fn packed_refs(&self) -> Vec<(String, Oid)> {
        let Ok(text) = fs::read_to_string(self.git_dir.join("packed-refs")) else {
            return Vec::new();
        };
        text.lines()
            .filter(|line| !line.starts_with('#') && !line.starts_with('^'))
            .filter_map(|line| {
                let (oid, name) = line.split_once(' ')?;
                Some((name.trim().to_string(), sha1::unhex(oid)?))
            })
            .collect()
    }

    fn resolve_ref(&self, name: &str) -> Option<Oid> {
        if let Some(oid) = self.read_loose_ref(name) {
            return Some(oid);
        }
        self.packed_refs()
            .into_iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, oid)| oid)
    }

    /// The branch HEAD is on, or the commit id when detached.
    fn head(&self) -> Option<String> {
        let text = fs::read_to_string(self.git_dir.join("HEAD")).ok()?;
        Some(text.trim().to_string())
    }

    pub fn current_branch(&self) -> Result<String, GitError> {
        match self.head() {
            Some(head) => Ok(match head.strip_prefix("ref: ") {
                Some(name) => name
                    .trim()
                    .strip_prefix("refs/heads/")
                    .unwrap_or(name.trim())
                    .to_string(),
                None => "detached".to_string(),
            }),
            None => Ok("main".to_string()),
        }
    }

    fn head_ref(&self) -> Option<String> {
        let head = self.head()?;
        head.strip_prefix("ref: ")
            .map(|name| name.trim().to_string())
    }

    fn head_oid(&self) -> Option<Oid> {
        let head = self.head()?;
        match head.strip_prefix("ref: ") {
            Some(name) => self.resolve_ref(name.trim()),
            None => sha1::unhex(&head),
        }
    }

    pub fn branches(&self) -> Result<Vec<Branch>, GitError> {
        let mut names: BTreeMap<String, Oid> = BTreeMap::new();
        collect_refs(&self.git_dir.join("refs/heads"), "", &mut names)?;
        for (name, oid) in self.packed_refs() {
            if let Some(head) = name.strip_prefix("refs/heads/") {
                names.entry(head.to_string()).or_insert(oid);
            }
        }
        let current = self.current_branch()?;
        let config = self.config();
        let mut branches = Vec::new();
        for (name, oid) in names {
            let upstream = config.upstream(&name);
            branches.push(Branch {
                current: name == current,
                head: hex(&oid)[..7].to_string(),
                upstream,
                name,
            });
        }
        branches.sort_by(|a, b| b.current.cmp(&a.current).then(a.name.cmp(&b.name)));
        Ok(branches)
    }

    // ---------------------------------------------------------------- config

    fn config(&self) -> Config {
        Config::read(&self.git_dir.join("config"))
    }

    pub fn remote_url(&self) -> Option<String> {
        self.config().get("remote", Some("origin"), "url")
    }

    // --------------------------------------------------------------- commits

    fn commit_object(&self, oid: &Oid) -> Result<CommitObject, GitError> {
        let (kind, data) = self.odb()?.read(oid)?;
        if kind != Kind::Commit {
            return Err(GitError::Parse(format!("{} is not a commit", hex(oid))));
        }
        Ok(parse_commit(&data))
    }

    pub fn log(&self, limit: usize) -> Result<Vec<Commit>, GitError> {
        let odb = self.odb()?;
        let mut commits = Vec::new();
        let Some(mut oid) = self.head_oid() else {
            return Ok(commits);
        };
        while commits.len() < limit.max(1) {
            let (kind, data) = match odb.read(&oid) {
                Ok(found) => found,
                Err(_) => break,
            };
            if kind != Kind::Commit {
                break;
            }
            let commit = parse_commit(&data);
            commits.push(Commit {
                hash: hex(&oid)[..7].to_string(),
                author: commit.author,
                time: commit.time,
                subject: commit.message.lines().next().unwrap_or("").to_string(),
            });
            match commit.parents.first().copied() {
                Some(parent) => oid = parent,
                None => break,
            }
        }
        Ok(commits)
    }

    /// Resolve `HEAD`, a ref name, an object id or an abbreviated object id.
    fn resolve_rev(&self, rev: &str) -> Result<Oid, GitError> {
        let rev = rev.trim();
        if rev == "HEAD" {
            return self
                .head_oid()
                .ok_or_else(|| GitError::Parse("HEAD has no commit".into()));
        }
        for candidate in [format!("refs/heads/{rev}"), format!("refs/tags/{rev}")] {
            if let Some(oid) = self.resolve_ref(&candidate) {
                return Ok(oid);
            }
        }
        if let Some(oid) = sha1::unhex(rev) {
            return Ok(oid);
        }
        if (4..40).contains(&rev.len()) && rev.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Some(oid) = self.find_prefix(rev)? {
                return Ok(oid);
            }
        }
        Err(GitError::Parse(format!("unknown revision {rev}")))
    }

    fn find_prefix(&self, prefix: &str) -> Result<Option<Oid>, GitError> {
        let prefix = prefix.to_ascii_lowercase();
        let objects = self.git_dir.join("objects");
        if prefix.len() >= 2 {
            let folder = objects.join(&prefix[..2]);
            if let Ok(entries) = fs::read_dir(&folder) {
                for entry in entries.flatten() {
                    let name = format!("{}{}", &prefix[..2], entry.file_name().to_string_lossy());
                    if name.starts_with(&prefix) {
                        return Ok(sha1::unhex(&name));
                    }
                }
            }
        }
        if let Ok(entries) = fs::read_dir(objects.join("pack")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|ext| ext != "idx").unwrap_or(true) {
                    continue;
                }
                let data = fs::read(&path)?;
                if data.len() < 8 + 1024 {
                    continue;
                }
                let count =
                    u32::from_be_bytes(data[8 + 255 * 4..8 + 256 * 4].try_into().unwrap()) as usize;
                for index in 0..count {
                    let start = 8 + 1024 + index * 20;
                    let Some(raw) = data.get(start..start + 20) else {
                        break;
                    };
                    let candidate = hex(raw);
                    if candidate.starts_with(&prefix) {
                        return Ok(Some(sha1::unhex(&candidate).expect("20 bytes")));
                    }
                }
            }
        }
        Ok(None)
    }

    // ----------------------------------------------------------------- trees

    fn flatten_tree(&self, odb: &Odb, oid: &Oid) -> Result<BTreeMap<String, (Oid, u32)>, GitError> {
        let mut out = BTreeMap::new();
        self.flatten_into(odb, oid, "", &mut out, 0)?;
        Ok(out)
    }

    fn flatten_into(
        &self,
        odb: &Odb,
        oid: &Oid,
        prefix: &str,
        out: &mut BTreeMap<String, (Oid, u32)>,
        depth: u8,
    ) -> Result<(), GitError> {
        if depth > 64 {
            return Err(GitError::Parse("tree nesting too deep".into()));
        }
        let (kind, data) = odb.read(oid)?;
        if kind != Kind::Tree {
            return Ok(());
        }
        let mut cursor = 0usize;
        while cursor < data.len() {
            let space = data[cursor..]
                .iter()
                .position(|byte| *byte == b' ')
                .map(|offset| cursor + offset)
                .ok_or_else(|| GitError::Parse("tree entry without a mode".into()))?;
            let mode = std::str::from_utf8(&data[cursor..space])
                .ok()
                .and_then(|text| u32::from_str_radix(text, 8).ok())
                .unwrap_or(0o100644);
            let nul = data[space + 1..]
                .iter()
                .position(|byte| *byte == 0)
                .map(|offset| space + 1 + offset)
                .ok_or_else(|| GitError::Parse("tree entry without a name".into()))?;
            let name = String::from_utf8_lossy(&data[space + 1..nul]).to_string();
            let raw = data
                .get(nul + 1..nul + 21)
                .ok_or_else(|| GitError::Parse("tree entry without an id".into()))?;
            let mut child = [0u8; 20];
            child.copy_from_slice(raw);
            cursor = nul + 21;
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if mode & 0o170000 == 0o040000 {
                self.flatten_into(odb, &child, &path, out, depth + 1)?;
            } else {
                out.insert(path, (child, mode));
            }
        }
        Ok(())
    }

    fn head_tree(&self, odb: &Odb) -> Result<BTreeMap<String, (Oid, u32)>, GitError> {
        match self.head_oid() {
            Some(oid) => {
                let commit = self.commit_object(&oid)?;
                self.flatten_tree(odb, &commit.tree)
            }
            None => Ok(BTreeMap::new()),
        }
    }

    fn commit_tree(&self, odb: &Odb, oid: &Oid) -> Result<BTreeMap<String, (Oid, u32)>, GitError> {
        let commit = self.commit_object(oid)?;
        self.flatten_tree(odb, &commit.tree)
    }

    // ---------------------------------------------------------------- status

    pub fn status(&self) -> Result<Status, GitError> {
        let odb = self.odb()?;
        let index = self.index()?;
        let head = self.head_tree(&odb)?;
        let mut status = Status::default();

        let branch = self.current_branch()?;
        if branch == "detached" {
            status.branch = None;
        } else {
            status.branch = Some(branch.clone());
            status.upstream = self.config().upstream(&branch);
        }

        let mut staged_paths: Vec<String> = Vec::new();
        for entry in index.entries.iter().filter(|entry| !entry.is_conflict()) {
            match head.get(&entry.path) {
                Some((oid, mode)) => {
                    if *oid != entry.oid || *mode != entry.mode {
                        staged_paths.push(entry.path.clone());
                        status.staged.push(FileChange::new(
                            entry.path.clone(),
                            if mode & 0o170000 != entry.mode & 0o170000 {
                                ChangeKind::TypeChanged
                            } else {
                                ChangeKind::Modified
                            },
                        ));
                    }
                }
                None => {
                    staged_paths.push(entry.path.clone());
                    status
                        .staged
                        .push(FileChange::new(entry.path.clone(), ChangeKind::Added));
                }
            }
        }
        for path in head.keys() {
            if index.find(path).is_none() {
                status
                    .staged
                    .push(FileChange::new(path.clone(), ChangeKind::Deleted));
            }
        }

        let mut conflicted: Vec<String> = Vec::new();
        for entry in index.entries.iter().filter(|entry| entry.is_conflict()) {
            if !conflicted.contains(&entry.path) {
                conflicted.push(entry.path.clone());
            }
        }

        for entry in index.entries.iter().filter(|entry| !entry.is_conflict()) {
            match self.worktree_state(entry) {
                WorktreeState::Same => {}
                WorktreeState::Modified => status
                    .unstaged
                    .push(FileChange::new(entry.path.clone(), ChangeKind::Modified)),
                WorktreeState::Deleted => status
                    .unstaged
                    .push(FileChange::new(entry.path.clone(), ChangeKind::Deleted)),
                WorktreeState::TypeChanged => status
                    .unstaged
                    .push(FileChange::new(entry.path.clone(), ChangeKind::TypeChanged)),
                WorktreeState::Skip => {}
            }
        }

        for path in self.untracked(&index, &conflicted)? {
            status
                .untracked
                .push(FileChange::new(path, ChangeKind::Untracked));
        }
        for path in conflicted {
            status
                .conflicted
                .push(FileChange::new(path, ChangeKind::Conflicted));
        }

        status.staged.sort_by(|a, b| a.path.cmp(&b.path));
        status.unstaged.sort_by(|a, b| a.path.cmp(&b.path));
        status.untracked.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(status)
    }

    fn worktree_state(&self, entry: &Entry) -> WorktreeState {
        if entry.is_submodule() {
            return WorktreeState::Skip;
        }
        let path = self.worktree.join(&entry.path);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return WorktreeState::Deleted
            }
            Err(_) => return WorktreeState::Skip,
        };
        if metadata.is_dir() {
            return WorktreeState::TypeChanged;
        }
        let is_link = metadata.file_type().is_symlink();
        if is_link != entry.is_symlink() {
            return WorktreeState::TypeChanged;
        }
        if !is_link && metadata.len() != entry.size as u64 && entry.size != 0 {
            return WorktreeState::Modified;
        }
        let (bytes, mode) = match read_blob(&path) {
            Ok(pair) => pair,
            Err(_) => return WorktreeState::Skip,
        };
        if mode != entry.mode {
            return WorktreeState::TypeChanged;
        }
        if sha1::sha1(&blob_bytes(&bytes)) == entry.oid {
            WorktreeState::Same
        } else {
            WorktreeState::Modified
        }
    }

    fn untracked(&self, index: &Index, conflicted: &[String]) -> Result<Vec<String>, GitError> {
        let mut ignores = Ignores::new(&self.worktree, &self.git_dir);
        let mut out = Vec::new();
        let mut stack = vec![(self.worktree.clone(), String::new())];
        let mut budget: usize = 20_000;
        while let Some((dir, prefix)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut children = Vec::new();
            for entry in entries.flatten() {
                budget = budget.saturating_sub(1);
                if budget == 0 {
                    return Ok(out);
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name == ".git" {
                    continue;
                }
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if ignores.is_ignored(&rel, true) {
                        continue;
                    }
                    children.push((entry.path(), rel));
                } else {
                    if ignores.is_ignored(&rel, false) {
                        continue;
                    }
                    if conflicted.contains(&rel) {
                        continue;
                    }
                    if index.find(&rel).is_none() {
                        out.push(rel);
                    }
                }
            }
            stack.extend(children);
        }
        Ok(out)
    }

    // ------------------------------------------------------------------ diff

    pub fn diff(&self, path: Option<&str>, staged: bool) -> Result<Diff, GitError> {
        let odb = self.odb()?;
        let index = self.index()?;
        let head = if staged {
            self.head_tree(&odb)?
        } else {
            BTreeMap::new()
        };
        let mut text = String::new();
        let paths: Vec<String> = match path {
            Some(path) => vec![path.to_string()],
            None => {
                let mut all: Vec<String> = index.entries.iter().map(|e| e.path.clone()).collect();
                if staged {
                    all.extend(head.keys().cloned());
                }
                all.sort();
                all.dedup();
                all
            }
        };
        for path in paths {
            let (old, new) = if staged {
                let old = head.get(&path).map(|(oid, _)| *oid);
                let new = index.find(&path).map(|entry| entry.oid);
                (old, new)
            } else {
                let old = index.find(&path).map(|entry| entry.oid);
                let new = {
                    let full = self.worktree.join(&path);
                    if fs::symlink_metadata(&full).is_ok() {
                        let (bytes, _) = read_blob(&full)?;
                        Some(odb.write(Kind::Blob, &bytes)?)
                    } else {
                        None
                    }
                };
                (old, new)
            };
            if old == new {
                continue;
            }
            let read = |oid: Option<Oid>| -> Vec<u8> {
                oid.and_then(|oid| odb.read(&oid).ok().map(|(_, data)| data))
                    .unwrap_or_default()
            };
            let old_bytes = old.map(|_| read(old)).unwrap_or_default();
            let new_bytes = new.map(|_| read(new)).unwrap_or_default();
            text.push_str(&render_file_diff(
                &path,
                old.map(|_| old_bytes.as_slice()),
                new.map(|_| new_bytes.as_slice()),
            ));
        }
        Ok(diff::parse(&text))
    }

    pub fn show(&self, rev: &str, only: Option<&str>) -> Result<Diff, GitError> {
        let odb = self.odb()?;
        let oid = self.resolve_rev(rev)?;
        let commit = self.commit_object(&oid)?;
        let new = self.flatten_tree(&odb, &commit.tree)?;
        let old = match commit.parents.first() {
            Some(parent) => self.commit_tree(&odb, parent)?,
            None => BTreeMap::new(),
        };
        let mut text = String::new();
        for (path, (new_oid, _)) in &new {
            if let Some(only) = only {
                if path != only {
                    continue;
                }
            }
            let old_oid = old.get(path).map(|(oid, _)| *oid);
            if old_oid == Some(*new_oid) {
                continue;
            }
            let read = |oid: Oid| {
                odb.read(&oid)
                    .ok()
                    .map(|(_, data)| data)
                    .unwrap_or_default()
            };
            let old_bytes = old_oid.map(read);
            let new_bytes = read(*new_oid);
            text.push_str(&render_file_diff(
                path,
                old_bytes.as_deref(),
                Some(&new_bytes),
            ));
        }
        Ok(diff::parse(&text))
    }

    pub fn commit_files(&self, rev: &str) -> Result<Vec<String>, GitError> {
        let odb = self.odb()?;
        let oid = self.resolve_rev(rev)?;
        let commit = self.commit_object(&oid)?;
        let new = self.flatten_tree(&odb, &commit.tree)?;
        let old = match commit.parents.first() {
            Some(parent) => self.commit_tree(&odb, parent)?,
            None => BTreeMap::new(),
        };
        let mut out = Vec::new();
        for (path, (new_oid, _)) in &new {
            if old.get(path).map(|(oid, _)| oid) != Some(new_oid) {
                out.push(path.clone());
            }
        }
        for path in old.keys() {
            if !new.contains_key(path) {
                out.push(path.clone());
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    // --------------------------------------------------------------- staging

    pub fn stage(&self, paths: &[String]) -> Result<(), GitError> {
        let odb = self.odb()?;
        let mut index = self.index()?;
        for path in paths {
            let full = self.worktree.join(path);
            match fs::symlink_metadata(&full) {
                Ok(metadata) => {
                    let (bytes, mode) = read_blob(&full)?;
                    let oid = odb.write(Kind::Blob, &bytes)?;
                    let (mtime, nanos) = mtime_of(&metadata);
                    index.insert(Entry {
                        path: path.clone(),
                        oid,
                        mode,
                        stage: 0,
                        mtime,
                        mtime_nanos: nanos,
                        size: bytes.len() as u32,
                    });
                }
                Err(_) => index.remove(path),
            }
        }
        index.write(&self.git_dir)
    }

    pub fn unstage(&self, paths: &[String]) -> Result<(), GitError> {
        let odb = self.odb()?;
        let mut index = self.index()?;
        let head = self.head_tree(&odb)?;
        for path in paths {
            match head.get(path) {
                Some((oid, mode)) => index.insert(Entry {
                    path: path.clone(),
                    oid: *oid,
                    mode: *mode,
                    stage: 0,
                    mtime: 0,
                    mtime_nanos: 0,
                    size: 0,
                }),
                None => index.remove(path),
            }
        }
        index.write(&self.git_dir)
    }

    pub fn discard(&self, tracked: &[String], untracked: &[String]) -> Result<(), GitError> {
        let odb = self.odb()?;
        let index = self.index()?;
        for path in tracked {
            let Some(entry) = index.find(path) else {
                continue;
            };
            let (_, data) = odb.read(&entry.oid)?;
            let full = self.worktree.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&full, data)?;
        }
        for path in untracked {
            let full = self.worktree.join(path);
            let _ = fs::remove_file(&full);
            let mut parent = full.parent();
            while let Some(dir) = parent {
                if dir == self.worktree {
                    break;
                }
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                parent = dir.parent();
            }
        }
        Ok(())
    }

    pub fn commit(&self, message: &str, amend: bool) -> Result<String, GitError> {
        if message.trim().is_empty() {
            return Err(GitError::Parse("empty commit message".into()));
        }
        let odb = self.odb()?;
        let index = self.index()?;
        let tree = self.write_tree(&odb, &index)?;
        let config = self.config();
        let name = config
            .get("user", None, "name")
            .unwrap_or_else(|| "AsCode".to_string());
        let email = config
            .get("user", None, "email")
            .unwrap_or_else(|| "ascode@localhost".to_string());
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut parents: Vec<Oid> = Vec::new();
        if let Some(head) = self.head_oid() {
            let commit = self.commit_object(&head)?;
            if amend {
                parents = commit.parents;
            } else {
                parents.push(head);
            }
        }
        let mut body = String::new();
        body.push_str(&format!("tree {}\n", hex(&tree)));
        for parent in &parents {
            body.push_str(&format!("parent {}\n", hex(parent)));
        }
        let who = format!("{name} <{email}> {time} +0000");
        body.push_str(&format!("author {who}\ncommitter {who}\n\n"));
        body.push_str(message.trim_end());
        body.push('\n');
        let oid = odb.write(Kind::Commit, body.as_bytes())?;

        let ref_name = self
            .head_ref()
            .unwrap_or_else(|| "refs/heads/main".to_string());
        let target = self.git_dir.join(&ref_name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, format!("{}\n", hex(&oid)))?;
        if self.head_ref().is_none() {
            fs::write(self.git_dir.join("HEAD"), format!("ref: {ref_name}\n"))?;
        }
        Ok(hex(&oid)[..7].to_string())
    }

    fn write_tree(&self, odb: &Odb, index: &Index) -> Result<Oid, GitError> {
        // group entries by first path component, then recurse
        let mut files: Vec<(Vec<String>, Oid, u32)> = index
            .entries
            .iter()
            .filter(|entry| !entry.is_conflict())
            .map(|entry| {
                (
                    entry
                        .path
                        .split('/')
                        .map(str::to_string)
                        .collect::<Vec<String>>(),
                    entry.oid,
                    entry.mode,
                )
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        write_tree_level(odb, &files)
    }
}

fn write_tree_level(odb: &Odb, files: &[(Vec<String>, Oid, u32)]) -> Result<Oid, GitError> {
    let mut entries: Vec<(String, Oid, u32)> = Vec::new();
    let mut index = 0usize;
    while index < files.len() {
        let (components, oid, mode) = &files[index];
        let name = components.first().cloned().unwrap_or_default();
        let nested: Vec<(Vec<String>, Oid, u32)> = files[index..]
            .iter()
            .take_while(|(other, _, _)| other.first() == components.first())
            .map(|(rest, oid, mode)| (rest[1..].to_vec(), *oid, *mode))
            .collect();
        if nested.len() == 1 && nested[0].0.is_empty() {
            entries.push((name, *oid, *mode));
        } else {
            let subtree = write_tree_level(odb, &nested)?;
            entries.push((name, subtree, 0o040000));
        }
        index += nested.len();
    }
    let mut data = Vec::new();
    for (name, oid, mode) in &entries {
        data.extend_from_slice(format!("{mode:o} {name}\0").as_bytes());
        data.extend_from_slice(oid);
    }
    odb.write(Kind::Tree, &data)
}

fn collect_refs(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Oid>) -> Result<(), GitError> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            collect_refs(&path, &full, out)?;
        } else if let Ok(text) = fs::read_to_string(&path) {
            if let Some(oid) = sha1::unhex(text.trim()) {
                out.insert(full, oid);
            }
        }
    }
    Ok(())
}

enum WorktreeState {
    Same,
    Modified,
    Deleted,
    TypeChanged,
    Skip,
}

/// Bytes to hash for a file: the link target for symlinks, the file otherwise.
fn read_blob(path: &Path) -> Result<(Vec<u8>, u32), GitError> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(path)?;
        Ok((target.to_string_lossy().as_bytes().to_vec(), 0o120000))
    } else {
        let executable = is_executable(&metadata);
        Ok((
            fs::read(path)?,
            if executable { 0o100755 } else { 0o100644 },
        ))
    }
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &fs::Metadata) -> bool {
    false
}

fn mtime_of(metadata: &fs::Metadata) -> (u32, u32) {
    match metadata.modified() {
        Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(duration) => (duration.as_secs() as u32, duration.subsec_nanos()),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

/// Put blob bytes back on disk with the mode the tree recorded.
fn write_blob(path: &Path, data: &[u8], mode: u32) -> Result<(), GitError> {
    if mode & 0o170000 == 0o120000 {
        let _ = fs::remove_file(path);
        #[cfg(unix)]
        {
            let target = String::from_utf8_lossy(data).to_string();
            std::os::unix::fs::symlink(target, path)?;
        }
        return Ok(());
    }
    fs::write(path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = mode & 0o111 != 0;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(if executable { 0o755 } else { 0o644 });
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

fn blob_bytes(data: &[u8]) -> Vec<u8> {
    let mut raw = format!("blob {}\0", data.len()).into_bytes();
    raw.extend_from_slice(data);
    raw
}

pub struct CommitObject {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub time: i64,
    pub message: String,
}

fn parse_commit(data: &[u8]) -> CommitObject {
    let text = String::from_utf8_lossy(data);
    let (headers, message) = match text.split_once("\n\n") {
        Some((headers, message)) => (headers, message),
        None => (text.as_ref(), ""),
    };
    let mut tree = [0u8; 20];
    let mut parents = Vec::new();
    let mut author = String::new();
    let mut time = 0i64;
    for line in headers.lines() {
        if let Some(rest) = line.strip_prefix("tree ") {
            if let Some(oid) = sha1::unhex(rest.trim()) {
                tree = oid;
            }
        } else if let Some(rest) = line.strip_prefix("parent ") {
            if let Some(oid) = sha1::unhex(rest.trim()) {
                parents.push(oid);
            }
        } else if let Some(rest) = line.strip_prefix("author ") {
            let mut parts = rest.rsplitn(3, ' ');
            let _zone = parts.next();
            time = parts.next().and_then(|t| t.parse().ok()).unwrap_or(0);
            author = parts
                .next()
                .map(|name| name.trim_end_matches('<').trim().to_string())
                .unwrap_or_default();
        }
    }
    CommitObject {
        tree,
        parents,
        author,
        time,
        message: message.to_string(),
    }
}

// --------------------------------------------------------------------- config

struct Config {
    entries: Vec<(String, Option<String>, String, String)>,
}

impl Config {
    fn read(path: &Path) -> Config {
        let mut entries = Vec::new();
        let Ok(text) = fs::read_to_string(path) else {
            return Config { entries };
        };
        let mut section = String::new();
        let mut subsection: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                match header.split_once(' ') {
                    Some((name, rest)) => {
                        section = name.to_lowercase();
                        subsection = Some(rest.trim().trim_matches('"').to_string());
                    }
                    None => {
                        section = header.to_lowercase();
                        subsection = None;
                    }
                }
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                entries.push((
                    section.clone(),
                    subsection.clone(),
                    key.trim().to_lowercase(),
                    value.trim().trim_matches('"').to_string(),
                ));
            }
        }
        Config { entries }
    }

    fn get(&self, section: &str, subsection: Option<&str>, key: &str) -> Option<String> {
        self.entries
            .iter()
            .rev()
            .find(|(s, sub, k, _)| s == section && k == key && sub.as_deref() == subsection)
            .map(|(_, _, _, value)| value.clone())
    }

    /// `origin/main` when the branch tracks an upstream.
    fn upstream(&self, branch: &str) -> Option<String> {
        let remote = self.get("branch", Some(branch), "remote")?;
        let merge = self.get("branch", Some(branch), "merge")?;
        let name = merge.trim_start_matches("refs/heads/");
        Some(if remote == "." {
            name.to_string()
        } else {
            format!("{remote}/{name}")
        })
    }
}

// ------------------------------------------------------------------ diff text

/// Build a unified diff for one file, in the form `diff::parse` understands.
fn render_file_diff(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> String {
    let mut out = String::new();
    let old_path = if old.is_some() {
        format!("a/{path}")
    } else {
        "/dev/null".to_string()
    };
    let new_path = if new.is_some() {
        format!("b/{path}")
    } else {
        "/dev/null".to_string()
    };
    out.push_str(&format!("diff --git a/{path} b/{path}\n"));
    let old_bytes = old.unwrap_or(&[]);
    let new_bytes = new.unwrap_or(&[]);
    if looks_binary(old_bytes) || looks_binary(new_bytes) {
        out.push_str(&format!("Binary files {old_path} and {new_path} differ\n"));
        return out;
    }
    out.push_str(&format!("--- {old_path}\n+++ {new_path}\n"));
    let old_text = String::from_utf8_lossy(old_bytes);
    let new_text = String::from_utf8_lossy(new_bytes);
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    for hunk in hunks(&old_lines, &new_lines) {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            hunk.old_start, hunk.old_len, hunk.new_start, hunk.new_len
        ));
        for line in &hunk.lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn looks_binary(data: &[u8]) -> bool {
    data.iter().take(8000).any(|byte| *byte == 0)
}

struct TextHunk {
    old_start: u32,
    old_len: u32,
    new_start: u32,
    new_len: u32,
    lines: Vec<String>,
}

const CONTEXT: usize = 3;

fn hunks(old: &[&str], new: &[&str]) -> Vec<TextHunk> {
    let ops = myers(old, new).unwrap_or_else(|| {
        let mut ops = vec![Op::Delete; old.len()];
        ops.extend(std::iter::repeat(Op::Insert).take(new.len()));
        ops
    });
    let mut old_at = vec![0usize; ops.len() + 1];
    let mut new_at = vec![0usize; ops.len() + 1];
    let (mut oi, mut ni) = (0usize, 0usize);
    for (index, op) in ops.iter().enumerate() {
        old_at[index] = oi;
        new_at[index] = ni;
        match op {
            Op::Keep => {
                oi += 1;
                ni += 1;
            }
            Op::Delete => oi += 1,
            Op::Insert => ni += 1,
        }
    }
    old_at[ops.len()] = oi;
    new_at[ops.len()] = ni;

    let mut out = Vec::new();
    let mut index = 0usize;
    while index < ops.len() {
        if ops[index] == Op::Keep {
            index += 1;
            continue;
        }
        let start = index.saturating_sub(CONTEXT);
        let mut last_change = index;
        let mut end = index;
        while end < ops.len() && end - last_change <= CONTEXT {
            if ops[end] != Op::Keep {
                last_change = end;
            }
            end += 1;
        }
        let end = (last_change + CONTEXT + 1).min(ops.len());
        let mut lines = Vec::new();
        for (offset, op) in ops[start..end].iter().enumerate() {
            let position = start + offset;
            let text = match op {
                Op::Keep => old.get(old_at[position]).copied().unwrap_or(""),
                Op::Delete => old.get(old_at[position]).copied().unwrap_or(""),
                Op::Insert => new.get(new_at[position]).copied().unwrap_or(""),
            };
            let marker = match op {
                Op::Keep => ' ',
                Op::Delete => '-',
                Op::Insert => '+',
            };
            lines.push(format!("{marker}{text}"));
        }
        let old_len = (old_at[end] - old_at[start]) as u32;
        let new_len = (new_at[end] - new_at[start]) as u32;
        out.push(TextHunk {
            old_start: if old_len == 0 {
                old_at[start] as u32
            } else {
                old_at[start] as u32 + 1
            },
            old_len,
            new_start: if new_len == 0 {
                new_at[start] as u32
            } else {
                new_at[start] as u32 + 1
            },
            new_len,
            lines,
        });
        index = end;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Keep,
    Delete,
    Insert,
}

const MAX_EDIT_DISTANCE: usize = 4096;

/// Myers' greedy diff; `None` once the edit distance passes the budget.
fn myers(a: &[&str], b: &[&str]) -> Option<Vec<Op>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = (n + m) as usize;
    let offset = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max.min(MAX_EDIT_DISTANCE) as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let index = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[index - 1] < v[index + 1]) {
                v[index + 1]
            } else {
                v[index - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n && y >= m {
                return Some(backtrack(&trace, offset, x, y));
            }
            k += 2;
        }
    }
    None
}

fn backtrack(trace: &[Vec<isize>], offset: isize, x: isize, y: isize) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut x = x;
    let mut y = y;
    let last = trace.len() as isize - 1;
    for depth in (0..=last).rev() {
        let v = &trace[depth as usize];
        let k = x - y;
        let index = (k + offset) as usize;
        let previous = if k == -depth || (k != depth && v[index - 1] < v[index + 1]) {
            k + 1
        } else {
            k - 1
        };
        let previous_x = if depth == 0 {
            0
        } else {
            v[(previous + offset) as usize]
        };
        let previous_y = previous_x - previous;
        while x > previous_x && y > previous_y {
            ops.push(Op::Keep);
            x -= 1;
            y -= 1;
        }
        if depth > 0 {
            if x == previous_x {
                ops.push(Op::Insert);
                y -= 1;
            } else {
                ops.push(Op::Delete);
                x -= 1;
            }
        }
    }
    ops.reverse();
    ops
}
