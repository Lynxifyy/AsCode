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
fn gutter_marks_modified_and_added_lines() {
    let fixture = Fixture::new("gutter-unstaged");
    fixture.write("a.txt", "one\ntwo\nthree\n");
    fixture.commit_all("base");
    fixture.write("a.txt", "one\ntwo changed\nthree\nfour\n");

    let marks = fixture.repo.gutter("a.txt").unwrap();
    assert_eq!(
        marks,
        vec![
            LineDecoration {
                line: 1,
                kind: LineChange::Modified
            },
            LineDecoration {
                line: 3,
                kind: LineChange::Added
            },
        ]
    );
}

#[test]
fn gutter_falls_back_to_staged_changes() {
    let fixture = Fixture::new("gutter-staged");
    fixture.write("a.txt", "one\n");
    fixture.commit_all("base");
    fixture.write("a.txt", "one\ntwo\n");
    fixture.repo.stage(&["a.txt".into()]).unwrap();

    let marks = fixture.repo.gutter("a.txt").unwrap();
    assert_eq!(
        marks,
        vec![LineDecoration {
            line: 1,
            kind: LineChange::Added
        }]
    );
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

// ------------------------------------------------------------- native backend
//
// These run the pure-Rust reader against repositories written by real git, and
// check the answers agree. `NativeRepo` is used directly because `Repo` prefers
// the binary whenever one is on PATH.

mod native_backend {
    use super::*;
    use crate::native::NativeRepo;
    use std::process::Command;

    fn native(fixture: &Fixture) -> NativeRepo {
        NativeRepo::open(&fixture.dir)
    }

    fn status_paths(fixture: &Fixture, native: bool) -> (Vec<String>, Vec<String>, Vec<String>) {
        let status = if native {
            native_repo(fixture).status().expect("native status")
        } else {
            fixture.repo.status().expect("git status")
        };
        (
            Fixture::paths(&status.staged),
            Fixture::paths(&status.unstaged),
            Fixture::paths(&status.untracked),
        )
    }

    fn native_repo(fixture: &Fixture) -> NativeRepo {
        native(fixture)
    }

    #[test]
    fn status_matches_git() {
        let fixture = Fixture::new("native-status");
        fixture.write("kept.txt", "one\n");
        fixture.write("changed.txt", "before\n");
        fixture.write("gone.txt", "bye\n");
        fixture.write(".gitignore", "target/\n*.log\n");
        fixture.commit_all("initial");

        fixture.write("changed.txt", "after\n");
        fixture.write("added.txt", "new\n");
        fs::remove_file(fixture.dir.join("gone.txt")).expect("delete");
        fixture.write("target/build.out", "ignored\n");
        fixture.write("debug.log", "ignored\n");
        fixture.write("src/staged.rs", "fn staged() {}\n");
        fixture.git(&["add", "src/staged.rs"]);

        assert_eq!(status_paths(&fixture, true), status_paths(&fixture, false));

        let (staged, unstaged, untracked) = status_paths(&fixture, true);
        assert_eq!(staged, vec!["src/staged.rs".to_string()]);
        assert!(unstaged.contains(&"changed.txt".to_string()));
        assert!(unstaged.contains(&"gone.txt".to_string()));
        assert!(untracked.contains(&"added.txt".to_string()));
        assert!(!untracked.iter().any(|path| path.contains("target")));
        assert!(!untracked.iter().any(|path| path.ends_with(".log")));
    }

    #[test]
    fn log_and_branches_match_git() {
        let fixture = Fixture::new("native-log");
        fixture.write("a.txt", "1\n");
        fixture.commit_all("first");
        fixture.write("a.txt", "2\n");
        fixture.commit_all("second");
        fixture.git(&["branch", "feature"]);

        let native_log = native(&fixture).log(10).expect("native log");
        let git_log = fixture.git(&["log", "--format=%h%x00%s"]);
        let expected: Vec<(String, String)> = git_log
            .lines()
            .map(|line| {
                let (hash, subject) = line.split_once('\0').expect("hash and subject");
                (hash.to_string(), subject.to_string())
            })
            .collect();
        let got: Vec<(String, String)> = native_log
            .into_iter()
            .map(|commit| (commit.hash, commit.subject))
            .collect();
        assert_eq!(got, expected);
        assert_eq!(native(&fixture).current_branch().unwrap(), "main");

        let branches = native(&fixture).branches().expect("branches");
        let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"feature"));
        assert!(branches.iter().find(|b| b.name == "main").unwrap().current);
    }

    #[test]
    fn reads_objects_from_a_packfile() {
        let fixture = Fixture::new("native-pack");
        for index in 0..5 {
            fixture.write("file.txt", &format!("line {index}\n"));
            fixture.commit_all(&format!("commit {index}"));
        }
        fixture.git(&["gc", "--aggressive", "--prune=now"]);
        // The loose objects are gone; only the pack can answer.
        let objects = fixture.dir.join(".git/objects");
        assert!(fs::read_dir(objects.join("info")).is_ok());

        let log = native(&fixture).log(10).expect("log from pack");
        assert_eq!(log.len(), 5);
        assert_eq!(log[0].subject, "commit 4");

        fixture.write("file.txt", "changed\n");
        let status = native(&fixture).status().expect("status from pack");
        assert_eq!(
            Fixture::paths(&status.unstaged),
            vec!["file.txt".to_string()]
        );
    }

    #[test]
    fn diff_counts_match_numstat() {
        let fixture = Fixture::new("native-diff");
        let before: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        fixture.write("file.txt", &before);
        fixture.commit_all("base");

        let after = before
            .replace("line 3\n", "line three\n")
            .replace("line 10\n", "line ten\nline ten and a half\n");
        fixture.write("file.txt", &after);

        let diff = native(&fixture)
            .diff(Some("file.txt"), false)
            .expect("diff");
        let numstat = fixture.git(&["diff", "--numstat", "--", "file.txt"]);
        let mut parts = numstat.split_whitespace();
        let added: u32 = parts.next().unwrap().parse().unwrap();
        let removed: u32 = parts.next().unwrap().parse().unwrap();
        assert_eq!(diff.added(), added, "added lines");
        assert_eq!(diff.removed(), removed, "removed lines");
    }

    #[test]
    fn staged_diff_matches_git() {
        let fixture = Fixture::new("native-staged-diff");
        fixture.write("a.txt", "alpha\nbeta\n");
        fixture.write("b.txt", "keep\n");
        fixture.commit_all("base");
        fixture.write("a.txt", "alpha\nbeta\ngamma\n");
        fixture.git(&["add", "a.txt"]);

        let diff = native(&fixture).diff(None, true).expect("staged diff");
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].display_path(), "a.txt");
        assert_eq!(diff.added(), 1);
    }

    #[test]
    fn staging_and_committing_produce_a_repo_git_accepts() {
        let fixture = Fixture::new("native-commit");
        fixture.write("a.txt", "one\n");
        fixture.commit_all("base");

        fixture.write("a.txt", "one\ntwo\n");
        fixture.write("b.txt", "brand new\n");
        let repo = native(&fixture);
        repo.stage(&["a.txt".to_string(), "b.txt".to_string()])
            .expect("stage");

        let porcelain = fixture.git(&["status", "--porcelain"]);
        assert_eq!(porcelain.trim(), "M  a.txt\nA  b.txt");

        let hash = repo.commit("native commit", false).expect("commit");
        assert_eq!(hash.len(), 7);

        let porcelain = fixture.git(&["status", "--porcelain"]);
        assert!(porcelain.trim().is_empty(), "work tree clean: {porcelain}");
        assert_eq!(
            fixture.git(&["log", "-1", "--format=%s"]).trim(),
            "native commit"
        );
        let files = fixture.git(&["show", "--name-only", "--format=", "HEAD"]);
        let mut names: Vec<&str> = files.lines().filter(|l| !l.trim().is_empty()).collect();
        names.sort();
        assert_eq!(names, vec!["a.txt", "b.txt"]);
        // git itself can read the object we wrote
        assert_eq!(fixture.git(&["cat-file", "-p", "HEAD:a.txt"]), "one\ntwo\n");
    }

    /// Path lengths that land on every residue modulo eight: the index pads
    /// entries to eight bytes, and getting that wrong makes git reject the
    /// whole file.
    #[test]
    fn index_stays_readable_by_git_for_every_path_length() {
        let fixture = Fixture::new("native-index-align");
        let repo = native(&fixture);
        let mut paths = Vec::new();
        for length in 1..=20 {
            let name: String = "n".repeat(length);
            fixture.write(&name, "x\n");
            paths.push(name);
        }
        repo.stage(&paths).expect("stage");
        let listed = fixture.git(&["ls-files"]);
        assert_eq!(listed.lines().count(), 20, "{listed}");
        let porcelain = fixture.git(&["status", "--porcelain"]);
        assert!(
            porcelain.lines().all(|line| line.starts_with("A  ")),
            "{porcelain}"
        );
        repo.commit("many names", false).expect("commit");
        assert!(fixture.git(&["status", "--porcelain"]).trim().is_empty());
        assert_eq!(
            fixture
                .git(&["ls-tree", "-r", "--name-only", "HEAD"])
                .lines()
                .count(),
            20
        );
    }

    #[test]
    fn unstage_and_discard_restore_the_work_tree() {
        let fixture = Fixture::new("native-unstage");
        fixture.write("a.txt", "keep\n");
        fixture.commit_all("base");
        fixture.write("a.txt", "changed\n");
        fixture.write("loose.txt", "delete me\n");

        native(&fixture)
            .stage(&["a.txt".to_string()])
            .expect("stage");
        native(&fixture)
            .unstage(&["a.txt".to_string()])
            .expect("unstage");
        assert_eq!(fixture.git(&["diff", "--name-only"]).trim(), "a.txt");

        native(&fixture)
            .discard(&["a.txt".to_string()], &["loose.txt".to_string()])
            .expect("discard");
        assert_eq!(fixture.read("a.txt"), "keep\n");
        assert!(!fixture.dir.join("loose.txt").exists());
        assert!(fixture.git(&["status", "--porcelain"]).trim().is_empty());
    }

    #[test]
    fn show_and_commit_files_follow_the_history() {
        let fixture = Fixture::new("native-show");
        fixture.write("a.txt", "one\n");
        fixture.commit_all("first");
        fixture.write("a.txt", "one\ntwo\n");
        fixture.write("b.txt", "bee\n");
        let short = fixture.commit_all("second");

        let repo = native(&fixture);
        let files = repo.commit_files(&short).expect("commit files");
        let mut names: Vec<&str> = files.iter().map(String::as_str).collect();
        names.sort();
        assert_eq!(names, vec!["a.txt", "b.txt"]);

        let diff = repo.show(&short, Some("a.txt")).expect("show");
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.added(), 1);
        assert_eq!(diff.removed(), 0);
    }

    #[test]
    fn amend_keeps_a_single_parent() {
        let fixture = Fixture::new("native-amend");
        fixture.write("a.txt", "one\n");
        fixture.commit_all("first");
        fixture.write("a.txt", "two\n");
        native(&fixture)
            .stage(&["a.txt".to_string()])
            .expect("stage");
        native(&fixture).commit("amended", true).expect("amend");
        let parents = fixture.git(&["rev-list", "--count", "HEAD"]);
        assert_eq!(parents.trim(), "1");
        assert_eq!(fixture.git(&["log", "-1", "--format=%s"]).trim(), "amended");
    }

    #[test]
    fn remote_url_comes_from_the_config() {
        let fixture = Fixture::new("native-remote");
        fixture.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/example/repo.git",
        ]);
        assert_eq!(
            native(&fixture).remote_url().as_deref(),
            Some("https://github.com/example/repo.git")
        );
    }

    #[test]
    fn init_creates_a_repository_git_can_use() {
        let root = std::env::temp_dir().join(format!("ascode-init-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("dir");
        NativeRepo::init(&root).expect("init");
        assert!(root.join(".git/HEAD").is_file());

        let repo = NativeRepo::open(&root);
        assert_eq!(repo.current_branch().unwrap(), "main");
        fs::write(root.join("hello.txt"), "hi\n").expect("write");
        repo.stage(&["hello.txt".to_string()]).expect("stage");
        repo.commit("first", false).expect("commit");

        // Real git agrees this is a repository with one commit on main.
        let git = |args: &[&str]| -> String {
            let out = Command::new("git")
                .current_dir(&root)
                .args(args)
                .env("LC_ALL", "C")
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        assert_eq!(git(&["rev-parse", "--abbrev-ref", "HEAD"]).trim(), "main");
        assert_eq!(git(&["log", "--format=%s"]).trim(), "first");
        assert!(git(&["status", "--porcelain"]).trim().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn branches_can_be_created_and_checked_out() {
        let fixture = Fixture::new("native-branches");
        fixture.write("a.txt", "main version\n");
        fixture.commit_all("base");
        fixture.write("b.txt", "only on the feature branch\n");
        fixture.commit_all("feature work");
        fixture.git(&["branch", "feature"]);
        // Undo the second commit on main.
        fixture.git(&["reset", "--hard", "HEAD~1"]);

        let repo = native(&fixture);
        assert_eq!(fixture.read("a.txt"), "main version\n");
        repo.checkout("feature").expect("checkout feature");
        assert_eq!(repo.current_branch().unwrap(), "feature");
        assert!(fixture.dir.join("b.txt").is_file());
        assert!(fixture.git(&["status", "--porcelain"]).trim().is_empty());

        repo.checkout("main").expect("checkout main");
        assert!(!fixture.dir.join("b.txt").exists());
        assert!(fixture.git(&["status", "--porcelain"]).trim().is_empty());

        repo.create_branch("from-native").expect("create branch");
        let names = fixture.git(&["branch", "--format=%(refname:short)"]);
        assert!(names.lines().any(|line| line == "from-native"));
    }

    #[test]
    fn checkout_refuses_to_clobber_local_changes() {
        let fixture = Fixture::new("native-checkout-dirty");
        fixture.write("a.txt", "one\n");
        fixture.commit_all("base");
        fixture.git(&["branch", "other"]);
        fixture.write("a.txt", "unsaved\n");
        let error = native(&fixture).checkout("other").expect_err("refused");
        assert!(error.to_string().contains("commit or discard"));
        assert_eq!(fixture.read("a.txt"), "unsaved\n");
    }

    #[test]
    fn ignored_directories_are_pruned() {
        let fixture = Fixture::new("native-ignores");
        fixture.write(".gitignore", "node_modules/\nbuild\n");
        fixture.write("src/main.rs", "fn main() {}\n");
        fixture.commit_all("base");
        fixture.write("node_modules/left-pad/index.js", "x\n");
        fixture.write("build/out.o", "x\n");
        fixture.write("src/other.rs", "fn other() {}\n");
        let status = native(&fixture).status().expect("status");
        assert_eq!(
            Fixture::paths(&status.untracked),
            vec!["src/other.rs".to_string()]
        );
    }
}

#[test]
fn staging_one_hunk_leaves_the_other_in_the_working_tree() {
    let fixture = Fixture::new("hunk-stage");
    let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    fixture.write("a.txt", &base);
    fixture.git(&["add", "a.txt"]);
    fixture.git(&["commit", "-qm", "base"]);

    let mut edited: Vec<String> = base.lines().map(str::to_string).collect();
    edited[1] = "line 2 changed".to_string();
    edited[27] = "line 28 changed".to_string();
    fixture.write("a.txt", &format!("{}\n", edited.join("\n")));

    let diff = fixture.repo.diff(Some("a.txt"), false).expect("diff");
    assert_eq!(diff.files[0].hunks.len(), 2, "{:?}", diff.files[0]);
    fixture
        .repo
        .apply_hunks(&diff.files[0], &[0], false)
        .expect("stage first hunk");

    let staged = fixture.repo.diff(Some("a.txt"), true).expect("staged");
    let unstaged = fixture.repo.diff(Some("a.txt"), false).expect("unstaged");
    assert_eq!(staged.added(), 1);
    assert_eq!(unstaged.added(), 1);
    assert!(staged.files[0]
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.text.contains("line 2 changed")));
    assert!(unstaged.files[0]
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.text.contains("line 28 changed")));
}

#[test]
fn unstaging_one_hunk_returns_it_to_the_working_tree() {
    let fixture = Fixture::new("hunk-unstage");
    let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    fixture.write("a.txt", &base);
    fixture.git(&["add", "a.txt"]);
    fixture.git(&["commit", "-qm", "base"]);

    let mut edited: Vec<String> = base.lines().map(str::to_string).collect();
    edited[1] = "line 2 changed".to_string();
    edited[27] = "line 28 changed".to_string();
    fixture.write("a.txt", &format!("{}\n", edited.join("\n")));

    let diff = fixture.repo.diff(Some("a.txt"), false).expect("diff");
    let all: Vec<usize> = (0..diff.files[0].hunks.len()).collect();
    fixture
        .repo
        .apply_hunks(&diff.files[0], &all, false)
        .expect("stage both hunks");
    assert!(fixture
        .repo
        .diff(Some("a.txt"), false)
        .expect("clean tree")
        .is_empty());

    let staged = fixture.repo.diff(Some("a.txt"), true).expect("staged");
    assert_eq!(staged.files[0].hunks.len(), 2);
    fixture
        .repo
        .apply_hunks(&staged.files[0], &[0], true)
        .expect("unstage first hunk");

    let staged = fixture.repo.diff(Some("a.txt"), true).expect("staged");
    let work = fixture.repo.diff(Some("a.txt"), false).expect("worktree");
    assert_eq!(staged.added(), 1);
    assert_eq!(work.added(), 1);
    assert!(work.files[0]
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.text.contains("line 2 changed")));
}
