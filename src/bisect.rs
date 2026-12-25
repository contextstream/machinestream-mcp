//! Which commit broke a check.
//!
//! The commits are checked on the service, each with exactly its files. So the checkout stays as
//! it is, with all in it that is not committed, and somebody can go on working there. Git says
//! which commit to look at next, as its own `bisect` does. What is known of a commit's files is
//! not run again: this machine remembers how a command came out on which files, so a search that
//! was stopped goes on where it was.
//!
//! What is looked for is the first commit on which the check fails as it does now, and not only
//! that it fails. On a commit from before a test or a script came there is nothing to check
//! ([`nothing_there`]), a test does not compile on one from before the code it is about, and a
//! suite may have been red for another reason once: none of them has this failure
//! ([`Signs`]). When it had begun to fail earlier, in another way, that commit is named too.
//!
//! A new test is in no commit: it goes onto each of them as it is in the checkout
//! ([`on_commit`]). And a check that comes out now one way and now the other blames whom it
//! happens to: so it runs once more on both sides of the place that was found.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mcp_client::frames::Stop;
use serde_json::{json, Value};

use crate::check::{self, CheckResult, CheckSpec, RunOptions};
use crate::engine::Engine;
use crate::format::{self, age_text, seconds_text};
use crate::green::{About, Blob, Commit, GreenStore, Reader, Repo, Seen};
use crate::how_it_fails::{failing_part, Signs};
use crate::nothing_there::nothing_there;
use crate::on_commit::{self, At};
use crate::own_programs::checkout_of;
use crate::runlog::RunStore;
use crate::status::one_line;

/// Commits whose files are compared with those a check is known to pass on.
const KNOWN_HISTORY: usize = 2000;
/// How far back a commit is looked for that it passes on, before the oldest one is tried.
const FARTHEST: usize = 1024;
/// Commits looked at beyond one without this failure, for one on which it passes.
const BEYOND: usize = 2;
/// Commits on which it could not run, before the search ends.
const MOST_UNKNOWN: usize = 8;
/// Lines shown of how it fails on the commit that was found, and of what that one changed.
const OUTPUT_LINES: usize = 20;
const PATCH_LINES: usize = 100;
/// Characters of how it fails on a commit, or of what is not there.
const WHY_CHARS: usize = 200;
/// Commits named that may be the first as well.
const OTHERS_NAMED: usize = 10;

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
    /// Files of the checkout that go onto each commit as they are now, named from the folder the
    /// command runs in.
    pub with: Vec<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passes,
    /// It fails, and in the way it does on the commit the search began with.
    Fails,
    /// It fails in another way.
    FailsOtherwise,
    /// There was nothing to check yet, or not any more.
    Nothing,
    /// It could not run there, so nobody knows.
    Unknown,
}

impl Verdict {
    /// Whether the failure that is looked for is not there.
    fn is_without_it(self) -> bool {
        matches!(self, Self::Passes | Self::FailsOtherwise | Self::Nothing)
    }

    fn word(self) -> &'static str {
        match self {
            Self::Passes => "passes",
            Self::Fails => "fails",
            Self::FailsOtherwise => "fails_otherwise",
            Self::Nothing => "nothing_to_check",
            Self::Unknown => "could_not_run",
        }
    }
}

/// A commit that was looked at.
#[derive(Debug, Clone)]
pub struct Looked {
    pub commit: Commit,
    pub verdict: Verdict,
    /// What is to say of a commit on which it neither passes nor fails as it does now: how it
    /// fails, what is not there, or why it could not run.
    pub why: Option<String>,
    pub run_id: Option<String>,
    /// The exit status of that run.
    pub exit: Option<i32>,
    /// `None`: nothing had to run.
    pub result: Option<Box<CheckResult>>,
}

impl Looked {
    /// One line of it, as the search goes on.
    pub fn line(&self) -> String {
        let commit = self.commit.text();
        let took = match self.result.as_ref().map(|one| (one.cached, one.seconds)) {
            None => "known".to_string(),
            Some((true, _)) => "from cache".to_string(),
            Some((false, None)) => "ran".to_string(),
            Some((false, Some(seconds))) => seconds_text(seconds),
        };
        let why = self.why.as_deref().unwrap_or("nobody knows why");
        match self.verdict {
            Verdict::Passes => format!("passes  {commit}, {took}"),
            Verdict::Fails => format!("fails   {commit}, {took}"),
            Verdict::FailsOtherwise => format!("fails   {commit}, {took}, in another way: {why}"),
            Verdict::Nothing => format!("nothing {commit}: {why}"),
            Verdict::Unknown => format!("unknown {commit}: {why}"),
        }
    }
}

/// How a search came out.
#[derive(Debug, Clone)]
pub enum End {
    /// `first` is the first commit it fails on as it does now, or one of `or` is, on which it
    /// could not run.
    Broke {
        first: Commit,
        about: About,
        or: Vec<Commit>,
        /// It had passed before, and then it failed in another way from this one on.
        began: Option<Commit>,
    },
    /// It passes where it was said to fail.
    Passes(Commit),
    /// It fails on the commit it was said to pass on.
    FailsThere(Commit),
    /// It fails since `oldest`. On `before` there was nothing to check, or it could not run.
    NeverPassed {
        oldest: Commit,
        before: Option<Commit>,
        /// This clone does not hold the whole history.
        is_shallow: bool,
    },
    /// Nobody can say how it comes out on a commit that the search needs.
    Unknown(Commit),
    /// So many commits could not be checked that the search ended. That many are left.
    Narrowed { bad: Commit, left: usize },
    /// It passed and it failed on the same files.
    Unsteady(Commit),
}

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
    pub end: End,
    /// What the run on the commit that matters said of its failure, and how many lines it has.
    pub output: Option<(String, usize)>,
    /// What the commit that was found changed, and how many lines of patch that is.
    pub patch: Option<(String, usize)>,
    /// Files that the command names and that are not in the checkout as they are in the commit.
    pub changed: Vec<String>,
    /// New tests of the checkout that did not go along.
    pub new_tests: Vec<String>,
    /// What was not there on the commit the search began with, when that is why it fails.
    pub nothing: Option<String>,
    pub took: Duration,
}

/// How a check came out before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub verdict: Verdict,
    pub why: Option<String>,
    pub run_id: String,
    pub exit: i32,
}

impl Known {
    fn of(self, commit: &Commit) -> Looked {
        Looked {
            commit: commit.clone(),
            verdict: self.verdict,
            why: self.why,
            run_id: Some(self.run_id),
            exit: Some(self.exit),
            result: None,
        }
    }
}

/// Who says how the check comes out on a commit.
pub trait Judge {
    /// How it came out on the files of `tree`, when that is known.
    fn known(&self, tree: &str) -> Option<Known>;
    /// `Err`: nothing can be checked now, on any commit.
    fn judge(&mut self, commit: &Commit) -> impl Future<Output = Result<Looked, String>> + Send;
    /// It fails on the commit that the search begins with. What it says there of a failure counts
    /// as one on the others too.
    fn begins_with(&mut self, looked: &Looked);
    /// Run it once more on each of these, whatever is known of them. Fewer answers than commits:
    /// it could not run now.
    fn again(
        &mut self,
        commits: &[Commit],
    ) -> impl Future<Output = Result<Vec<Looked>, String>> + Send;
}

/// Hears of each commit that was looked at, and of how many are left between the two ends. `None`
/// while there is only one end.
pub type Hears<'a> = &'a (dyn Fn(&Looked, Option<usize>) + Send + Sync);

struct Search<'a, J> {
    repo: &'a Repo,
    judge: J,
    looked: Vec<Looked>,
    again: Vec<Looked>,
    hears: Hears<'a>,
}

/// What was found between two ends.
enum Between {
    Found { first: Commit, or: Vec<Commit> },
    TooManyUnknown { bad: Commit, left: usize },
}

impl<'a, J: Judge + Send> Search<'a, J> {
    fn new(repo: &'a Repo, judge: J, hears: Hears<'a>) -> Self {
        Self {
            repo,
            judge,
            looked: Vec::new(),
            again: Vec::new(),
            hears,
        }
    }

    /// The same files come out the same.
    fn seen(&self, commit: &Commit) -> Option<&Looked> {
        let same = |one: &&Looked| one.commit.tree == commit.tree;
        self.looked.iter().find(same)
    }

    async fn look(&mut self, commit: &Commit, left: Option<usize>) -> Result<Verdict, String> {
        if let Some(before) = self.seen(commit) {
            return Ok(before.verdict);
        }
        let looked = match self.judge.known(&commit.tree) {
            Some(known) => known.of(commit),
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
            Verdict::Fails => {}
            _ => return Ok(End::Unknown(bad)),
        }
        self.judge.begins_with(&self.looked[0]);
        let without_it = match good {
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
                    Verdict::Fails => return Ok(End::FailsThere(good)),
                    Verdict::Unknown => return Ok(End::Unknown(good)),
                    _ => good,
                }
            }
            None => match self.one_without_it(&mut bad).await? {
                Ok(commit) => commit,
                Err(before) => return Ok(self.never_passed(bad, before).await),
            },
        };
        let has_it = |verdict: Verdict| !verdict.is_without_it();
        let (first, or) = match self.between(without_it, bad, &has_it).await? {
            Between::Found { first, or } => (first, or),
            Between::TooManyUnknown { bad, left } => return Ok(End::Narrowed { bad, left }),
        };
        let end = self.told_of(first, or).await?;
        self.made_sure(end).await
    }

    async fn never_passed(&self, oldest: Commit, before: Option<Commit>) -> End {
        let is_shallow = self.repo.is_shallow().await;
        End::NeverPassed {
            oldest,
            before,
            is_shallow,
        }
    }

    /// What to say of `first`, by the commit just before it.
    async fn told_of(&mut self, first: Commit, or: Vec<Commit>) -> Result<End, String> {
        let before = just_before(&first, &self.looked).cloned();
        let mut passes = None;
        for one in &self.looked {
            let passed = one.verdict == Verdict::Passes;
            if passed && self.repo.leads_to(&one.commit.id, &first.id).await {
                passes = Some(one.commit.clone());
            }
        }
        let mut found = (first, None);
        match (before, passes) {
            // It fails since it came, which is no proof against that commit.
            (Some(before), None) if before.verdict == Verdict::Nothing => {
                return Ok(self.never_passed(found.0, Some(before.commit)).await);
            }
            // It had failed already, in another way. Since when?
            (Some(before), Some(passes)) if before.verdict == Verdict::FailsOtherwise => {
                let fails = |verdict| matches!(verdict, Verdict::Fails | Verdict::FailsOtherwise);
                let began = self.between(passes, before.commit, &fails).await?;
                if let Between::Found { first: began, .. } = began {
                    match self.seen(&began).map(|one| one.verdict) {
                        Some(Verdict::Fails) => found = (began, None),
                        _ => found.1 = Some(began),
                    }
                }
            }
            _ => {}
        }
        let (first, began) = found;
        let about = self.repo.about(&first).await?;
        Ok(End::Broke {
            first,
            about,
            or,
            began,
        })
    }

    /// A commit before `bad` that does not have its failure, and that it passes on, if one is
    /// near. The oldest one on the way that has it becomes `bad`. When there is none, the first
    /// one on which it could not run.
    async fn one_without_it(
        &mut self,
        bad: &mut Commit,
    ) -> Result<Result<Commit, Option<Commit>>, String> {
        for (id, tree) in self.repo.trees_in(&bad.id, &[], KNOWN_HISTORY).await? {
            if self.knows(&tree) == Some(Verdict::Passes) {
                let good = self.repo.commit(&id).await?;
                self.look(&good, None).await?;
                return Ok(Ok(good));
            }
        }
        let line = self.repo.first_parents(&bad.id).await?;
        // Twice as far back each time, and at last to where it all began.
        let mut places: Vec<usize> = (0..)
            .map(|n| 1 << n)
            .take_while(|at| *at <= FARTHEST)
            .collect();
        places.retain(|at| *at < line.len());
        places.extend((line.len() > 1).then_some(line.len() - 1));
        places.dedup();
        let mut fails_at = 0;
        let mut without_it = None;
        let mut unknown: Option<(usize, Commit)> = None;
        let mut beyond = 0;
        for at in places {
            let commit = self.repo.commit(&line[at]).await?;
            match self.look(&commit, None).await? {
                Verdict::Passes => return Ok(Ok(commit)),
                Verdict::Fails => {
                    (fails_at, *bad) = (at, commit);
                    (without_it, unknown, beyond) = (None, None, 0);
                    continue;
                }
                Verdict::Unknown => drop(unknown.get_or_insert((at, commit))),
                _ => drop(without_it.get_or_insert(commit)),
            }
            beyond += 1;
            if beyond > BEYOND {
                break;
            }
        }
        if let Some(commit) = without_it {
            return Ok(Ok(commit));
        }
        // Where it could not run on all that are older, it may have passed for a while.
        while let Some((unknown_at, _)) = unknown.as_ref().filter(|(at, _)| at - fails_at > 1) {
            let at = (fails_at + unknown_at) / 2;
            let commit = self.repo.commit(&line[at]).await?;
            match self.look(&commit, None).await? {
                Verdict::Fails => (fails_at, *bad) = (at, commit),
                Verdict::Unknown => unknown = Some((at, commit)),
                _ => return Ok(Ok(commit)),
            }
        }
        Ok(Err(unknown.map(|(_, commit)| commit)))
    }

    fn knows(&self, tree: &str) -> Option<Verdict> {
        self.judge.known(tree).map(|known| known.verdict)
    }

    /// Bring the two ends together as far as is known already.
    async fn narrowed(
        &mut self,
        good: &mut Vec<String>,
        bad: &mut Commit,
        is_bad: &(dyn Fn(Verdict) -> bool + Send + Sync),
    ) -> Result<(), String> {
        loop {
            let left = self.repo.trees_in(&bad.id, good, KNOWN_HISTORY).await?;
            let mut left = left.iter().filter(|(id, _)| *id != bad.id);
            let is = |tree: &str, wanted: bool| {
                let known = self.knows(tree).filter(|one| *one != Verdict::Unknown);
                known.is_some_and(|one| is_bad(one) == wanted)
            };
            // The newest of the good ones stands for those before it, and the oldest of the bad
            // ones for those after it.
            let next = left.clone().find(|(_, tree)| is(tree, false));
            let next = next.or_else(|| left.rfind(|(_, tree)| is(tree, true)));
            let Some((id, _)) = next else { return Ok(()) };
            let commit = self.repo.commit(id).await?;
            match is_bad(self.look(&commit, None).await?) {
                false => good.push(commit.id),
                true => *bad = commit,
            }
        }
    }

    /// The first commit after `good` and up to `bad` for which `is_bad` holds.
    async fn between(
        &mut self,
        good: Commit,
        mut bad: Commit,
        is_bad: &(dyn Fn(Verdict) -> bool + Send + Sync),
    ) -> Result<Between, String> {
        let mut good = vec![good.id];
        self.narrowed(&mut good, &mut bad, is_bad).await?;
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
                return Ok(Between::Found { first: bad, or });
            };
            if unknown.len() > MOST_UNKNOWN {
                let left = left.len();
                return Ok(Between::TooManyUnknown { bad, left });
            }
            let commit = self.repo.commit(&next).await?;
            match self.look(&commit, Some(open)).await? {
                Verdict::Unknown => drop(unknown.insert(next)),
                verdict if is_bad(verdict) => bad = commit,
                _ => good.push(next),
            }
        }
    }

    /// Run it once more on the commit that was found and on the one before it. A check that
    /// comes out in two ways on the same files says nothing of a commit.
    async fn made_sure(&mut self, end: End) -> Result<End, String> {
        let End::Broke { first, .. } = &end else {
            return Ok(end);
        };
        let mut both = vec![first.clone()];
        let before = just_before(first, &self.looked);
        let ran = |one: &&Looked| matches!(one.verdict, Verdict::Passes | Verdict::FailsOtherwise);
        both.extend(before.filter(ran).map(|one| one.commit.clone()));
        // What was known before this search ran more than once already.
        let ran = |commit: &Commit| self.seen(commit).is_some_and(|one| one.result.is_some());
        if !both.iter().any(ran) {
            return Ok(end);
        }
        self.again = self.judge.again(&both).await?;
        let is_other = |one: &&Looked| {
            let before = self.seen(&one.commit).map(|before| before.verdict);
            let passes = |verdict| verdict == Verdict::Passes;
            one.verdict != Verdict::Unknown && before.map(passes) != Some(passes(one.verdict))
        };
        match self.again.iter().find(is_other) {
            Some(other) => Ok(End::Unsteady(other.commit.clone())),
            None => Ok(end),
        }
    }
}

/// The parent of `first` that was looked at: one that it passes on, or else one of the others.
fn just_before<'a>(first: &Commit, looked: &'a [Looked]) -> Option<&'a Looked> {
    let is_parent = |one: &&Looked| first.parents.contains(&one.commit.id);
    let mut parents = looked.iter().filter(is_parent);
    let passes = parents.clone().find(|one| one.verdict == Verdict::Passes);
    passes.or_else(|| parents.find(|one| one.verdict != Verdict::Unknown))
}

/// The service, asked commit by commit.
struct There<'a> {
    engine: &'a Arc<Engine>,
    store: &'a RunStore,
    repo: &'a Repo,
    green: Option<GreenStore>,
    sessions: bool,
    spec: CheckSpec,
    /// The folder it runs in, from the repository's top.
    folder: String,
    with: Vec<String>,
    /// The files that are, as they are now.
    going: Vec<(String, Blob)>,
    timeout_seconds: Option<u64>,
    /// How it came out on the files of a tree.
    known: HashMap<String, Seen>,
    /// The service has run it, so it is one that can be run.
    has_run: bool,
    /// How it fails on the commit that the search began with. `None`: that is not known yet.
    looked_for: Option<Failure>,
    stop: Stop,
}

/// How a check fails.
struct Failure {
    /// There was nothing to check, or no program for it, as this says.
    nothing: Option<String>,
    signs: Signs,
}

impl There<'_> {
    fn at(&self, commit: &Commit) -> At {
        At {
            commit: commit.clone(),
            with: self.with.clone(),
        }
    }

    fn known_of(&self, tree: &str) -> Option<Known> {
        let seen = self.known.get(tree)?;
        let (verdict, why) = self.reads(seen.exit, &seen.run_id)?;
        Some(Known {
            verdict,
            why,
            run_id: seen.run_id.clone(),
            exit: seen.exit,
        })
    }

    async fn run_on(&self, commit: &Commit, fresh: bool) -> CheckResult {
        let options = RunOptions {
            timeout_seconds: self.timeout_seconds,
            fresh,
            local_fallback: false,
            tool: "bisect",
            green: self.green.clone(),
            at: Some(self.at(commit)),
            short_lived: false,
            sessions: self.sessions,
        };
        let spec = std::slice::from_ref(&self.spec);
        let stop = self.stop.clone();
        let run = check::run_checks_with_stop(self.engine, self.store, spec, &options, None, stop);
        run.await.remove(0)
    }

    /// What a run that ended with `exit` says of its commit, and why when it neither passes nor
    /// fails as it does now. `None`: its output is gone, so nobody can tell.
    fn reads(&self, exit: i32, run_id: &str) -> Option<(Verdict, Option<String>)> {
        match exit {
            0 => return Some((Verdict::Passes, None)),
            // As git's own `bisect` takes it.
            125 => return Some((Verdict::Unknown, Some("exit 125".to_string()))),
            _ => {}
        }
        let Some(looked_for) = &self.looked_for else {
            return Some((Verdict::Fails, None));
        };
        let here = self.failure(exit, run_id)?;
        Some(match (here.nothing, &looked_for.nothing) {
            (Some(_), Some(_)) => (Verdict::Fails, None),
            (Some(why), None) if matches!(exit, 126 | 127) => (Verdict::Unknown, Some(why)),
            (Some(why), None) => (Verdict::Nothing, Some(why)),
            (None, Some(_)) => {
                let how = here.signs.first.unwrap_or(format!("exit {exit}"));
                (Verdict::FailsOtherwise, Some(how))
            }
            (None, None) if here.signs.is_another(&looked_for.signs) => {
                (Verdict::FailsOtherwise, here.signs.first)
            }
            (None, None) => (Verdict::Fails, None),
        })
    }

    /// `None`: the run's output is gone.
    fn failure(&self, exit: i32, run_id: &str) -> Option<Failure> {
        let output = self.store.read_log(run_id)?;
        let nothing = match exit {
            126 | 127 => Some(format!("exit {exit}, so a program was not there")),
            _ => nothing_there(&output),
        };
        let signs = Signs::of(&output);
        Some(Failure { nothing, signs })
    }

    fn looked(&self, commit: &Commit, result: CheckResult) -> Looked {
        let (verdict, why) = match result.exit_code.filter(|_| result.ran) {
            Some(exit) => {
                let read = self.reads(exit, &result.run_id);
                read.unwrap_or((Verdict::Fails, None))
            }
            None => (Verdict::Unknown, result.reason.clone()),
        };
        // The output names files by where the checkout is, and everybody here knows that.
        let root = format!("{}/", self.repo.root.to_string_lossy());
        let why = why.map(|why| one_line(&why.replace(&root, ""), WHY_CHARS));
        Looked {
            commit: commit.clone(),
            verdict,
            why,
            run_id: Some(result.run_id.clone()),
            exit: result.exit_code,
            result: Some(Box::new(result)),
        }
    }
}

impl Judge for There<'_> {
    fn known(&self, tree: &str) -> Option<Known> {
        // With more files on it than the commit has, that is another tree.
        self.with.is_empty().then(|| self.known_of(tree))?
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
        let at = self.at(commit);
        let lacks = on_commit::lacks(self.repo, &at, &self.folder, &self.spec.command);
        if let Some(path) = lacks.await {
            return Ok(Looked {
                commit: commit.clone(),
                verdict: Verdict::Nothing,
                why: Some(format!("it has no {}", one_line(&path, 200))),
                run_id: None,
                exit: None,
                result: None,
            });
        }
        if !self.going.is_empty() && !self.known.is_empty() {
            let tree = on_commit::tree_of(self.repo, commit, &self.going).await;
            if let Some(known) = tree.ok().and_then(|tree| self.known_of(&tree)) {
                self.has_run = true;
                return Ok(known.of(commit));
            }
        }
        let result = self.run_on(commit, false).await;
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
        Ok(self.looked(commit, result))
    }

    fn begins_with(&mut self, looked: &Looked) {
        let run = looked.exit.zip(looked.run_id.as_deref());
        // Without its output any failure is this one.
        self.looked_for = run.and_then(|(exit, run_id)| self.failure(exit, run_id));
    }

    async fn again(&mut self, commits: &[Commit]) -> Result<Vec<Looked>, String> {
        let runs = commits.iter().map(|commit| self.run_on(commit, true));
        let results = futures::future::join_all(runs).await;
        if self.stop.is_set() {
            return Err("it was stopped".to_string());
        }
        let results = commits.iter().zip(results).filter(|(_, result)| result.ran);
        Ok(results
            .map(|(commit, result)| self.looked(commit, result))
            .collect())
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
    let cwd = check::resolve_cwd(&on_commit::folder_of(root), ask.cwd.as_deref())?;
    let repo = Repo::open(top).await?;
    let bad = ask.bad.as_deref().unwrap_or("HEAD");
    let tree = repo.commit(bad).await?.tree;
    let mut with = on_commit::from_the_top(root, ask.cwd.as_deref(), &ask.with)?;
    // What the command names and the commit does not have can only be meant as it is here.
    let named = on_commit::named_in(&ask.command, &cwd);
    let named = on_commit::of_the_checkout(&repo, named).await;
    let there = repo.there(&tree, &named).await?;
    with.extend(named.iter().filter(|path| !there.contains(*path)).cloned());
    let mut new_tests = repo.new_files().await;
    new_tests.retain(|path| path.contains("test") || path.contains("spec"));
    with.extend(on_commit::new_tests_named(&ask.command, &new_tests));
    with.sort();
    with.dedup();
    new_tests.retain(|path| !with.iter().any(|one| on_commit::is_below(path, one)));
    let known = green.as_ref();
    let known = known.map(|green| green.outcomes(&cwd, &ask.command));
    let going = match with.is_empty() {
        true => Vec::new(),
        false => on_commit::here(&repo, &with).await?,
    };
    let judge = There {
        engine,
        store,
        repo: &repo,
        green,
        sessions,
        spec: CheckSpec {
            command: ask.command.clone(),
            cwd: ask.cwd.clone(),
        },
        folder: cwd.clone(),
        with: with.clone(),
        going,
        timeout_seconds: ask.timeout_seconds,
        known: known.unwrap_or_default(),
        has_run: false,
        looked_for: None,
        stop,
    };
    let mut search = Search::new(&repo, judge, hears);
    let end = search.run(ask.good.as_deref(), bad).await?;
    let mut report = Report {
        command: ask.command.clone(),
        cwd,
        with,
        looked: search.looked,
        again: search.again,
        end,
        output: None,
        patch: None,
        changed: Vec::new(),
        new_tests,
        nothing: search.judge.looked_for.and_then(|failure| failure.nothing),
        took: started.elapsed(),
    };
    if let End::Broke { first: commit, .. } | End::Unknown(commit) = &report.end {
        // Also when it ran before this search.
        let run = report.of(commit).and_then(|one| one.run_id.as_deref());
        report.output = run.and_then(|run| store.read_log(run)).map(|text| {
            let part = failing_part(&text, OUTPUT_LINES);
            (part.text, text.lines().count())
        });
    }
    if let End::Broke { first, .. } = &report.end {
        let patch = repo.changes_of(first).await.unwrap_or_default();
        let lines = patch.lines().count();
        let shown = patch.lines().take(PATCH_LINES).map(format::cut_line);
        let shown: Vec<String> = shown.collect();
        report.patch = (lines > 0).then(|| (shown.join("\n"), lines));
    }
    if let End::Passes(commit) = &report.end {
        let named: Vec<String> = there.into_iter().collect();
        let before = repo.files_below(&commit.tree, &named).await?;
        let paths: Vec<String> = before.iter().map(|(path, _)| path.clone()).collect();
        let now = repo.ids_on_disk(&paths).await;
        let is_other = |(path, blob): &(String, _)| {
            let blob: &Blob = blob;
            now.get(path).is_some_and(|id| *id != blob.oid)
        };
        let changed = before.into_iter().filter(is_other).map(|(path, _)| path);
        let with = &report.with;
        report.changed = changed.filter(|path| !with.contains(path)).collect();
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
        let last = self.looked.iter().rfind(passes);
        let before = just_before(first, &self.looked).filter(passes);
        before.or(last).map(|one| &one.commit)
    }

    /// Whether the commit that was found came out the same a second time, and the one before it
    /// as well.
    fn is_sure(&self) -> bool {
        self.is_found() && !self.again.is_empty()
    }

    fn runs(&self) -> impl Iterator<Item = &CheckResult> {
        let all = self.looked.iter().chain(&self.again);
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

    /// Whether there was nothing to check, as far as anybody can tell: it says so, or it passes.
    fn is_about_nothing(&self) -> bool {
        self.nothing.is_some() || matches!(self.end, End::Passes(_))
    }

    fn next_step(&self, reader: Reader) -> String {
        match &self.end {
            End::Broke { first, .. } => match reader {
                Reader::Agent => {
                    let read = match &self.patch {
                        Some((shown, lines)) if shown.lines().count() == *lines => String::new(),
                        _ => format!("Read all that it changed with `git show {}`. ", first.short()),
                    };
                    format!("{read}Fix it in the files as they are now, and run the check again.")
                }
                Reader::Person => format!("git show {}", first.short()),
            },
            End::Passes(_) if !self.changed.is_empty() => {
                let changed = on_commit::listed(&self.changed);
                match reader {
                    Reader::Agent => format!("{changed} is not in the checkout as it is in the commit. To look with it as it is now, on each commit, name it in `with`."),
                    Reader::Person => format!("{changed} is not in your checkout as it is in the commit. To look with it as it is now, on each commit, add --with and its name."),
                }
            }
            End::Passes(_) | End::NeverPassed { .. }
                if !self.new_tests.is_empty() && self.is_about_nothing() =>
            {
                let new = on_commit::listed(&self.new_tests);
                match reader {
                    Reader::Agent => format!("No commit has the new files of the checkout: {new}. To look with one of them on each commit, name it in `with`."),
                    Reader::Person => format!("No commit has the new files of your checkout: {new}. To look with one of them on each commit, add --with and its name."),
                }
            }
            End::Passes(_) => match reader {
                Reader::Agent => "When it fails in the checkout, what is not committed breaks it: `git diff HEAD` shows that.".into(),
                Reader::Person => "When it fails in your checkout, what is not committed breaks it. To see what changed since it passed: machinestream-mcp last-green".into(),
            },
            End::NeverPassed { is_shallow: true, .. } => {
                "This clone holds only the newest commits. `git fetch --unshallow` brings the others.".into()
            }
            End::NeverPassed { before: Some(_), .. } => match reader {
                Reader::Agent => "To look further back, put what the older commits lack onto each of them with `with`: the test's own file, for example.".into(),
                Reader::Person => "To look further back, put what the older commits lack onto each of them: --with and the test's own file, for example.".into(),
            },
            End::FailsThere(_) | End::NeverPassed { .. } => {
                "Name an older commit that it passed on as the good one, or see whether it can pass on any commit as it is written. What git ignores, such as generated files, is in none of them.".into()
            }
            End::Unknown(_) | End::Narrowed { .. } => {
                "Try a command that works on these commits too, such as the test's own file in place of a script that came later.".into()
            }
            End::Unsteady(_) => {
                "Find out what makes it come out differently: the time, the order of the tests, or what an earlier run left behind. A command that runs the test many times makes the search sure again.".into()
            }
        }
    }

    /// The report in words.
    pub fn text(&self, reader: Reader, now: DateTime<Utc>) -> String {
        let what = self.what();
        let mut lines = Vec::new();
        match &self.end {
            End::Broke {
                first,
                about,
                or,
                began,
            } => {
                let before = just_before(first, &self.looked);
                let before = before.filter(|one| one.verdict != Verdict::Passes);
                let so = if before.is_some() { " like this" } else { "" };
                // Somebody at a terminal has just typed it.
                let what = match reader {
                    Reader::Agent => what.as_str(),
                    Reader::Person => "it",
                };
                lines.push(format!(
                    "{} is the first commit on which {what} fails{so}.",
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
                let sure = match self.again.len() {
                    0 => "",
                    1 => " Run again on the first, it failed again.",
                    _ => " Run again on both, it came out the same.",
                };
                match before {
                    None => lines.extend(
                        self.last_good()
                            .map(|good| format!("It passes on {}.{sure}", good.text())),
                    ),
                    Some(before) => {
                        let (commit, why) = (before.commit.text(), self.why(&before.commit));
                        lines.push(match before.verdict {
                            Verdict::Nothing => format!("On the one before it, {commit}, there was nothing to check: {why}.{sure}"),
                            _ => format!("On the one before it, {commit}, it fails in another way: {why}.{sure}"),
                        });
                    }
                }
                if let Some(began) = began {
                    let (commit, why) = (began.text(), self.why(began));
                    lines.push(format!("It had passed until {commit}, and failed in another way from there on: {why}."));
                }
                if !or.is_empty() {
                    let each: Vec<String> =
                        or.iter().take(OTHERS_NAMED).map(Commit::text).collect();
                    let more = match or.len().saturating_sub(OTHERS_NAMED) {
                        0 => String::new(),
                        more => format!("; and {more} more"),
                    };
                    lines.push(format!(
                        "It could not run on these, so what broke it may be in one of them: {}{more}.",
                        each.join("; ")
                    ));
                }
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
            }
            End::Passes(commit) => lines.push(format!(
                "{what} passes on {}, so no commit broke it.",
                commit.text()
            )),
            End::FailsThere(commit) => lines.push(format!(
                "{what} fails on {} too, so the search cannot begin there.",
                commit.text()
            )),
            End::NeverPassed { oldest, before, .. } => {
                lines.push(match &self.nothing {
                    Some(why) => format!(
                        "There was nothing to check for {what} on any commit that was looked at, back to {}: {}.",
                        oldest.text(),
                        why.trim_end_matches('.')
                    ),
                    None => format!(
                        "{what} fails on every commit that was looked at, back to {}.",
                        oldest.text()
                    ),
                });
                if let Some(before) = before {
                    let nothing = self.of(before).map(|one| one.verdict) == Some(Verdict::Nothing);
                    let so = match nothing {
                        true => "there was nothing to check yet",
                        false => "it could not run",
                    };
                    lines.push(format!(
                        "Before that, on {}, {so}: {}.",
                        before.text(),
                        self.why(before)
                    ));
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
            End::Narrowed { bad, left } => lines.push(format!(
                "One of {left} commits up to {} broke {what}. Too many of them could not be checked to say which.",
                bad.text()
            )),
        }
        if !self.with.is_empty() {
            let with = on_commit::listed(&self.with);
            lines.push(format!(
                "Onto each commit went, as it is in the checkout: {with}."
            ));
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

    /// Why it cannot be checked on `commit`.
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
        let (first, about, or, began) = match &self.end {
            End::Broke {
                first,
                about,
                or,
                began,
            } => (Some(first), Some(about), or.as_slice(), began.as_ref()),
            _ => (None, None, &[][..], None),
        };
        let first = first.zip(about).map(|(commit, about)| {
            let looked = self.of(commit);
            let result = looked.and_then(|one| one.result.as_deref());
            json!({"commit": commit.id, "subject": commit.subject, "author": about.author,
                "at": about.at, "files": about.files, "files_count": about.files_count,
                "patch": self.patch.as_ref().map(|(patch, _)| patch),
                "patch_lines": self.patch.as_ref().map(|(_, lines)| lines),
                "run_id": looked.and_then(|one| one.run_id.as_deref()),
                "failures": result.map(|result| &result.failures)})
        });
        let outcome = match &self.end {
            End::Broke { .. } => "found",
            End::Passes(_) => "passes",
            End::FailsThere(_) => "good_fails",
            End::NeverPassed { .. } => "never_passed",
            End::Unknown(_) => "cannot_be_checked",
            End::Narrowed { .. } => "narrowed",
            End::Unsteady(_) => "unsteady",
        };
        json!({
            "command": self.command,
            "cwd": self.cwd,
            "with": self.with,
            "outcome": outcome,
            "first_failing": first,
            "last_passing": self.last_good().map(named),
            "failed_otherwise_since": began.map(named),
            "could_also_be": or.iter().map(named).collect::<Vec<_>>(),
            "made_sure": self.is_sure(),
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
            "with": {"type": "array", "items": {"type": "string"}, "description": "Files of the checkout that went onto each commit, from the repository's top."},
            "outcome": {"type": "string", "enum": ["found", "passes", "good_fails", "never_passed", "cannot_be_checked", "narrowed", "unsteady"], "description": "passes: it does not fail on the bad commit. good_fails: it fails on the good one. never_passed: no commit was found that it passes on. narrowed: too many commits could not be checked. unsteady: it passed and failed on the same files."},
            "first_failing": or_null(json!({"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "author": {"type": "string"}, "at": {"type": "string"},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Files it changed, the first ones."},
                "files_count": {"type": "integer"},
                "patch": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "What it changed: the first lines of the patch."},
                "patch_lines": {"anyOf": [{"type": "integer"}, {"type": "null"}], "description": "Lines of the whole patch."},
                "run_id": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "Pass to run_output to read how it fails there."},
                "failures": {"anyOf": [{"type": "array", "items": {"type": "object"}}, {"type": "null"}]}}}), "The commit that broke it."),
            "last_passing": or_null(commit.clone(), "The commit before it, or the nearest one that was looked at."),
            "failed_otherwise_since": or_null(commit.clone(), "When it had begun to fail earlier, in another way: the first commit of that."),
            "could_also_be": {"type": "array", "items": commit, "description": "Commits on which it could not run and that may hold what broke it."},
            "made_sure": {"type": "boolean", "description": "It ran once more on the commit that was found and on the one before it, and came out the same."},
            "looked_at": {"type": "array", "items": {"type": "object", "properties": {
                "commit": {"type": "string"}, "subject": {"type": "string"},
                "outcome": {"type": "string", "enum": ["passes", "fails", "fails_otherwise", "nothing_to_check", "could_not_run"], "description": "fails: as it does on the bad commit. fails_otherwise: in another way. nothing_to_check: a test, a script or a folder was not there."},
                "why": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "For the last three: how it fails, what was not there, or why it could not run."},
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
