//! Which commit broke a check.
//!
//! The commits are checked on the service, each with exactly its files. So the checkout stays as
//! it is, with all in it that is not committed, and somebody can go on working there. Git says
//! which commit to look at next, as its own `bisect` does. What is known of a commit's files is
//! not run again: this machine remembers how a command came out on which files, so a search that
//! was stopped goes on where it was.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mcp_client::frames::Stop;
use serde_json::{json, Value};

use crate::check::{self, CheckResult, CheckSpec, RunOptions};
use crate::engine::Engine;
use crate::format::{self, age_text, seconds_text};
use crate::green::{About, Commit, GreenStore, Reader, Repo, Seen};
use crate::own_programs::checkout_of;
use crate::runlog::RunStore;
use crate::status::one_line;

/// Commits whose files are compared with those a check is known to pass on.
const KNOWN_HISTORY: usize = 2000;
/// How far back a commit is looked for that it passes on.
const FARTHEST: usize = 1024;
/// Commits on which nobody can say how it comes out, before the search ends.
const MOST_UNKNOWN: usize = 8;
/// Lines shown of how it fails on the commit that was found.
const OUTPUT_LINES: usize = 20;

/// What is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ask {
    pub command: String,
    /// The folder it runs in, from the working folder.
    pub cwd: Option<String>,
    /// A commit it passes on. `None`: one is looked for.
    pub good: Option<String>,
    /// A commit it fails on. `None`: the one that is checked out.
    pub bad: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passes,
    Fails,
    /// The command could not do its work there.
    Unknown,
}

/// A commit that was looked at.
#[derive(Debug, Clone)]
pub struct Looked {
    pub commit: Commit,
    pub verdict: Verdict,
    pub run_id: Option<String>,
    /// `None`: it was known, and nothing had to run.
    pub result: Option<Box<CheckResult>>,
}

impl Looked {
    /// One line of it, as the search goes on.
    pub fn line(&self) -> String {
        let word = match self.verdict {
            Verdict::Passes => "passes",
            Verdict::Fails => "fails",
            Verdict::Unknown => "cannot be checked",
        };
        let seconds = self.result.as_ref().and_then(|result| result.seconds);
        let how = match (&self.result, seconds) {
            (None, _) => "known".to_string(),
            (Some(_), Some(seconds)) => seconds_text(seconds),
            (Some(_), None) => "ran".to_string(),
        };
        format!("{word:<6}  {}, {how}", self.commit.text())
    }
}

/// How a search came out.
#[derive(Debug, Clone)]
pub enum End {
    /// `first` is the first commit it fails on, or one of `or` is, which could not be checked.
    Broke {
        first: Commit,
        about: About,
        or: Vec<Commit>,
    },
    /// It passes where it was said to fail.
    Passes(Commit),
    /// It fails on the commit it was said to pass on.
    FailsThere(Commit),
    /// It failed on every commit that was looked at, back to this one.
    NeverPassed(Commit),
    /// Nobody can say how it comes out on a commit that the search needs.
    Unknown(Commit),
    /// So many commits could not be checked that the search ended. That many are left.
    Narrowed { bad: Commit, left: usize },
}

/// A search and what it found.
#[derive(Debug, Clone)]
pub struct Report {
    pub command: String,
    /// The folder, from the repository's top.
    pub cwd: String,
    /// In the order they were looked at.
    pub looked: Vec<Looked>,
    pub end: End,
    /// How the run on the commit that matters ended: its last lines, and how many it has.
    pub output: Option<(String, usize)>,
    pub took: Duration,
}

/// Who says how the check comes out on a commit.
pub trait Judge {
    /// How it came out on the files of `tree`, when that is known.
    fn known(&self, tree: &str) -> Option<(Verdict, String)>;
    /// `Err`: nothing can be checked now, on any commit.
    fn judge(&mut self, commit: &Commit) -> impl Future<Output = Result<Looked, String>> + Send;
}

/// Hears of each commit that was looked at, and of how many are left between the two ends. `None`
/// while there is only one end.
pub type Hears<'a> = &'a (dyn Fn(&Looked, Option<usize>) + Send + Sync);

struct Search<'a, J> {
    repo: &'a Repo,
    judge: J,
    looked: Vec<Looked>,
    hears: Hears<'a>,
}

impl<J: Judge + Send> Search<'_, J> {
    async fn look(&mut self, commit: &Commit, left: Option<usize>) -> Result<Verdict, String> {
        // The same files come out the same.
        let same = |one: &&Looked| one.commit.tree == commit.tree;
        if let Some(before) = self.looked.iter().find(same) {
            return Ok(before.verdict);
        }
        let looked = match self.judge.known(&commit.tree) {
            Some((verdict, run_id)) => Looked {
                commit: commit.clone(),
                verdict,
                run_id: Some(run_id),
                result: None,
            },
            None => self.judge.judge(commit).await?,
        };
        (self.hears)(&looked, left);
        let verdict = looked.verdict;
        self.looked.push(looked);
        Ok(verdict)
    }

    async fn run(&mut self, good: Option<&str>, bad: &str) -> Result<End, String> {
        let mut bad = self.repo.commit(bad).await?;
        match self.look(&bad, None).await? {
            Verdict::Passes => return Ok(End::Passes(bad)),
            Verdict::Unknown => return Ok(End::Unknown(bad)),
            Verdict::Fails => {}
        }
        let good = match good {
            Some(name) => {
                let good = self.repo.commit(name).await?;
                if good.id == bad.id || !self.repo.leads_to(&good.id, &bad.id).await {
                    return Err(format!(
                        "{} is not in the history of {}",
                        good.text(),
                        bad.text()
                    ));
                }
                match self.look(&good, None).await? {
                    Verdict::Passes => good,
                    Verdict::Fails => return Ok(End::FailsThere(good)),
                    Verdict::Unknown => return Ok(End::Unknown(good)),
                }
            }
            None => match self.one_that_passes(&mut bad).await? {
                Some(good) => good,
                None => return Ok(End::NeverPassed(bad)),
            },
        };
        self.between(good, bad).await
    }

    /// A commit before `bad` that it passes on. The oldest one it fails on becomes `bad`.
    async fn one_that_passes(&mut self, bad: &mut Commit) -> Result<Option<Commit>, String> {
        for (id, tree) in self.repo.trees_in(&bad.id, &[], KNOWN_HISTORY).await? {
            if self.knows(&tree) == Some(Verdict::Passes) {
                let good = self.repo.commit(&id).await?;
                self.look(&good, None).await?;
                return Ok(Some(good));
            }
        }
        // Twice as far back each time, and at last to where it all began.
        let start = bad.id.clone();
        let mut steps = 1;
        let mut names = Vec::new();
        while steps <= FARTHEST {
            names.push(format!("{start}~{steps}"));
            steps *= 2;
        }
        names.extend(self.repo.root_of(&start).await?);
        for name in names {
            // There may not be as many.
            let Ok(commit) = self.repo.commit(&name).await else {
                continue;
            };
            match self.look(&commit, None).await? {
                Verdict::Passes => return Ok(Some(commit)),
                Verdict::Fails => *bad = commit,
                Verdict::Unknown => {}
            }
        }
        Ok(None)
    }

    fn knows(&self, tree: &str) -> Option<Verdict> {
        self.judge.known(tree).map(|(verdict, _)| verdict)
    }

    /// Bring the two ends together as far as is known already.
    async fn narrowed(&mut self, good: &mut Vec<String>, bad: &mut Commit) -> Result<(), String> {
        loop {
            let left = self.repo.trees_in(&bad.id, good, KNOWN_HISTORY).await?;
            let mut left = left.iter().filter(|(id, _)| *id != bad.id);
            // The newest of these stands for those before it, and the oldest of the others for
            // those after it.
            let passes = |(_, tree): &&(String, String)| self.knows(tree) == Some(Verdict::Passes);
            let fails = |(_, tree): &&(String, String)| self.knows(tree) == Some(Verdict::Fails);
            let next = left.clone().find(passes).or_else(|| left.rfind(fails));
            let Some((id, _)) = next else { return Ok(()) };
            let commit = self.repo.commit(id).await?;
            match self.look(&commit, None).await? {
                Verdict::Passes => good.push(commit.id),
                _ => *bad = commit,
            }
        }
    }

    /// The first commit it fails on, after `good` and up to `bad`.
    async fn between(&mut self, good: Commit, mut bad: Commit) -> Result<End, String> {
        let mut good = vec![good.id];
        self.narrowed(&mut good, &mut bad).await?;
        let mut unknown: HashSet<String> = HashSet::new();
        loop {
            let left = self.repo.halves(&bad.id, &good).await?;
            let is_open = |id: &&String| **id != bad.id && !unknown.contains(*id);
            let open = left.iter().filter(is_open).count();
            let Some(next) = left.iter().find(is_open).cloned() else {
                let mut or = Vec::new();
                for id in left.iter().filter(|id| unknown.contains(*id)) {
                    or.push(self.repo.commit(id).await?);
                }
                let about = self.repo.about(&bad).await?;
                return Ok(End::Broke {
                    first: bad,
                    about,
                    or,
                });
            };
            if unknown.len() > MOST_UNKNOWN {
                let left = left.len();
                return Ok(End::Narrowed { bad, left });
            }
            let commit = self.repo.commit(&next).await?;
            match self.look(&commit, Some(open)).await? {
                Verdict::Passes => good.push(next),
                Verdict::Fails => bad = commit,
                Verdict::Unknown => drop(unknown.insert(next)),
            }
        }
    }
}

/// The service, asked commit by commit.
struct There<'a> {
    engine: &'a Arc<Engine>,
    store: &'a RunStore,
    green: Option<GreenStore>,
    sessions: bool,
    spec: CheckSpec,
    timeout_seconds: Option<u64>,
    known: HashMap<String, Seen>,
    /// The service has run it, so it is one that can be run.
    has_run: bool,
    stop: Stop,
}

impl Judge for There<'_> {
    fn known(&self, tree: &str) -> Option<(Verdict, String)> {
        let seen = self.known.get(tree)?;
        Some((verdict_of(Some(seen.exit)), seen.run_id.clone()))
    }

    async fn judge(&mut self, commit: &Commit) -> Result<Looked, String> {
        /// Said of the account or the service, and so of every commit.
        const OF_ALL: &[&str] = &[
            "busy",
            "checks_off",
            "not_allowed",
            "not_signed_in",
            "out_of_credits",
            "payment_required",
            "secret",
            "service_unreachable",
        ];
        let options = RunOptions {
            timeout_seconds: self.timeout_seconds,
            fresh: false,
            local_fallback: false,
            tool: "bisect",
            green: self.green.clone(),
            at: Some(commit.clone()),
            short_lived: false,
            sessions: self.sessions,
        };
        let spec = std::slice::from_ref(&self.spec);
        let stop = self.stop.clone();
        let run = check::run_checks_with_stop(self.engine, self.store, spec, &options, None, stop);
        let result = run.await.remove(0);
        if self.stop.is_set() {
            return Err("it was stopped".to_string());
        }
        let is_of_all = result
            .reason_code
            .is_some_and(|code| OF_ALL.contains(&code));
        if !result.ran && (is_of_all || !self.has_run) {
            let why = result.reason.as_deref();
            let why = why
                .unwrap_or("the service did not run it")
                .trim_end_matches('.');
            let next = result
                .next_step
                .as_deref()
                .map(|next| format!(". {}", next.trim_end_matches('.')));
            return Err(format!("{why}{}", next.unwrap_or_default()));
        }
        self.has_run |= result.ran;
        Ok(Looked {
            commit: commit.clone(),
            verdict: verdict_of(result.exit_code),
            run_id: Some(result.run_id.clone()),
            result: Some(Box::new(result)),
        })
    }
}

/// What an exit status says of a commit. Git's own `bisect` takes 125 for "cannot be tested", and
/// with 126 and 127 a shell says that there was nothing to start.
fn verdict_of(exit: Option<i32>) -> Verdict {
    match exit {
        Some(0) => Verdict::Passes,
        Some(125..=127) | None => Verdict::Unknown,
        Some(_) => Verdict::Fails,
    }
}

/// Find the commit that broke `ask.command`. `Err`: it could not be looked for, and why.
pub async fn find(
    engine: &Arc<Engine>,
    store: &RunStore,
    green: Option<GreenStore>,
    sessions: bool,
    ask: &Ask,
    hears: Hears<'_>,
    stop: Stop,
) -> Result<Report, String> {
    let root = &engine.root;
    let started = Instant::now();
    let top = checkout_of(root).ok_or("this folder is not inside a git repository")?;
    let folder = root.strip_prefix(top).unwrap_or(Path::new(""));
    let folder = folder.to_string_lossy().replace('\\', "/");
    let cwd = check::resolve_cwd(&folder, ask.cwd.as_deref())?;
    let repo = Repo::open(top).await?;
    let known = green
        .as_ref()
        .map(|green| green.outcomes(&cwd, &ask.command));
    let judge = There {
        engine,
        store,
        green,
        sessions,
        spec: CheckSpec {
            command: ask.command.clone(),
            cwd: ask.cwd.clone(),
        },
        timeout_seconds: ask.timeout_seconds,
        known: known.unwrap_or_default(),
        has_run: false,
        stop,
    };
    let mut search = Search {
        repo: &repo,
        judge,
        looked: Vec::new(),
        hears,
    };
    let bad = ask.bad.as_deref().unwrap_or("HEAD");
    let end = search.run(ask.good.as_deref(), bad).await?;
    let mut report = Report {
        command: ask.command.clone(),
        cwd,
        looked: search.looked,
        end,
        output: None,
        took: started.elapsed(),
    };
    if let End::Broke { first: commit, .. } | End::Unknown(commit) = &report.end {
        // Also when it ran before this search.
        let run = report.of(commit).and_then(|one| one.run_id.as_deref());
        report.output = run.and_then(|run| store.read_log(run)).map(|text| {
            let end = format::tail(&text, OUTPUT_LINES);
            (end.text, text.lines().count())
        });
    }
    Ok(report)
}

impl Report {
    /// Whether a commit was found.
    pub fn is_found(&self) -> bool {
        matches!(self.end, End::Broke { .. })
    }

    fn of(&self, commit: &Commit) -> Option<&Looked> {
        let same = |one: &&Looked| one.commit.tree == commit.tree;
        self.looked.iter().find(same)
    }

    /// The commit just before the one that was found, or the last one that it passed on.
    fn last_good(&self) -> Option<&Commit> {
        let End::Broke { first, .. } = &self.end else {
            return None;
        };
        let passes = |one: &&Looked| one.verdict == Verdict::Passes;
        let good = || self.looked.iter().filter(passes).map(|one| &one.commit);
        let is_before = |commit: &&Commit| first.parents.first() == Some(&commit.id);
        good().find(is_before).or_else(|| good().next_back())
    }

    fn runs(&self) -> impl Iterator<Item = &CheckResult> {
        self.looked.iter().filter_map(|one| one.result.as_deref())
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

    fn next_step(&self, reader: Reader) -> String {
        match &self.end {
            End::Broke { first, .. } => match reader {
                Reader::Agent => format!(
                    "Read what it changed with `git show {}`, fix it in the files as they are now, and run the check again.",
                    first.short()
                ),
                Reader::Person => format!("git show {}", first.short()),
            },
            End::Passes(_) => match reader {
                Reader::Agent => "When it fails in the checkout, what is not committed breaks it: `git diff HEAD` shows that.".into(),
                Reader::Person => "When it fails in your checkout, what is not committed breaks it. To see what changed since it passed: machinestream-mcp last-green".into(),
            },
            End::FailsThere(_) | End::NeverPassed(_) => {
                "Name an older commit that it passed on as the good one, or see whether it can pass on any commit as it is written.".into()
            }
            End::Unknown(_) | End::Narrowed { .. } => {
                "Try a command that works on these commits too, such as the test's own file in place of a script that came later.".into()
            }
        }
    }

    /// The report in words.
    pub fn text(&self, reader: Reader, now: DateTime<Utc>) -> String {
        let what = self.what();
        let mut lines = Vec::new();
        match &self.end {
            End::Broke { first, about, or } => {
                lines.push(format!(
                    "{} is the first commit on which {what} fails.",
                    first.text()
                ));
                let author = one_line(&about.author, 80);
                if !author.is_empty() {
                    lines.push(format!("  {author}, {}", age_text(&about.at, now)));
                }
                lines.extend(about.files.iter().map(|path| format!("  {}", one_line(path, 200))));
                let more = about.files_count - about.files.len();
                if more > 0 {
                    lines.push(format!("  and {more} more files"));
                }
                if let Some(good) = self.last_good() {
                    lines.push(format!("It passes on {}.", good.text()));
                }
                if !or.is_empty() {
                    let each: Vec<String> = or.iter().map(Commit::text).collect();
                    lines.push(format!(
                        "It could not be checked on these, so one of them may be the first: {}.",
                        each.join("; ")
                    ));
                }
                lines.extend(self.how_it_ends(first));
            }
            End::Passes(commit) => lines.push(format!(
                "{what} passes on {}, so no commit broke it.",
                commit.text()
            )),
            End::FailsThere(commit) => lines.push(format!(
                "{what} fails on {} too, so the search cannot begin there.",
                commit.text()
            )),
            End::NeverPassed(commit) => lines.push(format!(
                "{what} fails on every commit that was looked at, back to {}.",
                commit.text()
            )),
            End::Unknown(commit) => {
                lines.push(format!("{what} cannot be checked on {}.", commit.text()));
                lines.extend(self.how_it_ends(commit));
            }
            End::Narrowed { bad, left } => lines.push(format!(
                "One of {left} commits up to {} broke {what}. Too many of them could not be checked to say which.",
                bad.text()
            )),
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

    /// How the run on `commit` ended.
    fn how_it_ends(&self, commit: &Commit) -> Vec<String> {
        let mut lines = Vec::new();
        let run = self.of(commit).and_then(|one| one.run_id.as_deref());
        let shown = self
            .output
            .as_ref()
            .filter(|(text, _)| !text.trim().is_empty());
        if let Some((text, count)) = shown {
            let all = match *count > text.lines().count() {
                true => format!(" (the end of {})", format::lines_text(*count)),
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
        let runs = self.runs().count();
        let commits = match self.looked.len() {
            1 => "One commit".to_string(),
            count => format!("{count} commits"),
        };
        let known = match self.looked.len() - runs {
            0 => String::new(),
            known => format!(", {known} of them known already"),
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
        let (first, about, or) = match &self.end {
            End::Broke { first, about, or } => (Some(first), Some(about), or.as_slice()),
            _ => (None, None, &[][..]),
        };
        let first = first.zip(about).map(|(commit, about)| {
            let looked = self.of(commit);
            let result = looked.and_then(|one| one.result.as_deref());
            json!({"commit": commit.id, "subject": commit.subject, "author": about.author,
                "at": about.at, "files": about.files, "files_count": about.files_count,
                "run_id": looked.and_then(|one| one.run_id.as_deref()),
                "failures": result.map(|result| &result.failures)})
        });
        let outcome = match &self.end {
            End::Broke { .. } => "found",
            End::Passes(_) => "passes",
            End::FailsThere(_) => "good_fails",
            End::NeverPassed(_) => "never_passed",
            End::Unknown(_) => "cannot_be_checked",
            End::Narrowed { .. } => "narrowed",
        };
        json!({
            "command": self.command,
            "cwd": self.cwd,
            "outcome": outcome,
            "first_failing": first,
            "last_passing": self.last_good().map(named),
            "could_also_be": or.iter().map(named).collect::<Vec<_>>(),
            "looked_at": self.looked.iter().map(|one| json!({
                "commit": one.commit.id,
                "subject": one.commit.subject,
                "passed": match one.verdict {
                    Verdict::Passes => Some(true),
                    Verdict::Fails => Some(false),
                    Verdict::Unknown => None,
                },
                "known_before": one.result.is_none(),
                "run_id": one.run_id,
                "seconds": one.result.as_ref().and_then(|result| result.seconds),
            })).collect::<Vec<_>>(),
            "runs": self.runs().count(),
            "seconds": (self.took.as_secs_f64() * 10.0).round() / 10.0,
            "credits_estimated": self.credits(),
            "next_step": self.next_step(Reader::Agent),
        })
    }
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
            "outcome": {"type": "string", "enum": ["found", "passes", "good_fails", "never_passed", "cannot_be_checked", "narrowed"], "description": "passes: it does not fail on the bad commit. good_fails: it fails on the good one. never_passed: no commit was found that it passes on. narrowed: too many commits could not be checked."},
            "first_failing": or_null(json!({"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "author": {"type": "string"}, "at": {"type": "string"},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Files it changed, the first ones."},
                "files_count": {"type": "integer"},
                "run_id": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "Pass to run_output to read how it fails there."},
                "failures": {"anyOf": [{"type": "array", "items": {"type": "object"}}, {"type": "null"}]}}}), "The commit that broke it."),
            "last_passing": or_null(commit.clone(), "The commit before it, or the nearest one that was looked at."),
            "could_also_be": {"type": "array", "items": commit, "description": "Commits that could not be checked and may be the first."},
            "looked_at": {"type": "array", "items": {"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "passed": {"anyOf": [{"type": "boolean"}, {"type": "null"}]},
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
#[path = "bisect_tests.rs"]
mod tests;
