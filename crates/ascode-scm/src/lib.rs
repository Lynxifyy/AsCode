//! Git source control: status, diffs, commits, branches and stashes.
//!
//! Everything goes through the `git` binary when there is one. Linking libgit2
//! would put a C library between the editor and every status refresh, and it
//! would have to be cross-compiled into the APK; shelling out to the user's own
//! git keeps the binary small and gives exactly the behaviour they already
//! know.
//!
//! Android has no `git`, so the same operations fall back to `native`, a
//! pure-Rust reader and writer for the on-disk format. Network operations
//! (fetch, push, clone) and blame still need the binary.

mod blame;
mod diff;
mod gutter;
mod merge;
mod native;
mod status;

pub use blame::BlameLine;
pub use diff::{Diff, DiffLine, DiffLineKind, FileDiff, Hunk};
pub use gutter::{LineChange, LineDecoration};
pub use merge::{conflict_at, conflicts, render, resolve, Choice, Conflict, Side};
pub use status::{ChangeKind, FileChange, Status};

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Debug)]
pub enum GitError {
    NotARepo,
    Io(std::io::Error),
    Failed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    Parse(String),
    /// The operation needs a `git` binary, which this platform does not have.
    Unsupported(&'static str),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotARepo => write!(f, "not a git repository"),
            GitError::Io(e) => write!(f, "git failed to start: {e}"),
            GitError::Failed {
                command,
                code,
                stderr,
            } => {
                let detail = stderr.trim();
                match code {
                    Some(code) if !detail.is_empty() => {
                        write!(f, "`{command}` exited {code}: {detail}")
                    }
                    Some(code) => write!(f, "`{command}` exited {code}"),
                    None => write!(f, "`{command}` was killed: {detail}"),
                }
            }
            GitError::Parse(m) => write!(f, "unexpected git output: {m}"),
            GitError::Unsupported(what) => write!(
                f,
                "{what} needs a git binary, which this platform does not have"
            ),
        }
    }
}

impl std::error::Error for GitError {}

impl From<std::io::Error> for GitError {
    fn from(e: std::io::Error) -> Self {
        GitError::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub head: String,
    pub upstream: Option<String>,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub time: i64,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    pub name: String,
    pub message: String,
}

/// A repository on disk. Cheap to clone; every call runs git, or the native
/// reader when there is no binary.
#[derive(Debug, Clone)]
pub struct Repo {
    root: PathBuf,
}

/// Whether a `git` binary can be run here. Probed once per process.
fn git_binary() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        Command::new("git")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    })
}

/// True when the platform has a usable `git`; the UI uses it to explain which
/// actions are unavailable.
pub fn has_git_binary() -> bool {
    git_binary()
}

impl Repo {
    /// Walk up from `start` looking for a work tree.
    pub fn discover(start: &Path) -> Option<Repo> {
        if !git_binary() {
            return native::NativeRepo::discover(start).map(|repo| Repo {
                root: repo.root().to_path_buf(),
            });
        }
        let out = Command::new("git")
            .args(["-c", "core.quotepath=false", "rev-parse", "--show-toplevel"])
            .current_dir(start)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if root.is_empty() {
            return None;
        }
        Some(Repo {
            root: PathBuf::from(root),
        })
    }

    pub fn open(root: &Path) -> Repo {
        Repo {
            root: root.to_path_buf(),
        }
    }

    /// Every repository the workspace root should show.
    ///
    /// The folder itself may be a repository, or it may be a container holding
    /// several (the common case on a phone: one app data folder, one project
    /// per subfolder). VS Code lists those in a picker instead of saying "no
    /// repository", and so do we.
    pub fn find_repos(root: &Path) -> Vec<Repo> {
        if let Some(repo) = Repo::discover(root) {
            return vec![repo];
        }
        let Ok(read) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut dirs: Vec<PathBuf> = read
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .filter(|path| {
                !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with('.'))
            })
            .collect();
        dirs.sort();
        dirs.into_iter()
            .filter(|dir| dir.join(".git").exists())
            .map(|dir| Repo::open(&dir))
            .collect()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn native(&self) -> native::NativeRepo {
        native::NativeRepo::open(&self.root)
    }

    /// Path relative to the work tree, for display and pathspecs.
    pub fn relative(&self, path: &Path) -> Option<String> {
        let path = path.canonicalize().ok()?;
        let root = self.root.canonicalize().ok()?;
        let rel = path.strip_prefix(&root).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.root)
            .args(["-c", "core.quotepath=false", "-c", "color.ui=false"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("LC_ALL", "C");
        command
    }

    fn git_bytes(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let out = self.command(args).output()?;
        if !out.status.success() {
            return Err(GitError::Failed {
                command: format!("git {}", args.join(" ")),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            });
        }
        Ok(out.stdout)
    }

    fn git(&self, args: &[&str]) -> Result<String, GitError> {
        Ok(String::from_utf8_lossy(&self.git_bytes(args)?).to_string())
    }

    /// Run a git command and return its trimmed first line.
    fn git_line(&self, args: &[&str]) -> Result<String, GitError> {
        Ok(self.git(args)?.lines().next().unwrap_or("").to_string())
    }

    pub fn status(&self) -> Result<Status, GitError> {
        if !git_binary() {
            return self.native().status();
        }
        let bytes = self.git_bytes(&[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "-z",
        ])?;
        Ok(status::parse(&bytes))
    }

    pub fn current_branch(&self) -> Result<String, GitError> {
        if !git_binary() {
            return self.native().current_branch();
        }
        let name = self.git_line(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        Ok(if name == "HEAD" {
            "detached".to_string()
        } else {
            name
        })
    }

    pub fn branches(&self) -> Result<Vec<Branch>, GitError> {
        if !git_binary() {
            return self.native().branches();
        }
        let out = self.git(&[
            "for-each-ref",
            "--format=%(refname:short)%00%(objectname:short)%00%(upstream:short)%00%(HEAD)",
            "refs/heads",
        ])?;
        let mut branches = Vec::new();
        for line in out.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = line.split('\0');
            let name = parts.next().unwrap_or("").to_string();
            let head = parts.next().unwrap_or("").to_string();
            let upstream = parts.next().unwrap_or("");
            let marker = parts.next().unwrap_or("");
            branches.push(Branch {
                name,
                head,
                upstream: if upstream.is_empty() {
                    None
                } else {
                    Some(upstream.to_string())
                },
                current: marker.trim() == "*",
            });
        }
        branches.sort_by(|a, b| b.current.cmp(&a.current).then(a.name.cmp(&b.name)));
        Ok(branches)
    }

    pub fn checkout(&self, name: &str) -> Result<(), GitError> {
        if !git_binary() {
            return self.native().checkout(name);
        }
        self.git(&["checkout", name])?;
        Ok(())
    }

    /// Create a repository in `root` without needing a git binary.
    pub fn init(root: &Path) -> Result<Repo, GitError> {
        native::NativeRepo::init(root)?;
        Ok(Repo {
            root: root.to_path_buf(),
        })
    }

    pub fn create_branch(&self, name: &str) -> Result<(), GitError> {
        if !git_binary() {
            return self.native().create_branch(name);
        }
        self.git(&["checkout", "-b", name])?;
        Ok(())
    }

    pub fn log(&self, limit: usize) -> Result<Vec<Commit>, GitError> {
        if !git_binary() {
            return self.native().log(limit);
        }
        let count = format!("-n{}", limit.max(1));
        let out = self.git(&["log", &count, "--format=%h%x00%an%x00%at%x00%s"])?;
        let mut commits = Vec::new();
        for line in out.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = line.split('\0');
            commits.push(Commit {
                hash: parts.next().unwrap_or("").to_string(),
                author: parts.next().unwrap_or("").to_string(),
                time: parts.next().unwrap_or("0").parse().unwrap_or(0),
                subject: parts.next().unwrap_or("").to_string(),
            });
        }
        Ok(commits)
    }

    pub fn diff(&self, path: Option<&str>, staged: bool) -> Result<Diff, GitError> {
        if !git_binary() {
            return self.native().diff(path, staged);
        }
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", "-U3"];
        if staged {
            args.push("--cached");
        }
        if let Some(path) = path {
            args.push("--");
            args.push(path);
        }
        let text = self.git(&args)?;
        Ok(diff::parse(&text))
    }

    /// Apply one or more hunks of `file` to the index, or with `reverse`
    /// remove them from the index again (unstage).
    ///
    /// The patch is rebuilt from the parsed diff, so only the chosen hunks
    /// move and the working tree is untouched.
    pub fn apply_hunks(
        &self,
        file: &FileDiff,
        hunks: &[usize],
        reverse: bool,
    ) -> Result<(), GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Staging a single hunk"));
        }
        if hunks.is_empty() {
            return Ok(());
        }
        let patch = file.patch(hunks);
        let mut args = vec!["apply", "--cached", "--recount", "--whitespace=nowarn"];
        if reverse {
            args.push("--reverse");
        }
        args.push("-");
        let mut child = self
            .command(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin.write_all(patch.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(GitError::Failed {
                command: format!("git {}", args.join(" ")),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            });
        }
        Ok(())
    }

    /// Line decorations for the editor gutter. Unstaged edits are compared
    /// against the index; a file whose only change is staged falls back to the
    /// staged diff so the markers do not disappear the moment it is staged.
    pub fn gutter(&self, path: &str) -> Result<Vec<LineDecoration>, GitError> {
        let unstaged = self.diff(Some(path), false)?;
        if !unstaged.is_empty() {
            return Ok(gutter::decorations(&unstaged));
        }
        let staged = self.diff(Some(path), true)?;
        Ok(gutter::decorations(&staged))
    }

    /// Diff of a commit against its parent, optionally limited to one path.
    pub fn show(&self, rev: &str, path: Option<&str>) -> Result<Diff, GitError> {
        if !git_binary() {
            return self.native().show(rev, path);
        }
        let mut args = vec![
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "-U3",
            rev,
        ];
        if let Some(path) = path {
            args.push("--");
            args.push(path);
        }
        let text = self.git(&args)?;
        Ok(diff::parse(&text))
    }

    pub fn stage(&self, paths: &[String]) -> Result<(), GitError> {
        if !git_binary() {
            return self.native().stage(paths);
        }
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add", "--"];
        args.extend(paths.iter().map(|p| p.as_str()));
        self.git(&args)?;
        Ok(())
    }

    pub fn unstage(&self, paths: &[String]) -> Result<(), GitError> {
        if !git_binary() {
            return self.native().unstage(paths);
        }
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["restore", "--staged", "--"];
        args.extend(paths.iter().map(|p| p.as_str()));
        self.git(&args)?;
        Ok(())
    }

    /// Throw away work tree changes. Untracked files are deleted.
    pub fn discard(&self, tracked: &[String], untracked: &[String]) -> Result<(), GitError> {
        if !git_binary() {
            return self.native().discard(tracked, untracked);
        }
        if !tracked.is_empty() {
            let mut args = vec!["restore", "--"];
            args.extend(tracked.iter().map(|p| p.as_str()));
            self.git(&args)?;
        }
        if !untracked.is_empty() {
            let mut args = vec!["clean", "-f", "--"];
            args.extend(untracked.iter().map(|p| p.as_str()));
            self.git(&args)?;
        }
        Ok(())
    }

    pub fn commit(&self, message: &str, amend: bool) -> Result<String, GitError> {
        if !git_binary() {
            return self.native().commit(message, amend);
        }
        if message.trim().is_empty() {
            return Err(GitError::Parse("empty commit message".into()));
        }
        let mut args = vec!["commit", "-m", message];
        if amend {
            args.push("--amend");
        }
        self.git(&args)?;
        self.git_line(&["rev-parse", "--short", "HEAD"])
    }

    pub fn stash_push(&self, message: Option<&str>) -> Result<(), GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Stashing"));
        }
        let mut args = vec!["stash", "push", "--include-untracked"];
        if let Some(message) = message {
            args.push("-m");
            args.push(message);
        }
        self.git(&args)?;
        Ok(())
    }

    pub fn stash_list(&self) -> Result<Vec<Stash>, GitError> {
        if !git_binary() {
            return Ok(Vec::new());
        }
        let out = self.git(&["stash", "list", "--format=%gd%x00%s"])?;
        let mut stashes = Vec::new();
        for line in out.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = line.split('\0');
            stashes.push(Stash {
                name: parts.next().unwrap_or("").to_string(),
                message: parts.next().unwrap_or("").to_string(),
            });
        }
        Ok(stashes)
    }

    pub fn stash_pop(&self, index: usize) -> Result<(), GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Popping a stash"));
        }
        let reference = format!("stash@{{{index}}}");
        self.git(&["stash", "pop", &reference])?;
        Ok(())
    }

    pub fn blame(&self, path: &str) -> Result<Vec<BlameLine>, GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Blame"));
        }
        let out = self.git(&["blame", "--line-porcelain", "--", path])?;
        Ok(blame::parse(&out))
    }

    /// `(ahead, behind)` relative to the upstream, when one is configured.
    pub fn ahead_behind(&self) -> Option<(u32, u32)> {
        if !git_binary() {
            return None;
        }
        let out = self
            .git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
            .ok()?;
        let mut parts = out.split_whitespace();
        let ahead = parts.next()?.parse().ok()?;
        let behind = parts.next()?.parse().ok()?;
        Some((ahead, behind))
    }

    /// The URL of `origin`, if the repository has one.
    pub fn remote_url(&self) -> Option<String> {
        if !git_binary() {
            return self.native().remote_url();
        }
        self.git(&["remote", "get-url", "origin"])
            .ok()
            .map(|out| out.trim().to_string())
            .filter(|url| !url.is_empty())
    }

    /// Push the current branch. When `url` is given it is used for this one
    /// command only, so a token never lands in `.git/config`.
    pub fn push(&self, url: Option<&str>) -> Result<String, GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Pushing"));
        }
        let branch = self.current_branch()?;
        let mut args = vec!["push".to_string(), "--set-upstream".to_string()];
        match url {
            Some(url) => {
                args.push(url.to_string());
                args.push(branch.clone());
            }
            None => args.push("HEAD".to_string()),
        }
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        self.git(&borrowed)?;
        Ok(format!("Pushed {branch}"))
    }

    /// Fast-forward the current branch from its upstream.
    pub fn pull(&self) -> Result<String, GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Pulling"));
        }
        let branch = self.current_branch()?;
        self.git(&["pull", "--ff-only"])?;
        Ok(format!("Pulled {branch}"))
    }

    /// `git clone <url>` into `into`, returning the new directory.
    pub fn clone(url: &str, into: &Path) -> Result<PathBuf, GitError> {
        if !git_binary() {
            return Err(GitError::Unsupported("Cloning"));
        }
        let name = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("repository")
            .trim_end_matches(".git")
            .to_string();
        let target = into.join(&name);
        let output = Command::new("git")
            .args(["clone", "--progress", url, &target.to_string_lossy()])
            .current_dir(into)
            .output()
            .map_err(GitError::Io)?;
        if !output.status.success() {
            return Err(GitError::Failed {
                command: format!("git clone {url}"),
                code: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(target)
    }

    /// The files a commit touched, for the timeline list.
    pub fn commit_files(&self, rev: &str) -> Result<Vec<String>, GitError> {
        if !git_binary() {
            return self.native().commit_files(rev);
        }
        let out = self.git(&["show", "--name-only", "--format=", rev])?;
        Ok(out
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.to_string())
            .collect())
    }
}

#[cfg(test)]
mod tests;
