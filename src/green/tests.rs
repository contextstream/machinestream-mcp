//! Last Green on real git checkouts in temporary folders.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::index::{FAILING_HOURS, KEEP_DAYS, KEEP_STATES};
use super::shelf::FORGET_DAYS;
use super::*;

pub struct Project {
    dir: tempfile::TempDir,
    pub root: PathBuf,
    pub store: GreenStore,
}

/// Every file below `dir` but git's own: its content (a link's target) and whether it is executable.
fn files_below(dir: &Path) -> BTreeMap<String, (Vec<u8>, bool)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .to_string();
            let kind = entry.file_type().unwrap();
            if name == ".git" {
                continue;
            }
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_symlink() {
                let target = fs::read_link(&path).unwrap();
                found.insert(name, (target.to_string_lossy().as_bytes().to_vec(), false));
            } else {
                found.insert(name, (fs::read(&path).unwrap(), executable(&path)));
            }
        }
    }
    found
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
pub fn set_executable(path: &Path, on: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if on { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
pub fn set_executable(_path: &Path, _on: bool) {}

impl Project {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let mut store = GreenStore::at(dir.path().join("green"));
        // However busy the machine is that runs the tests.
        store.record_limit = Duration::from_secs(60);
        let project = Self { store, root, dir };
        project.git(&["init", "-q", "-b", "main"]);
        project.git(&["config", "user.name", "Fixture"]);
        project.git(&["config", "user.email", "fixture@example.test"]);
        // Whatever this machine's git is set to.
        project.git(&["config", "core.autocrlf", "false"]);
        project.git(&["config", "commit.gpgsign", "false"]);
        project.write(".gitignore", "build/\n*.local\n");
        project.write("README.md", "# fixture\n");
        project.write("src/lib.rs", "one\n");
        project.write("src/old.rs", "old\n");
        project.write("run.sh", "#!/bin/sh\n");
        set_executable(&project.root.join("run.sh"), true);
        project.commit("start");
        project
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    pub fn write(&self, path: &str, text: &str) {
        let full = self.root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    pub fn remove(&self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
    }

    fn has(&self, path: &str) -> bool {
        fs::symlink_metadata(self.root.join(path)).is_ok()
    }

    /// Everything a person has in the repository apart from the files.
    pub fn repository(&self) -> (Vec<u8>, String, usize, String, String) {
        (
            fs::read(self.root.join(".git/index")).unwrap(),
            self.git(&["for-each-ref"]),
            files_below(&self.root.join(".git/objects")).len(),
            self.git(&["stash", "list"]),
            self.git(&["rev-parse", "HEAD"]),
        )
    }

    /// A check of the files as they are now that comes out with `exit`.
    pub async fn check(&self, command: &str, exit: i32) -> Option<LastPassed> {
        self.checks(&[(command, exit)]).await.remove(0)
    }

    pub async fn checks(&self, ran: &[(&str, i32)]) -> Vec<Option<LastPassed>> {
        let snapshot = CheckoutSnapshot::capture(&self.root).await.unwrap();
        let head = Head::read(&self.root).await;
        let nothing = Beside::default();
        let ran: Vec<Ran<'_>> = ran
            .iter()
            .map(|(command, exit)| Ran {
                command,
                cwd: "",
                exit: *exit,
                run_id: "20260101-000000-abcd",
                beside: &nothing,
                cached: false,
                limit: None,
            })
            .collect();
        self.store.record(&snapshot, &head, &ran).await
    }

    async fn look(&self) -> Look {
        self.store
            .look(&self.root, &Ask::default(), None)
            .await
            .unwrap()
    }

    async fn restore(&self) -> Restored {
        self.store
            .restore(&self.root, &Ask::default())
            .await
            .unwrap()
    }

    fn index(&self) -> Index {
        self.shelf().load()
    }

    pub fn shelf(&self) -> Shelf {
        let root = PathBuf::from(self.git(&["rev-parse", "--show-toplevel"]).trim());
        shelf_for(self.store.dir(), &root)
    }

    async fn line(&self) -> Line {
        let repo = Repo::open(&self.root).await.unwrap();
        Line::of(&repo, Head::read(&self.root).await, &self.index()).await
    }

    /// Whether any kept content holds `text`.
    fn keeps(&self, text: &str) -> bool {
        let output = std::process::Command::new("git")
            .args(["cat-file", "--batch-all-objects", "--batch"])
            .current_dir(&self.root)
            .env("GIT_OBJECT_DIRECTORY", self.shelf().objects())
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).contains(text)
    }
}

fn paths(changes: &[Change]) -> Vec<(&str, What)> {
    changes
        .iter()
        .map(|change| (change.path.as_str(), change.change))
        .collect()
}

#[tokio::test]
async fn the_files_that_passed_come_back_byte_for_byte_and_the_repository_is_untouched() {
    let project = Project::new();
    // A state nobody committed: an edit, new files, a staged edit, a deletion, a mode, a link.
    project.write("src/lib.rs", "two\n");
    project.write("src/new file é.rs", "new\n");
    project.write("deep/er/x.bin", "\0\u{1}binary\r\n");
    project.write("README.md", "# staged\n");
    project.git(&["add", "README.md"]);
    project.remove("src/old.rs");
    project.write("tool.sh", "#!/bin/sh\n");
    set_executable(&project.root.join("tool.sh"), true);
    #[cfg(unix)]
    std::os::unix::fs::symlink("src/lib.rs", project.root.join("link")).unwrap();
    project.write("build/out.txt", "ignored\n");
    let green = files_below(&project.root);
    assert_eq!(project.check("cargo test", 0).await, None);
    let repository = project.repository();

    // Then everything goes wrong, some of it behind the editor's back.
    project.write("src/lib.rs", "broken\n");
    project.write("src/old.rs", "back again\n");
    project.write("src/junk.rs", "junk\n");
    project.write("more/junk/y.rs", "junk\n");
    fs::remove_dir_all(project.root.join("deep")).unwrap();
    project.remove("src/new file é.rs");
    set_executable(&project.root.join("tool.sh"), false);
    set_executable(&project.root.join("run.sh"), false);
    #[cfg(unix)]
    {
        project.remove("link");
        project.write("link", "a file now\n");
    }
    let broken = files_below(&project.root);
    assert_ne!(green, broken);

    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(done.left, []);
    assert_eq!(
        done.removed,
        ["more/junk/y.rs", "src/junk.rs", "src/old.rs"]
    );
    assert_eq!(files_below(&project.root), green);
    assert!(!project.has("more"), "the folders it left empty are gone");
    assert_eq!(project.repository(), repository);

    // And back again: nothing was lost on the way.
    let undone = project.store.undo(&project.root).await.unwrap();
    assert!(undone.exact && undone.undo, "{undone:?}");
    assert_eq!(files_below(&project.root), broken);
    let again = project.store.undo(&project.root).await.unwrap();
    assert!(again.exact);
    assert_eq!(files_below(&project.root), green);
    assert_eq!(project.repository(), repository);
}

#[tokio::test]
async fn what_changed_since_the_command_last_passed_is_named() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    assert_eq!(project.check("cargo test", 1).await, None, "never passed");
    assert_eq!(project.check("cargo test", 0).await, None);

    project.write("src/lib.rs", "three\n");
    project.write("src/new.rs", "new\n");
    project.remove("src/old.rs");
    assert_eq!(
        project.check("cargo clippy", 1).await,
        None,
        "another command's pass says nothing about this one"
    );
    let failed = project.check("cargo test", 101).await.unwrap();
    assert!(!failed.same_files);
    assert_eq!(failed.changed, ["src/lib.rs", "src/new.rs", "src/old.rs"]);
    assert_eq!(failed.changed_count, 3);
    assert_eq!(failed.branch.as_deref(), Some("main"));

    let look = project.look().await;
    assert_eq!(
        paths(&look.changes),
        [
            ("src/lib.rs", What::Modified),
            ("src/new.rs", What::Added),
            ("src/old.rs", What::Deleted)
        ]
    );
    let choice = look.choice.unwrap();
    assert_eq!(choice.state.id(), failed.state);
    assert_eq!(choice.failing.len(), 1);
    assert!(choice.failing[0].passed_then);
    assert_eq!(look.commits_since, Some(0));
}

#[tokio::test]
async fn how_a_commands_output_is_shown_makes_no_other_command_of_it() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test 2>&1 | tail -20", 0).await;
    project.write("src/lib.rs", "three\n");
    let failed = project.check("cargo test", 101).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs"]);
    assert_eq!(
        project.check("cargo test -p api", 1).await,
        None,
        "another check"
    );
    // It mends what fails, and is found by its name.
    let choice = project.look().await.choice.unwrap();
    assert!(choice.failing[0].passed_then);
    let ask = Ask {
        command: Some("cargo test | tail -n 5".into()),
        ..Ask::default()
    };
    let look = project.store.look(&project.root, &ask, None).await.unwrap();
    assert_eq!(look.choice.unwrap().state, choice.state);
}

#[test]
fn a_command_is_told_from_its_plain_tail() {
    let bare = |command: &'static str| index::what_of("", command).1;
    for command in [
        "npm test",
        " npm test ",
        "npm test 2>&1",
        "npm test | tail",
        "npm test 2>&1 | tail -20",
        "npm test 2>&1|tail -n 20",
        "npm test 2>&1 | tail -n20",
        "npm test 2>&1 | tail --lines=20",
        "npm test 2>&1 | tail --lines 20",
    ] {
        assert_eq!(bare(command), "npm test", "{command}");
    }
    for command in [
        "npm test || tail -5",
        "npm test | tail -f",
        "npm test | tail -5 log.txt",
        "npm test | grep -c ok",
        "npm test -- 'a | tail'",
        "npm test > out.txt",
    ] {
        assert_eq!(bare(command), command);
    }
}

#[tokio::test]
async fn work_that_was_committed_since_is_compared_by_what_it_is() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.write("src/new.rs", "new\n");
    project.check("cargo test", 0).await;
    // Committing what passed changes no file.
    project.commit("what passed");
    let look = project.look().await;
    assert!(look.current, "{look:?}");
    assert!(project.restore().await.before.is_none());

    project.write("src/lib.rs", "three\n");
    project.commit("what broke it");
    project.write("notes.txt", "uncommitted\n");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["notes.txt", "src/lib.rs"]);
    let look = project.look().await;
    assert_eq!(look.commits_since, Some(2));

    let head = project.git(&["rev-parse", "HEAD"]);
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(project.read("src/lib.rs"), "two\n");
    assert!(!project.has("notes.txt"));
    assert_eq!(project.git(&["rev-parse", "HEAD"]), head, "commits stay");
}

#[tokio::test]
async fn a_pass_and_a_failure_on_the_same_files_are_told_apart_from_a_change() {
    let project = Project::new();
    project.check("cargo test", 0).await;
    let failed = project.check("cargo test", 1).await.unwrap();
    assert!(failed.same_files);
    assert_eq!(failed.changed_count, 0);
}

#[tokio::test]
async fn a_state_that_only_a_formatter_passed_is_no_way_back_from_a_failing_test() {
    let project = Project::new();
    project.write("src/lib.rs", "tests pass here\n");
    project
        .checks(&[("cargo test", 0), ("cargo fmt --check", 0)])
        .await;
    project.write("src/lib.rs", "broken, but tidy\n");
    project.check("cargo test", 101).await;
    project.write("src/lib.rs", "still broken, and tidy\n");
    project.check("cargo fmt --check", 0).await;
    project.write("src/lib.rs", "still broken, and more of it\n");

    let look = project.look().await;
    let choice = look.choice.unwrap();
    assert_eq!(choice.passed.len(), 2, "{choice:?}");
    assert_eq!(look.older.len(), 1, "the other one can still be named");
    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "tests pass here\n");
    assert!(done.exact);

    // It can be asked for by its id, or by a command.
    let ask = Ask {
        command: Some("cargo fmt --check".into()),
        ..Ask::default()
    };
    project.store.restore(&project.root, &ask).await.unwrap();
    assert_eq!(project.read("src/lib.rs"), "still broken, and tidy\n");
}

#[tokio::test]
async fn being_back_on_the_state_that_passed_is_said_so() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.check("cargo test", 1).await;
    project.restore().await;
    // The newest result of the tests is still the failure, but these are not its files.
    let look = project.look().await;
    assert!(look.current, "{look:?}");
    let again = project.restore().await;
    assert!(again.exact && again.before.is_none(), "{again:?}");

    // Files that only passed something else are no such place.
    project.write("src/lib.rs", "tidy\n");
    project.check("cargo fmt --check", 0).await;
    let look = project.look().await;
    assert!(!look.current);
    assert_eq!(look.choice.unwrap().passed[0].command, "cargo test");
}

#[tokio::test]
async fn a_command_that_never_passes_does_not_hide_the_states_that_did() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    // A suite that was red before and is red still.
    project
        .checks(&[("cargo check", 0), ("legacy suite", 1)])
        .await;
    project.write("src/lib.rs", "bad\n");
    project
        .checks(&[("cargo check", 1), ("legacy suite", 1)])
        .await;
    let choice = project.look().await.choice.unwrap();
    assert_eq!(choice.passed.len(), 1);
    assert_eq!(choice.failed.len(), 1);
    assert_eq!(choice.failing.len(), 1, "only what is known to pass counts");
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

#[tokio::test]
async fn a_state_where_a_test_failed_that_can_pass_is_not_green() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project
        .checks(&[("cargo test", 0), ("cargo check", 0)])
        .await;
    project.write("src/lib.rs", "compiles, tests fail\n");
    project
        .checks(&[("cargo test", 1), ("cargo check", 0)])
        .await;
    project.write("src/lib.rs", "nothing works\n");
    // Also when that failure is so old that it says nothing about now.
    let (index, line) = (project.index(), project.line().await);
    let later = Utc::now() + chrono::Duration::hours(FAILING_HOURS + 1);
    let (chosen, older) = index.choose(&line, "", &Ask::default(), later).unwrap();
    assert_eq!(chosen.unwrap().passed.len(), 2);
    assert_eq!(older, [], "it is not another state that passed either");
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

#[tokio::test]
async fn files_that_look_like_credentials_are_never_kept_and_never_touched() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.write(".env", "TOKEN=before-0123456789\n");
    project.write("secrets.txt", "nothing yet\n");
    project.write(".contextignore", "private/\n");
    project.write("private/notes.txt", "private before\n");
    project.check("cargo test", 0).await;
    assert!(project.keeps("good"));
    assert!(!project.keeps("before-0123456789"));
    assert!(!project.keeps("private before"));

    project.write("src/lib.rs", "bad\n");
    project.write(".env", "TOKEN=after-9876543210\n");
    project.write("private/notes.txt", "private after\n");
    // This one was plain text when the check passed, and holds a key now.
    let key = format!(
        "-----BEGIN {0} PRIVATE KEY-----\nMIIEowIBAAKCAQEA0123456789\n-----END {0} PRIVATE KEY-----\n",
        "RSA"
    );
    project.write("secrets.txt", &key);

    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read(".env"), "TOKEN=after-9876543210\n");
    assert_eq!(project.read("private/notes.txt"), "private after\n");
    assert_eq!(project.read("secrets.txt"), key);
    let left: Vec<&str> = done.left.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(left, ["secrets.txt"]);
    let reason = &done.left[0].reason;
    assert!(reason.starts_with("no copy of it is kept: "), "{reason}");
    assert!(!done.exact, "one file is not as it was");
    let others: Vec<&str> = done.not_compared.iter().map(|item| &*item.path).collect();
    assert_eq!(others, [".env", "private/notes.txt", "secrets.txt"]);
    let said = restored_text(&done, Reader::Person, Utc::now());
    assert!(
        said.contains("so they were not touched or compared: .env ("),
        "{said}"
    );
    for text in ["after-9876543210", "private after", "MIIEowIBAAKCAQEA"] {
        assert!(!project.keeps(text), "{text}");
    }
    let look = project.look().await;
    let named: Vec<&str> = look
        .not_kept
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    assert!(named.contains(&".env"), "{named:?}");
}

#[tokio::test]
async fn a_credential_file_somebody_committed_is_left_alone() {
    let project = Project::new();
    project.write(".env", "TOKEN=first-0123456789\n");
    project.commit("a file that should not be here");
    project.write(".env", "TOKEN=second-0123456789\n");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.commit("both");
    // What was there when the check passed is not what the commit below it had, and nobody
    // kept it. So the old commit's file must not come back.
    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read(".env"), "TOKEN=second-0123456789\n");
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert_eq!(done.left[0].path, ".env");
}

#[tokio::test]
async fn a_committed_credential_file_that_was_deleted_stays_deleted() {
    let project = Project::new();
    project.write(".env", "TOKEN=fixture-0123456789\n");
    project.commit("a file that should not be here");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.remove(".env");
    project.git(&["add", "-A"]);
    let before = files_below(&project.root);
    // Once it was there again no snapshot would look at it, so nothing could undo that.
    let done = project.restore().await;
    assert_eq!(done.written, ["src/lib.rs"]);
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert!(done.left[0].reason.starts_with("no copy of it is kept: "));
    assert!(!done.exact && !project.has(".env"));
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(files_below(&project.root), before);
}

#[tokio::test]
async fn the_record_of_a_state_is_that_of_the_last_time() {
    let project = Project::new();
    // The same files as far as a snapshot shows, first beside a file it does not look at.
    project.write("src/lib.rs", "good\n");
    project.write(".env", "TOKEN=fixture-0123456789\n");
    project.check("cargo test", 0).await;
    project.remove(".env");
    project.check("cargo test", 0).await;
    let state = &project.index().states[0].tree.clone();
    assert_eq!(project.index().states.len(), 1);
    assert!(project.shelf().files(state).unwrap().withheld.is_empty());
}

#[tokio::test]
async fn an_ignored_file_that_is_in_the_way_stays() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.write("settings.txt", "from the state\n");
    project.write("out", "a file\n");
    project.check("cargo test", 0).await;

    project.write("src/lib.rs", "bad\n");
    // Now git ignores these, so no copy of them is made.
    project.write(".gitignore", "build/\n*.local\nsettings.txt\nout/cache/\n");
    project.write("settings.txt", "mine, never seen by git\n");
    project.remove("out");
    project.write("out/tracked.txt", "t\n");
    project.write("out/cache/big.bin", "mine too\n");

    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read("settings.txt"), "mine, never seen by git\n");
    assert_eq!(project.read("out/cache/big.bin"), "mine too\n");
    let left: Vec<&str> = done.left.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(left, ["out", "out/cache/big.bin", "settings.txt"]);
    assert!(!done.exact);
    // What was changed can still be undone.
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(project.read("src/lib.rs"), "bad\n");
    assert_eq!(project.read("out/tracked.txt"), "t\n");
}

#[tokio::test]
async fn a_file_that_is_no_longer_ignored_afterwards_is_named() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.write(".gitignore", "build/\n*.local\nnotes.txt\n");
    project.write("notes.txt", "mine\n");
    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read("notes.txt"), "mine\n");
    assert!(!done.exact, "a check would see one more file");
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert_eq!(done.left[0].path, "notes.txt");
    assert!(done.left[0].reason.contains("did not show it before"));
    // The undo ignores it again. It was nobody's to take out.
    let undone = project.store.undo(&project.root).await.unwrap();
    assert!(undone.exact, "{undone:?}");
    assert_eq!(undone.removed, [""; 0]);
    assert_eq!(project.read("notes.txt"), "mine\n");
    assert_eq!(project.read("src/lib.rs"), "bad\n");
}

#[tokio::test]
async fn a_file_that_was_ignored_then_stays_where_it_is() {
    let project = Project::new();
    project.write("build/out.txt", "built\n");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    // Not ignored any more, so it looks new. It was there all the time.
    project.write(".gitignore", "*.local\n");
    let before = files_below(&project.root);
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(
        failed.changed,
        [".gitignore", "build/out.txt", "src/lib.rs"]
    );
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(done.removed, [""; 0]);
    assert_eq!(project.read("build/out.txt"), "built\n");
    assert!(project.store.undo(&project.root).await.unwrap().exact);
    assert_eq!(files_below(&project.root), before);
}

#[tokio::test]
async fn a_file_the_restore_brought_goes_with_the_undo_also_when_it_is_ignored() {
    let project = Project::new();
    project.write("notes.txt", "from then\n");
    project.check("cargo test", 0).await;
    project.remove("notes.txt");
    project.write(".gitignore", "build/\n*.local\nnotes.txt\n");
    let before = files_below(&project.root);
    assert!(project.restore().await.exact);
    assert_eq!(project.read("notes.txt"), "from then\n");
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(files_below(&project.root), before);
}

#[tokio::test]
async fn an_undo_leaves_alone_what_the_restore_did_not_touch() {
    let project = Project::new();
    project.write("thing", "a file\n");
    project.commit("a file");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    // The file is a folder of ignored files now, which git does not say in so many words.
    project.write("src/lib.rs", "bad\n");
    project.write(".gitignore", "build/\n*.local\nthing\n");
    project.remove("thing");
    project.write("thing/x.txt", "mine\n");
    let before = files_below(&project.root);
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read("thing/x.txt"), "mine\n");
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(files_below(&project.root), before);
}

#[tokio::test]
async fn a_local_change_git_was_told_to_ignore_is_not_lost() {
    let project = Project::new();
    project.write("config.yml", "shared: 1\n");
    project.commit("config");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("config.yml", "shared: 2\n");
    project.write("src/lib.rs", "bad\n");
    project.commit("both");
    // The person's own values, hidden from git.
    project.git(&["update-index", "--assume-unchanged", "config.yml"]);
    project.write("config.yml", "mine: secret sauce\n");

    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.read("config.yml"), "mine: secret sauce\n");
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert!(done.left[0].reason.contains("told to ignore"));
}

#[tokio::test]
async fn files_and_folders_that_changed_places_go_back() {
    let project = Project::new();
    project.write("thing", "a file\n");
    project.write("other/one.txt", "1\n");
    project.write("other/two.txt", "2\n");
    let green = files_below(&project.root);
    project.check("cargo test", 0).await;
    project.remove("thing");
    project.write("thing/inside/x.txt", "x\n");
    fs::remove_dir_all(project.root.join("other")).unwrap();
    project.write("other", "a file now\n");
    let broken = files_below(&project.root);
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(files_below(&project.root), green);
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(files_below(&project.root), broken);
}

#[tokio::test]
async fn odd_names_survive() {
    let project = Project::new();
    let names = [
        "with space.txt",
        "-dash.txt",
        ":(glob)colon.txt",
        "quote\".txt",
        "tab\t.txt",
        "\"starts with a quote",
        "line\nbreak.txt",
        "ünïcode/日本.txt",
    ];
    // Windows allows none of these characters.
    let names: Vec<&str> = names
        .into_iter()
        .filter(|name| cfg!(unix) || !name.contains(['"', '\t', '\n', ':']))
        .collect();
    for name in &names {
        project.write(name, "then\n");
    }
    let green = files_below(&project.root);
    project.check("cargo test", 0).await;
    for name in &names[..names.len() / 2] {
        project.write(name, "now\n");
    }
    for name in &names[names.len() / 2..] {
        project.remove(name);
    }
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed_count, names.len());
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(files_below(&project.root), green);
}

#[tokio::test]
async fn line_endings_come_back_as_the_checkout_has_them() {
    let project = Project::new();
    project.git(&["config", "core.autocrlf", "true"]);
    project.write("windows.txt", "one\r\ntwo\r\n");
    project.write("src/lib.rs", "fn main() {}\r\n");
    let green = files_below(&project.root);
    project.check("cargo test", 0).await;
    project.write("windows.txt", "one\r\nthree\r\n");
    project.remove("src/lib.rs");
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(files_below(&project.root), green);
}

#[tokio::test]
async fn another_branch_offers_its_own_states_only() {
    let project = Project::new();
    project.write("src/lib.rs", "main's first step\n");
    project.commit("main's first step");
    project.write("src/lib.rs", "main's work\n");
    project.check("cargo test", 0).await;
    project.commit("main's work");
    project.git(&["checkout", "-q", "-b", "feature", "HEAD~2"]);
    let look = project.look().await;
    assert!(look.choice.is_none(), "{look:?}");
    let refused = project
        .store
        .restore(&project.root, &Ask::default())
        .await
        .unwrap_err();
    assert!(
        refused.starts_with("no state of this branch that passed is kept yet"),
        "{refused}"
    );

    project.write("src/lib.rs", "feature's work\n");
    project.check("cargo test", 0).await;
    // A new branch at the same commit goes on with what was there.
    project.git(&["checkout", "-q", "-b", "feature-2"]);
    project.write("src/lib.rs", "broken\n");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.branch.as_deref(), Some("feature"));
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "feature's work\n");

    // Every state is listed, and any can be named.
    let all = project.store.list(&project.root).await.unwrap();
    let main = all
        .iter()
        .find(|choice| choice.state.head.branch.as_deref() == Some("main"))
        .unwrap();
    let ask = Ask {
        state: Some(main.state.id()[..6].to_string()),
        ..Ask::default()
    };
    project.store.restore(&project.root, &ask).await.unwrap();
    assert_eq!(project.read("src/lib.rs"), "main's work\n");
}

#[tokio::test]
async fn a_checkout_without_a_branch_follows_its_history() {
    let project = Project::new();
    project.git(&["checkout", "-q", "--detach"]);
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.commit("an agent's commit");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs"]);
    assert_eq!(failed.branch, None);
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");

    // Somewhere else in the repository it is not on offer.
    project.git(&["checkout", "-q", "-f", "--detach", "HEAD~1"]);
    project.git(&["checkout", "-q", "--orphan", "fresh"]);
    assert!(project.look().await.choice.is_none());
}

#[tokio::test]
async fn it_works_before_the_first_commit() {
    let project = Project::new();
    project.git(&["checkout", "-q", "--orphan", "fresh"]);
    project.git(&["rm", "-q", "-r", "--cached", "."]);
    project.write("src/lib.rs", "good\n");
    let green = files_below(&project.root);
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.remove("README.md");
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(files_below(&project.root), green);
}

#[tokio::test]
async fn a_linked_worktree_has_states_of_its_own() {
    let project = Project::new();
    let other = project.dir.path().join("other");
    project.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        other.to_str().unwrap(),
    ]);
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    let look = project
        .store
        .look(&other, &Ask::default(), None)
        .await
        .unwrap();
    assert!(look.choice.is_none());

    let snapshot = CheckoutSnapshot::capture(&other).await.unwrap();
    let head = Head::read(&other).await;
    let ran = Ran {
        command: "cargo test",
        cwd: "",
        exit: 0,
        run_id: "r",
        beside: &Beside::default(),
        cached: false,
        limit: None,
    };
    project.store.record(&snapshot, &head, &[ran]).await;
    fs::write(other.join("src/lib.rs"), "bad\n").unwrap();
    let done = project
        .store
        .restore(&other, &Ask::default())
        .await
        .unwrap();
    assert!(done.exact, "{done:?}");
    assert_eq!(
        fs::read_to_string(other.join("src/lib.rs")).unwrap(),
        "one\n"
    );
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

/// Agents make worktrees, remove them, and make new ones by the same name.
#[tokio::test]
async fn a_new_worktree_has_nothing_of_the_one_that_was_there_before() {
    for version_that_noted_when in [true, false] {
        a_new_worktree(version_that_noted_when).await;
    }
}

async fn a_new_worktree(version_that_noted_when: bool) {
    let mut project = Project::new();
    let other = project.dir.path().join("other");
    let add = |project: &Project| {
        let path = other.to_str().unwrap();
        project.git(&["worktree", "add", "-q", "-b", "fix", path]);
    };
    let main = project.root.clone();
    add(&project);
    project.root = other.clone();
    project.check("cargo test", 0).await;
    let as_committed = project.look().await.choice.unwrap().state.tree;
    project.write("src/one.rs", "thrown away\n");
    project.check("cargo test", 0).await;
    project.write("src/one.rs", "broken\n");
    project.restore().await;
    let mut index = project.index();
    assert!(index.states.len() > 2);
    if !version_that_noted_when {
        let heads = index.states.iter_mut().map(|state| &mut state.head);
        let heads = heads.chain(index.seen.iter_mut().map(|seen| &mut seen.head));
        heads.for_each(|head| assert!(head.made.take().is_some()));
        project.shelf().save(&mut index).unwrap();
    }

    project.root = main;
    project.git(&["worktree", "remove", "--force", other.to_str().unwrap()]);
    project.git(&["branch", "-q", "-D", "fix"]);
    add(&project);
    project.root = other.clone();
    let before = files_below(&project.root);
    // What passed as it was committed still did, and nothing else is known of here.
    let look = project.look().await;
    assert_eq!(look.choice.unwrap().state.tree, as_committed);
    assert!(look.current && look.older.is_empty(), "{:?}", look.older);
    assert!(project.store.undo(&project.root).await.is_err());
    let failed = project.check("cargo test", 1).await;
    assert!(failed.is_none_or(|last| last.same_files), "{before:?}");
    assert_eq!(files_below(&project.root), before);
    // Whoever knows its name gets it back all the same.
    let mut all = project.store.list(&project.root).await.unwrap();
    all.retain(|choice| choice.state.tree != as_committed);
    let ask = Ask {
        state: Some(all[0].state.tree.clone()),
        ..Ask::default()
    };
    project.store.restore(&project.root, &ask).await.unwrap();
    assert!(project.has("src/one.rs"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_filter_that_fails_changes_nothing() {
    let project = Project::new();
    project.write(".gitattributes", "*.big filter=big\n");
    project.git(&["config", "filter.big.clean", "cat"]);
    project.git(&["config", "filter.big.smudge", "cat"]);
    project.git(&["config", "filter.big.required", "true"]);
    project.write("data.big", "good\n");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("data.big", "bad\n");
    project.write("src/lib.rs", "bad\n");
    project.write("src/new.rs", "new\n");
    let broken = files_below(&project.root);
    project.git(&["config", "filter.big.smudge", "false"]);
    let refused = project
        .store
        .restore(&project.root, &Ask::default())
        .await
        .unwrap_err();
    assert!(refused.ends_with("No file was changed"), "{refused}");
    assert_eq!(files_below(&project.root), broken);
    let nothing = project.store.undo(&project.root).await.unwrap_err();
    assert!(nothing.contains("no restore to undo"), "{nothing}");
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_made_while_the_files_are_made_ready_stops_the_restore() {
    let project = Project::new();
    project.write(".gitattributes", "*.big filter=big\n");
    project.git(&["config", "filter.big.clean", "cat"]);
    project.git(&["config", "filter.big.smudge", "cat"]);
    project.write("data.big", "good\n");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("data.big", "bad\n");
    project.write("src/lib.rs", "bad\n");
    // Somebody saves a file while the filter works.
    let late = "sh -c 'echo late > src/lib.rs; cat'";
    project.git(&["config", "filter.big.smudge", late]);
    let refused = project
        .store
        .restore(&project.root, &Ask::default())
        .await
        .unwrap_err();
    assert_eq!(
        refused,
        "src/lib.rs was written to just now. No file was changed"
    );
    assert_eq!(project.read("src/lib.rs"), "late\n");
    assert_eq!(project.read("data.big"), "bad\n");
    let nothing = project.store.undo(&project.root).await.unwrap_err();
    assert!(nothing.contains("no restore to undo"), "{nothing}");
}

#[tokio::test]
async fn a_file_that_became_a_folder_is_a_file_again() {
    let project = Project::new();
    project.write("thing", "a file\n");
    project.commit("a file");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.remove("thing");
    project.write("thing/x.txt", "in a folder\n");
    let before = files_below(&project.root);
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs", "thing", "thing/x.txt"]);
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(project.read("thing"), "a file\n");
    assert!(project.store.undo(&project.root).await.unwrap().exact);
    assert_eq!(files_below(&project.root), before);

    // Also with the folder staged, when git looks for its files below a file.
    project.git(&["add", "-A"]);
    let staged = project.git(&["ls-files", "-s"]);
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert_eq!(project.read("thing"), "a file\n");
    assert!(project.store.undo(&project.root).await.unwrap().exact);
    assert_eq!(files_below(&project.root), before);
    assert_eq!(project.git(&["ls-files", "-s"]), staged);
}

#[tokio::test]
async fn a_change_git_would_not_show_is_not_made() {
    let project = Project::new();
    project.write("build/tool.txt", "one\n");
    project.write("certs/server.key", "a test key\n");
    project.write("settings.txt", "one\n");
    project.git(&["add", "-A", "-f"]);
    project.git(&["commit", "-q", "-m", "all of it, the ignored file too"]);
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.write("settings.txt", "two\n");
    project.git(&["rm", "-q", "build/tool.txt", "certs/server.key"]);
    project.commit("two files less, and one that is different");
    project.git(&["update-index", "--assume-unchanged", "settings.txt"]);
    let before = files_below(&project.root);

    let done = project.restore().await;
    assert_eq!(done.written, ["src/lib.rs"]);
    let left: Vec<&str> = done.left.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(left, ["build/tool.txt", "certs/server.key", "settings.txt"]);
    assert!(done.left[0].reason.contains("does not show changes"));
    assert!(done.left[1].reason.starts_with("no copy of it is kept: "));
    assert!(!project.has("build") && !project.has("certs"));
    assert_eq!(project.read("settings.txt"), "two\n");
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(files_below(&project.root), before);
}

#[cfg(unix)]
#[tokio::test]
async fn a_swap_that_cannot_finish_puts_everything_back() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new();
    project.write("a.txt", "good\n");
    project.write("locked/b.txt", "good\n");
    project.check("cargo test", 0).await;
    project.write("a.txt", "bad\n");
    project.write("locked/b.txt", "bad\n");
    let broken = files_below(&project.root);
    let locked = project.root.join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    // A superuser may write anywhere, so there is nothing to see.
    let superuser = fs::write(locked.join("probe"), "").is_ok();
    let answer = project.store.restore(&project.root, &Ask::default()).await;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if superuser {
        return;
    }
    let refused = answer.unwrap_err();
    assert!(refused.starts_with("locked/b.txt: "), "{refused}");
    assert!(refused.ends_with("No file was changed"), "{refused}");
    assert_eq!(files_below(&project.root), broken);
    let nothing = project.store.undo(&project.root).await.unwrap_err();
    assert!(nothing.contains("no restore to undo"), "{nothing}");
}

#[tokio::test]
async fn a_state_whose_contents_are_gone_is_refused_whole() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.write("src/new.rs", "good too\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.remove("src/new.rs");
    let contents = project.shelf().contents();
    assert_eq!(contents.len(), 2);
    let (path, _) = contents.values().next().unwrap();
    swap::remove_file(path).unwrap();
    let refused = project
        .store
        .restore(&project.root, &Ask::default())
        .await
        .unwrap_err();
    assert!(refused.contains("could not be made ready"), "{refused}");
    assert_eq!(project.read("src/lib.rs"), "bad\n");
    assert!(!project.has("src/new.rs"));
}

#[tokio::test]
async fn files_outside_a_sparse_checkout_are_not_brought_in() {
    let project = Project::new();
    project.write("web/app.js", "one\n");
    project.write("api/main.rs", "one\n");
    project.commit("two parts");
    project.write("web/app.js", "good\n");
    project.check("npm test", 0).await;
    project.write("web/app.js", "bad\n");
    project.write("api/main.rs", "two\n");
    project.commit("both parts");
    project.git(&["sparse-checkout", "set", "--no-cone", "/web/", "/src/"]);
    assert!(!project.has("api/main.rs"));
    let done = project.restore().await;
    assert_eq!(project.read("web/app.js"), "good\n");
    assert!(!project.has("api/main.rs"));
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert!(done.left[0].reason.contains("sparse"));
}

#[tokio::test]
async fn the_changes_since_then_can_be_read_as_a_patch() {
    let project = Project::new();
    project.write("src/lib.rs", "one\ntwo\nthree\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "one\nTWO\nthree\n");
    project.write("src/new.rs", "fresh\n");
    let look = project
        .store
        .look(&project.root, &Ask::default(), Some(false))
        .await
        .unwrap();
    let patch = look.patch.unwrap();
    for line in ["-two", "+TWO", "+fresh", "+++ b/src/new.rs"] {
        assert!(patch.lines().any(|l| l == line), "{line}: {patch}");
    }
    assert!(!patch.contains("README"), "{patch}");
    // The present contents were only borrowed for it.
    assert!(!project.keeps("TWO"));
}

#[tokio::test]
async fn old_states_go_but_the_last_pass_of_each_command_stays() {
    let project = Project::new();
    project.write("src/lib.rs", "the only state the tests passed on\n");
    project.check("cargo test", 0).await;
    for round in 0..KEEP_STATES + 5 {
        project.write("src/lib.rs", &format!("round {round}\n"));
        project.check("cargo fmt --check", 0).await;
    }
    let index = project.index();
    assert_eq!(index.states.len(), KEEP_STATES + 1);
    assert!(project.keeps("the only state the tests passed on"));
    assert!(!project.keeps("round 0\n"), "its content went with it");
    assert!(project.keeps(&format!("round {}\n", KEEP_STATES + 4)));
    let kept = fs::read_dir(project.shelf().dir.join("states"))
        .unwrap()
        .count();
    assert_eq!(kept, KEEP_STATES + 1);
    project.write("src/lib.rs", "broken\n");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs"]);
}

#[tokio::test]
async fn a_size_limit_drops_the_oldest_and_never_the_newest() {
    let project = Project::new();
    for round in 0..3 {
        project.write("src/lib.rs", &format!("round {round}\n"));
        project.check(&format!("check {round}"), 0).await;
    }
    let shelf = project.shelf();
    let mut index = shelf.load();
    shelf.tidy(&mut index, Utc::now(), 1).unwrap();
    assert_eq!(index.states.len(), 1);
    assert!(project.keeps("round 2\n"));
    assert!(!project.keeps("round 1\n"));
}

#[tokio::test]
async fn a_state_nobody_used_for_a_month_goes() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    let index = project.index();
    let soon = Utc::now() + chrono::Duration::days(KEEP_DAYS - 1);
    let later = Utc::now() + chrono::Duration::days(KEEP_DAYS + 1);
    assert_eq!(index.worth_keeping(soon).len(), 1);
    assert_eq!(index.worth_keeping(later).len(), 0);
}

#[tokio::test]
async fn a_failure_from_another_day_does_not_count_as_failing_now() {
    let project = Project::new();
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 1).await;
    let (index, line) = (project.index(), project.line().await);
    assert_eq!(index.failing_now(&line, Utc::now()).len(), 1);
    let next_day = Utc::now() + chrono::Duration::hours(FAILING_HOURS + 1);
    assert_eq!(index.failing_now(&line, next_day).len(), 0);
}

#[tokio::test]
async fn states_are_private_and_names_that_do_not_exist_are_refused() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [project.store.dir().to_path_buf(), project.shelf().dir] {
            let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
    }
    for (ask, why) in [
        (
            Ask {
                state: Some("ffffffffff".into()),
                ..Ask::default()
            },
            "no state ffffffffff is kept",
        ),
        (
            Ask {
                state: Some("../../etc".into()),
                ..Ask::default()
            },
            "no state ../../etc is kept",
        ),
        (
            Ask {
                command: Some("cargo bench".into()),
                ..Ask::default()
            },
            "no kept state of this branch passed `cargo bench`",
        ),
    ] {
        let error = project
            .store
            .look(&project.root, &ask, None)
            .await
            .unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    let outside = tempfile::tempdir().unwrap();
    let error = project
        .store
        .look(outside.path(), &Ask::default(), None)
        .await
        .unwrap_err();
    assert_eq!(error, "this folder is not inside a git repository");
}

#[tokio::test]
async fn a_busy_store_never_holds_a_check_up() {
    let mut project = Project::new();
    project.check("cargo test", 0).await;
    let held = project.shelf().hold(LOCK_WAIT).await.unwrap();
    let busy = project.shelf().hold(Duration::from_millis(60)).await;
    assert!(busy.unwrap_err().contains("another process"));
    project.write("src/lib.rs", "two\n");
    let patient = project.store.record_limit;
    project.store.record_limit = Duration::from_millis(60);
    assert_eq!(project.check("cargo test", 1).await, None, "no answer");
    drop(held);
    project.store.record_limit = patient;
    assert!(project.check("cargo test", 1).await.is_some());
}

#[tokio::test]
async fn an_unreadable_index_is_a_fresh_start_not_an_error() {
    let project = Project::new();
    project.check("cargo test", 0).await;
    fs::write(project.shelf().index_path(), "{ not json").unwrap();
    assert!(project.look().await.choice.is_none());
    project.check("cargo test", 0).await;
    assert!(project.look().await.current);
}

#[tokio::test]
async fn a_checkout_that_is_gone_is_forgotten_after_a_while() {
    let project = Project::new();
    project.check("cargo test", 0).await;
    let gone = project.store.dir().join("gone-000000000000");
    fs::create_dir_all(&gone).unwrap();
    let index = gone.join("index.json");
    fs::write(
        &index,
        r#"{"version":1,"root":"/no/such/checkout","states":[],"seen":[]}"#,
    )
    .unwrap();
    // Kept by a later version of this program, say.
    let not_ours = project.store.dir().join("another-000000000000");
    fs::create_dir_all(&not_ours).unwrap();
    fs::write(
        not_ours.join("index.json"),
        r#"{"version":2,"root":"/no/such/checkout","states":[],"seen":[]}"#,
    )
    .unwrap();
    let ours = project.shelf().index_path();
    let aged = |days: u64| {
        let then = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        for index in [&index, &ours, &not_ours.join("index.json")] {
            if let Ok(file) = fs::File::options().write(true).open(index) {
                file.set_modified(then).unwrap();
            }
        }
        forget_old_checkouts(project.store.dir());
    };
    aged(FORGET_DAYS - 1);
    assert!(gone.exists(), "it may be a drive that is not mounted now");
    aged(FORGET_DAYS + 1);
    assert!(!gone.exists());
    assert!(ours.exists(), "that checkout is still there");
    aged(KEEP_DAYS as u64 + 1);
    assert!(!ours.exists(), "every state in it is too old by now");
    assert!(not_ours.exists(), "only what was written here goes");
}

#[tokio::test]
async fn texts_lead_with_the_answer_and_say_the_next_step() {
    let project = Project::new();
    let now = || Utc::now();
    let empty = look_text(&project.look().await, Reader::Agent, now(), 200);
    assert!(project.shelf().exists(), "it can be cleaned up one day");
    assert!(empty.starts_with("No state of this branch that passed is kept yet."));

    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    let same = look_text(&project.look().await, Reader::Agent, now(), 200);
    assert!(
        same.starts_with("The files are exactly the state that passed `cargo test` ("),
        "{same}"
    );

    project.write("src/lib.rs", "bad\n");
    project.check("cargo test", 1).await;
    let look = project.look().await;
    let text = look_text(&look, Reader::Agent, now(), 200);
    let id = look.choice.as_ref().unwrap().state.id().to_string();
    assert!(text.starts_with("Last green: "), "{text}");
    assert!(text.contains(&format!("state {id}. Passed then: `cargo test`.")));
    assert!(text.contains("`cargo test` fails now and passed then."));
    assert!(text.contains("1 file is different now:\n  modified  src/lib.rs"));
    assert!(text.contains("then call restore_last_green"));
    let person = look_text(&look, Reader::Person, now(), 200);
    assert!(person.ends_with("machinestream-mcp last-green restore"));

    let done = project.restore().await;
    let text = restored_text(&done, Reader::Agent, now());
    assert!(
        text.starts_with("Restored. The files are exactly the ones that passed `cargo test` "),
        "{text}"
    );
    assert!(text.contains("1 file put back: src/lib.rs."));
    assert!(text.contains("call restore_last_green with undo: true"));
    let again = restored_text(&project.restore().await, Reader::Agent, now());
    assert!(again.starts_with("Nothing to do: "), "{again}");
    for text in [text, person, again] {
        assert!(!text.contains('\u{2014}'), "no em dash: {text}");
    }
}

#[tokio::test]
async fn a_file_name_cannot_write_to_the_terminal() {
    if cfg!(windows) {
        return;
    }
    let project = Project::new();
    project.check("cargo test", 0).await;
    project.write("a\u{1b}[2Jb\nc.txt", "x\n");
    let last = project.check("cargo test", 1).await.unwrap();
    let look = project.look().await;
    let texts = [
        last_passed_text(&last, Reader::Person, Utc::now()),
        look_text(&look, Reader::Person, Utc::now(), 0),
        before_restore_text(&look, Utc::now()),
        restored_text(&project.restore().await, Reader::Person, Utc::now()),
    ];
    for text in texts {
        assert!(text.contains("a?[2Jb?c.txt"), "{text}");
    }
}

#[tokio::test]
async fn structured_answers_have_the_fields_their_schemas_ask_for() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.check("cargo test", 1).await;
    let look = look_structured(&project.look().await, 200);
    assert_eq!(look["found"], true);
    assert_eq!(look["changed"][0]["path"], "src/lib.rs");
    assert_eq!(look["changed"][0]["change"], "modified");
    assert_eq!(look["failing_now"][0]["passed_then"], true);
    assert_eq!(look["last_green"]["passed"][0]["command"], "cargo test");
    let done = restored_structured(&project.restore().await);
    assert_eq!(done["restored"], true);
    assert_eq!(done["exact"], true);
    assert_eq!(done["put_back"][0], "src/lib.rs");
    for (value, schema) in [(look, look_schema()), (done, restored_schema())] {
        for field in schema["required"].as_array().unwrap() {
            assert!(value.get(field.as_str().unwrap()).is_some(), "{field}");
        }
        for field in value.as_object().unwrap().keys() {
            assert!(
                schema["properties"].get(field).is_some(),
                "{field} is described"
            );
        }
    }
}

#[tokio::test]
async fn a_pass_on_the_commit_a_branch_came_from_still_counts() {
    let project = Project::new();
    // The commit itself passed on main, and so did work on top of it that stayed there.
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "main's own, not committed\n");
    project.check("cargo test", 0).await;
    project.git(&["checkout", "-q", "-f", "-b", "feature"]);
    project.write("src/lib.rs", "feature\n");
    project.commit("feature");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs"]);
    project.restore().await;
    assert_eq!(
        project.read("src/lib.rs"),
        "one\n",
        "the commit, not what main had on top of it"
    );
}

#[tokio::test]
async fn files_that_pass_again_after_a_commit_belong_to_where_they_passed_last() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.git(&["checkout", "-q", "-b", "feature"]);
    project.commit("the same files, committed");
    project.check("cargo test", 0).await;
    assert_eq!(project.index().states.len(), 1, "the files are the same");
    project.write("src/lib.rs", "bad\n");
    project.commit("a mistake");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.branch.as_deref(), Some("feature"));
    assert_eq!(project.look().await.commits_since, Some(1));
    assert!(project.restore().await.exact);
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

#[tokio::test]
async fn a_lost_index_cannot_mix_up_the_files_of_a_state() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.write("src/new.rs", "new\n");
    let green = files_below(&project.root);
    project.check("cargo test", 0).await;
    fs::remove_file(project.shelf().index_path()).unwrap();
    // The same files again, but on another commit: what is on top of it is not the same.
    project.commit("the same files, committed");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.remove("src/new.rs");
    assert!(project.restore().await.exact);
    assert_eq!(files_below(&project.root), green);
}

#[tokio::test]
async fn contents_that_went_missing_are_kept_again_by_the_next_pass() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    for (path, _) in project.shelf().contents().values() {
        swap::remove_file(path).unwrap();
    }
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    assert!(project.restore().await.exact);
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

#[tokio::test]
async fn a_large_copy_for_the_undo_does_not_push_out_what_passed() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    // Contents that do not compress, so their size is the size kept.
    let mut seed = 1_u32;
    let noise: String = (0..40_000)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            char::from(b'!' + (seed >> 24) as u8 % 90)
        })
        .collect();
    project.write("data.txt", &noise);
    project.write("src/lib.rs", "bad\n");
    project.restore().await;
    let shelf = project.shelf();
    let mut index = shelf.load();
    shelf.tidy(&mut index, Utc::now(), 2_000).unwrap();
    assert_eq!(index.states.len(), 2, "both are needed");
    project.write("src/lib.rs", "worse\n");
    project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
}

#[tokio::test]
async fn a_submodule_is_named_and_left_alone() {
    let project = Project::new();
    let pin = |commit: char| {
        let row = format!("160000,{},vendor/lib", commit.to_string().repeat(40));
        project.git(&["update-index", "--add", "--cacheinfo", &row]);
        project.git(&["commit", "-q", "-m", "pin the submodule"]);
    };
    fs::create_dir_all(project.root.join("vendor/lib")).unwrap();
    pin('a');
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    pin('b');
    project.write("src/lib.rs", "bad\n");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs", "vendor/lib"]);
    let look = project
        .store
        .look(&project.root, &Ask::default(), Some(false))
        .await
        .unwrap();
    assert!(look.patch.unwrap().contains("Subproject commit bbbb"));
    let done = project.restore().await;
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert!(!done.exact);
    assert_eq!(done.left.len(), 1, "{done:?}");
    assert_eq!(done.left[0].reason, "it is a submodule");
    assert!(project.has("vendor/lib"));
}

#[tokio::test]
async fn two_restores_at_once_do_the_work_once() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    let (one, other) = tokio::join!(project.restore(), project.restore());
    assert!(one.exact && other.exact);
    let worked = [&one, &other]
        .iter()
        .filter(|done| done.before.is_some())
        .count();
    assert_eq!(worked, 1);
    assert_eq!(project.read("src/lib.rs"), "good\n");
    project.store.undo(&project.root).await.unwrap();
    assert_eq!(project.read("src/lib.rs"), "bad\n");
}

#[tokio::test]
async fn a_store_inside_the_checkout_stays_out_of_the_states() {
    let mut project = Project::new();
    project.store.dir = project.root.join("cache/green");
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    let failed = project.check("cargo test", 1).await.unwrap();
    assert_eq!(failed.changed, ["src/lib.rs"]);
    let done = project.restore().await;
    assert!(done.exact, "{done:?}");
    assert!(project.store.undo(&project.root).await.unwrap().exact);
    assert_eq!(project.git(&["status", "--short"]), " M src/lib.rs\n");
}

#[tokio::test]
async fn it_works_from_a_folder_of_the_checkout_and_keeps_that_folder() {
    let project = Project::new();
    project.write("src/lib.rs", "good\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "bad\n");
    project.write("tools/new/x.sh", "x\n");
    let folder = project.root.join("tools/new");
    let done = project
        .store
        .restore(&folder, &Ask::default())
        .await
        .unwrap();
    assert!(done.exact, "{done:?}");
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert!(folder.is_dir() && !project.has("tools/new/x.sh"));
}

/// A small repeatable source of numbers.
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % sides
    }

    fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.roll(list.len())]
    }
}

/// Paths that get in each other's way, that git ignores, and that look like credentials.
const SOME_PATHS: [&str; 16] = [
    "a.txt",
    "b/c.txt",
    "b/d.txt",
    "b/e/f.txt",
    "b/e/g.txt",
    "g",
    "g/h.txt",
    "g/i/j.txt",
    "run.sh",
    "link",
    "with space.txt",
    "-ünï.txt",
    "one.local",
    "b/two.local",
    "build/out.bin",
    ".env",
];

#[cfg(unix)]
impl Project {
    /// Do something to the files or to the repository that a person or an agent may do.
    fn meddle(&self, dice: &mut Dice) -> String {
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&self.root)
                .output()
                .unwrap();
            format!("git {} -> {}", args.join(" "), output.status.success())
        };
        let path = dice.pick(&SOME_PATHS);
        let full = self.root.join(path);
        let clear = || {
            // Make room: whatever is there goes, and so does a file where a folder is needed.
            for (end, _) in path.match_indices('/') {
                let above = self.root.join(&path[..end]);
                if fs::symlink_metadata(&above).is_ok_and(|meta| !meta.is_dir()) {
                    fs::remove_file(above).unwrap();
                }
            }
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.is_dir() => fs::remove_dir_all(&full).unwrap(),
                Ok(_) => fs::remove_file(&full).unwrap(),
                Err(_) => {}
            }
            fs::create_dir_all(full.parent().unwrap()).unwrap();
        };
        match dice.roll(24) {
            0..=8 => {
                clear();
                let text = format!("content {}\n", dice.roll(6));
                fs::write(&full, &text).unwrap();
                format!("write {path}: {}", text.trim())
            }
            9..=11 => {
                let gone = fs::remove_file(&full).is_ok();
                format!("delete {path}: {gone}")
            }
            12 => {
                clear();
                let target = dice.pick(&["a.txt", "b", "../outside", "nowhere"]);
                std::os::unix::fs::symlink(target, &full).unwrap();
                format!("link {path} to {target}")
            }
            13 => {
                let on = dice.roll(2) == 0;
                let file = fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file());
                if file {
                    set_executable(&full, on);
                }
                format!("mode {path}: {on} {file}")
            }
            14 | 15 => git(&["add", "-A"]),
            16 => git(&["add", "-f", path]),
            17 | 18 => git(&["commit", "-q", "-a", "-m", "work"]),
            19 => git(&["rm", "-q", "--cached", path]),
            20 => git(&["update-index", "--assume-unchanged", path]),
            21 => {
                let rules = dice.pick(&[
                    "build/\n*.local\n",
                    "build/\n*.local\nb/d.txt\n",
                    "build/\n*.local\ng\n",
                    "build/\n",
                ]);
                self.write(".gitignore", rules);
                format!("ignore {rules:?}")
            }
            22 => git(&["checkout", "-q", "-B", dice.pick(&["main", "two", "three"])]),
            _ => git(&["checkout", "-q", "--detach"]),
        }
    }

    /// The files git shows: not the ignored ones.
    fn shown(&self) -> BTreeSet<String> {
        let listed = self.git(&["ls-files", "-z", "-co", "--exclude-standard"]);
        listed
            .split('\0')
            .filter(|path| !path.is_empty() && self.has(path))
            .map(str::to_string)
            .collect()
    }
}

/// The paths two looks at the files do not agree on, with what each saw.
#[cfg(unix)]
fn unlike(
    now: &BTreeMap<String, (Vec<u8>, bool)>,
    then: &BTreeMap<String, (Vec<u8>, bool)>,
) -> Vec<String> {
    let say = |file: Option<&(Vec<u8>, bool)>| match file {
        Some((bytes, on)) => format!("{:?} {on}", String::from_utf8_lossy(bytes)),
        None => "nothing".to_string(),
    };
    let paths: BTreeSet<&String> = now.keys().chain(then.keys()).collect();
    paths
        .into_iter()
        .filter(|path| now.get(*path) != then.get(*path))
        .map(|path| {
            format!(
                "{path}: {}, was {}",
                say(now.get(path)),
                say(then.get(path))
            )
        })
        .collect()
}

/// Whatever happens to a checkout, going back changes what it says it changes, never touches
/// the repository, and an undo gives back every byte.
///
/// `LAST_GREEN_ROUNDS` runs more of it, `LAST_GREEN_SEED` starts at another place.
#[cfg(unix)]
#[tokio::test]
async fn no_mixture_of_changes_loses_a_byte() {
    let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let rounds: u64 = number("LAST_GREEN_ROUNDS").unwrap_or(6);
    let first: u64 = number("LAST_GREEN_SEED").unwrap_or(1);
    for seed in first..first + rounds {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let project = Project::new();
        let mut log: Vec<String> = Vec::new();
        // What each state that passed looked like, the files nobody keeps left out.
        let mut passed: HashMap<String, BTreeMap<String, (Vec<u8>, bool)>> = HashMap::new();
        for _ in 0..14 {
            for _ in 0..1 + dice.roll(5) {
                log.push(project.meddle(&mut dice));
            }
            // Git was told not to look at a file, and that is a folder now, or below a file or
            // a link. Then it says that the file is there, and nobody can know better.
            for line in project.git(&["ls-files", "-v"]).lines() {
                let Some(path) = line.strip_prefix("h ") else {
                    continue;
                };
                if project.root.join(path).is_dir() || !swap::inside(&project.root, path) {
                    project.git(&["update-index", "--no-assume-unchanged", path]);
                }
            }
            // Of a tracked folder that is a file now no snapshot can be taken.
            let Ok(snapshot) = CheckoutSnapshot::capture(&project.root).await else {
                let before = files_below(&project.root);
                let answer = project.store.restore(&project.root, &Ask::default()).await;
                assert!(answer.unwrap_err().contains("cannot be read"));
                assert_eq!(files_below(&project.root), before);
                continue;
            };
            if dice.roll(2) == 0 {
                let tree = snapshot.target_tree.clone();
                let withheld: Vec<&str> =
                    snapshot.withheld.iter().map(|item| &*item.path).collect();
                let listed = project.git(&["ls-files", "-v"]);
                let hidden = |path: &str| listed.lines().any(|line| line == format!("h {path}"));
                let shown = project.shown();
                let mut files = files_below(&project.root);
                files.retain(|path, _| {
                    shown.contains(path) && !withheld.contains(&&**path) && !hidden(path)
                });
                let exit = i32::from(dice.roll(4) == 0);
                project.check("cargo test", exit).await;
                log.push(format!("check {} exit {exit}", short(&tree)));
                if exit == 0 {
                    passed.insert(tree, files);
                }
            }
            if passed.is_empty() || dice.roll(2) == 0 {
                continue;
            }
            let kept: Vec<String> = project
                .index()
                .states
                .iter()
                .map(|s| s.tree.clone())
                .collect();
            let state = kept[dice.roll(kept.len())].clone();
            let ask = Ask {
                state: Some(state.clone()),
                command: None,
            };
            let before = files_below(&project.root);
            let repository = project.repository();
            let answer = project.store.restore(&project.root, &ask).await;
            let after = files_below(&project.root);
            let story = || format!("seed {seed}: {log:#?}\nto {state}: {answer:#?}");
            assert_eq!(project.repository(), repository, "{}", story());
            let done = match &answer {
                Ok(done) => done,
                Err(refusal) => {
                    assert_eq!(after, before, "a refusal changes nothing: {}", story());
                    // The one reason to refuse here: a folder git tracks files in would be a
                    // file, and of that no snapshot can be taken.
                    assert!(refusal.contains("Not a directory"), "{}", story());
                    continue;
                }
            };
            let told: BTreeSet<&String> = done.written.iter().chain(&done.removed).collect();
            for path in before.keys().chain(after.keys()) {
                if before.get(path) != after.get(path) {
                    assert!(told.contains(path), "{path} changed unsaid: {}", story());
                }
            }
            for left in &done.left {
                let same = before.get(&left.path) == after.get(&left.path);
                assert!(same, "{} was left alone: {}", left.path, story());
            }
            if let (true, Some(files)) = (done.exact, passed.get(&state)) {
                let listed = project.git(&["ls-files", "-v"]);
                for (path, file) in files {
                    // Nobody can say it of a file no snapshot looks at, and of a tracked file
                    // that is a folder now a snapshot says that it is still there.
                    let hidden = listed.lines().any(|line| line == format!("h {path}"))
                        || project.root.join(path).is_dir();
                    if !hidden && !done.not_compared.iter().any(|item| item.path == *path) {
                        assert_eq!(after.get(path), Some(file), "{path}: {}", story());
                    }
                }
            }
            assert!(
                done.exact || !done.left.is_empty(),
                "no reason: {}",
                story()
            );
            if done.before.is_some() {
                let undone = project.store.undo(&project.root).await;
                let again = files_below(&project.root);
                let wrong = unlike(&again, &before);
                assert!(wrong.is_empty(), "{wrong:#?} {undone:#?}: {}", story());
                assert_eq!(project.repository(), repository, "{}", story());
                if dice.roll(2) == 0 {
                    // Go on from the state that was restored.
                    let redone = project.store.undo(&project.root).await;
                    let wrong = unlike(&files_below(&project.root), &after);
                    assert!(wrong.is_empty(), "{wrong:#?} {redone:#?}: {}", story());
                }
            }
            log.push(format!("restore {}", short(&state)));
        }
    }
}

/// What is known of a command goes by the files, by its time limit, and by how often it ran.
#[tokio::test]
async fn a_result_is_known_with_all_that_belongs_to_it() {
    let project = Project::new();
    let nothing = Beside::default();
    let snapshot = CheckoutSnapshot::capture(&project.root).await.unwrap();
    let head = Head::read(&project.root).await;
    let at = At::of(commit_of(&project.root, "HEAD").await.unwrap());
    let ran = |exit, run_id, cached, limit| Ran {
        command: "npm test",
        cwd: "",
        exit,
        run_id,
        beside: &nothing,
        cached,
        limit,
    };
    let known = |limit| {
        let mut known = project.store.outcomes("", "npm test 2>&1 | tail", limit);
        let known = known.remove(&snapshot.target_tree);
        known.map(|known| {
            let of = (known.passes, known.failures, known.passed_in_a_checkout);
            (known.seen.run_id.clone(), of)
        })
    };
    let is = |run_id: &str, of: (u32, u32, bool)| Some((run_id.to_string(), of));
    assert_eq!(known(None), None);
    let (store, tree) = (&project.store, &snapshot.target_tree);
    // From the cache, and nobody here knows of the run it came from.
    let other = "a".repeat(40);
    let cached = [ran(0, "0", true, Some(10))];
    store.record_on(&project.root, &at, &other, &cached).await;
    let outcome = store.outcomes("", "npm test", None).remove(&other).unwrap();
    assert_eq!((outcome.passes, outcome.seen.limit), (0, None));
    store
        .record_on(&project.root, &at, tree, &[ran(0, "1", false, None)])
        .await;
    assert_eq!(known(None), is("1", (1, 0, false)));
    // The answer from the cache is none of its own, here and in a checkout; one more run is.
    store
        .record(&snapshot, &head, &[ran(0, "1b", true, None)])
        .await;
    assert_eq!(known(None).unwrap().1, (1, 0, true));
    store
        .record_on(&project.root, &at, tree, &[ran(0, "2", true, None)])
        .await;
    assert_eq!(known(None).unwrap().1, (1, 0, true));
    store
        .record_on(&project.root, &at, tree, &[ran(0, "3", false, None)])
        .await;
    assert_eq!(known(None).unwrap().1, (2, 0, true));
    // In a checkout with these files.
    store
        .record(&snapshot, &head, &[ran(0, "4", false, None)])
        .await;
    assert_eq!(known(None).unwrap().1, (3, 0, true));
    // One that came out the other way is not forgotten for it, and does not make it forgotten.
    store
        .record_on(&project.root, &at, tree, &[ran(1, "5", false, None)])
        .await;
    assert_eq!(known(None).unwrap().1, (3, 1, true));

    // What passed within ten seconds passes with more time, and without a limit. What failed
    // within them might have been stopped by them. What passed without a limit might take longer.
    let known_with = |limit| {
        let of = known(limit).map(|(_, of)| of);
        of.map(|(passes, failures, _)| (passes, failures))
    };
    assert_eq!(known_with(Some(10)), None);
    store
        .record_on(&project.root, &at, tree, &[ran(0, "6", false, Some(10))])
        .await;
    store
        .record_on(&project.root, &at, tree, &[ran(1, "7", false, Some(10))])
        .await;
    assert_eq!(known_with(Some(5)), None);
    assert_eq!(known_with(Some(10)), Some((1, 1)));
    assert_eq!(known_with(Some(20)), Some((1, 0)));
    assert_eq!(known_with(None), Some((4, 1)));
}
