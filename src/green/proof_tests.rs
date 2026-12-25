//! What a commit's files passed, on real git checkouts in temporary folders.

use chrono::Utc;

use super::super::compare::What;
use super::super::say::Reader;
use super::super::tests::Project;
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

fn commands(seen: &[Seen]) -> Vec<&str> {
    seen.iter().map(|seen| seen.command.as_str()).collect()
}

/// The files that are different in the commit, and how.
fn different(proof: &Proof) -> Vec<(&str, What)> {
    let changes = proof.elsewhere.iter().flat_map(|other| &other.changes);
    changes
        .map(|item| (item.path.as_str(), item.change))
        .collect()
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
            "**Checked on exactly this commit** ({}):\n\n- `cargo clippy` passed in 1.2 s\n- `cargo test` passed in 1.2 s\n\nRun remotely with [MachineStream](https://machinestream.io).",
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
    assert_eq!(different(&proof), [("src/new.rs", What::Deleted)]);
    assert_eq!(proof.is_checkout, Some(false));
    let said = text(&proof);
    assert!(
        said.starts_with("No check passed on exactly the files of commit "),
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
        structured["passed_on_other_files"][0]["different_in_commit"][0],
        json!({"path": "src/new.rs", "change": "missing"})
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
        [("README.md", What::Modified), ("docs/a.md", What::Added)]
    );
    let said = text(&proof);
    assert!(
        said.contains("\n  changed  README.md\n  new      docs/a.md\n"),
        "{said}"
    );
    assert!(
        said.ends_with(
            "The checkout holds exactly this commit, so a check that passes now counts for it."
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
    assert!(
        said.ends_with("Commit them or take them out first."),
        "{said}"
    );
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
    assert!(said.contains("\n- `npm test` passed in 1.2 s\n- `npm run lint` failed (exit 2)\n"));

    // The newest result of a command is the one that counts.
    project.check("npm test", 1).await;
    let proof = project.proof(None).await;
    assert!(proof.passed.is_empty());
    assert_eq!(markdown(&proof), None);
    assert!(text(&proof).contains("Failed on them: `npm test`, `npm run lint`."));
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
    assert!(text(&start).ends_with(
        "\nNext: A check counts for this commit when it passes with exactly its files checked out."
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
        ])
        .await;
    project.commit("two");
    let proof = project.proof(None).await;
    assert_eq!(proof.passed.len(), 3);
    let said = markdown(&proof).unwrap();
    assert!(said.contains("- `npm test` passed"), "{said}");
    assert!(
        !said.contains("10.1.2.3") && !said.contains("/srv/me"),
        "{said}"
    );
    assert!(
        text(&proof)
            .contains("Not in it, because of a place, a person or a secret in the command: 2."),
        "{}",
        text(&proof)
    );

    // With nothing left, there is no description.
    let project = Project::new();
    project.write("src/lib.rs", "two\n");
    project.check("npm test -- --cache /home/me/cache", 0).await;
    project.commit("two");
    let proof = project.proof(None).await;
    assert_eq!((proof.passed.len(), markdown(&proof)), (1, None));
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
    assert!(said.contains("\n- and 3 more\n"), "{said}");

    assert_eq!(code("npm test"), "`npm test`");
    assert_eq!(
        code("npm test -- -t 'a `b` c'"),
        "`` npm test -- -t 'a `b` c' ``"
    );
    assert_eq!(code("a ``` b"), "```` a ``` b ````");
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
    elsewhere.passed[0].cwd = "a\u{1b}[31m".to_string();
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
