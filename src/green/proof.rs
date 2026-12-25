//! What passed on exactly the files of a commit.
//!
//! Every result is kept with the git tree of the files it was reached on, uncommitted work
//! included, and a commit has a tree as well. When the two are the same, the check ran on
//! exactly what was committed, whenever and wherever that was. When they are not, what is
//! different says why: often a new file that was never added.
//!
//! A type check takes files along that git ignores, such as generated types. They are in no
//! commit, so wherever its result is told, those are named with it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use mcp_client::checkout_snapshot::CheckoutSnapshot;
use mcp_client::type_check_inputs;
use serde_json::{json, Value};

use super::compare::{differences, Difference};
use super::git::{Commit, Head, Repo};
use super::index::{stamp, Index, Line, Seen, State};
use super::say::{command_text, named, nullable, path_text, results_schema, Reader};
use super::shelf::{indexes, shelf_for, Files, Shelf};
use super::{no_copy, GreenStore, COPY_LIMITS};
use crate::for_others::for_others;
use crate::format::{age_text, seconds_text};
use crate::status::{has_known_ids, one_line, OTHER_IDS};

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
    /// The newest result of each command on its files, the newest first.
    pub passed: Vec<Found>,
    pub failed: Vec<Found>,
    /// What passed on this work lately, on other files than these. Only for the commit that
    /// is checked out.
    pub elsewhere: Vec<Elsewhere>,
    /// What is different in the commit from the checkout, where nothing of `elsewhere` says so.
    pub uncommitted: Vec<Different>,
    /// Whether the checkout holds the commit's files now. `None`: nobody can say.
    pub is_checkout: Option<bool>,
}

/// A result, with what somebody who hears of it should know.
#[derive(Debug, Clone)]
pub struct Found {
    pub seen: Seen,
    /// It also failed on the same files, earlier.
    pub failed_before: bool,
    /// It failed on other files, later.
    pub failed_since: bool,
}

/// Commands that passed on the same files, which are not those of the commit.
#[derive(Debug, Clone)]
pub struct Elsewhere {
    pub passed: Vec<Found>,
    /// What is different in the commit.
    pub changes: Vec<Different>,
    /// The checkout still holds the files they passed on.
    pub is_checkout: bool,
}

/// A path at which a commit is not what was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Different {
    pub path: String,
    pub how: How,
}

/// What the commit has at a path. A file that it lacks explains the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    Missing,
    Changed,
    /// The same content, and another mode: it can be run, or not.
    Mode,
    /// A file that was not there when the checks ran.
    Extra,
}

impl How {
    fn word(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Changed => "changed",
            Self::Mode => "mode",
            Self::Extra => "extra",
        }
    }
}

impl Different {
    /// `one`, from the files that were checked to those of the commit.
    fn of(one: Difference) -> Self {
        let how = match (&one.then, &one.now) {
            (_, None) => How::Missing,
            (None, _) => How::Extra,
            (Some(then), Some(now)) if then.oid == now.oid => How::Mode,
            _ => How::Changed,
        };
        Self {
            path: one.path,
            how,
        }
    }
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
        if !has_known_ids(&root).await {
            return Err(OTHER_IDS.to_string());
        }
        let repo = Repo::open(&root).await?;
        let commit = repo.commit(commit.unwrap_or("HEAD")).await?;
        let head = Head::read(folder).await;
        let is_head = head.commit.as_deref() == Some(commit.id.as_str());
        // The checkout says nothing of another commit. Changes that are too much to look at say
        // nothing against this one.
        let now = match is_head {
            true => start.complete().await.ok(),
            false => None,
        };
        let now_tree = now.as_ref().map(|now| now.target_tree.as_str());
        let is_checkout = now_tree.map(|now| now == commit.tree);

        // Files are the same wherever they are, so every checkout of this machine counts.
        let all = indexes(&self.dir);
        let found = results_on(&all, &commit.tree);
        let shelf = shelf_for(&self.dir, &root);
        let index = shelf.load();
        let mut elsewhere = Vec::new();
        let mut uncommitted = Vec::new();
        if is_head {
            let known: HashSet<(&str, &str)> = found.iter().map(|one| one.seen.what()).collect();
            let work = Work {
                shelf: &shelf,
                repo: &repo,
                index: &index,
                line: Line::of(&repo, head, &index).await,
                commit: &commit,
                now: now_tree,
            };
            elsewhere = work.passed_elsewhere(known).await;
            let is_told = elsewhere.iter().any(|other| other.is_checkout);
            if let Some(now) = now
                .as_ref()
                .filter(|_| is_checkout == Some(false) && !is_told)
            {
                uncommitted = work.different(&Files::of(now)).await.unwrap_or_default();
            }
        }
        let (passed, failed) = found.into_iter().partition(|one| one.seen.passed);
        Ok(Proof {
            is_head,
            passed,
            failed,
            elsewhere,
            uncommitted,
            is_checkout,
            commit,
        })
    }
}

/// The newest result of each command on the files of `tree`, the newest first.
fn results_on(all: &[Index], tree: &str) -> Vec<Found> {
    let mut seen: Vec<&Seen> = all
        .iter()
        .flat_map(|index| &index.seen)
        .filter(|seen| seen.tree == tree)
        .collect();
    // An older version did not note what went along with a type check, and so with all that was
    // asked in the same call. Nobody can say then that such a check passed on these files alone.
    let is_a_type_check = |seen: &&&Seen| type_check_inputs::parse(&seen.command).is_some();
    let unnoted = seen.iter().filter(|seen| seen.beside.is_none());
    let calls: HashSet<&str> = unnoted
        .filter(is_a_type_check)
        .map(|seen| seen.at.as_str())
        .collect();
    let is_unsure = |seen: &Seen| seen.beside.is_none() && calls.contains(seen.at.as_str());
    // Those of one checkout stand in their order already.
    seen.sort_by(|a, b| a.at.cmp(&b.at));
    // Where the newest result of a command is told, when it is.
    let mut newest: HashMap<(&str, &str), Option<usize>> = HashMap::new();
    let mut found: Vec<Found> = Vec::new();
    for one in seen.into_iter().rev() {
        match newest.get(&one.what()) {
            Some(Some(at)) => found[*at].failed_before |= !one.passed && found[*at].seen.passed,
            Some(None) => {}
            None if one.passed && is_unsure(one) => drop(newest.insert(one.what(), None)),
            None => {
                newest.insert(one.what(), Some(found.len()));
                found.push(Found {
                    seen: one.clone(),
                    failed_before: false,
                    failed_since: false,
                });
            }
        }
    }
    found
}

/// A checkout and the commit it stands on.
struct Work<'a> {
    shelf: &'a Shelf,
    repo: &'a Repo,
    index: &'a Index,
    line: Line,
    commit: &'a Commit,
    /// The tree of the files as they are.
    now: Option<&'a str>,
}

impl Work<'_> {
    /// What is different in the commit from `files`, the most telling first.
    async fn different(&self, files: &Files) -> Result<Vec<Different>, String> {
        let committed = Files {
            base: self.commit.tree.clone(),
            ..Files::default()
        };
        let all = differences(self.repo, files, &committed).await?;
        let mut all: Vec<Different> = all.into_iter().map(Different::of).collect();
        all.sort_by_key(|one| one.how);
        Ok(all)
    }

    /// Whether the files of `state` belong to this work: its branch says so, or the commit was
    /// made of them. A branch is often made just before the commit.
    fn has(&self, state: &State) -> bool {
        let stood_on = state.head.commit.as_ref();
        self.line.holds(&state.head, state.clean)
            || self.now == Some(state.tree.as_str())
            || stood_on.is_some_and(|commit| self.commit.parents.contains(commit))
    }

    /// The commands that passed on this work lately and are not `known` to have run on the
    /// commit's files, by the files they last passed on, the newest first.
    async fn passed_elsewhere<'s>(
        &'s self,
        mut known: HashSet<(&'s str, &'s str)>,
    ) -> Vec<Elsewhere> {
        let since = stamp(Utc::now() - chrono::Duration::hours(LATELY_HOURS));
        let mut failed_since: HashSet<(&str, &str)> = HashSet::new();
        let mut states: Vec<(&State, Vec<Found>)> = Vec::new();
        for seen in self.index.seen.iter().rev().filter(|seen| seen.at >= since) {
            if !seen.passed {
                failed_since.insert(seen.what());
                continue;
            }
            // On the files of the commit itself there is nothing different to name.
            let kept = self.index.state(&seen.tree);
            let kept = kept.filter(|state| state.tree != self.commit.tree);
            let Some(state) = kept.filter(|state| self.has(state)) else {
                continue;
            };
            if !known.insert(seen.what()) {
                continue;
            }
            let found = Found {
                failed_before: false,
                failed_since: failed_since.contains(&seen.what()),
                seen: seen.clone(),
            };
            match states.iter_mut().find(|(one, _)| one.tree == state.tree) {
                Some((_, passed)) => passed.push(found),
                None => states.push((state, vec![found])),
            }
        }
        // The files that are still there come first: they can be committed.
        states.sort_by_key(|(state, _)| self.now != Some(state.tree.as_str()));
        let mut found = Vec::new();
        for (state, passed) in states.into_iter().take(COMPARED) {
            // What cannot be compared is not spoken of.
            let Some(files) = self.shelf.files(&state.tree) else {
                continue;
            };
            let Ok(changes) = self.different(&files).await else {
                continue;
            };
            found.push(Elsewhere {
                passed,
                changes,
                is_checkout: self.now == Some(state.tree.as_str()),
            });
        }
        found
    }
}

/// Text as code in Markdown, whatever backticks it holds.
fn code(text: &str) -> String {
    let runs = text.split(|c| c != '`').map(str::len);
    let longest = runs.max().unwrap_or_default();
    let fence = "`".repeat(longest + 1);
    match longest {
        0 => format!("{fence}{text}{fence}"),
        _ => format!("{fence} {text} {fence}"),
    }
}

impl Found {
    /// The files that went along and are in no commit.
    fn beside(&self) -> &[String] {
        self.seen
            .beside
            .as_ref()
            .map_or(&[], |beside| &beside.files)
    }

    /// What there is to add to its result, after a comma each. For others, the files that went
    /// along have the names that the project's config has for them: what a person calls a file
    /// of their own is not for a pull request.
    fn notes(&self, for_others: bool) -> String {
        let mut notes = String::new();
        if let Some(beside) = self.seen.beside.as_ref().filter(|it| !it.files.is_empty()) {
            let names: Vec<String> = match for_others {
                true => {
                    let in_the_config = beside.named.iter();
                    in_the_config.map(|path| code(&path_text(path))).collect()
                }
                false => beside.files.iter().map(|path| path_text(path)).collect(),
            };
            notes.push_str(&match names.len() {
                0 => format!(", with {} files that git ignores", beside.files.len()),
                count => format!(
                    ", with files that git ignores: {}",
                    named(names, count, ", ")
                ),
            });
        }
        if self.failed_before {
            notes.push_str(", after a failure on the same files");
        }
        if self.failed_since {
            notes.push_str(", and failed after that");
        }
        notes
    }
}

impl Proof {
    fn id(&self) -> &str {
        let id = &self.commit.id;
        id.get(..SHORT_COMMIT).unwrap_or(id)
    }

    /// Whether the checks speak for the commit: some passed on its files, and none failed.
    pub fn is_proven(&self) -> bool {
        !self.passed.is_empty() && self.failed.is_empty()
    }

    /// What to know of the Markdown before it is put anywhere.
    fn about_the_markdown(&self) -> String {
        let mut all = self.passed.iter().chain(&self.failed);
        let is_shortened = |one: &Found| {
            let seen = &one.seen;
            for_others(&seen.command, &seen.cwd) != seen.command
        };
        let mut about = String::new();
        if all.clone().any(is_shortened) {
            about.push_str(" A `…` in it stands for a place, a person or a secret in the command.");
        }
        if all.any(|one| !one.beside().is_empty()) {
            about.push_str(" If somebody wrote one of the files that git ignores by hand, the commit lacks it.");
        }
        about
    }

    /// What comes next, for the `reader`.
    fn next_step(&self, reader: Reader) -> String {
        if !self.failed.is_empty() {
            return "Fix what failed on exactly these files, or run it again when it was chance. Until then the commit is not a tested one. When the command itself was a slip, say so beside the Markdown.".into();
        }
        if !self.passed.is_empty() && self.elsewhere.is_empty() {
            let step = match reader {
                Reader::Agent => "Put the Markdown into the pull request's description.".into(),
                Reader::Person => {
                    let which = if self.is_head { "" } else { self.id() };
                    let command = format!("machinestream-mcp proof {which} --markdown");
                    format!(
                        "Put it into the pull request. The Markdown alone: {}",
                        command.replace("  ", " ")
                    )
                }
            };
            return step + &self.about_the_markdown();
        }
        if self.elsewhere.iter().any(|other| other.is_checkout) {
            return "The checkout still holds exactly the files that passed. Commit the rest of them, and those checks count without another run. When one of them belongs in no commit, have git ignore it and check again.".into();
        }
        match (self.is_head, self.is_checkout) {
            (true, Some(true)) => {
                "The checkout holds exactly this commit, so a check that passes on MachineStream now counts for it."
            }
            (true, Some(false)) => {
                "The checkout is not exactly this commit, so a check that passes now does not count for it. Commit the changes or take them out first."
            }
            _ => "A check counts for this commit when it passes on MachineStream with exactly its files checked out.",
        }
        .into()
    }
}

/// What a pull request's description can say of the commit. `None` when nothing passed on it.
pub fn proof_markdown(proof: &Proof, took: Took<'_>) -> Option<String> {
    if proof.passed.is_empty() {
        return None;
    }
    // What failed comes first, so that no long list hides it.
    let all: Vec<&Found> = proof.failed.iter().chain(&proof.passed).collect();
    let mut lines = vec![
        format!("**Checked on exactly commit {}:**", proof.id()),
        String::new(),
    ];
    lines.extend(all.iter().take(LISTED).map(|one| {
        let seen = &one.seen;
        let command = for_others(&seen.command, &seen.cwd);
        let mut line = format!("- {}", code(&one_line(&command, COMMAND_CHARS)));
        if !seen.cwd.is_empty() {
            line.push_str(&format!(" in {}", code(&path_text(&seen.cwd))));
        }
        line.push_str(&match (seen.passed, took(seen)) {
            (true, Some(seconds)) => format!(" passed in {}", seconds_text(seconds)),
            (true, None) => " passed".to_string(),
            (false, _) => format!(" failed (exit {})", seen.exit),
        });
        line + &one.notes(true)
    }));
    let more = all.iter().skip(LISTED);
    if more.len() > 0 {
        let failed = more.clone().filter(|one| !one.seen.passed).count();
        lines.push(match failed {
            0 => format!("- and {} more passed", more.len()),
            failed => format!("- and {} more, {failed} of which failed", more.len()),
        });
    }

    lines.push(String::new());
    lines.push(format!("Run remotely with [MachineStream]({SITE})."));
    Some(lines.join("\n"))
}

/// The results in one sentence.
fn found_text(all: &[Found]) -> String {
    let each = all.iter().map(|one| {
        let command = command_text(&one.seen.command, &one.seen.cwd);
        command + &one.notes(false)
    });
    named(each, all.len(), "; ")
}

/// The files that differ, one a line, each after what is so of it in the commit.
fn different_lines(all: &[Different]) -> Vec<String> {
    let mut lines: Vec<String> = all
        .iter()
        .take(FILES_NAMED)
        .map(|one| format!("  {:<7}  {}", one.how.word(), path_text(&one.path)))
        .collect();
    if all.len() > FILES_NAMED {
        lines.push(format!("  and {} more", all.len() - FILES_NAMED));
    }
    if all.is_empty() {
        lines.push("  something in files whose names cannot be shown".to_string());
    }
    lines
}

/// A proof as text.
pub fn proof_text(proof: &Proof, took: Took<'_>, reader: Reader, now: DateTime<Utc>) -> String {
    let subject = path_text(&one_line(&proof.commit.subject, 100));
    let commit = format!("{} ({subject})", proof.id());
    let mut lines = Vec::new();
    if proof.passed.is_empty() {
        lines.push(format!(
            "No check of MachineStream passed on exactly the files of commit {commit}."
        ));
    } else {
        lines.push(format!("Passed on exactly the files of commit {commit}:"));
        lines.extend(proof.passed.iter().take(LISTED).map(|one| {
            let time = took(&one.seen).map(|seconds| format!("{}, ", seconds_text(seconds)));
            format!(
                "  {}, {}{}{}",
                command_text(&one.seen.command, &one.seen.cwd),
                time.unwrap_or_default(),
                age_text(&one.seen.at, now),
                one.notes(false)
            )
        }));
        if proof.passed.len() > LISTED {
            lines.push(format!("  and {} more", proof.passed.len() - LISTED));
        }
    }
    if !proof.failed.is_empty() {
        lines.push(format!("Failed on them: {}.", found_text(&proof.failed)));
    }
    for other in &proof.elsewhere {
        let when = other.passed.first().map(|one| age_text(&one.seen.at, now));
        lines.push(format!(
            "Passed {}, on other files: {}. Different in the commit:",
            when.unwrap_or_default(),
            found_text(&other.passed)
        ));
        lines.extend(different_lines(&other.changes));
    }
    if !proof.uncommitted.is_empty() {
        lines.push("Different in the commit from the checkout:".to_string());
        lines.extend(different_lines(&proof.uncommitted));
    }
    if let Some(markdown) = proof_markdown(proof, took) {
        lines.push("\nFor the pull request's description:\n".to_string());
        lines.push(markdown);
        lines.push(String::new());
    }
    lines.push(format!("Next: {}", proof.next_step(reader)));
    lines.join("\n")
}

fn found_json(all: &[Found], took: Took<'_>) -> Value {
    all.iter()
        .map(|one| {
            let seen = &one.seen;
            json!({"command": seen.command, "cwd": seen.cwd, "at": seen.at,
                "exit_code": seen.exit, "run_id": seen.run_id, "seconds": took(seen),
                "with_ignored_files": one.beside(),
                "failed_before_on_same_files": one.failed_before,
                "failed_since": one.failed_since})
        })
        .collect()
}

fn different_json(all: &[Different]) -> Value {
    let each = all.iter().take(FILES_NAMED);
    each.map(|one| json!({"path": one.path, "in_commit": one.how.word()}))
        .collect()
}

/// The structured form of a proof.
pub fn proof_structured(proof: &Proof, took: Took<'_>) -> Value {
    json!({
        "commit": proof.commit.id,
        "subject": proof.commit.subject,
        "tree": proof.commit.tree,
        "proven": proof.is_proven(),
        "passed": found_json(&proof.passed, took),
        "failed": found_json(&proof.failed, took),
        "passed_on_other_files": proof.elsewhere.iter().map(|other| json!({
            "passed": found_json(&other.passed, took),
            "different": different_json(&other.changes),
            "different_count": other.changes.len(),
            "is_checkout": other.is_checkout,
        })).collect::<Vec<_>>(),
        "different_from_checkout": different_json(&proof.uncommitted),
        "is_checkout": proof.is_checkout,
        "next_step": proof.next_step(Reader::Agent),
        "markdown": proof_markdown(proof, took),
    })
}

/// The JSON Schema of [`proof_structured`].
pub fn proof_schema() -> Value {
    let mut results = results_schema();
    let more = json!({
        "seconds": nullable("number", "How long the command took; null when that is not known, or it was answered from an earlier run."),
        "with_ignored_files": {"type": "array", "items": {"type": "string"}, "description": "Files that git ignores and that were sent with it, such as generated types. They are in no commit."},
        "failed_before_on_same_files": {"type": "boolean"},
        "failed_since": {"type": "boolean", "description": "It failed later, on other files."},
    });
    if let (Some(known), Value::Object(more)) =
        (results["items"]["properties"].as_object_mut(), more)
    {
        known.extend(more);
    }
    let different = json!({"type": "array", "items": {"type": "object", "properties": {
        "path": {"type": "string"},
        "in_commit": {"type": "string", "enum": ["missing", "changed", "mode", "extra"], "description": "missing: it was there and the commit lacks it. extra: the commit has it and it was not there. mode: only whether it can be run differs."}}}});
    json!({
        "type": "object",
        "properties": {
            "commit": {"type": "string"},
            "subject": {"type": "string"},
            "tree": {"type": "string", "description": "The git tree id of the commit's files. A check counts when it ran on the same ones."},
            "proven": {"type": "boolean", "description": "Some check passed on exactly the commit's files, and none failed. with_ignored_files names what else a check had."},
            "passed": results,
            "failed": results,
            "passed_on_other_files": {"type": "array", "description": "What passed in the last day on this work, and not on exactly these files.", "items": {"type": "object", "properties": {
                "passed": results,
                "different": different,
                "different_count": {"type": "integer"},
                "is_checkout": {"type": "boolean", "description": "The checkout still holds the files that passed."}}}},
            "different_from_checkout": different,
            "is_checkout": nullable("boolean", "The checkout holds exactly the commit's files now."),
            "markdown": nullable("string", "For a pull request's description; null when nothing passed on the commit. A … in a command stands for a place, a person or a secret."),
            "next_step": {"type": "string"}
        },
        "required": ["commit", "tree", "proven", "passed", "failed", "passed_on_other_files", "next_step"]
    })
}

#[cfg(test)]
#[path = "proof_tests.rs"]
mod tests;
