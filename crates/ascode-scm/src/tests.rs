use super::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A throwaway repository with a fixed identity, deleted on drop.
struct Fixture {
    dir: PathBuf,
    repo: Repo,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ascode-scm-{}-{}-{unique}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fixture dir");
        let fixture = Fixture {
            repo: Repo::open(&dir),
            dir,
        };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.git(&["config", "user.name", "AsCode Test"]);
        fixture.git(&["config", "user.email", "test@ascode.invalid"]);
        fixture.git(&["config", "commit.gpgsign", "false"]);
        fixture
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.dir.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(full, text).expect("write file");
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.join(path)).expect("read file")
    }

    fn commit_all(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "--short", "HEAD"])
            .trim()
            .to_string()
    }

    fn paths(changes: &[FileChange]) -> Vec<String> {
        changes.iter().map(|c| c.path.clone()).collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn discovers_the_work_tree_from_a_subdirectory() {
    let fixture = Fixture::new("discover");
    fixture.write("src/deep/file.rs", "fn main() {}\n");
    let nested = fixture.dir.join("src").join("deep");
    let found = Repo::discover(&nested).expect("repo discovered");
    assert_eq!(
        found.root().canonicalize().unwrap(),
        fixture.dir.canonicalize().unwrap()
    );
    assert!(Repo::discover(&std::env::temp_dir().join("definitely-not-a-repo")).is_none());
}

#[test]
fn status_moves_from_untracked_to_staged_to_clean() {
    let fixture = Fixture::new("status");
    fixture.write("a.txt", "one\n");

    let status = fixture.repo.status().unwrap();
    assert_eq!(Fixture::paths(&status.untracked), vec!["a.txt"]);
    assert!(status.staged.is_empty());
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(!status.is_clean());

    fixture.repo.stage(&["a.txt".into()]).unwrap();
    let status = fixture.repo.status().unwrap();
    assert_eq!(Fixture::paths(&status.staged), vec!["a.txt"]);
    assert_eq!(status.staged[0].kind, ChangeKind::Added);
    assert!(status.untracked.is_empty());

    let hash = fixture.repo.commit("first", false).unwrap();
    assert_eq!(hash.len(), 7);
    assert!(fixture.repo.status().unwrap().is_clean());
}

#[test]
fn log_lists_commits_newest_first() {
    let fixture = Fixture::new("log");
    fixture.write("a.txt", "one\n");
    let first = fixture.commit_all("first commit");
    fixture.write("a.txt", "one\ntwo\n");
    let second = fixture.commit_all("second commit");

    let log = fixture.repo.log(10).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].hash, second);
    assert_eq!(log[0].subject, "second commit");
    assert_eq!(log[1].hash, first);
    assert_eq!(log[0].author, "AsCode Test");
    assert!(log[0].time > 0);
}

#[test]
fn diff_parses_hunks_with_line_numbers() {
    let fixture = Fixture::new("diff");
    fixture.write("a.txt", "one\ntwo\nthree\n");
    fixture.commit_all("base");
    fixture.write("a.txt", "one\ntwo changed\nthree\nfour\n");

    let diff = fixture.repo.diff(None, false).unwrap();
    assert_eq!(diff.files.len(), 1);
    let file = &diff.files[0];
    assert_eq!(file.display_path(), "a.txt");
    assert_eq!(file.added(), 2);
    assert_eq!(file.removed(), 1);
    let hunk = &file.hunks[0];
    assert_eq!((hunk.old_start, hunk.new_start), (1, 1));
    let added: Vec<&DiffLine> = hunk
        .lines
        .iter()
        .filter(|l| l.kind == DiffLineKind::Add)
        .collect();
    assert_eq!(added[0].text, "two changed");
    assert_eq!(added[0].new_line, Some(2));
    assert_eq!(added[0].old_line, None);
    let removed: Vec<&DiffLine> = hunk
        .lines
        .iter()
        .filter(|l| l.kind == DiffLineKind::Remove)
        .collect();
    assert_eq!(removed[0].text, "two");
    assert_eq!(removed[0].old_line, Some(2));
}

#[test]
fn staged_diff_is_separate_from_work_tree_diff() {
    let fixture = Fixture::new("staged");
    fixture.write("a.txt", "one\n");
    fixture.commit_all("base");
    fixture.write("a.txt", "one\nstaged line\n");
    fixture.repo.stage(&["a.txt".into()]).unwrap();
    fixture.write("a.txt", "one\nstaged line\nwork tree line\n");

    let staged = fixture.repo.diff(None, true).unwrap();
    assert_eq!(staged.added(), 1);
    let work = fixture.repo.diff(None, false).unwrap();
    assert_eq!(work.added(), 1);
    assert!(work.files[0].hunks[0]
        .lines
        .iter()
        .any(|l| l.kind == DiffLineKind::Add && l.text == "work tree line"));

    fixture.repo.unstage(&["a.txt".into()]).unwrap();
    assert!(fixture.repo.diff(None, true).unwrap().is_empty());
    let status = fixture.repo.status().unwrap();
    assert_eq!(Fixture::paths(&status.unstaged), vec!["a.txt"]);
    assert!(status.staged.is_empty());
}

#[test]
fn renames_keep_the_original_path() {
    let fixture = Fixture::new("rename");
    fixture.write("old.txt", "content\n");
    fixture.commit_all("base");
    fixture.git(&["mv", "old.txt", "new.txt"]);

    let status = fixture.repo.status().unwrap();
    assert_eq!(status.staged.len(), 1);
    assert_eq!(status.staged[0].kind, ChangeKind::Renamed);
    assert_eq!(status.staged[0].path, "new.txt");
    assert_eq!(status.staged[0].original.as_deref(), Some("old.txt"));
}

#[test]
fn branches_can_be_created_and_switched() {
    let fixture = Fixture::new("branches");
    fixture.write("a.txt", "one\n");
    fixture.commit_all("base");

    fixture.repo.create_branch("feature").unwrap();
    assert_eq!(fixture.repo.current_branch().unwrap(), "feature");
    let branches = fixture.repo.branches().unwrap();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].name, "feature");
    assert!(branches[0].current);
    assert_eq!(branches[1].name, "main");

    fixture.repo.checkout("main").unwrap();
    assert_eq!(fixture.repo.current_branch().unwrap(), "main");
}

#[test]
fn stash_round_trips_work_tree_changes() {
    let fixture = Fixture::new("stash");
    fixture.write("a.txt", "one\n");
    fixture.commit_all("base");
    fixture.write("a.txt", "one\ntwo\n");
    fixture.write("untracked.txt", "new\n");

    fixture.repo.stash_push(Some("work in progress")).unwrap();
    assert!(fixture.repo.status().unwrap().is_clean());
    let stashes = fixture.repo.stash_list().unwrap();
    assert_eq!(stashes.len(), 1);
    assert!(stashes[0].message.contains("work in progress"));

    fixture.repo.stash_pop(0).unwrap();
    assert_eq!(fixture.read("a.txt"), "one\ntwo\n");
    assert_eq!(fixture.read("untracked.txt"), "new\n");
    assert!(fixture.repo.stash_list().unwrap().is_empty());
}

#[test]
fn blame_attributes_each_line() {
    let fixture = Fixture::new("blame");
    fixture.write("a.txt", "one\ntwo\n");
    let hash = fixture.commit_all("base");

    let blame = fixture.repo.blame("a.txt").unwrap();
    assert_eq!(blame.len(), 2);
    assert_eq!(blame[0].line, 1);
    assert_eq!(blame[0].text, "one");
    assert_eq!(blame[0].hash, hash);
    assert_eq!(blame[0].author, "AsCode Test");
    assert!(blame[0].time > 0);
    assert_eq!(blame[1].text, "two");
}

#[test]
fn discard_restores_tracked_files_and_removes_untracked_ones() {
    let fixture = Fixture::new("discard");
    fixture.write("tracked.txt", "original\n");
    fixture.commit_all("base");
    fixture.write("tracked.txt", "modified\n");
    fixture.write("scratch.txt", "junk\n");

    let status = fixture.repo.status().unwrap();
    assert_eq!(Fixture::paths(&status.unstaged), vec!["tracked.txt"]);
    assert_eq!(Fixture::paths(&status.untracked), vec!["scratch.txt"]);

    fixture
        .repo
        .discard(&["tracked.txt".into()], &["scratch.txt".into()])
        .unwrap();
    assert_eq!(fixture.read("tracked.txt"), "original\n");
    assert!(!fixture.dir.join("scratch.txt").exists());
    assert!(fixture.repo.status().unwrap().is_clean());
}

#[test]
fn commit_refuses_an_empty_message() {
    let fixture = Fixture::new("empty-message");
    fixture.write("a.txt", "one\n");
    fixture.repo.stage(&["a.txt".into()]).unwrap();
    let error = fixture.repo.commit("   ", false).unwrap_err();
    assert!(error.to_string().contains("empty commit message"));
}

#[test]
fn failures_surface_git_stderr() {
    let fixture = Fixture::new("errors");
    let error = fixture.repo.checkout("no-such-branch").unwrap_err();
    let text = error.to_string();
    assert!(text.contains("git checkout no-such-branch"), "{text}");
    assert!(text.contains("did not match"), "{text}");
}

#[test]
fn ahead_behind_is_absent_without_an_upstream() {
    let fixture = Fixture::new("ahead");
    fixture.write("a.txt", "one\n");
    fixture.commit_all("base");
    assert_eq!(fixture.repo.ahead_behind(), None);
}

#[test]
fn commit_files_lists_touched_paths() {
    let fixture = Fixture::new("files");
    fixture.write("a.txt", "one\n");
    fixture.write("dir/b.txt", "two\n");
    let hash = fixture.commit_all("base");
    let files = fixture.repo.commit_files(&hash).unwrap();
    assert_eq!(files, vec!["a.txt", "dir/b.txt"]);
}

#[test]
fn porcelain_v2_parser_handles_every_record_kind() {
    let raw = concat!(
        "# branch.oid 1234567\0",
        "# branch.head main\0",
        "# branch.upstream origin/main\0",
        "# branch.ab +2 -3\0",
        "1 .M N... 100644 100644 100644 abcdef1 abcdef1 src/modified.rs\0",
        "1 A. N... 000000 100644 100644 0000000 abcdef2 staged/added.rs\0",
        "2 R. N... 100644 100644 100644 abcdef3 abcdef3 R100 new/name.rs\0old/name.rs\0",
        "u UU N... 100644 100644 100644 100644 a b c conflicted.rs\0",
        "? untracked file.txt\0",
        "! ignored.log\0",
    );
    let status = super::status::parse(raw.as_bytes());
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (2, 3));
    assert_eq!(Fixture::paths(&status.unstaged), vec!["src/modified.rs"]);
    assert_eq!(
        Fixture::paths(&status.staged),
        vec!["staged/added.rs", "new/name.rs"]
    );
    assert_eq!(status.staged[1].kind, ChangeKind::Renamed);
    assert_eq!(status.staged[1].original.as_deref(), Some("old/name.rs"));
    assert_eq!(Fixture::paths(&status.conflicted), vec!["conflicted.rs"]);
    assert_eq!(
        Fixture::paths(&status.untracked),
        vec!["untracked file.txt"]
    );
    assert_eq!(status.total(), 5);
}

#[test]
fn diff_parser_handles_new_binary_and_rename_headers() {
    let text = concat!(
        "diff --git a/new.txt b/new.txt\n",
        "new file mode 100644\n",
        "index 0000000..e69de29\n",
        "--- /dev/null\n",
        "+++ b/new.txt\n",
        "@@ -0,0 +1,2 @@\n",
        "+hello\n",
        "+world\n",
        "\\ No newline at end of file\n",
        "diff --git a/logo.png b/logo.png\n",
        "Binary files a/logo.png and b/logo.png differ\n",
        "diff --git a/old.rs b/renamed.rs\n",
        "similarity index 100%\n",
        "rename from old.rs\n",
        "rename to renamed.rs\n",
    );
    let diff = super::diff::parse(text);
    assert_eq!(diff.files.len(), 3);
    assert_eq!(diff.files[0].old_path, "/dev/null");
    assert_eq!(diff.files[0].new_path, "new.txt");
    assert_eq!(diff.files[0].added(), 2);
    assert_eq!(diff.files[0].hunks[0].lines[2].kind, DiffLineKind::Marker);
    assert!(diff.files[1].binary);
    assert_eq!(diff.files[2].old_path, "old.rs");
    assert_eq!(diff.files[2].new_path, "renamed.rs");
    assert_eq!(diff.added(), 2);
}

#[test]
fn blame_parser_skips_headers_and_keeps_content() {
    let text = concat!(
        "abcdef0123456789abcdef0123456789abcdef01 1 1 2\n",
        "author Ada Lovelace\n",
        "author-mail <ada@example.com>\n",
        "author-time 1700000000\n",
        "author-tz +0000\n",
        "summary first\n",
        "filename a.txt\n",
        "\tfn main() {}\n",
        "abcdef0123456789abcdef0123456789abcdef01 2 2\n",
        "author Ada Lovelace\n",
        "author-time 1700000001\n",
        "summary first\n",
        "filename a.txt\n",
        "\tlet x = 1;\n",
    );
    let lines = super::blame::parse(text);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].hash, "abcdef0");
    assert_eq!(lines[0].author, "Ada Lovelace");
    assert_eq!(lines[0].time, 1_700_000_000);
    assert_eq!(lines[1].line, 2);
    assert_eq!(lines[1].text, "let x = 1;");
}
