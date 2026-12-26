//! What a search found, in words and in its structured form.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::search::{just_before, sides_of, End, Found, Looked, Others, Verdict};
use crate::check::CheckResult;
use crate::format::{self, age_text, seconds_text};
use crate::green::{Commit, Reader};
use crate::install::called;
use crate::on_commit;
use crate::status::one_line;

/// Files named that the commit changed, before only their count is told.
const FILES_SHOWN: usize = 8;

/// A search and what it found.
#[derive(Debug, Clone)]
pub struct Report {
    pub command: String,
    /// The folder, from the repository's top.
    pub cwd: String,
    /// What went onto each commit, from the repository's top.
    pub with: Vec<String>,
    /// In the order they were looked at.
    pub looked: Vec<Looked>,
    /// The runs that only made sure.
    pub again: Vec<Looked>,
    /// The tests that are not committed and went along by themselves, as this came out so without
    /// them.
    pub without: Option<(Vec<String>, Box<Looked>)>,
    /// A commit named as good that did not lead to the bad one, and the one where they parted.
    pub parted: Option<(Commit, Commit)>,
    /// It fails in more than one way on the same files, and so this counted.
    pub what_counts: Option<&'static str>,
    pub end: End,
    /// What the run on the commit that matters said of its failure, and how many lines it has.
    pub output: Option<(String, usize)>,
    /// What the commit that was found changed, and how many lines of patch that is.
    pub patch: Option<(String, usize)>,
    /// Files that the command names and that are not in the checkout as they are in the commit.
    pub changed: Vec<String>,
    /// Tests of the checkout that are not committed and did not go along.
    pub own_tests: Vec<String>,
    /// It passes on the commit that is checked out, and the checkout holds nothing else.
    pub as_committed: bool,
    /// What was not there on the commit the search began with, when that is why it fails.
    pub nothing: Option<String>,
    /// That is how it fails: its time limit of so many seconds stopped it.
    pub stopped: Option<u64>,
    pub took: Duration,
}

/// `git show` says nothing of what a merge brought.
fn how_to_see(commit: &Commit) -> String {
    let id = commit.short();
    match commit.parents.len() {
        0 | 1 => format!("git show {id}"),
        _ => format!("git diff {id}^ {id}"),
    }
}

impl Report {
    pub fn found(&self) -> Option<&Found> {
        match &self.end {
            End::Broke(found) => Some(found),
            _ => None,
        }
    }

    pub fn of(&self, commit: &Commit) -> Option<&Looked> {
        let same = |one: &&Looked| one.commit.tree == commit.tree;
        self.looked.iter().find(same)
    }

    /// The runs that the commit is named by, when one was found.
    fn sides(&self) -> Vec<&Looked> {
        let found = self.found();
        found.map_or(Vec::new(), |found| sides_of(found, &self.looked))
    }

    /// Whether the commit that was found came out the same more than once, and so did the one
    /// before it.
    fn is_sure(&self) -> bool {
        let sides = self.sides();
        !sides.is_empty() && sides.iter().all(|one| one.is_sure())
    }

    /// How sure it is, in words.
    fn how_sure(&self) -> String {
        let sides = self.sides();
        let ran_again = |one: &&&Looked| {
            let mut again = self.again.iter();
            again.any(|run| run.commit.tree == one.commit.tree)
        };
        let which = match sides.iter().filter(ran_again).count() {
            _ if !self.is_sure() => {
                return " It could not run once more, to make sure.".to_string()
            }
            0 => return " It came out so more than once.".to_string(),
            1 if sides.len() > 1 => "",
            1 => " there",
            _ => " on both",
        };
        let more = match sides.iter().any(|one| one.was_other) {
            true => " each time, though before this search it had also come out the other way",
            false => "",
        };
        format!(" Run again{which}, it came out the same{more}.")
    }

    fn runs(&self) -> impl Iterator<Item = &CheckResult> {
        let all = self.looked.iter().chain(&self.again);
        let all = all.chain(self.without.as_ref().map(|(_, one)| &**one));
        all.filter_map(|one| one.result.as_deref())
    }

    /// `None` when the price of one of them is not known.
    fn credits(&self) -> Option<u64> {
        self.runs().map(|run| run.billing.credits_estimated).sum()
    }

    /// The command, and its folder when that is not the top.
    fn what(&self) -> String {
        let command = one_line(&self.command, 200);
        match self.cwd.is_empty() {
            true => format!("`{command}`"),
            false => format!("`{command}` in {}", self.cwd),
        }
    }

    /// Whether the next step is to look with the tests that did not go along: there was nothing to
    /// check, as far as anybody can tell. It says so, or it passes.
    fn names_own_tests(&self) -> bool {
        let is_about_nothing = match &self.end {
            End::Passes(_) => self.changed.is_empty(),
            End::NeverPassed { .. } => self.nothing.is_some(),
            _ => false,
        };
        is_about_nothing && !self.own_tests.is_empty()
    }

    pub fn next_step(&self, reader: Reader) -> String {
        let is_agent = reader == Reader::Agent;
        match &self.end {
            End::Broke(found) if is_agent => {
                let read = match &self.patch {
                    Some((shown, lines)) if shown.lines().count() == *lines => String::new(),
                    _ => format!("Read all that it changed with `{}`. ", how_to_see(&found.first)),
                };
                // The same thing may only look different since `first`.
                let also = found.began.as_ref().map(|began| {
                    format!("What broke it may be older: read `{}` as well. ", how_to_see(began))
                });
                let also = also.unwrap_or_default();
                format!("{read}{also}Fix it in the files as they are now, and run the check again.")
            }
            End::Broke(found) => match &found.began {
                Some(began) => format!("{}, and {}", how_to_see(&found.first), how_to_see(began)),
                None => how_to_see(&found.first),
            },
            End::Passes(_) if !self.changed.is_empty() => {
                let changed = on_commit::listed(&self.changed);
                match is_agent {
                    true => format!("{changed} is not in the checkout as it is in the commit. To look with it as it is now, on each commit, name it in `with`."),
                    false => format!("{changed} is not in your checkout as it is in the commit. To look with it as it is now, on each commit, add --with and its name."),
                }
            }
            End::Passes(_) | End::NeverPassed { .. }
                if self.names_own_tests() =>
            {
                let own = on_commit::listed(&self.own_tests);
                match is_agent {
                    true => format!("These tests are not committed as they are in the checkout: {own}. To look with one of them on each commit, name it in `with`."),
                    false => format!("These tests are not committed as they are in your checkout: {own}. To look with one of them on each commit, add --with and its name."),
                }
            }
            End::Passes(_) if self.as_committed => {
                let your = if is_agent { "The" } else { "Your" };
                format!("{your} checkout holds nothing that is not committed. So when it fails there, it comes out in two ways on the same files, or it needs something that only this machine has.")
            }
            End::Passes(_) if is_agent => "When it fails in the checkout, what is not committed breaks it: `git diff HEAD` shows that.".into(),
            End::Passes(_) => format!("When it fails in your checkout, what is not committed breaks it. To see what changed since it passed: {} last-green", called()),
            End::NeverPassed { is_shallow: true, .. } => {
                "This clone holds only the newest commits. `git fetch --unshallow` brings the others.".into()
            }
            // They may be about something that no commit has either.
            End::NeverPassed { .. } if self.without.is_some() => {
                "No commit was found that passes with the tests that are not committed. When they are about something else that is not, no commit broke it: `git diff HEAD` shows what is not.".into()
            }
            End::NeverPassed { before: Some(_), .. } => {
                let how = if is_agent { " with `with`" } else { "" };
                let which = if is_agent { "" } else { " --with and" };
                format!("To look further back, put what the older commits lack onto each of them{how}:{which} the test's own file, for example.")
            }
            End::FailsThere(_) | End::NeverPassed { .. } => {
                "Name an older commit that it passed on as the good one, or see whether it can pass on any commit as it is written. What git ignores, such as generated files, is in none of them.".into()
            }
            End::Unknown(_) => {
                "Try a command that works on this commit too, such as the test's own file in place of a script that came later.".into()
            }
            End::Unsteady(_) => {
                "Find out what makes it come out differently: the time, the order of the tests, or what an earlier run left behind. A command that runs the test many times makes the search sure again.".into()
            }
        }
    }

    /// What is to say of the commit that was found.
    fn told(&self, found: &Found, reader: Reader, now: DateTime<Utc>) -> Vec<String> {
        let Found {
            first,
            about,
            passes,
            or,
            began,
            came_back,
        } = found;
        let before = just_before(first, &self.looked);
        let is_other = before.is_some_and(|one| one.verdict == Verdict::FailsOtherwise);
        let so = if is_other { " like this" } else { "" };
        // Somebody at a terminal has just typed it.
        let what = match reader {
            Reader::Agent => self.what(),
            Reader::Person => "it".to_string(),
        };
        let mut lines = vec![format!(
            "{} is the first commit on which {what} fails{so}.",
            first.text()
        )];
        let author = one_line(&about.author, 80);
        if !author.is_empty() {
            lines.push(format!("  {author}, {}", age_text(&about.at, now)));
        }
        let files = about.files.iter().take(FILES_SHOWN);
        lines.extend(files.map(|path| format!("  {}", one_line(path, 200))));
        let more = about
            .files_count
            .saturating_sub(FILES_SHOWN.min(about.files.len()));
        if more > 0 {
            lines.push(format!("  and {more} more files"));
        }
        let mut told = Vec::new();
        if let Some(before) = before.filter(|one| one.verdict != Verdict::Passes) {
            let how = match before.verdict {
                Verdict::Nothing => "there was nothing to check",
                _ => "it fails in another way",
            };
            let (commit, why) = (before.commit.text(), self.why(&before.commit));
            told.push(format!("On the one before it, {commit}, {how}: {why}."));
        }
        match (passes, began) {
            (Some(passes), None) => {
                let none_ran = self.of(passes).is_some_and(|one| one.why.is_some());
                let but = if none_ran {
                    ", but no test ran there"
                } else {
                    ""
                };
                told.push(format!("It passes on {}{but}.", passes.text()));
            }
            (Some(_), Some(began)) => {
                let (commit, why) = (began.text(), self.why(began));
                told.push(format!(
                    "It had passed until {commit}, and failed in another way from there on: {why}."
                ));
            }
            (None, Some(began)) => {
                let (commit, why) = (began.text(), self.why(began));
                told.push(format!("It had failed in another way since {commit} already, and no commit before that was found that it passes on: {why}."));
            }
            (None, None) => told.push("No commit was found that it passes on.".to_string()),
        }
        lines.push(format!("{}{}", told.join(" "), self.how_sure()));
        if let Some(old) = came_back {
            lines.push(format!(
                "What it merged fails too, since {} or an older one, though that had been repaired here.",
                old.text()
            ));
        }
        if let Some(counts) = self.what_counts {
            lines.push(format!(
                "It fails in more than one way on the same files, so {counts} counted."
            ));
        }
        lines.extend(others(or));
        lines.extend(self.how_it_ends(first));
        if let Some((patch, all)) = self.patch.as_ref().filter(|_| reader == Reader::Agent) {
            let shown = patch.lines().count();
            let of = match *all > shown {
                true => format!(" ({shown} of {})", format::lines_text(*all)),
                false => String::new(),
            };
            lines.push(format!("What it changed{of}:"));
            lines.push(format!("{patch}\n"));
        }
        lines
    }

    /// The report in words.
    pub fn text(&self, reader: Reader, now: DateTime<Utc>) -> String {
        let what = self.what();
        let mut lines = Vec::new();
        match &self.end {
            End::Broke(found) => lines = self.told(found, reader, now),
            End::Passes(commit) => {
                let none_ran = self.of(commit).is_some_and(|one| one.why.is_some());
                let but = if none_ran { ", where no test ran" } else { "" };
                lines.push(format!(
                    "{what} passes on {}{but}, so no commit broke it.",
                    commit.text()
                ));
            }
            End::FailsThere(commit) => lines.push(format!(
                "{what} fails on {} too, so the search cannot begin there.",
                commit.text()
            )),
            End::NeverPassed { oldest, before, .. } => {
                // One that it passes on is on another way, or it would have been the good one.
                let passes = |one: &&Looked| one.verdict == Verdict::Passes;
                let beside = self.looked.iter().rfind(passes);
                let oldest = oldest.text();
                lines.push(match (&self.nothing, beside) {
                    (_, Some(beside)) => format!(
                        "{what} fails on {oldest}, and no commit before that was found that it passes on. It passes on {}, which did not lead there.",
                        beside.commit.text()
                    ),
                    (Some(why), None) => format!(
                        "There was nothing to check for {what} on any commit that was looked at, back to {oldest}: {}.",
                        why.trim_end_matches('.')
                    ),
                    (None, None) => format!(
                        "{what} fails on every commit that was looked at, back to {oldest}."
                    ),
                });
                if let Some(before) = before {
                    let nothing = self.of(before).map(|one| one.verdict) == Some(Verdict::Nothing);
                    let so = match nothing {
                        true => "there was nothing to check",
                        false => "it could not run",
                    };
                    lines.push(format!(
                        "Before that, on {}, {so}: {}.",
                        before.text(),
                        self.why(before)
                    ));
                }
                if let Some(first) = self.looked.first() {
                    lines.extend(self.how_it_ends(&first.commit));
                }
            }
            End::Unknown(commit) => {
                lines.push(format!(
                    "{what} cannot be checked on {}: {}.",
                    commit.text(),
                    self.why(commit)
                ));
                lines.extend(self.how_it_ends(commit));
            }
            End::Unsteady(commit) => lines.push(format!(
                "{what} passed once and failed once on exactly the same files, those of {}. So no commit can be found by it.",
                commit.text()
            )),
        }
        if let Some(limit) = self.stopped {
            lines.push(format!(
                "How it fails: its time limit of {limit} s stopped it."
            ));
        }
        if let Some((named, parted)) = &self.parted {
            lines.push(format!(
                "{} did not lead here, so the search went from where the two ways parted: {}.",
                named.text(),
                parted.text()
            ));
        }
        if !self.with.is_empty() {
            let with = on_commit::listed(&self.with);
            let without = self.without.as_ref().map(|(new, one)| {
                let how = match one.verdict {
                    Verdict::Passes => "the check passes",
                    _ => "there is nothing to check",
                };
                match new.len() == self.with.len() {
                    true => format!(" Without that, {how}."),
                    false => format!(" Without {}, {how}.", on_commit::listed(new)),
                }
            });
            let without = without.unwrap_or_default();
            lines.push(format!(
                "Onto each commit went, as it is in the checkout: {with}.{without}"
            ));
        }
        // It is about them that somebody may ask.
        if !self.own_tests.is_empty() && !self.names_own_tests() {
            let own = on_commit::listed(&self.own_tests);
            let how = match reader {
                Reader::Agent => "To look with one of them on each commit, name it in `with`.",
                Reader::Person => {
                    "To look with one of them on each commit, add --with and its name."
                }
            };
            lines.push(format!("These tests are not committed as they are in the checkout, and had no part in it: {own}. {how}"));
        }
        // Somebody at a terminal has read them as they came.
        if reader == Reader::Agent {
            lines.push("Looked at:".to_string());
            lines.extend(self.looked.iter().map(|one| format!("  {}", one.line())));
        }
        lines.push(self.sum());
        lines.push(format!("Next: {}", self.next_step(reader)));
        lines.join("\n")
    }

    /// Why it cannot be checked on `commit`, or how it fails there.
    fn why(&self, commit: &Commit) -> &str {
        let why = self.of(commit).and_then(|one| one.why.as_deref());
        why.unwrap_or("nobody knows why").trim_end_matches('.')
    }

    /// How the run on `commit` ended.
    fn how_it_ends(&self, commit: &Commit) -> Vec<String> {
        let mut lines = Vec::new();
        let run = self.of(commit).and_then(|one| one.run_id.as_deref());
        let shown = self
            .output
            .as_ref()
            .filter(|(text, _)| !text.trim().is_empty());
        if let Some((text, count)) = shown {
            let shown = text.lines().count();
            let all = match *count > shown {
                true => format!(" ({shown} of {})", format::lines_text(*count)),
                false => String::new(),
            };
            lines.push(format!("Its output there{all}:"));
            lines.extend(
                text.lines()
                    .map(|line| format!("  {line}").trim_end().to_string()),
            );
        }
        if let Some(run) = run {
            lines.push(format!("Run {run}."));
        }
        lines
    }

    /// What it took.
    fn sum(&self) -> String {
        let ran = self.looked.iter().filter(|one| one.result.is_some());
        let commits = match self.looked.len() {
            1 => "One commit".to_string(),
            count => format!("{count} commits"),
        };
        let known = match self.looked.len() - ran.count() {
            0 => String::new(),
            known => format!(", {known} of them without a run"),
        };
        let cost = self.credits().filter(|credits| *credits > 0);
        let cost = cost.map(|credits| format!(" Estimated cost: {credits} Context Credits."));
        format!(
            "{commits} in {}{known}.{} The checkout was not touched.",
            seconds_text(self.took.as_secs_f64()),
            cost.unwrap_or_default()
        )
    }

    /// The structured form.
    pub fn structured(&self) -> Value {
        let named = |commit: &Commit| json!({"commit": commit.id, "subject": commit.subject});
        let outcome = match &self.end {
            End::Broke(_) => "found",
            End::Passes(_) => "passes",
            End::FailsThere(_) => "good_fails",
            End::NeverPassed { .. } => "never_passed",
            End::Unknown(_) => "cannot_be_checked",
            End::Unsteady(_) => "unsteady",
        };
        let mut found = json!({"first_failing": null, "last_passing": null,
            "failed_otherwise_since": null, "came_back_from": null, "could_also_be": [],
            "could_also_be_count": 0});
        if let Some(Found {
            first,
            about,
            passes,
            or,
            began,
            came_back,
        }) = self.found()
        {
            let looked = self.of(first);
            let result = looked.and_then(|one| one.result.as_deref());
            found = json!({
                "first_failing": {"commit": first.id, "subject": first.subject,
                    "author": about.author, "at": about.at, "files": about.files,
                    "files_count": about.files_count,
                    "patch": self.patch.as_ref().map(|(patch, _)| patch),
                    "patch_lines": self.patch.as_ref().map(|(_, lines)| lines),
                    "run_id": looked.and_then(|one| one.run_id.as_deref()),
                    "failures": result.map(|result| &result.failures)},
                "last_passing": passes.as_ref().map(named),
                "failed_otherwise_since": began.as_ref().map(named),
                "came_back_from": came_back.as_ref().map(named),
                "could_also_be": or.named.iter().map(named).collect::<Vec<_>>(),
                "could_also_be_count": or.count,
            });
        }
        let mut whole = json!({
            "command": self.command,
            "cwd": self.cwd,
            "with": self.with,
            "outcome": outcome,
            "made_sure": self.is_sure(),
            "tests_left_out": self.own_tests,
            "looked_at": self.looked.iter().map(|one| json!({
                "commit": one.commit.id,
                "subject": one.commit.subject,
                "outcome": one.verdict.word(),
                "why": one.why,
                "known_before": one.result.is_none() && one.run_id.is_some(),
                "run_id": one.run_id,
                "seconds": one.result.as_ref().and_then(|result| result.seconds),
            })).collect::<Vec<_>>(),
            "runs": self.runs().count(),
            "seconds": (self.took.as_secs_f64() * 10.0).round() / 10.0,
            "credits_estimated": self.credits(),
            "next_step": self.next_step(Reader::Agent),
        });
        if let (Value::Object(whole), Value::Object(found)) = (&mut whole, found) {
            whole.extend(found);
        }
        whole
    }
}

/// What is to say of commits that could not be checked.
fn others(or: &Others) -> Option<String> {
    if or.count == 0 {
        return None;
    }
    let named: Vec<String> = or.named.iter().map(Commit::text).collect();
    let more = match or.count.saturating_sub(named.len()) {
        0 => String::new(),
        more => format!("; and {more} more"),
    };
    let untried = match or.untried {
        0 => String::new(),
        untried => {
            format!(" {untried} of them were not tried, as they lie between others of them.")
        }
    };
    let named = named.join("; ");
    Some(format!("It could not be checked on these, so what broke it may be in one of them: {named}{more}.{untried}"))
}

/// The JSON Schema of [`Report::structured`].
pub fn schema() -> Value {
    let or_null =
        |of: Value, text: &str| json!({"anyOf": [of, {"type": "null"}], "description": text});
    let commit = json!({"type": "object", "properties": {
        "commit": {"type": "string"}, "subject": {"type": "string"}}});
    json!({
        "type": "object",
        "properties": {
            "command": {"type": "string"},
            "cwd": {"type": "string", "description": "Folder inside the repository; empty for the top."},
            "with": {"type": "array", "items": {"type": "string"}, "description": "Files of the checkout that went onto each commit, from the repository's top."},
            "outcome": {"type": "string", "enum": ["found", "passes", "good_fails", "never_passed", "cannot_be_checked", "unsteady"], "description": "passes: it does not fail on the bad commit. good_fails: it fails on the good one. never_passed: no commit was found that it passes on. cannot_be_checked: it could not run on the bad commit. unsteady: it passed and failed on the same files."},
            "first_failing": or_null(json!({"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "author": {"type": "string"}, "at": {"type": "string"},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Files it changed, the first ones."},
                "files_count": {"type": "integer"},
                "patch": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "What it changed: the first lines of the patch."},
                "patch_lines": {"anyOf": [{"type": "integer"}, {"type": "null"}], "description": "Lines of the whole patch."},
                "run_id": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "Pass to run_output to read how it fails there."},
                "failures": {"anyOf": [{"type": "array", "items": {"type": "object"}}, {"type": "null"}]}}}), "The commit that broke it."),
            "last_passing": or_null(commit.clone(), "The last commit before it that it passes on, of those that were looked at."),
            "failed_otherwise_since": or_null(commit.clone(), "When it had begun to fail earlier, in another way: the first commit of that."),
            "came_back_from": or_null(commit.clone(), "The commit that was found is a merge, and what it merged had failed on this one already: that had been repaired, and came back."),
            "could_also_be": {"type": "array", "items": commit, "description": "Commits on which it could not be checked and that may hold what broke it, the newest ones."},
            "could_also_be_count": {"type": "integer", "description": "How many of those there are."},
            "made_sure": {"type": "boolean", "description": "It came out so more than once on the commit that was found, and on the one before it."},
            "tests_left_out": {"type": "array", "items": {"type": "string"}, "description": "Tests of the checkout that are not committed as they are, and had no part in the search: name them in `with` to look with them."},
            "looked_at": {"type": "array", "items": {"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "outcome": {"type": "string", "enum": ["passes", "fails", "fails_otherwise", "nothing_to_check", "could_not_run"], "description": "fails: as it does on the bad commit. fails_otherwise: in another way. nothing_to_check: a test, a script or a folder was not there."},
                "why": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "How it fails otherwise, what was not there, why it could not run, or that it passed because no test ran."},
                "known_before": {"type": "boolean", "description": "Nothing had to run."},
                "run_id": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                "seconds": {"anyOf": [{"type": "number"}, {"type": "null"}]}}}},
            "runs": {"type": "integer"},
            "seconds": {"type": "number"},
            "credits_estimated": or_null(json!({"type": "integer"}), "For all the runs of this search."),
            "next_step": {"type": "string"}
        },
        "required": ["command", "outcome", "first_failing", "looked_at", "runs", "next_step"]
    })
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
