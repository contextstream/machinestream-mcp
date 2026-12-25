//! The service, asked commit by commit, and what a run says of its commit.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mcp_client::frames::Stop;

use super::search::{Hears, Judge, Looked, Said, Verdict};
use crate::check::{self, CheckResult, CheckSpec, RunOptions, STOPPED};
use crate::engine::Engine;
use crate::green::{Commit, GreenStore, Outcome, Repo};
use crate::how_it_fails::{Likeness, Signs};
use crate::nothing_there::nothing_there;
use crate::on_commit::{self, At, Held};
use crate::runlog::RunStore;
use crate::status::one_line;

/// Characters of how it fails on a commit, or of what is not there.
const WHY_CHARS: usize = 200;
/// Seconds to wait, one after another, while the service takes no more checks. It counts those of
/// a minute, and a search of quick ones may come to more.
const WAITS: &[u64] = &[2, 4, 8, 15, 15, 15, 30];

pub struct There<'a> {
    pub engine: &'a Arc<Engine>,
    pub store: &'a RunStore,
    pub repo: &'a Repo,
    pub green: Option<GreenStore>,
    pub sessions: bool,
    pub spec: CheckSpec,
    /// The folder it runs in, from the repository's top.
    pub folder: String,
    /// What the command needs of the repository.
    pub needed: Vec<String>,
    /// What goes onto each commit.
    pub held: Arc<Held>,
    pub timeout_seconds: Option<u64>,
    /// How it came out on the files of a tree.
    pub outcomes: HashMap<String, Outcome>,
    /// The service has run it, so it is one that can be run.
    pub has_run: bool,
    /// How it fails on the commit that the search began with. `None`: that is not known yet, or
    /// it passes.
    pub looked_for: Option<Failure>,
    pub stop: Stop,
    pub hears: Hears<'a>,
    /// Somebody heard already that it waits for the service.
    pub said_it_waits: AtomicBool,
}

/// How a check fails.
#[derive(Debug, Clone, Default)]
pub struct Failure {
    /// The tree of the commit it fails so on.
    tree: String,
    /// There was nothing to check, or no program for it, as this says.
    nothing: Option<String>,
    signs: Signs,
    /// Its time limit stopped it.
    was_stopped: bool,
    /// Any other one is the same.
    is_any: bool,
}

/// What a run says of its commit, and what else is to say of it.
type Read = (Verdict, Option<String>);

impl There<'_> {
    /// What was not there on the commit the search began with, when that is why it fails.
    pub fn nothing(&self) -> Option<&str> {
        self.looked_for.as_ref()?.nothing.as_deref()
    }

    /// The time limit that stopped it there.
    pub fn stopped(&self) -> Option<u64> {
        let was_stopped = self.looked_for.as_ref()?.was_stopped;
        self.timeout_seconds.filter(|_| was_stopped)
    }

    fn at(&self, commit: &Commit) -> At {
        let with = self.held.with.clone();
        At {
            commit: commit.clone(),
            with,
        }
    }

    async fn run_on(&self, commit: &Commit, fresh: bool) -> CheckResult {
        let mut waits = WAITS.iter();
        let mut stop = self.stop.clone();
        loop {
            let result = self.try_on(commit, fresh).await;
            let is_busy = result.reason_code == Some("busy") && !self.stop.is_set();
            let Some(wait) = waits.next().filter(|_| is_busy) else {
                return result;
            };
            if !self.said_it_waits.swap(true, Ordering::Relaxed) {
                (self.hears)(Said::Goes(
                    "The service takes no more checks for the moment. So this waits, and goes on.",
                ));
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(*wait)) => {}
                () = stop.given() => return result,
            }
        }
    }

    async fn try_on(&self, commit: &Commit, fresh: bool) -> CheckResult {
        let options = RunOptions {
            timeout_seconds: self.timeout_seconds,
            fresh,
            local_fallback: false,
            tool: "bisect",
            green: self.green.clone(),
            at: Some(self.at(commit)),
            held: Some(self.held.clone()),
            short_lived: false,
            sessions: self.sessions,
        };
        let spec = std::slice::from_ref(&self.spec);
        let stop = self.stop.clone();
        let run = check::run_checks_with_stop(self.engine, self.store, spec, &options, None, stop);
        run.await.remove(0)
    }

    /// What a run on `commit` that ended with `exit` says. `None`: its output is gone, so nobody
    /// can tell.
    async fn reads(&self, commit: &Commit, exit: i32, run_id: &str) -> Option<Read> {
        let looked_for = self.looked_for.as_ref();
        match exit {
            0 => {
                let output = self.store.read_log(run_id).unwrap_or_default();
                let why = nothing_there(exit, &output);
                // When a test fails, one that did not run did not pass.
                let is_a_test = looked_for.is_some_and(|failure| failure.signs.name_a_test());
                return Some(match why.is_some() && is_a_test {
                    true => (Verdict::Nothing, why),
                    false => (Verdict::Passes, why),
                });
            }
            // As git's own `bisect` takes it.
            125 => return Some((Verdict::Unknown, Some("exit 125".to_string()))),
            _ => {}
        }
        let Some(looked_for) = looked_for else {
            return Some((Verdict::Fails, None));
        };
        let here = self.failure(&commit.tree, exit, run_id)?;
        if here.was_stopped && !looked_for.was_stopped && !looked_for.is_any {
            let limit = self.timeout_seconds.unwrap_or_default();
            let why = format!("its time limit of {limit} s stopped it");
            return Some((Verdict::Unknown, Some(why)));
        }
        let how = || {
            let how = here.signs.told();
            Some(how.unwrap_or(format!("exit {exit}")))
        };
        Some(match (&here.nothing, &looked_for.nothing) {
            (Some(_), Some(_)) => (Verdict::Fails, None),
            (Some(why), None) if matches!(exit, 126 | 127) => (Verdict::Unknown, Some(why.clone())),
            (Some(why), None) => (Verdict::Nothing, Some(why.clone())),
            (None, _) if looked_for.is_any => (Verdict::Fails, None),
            (None, Some(_)) => (Verdict::FailsOtherwise, how()),
            (None, None) if looked_for.was_stopped != here.was_stopped => {
                (Verdict::FailsOtherwise, how())
            }
            (None, None) => match self.is_the_same(looked_for, &here.signs, commit).await {
                true => (Verdict::Fails, None),
                false => (Verdict::FailsOtherwise, how()),
            },
        })
    }

    /// Whether all that `failure` tells of failed on `commit` too, as `there` says. A file that
    /// moved since then has another path, and is the same.
    async fn is_the_same(&self, failure: &Failure, there: &Signs, commit: &Commit) -> bool {
        let files = match failure.signs.compared_to(there) {
            Likeness::Same => return true,
            Likeness::Another => return false,
            Likeness::SameIfMoved(files) => files,
        };
        let root = format!("{}/", self.repo.root.to_string_lossy());
        let whole = |file: &String| match file.strip_prefix(&root) {
            Some(file) => Ok(file.to_string()),
            None => check::resolve_cwd(&self.folder, Some(file)),
        };
        let files: Result<Vec<String>, String> = files.iter().map(whole).collect();
        let Ok(files) = files else { return false };
        // It is there now, and it was not there then.
        let is_new = |file: &String| {
            let mut with = self.held.with.iter();
            !with.any(|path| on_commit::is_below(file, path))
        };
        let now = self.repo.there(&failure.tree, &files).await;
        let then = self.repo.there(&commit.tree, &files).await;
        files.iter().all(is_new)
            && now.is_ok_and(|now| now.len() == files.len())
            && then.is_ok_and(|then| then.is_empty())
    }

    /// `None`: the run's output is gone.
    fn failure(&self, tree: &str, exit: i32, run_id: &str) -> Option<Failure> {
        let output = self.store.read_log(run_id)?;
        let nothing = match exit {
            126 | 127 => Some(format!("exit {exit}, so a program was not there")),
            _ => nothing_there(exit, &output),
        };
        Some(Failure {
            tree: tree.to_string(),
            nothing,
            signs: Signs::of(&output),
            was_stopped: exit == STOPPED && self.timeout_seconds.is_some(),
            is_any: false,
        })
    }

    fn looked(&self, commit: &Commit, (verdict, why): Read) -> Looked {
        // The output names files by where the checkout is, and everybody here knows that.
        let root = format!("{}/", self.repo.root.to_string_lossy());
        let why = why.map(|why| one_line(&why.replace(&root, ""), WHY_CHARS));
        Looked {
            commit: commit.clone(),
            verdict,
            why,
            run_id: None,
            exit: None,
            result: None,
            runs: 1,
            was_other: false,
        }
    }

    async fn result(&self, commit: &Commit, result: CheckResult) -> Looked {
        let read = match result.exit_code.filter(|_| result.ran) {
            Some(exit) => {
                let read = self.reads(commit, exit, &result.run_id).await;
                read.unwrap_or((Verdict::Fails, None))
            }
            None => (Verdict::Unknown, result.reason.clone()),
        };
        Looked {
            run_id: Some(result.run_id.clone()),
            exit: result.exit_code,
            result: Some(Box::new(result)),
            ..self.looked(commit, read)
        }
    }
}

impl Judge for There<'_> {
    async fn known(&mut self, commit: &Commit) -> Result<Option<Looked>, String> {
        let at = self.at(commit);
        let lacks = on_commit::lacks(self.repo, &at, &self.folder, &self.needed);
        if let Some(path) = lacks.await {
            let why = format!("it has no {}", one_line(&path, WHY_CHARS));
            return Ok(Some(self.looked(commit, (Verdict::Nothing, Some(why)))));
        }
        if self.outcomes.is_empty() {
            return Ok(None);
        }
        let tree = on_commit::tree_of(self.repo, commit, &self.held.going).await?;
        let Some(known) = self.outcomes.get(&tree) else {
            return Ok(None);
        };
        let seen = &known.seen;
        let read = self.reads(commit, seen.exit, &seen.run_id).await;
        Ok(read.map(|read| {
            let (same, other) = match seen.passed {
                true => (known.passes, known.failures),
                false => (known.failures, known.passes),
            };
            Looked {
                run_id: Some(seen.run_id.clone()),
                exit: Some(seen.exit),
                runs: same.max(1),
                was_other: other > 0,
                ..self.looked(commit, read)
            }
        }))
    }

    fn passed_in_a_checkout(&self, tree: &str) -> bool {
        // With more files on it than the commit has, that is another tree.
        let known = self
            .outcomes
            .get(tree)
            .filter(|_| self.held.with.is_empty());
        known.is_some_and(|known| known.passed_in_a_checkout)
    }

    async fn run(&mut self, commit: &Commit) -> Result<Looked, String> {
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
        let mut result = self.run_on(commit, false).await;
        let limit = self.timeout_seconds;
        if !limit.is_none_or(|limit| result.holds_within(limit)) {
            result = self.run_on(commit, true).await;
        }
        if self.stop.is_set() {
            return Err("it was stopped".to_string());
        }
        let code = result.reason_code;
        let is_of_all = code.is_some_and(|code| OF_ALL.contains(&code));
        if !result.ran && (is_of_all || !self.has_run) {
            let why = result.reason.as_deref();
            let why = why.unwrap_or("the service did not run it");
            let next = result.next_step.as_deref();
            let next = next.map(|next| format!(". {}", next.trim_end_matches('.')));
            let why = why.trim_end_matches('.');
            return Err(format!("{why}{}", next.unwrap_or_default()));
        }
        self.has_run |= result.ran;
        Ok(self.result(commit, result).await)
    }

    fn begins_with(&mut self, looked: &Looked) {
        if looked.verdict != Verdict::Fails {
            return;
        }
        let run = looked.exit.zip(looked.run_id.as_deref());
        // Without its output any failure is this one.
        let tree = &looked.commit.tree;
        let failure = run.and_then(|(exit, run_id)| self.failure(tree, exit, run_id));
        self.looked_for = Some(failure.unwrap_or(Failure {
            is_any: true,
            ..Failure::default()
        }));
    }

    async fn again(&mut self, commits: &[Commit]) -> Result<Vec<Looked>, String> {
        let runs = commits.iter().map(|commit| self.run_on(commit, true));
        let results = futures::future::join_all(runs).await;
        if self.stop.is_set() {
            return Err("it was stopped".to_string());
        }
        let mut looked = Vec::new();
        for (commit, result) in commits.iter().zip(results).filter(|(_, result)| result.ran) {
            looked.push(self.result(commit, result).await);
        }
        Ok(looked)
    }

    fn narrows(&mut self, other: &Looked) -> &'static str {
        let run = other.exit.zip(other.run_id.as_deref());
        let tree = &other.commit.tree;
        let other = run.and_then(|(exit, run_id)| self.failure(tree, exit, run_id));
        if let Some(looked_for) = &mut self.looked_for {
            let is_alike = |other: &Failure| {
                other.was_stopped == looked_for.was_stopped && other.nothing == looked_for.nothing
            };
            let other = other.filter(is_alike);
            let common = other.and_then(|other| looked_for.signs.in_common(&other.signs));
            if let Some(common) = common.filter(|common| *common != looked_for.signs) {
                looked_for.signs = common;
                return "only what fails each time";
            }
            looked_for.is_any = true;
        }
        "any failure"
    }

    async fn reads_again(&mut self, looked: &Looked) -> (Verdict, Option<String>) {
        let before = (looked.verdict, looked.why.clone());
        let Some((exit, run_id)) = looked.exit.zip(looked.run_id.as_deref()) else {
            return before;
        };
        let read = self.reads(&looked.commit, exit, run_id).await;
        read.map_or(before, |read| {
            let again = self.looked(&looked.commit, read);
            (again.verdict, again.why)
        })
    }
}
