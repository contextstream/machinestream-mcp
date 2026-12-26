//! Which states are kept, how commands came out on them, and which state is meant.

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::git::{Head, Repo};

/// The newest states kept for a checkout.
pub const KEEP_STATES: usize = 20;
/// Of the states a restore replaced, the newest ones are kept.
const KEEP_LEFT: usize = 5;
/// For this many commands, the newest state each passed on is kept, however old.
const KEEP_COMMANDS: usize = 20;
/// Results remembered beyond those on the kept states.
const KEEP_SEEN: usize = 200;
/// Results of checks on commits that were not checked out.
const KEEP_ON_COMMITS: usize = 400;
/// A state nothing was done with for this long goes.
pub const KEEP_DAYS: i64 = 30;
/// A command that failed counts as failing for this long, unless it passes again.
pub const FAILING_HOURS: i64 = 24;
/// Characters of a state's id that are shown.
const SHORT_ID: usize = 10;
/// The fewest characters of an id that name a state.
const LEAST_ID: usize = 4;

/// A state of the checkout whose files are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The git tree id of the files: the one the check was sent with.
    pub tree: String,
    /// Where the checkout stood when a check last passed on them.
    #[serde(flatten)]
    pub head: Head,
    /// They were the commit's own, with nothing changed on top.
    #[serde(default)]
    pub clean: bool,
    /// RFC 3339.
    pub kept_at: String,
    /// When a restore replaced these files: what an undo goes back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at: Option<String>,
    /// Paths git ignored then, where that restore put a file and none had been. Of any other
    /// ignored path nobody knows whether something was there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<String>,
    /// Paths that looked different right after that restore although it had not touched them.
    /// What is kept of them here is not what was there, so an undo leaves them alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsure: Vec<String>,
}

impl State {
    /// When its files were last known to be there.
    fn newest(&self) -> &str {
        let left = self.left_at.as_deref().unwrap_or_default();
        left.max(&self.kept_at)
    }

    /// The short id people and agents use.
    pub fn id(&self) -> &str {
        short(&self.tree)
    }
}

pub fn short(tree: &str) -> &str {
    tree.get(..SHORT_ID).unwrap_or(tree)
}

/// How one command came out on one state of the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub tree: String,
    pub command: String,
    /// The folder it ran in, from the repository's root.
    #[serde(default)]
    pub cwd: String,
    pub passed: bool,
    pub exit: i32,
    /// RFC 3339.
    pub at: String,
    pub run_id: String,
    #[serde(flatten)]
    pub head: Head,
    #[serde(default)]
    pub clean: bool,
    /// What was sent with it beside the files of `tree`. `None`: an older version did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<Beside>,
    /// So many runs came out so on these files. An answer from the cache is none of its own, so
    /// this is 0 when the run it came from is remembered elsewhere, or nowhere.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub runs: u32,
    /// The time limit it was given, in seconds. `None` also for an answer from the cache: the
    /// run it came from had another one, or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

fn one() -> u32 {
    1
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde asks for it
fn is_one(runs: &u32) -> bool {
    *runs == 1
}

/// Files that git ignores and that a check had all the same. They are in no commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beside {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The files and folders that the project's config names, and that these belong to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
}

impl Beside {
    /// `files`, by those of the paths in the config that lead to one of them.
    pub fn new(files: Vec<String>, config: &[String]) -> Self {
        let leads_to = |path: &str, file: &str| {
            let rest = file.strip_prefix(path);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let has_one = |path: &&String| files.iter().any(|file| leads_to(path, file));
        let named = config.iter().filter(has_one).cloned().collect();
        Self { files, named }
    }
}

impl Seen {
    /// The folder and the command: what makes two results comparable.
    pub fn what(&self) -> (&str, &str) {
        what_of(&self.cwd, &self.command)
    }

    /// Whether this is what a run with the time limit `limit` would say. One that was stopped by
    /// its limit might have passed, and one that passed without a limit might be stopped by it.
    pub fn holds_with(&self, limit: Option<u64>) -> bool {
        let is_within = |own: u64| self.passed && limit.is_none_or(|limit| limit >= own);
        self.limit == limit || self.limit.is_some_and(is_within)
    }

    /// Put this in the place of older results of the same kind on the same files. One that came
    /// out the other way stays: together they say that the check is unsteady.
    fn put_into(mut self, all: &mut Vec<Seen>, is_new_run: bool) {
        let mut runs = 0;
        all.retain(|old| {
            let is_same = old.tree == self.tree && old.what() == self.what();
            let is_same = is_same && old.passed == self.passed && old.limit == self.limit;
            if is_same {
                runs = runs.max(old.runs);
            }
            !is_same
        });
        self.runs = runs + u32::from(is_new_run);
        all.push(self);
    }
}

/// What is checked, and where. How the output is shown (`2>&1 | tail -20`) has no part in it.
pub fn what_of<'a>(cwd: &'a str, command: &'a str) -> (&'a str, &'a str) {
    (cwd, without_tail(command))
}

/// A command without how its output is shown.
pub fn without_tail(command: &str) -> &str {
    let command = command.trim();
    let shown = match command.rsplit_once('|') {
        Some((before, last)) if !before.ends_with('|') && is_plain_tail(last) => before.trim_end(),
        _ => command,
    };
    shown.strip_suffix("2>&1").map_or(shown, str::trim_end)
}

/// Whether `text` is a `tail` that says at most how many lines it shows.
fn is_plain_tail(text: &str) -> bool {
    let mut words = text.split_whitespace();
    words.next() == Some("tail")
        && words.all(|word| {
            let number = ["--lines=", "-n", "-"]
                .iter()
                .find_map(|option| word.strip_prefix(option))
                .unwrap_or(word);
            word == "--lines" || number.chars().all(|c| c.is_ascii_digit())
        })
}

/// A command that fails now, and how it did on the state that was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failing {
    pub command: String,
    pub cwd: String,
    /// RFC 3339.
    pub at: String,
    /// It passed on the chosen state. False: it was not run there.
    pub passed_then: bool,
}

/// A kept state with the results on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub state: State,
    pub passed: Vec<Seen>,
    pub failed: Vec<Seen>,
    pub failing: Vec<Failing>,
}

impl Choice {
    /// When a check last passed on it; when none did, when a restore replaced it.
    pub fn at(&self) -> &str {
        self.passed
            .first()
            .map(|seen| seen.at.as_str())
            .or(self.state.left_at.as_deref())
            .unwrap_or(&self.state.kept_at)
    }

    /// How many of the commands that fail now passed on it.
    fn mends(&self) -> usize {
        self.failing
            .iter()
            .filter(|failing| failing.passed_then)
            .count()
    }
}

/// Which state is meant. Neither: the last one that passed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ask {
    /// A state's id, or the start of it.
    pub state: Option<String>,
    /// The last state this command passed on.
    pub command: Option<String>,
}

/// The work that is checked out now, to tell which states and results belong to it.
pub struct Line {
    pub head: Head,
    /// The commits in its history, when any state needs them.
    history: HashSet<String>,
}

impl Line {
    pub async fn of(repo: &Repo, head: Head, index: &Index) -> Self {
        let elsewhere = |then: &Head| {
            then.branch.is_none() || then.branch != head.branch || then.made != head.made
        };
        let asked = index.states.iter().any(|state| elsewhere(&state.head))
            || index.seen.iter().any(|seen| elsewhere(&seen.head));
        let history = if asked && head.commit.is_some() {
            repo.history().await
        } else {
            HashSet::new()
        };
        Self { head, history }
    }

    /// Whether what was seen at `then` belongs to this work: it is the same branch, or
    /// another name for the same commit. A commit in the history belongs to it too, with the
    /// changes on top of it only when there is no branch to go by: another branch's
    /// uncommitted work is not this one's.
    ///
    /// Of a checkout that was here before this one, only what was committed belongs to it: the
    /// rest went when that one was removed. `at` is when it was seen.
    pub fn holds(&self, then: &Head, clean: bool, at: &str) -> bool {
        let is_this_commit = then.commit.is_some() && then.commit == self.head.commit;
        let is_known =
            || (then.commit.as_ref()).is_some_and(|commit| self.history.contains(commit));
        if !self.is_here(then, at) {
            return clean && (is_this_commit || is_known());
        }
        let both_named = then.branch.is_some() && self.head.branch.is_some();
        (both_named && then.branch == self.head.branch)
            || is_this_commit
            || ((clean || !both_named) && is_known())
    }

    /// Whether what was seen at `then` was seen in this very checkout, as far as anybody knows.
    /// Older versions did not note when theirs was made, but this one's is known.
    fn is_here(&self, then: &Head, at: &str) -> bool {
        match (&then.made, &self.head.made) {
            (Some(then), Some(now)) => then == now,
            (None, Some(now)) => at >= now.as_str(),
            (_, None) => true,
        }
    }

    pub fn state(&self, state: &State) -> bool {
        self.holds(&state.head, state.clean, state.newest())
    }
}

/// Everything known about a checkout, without the files themselves.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    /// The checkout this is about.
    pub root: String,
    pub states: Vec<State>,
    /// Oldest first.
    pub seen: Vec<Seen>,
    /// How commands came out on a commit as it is, and not on the files of the checkout. They
    /// say nothing of what fails in it now. Oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_commits: Vec<Seen>,
}

impl Index {
    pub fn state(&self, tree: &str) -> Option<&State> {
        self.states.iter().find(|state| state.tree == tree)
    }

    fn state_mut(&mut self, tree: &str) -> Option<&mut State> {
        self.states.iter_mut().find(|state| state.tree == tree)
    }

    /// Remember a result. `is_new_run`: it was not answered from the cache.
    pub fn add_result(&mut self, seen: Seen, is_new_run: bool) {
        seen.put_into(&mut self.seen, is_new_run);
    }

    /// Remember a result on a commit that was asked for.
    pub fn add_result_on_a_commit(&mut self, seen: Seen, is_new_run: bool) {
        seen.put_into(&mut self.on_commits, is_new_run);
        let extra = self.on_commits.len().saturating_sub(KEEP_ON_COMMITS);
        self.on_commits.drain(..extra);
    }

    /// Every result, wherever it was reached.
    pub fn results(&self) -> impl Iterator<Item = &Seen> {
        self.seen.iter().chain(&self.on_commits)
    }

    /// Remember that a check passed on `tree` at `head`. Whether the state is new.
    pub fn add_pass(&mut self, tree: &str, head: &Head, clean: bool, at: &str) -> bool {
        if let Some(state) = self.state_mut(tree) {
            state.head = head.clone();
            state.clean = clean;
            return false;
        }
        self.states.push(State {
            tree: tree.to_string(),
            head: head.clone(),
            clean,
            kept_at: at.to_string(),
            left_at: None,
            absent: Vec::new(),
            unsure: Vec::new(),
        });
        true
    }

    /// Remember that a restore replaces the files of `tree` at `at`, and which ignored paths
    /// had no file. Gives back the state as it was, for [`Index::unmark_left`].
    pub fn mark_left(
        &mut self,
        tree: &str,
        head: &Head,
        clean: bool,
        at: &str,
        absent: Vec<String>,
    ) -> Option<State> {
        let before = self.state(tree).cloned();
        if before.is_none() {
            self.states.push(State {
                tree: tree.to_string(),
                head: head.clone(),
                clean,
                kept_at: at.to_string(),
                left_at: None,
                absent: Vec::new(),
                unsure: Vec::new(),
            });
        }
        if let Some(state) = self.state_mut(tree) {
            state.left_at = Some(at.to_string());
            state.absent = absent;
            state.unsure = Vec::new();
        }
        before
    }

    /// Once a restore has replaced the files of `tree`: the paths nobody is sure of.
    pub fn mark_unsure(&mut self, tree: &str, paths: Vec<String>) {
        if let Some(state) = self.state_mut(tree) {
            state.unsure = paths;
        }
    }

    /// The restore did not happen: put the state back as it was.
    pub fn unmark_left(&mut self, tree: &str, before: Option<State>) {
        self.states.retain(|state| state.tree != tree);
        self.states.extend(before);
    }

    /// The files the last restore replaced here, unless they are what is there `now`.
    pub fn to_undo(&self, now: &str, line: &Line) -> Option<&State> {
        self.states
            .iter()
            .filter(|state| state.left_at.is_some() && state.tree != now)
            .filter(|state| line.is_here(&state.head, state.newest()))
            .max_by(|a, b| a.left_at.cmp(&b.left_at))
    }

    /// The newest result of each command on `tree`, newest first.
    pub fn results_on(&self, tree: &str) -> Vec<&Seen> {
        let mut known = HashSet::new();
        self.seen
            .iter()
            .rev()
            .filter(|seen| seen.tree == tree)
            .filter(|seen| known.insert(seen.what()))
            .collect()
    }

    /// When the command `what` last passed on a kept state of this work, and that state.
    pub fn last_pass(&self, line: &Line, what: impl Fn(&Seen) -> bool) -> Option<(&Seen, &State)> {
        self.seen
            .iter()
            .rev()
            .filter(|seen| seen.passed && what(seen))
            .find_map(|seen| {
                let state = self.state(&seen.tree).filter(|state| line.state(state))?;
                Some((seen, state))
            })
    }

    /// The commands that passed on a kept state of this work.
    fn able_to_pass(&self, line: &Line) -> HashSet<(&str, &str)> {
        self.states
            .iter()
            .filter(|state| line.state(state))
            .flat_map(|state| self.results_on(&state.tree))
            .filter(|seen| seen.passed)
            .map(Seen::what)
            .collect()
    }

    /// The commands that fail now and are known to pass: their newest result is a failure,
    /// not older than a day.
    pub fn failing_now(&self, line: &Line, clock: DateTime<Utc>) -> Vec<&Seen> {
        let able = self.able_to_pass(line);
        let since = stamp(clock - chrono::Duration::hours(FAILING_HOURS));
        let mut known = HashSet::new();
        self.seen
            .iter()
            .rev()
            .filter(|seen| line.holds(&seen.head, seen.clean, &seen.at))
            .filter(|seen| known.insert(seen.what()))
            .filter(|seen| !seen.passed && seen.at >= since && able.contains(&seen.what()))
            .collect()
    }

    pub fn choice(&self, state: &State, failing: &[&Seen]) -> Choice {
        let (passed, failed): (Vec<&Seen>, Vec<&Seen>) = self
            .results_on(&state.tree)
            .into_iter()
            .partition(|seen| seen.passed);
        Choice {
            state: state.clone(),
            failing: failing
                .iter()
                .map(|now| Failing {
                    command: now.command.clone(),
                    cwd: now.cwd.clone(),
                    at: now.at.clone(),
                    passed_then: passed.iter().any(|then| then.what() == now.what()),
                })
                .collect(),
            passed: passed.into_iter().cloned().collect(),
            failed: failed.into_iter().cloned().collect(),
        }
    }

    /// The states of this work that passed, the newest pass first. A state on which a command
    /// failed that is known to pass is not one of them.
    fn green(&self, line: &Line, failing: &[&Seen]) -> Vec<Choice> {
        let able = self.able_to_pass(line);
        let mut green: Vec<Choice> = self
            .states
            .iter()
            .filter(|state| line.state(state))
            .map(|state| self.choice(state, failing))
            .filter(|choice| {
                !choice.passed.is_empty()
                    && !choice.failed.iter().any(|seen| able.contains(&seen.what()))
            })
            .collect();
        green.sort_by(|a, b| b.at().cmp(a.at()));
        green
    }

    /// The state that is meant, and the other ones that passed. `now` is the tree of the
    /// files as they are.
    ///
    /// Without a name it is the newest that passed. When commands fail now that are known to
    /// pass, it is the newest of those on which the most of them passed: a state only a
    /// formatter passed on is no way back from a failing test.
    pub fn choose(
        &self,
        line: &Line,
        now: &str,
        ask: &Ask,
        clock: DateTime<Utc>,
    ) -> Result<(Option<Choice>, Vec<Choice>), String> {
        let failing = self.failing_now(line, clock);
        let mut green = self.green(line, &failing);
        let chosen = if let Some(id) = &ask.state {
            Some(self.choice(self.named(id)?, &failing))
        } else if let Some(command) = &ask.command {
            let command = command.trim();
            let (_, state) = self
                .last_pass(line, |seen| seen.what().1 == what_of("", command).1)
                .ok_or_else(|| {
                    format!(
                        "no kept state of this branch passed `{}`",
                        crate::status::one_line(command, 120)
                    )
                })?;
            Some(self.choice(state, &failing))
        } else {
            // The files as they are are the answer only when all that fails passed on them.
            let fits =
                |choice: &&Choice| choice.state.tree != now || choice.mends() == failing.len();
            let best = green.iter().filter(fits).map(Choice::mends).max();
            green
                .iter()
                .filter(fits)
                .find(|choice| Some(choice.mends()) == best)
                .cloned()
        };
        green.retain(|choice| {
            choice.state.tree != now
                && chosen
                    .as_ref()
                    .is_none_or(|chosen| chosen.state.tree != choice.state.tree)
        });
        Ok((chosen, green))
    }

    /// The kept state whose id is `id`, or starts with it.
    fn named(&self, id: &str) -> Result<&State, String> {
        let id = id.trim().to_ascii_lowercase();
        let shown = crate::status::one_line(&id, 64);
        let is_id = id.len() >= LEAST_ID && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        let mut found = self
            .states
            .iter()
            .filter(|state| is_id && state.tree.starts_with(&id));
        match (found.next(), found.next()) {
            (Some(state), None) => Ok(state),
            (None, _) => Err(format!("no state {shown} is kept for this checkout")),
            _ => Err(format!("more than one kept state starts with {shown}")),
        }
    }

    /// The trees worth keeping, whatever their size, the most needed first: what an undo goes
    /// back to, the last pass of each command, and then the newest.
    pub fn worth_keeping(&self, clock: DateTime<Utc>) -> Vec<String> {
        let oldest = stamp(clock - chrono::Duration::days(KEEP_DAYS));
        let mut states: Vec<(&str, &State)> = self
            .states
            .iter()
            .map(|state| {
                let used = [Some(state.kept_at.as_str()), state.left_at.as_deref()]
                    .into_iter()
                    .chain(self.results_on(&state.tree).first().map(|s| Some(&*s.at)))
                    .flatten()
                    .max()
                    .unwrap_or_default();
                (used, state)
            })
            .filter(|(used, _)| *used >= oldest.as_str())
            .collect();
        states.sort_by(|a, b| b.0.cmp(a.0));
        let known: HashSet<&str> = states.iter().map(|(_, state)| &*state.tree).collect();

        let mut left: Vec<&State> = states
            .iter()
            .map(|(_, state)| *state)
            .filter(|state| state.left_at.is_some())
            .collect();
        left.sort_by(|a, b| b.left_at.cmp(&a.left_at));
        let left = left.into_iter().take(KEEP_LEFT).map(|state| &*state.tree);

        let mut commands = HashSet::new();
        let passes = self
            .seen
            .iter()
            .rev()
            .filter(|seen| seen.passed && known.contains(&*seen.tree))
            .filter(|seen| commands.insert(seen.what()))
            .take(KEEP_COMMANDS)
            .map(|seen| &*seen.tree);

        let mut wanted: Vec<&str> = left.collect();
        // The other replaced states come after the passes.
        let others = wanted.split_off(wanted.len().min(1));
        wanted.extend(passes);
        wanted.extend(others);
        wanted.extend(
            states
                .iter()
                .take(KEEP_STATES)
                .map(|(_, state)| &*state.tree),
        );
        let mut listed = HashSet::new();
        wanted
            .into_iter()
            .filter(|tree| listed.insert(*tree))
            .map(str::to_string)
            .collect()
    }

    /// Whether so many results have come together that the old ones should go.
    pub fn is_long(&self) -> bool {
        self.seen.len() > 4 * KEEP_SEEN
    }

    /// Forget the states that are not in `kept`, and the oldest results on them.
    pub fn keep_only(&mut self, kept: &HashSet<String>) {
        self.states.retain(|state| kept.contains(&state.tree));
        let extra = self
            .seen
            .iter()
            .filter(|seen| !kept.contains(&seen.tree))
            .count();
        let mut skip = extra.saturating_sub(KEEP_SEEN);
        self.seen.retain(|seen| {
            if kept.contains(&seen.tree) {
                return true;
            }
            let stays = skip == 0;
            skip = skip.saturating_sub(1);
            stays
        });
    }
}

/// A time as the records keep it. Two of them compare as text.
pub fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
