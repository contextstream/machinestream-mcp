//! Which commit to look at next, and what to make of how the check comes out there.

use std::future::Future;

use crate::check::CheckResult;
use crate::format::seconds_text;
use crate::green::{About, Commit, Repo};

/// Commits whose files are compared with those a check is known to pass on.
const KNOWN_HISTORY: usize = 2000;
/// How far back a commit is looked for that it passes on, before the oldest one is tried.
const FARTHEST: usize = 1024;
/// Runs without an answer, before nothing older is asked: where a check came later, there is
/// none on any older commit.
const MOST_WITHOUT_ANSWER: usize = 4;
/// Commits that could not be checked, before those between such ones are left alone.
const MOST_UNKNOWN: usize = 8;
/// Commits named on which what broke it may be too.
const OTHERS_NAMED: usize = 10;
/// Runs that come out so, before a commit is named by them. More are needed where one came out
/// the other way before.
const RUNS: u32 = 2;
const RUNS_AGAINST_ONE: u32 = 4;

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
    pub fn word(self) -> &'static str {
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
    /// What else is to say of it: how it fails, what is not there, why it could not run, or that
    /// it passed because no test ran.
    pub why: Option<String>,
    pub run_id: Option<String>,
    /// The exit status of that run.
    pub exit: Option<i32>,
    /// `None`: nothing had to run.
    pub result: Option<Box<CheckResult>>,
    /// So many runs on these files came out so, as far as this machine knows.
    pub runs: u32,
    /// Before this search one came out the other way on them.
    pub was_other: bool,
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
            Verdict::Passes if self.why.is_some() => format!("passes  {commit}, {took}: {why}"),
            Verdict::Passes => format!("passes  {commit}, {took}"),
            Verdict::Fails => format!("fails   {commit}, {took}"),
            Verdict::FailsOtherwise => format!("fails   {commit}, {took}, in another way: {why}"),
            Verdict::Nothing => format!("nothing {commit}: {why}"),
            Verdict::Unknown => format!("unknown {commit}: {why}"),
        }
    }

    /// Whether as many runs came out so as it takes to name a commit by them.
    pub fn is_sure(&self) -> bool {
        let needed = match self.was_other {
            true => RUNS_AGAINST_ONE,
            false => RUNS,
        };
        self.runs >= needed
    }
}

/// Commits that could not be checked, and that may hold what broke it.
#[derive(Debug, Clone, Default)]
pub struct Others {
    /// The newest of them.
    pub named: Vec<Commit>,
    pub count: usize,
    /// So many of them were not tried: they lie between others that could not be checked.
    pub untried: usize,
}

/// The commit that broke it.
#[derive(Debug, Clone)]
pub struct Found {
    /// The first commit it fails on as it does now, or one of `or` is.
    pub first: Commit,
    pub about: About,
    /// The last commit before it that it passes on.
    pub passes: Option<Commit>,
    pub or: Others,
    /// It had passed before, and then it failed in another way from this one on.
    pub began: Option<Commit>,
}

/// How a search came out.
#[derive(Debug, Clone)]
pub enum End {
    Broke(Box<Found>),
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
    /// Nobody can say how it comes out on the commit that the search begins with.
    Unknown(Commit),
    /// It passed and it failed on the same files.
    Unsteady(Commit),
}

/// Who says how the check comes out on a commit.
pub trait Judge {
    /// How it comes out on `commit`, as far as that can be told without a run.
    fn known(
        &mut self,
        commit: &Commit,
    ) -> impl Future<Output = Result<Option<Looked>, String>> + Send;
    /// Whether it passed on the files of `tree` when somebody checked them in a checkout.
    fn passed_in_a_checkout(&self, tree: &str) -> bool;
    /// Run it. `Err`: nothing can be checked now, on any commit.
    fn run(&mut self, commit: &Commit) -> impl Future<Output = Result<Looked, String>> + Send;
    /// How it comes out on the commit that the search begins with. When it fails there, what it
    /// says of the failure tells this one from others.
    fn begins_with(&mut self, looked: &Looked);
    /// Run it once more on each of these, whatever is known of them. Fewer answers than commits:
    /// it could not run now.
    fn again(
        &mut self,
        commits: &[Commit],
    ) -> impl Future<Output = Result<Vec<Looked>, String>> + Send;
    /// It fails in more than one way on the same files. So from now on any failure is the one
    /// that is looked for.
    fn takes_any_failure(&mut self);
}

/// What is said while a search goes on.
#[derive(Debug, Clone, Copy)]
pub enum Said<'a> {
    /// A commit was looked at, and so many were left between the two ends. `None` while there
    /// was only one end.
    Looked(&'a Looked, Option<usize>),
    /// What the search does now, and why.
    Goes(&'a str),
}

impl Said<'_> {
    pub fn line(&self) -> String {
        match self {
            Self::Looked(looked, left) => {
                let left = left.map(|left| format!("  [{left} left]"));
                format!("{}{}", looked.line(), left.unwrap_or_default())
            }
            Self::Goes(why) => why.to_string(),
        }
    }
}

pub type Hears<'a> = &'a (dyn Fn(Said<'_>) + Send + Sync);

pub struct Search<'a, J> {
    repo: &'a Repo,
    pub judge: J,
    /// In the order they were looked at.
    pub looked: Vec<Looked>,
    /// The runs that only made sure.
    pub again: Vec<Looked>,
    /// It fails in more than one way on the same files, so any failure counts.
    pub any_failure: bool,
    /// A commit named as good that did not lead here, and the one where the two ways parted.
    pub parted: Option<(Commit, Commit)>,
    /// It could not run on the commit that was named as good, so that is taken on trust.
    is_trusted: bool,
    hears: Hears<'a>,
}

/// What a look at both sides of the place that was found gave.
enum Sure {
    Stands,
    Unsteady(Commit),
    FailsInTwoWays,
}

enum Next {
    /// This one, and so many are left.
    Look(String, usize),
    /// There is no more to ask. What broke it may be in these as well.
    Nobody(Others),
}

impl<'a, J: Judge + Send> Search<'a, J> {
    pub fn new(repo: &'a Repo, judge: J, hears: Hears<'a>) -> Self {
        Self {
            repo,
            judge,
            looked: Vec::new(),
            again: Vec::new(),
            any_failure: false,
            parted: None,
            is_trusted: false,
            hears,
        }
    }

    /// The same files come out the same.
    fn seen(&self, commit: &Commit) -> Option<&Looked> {
        let same = |one: &&Looked| one.commit.tree == commit.tree;
        self.looked.iter().find(same)
    }

    fn verdict_of(&self, commit: &Commit) -> Option<Verdict> {
        self.seen(commit).map(|one| one.verdict)
    }

    async fn look(&mut self, commit: &Commit, left: Option<usize>) -> Result<Verdict, String> {
        if let Some(verdict) = self.verdict_of(commit) {
            return Ok(verdict);
        }
        let looked = match self.judge.known(commit).await? {
            Some(known) => known,
            None => self.judge.run(commit).await?,
        };
        (self.hears)(Said::Looked(&looked, left));
        let verdict = looked.verdict;
        self.looked.push(looked);
        Ok(verdict)
    }

    /// Look at the commit that the search begins with.
    pub async fn begin(&mut self, bad: &str) -> Result<(Commit, Verdict), String> {
        let bad = self.repo.commit(bad).await?;
        let verdict = self.look(&bad, None).await?;
        self.judge.begins_with(&self.looked[0]);
        Ok((bad, verdict))
    }

    /// The search from `bad` on, which [`Search::begin`] gave.
    pub async fn run(&mut self, good: Option<&str>, bad: Commit) -> Result<End, String> {
        match self.look(&bad, None).await? {
            Verdict::Passes => return Ok(End::Passes(bad)),
            Verdict::Fails => {}
            _ => return Ok(End::Unknown(bad)),
        }
        loop {
            let end = self.looks_for(good, bad.clone()).await?;
            match self.makes_sure(&end).await? {
                Sure::Unsteady(commit) => return Ok(End::Unsteady(commit)),
                Sure::FailsInTwoWays if !self.any_failure => {
                    self.any_failure = true;
                    self.judge.takes_any_failure();
                    for one in &mut self.looked {
                        if one.verdict == Verdict::FailsOtherwise {
                            (one.verdict, one.why) = (Verdict::Fails, None);
                        }
                    }
                    (self.hears)(Said::Goes(
                        "It fails in more than one way on the same files. So any failure counts.",
                    ));
                }
                _ => return Ok(end),
            }
        }
    }

    async fn looks_for(&mut self, good: Option<&str>, mut bad: Commit) -> Result<End, String> {
        let mut from = None;
        if let Some(name) = good {
            match self.given(name, &bad).await? {
                Ok(commit) => from = Some(commit),
                Err(fails) => return Ok(End::FailsThere(fails)),
            }
        }
        loop {
            let from = match from.take() {
                Some(commit) => commit,
                None => match self.one_without_it(&mut bad).await? {
                    Some(commit) => commit,
                    None => return Ok(self.never_passed(bad, None).await),
                },
            };
            let is_it = |verdict| verdict == Verdict::Fails;
            let (first, or) = self.between(from, bad, &is_it).await?;
            match self.parent_that_fails(&first, &or).await? {
                Some(parent) => bad = parent,
                None => return self.told_of(first, or).await,
            }
        }
    }

    /// A parent of `first` on which it fails too. Where the history has branches, one that was
    /// not looked at counts as good because a later commit on another way is.
    async fn parent_that_fails(
        &mut self,
        first: &Commit,
        or: &Others,
    ) -> Result<Option<Commit>, String> {
        for id in &first.parents {
            let is_open = or.count > or.named.len() || or.named.iter().any(|one| one.id == *id);
            // A clone without its whole history may not have it.
            let Ok(parent) = self.repo.commit(id).await else {
                continue;
            };
            if self.seen(&parent).is_none() && is_open {
                continue;
            }
            if self.look(&parent, None).await? == Verdict::Fails {
                return Ok(Some(parent));
            }
        }
        Ok(None)
    }

    /// The commit to go from when `name` is the good one. `Err`: it fails there too.
    async fn given(&mut self, name: &str, bad: &Commit) -> Result<Result<Commit, Commit>, String> {
        let named = self.repo.commit(name).await?;
        if named.id == bad.id {
            let same = named.text();
            return Err(format!("{same} is the good commit and the bad one"));
        }
        let good = if self.repo.leads_to(&named.id, &bad.id).await {
            named
        } else {
            // As with a release branch: the two have a commit in common, and it goes from there.
            let base = self.repo.where_they_part(&named.id, &bad.id).await;
            let base = base.filter(|base| *base != bad.id).ok_or_else(|| {
                let (named, bad) = (named.text(), bad.text());
                format!("{named} is not in the history of {bad}")
            })?;
            let base = self.repo.commit(&base).await?;
            if self.parted.is_none() {
                let (named, base) = (named.text(), base.text());
                (self.hears)(Said::Goes(&format!("{named} did not lead here. So the search goes from where the two ways parted: {base}")));
            }
            self.parted = Some((named, base.clone()));
            base
        };
        let after = std::slice::from_ref(&good.id);
        if let Some(newer) = self.newest_that_passed(bad, after).await? {
            return Ok(Ok(newer));
        }
        let verdict = self.look(&good, None).await?;
        self.is_trusted = verdict == Verdict::Unknown;
        Ok(match verdict {
            Verdict::Fails => Err(good),
            _ => Ok(good),
        })
    }

    /// The newest commit before `bad`, and in the history of none of the `good` ones, that it
    /// passed on when somebody checked its files in a checkout.
    ///
    /// What a search found out is not taken into account here. It answers where the same commit is
    /// asked for once more, and by that a search that is made again takes the same way.
    async fn newest_that_passed(
        &mut self,
        bad: &Commit,
        good: &[String],
    ) -> Result<Option<Commit>, String> {
        for (id, tree) in self.repo.trees_in(&bad.id, good, KNOWN_HISTORY).await? {
            if tree != bad.tree && self.judge.passed_in_a_checkout(&tree) {
                let commit = self.repo.commit(&id).await?;
                let passes = self.look(&commit, None).await? == Verdict::Passes;
                return Ok(passes.then_some(commit));
            }
        }
        Ok(None)
    }

    async fn never_passed(&self, oldest: Commit, before: Option<Commit>) -> End {
        let is_shallow = self.repo.is_shallow().await;
        End::NeverPassed {
            oldest,
            before,
            is_shallow,
        }
    }

    /// The newest commit with this verdict in the history of `commit`.
    async fn newest(&self, verdict: Verdict, commit: &Commit) -> Option<&Looked> {
        let mut newest: Option<&Looked> = None;
        for one in self.looked.iter().filter(|one| one.verdict == verdict) {
            let is_newer = match newest {
                Some(newest) => self.repo.leads_to(&newest.commit.id, &one.commit.id).await,
                None => true,
            };
            if is_newer && self.repo.leads_to(&one.commit.id, &commit.id).await {
                newest = Some(one);
            }
        }
        newest
    }

    /// What to say of `first`, by what is known of the commits before it.
    async fn told_of(&mut self, mut first: Commit, mut or: Others) -> Result<End, String> {
        let commit_of = |looked: Option<&Looked>| looked.map(|one| one.commit.clone());
        let other = commit_of(self.newest(Verdict::FailsOtherwise, &first).await);
        let mut passes = commit_of(self.newest(Verdict::Passes, &first).await);
        if passes.is_none() && other.is_none() && !self.is_trusted {
            // It fails since there is something to check, which is no proof against that commit.
            let is_parent = |one: &&Looked| first.parents.contains(&one.commit.id);
            let before = commit_of(self.looked.iter().find(is_parent));
            let before = before.or_else(|| or.named.first().cloned());
            return Ok(self.never_passed(first, before).await);
        }
        let mut began = None;
        if let Some((other, passes_on)) = other.zip(passes.clone()) {
            // It had failed already, in another way. Since when?
            if self.repo.leads_to(&passes_on.id, &other.id).await {
                let fails = |verdict| matches!(verdict, Verdict::Fails | Verdict::FailsOtherwise);
                let (since, others) = self.between(passes_on, other, &fails).await?;
                match self.verdict_of(&since) {
                    // Something else hid it for a while.
                    Some(Verdict::Fails) => (first, or) = (since, others),
                    _ => began = Some(since),
                }
                passes = commit_of(self.newest(Verdict::Passes, &first).await);
            }
        }
        let about = self.repo.about(&first).await?;
        Ok(End::Broke(Box::new(Found {
            first,
            about,
            passes,
            or,
            began,
        })))
    }

    /// A commit before `bad` that does not have its failure. The oldest one on the way that has
    /// it becomes `bad`. When there is none, the first one on which it could not run.
    async fn one_without_it(&mut self, bad: &mut Commit) -> Result<Option<Commit>, String> {
        if let Some(commit) = self.newest_that_passed(bad, &[]).await? {
            return Ok(Some(commit));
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
        // The nearest ones on which it does not fail so, one of them because it fails otherwise.
        let mut without_it = None;
        let mut otherwise = None;
        let mut unknown = None;
        let mut no_answer = 0;
        for at in places {
            let commit = self.repo.commit(&line[at]).await?;
            let count = self.looked.len();
            match self.look(&commit, None).await? {
                // One nearer that fails in another way is as good an end, and leaves less.
                Verdict::Passes => return Ok(Some(otherwise.unwrap_or(commit))),
                Verdict::Fails => {
                    *bad = commit;
                    (without_it, otherwise, unknown, no_answer) = (None, None, None, 0);
                    continue;
                }
                // Something had broken it before, so there is more to ask.
                Verdict::FailsOtherwise => {
                    otherwise.get_or_insert_with(|| commit.clone());
                    without_it.get_or_insert(commit);
                    continue;
                }
                Verdict::Unknown => drop(unknown.get_or_insert(commit)),
                Verdict::Nothing => drop(without_it.get_or_insert(commit)),
            }
            // What is known without a run costs nothing.
            let ran = |one: &Looked| one.result.is_some();
            no_answer += usize::from(self.looked[count..].iter().any(ran));
            if no_answer > MOST_WITHOUT_ANSWER {
                break;
            }
        }
        // Where it could not run on all that are older, it may have passed for a while.
        Ok(without_it.or(unknown))
    }

    /// The first commit after `good` and up to `bad` for which `is_it` holds, and those that may
    /// have been the first and could not be checked.
    async fn between(
        &mut self,
        good: Commit,
        mut bad: Commit,
        is_it: &(dyn Fn(Verdict) -> bool + Send + Sync),
    ) -> Result<(Commit, Others), String> {
        let mut good = vec![good.id];
        let (mut nothing, mut unknown) = (Vec::new(), Vec::new());
        loop {
            // Before there was something to check it did not fail. But when it passed already,
            // one with nothing to check may hold what broke it, and nobody can see it there.
            let passed = |one: &Looked| one.verdict == Verdict::Passes;
            let (without_it, skipped) = match self.is_trusted || self.looked.iter().any(passed) {
                true => (good.clone(), [&unknown[..], &nothing[..]].concat()),
                false => ([&good[..], &nothing[..]].concat(), unknown.clone()),
            };
            let (id, left) = match self.next(&without_it, &bad, &skipped).await? {
                Next::Look(id, left) => (id, left),
                Next::Nobody(others) => return Ok((bad, others)),
            };
            let commit = self.repo.commit(&id).await?;
            match self.look(&commit, Some(left)).await? {
                verdict if is_it(verdict) => bad = commit,
                Verdict::Nothing => nothing.push(id),
                Verdict::Unknown => unknown.push(id),
                _ => good.push(id),
            }
        }
    }

    /// The commit to look at next: the one that cuts best in two what is left. Where some of it
    /// could not be checked, those beside them are likely to be the same. So it is the middle of
    /// the longest way from them to one of the ends, and those between them come last.
    async fn next(
        &self,
        good: &[String],
        bad: &Commit,
        skipped: &[String],
    ) -> Result<Next, String> {
        let left = self.repo.halves(&bad.id, good).await?;
        let is_open = |id: &&String| **id != bad.id && !skipped.contains(id);
        let open = left.iter().filter(is_open).count();
        let skipped: Vec<String> = left
            .iter()
            .filter(|id| skipped.contains(id))
            .cloned()
            .collect();
        let best = left.iter().find(is_open);
        if let (Some(best), true) = (best, skipped.is_empty()) {
            return Ok(Next::Look(best.clone(), open));
        }
        let mut longest = Vec::new();
        if open > 0 {
            let beyond = [good, &skipped[..]].concat();
            longest = self.repo.halves(&bad.id, &beyond).await?;
            longest.retain(|id| *id != bad.id);
            for one in &skipped {
                let mut older = self.repo.halves(one, good).await?;
                older.retain(|id| id != one);
                let is_oldest = !older.iter().any(|id| skipped.contains(id));
                if is_oldest && older.len() > longest.len() {
                    longest = older;
                }
            }
        }
        let next = longest.first();
        let next = next.or(best.filter(|_| skipped.len() < MOST_UNKNOWN));
        if let Some(next) = next {
            return Ok(Next::Look(next.clone(), open));
        }
        let mut named = Vec::new();
        let newest = self.repo.trees_in(&bad.id, good, KNOWN_HISTORY).await?;
        for (id, _) in newest.iter().filter(|(id, _)| *id != bad.id) {
            if named.len() == OTHERS_NAMED {
                break;
            }
            named.push(self.repo.commit(id).await?);
        }
        Ok(Next::Nobody(Others {
            named,
            count: open + skipped.len(),
            untried: open,
        }))
    }

    /// Run it once more on the commit that was found and on the one before it, unless it came
    /// out so there more than once already. A check that comes out in two ways on the same files
    /// says nothing of a commit.
    async fn makes_sure(&mut self, end: &End) -> Result<Sure, String> {
        let End::Broke(found) = end else {
            return Ok(Sure::Stands);
        };
        let sides: Vec<Commit> = sides_of(found, &self.looked)
            .iter()
            .map(|one| one.commit.clone())
            .collect();
        loop {
            let is_open = |commit: &&Commit| self.seen(commit).is_some_and(|one| !one.is_sure());
            let more: Vec<Commit> = sides.iter().filter(is_open).cloned().collect();
            let how = match more.as_slice() {
                [] => return Ok(Sure::Stands),
                [one] => format!("Once more on {}, to make sure.", one.short()),
                _ => "Once more on both sides of it, to make sure.".to_string(),
            };
            (self.hears)(Said::Goes(&how));
            let again = self.judge.again(&more).await?;
            let mut could_run = again.len() == more.len();
            let mut sure = Sure::Stands;
            for one in &again {
                let same = |before: &&mut Looked| before.commit.tree == one.commit.tree;
                let before = self.looked.iter_mut().find(same);
                let Some(before) = before.filter(|_| one.verdict != Verdict::Unknown) else {
                    could_run = false;
                    continue;
                };
                let passes = |verdict| verdict == Verdict::Passes;
                if passes(before.verdict) != passes(one.verdict) {
                    sure = Sure::Unsteady(one.commit.clone());
                    break;
                }
                before.runs += 1;
                if before.verdict != one.verdict {
                    sure = Sure::FailsInTwoWays;
                }
            }
            self.again.extend(again);
            if !could_run || !matches!(sure, Sure::Stands) {
                return Ok(sure);
            }
        }
    }
}

/// The parent of `first` that was looked at: one that it passes on, or else one of the others.
pub fn just_before<'a>(first: &Commit, looked: &'a [Looked]) -> Option<&'a Looked> {
    let is_parent = |one: &&Looked| first.parents.contains(&one.commit.id);
    let mut parents = looked.iter().filter(is_parent);
    let passes = parents.clone().find(|one| one.verdict == Verdict::Passes);
    passes.or_else(|| parents.find(|one| one.verdict != Verdict::Unknown))
}

/// The runs that a commit is named by: on that one, and on the one before it. When it did not run
/// there, on the last one that it passes on.
pub fn sides_of<'a>(found: &Found, looked: &'a [Looked]) -> Vec<&'a Looked> {
    let on = |commit: &Commit| looked.iter().find(|one| one.commit.tree == commit.tree);
    let ran = |one: &&Looked| matches!(one.verdict, Verdict::Passes | Verdict::FailsOtherwise);
    let before = just_before(&found.first, looked).filter(ran);
    let before = before.or_else(|| found.passes.as_ref().and_then(on));
    on(&found.first).into_iter().chain(before).collect()
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
