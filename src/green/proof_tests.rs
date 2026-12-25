//! What a commit's files passed, on real git checkouts in temporary folders.

use std::fs;

use chrono::Utc;

use super::super::say::Reader;
use super::super::tests::{set_executable, Project};
use super::super::Beside;
use super::*;

impl Project {
    async fn proof(&self, commit: Option<&str>) -> Proof {
        self.store.proof(&self.root, commit).await.unwrap()
    }
}

/// Every command took this long.
fn took(_: &Seen) -> Option<f64> {
    Some(1.25)
}

fn markdown(proof: &Proof) -> Option<String> {
    proof_markdown(proof, &took)
}

fn text(proof: &Proof) -> String {
    proof_text(proof, &took, Reader::Agent, Utc::now())
}

fn commands(found: &[Found]) -> Vec<&str> {
    found.iter().map(|one| one.seen.command.as_str()).collect()
}

/// The files that are different in the commit from those that passed, and how.
fn different(proof: &Proof) -> Vec<(&str, How)> {
    let changes = proof.elsewhere.iter().flat_map(|other| &other.changes);
    changes.map(|one| (one.path.as_str(), one.how)).collect()
}

/// The files that are different in the commit from the checkout.
fn uncommitted(proof: &Proof) -> Vec<(&str, How)> {
    let changes = proof.uncommitted.iter();
    changes.map(|one| (one.path.as_str(), one.how)).collect()
}

#[tokio::test]
async fn what_passed_before_it_was_committed_counts_for_the_commit() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.write("src/new.rs", "new\n");
    project.check("cargo test", 0).await;
    project.check("cargo clippy", 0).await;
    project.commit("Add the parser\n\nWith a body.");
    let before = project.repository();

    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["cargo clippy", "cargo test"]);
    assert!(proof.is_head && proof.failed.is_empty() && proof.elsewhere.is_empty());
    assert_eq!(proof.is_checkout, Some(true));
    let id = project.git(&["rev-parse", "HEAD"]);
    assert_eq!(proof.commit.id, id.trim());
    assert_eq!(
        markdown(&proof).unwrap(),
        format!(
            "**Checked on exactly commit {}:**\n\n- `cargo clippy` passed in 1.2 s\n- `cargo test` passed in 1.2 s\n\nRun remotely with [MachineStream](https://machinestream.io).",
            &id[..10]
        )
    );
    let said = text(&proof);
    let first = format!(
        "Passed on exactly the files of commit {} (Add the parser):\n  `cargo clippy`, 1.2 s, ",
        &id[..10]
    );
    assert!(said.starts_with(&first), "{said}");
    assert!(
        said.ends_with("\nNext: Put the Markdown into the pull request's description."),
        "{said}"
    );
    assert!(proof_structured(&proof, &took)["proven"] == true);
    assert_eq!(project.repository(), before, "it only looks");
}

#[tokio::test]
async fn a_new_file_that_was_never_added_is_named() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.write("src/new.rs", "new\n");
    project.check("cargo test", 0).await;
    project.git(&["add", "src/lib.rs"]);
    project.git(&["commit", "-q", "-m", "half of it"]);

    let proof = project.proof(None).await;
    assert!(proof.passed.is_empty());
    assert_eq!(markdown(&proof), None);
    assert_eq!(different(&proof), [("src/new.rs", How::Missing)]);
    assert_eq!(proof.is_checkout, Some(false));
    let said = text(&proof);
    assert!(
        said.starts_with("No check of MachineStream passed on exactly the files of commit "),
        "{said}"
    );
    assert!(
        said.contains(
            ", on other files: `cargo test`. Different in the commit:\n  missing  src/new.rs\n"
        ),
        "{said}"
    );
    // Nothing has to run again: what passed is still there.
    assert!(
        said.contains("those checks count without another run"),
        "{said}"
    );
    let structured = proof_structured(&proof, &took);
    assert_eq!(structured["proven"], false);
    assert_eq!(
        structured["passed_on_other_files"][0]["different"][0],
        json!({"path": "src/new.rs", "in_commit": "missing"})
    );

    project.commit("the rest");
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["cargo test"]);
}

#[tokio::test]
async fn an_edit_after_the_check_is_named_and_a_new_check_counts() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project
        .checks(&[("cargo test", 0), ("cargo fmt --check", 0)])
        .await;
    project.write("README.md", "# more\n");
    project.write("docs/a.md", "a\n");
    project.check("cargo fmt --check", 0).await;
    project.commit("with an edit");

    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["cargo fmt --check"]);
    assert_eq!(proof.elsewhere.len(), 1);
    assert_eq!(commands(&proof.elsewhere[0].passed), ["cargo test"]);
    assert_eq!(
        different(&proof),
        [("README.md", How::Changed), ("docs/a.md", How::Extra)]
    );
    let said = text(&proof);
    assert!(
        said.contains("\n  changed  README.md\n  extra    docs/a.md\n"),
        "{said}"
    );
    assert!(
        said.ends_with(
            "The checkout holds exactly this commit, so a check that passes on MachineStream now counts for it."
        ),
        "{said}"
    );
    // The description says only what is true of this commit.
    assert!(!markdown(&proof).unwrap().contains("cargo test"));

    project.check("cargo test", 0).await;
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["cargo test", "cargo fmt --check"]);
    assert!(proof.elsewhere.is_empty());
}

#[tokio::test]
async fn changes_on_top_of_the_commit_are_said() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "three\n");
    project.commit("another one");
    project.write("src/lib.rs", "four\n");
    let proof = project.proof(None).await;
    assert_eq!(proof.is_checkout, Some(false));
    let said = text(&proof);
    let next = format!("\nNext: Run the checks on exactly this commit: `check` or `check_parallel` with `commit: \"{}\"`. The checkout stays as it is.", proof.id());
    assert!(said.ends_with(&next), "{said}");
}

#[tokio::test]
async fn what_failed_on_the_commit_is_not_hidden() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project
        .checks(&[("npm test", 0), ("npm run lint", 2)])
        .await;
    project.commit("start of it");
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.failed), ["npm run lint"]);
    assert!(text(&proof).contains("\nFailed on them: `npm run lint`.\n"));
    let said = markdown(&proof).unwrap();
    assert!(said.contains("\n- `npm run lint` failed (exit 2)\n- `npm test` passed in 1.2 s\n"));
    assert!(!proof.is_proven());
    assert_eq!(proof_structured(&proof, &took)["proven"], false);

    // The newest result of a command is the one that counts.
    project.check("npm test", 1).await;
    let proof = project.proof(None).await;
    assert!(proof.passed.is_empty());
    assert_eq!(markdown(&proof), None);
    assert!(text(&proof).contains("Failed on them: `npm test`; `npm run lint`."));
}

#[tokio::test]
async fn an_older_commit_is_named_by_whatever_git_takes() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.commit("two");
    project.git(&["tag", "v2"]);
    project.write("src/lib.rs", "three\n");
    project.commit("three");
    for name in ["HEAD~1", "v2", "main^"] {
        let proof = project.proof(Some(name)).await;
        assert_eq!(commands(&proof.passed), ["cargo test"], "{name}");
        assert!(!proof.is_head);
        assert_eq!(proof.commit.subject, "two");
    }
    // Of another commit it says what ran on it, and compares nothing.
    let start = project.proof(Some("HEAD~2")).await;
    assert!(start.passed.is_empty() && start.elsewhere.is_empty());
    assert!(text(&start).contains(
        "\nNext: Run the checks on exactly this commit: `check` or `check_parallel` with"
    ));
    for (name, why) in [
        ("nowhere", "no commit is called nowhere"),
        ("--all", "no commit is called --all"),
        ("v2^{tree}", "no commit is called v2^{tree}"),
    ] {
        let error = project.store.proof(&project.root, Some(name)).await;
        assert_eq!(error.unwrap_err(), why);
    }
}

#[tokio::test]
async fn without_a_commit_there_is_nothing_to_say() {
    let project = Project::new();
    project.git(&["checkout", "-q", "--orphan", "fresh"]);
    let error = project.store.proof(&project.root, None).await.unwrap_err();
    assert_eq!(error, "there is no commit yet");
    let outside = tempfile::tempdir().unwrap();
    let error = project.store.proof(outside.path(), None).await.unwrap_err();
    assert_eq!(error, "this folder is not inside a git repository");
}

#[tokio::test]
async fn what_belongs_to_somebody_is_not_for_a_description() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project
        .checks(&[
            ("npm test", 0),
            ("npx playwright test --base-url=http://10.1.2.3:8080", 0),
            ("cargo test --manifest-path /srv/me/project/Cargo.toml", 0),
            ("npm test -- --cache /home/me/cache", 1),
        ])
        .await;
    project.commit("two");
    let proof = project.proof(None).await;
    let said = markdown(&proof).unwrap();
    // What ran and how it ended is told all the same.
    for line in [
        "- `npm test -- --cache …` failed (exit 1)",
        "- `cargo test --manifest-path …` passed in 1.2 s",
        "- `npx playwright test --base-url=…` passed in 1.2 s",
        "- `npm test` passed in 1.2 s",
    ] {
        assert!(said.lines().any(|one| one == line), "{line}\n{said}");
    }
    // Whoever asks reads it in full.
    let said = text(&proof);
    assert!(said.contains("--manifest-path /srv/me/project/Cargo.toml`"));

    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("npm test -- --cache /home/me/cache", 0).await;
    project.commit("two");
    let said = text(&project.proof(None).await);
    assert!(
        said.ends_with("Next: Put the Markdown into the pull request's description. A `…` in it stands for a place, a person or a secret in the command."),
        "{said}"
    );
}

#[tokio::test]
async fn many_checks_and_odd_ones_make_a_readable_list() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    let many: Vec<String> = (0..LISTED + 3)
        .map(|n| format!("cargo test case{n}"))
        .collect();
    let ran: Vec<(&str, i32)> = many.iter().map(|command| (command.as_str(), 0)).collect();
    project.checks(&ran).await;
    project.commit("two");
    let said = markdown(&project.proof(None).await).unwrap();
    assert_eq!(said.matches("\n- `cargo test case").count(), LISTED);
    assert!(said.contains("\n- and 3 more passed\n"), "{said}");

    assert_eq!(code("npm test"), "`npm test`");
    assert_eq!(
        code("npm test -- -t 'a `b` c'"),
        "`` npm test -- -t 'a `b` c' ``"
    );
    assert_eq!(code("a ``` b"), "```` a ``` b ````");
}

/// A type check takes files along that git ignores. They are in no commit, and one of them may be
/// the new file that nobody added.
#[tokio::test]
async fn files_that_git_ignores_are_named_with_the_check_that_had_them() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    let files = ["drafts/offer.ts", "build/types/a.d.ts"].map(str::to_string);
    let config = ["build/types", "drafts", "elsewhere"].map(str::to_string);
    let beside = Beside::new(files.to_vec(), &config);
    let nothing = Beside::default();
    let snapshot = CheckoutSnapshot::capture(&project.root).await.unwrap();
    let head = Head::read(&project.root).await;
    let ran = |command, beside| super::super::Ran {
        command,
        cwd: "",
        exit: 0,
        run_id: "20260101-000000-abcd",
        beside,
        cached: false,
        limit: None,
    };
    let both = [ran("npx tsc --noEmit", &beside), ran("npm test", &nothing)];
    project.store.record(&snapshot, &head, &both).await;
    project.commit("two");
    let proof = project.proof(None).await;
    // Others read what the config calls them, and not what somebody calls a file of their own.
    let said = markdown(&proof).unwrap();
    assert!(
        said.contains("\n- `npx tsc --noEmit` passed in 1.2 s, with files that git ignores: `build/types`, `drafts`\n"),
        "{said}"
    );
    assert!(said.contains("\n- `npm test` passed in 1.2 s\n"), "{said}");
    let said = text(&proof);
    assert!(
        said.contains(", with files that git ignores: drafts/offer.ts, build/types/a.d.ts\n"),
        "{said}"
    );
    assert!(
        said.ends_with(
            " If somebody wrote one of the files that git ignores by hand, the commit lacks it."
        ),
        "{said}"
    );
    let structured = proof_structured(&proof, &took);
    let with = |at: usize| structured["passed"][at]["with_ignored_files"].clone();
    assert_eq!((with(0), with(1)), (json!([]), json!(files)));
}

/// An older version noted a type check without a word on the files that git ignores, and took them
/// along for everything that was asked in the same call.
#[tokio::test]
async fn what_an_older_version_noted_is_told_as_far_as_it_is_known() {
    let project = Project::new();
    let older = |project: &Project| {
        let shelf = project.shelf();
        let mut index = shelf.load();
        index.seen.iter_mut().for_each(|seen| seen.beside = None);
        shelf.save(&mut index).unwrap();
    };
    project.write("src/lib.rs", "two\n");
    project
        .checks(&[("npx tsc --noEmit", 0), ("npm run lint", 0)])
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    project.check("npm test", 0).await;
    older(&project);
    project.commit("two");
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["npm test"]);
    // The commit has all of these files, so nothing in it is different.
    assert!(proof.failed.is_empty() && proof.elsewhere.is_empty());

    // That it failed is known.
    let project = Project::new();
    project.check("npm test", 0).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    project.check("npx tsc --noEmit", 2).await;
    older(&project);
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.failed), ["npx tsc --noEmit"]);
    assert!(!proof.is_proven());
    // It passed after that, with nobody knows what: then it is not told either way.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    project.check("npx tsc --noEmit", 0).await;
    older(&project);
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["npm test"]);
    assert!(proof.failed.is_empty());
    // One that this version noted counts.
    project.check("npx tsc --noEmit", 0).await;
    let proof = project.proof(None).await;
    assert_eq!(commands(&proof.passed), ["npx tsc --noEmit", "npm test"]);
}

/// Agents make the branch just before the commit.
#[tokio::test]
async fn a_branch_made_after_the_check_hides_nothing() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.write("src/new.rs", "new\n");
    project.check("cargo test", 0).await;
    project.git(&["switch", "-q", "-c", "add-new"]);
    project.git(&["add", "src/lib.rs"]);
    project.git(&["commit", "-q", "-m", "half of it"]);
    let proof = project.proof(None).await;
    assert_eq!(different(&proof), [("src/new.rs", How::Missing)]);
    assert!(proof.elsewhere[0].is_checkout && proof.uncommitted.is_empty());
    // Also when the files have changed since.
    project.write("src/lib.rs", "three\n");
    let proof = project.proof(None).await;
    assert_eq!(different(&proof), [("src/new.rs", How::Missing)]);
    assert!(!proof.elsewhere[0].is_checkout);
}

/// Where no check says so, the checkout does.
#[tokio::test]
async fn what_is_not_committed_is_named_without_any_check() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.write("src/new.rs", "new\n");
    project.remove("src/old.rs");
    project.git(&["add", "src/lib.rs"]);
    project.git(&["commit", "-q", "-m", "half of it"]);
    let proof = project.proof(None).await;
    assert!(proof.elsewhere.is_empty());
    // One is missing in the commit, and one is in it that is deleted here.
    let expected = [("src/new.rs", How::Missing), ("src/old.rs", How::Extra)];
    assert_eq!(uncommitted(&proof), expected);
    let said = text(&proof);
    assert!(
        said.contains("\nDifferent in the commit from the checkout:\n  missing  src/new.rs\n  extra    src/old.rs\n"),
        "{said}"
    );
    let structured = proof_structured(&proof, &took);
    assert_eq!(
        structured["different_from_checkout"][0]["path"],
        "src/new.rs"
    );
    // Of a commit that is not checked out, the checkout says nothing.
    let other = project.proof(Some("HEAD~1")).await;
    assert!(uncommitted(&other).is_empty());
    assert_eq!(other.is_checkout, None);
}

/// Whoever reads that something passed is told what did not.
#[tokio::test]
async fn no_failure_is_left_out() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    // It fails twice, and then it passes.
    project.checks(&[("npm test", 1)]).await;
    project.checks(&[("npm test", 0)]).await;
    project.commit("two");
    let proof = project.proof(None).await;
    assert!(proof.is_proven());
    let said = markdown(&proof).unwrap();
    assert!(
        said.contains("- `npm test` passed in 1.2 s, after a failure on the same files\n"),
        "{said}"
    );

    // One with something in it that is not for others is told with the rest.
    project
        .checks(&[("npm test -- --cache /home/me/cache", 1)])
        .await;
    let proof = project.proof(None).await;
    assert!(!proof.is_proven());
    let said = markdown(&proof).unwrap();
    assert!(
        said.contains(":**\n\n- `npm test -- --cache …` failed (exit 1)\n"),
        "{said}"
    );

    // A long list does not hide it.
    let many: Vec<String> = (0..LISTED).map(|n| format!("cargo test case{n}")).collect();
    let mut ran = vec![("npm run lint", 2)];
    ran.extend(many.iter().map(|command| (command.as_str(), 0)));
    project.checks(&ran).await;
    let said = markdown(&project.proof(None).await).unwrap();
    assert!(
        said.contains(":**\n\n- `npm run lint` failed (exit 2)\n"),
        "{said}"
    );
    assert!(said.contains("\n- and 3 more passed\n"), "{said}");
}

#[tokio::test]
async fn a_failure_after_the_pass_is_said() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.write("src/lib.rs", "three\n");
    project.check("cargo test", 1).await;
    project.write("README.md", "# more\n");
    project.commit("with the failure in it");
    let said = text(&project.proof(None).await);
    assert!(
        said.contains(
            ", on other files: `cargo test`, and failed after that. Different in the commit:\n"
        ),
        "{said}"
    );
}

/// A tree is the same files wherever they are.
#[tokio::test]
async fn another_checkout_of_this_machine_counts() {
    let project = Project::new();
    let other = project.root.with_file_name("linked");
    project.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "feature",
        other.to_str().unwrap(),
    ]);
    fs::write(other.join("src/lib.rs"), "from the worktree\n").unwrap();
    let snapshot = CheckoutSnapshot::capture(&other).await.unwrap();
    let head = Head::read(&other).await;
    let ran = super::super::Ran {
        command: "cargo test",
        cwd: "",
        exit: 0,
        run_id: "r",
        beside: &Beside::default(),
        cached: false,
        limit: None,
    };
    project.store.record(&snapshot, &head, &[ran]).await;
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "there"]] {
        let mut git = std::process::Command::new("git");
        assert!(git
            .args(args)
            .current_dir(&other)
            .status()
            .unwrap()
            .success());
    }
    let proof = project.proof(Some("feature")).await;
    assert_eq!(commands(&proof.passed), ["cargo test"]);
}

/// Some settings have git overlook what is on the disk: whether a file can be run, or how its lines
/// end.
#[cfg(unix)]
#[tokio::test]
async fn what_git_overlooks_is_no_difference() {
    let project = Project::new();
    project.git(&["config", "core.fileMode", "false"]);
    set_executable(&project.root.join("src/old.rs"), true);
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.commit("two");
    let proof = project.proof(None).await;
    assert_eq!(proof.is_checkout, Some(true));
    assert_eq!(commands(&proof.passed), ["cargo test"]);

    // Here git keeps ends of lines that the check did not have. A new check has them.
    let project = Project::new();
    project.write("lines.txt", "one\r\ntwo\r\n");
    project.commit("with these ends");
    project.git(&["config", "core.autocrlf", "true"]);
    project.write("lines.txt", "one\r\nthree\r\n");
    project.check("cargo test", 0).await;
    project.commit("another line");
    let proof = project.proof(None).await;
    assert_eq!(different(&proof), [("lines.txt", How::Changed)]);
    assert_eq!(proof.is_checkout, Some(true));
    project.check("cargo test", 0).await;
    assert_eq!(commands(&project.proof(None).await.passed), ["cargo test"]);

    // Only the mode is another one: that is no change of what is in it.
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    set_executable(&project.root.join("src/old.rs"), true);
    project.check("cargo test", 0).await;
    project.git(&["add", "src/lib.rs"]);
    project.git(&["commit", "-q", "-m", "without the mode"]);
    let proof = project.proof(None).await;
    assert_eq!(different(&proof), [("src/old.rs", How::Mode)]);
}

/// A repository can put another commit in the place of one. Nobody else has that.
#[tokio::test]
async fn a_commit_is_what_everybody_has() {
    let project = Project::new();
    project.write("src/lib.rs", "bad\n");
    project.commit("bad");
    let bad = project.git(&["rev-parse", "HEAD"]).trim().to_string();
    project.write("src/lib.rs", "good\n");
    project.commit("good");
    let good = project.git(&["rev-parse", "HEAD"]).trim().to_string();
    project.check("cargo test", 0).await;
    project.git(&["replace", &bad, &good]);
    let proof = project.proof(Some(&bad)).await;
    assert!(proof.passed.is_empty());
    assert_eq!(proof.commit.subject, "bad");
    assert_eq!(
        commands(&project.proof(Some(&good)).await.passed),
        ["cargo test"]
    );
    // Also when it is the one that is checked out, and git shows the other's files in its place.
    project.git(&["reset", "-q", "--hard", &bad]);
    assert_eq!(project.read("src/lib.rs"), "good\n");
    assert_eq!(project.git(&["status", "--porcelain"]), "");
    project.check("cargo clippy", 0).await;
    let proof = project.proof(None).await;
    assert_eq!(
        (proof.commit.id.as_str(), proof.is_head),
        (bad.as_str(), true)
    );
    assert!(proof.passed.is_empty(), "{:?}", proof.passed);
}

/// With ids of the other kind the snapshot has no files, and so the same ones as any other that
/// has none.
#[tokio::test]
async fn a_repository_with_other_ids_is_not_spoken_of() {
    let project = Project::new();
    project.git(&["rm", "-rq", "."]);
    project.git(&["commit", "-q", "-m", "nothing in it"]);
    project.check("cargo test", 0).await;
    assert!(project.proof(None).await.is_proven());
    let other = project.root.with_file_name("other");
    fs::create_dir(&other).unwrap();
    let git = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        assert!(git
            .args(args)
            .current_dir(&other)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q", "--object-format=sha256"]);
    fs::write(other.join("a.txt"), "never checked\n").unwrap();
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t.example",
        "commit",
        "-q",
        "-m",
        "a",
    ]);
    let error = project.store.proof(&other, None).await.unwrap_err();
    assert_eq!(error, OTHER_IDS);
}

#[tokio::test]
async fn the_next_step_leads_somewhere() {
    let person = |proof: &Proof| proof_text(proof, &took, Reader::Person, Utc::now());
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.commit("two");
    project.write("src/lib.rs", "three\n");
    project.commit("three");
    // The command is about the commit that was asked for.
    let proof = project.proof(Some("HEAD~1")).await;
    let command = format!("\nNext: Put it into the pull request. The Markdown alone: machinestream-mcp proof {} --markdown", proof.id());
    assert!(person(&proof).ends_with(&command), "{}", person(&proof));
    let project = Project::new();
    project.check("npm test", 0).await;
    // A failure comes before all of that.
    project.check("cargo test", 1).await;
    let said = text(&project.proof(None).await);
    assert!(
        said.contains("\nNext: Fix what failed on exactly these files"),
        "{said}"
    );
}

/// What a commit is called is somebody's text, and no text writes to a terminal.
#[tokio::test]
async fn a_message_and_a_folder_cannot_write_to_a_terminal() {
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("cargo test", 0).await;
    project.commit("two \u{1b}[31mred");
    let proof = project.proof(None).await;
    assert!(text(&proof).contains("(two ?[31mred)"), "{}", text(&proof));
    let mut elsewhere = proof.clone();
    elsewhere.passed[0].seen.cwd = "a\u{1b}[31m".to_string();
    assert!(markdown(&elsewhere)
        .unwrap()
        .contains(" in `a?[31m` passed"));
}

/// A commit is proven when git itself sees nothing in the checkout that is not in it, and
/// otherwise what git sees is what is named.
///
/// `LAST_GREEN_ROUNDS` runs more of it, `LAST_GREEN_SEED` starts at another place.
#[cfg(unix)]
#[tokio::test]
async fn git_agrees_on_what_is_in_a_commit() {
    use std::collections::BTreeSet;

    use super::super::tests::Dice;

    const NAMES: [&str; 7] = [
        "src/lib.rs",
        "src/new.rs",
        "src/deep/x.rs",
        "docs/a b.md",
        "docs/ü.md",
        "lines.txt",
        "run.sh",
    ];
    let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let rounds: u64 = number("LAST_GREEN_ROUNDS").unwrap_or(8);
    let first: u64 = number("LAST_GREEN_SEED").unwrap_or(1);
    let (mut whole, mut partly) = (0, 0);
    for seed in first..first + rounds {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let project = Project::new();
        project.git(&["config", "core.quotePath", "false"]);
        project.write(".gitattributes", "*.txt text eol=crlf\n");
        project.commit("line endings");
        for round in 0..6 {
            for _ in 0..1 + dice.roll(4) {
                let name = NAMES[dice.roll(NAMES.len())];
                let path = project.root.join(name);
                match dice.roll(6) {
                    0 => drop(std::fs::remove_file(&path)),
                    1 if path.is_file() => {
                        let flag = ["+x", "-x"][dice.roll(2)];
                        let done = std::process::Command::new("chmod")
                            .arg(flag)
                            .arg(&path)
                            .status();
                        assert!(done.unwrap().success());
                    }
                    2 => {
                        let _ = std::fs::remove_file(&path);
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::os::unix::fs::symlink(["lib.rs", "nowhere"][dice.roll(2)], &path)
                            .unwrap();
                    }
                    _ => {
                        let _ = std::fs::remove_file(&path);
                        project.write(name, &format!("{}\r\nend\r\n", dice.roll(3)));
                    }
                }
            }
            let command = format!("cargo test round{round}");
            project.check(&command, 0).await;
            let shown = |project: &Project| -> BTreeSet<String> {
                project
                    .git(&[
                        "status",
                        "--porcelain",
                        "--no-renames",
                        "--untracked-files=all",
                    ])
                    .lines()
                    .map(|line| line[3..].trim_matches('"').to_string())
                    .collect()
            };
            if dice.roll(2) == 0 {
                project.git(&["add", "-A"]);
            } else {
                for path in shown(&project) {
                    if dice.roll(2) == 0 {
                        project.git(&["add", "-A", "--", &path]);
                    }
                }
            }
            project.git(&["commit", "-q", "--allow-empty", "-m", "some of it"]);
            let left = shown(&project);
            let proof = project.proof(None).await;
            let at = format!("seed {seed}, round {round}, left {left:?}");
            assert_eq!(proof.is_checkout, Some(left.is_empty()), "{at}");
            let proven = commands(&proof.passed).contains(&command.as_str());
            assert_eq!(proven, left.is_empty(), "{at}");
            if proven {
                whole += 1;
                continue;
            }
            partly += 1;
            let newest = &proof.elsewhere[0];
            assert!(commands(&newest.passed).contains(&command.as_str()), "{at}");
            assert!(newest.is_checkout, "{at}");
            let named: BTreeSet<String> = newest
                .changes
                .iter()
                .map(|item| item.path.clone())
                .collect();
            assert_eq!(named, left, "{at}");
        }
    }
    assert!(
        whole > rounds && partly > rounds,
        "{whole} whole, {partly} not"
    );
}
