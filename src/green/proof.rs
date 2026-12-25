//! What passed on exactly the files of a commit.
//!
//! Every result is kept with the git tree of the files it was reached on, uncommitted work
//! included, and a commit has a tree as well. When the two are the same, the check ran on
//! exactly what was committed, whenever that was and whatever was checked out. When they are
//! not, what is different says why: often a new file that was never added.

use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, Utc};
use mcp_client::checkout_snapshot::CheckoutSnapshot;
use serde_json::{json, Value};

use super::compare::{differences, Change, Difference, What};
use super::git::{Commit, Head, Repo};
use super::index::{stamp, Index, Line, Seen, State};
use super::say::{
    change_lines, command_text, commands_text, nullable, path_text, results_schema, Reader,
};
use super::shelf::{shelf_for, Files, Shelf};
use super::{no_copy, GreenStore, COPY_LIMITS};
use crate::format::{age_text, seconds_text};
use crate::push_checks::is_somebodys_own;
use crate::routing::purpose;
use crate::status::one_line;

/// How long ago a command may have passed on other files and still be worth a word.
const LATELY_HOURS: i64 = 24;
/// The states such commands passed on that are compared with the commit.
const COMPARED: usize = 3;
/// Files named for each of them.
const FILES_NAMED: usize = 10;
/// Commands named one a line, and characters of each.
const LISTED: usize = 20;
const COMMAND_CHARS: usize = 200;
/// Characters of a commit's id that are shown. GitHub makes a link of as many.
const SHORT_COMMIT: usize = 10;
const SITE: &str = "https://machinestream.io";

/// What the checks say of a commit.
#[derive(Debug, Clone)]
pub struct Proof {
    pub commit: Commit,
    /// It is the commit that is checked out.
    pub is_head: bool,
    /// The newest result of each command on exactly its files, the newest first.
    pub passed: Vec<Seen>,
    pub failed: Vec<Seen>,
    /// What passed on this work lately, on other files than these. Only for the commit that
    /// is checked out.
    pub elsewhere: Vec<Elsewhere>,
    /// Whether the checkout holds exactly the commit's files now. `None`: nobody can say.
    pub is_checkout: Option<bool>,
}

/// Commands that passed on the same files, which are not those of the commit.
#[derive(Debug, Clone)]
pub struct Elsewhere {
    pub passed: Vec<Seen>,
    /// What is different in the commit.
    pub changes: Vec<Change>,
    /// The checkout still holds the files they passed on.
    pub is_checkout: bool,
}

/// How many seconds the command of a result took, when that is known.
pub type Took<'a> = &'a dyn Fn(&Seen) -> Option<f64>;

impl GreenStore {
    /// Which checks passed on exactly the files of `commit`: by default, the one that is
    /// checked out. Nothing is changed, and nothing runs.
    pub async fn proof(&self, folder: &Path, commit: Option<&str>) -> Result<Proof, String> {
        let start = CheckoutSnapshot::begin_with(folder, COPY_LIMITS)
            .await
            .map_err(no_copy)?;
        let root = start.root().to_path_buf();
        let repo = Repo::open(&root).await?;
        let commit = repo.commit(commit.unwrap_or("HEAD")).await?;
        let (now, head) = tokio::join!(start.complete(), Head::read(folder));
        // Changes that are too much to look at say nothing against a commit.
        let now = now.ok().map(|now| now.target_tree);
        let shelf = shelf_for(&self.dir, &root);
        let index = shelf.load();
        let is_head = head.commit.as_deref() == Some(commit.id.as_str());
        let (passed, failed) = index
            .results_on(&commit.tree)
            .into_iter()
            .cloned()
            .partition(|seen| seen.passed);
        let elsewhere = if is_head {
            let line = Line::of(&repo, head, &index).await;
            passed_elsewhere(&shelf, &repo, &index, &line, &commit.tree, now.as_deref()).await
        } else {
            Vec::new()
        };
        Ok(Proof {
            is_head,
            passed,
            failed,
            elsewhere,
            is_checkout: now.map(|now| now == commit.tree),
            commit,
        })
    }
}

/// The commands that passed on this work lately and never ran on the files of `tree`, by the
/// files they last passed on, the newest first.
async fn passed_elsewhere(
    shelf: &Shelf,
    repo: &Repo,
    index: &Index,
    line: &Line,
    tree: &str,
    now: Option<&str>,
) -> Vec<Elsewhere> {
    let since = stamp(Utc::now() - chrono::Duration::hours(LATELY_HOURS));
    let mut known: HashSet<(&str, &str)> =
        index.results_on(tree).into_iter().map(Seen::what).collect();
    let mut states: Vec<(&State, Vec<Seen>)> = Vec::new();
    let lately = |seen: &&Seen| seen.passed && seen.at >= since;
    for seen in index.seen.iter().rev().filter(lately) {
        let kept = index.state(&seen.tree);
        let Some(state) = kept.filter(|state| line.holds(&state.head, state.clean)) else {
            continue;
        };
        if !known.insert(seen.what()) {
            continue;
        }
        match states.iter_mut().find(|(one, _)| one.tree == state.tree) {
            Some((_, passed)) => passed.push(seen.clone()),
            None => states.push((state, vec![seen.clone()])),
        }
    }
    let committed = Files {
        base: tree.to_string(),
        ..Files::default()
    };
    let mut found = Vec::new();
    for (state, passed) in states.into_iter().take(COMPARED) {
        let Some(files) = shelf.files(&state.tree) else {
            continue;
        };
        // What cannot be compared is not spoken of.
        let Ok(different) = differences(repo, &files, &committed).await else {
            continue;
        };
        let mut changes: Vec<Change> = different.iter().map(Difference::change).collect();
        // A file the commit lacks explains the most.
        changes.sort_by_key(|item| match item.change {
            What::Deleted => 0,
            What::Modified => 1,
            What::Added => 2,
        });
        found.push(Elsewhere {
            passed,
            changes,
            is_checkout: now == Some(state.tree.as_str()),
        });
    }
    found
}

impl Proof {
    fn id(&self) -> &str {
        self.commit
            .id
            .get(..SHORT_COMMIT)
            .unwrap_or(&self.commit.id)
    }

    /// The results others may read: a command with something in it that belongs to a person or
    /// to this machine is not for them.
    fn for_others(&self) -> impl Iterator<Item = &Seen> {
        self.passed
            .iter()
            .chain(&self.failed)
            .filter(|seen| !is_private(&seen.command))
    }

    /// What comes next, for the `reader`.
    fn next_step(&self, reader: Reader) -> &'static str {
        let nothing_passed = self.passed.is_empty();
        if !nothing_passed && self.elsewhere.is_empty() {
            return match reader {
                Reader::Agent => "Put the Markdown into the pull request's description.",
                Reader::Person => "Put it into the pull request. The Markdown alone: machinestream-mcp proof --markdown",
            };
        }
        if self.elsewhere.iter().any(|other| other.is_checkout) {
            return "The checkout still holds exactly the files that passed. Commit the rest of them, and those checks count without another run. When one of them belongs in no commit, have git ignore it and check again.";
        }
        match (self.is_head, self.is_checkout) {
            (true, Some(true)) => {
                "The checkout holds exactly this commit, so a check that passes now counts for it."
            }
            (true, Some(false)) => {
                "The checkout has changes that are not in this commit, so a check that passes now does not count for it. Commit them or take them out first."
            }
            _ => "A check counts for this commit when it passes with exactly its files checked out.",
        }
    }
}

/// Whether a command names a place, a person or a secret.
fn is_private(command: &str) -> bool {
    purpose::secret_in(command).is_some() || command.split_whitespace().any(is_somebodys_own)
}

/// Text as code in Markdown, whatever backticks it holds.
fn code(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest + 1);
    match longest {
        0 => format!("{fence}{text}{fence}"),
        _ => format!("{fence} {text} {fence}"),
    }
}

/// How many more there are than are listed, as a last line.
fn and_more(count: usize) -> Option<String> {
    (count > LISTED).then(|| format!("and {} more", count - LISTED))
}

/// What a pull request's description can say of the commit. `None` when nothing passed on it.
pub fn proof_markdown(proof: &Proof, took: Took<'_>) -> Option<String> {
    let all: Vec<&Seen> = proof.for_others().collect();
    if !all.iter().any(|seen| seen.passed) {
        return None;
    }
    let mut lines = vec![
        format!("**Checked on exactly this commit** ({}):", proof.id()),
        String::new(),
    ];
    lines.extend(all.iter().take(LISTED).map(|seen| {
        let mut line = format!("- {}", code(&one_line(&seen.command, COMMAND_CHARS)));
        if !seen.cwd.is_empty() {
            line.push_str(&format!(" in {}", code(&path_text(&seen.cwd))));
        }
        line.push_str(&match (seen.passed, took(seen)) {
            (true, Some(seconds)) => format!(" passed in {}", seconds_text(seconds)),
            (true, None) => " passed".to_string(),
            (false, _) => format!(" failed (exit {})", seen.exit),
        });
        line
    }));
    lines.extend(and_more(all.len()).map(|more| format!("- {more}")));
    lines.push(String::new());
    lines.push(format!("Run remotely with [MachineStream]({SITE})."));
    Some(lines.join("\n"))
}

/// A proof as text.
pub fn proof_text(proof: &Proof, took: Took<'_>, reader: Reader, now: DateTime<Utc>) -> String {
    let subject = path_text(&one_line(&proof.commit.subject, 100));
    let commit = format!("{} ({subject})", proof.id());
    let mut lines = Vec::new();
    if proof.passed.is_empty() {
        lines.push(format!(
            "No check passed on exactly the files of commit {commit}."
        ));
    } else {
        lines.push(format!("Passed on exactly the files of commit {commit}:"));
        lines.extend(proof.passed.iter().take(LISTED).map(|seen| {
            let time = took(seen).map(|seconds| format!("{}, ", seconds_text(seconds)));
            format!(
                "  {}, {}{}",
                command_text(&seen.command, &seen.cwd),
                time.unwrap_or_default(),
                age_text(&seen.at, now)
            )
        }));
        lines.extend(and_more(proof.passed.len()).map(|more| format!("  {more}")));
    }
    if !proof.failed.is_empty() {
        lines.push(format!("Failed on them: {}.", commands_text(&proof.failed)));
    }
    for other in &proof.elsewhere {
        let when = other.passed.first().map(|seen| age_text(&seen.at, now));
        lines.push(format!(
            "Passed {}, on other files: {}. Different in the commit:",
            when.unwrap_or_default(),
            commands_text(&other.passed)
        ));
        lines.extend(change_lines(
            &other.changes,
            FILES_NAMED,
            |what| match what {
                What::Deleted => "missing",
                What::Modified => "changed",
                What::Added => "new",
            },
        ));
    }
    if let Some(markdown) = proof_markdown(proof, took) {
        lines.push("\nFor the pull request's description:\n".to_string());
        lines.push(markdown);
        let count = proof.passed.len() + proof.failed.len() - proof.for_others().count();
        if count > 0 {
            lines.push(format!(
                "\nNot in it, because of a place, a person or a secret in the command: {count}."
            ));
        } else {
            lines.push(String::new());
        }
    }
    lines.push(format!("Next: {}", proof.next_step(reader)));
    lines.join("\n")
}

fn results_json(seen: &[Seen], took: Took<'_>) -> Value {
    seen.iter()
        .map(|seen| {
            json!({"command": seen.command, "cwd": seen.cwd, "at": seen.at,
                "exit_code": seen.exit, "run_id": seen.run_id, "seconds": took(seen)})
        })
        .collect()
}

/// The structured form of a proof.
pub fn proof_structured(proof: &Proof, took: Took<'_>) -> Value {
    json!({
        "commit": proof.commit.id,
        "subject": proof.commit.subject,
        "tree": proof.commit.tree,
        "proven": !proof.passed.is_empty(),
        "passed": results_json(&proof.passed, took),
        "failed": results_json(&proof.failed, took),
        "passed_on_other_files": proof.elsewhere.iter().map(|other| json!({
            "passed": results_json(&other.passed, took),
            "different_in_commit": other.changes.iter().take(FILES_NAMED).map(|item| json!({
                "path": item.path,
                "change": match item.change {
                    What::Deleted => "missing",
                    What::Modified => "changed",
                    What::Added => "new",
                },
            })).collect::<Vec<_>>(),
            "different_count": other.changes.len(),
            "is_checkout": other.is_checkout,
        })).collect::<Vec<_>>(),
        "is_checkout": proof.is_checkout,
        "markdown": proof_markdown(proof, took),
        "next_step": proof.next_step(Reader::Agent),
    })
}

/// The JSON Schema of [`proof_structured`].
pub fn proof_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "commit": {"type": "string"},
            "subject": {"type": "string"},
            "tree": {"type": "string", "description": "The git tree id of the commit's files. A check counts when it was sent with the same one."},
            "proven": {"type": "boolean", "description": "Whether any check passed on exactly the commit's files."},
            "passed": results_schema(),
            "failed": results_schema(),
            "passed_on_other_files": {"type": "array", "description": "What passed in the last day on this work, and not on exactly these files.", "items": {"type": "object", "properties": {
                "passed": results_schema(),
                "different_in_commit": {"type": "array", "items": {"type": "object", "properties": {
                    "path": {"type": "string"},
                    "change": {"type": "string", "enum": ["missing", "changed", "new"], "description": "missing: the checks had this file and the commit lacks it."}}}},
                "different_count": {"type": "integer"},
                "is_checkout": {"type": "boolean", "description": "The checkout still holds the files that passed."}}}},
            "is_checkout": nullable("boolean", "The checkout holds exactly the commit's files now."),
            "markdown": nullable("string", "For a pull request's description; null when nothing passed on the commit."),
            "next_step": {"type": "string"}
        },
        "required": ["commit", "tree", "proven", "passed", "failed", "passed_on_other_files", "next_step"]
    })
}

#[cfg(test)]
#[path = "proof_tests.rs"]
mod tests;
