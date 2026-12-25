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
use crate::how_it_fails::{as_written, Likeness, Signs};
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
    /// The checkouts that what is known of a tree is from.
    pub roots: HashMap<String, String>,
    /// This checkout.
    pub root: String,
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

/// A run that came to an end.
struct Ran<'a> {
    commit: &'a Commit,
    exit: i32,
    run_id: &'a str,
    /// The checkout it was started from: its output names files by that.
    root: &'a str,
}

/// What a run says of its commit.
struct Read {
    verdict: Verdict,
    /// What else is to say of it.
    why: Option<String>,
    fails_less: bool,
}

impl Read {
    fn new(verdict: Verdict, why: Option<String>) -> Self {
        let fails_less = false;
        Self {
            verdict,
            why,
            fails_less,
        }
    }
}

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

    /// `None`: its output is gone, so nobody can tell.
    async fn reads(&self, run: Ran<'_>) -> Option<Read> {
        let looked_for = self.looked_for.as_ref();
        match run.exit {
            0 => {
                let output = self.store.read_log(run.run_id).unwrap_or_default();
                let why = nothing_there(run.exit, &output);
                // When a test fails, one that did not run did not pass.
                let is_a_test = looked_for.is_some_and(|failure| failure.signs.name_a_test());
                return Some(match why.is_some() && is_a_test {
                    true => Read::new(Verdict::Nothing, why),
                    false => Read::new(Verdict::Passes, why),
                });
            }
            // As git's own `bisect` takes it.
            125 => return Some(Read::new(Verdict::Unknown, Some("exit 125".to_string()))),
            _ => {}
        }
        let Some(looked_for) = looked_for else {
            return Some(Read::new(Verdict::Fails, None));
        };
        let here = self.failure(&run)?;
        if here.was_stopped && !looked_for.was_stopped && !looked_for.is_any {
            let limit = self.timeout_seconds.unwrap_or_default();
            let why = format!("its time limit of {limit} s stopped it");
            return Some(Read::new(Verdict::Unknown, Some(why)));
        }
        let same = Read::new(Verdict::Fails, None);
        let how = here.signs.told().unwrap_or(format!("exit {}", run.exit));
        let mut other = Read::new(Verdict::FailsOtherwise, Some(how));
        Some(match (here.nothing, &looked_for.nothing) {
            (Some(_), Some(_)) => same,
            (Some(why), None) if matches!(run.exit, 126 | 127) => {
                Read::new(Verdict::Unknown, Some(why))
            }
            (Some(why), None) => Read::new(Verdict::Nothing, Some(why)),
            (None, _) if looked_for.is_any => same,
            (None, Some(_)) => other,
            (None, None) if looked_for.was_stopped != here.was_stopped => other,
            (None, None) if self.is_the_same(looked_for, &here.signs, run.commit).await => same,
            (None, None) => {
                other.fails_less = looked_for.signs.are_more_than(&here.signs);
                other
            }
        })
    }

    /// Whether all that `now` tells of failed on `commit` too, as `there` says. What has another
    /// path since then is the same, and what was not there yet says nothing.
    async fn is_the_same(&self, now: &Failure, there: &Signs, commit: &Commit) -> bool {
        let changes = match now.signs.compared_to(there) {
            Likeness::Same => return true,
            Likeness::Another => return false,
            Likeness::SameWith(changes) => changes,
        };
        let (tree, then) = (&now.tree, &commit.tree);
        let (moved, before): (Vec<_>, Vec<_>) = changes.moved.iter().cloned().unzip();
        let new = [&moved[..], &changes.new_files[..]].concat();
        // They are there now, they were not there then, and what moved is gone.
        let (new, before) = tokio::join!(self.all_in(tree, &new), self.all_in(then, &before));
        let Some((new, before)) = new.zip(before) else {
            return false;
        };
        let goes_along = |file: &String| {
            let mut with = self.held.with.iter();
            with.any(|path| on_commit::is_below(file, path))
        };
        let were_there = self.repo.there(then, &new).await;
        let are_left = self.repo.there(tree, &before).await;
        if new.iter().any(goes_along)
            || !were_there.is_ok_and(|there| there.is_empty())
            || !are_left.is_ok_and(|left| left.is_empty())
        {
            return false;
        }
        for test in &changes.new_tests {
            let Some(name) = as_written(test) else {
                return false;
            };
            if !self.repo.has_text(tree, name).await || self.repo.has_text(then, name).await {
                return false;
            }
        }
        true
    }

    /// These files as they are called from the top of the repository. The output names them from
    /// there, or from the folder of the command. `None`: `tree` does not have all of them.
    async fn all_in(&self, tree: &str, files: &[String]) -> Option<Vec<String>> {
        let mut found = Vec::new();
        for file in files {
            let below = check::resolve_cwd(&self.folder, Some(file)).ok();
            let ways = [below.unwrap_or_default(), file.clone()];
            let there = self.repo.there(tree, &ways).await.ok()?;
            found.push(ways.into_iter().find(|way| there.contains(way))?);
        }
        Some(found)
    }

    /// `None`: the run's output is gone.
    fn failure(&self, run: &Ran<'_>) -> Option<Failure> {
        let output = self.store.read_log(run.run_id)?;
        let output = output.replace(&format!("{}/", run.root), "");
        let nothing = match run.exit {
            126 | 127 => Some(format!("exit {}, so a program was not there", run.exit)),
            _ => nothing_there(run.exit, &output),
        };
        Some(Failure {
            tree: run.commit.tree.clone(),
            nothing,
            signs: Signs::of(&output),
            was_stopped: run.exit == STOPPED && self.timeout_seconds.is_some(),
            is_any: false,
        })
    }

    /// The run of a commit that was looked at. `None`: nothing had to run.
    fn run_of<'a>(&'a self, looked: &'a Looked) -> Option<Ran<'a>> {
        let known = self.roots.get(&looked.commit.tree);
        // What ran in this search did so from here.
        let root = known
            .filter(|_| looked.result.is_none())
            .unwrap_or(&self.root);
        Some(Ran {
            commit: &looked.commit,
            exit: looked.exit?,
            run_id: looked.run_id.as_deref()?,
            root,
        })
    }

    fn looked(&self, commit: &Commit, read: Read) -> Looked {
        // Everybody here knows where the checkout is.
        let root = format!("{}/", self.root);
        let why = read
            .why
            .map(|why| one_line(&why.replace(&root, ""), WHY_CHARS));
        Looked {
            commit: commit.clone(),
            verdict: read.verdict,
            why,
            fails_less: read.fails_less,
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
                let run = Ran {
                    commit,
                    exit,
                    run_id: &result.run_id,
                    root: &self.root,
                };
                let read = self.reads(run).await;
                read.unwrap_or(Read::new(Verdict::Fails, None))
            }
            None => Read::new(Verdict::Unknown, result.reason.clone()),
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
            let read = Read::new(Verdict::Nothing, Some(why));
            return Ok(Some(self.looked(commit, read)));
        }
        if self.outcomes.is_empty() {
            return Ok(None);
        }
        let tree = on_commit::tree_of(self.repo, commit, &self.held.going).await?;
        let Some(known) = self.outcomes.get(&tree) else {
            return Ok(None);
        };
        let seen = &known.seen;
        let run = Ran {
            commit,
            exit: seen.exit,
            run_id: &seen.run_id,
            root: &known.root,
        };
        let Some(read) = self.reads(run).await else {
            return Ok(None);
        };
        let (same, other) = match seen.passed {
            true => (known.passes, known.failures),
            false => (known.failures, known.passes),
        };
        let looked = Looked {
            run_id: Some(seen.run_id.clone()),
            exit: Some(seen.exit),
            runs: same.max(1),
            was_other: other > 0,
            ..self.looked(commit, read)
        };
        let root = known.root.clone();
        self.roots.insert(commit.tree.clone(), root);
        Ok(Some(looked))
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
        // Without its output any failure is this one.
        let failure = self.run_of(looked).and_then(|run| self.failure(&run));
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
        let other = self.run_of(other).and_then(|run| self.failure(&run));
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

    async fn reads_again(&mut self, looked: &Looked) -> Looked {
        let read = match self.run_of(looked) {
            Some(run) => self.reads(run).await,
            None => None,
        };
        let Some(read) = read else {
            return looked.clone();
        };
        let Looked {
            verdict,
            why,
            fails_less,
            ..
        } = self.looked(&looked.commit, read);
        Looked {
            verdict,
            why,
            fails_less,
            ..looked.clone()
        }
    }
}
