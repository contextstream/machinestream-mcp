//! Last Green: go back to the last state of a checkout that passed its checks.
//!
//! When a check passes, the files it ran on are kept: the commit they stood on, and the
//! content of every file that was changed or new on top of it. That comes from the snapshot
//! the check itself was given, so what is kept is exactly what passed, uncommitted work
//! included. A check that fails later can then say what changed since it last passed, and
//! the files can be put back.
//!
//! What this never does:
//!
//! - It sends nothing. States are under `~/.cache/machinestream/green`, for the owner only.
//! - It keeps no file that looks like a credential or that `.contextignore` lists: the
//!   snapshot leaves those out, and going back leaves them as they are.
//! - It does not write to the repository. Commits, branches, the staging area and the stash
//!   stay as they are, and so do the files git ignores.
//! - It does not overwrite or delete a file whose present content it has not kept first.
//! - It makes no change to the files that an undo could not take back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use mcp_client::checkout_snapshot::{CheckoutSnapshot, Limits, SnapshotError};
use serde::Serialize;

mod compare;
mod git;
mod index;
mod proof;
mod say;
mod shelf;
mod swap;
#[cfg(test)]
pub(crate) mod tests;

pub use compare::{Change, Left, What};
pub use git::{ignores, About, Blob, Commit, Head, Repo, Way};
pub use index::{without_tail, Ask, Beside, Choice, Failing, Seen, State};
pub use proof::{proof_markdown, proof_schema, proof_structured, proof_text, Elsewhere, Proof};
pub use say::{
    before_restore_text, kept_structured, kept_text, last_passed_text, look_schema,
    look_structured, look_text, restored_schema, restored_structured, restored_text, Reader,
};

use compare::{differences, plan, Difference};

use index::{short, stamp, Index, Line};
use shelf::{forget_old_checkouts, shelf_for, Files, Shelf, KEEP_BYTES};
use swap::{Moves, Place, Swapped};

use crate::on_commit::At;

/// How long a finished check waits for its state to be kept.
const RECORD_LIMIT: Duration = Duration::from_secs(5);
/// How long to wait for another process that works on the same checkout's states.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Paths named in a check's result.
const NAMED_PATHS: usize = 50;
/// Other states a look lists.
const OLDER_SHOWN: usize = 5;

/// What the copy made before going back may hold. Nothing of it is sent, so it is more than
/// a check's own limits.
const COPY_LIMITS: Limits = Limits {
    files: 50_000,
    total_bytes: 512 << 20,
    file_bytes: 256 << 20,
};

/// The commit that `name` stands for in the repository `folder` is in.
pub async fn commit_of(folder: &Path, name: &str) -> Result<Commit, String> {
    let repo = Repo::open(folder).await;
    let repo = repo.map_err(|_| "this folder is not inside a git repository".to_string())?;
    repo.commit(name).await
}

/// How a command came out on the files of a tree, by every run that is remembered.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The newest.
    pub seen: Seen,
    /// The checkout that one was started from.
    pub root: String,
    /// So many runs passed, and so many failed.
    pub passes: u32,
    pub failures: u32,
    /// One of those that passed was on the files of a checkout, and not on a commit that was
    /// asked for.
    pub passed_in_a_checkout: bool,
}

impl Outcome {
    fn of(seen: &Seen, root: &str) -> Self {
        Self {
            seen: seen.clone(),
            root: root.to_string(),
            passes: 0,
            failures: 0,
            passed_in_a_checkout: false,
        }
    }

    fn add(&mut self, other: &Seen, root: &str, in_a_checkout: bool) {
        match other.passed {
            true => self.passes += other.runs,
            false => self.failures += other.runs,
        }
        self.passed_in_a_checkout |= other.passed && in_a_checkout;
        if self.seen.at < other.at {
            (self.seen, self.root) = (other.clone(), root.to_string());
        }
    }
}

/// A finished check, for the record.
#[derive(Debug, Clone, Copy)]
pub struct Ran<'a> {
    pub command: &'a str,
    pub cwd: &'a str,
    pub exit: i32,
    pub run_id: &'a str,
    pub beside: &'a Beside,
    /// It was answered from an earlier run.
    pub cached: bool,
    /// The time limit it was given, in seconds.
    pub limit: Option<u64>,
}

/// For a command that fails: the last time it passed, and what is different since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastPassed {
    pub state: String,
    /// RFC 3339.
    pub at: String,
    pub branch: Option<String>,
    /// It passed on exactly these files.
    pub same_files: bool,
    /// The first paths that differ.
    pub changed: Vec<String>,
    pub changed_count: usize,
}

/// The chosen state against the files as they are.
#[derive(Debug, Clone, Default)]
pub struct Look {
    /// `None`: no state that passed is kept for this branch.
    pub choice: Option<Choice>,
    /// The files are exactly that state.
    pub current: bool,
    pub changes: Vec<Change>,
    /// Commits made on top of the one the state stood on; `None` when that one is not in the
    /// history.
    pub commits_since: Option<u64>,
    /// Changed files no copy is ever kept of (they look like credentials, or are listed in an
    /// ignore file).
    pub not_kept: Vec<Left>,
    pub patch: Option<String>,
    pub older: Vec<Choice>,
}

/// What a restore did.
#[derive(Debug, Clone)]
pub struct Restored {
    pub choice: Choice,
    /// It went back to the files an earlier restore replaced.
    pub undo: bool,
    pub written: Vec<String>,
    pub removed: Vec<String>,
    pub left: Vec<Left>,
    /// Changed files that are in no state, so nobody knows whether they are as they were.
    pub not_compared: Vec<Left>,
    /// The files are exactly that state now, but for those in no state.
    pub exact: bool,
    /// The state that keeps what was there before; `None` when no file was changed.
    pub before: Option<String>,
}

/// A command that passes now, and the folder it was run in, from the repository's root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passing {
    pub cwd: String,
    pub command: String,
}

/// The kept states of every checkout on this machine.
#[derive(Debug, Clone)]
pub struct GreenStore {
    dir: PathBuf,
    /// How long [`GreenStore::record`] may take.
    record_limit: Duration,
}

impl GreenStore {
    /// The store, unless it is switched off.
    pub fn enabled() -> Option<Self> {
        crate::config::last_green_enabled()
            .then(|| Self::at(crate::config::cache_dir().join("green")))
    }

    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            record_limit: RECORD_LIMIT,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Remember how checks came out on the files of `snapshot`, and keep those files when one
    /// passed. For each check that failed, the answer says when it last passed and what is
    /// different since. Nothing that goes wrong here is a failure of the check.
    pub async fn record(
        &self,
        snapshot: &CheckoutSnapshot,
        head: &Head,
        ran: &[Ran<'_>],
    ) -> Vec<Option<LastPassed>> {
        let recording = self.try_record(snapshot, head, ran);
        let done = tokio::time::timeout(self.record_limit, recording).await;
        done.unwrap_or_else(|_| Err("it took too long".to_string()))
            .unwrap_or_else(|error| {
                tracing::debug!(%error, "the state of a check was not kept");
                ran.iter().map(|_| None).collect()
            })
    }

    /// Remember how checks came out on `at`, a commit that somebody asked for whatever the checkout
    /// at `root` holds. `tree` is that of its files. Nothing is kept but the results.
    pub async fn record_on(&self, root: &Path, at: &At, tree: &str, ran: &[Ran<'_>]) {
        let shelf = shelf_for(&self.dir, root);
        let recording = async {
            let _held = shelf.hold(LOCK_WAIT).await?;
            let mut index = shelf.load();
            let now = stamp(Utc::now());
            for run in ran {
                let seen = Seen {
                    tree: tree.to_string(),
                    command: run.command.to_string(),
                    cwd: run.cwd.to_string(),
                    passed: run.exit == 0,
                    exit: run.exit,
                    at: now.clone(),
                    run_id: run.run_id.to_string(),
                    head: Head {
                        commit: Some(at.commit.id.clone()),
                        ..Head::default()
                    },
                    clean: at.with.is_empty(),
                    beside: Some(run.beside.clone()),
                    runs: 1,
                    limit: run.limit.filter(|_| !run.cached),
                };
                index.add_result_on_a_commit(seen, !run.cached);
            }
            shelf.save(&mut index)
        };
        let done: Result<(), String> = recording.await;
        if let Err(error) = done {
            tracing::debug!(%error, "the result on a commit was not kept");
        }
    }

    /// How `command`, run in the folder `cwd` with the time limit `limit`, came out on the files of
    /// each tree, in every checkout of this machine. One that had other files with it says nothing
    /// of the tree.
    pub fn outcomes(
        &self,
        cwd: &str,
        command: &str,
        limit: Option<u64>,
    ) -> HashMap<String, Outcome> {
        let what = index::what_of(cwd, command);
        let mut known: HashMap<String, Outcome> = HashMap::new();
        for index in shelf::indexes(&self.dir) {
            let is_about_it = |seen: &&Seen| {
                let had_nothing_else = seen.beside.as_ref().is_some_and(|it| it.files.is_empty());
                seen.what() == what && had_nothing_else && seen.holds_with(limit)
            };
            for (all, in_a_checkout) in [(&index.seen, true), (&index.on_commits, false)] {
                for seen in all.iter().filter(is_about_it) {
                    let outcome = known.entry(seen.tree.clone());
                    let outcome = outcome.or_insert_with(|| Outcome::of(seen, &index.root));
                    outcome.add(seen, &index.root, in_a_checkout);
                }
            }
        }
        known
    }

    async fn try_record(
        &self,
        snapshot: &CheckoutSnapshot,
        head: &Head,
        ran: &[Ran<'_>],
    ) -> Result<Vec<Option<LastPassed>>, String> {
        let shelf = shelf_for(&self.dir, &snapshot.root);
        if !shelf.exists() {
            forget_old_checkouts(&self.dir);
        }
        let _held = shelf.hold(LOCK_WAIT).await?;
        let mut index = shelf.load();
        let repo = Repo::open(&snapshot.root).await?;
        let line = Line::of(&repo, head.clone(), &index).await;
        let mut answers = Vec::with_capacity(ran.len());
        for run in ran {
            answers.push(if run.exit == 0 {
                None
            } else {
                last_passed(&shelf, &repo, &index, &line, snapshot, run).await
            });
        }
        let clock = Utc::now();
        let tree = &snapshot.target_tree;
        let clean = *tree == snapshot.base_tree;
        for run in ran {
            let seen = Seen {
                tree: tree.clone(),
                command: run.command.to_string(),
                cwd: run.cwd.to_string(),
                passed: run.exit == 0,
                exit: run.exit,
                at: stamp(clock),
                run_id: run.run_id.to_string(),
                head: head.clone(),
                clean,
                beside: Some(run.beside.clone()),
                runs: 1,
                limit: run.limit.filter(|_| !run.cached),
            };
            index.add_result(seen, !run.cached);
        }
        let mut added = false;
        if ran.iter().any(|run| run.exit == 0) {
            // The files before the index that names them.
            shelf.keep(&repo, snapshot).await?;
            added = index.add_pass(tree, head, clean, &stamp(clock));
        }
        if added || index.is_long() {
            shelf.tidy(&mut index, clock, KEEP_BYTES)?;
        } else {
            shelf.save(&mut index)?;
        }
        Ok(answers)
    }

    /// Take a copy of the files as they are and read what is kept.
    async fn open(&self, folder: &Path) -> Result<Open, String> {
        let start = CheckoutSnapshot::begin_with(folder, COPY_LIMITS)
            .await
            .map_err(no_copy)?;
        let shelf = shelf_for(&self.dir, start.root());
        // The files are read once no other process is about to change them.
        let held = shelf.hold(LOCK_WAIT).await?;
        let (now, head) = tokio::join!(start.complete(), Head::read(folder));
        let now = now.map_err(no_copy)?;
        let index = shelf.load();
        let repo = Repo::open(&now.root).await?;
        let line = Line::of(&repo, head, &index).await;
        Ok(Open {
            shelf,
            repo,
            now,
            index,
            line,
            _held: held,
        })
    }

    /// The last state that passed (or the one `ask` names), against the files as they are.
    /// With `patch`, also what changed since, in colour or not.
    pub async fn look(
        &self,
        folder: &Path,
        ask: &Ask,
        patch: Option<bool>,
    ) -> Result<Look, String> {
        let open = self.open(folder).await?;
        let (choice, mut older) =
            open.index
                .choose(&open.line, &open.now.target_tree, ask, Utc::now())?;
        older.truncate(OLDER_SHOWN);
        let mut look = Look {
            older,
            not_kept: withheld(&open.now),
            ..Look::default()
        };
        let Some(choice) = choice else {
            return Ok(look);
        };
        look.current = choice.state.tree == open.now.target_tree;
        if !look.current {
            let found = open.against(&choice.state).await?;
            look.changes = found.iter().map(Difference::change).collect();
            if let Some(commit) = &choice.state.head.commit {
                look.commits_since = open.repo.commits_since(commit).await;
            }
            if let Some(colour) = patch {
                look.patch = Some(open.patch(&found, colour).await?);
            }
        }
        look.choice = Some(choice);
        Ok(look)
    }

    /// The commands whose last result in the checkout at `root` was a pass, the newest first: of
    /// all that are known, or of the last `hours`.
    pub fn passing(&self, root: &Path, hours: Option<i64>) -> Vec<Passing> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let index = shelf_for(&self.dir, &root).load();
        let since = hours.map(|hours| stamp(Utc::now() - chrono::Duration::hours(hours)));
        let is_late = |seen: &&Seen| since.as_ref().is_none_or(|since| seen.at >= *since);
        let mut seen: Vec<&Seen> = index.seen.iter().filter(is_late).collect();
        seen.sort_by(|a, b| b.at.cmp(&a.at));
        let mut known = HashSet::new();
        seen.into_iter()
            .filter(|one| known.insert(one.what()))
            .filter(|one| one.passed)
            .map(|one| Passing {
                cwd: one.cwd.clone(),
                command: one.what().1.to_string(),
            })
            .collect()
    }

    /// Every kept state of this checkout, newest first, whatever its branch.
    pub async fn list(&self, folder: &Path) -> Result<Vec<Choice>, String> {
        let start = CheckoutSnapshot::begin(folder).await.map_err(no_copy)?;
        let index = shelf_for(&self.dir, start.root()).load();
        let mut all: Vec<Choice> = index
            .states
            .iter()
            .map(|state| index.choice(state, &[]))
            .collect();
        all.sort_by(|a, b| b.at().cmp(a.at()));
        Ok(all)
    }

    /// Put the files back to the last state that passed (or the one `ask` names). The files
    /// as they are are kept first.
    pub async fn restore(&self, folder: &Path, ask: &Ask) -> Result<Restored, String> {
        let open = self.open(folder).await?;
        let (choice, _) = open
            .index
            .choose(&open.line, &open.now.target_tree, ask, Utc::now())?;
        let choice = choice.ok_or(
            "no state of this branch that passed is kept yet: one is kept each time a remote check passes",
        )?;
        open.put_back(folder, choice, false).await
    }

    /// Go back to the files the last restore replaced.
    pub async fn undo(&self, folder: &Path) -> Result<Restored, String> {
        let open = self.open(folder).await?;
        let state = open
            .index
            .to_undo(&open.now.target_tree, &open.line)
            .ok_or("there is no restore to undo in this checkout")?;
        let choice = open.index.choice(state, &[]);
        open.put_back(folder, choice, true).await
    }
}

/// The changed files `snapshot` leaves out, and why.
fn withheld(snapshot: &CheckoutSnapshot) -> Vec<Left> {
    snapshot
        .withheld
        .iter()
        .map(|item| Left {
            path: item.path.clone(),
            reason: item.reason.clone(),
        })
        .collect()
}

/// Why no copy of the files can be made.
fn no_copy(error: SnapshotError) -> String {
    match error {
        SnapshotError::NotARepository(_) => {
            "this folder is not inside a git repository".to_string()
        }
        SnapshotError::TooLarge(why) => {
            format!("the changed files are too much to keep a copy of: {why}")
        }
        error => format!("the files as they are cannot be read: {error}"),
    }
}

/// When the command of `run` last passed on this work, and what is different now.
async fn last_passed(
    shelf: &Shelf,
    repo: &Repo,
    index: &Index,
    line: &Line,
    now: &CheckoutSnapshot,
    run: &Ran<'_>,
) -> Option<LastPassed> {
    let what = index::what_of(run.cwd, run.command);
    let (seen, state) = index.last_pass(line, |seen| seen.what() == what)?;
    let same_files = state.tree == now.target_tree;
    let found = if same_files {
        Vec::new()
    } else {
        differences(repo, &shelf.files(&state.tree)?, &Files::of(now))
            .await
            .ok()?
    };
    Some(LastPassed {
        state: state.id().to_string(),
        at: seen.at.clone(),
        branch: seen.head.branch.clone(),
        same_files,
        changed_count: found.len(),
        changed: found
            .into_iter()
            .take(NAMED_PATHS)
            .map(|difference| difference.path)
            .collect(),
    })
}

/// Everything about a checkout that a request needs. No other process changes its kept states
/// or restores its files while this lives.
struct Open {
    shelf: Shelf,
    repo: Repo,
    now: CheckoutSnapshot,
    index: Index,
    line: Line,
    _held: std::fs::File,
}

impl Open {
    /// The files of a kept state.
    fn files(&self, state: &State) -> Result<Files, String> {
        self.shelf
            .files(&state.tree)
            .ok_or_else(|| format!("the files of state {} are missing", state.id()))
    }

    /// Every path that is different now from `state`.
    async fn against(&self, state: &State) -> Result<Vec<Difference>, String> {
        differences(&self.repo, &self.files(state)?, &Files::of(&self.now)).await
    }

    async fn patch(&self, found: &[Difference], colour: bool) -> Result<String, String> {
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        // The present contents, in a folder that goes away with the answer.
        let present = scratch.path().join("present");
        std::fs::create_dir_all(&present).map_err(|error| error.to_string())?;
        let pack = self
            .now
            .initial_pack()
            .await
            .map_err(|error| error.to_string())?;
        self.repo.unpack(pack, &present).await?;
        let side = |pick: fn(&Difference) -> &Option<Blob>| -> Vec<(String, Blob)> {
            found
                .iter()
                .filter_map(|item| Some((item.path.clone(), pick(item).clone()?)))
                .collect()
        };
        let kept = self.shelf.objects();
        self.repo
            .patch(
                &side(|item| &item.then),
                &side(|item| &item.now),
                &[&kept, &present],
                scratch.path(),
                colour,
            )
            .await
    }

    /// With an older ignore file back in place, git may ignore a file again that was taken out
    /// because it was new. Whether it was there at the time nobody knows, since nobody saw it
    /// then. So it goes back to its place, unless a restore had put it where nothing was.
    async fn spare_ignored(
        &self,
        place: Place<'_>,
        target: &State,
        swapped: &mut Swapped,
        done: &mut Restored,
    ) {
        let rules = |path: &String| path == ".gitignore" || path.ends_with("/.gitignore");
        if !done.written.iter().chain(&done.removed).any(rules) {
            return;
        }
        let mut spared = self.repo.ignored(&done.removed).await;
        spared.retain(|path| !target.absent.contains(path));
        done.removed
            .retain(|path| !(spared.contains(path) && swapped.take_back(place, path)));
    }

    /// Look at the files once more, now that they are in place.
    ///
    /// An undo goes by what a snapshot shows. So every change must be one that it shows, and
    /// any other is taken back: a file from an old commit that looks like a credential, one
    /// that is ignored now, one git was told not to look at. Then say whether the files are
    /// exactly those of `target`, and name each that is not.
    ///
    /// Gives back the paths that look different from before although nothing was done to them.
    async fn settle(
        &self,
        place: Place<'_>,
        target: &State,
        swapped: &mut Swapped,
        done: &mut Restored,
    ) -> Result<Vec<String>, String> {
        let files = self.files(target)?;
        let mut taken_back: Vec<Left> = Vec::new();
        let after = loop {
            let after = CheckoutSnapshot::capture_with(place.stay, COPY_LIMITS)
                .await
                .map_err(no_copy)?;
            done.not_compared = withheld(&after);
            done.exact = after.target_tree == target.tree;
            let different = if done.exact {
                Vec::new()
            } else {
                differences(&self.repo, &files, &Files::of(&after)).await?
            };
            let changed: HashSet<&String> = done.written.iter().chain(&done.removed).collect();
            let hidden: HashSet<String> = different
                .iter()
                .map(|item| &item.path)
                .chain(done.not_compared.iter().map(|item| &item.path))
                .filter(|path| changed.contains(path))
                .cloned()
                .collect();
            let took_back: HashSet<&String> = hidden
                .iter()
                .filter(|path| swapped.take_back(place, path))
                .collect();
            done.written.retain(|path| !took_back.contains(path));
            done.removed.retain(|path| !took_back.contains(path));
            if !took_back.is_empty() {
                let reason = |path: &String| {
                    let withheld = done.not_compared.iter().find(|item| item.path == *path);
                    withheld.map_or_else(
                        || "git does not show changes to it".to_string(),
                        |item| format!("no copy of it is kept: {}", item.reason),
                    )
                };
                taken_back.extend(took_back.iter().map(|path| Left {
                    path: path.to_string(),
                    reason: reason(path),
                }));
                // It may have been an ignore file, with others hidden by it: look again.
                continue;
            }
            for Difference { path, .. } in different {
                let mut named = done.left.iter().chain(&taken_back);
                if named.any(|item| item.path == path) {
                    continue;
                }
                let no_copy = done.not_compared.iter().find(|item| item.path == path);
                let reason = if let Some(Left { reason, .. }) = no_copy {
                    format!("no copy of it is kept: {reason}")
                } else if hidden.contains(&path) {
                    "it was written to just now".to_string()
                } else {
                    // Such as one that is no longer ignored, now that the ignore files are back.
                    "git did not show it before, so no copy of it is kept".to_string()
                };
                done.left.push(Left { path, reason });
            }
            break after;
        };
        if done.exact {
            // What was to be left alone turned out to be as it was.
            done.left.clear();
        }
        done.exact &= taken_back.is_empty();
        done.left.extend(taken_back);
        done.left.sort_by(|a, b| a.path.cmp(&b.path));
        let changed: HashSet<&String> = done.written.iter().chain(&done.removed).collect();
        let since = differences(&self.repo, &Files::of(&self.now), &Files::of(&after)).await?;
        Ok(since
            .into_iter()
            .map(|item| item.path)
            .filter(|path| !changed.contains(path))
            .collect())
    }

    /// Put the files of the chosen state in place.
    async fn put_back(
        mut self,
        folder: &Path,
        choice: Choice,
        undo: bool,
    ) -> Result<Restored, String> {
        let untouched = |why: String| format!("{why}. No file was changed");
        let target = choice.state.clone();
        let mut done = Restored {
            choice,
            undo,
            written: Vec::new(),
            removed: Vec::new(),
            left: Vec::new(),
            not_compared: withheld(&self.now),
            exact: target.tree == self.now.target_tree,
            before: None,
        };
        if done.exact {
            return Ok(done);
        }
        let found = self.against(&target).await.map_err(untouched)?;
        let mut not_kept: HashMap<String, String> = HashMap::new();
        not_kept.extend(self.files(&target).map_err(untouched)?.withheld);
        let unsure = "what git showed of it then was not what was there".to_string();
        not_kept.extend(
            target
                .unsure
                .iter()
                .map(|path| (path.clone(), unsure.clone())),
        );
        not_kept.extend(Files::of(&self.now).withheld);
        let nothing_shown: HashSet<String> = found
            .iter()
            .filter(|item| item.now.is_none())
            .map(|item| item.path.clone())
            .collect();
        let plan = plan(&self.repo, found, &not_kept).await;
        done.left = plan.left;
        if plan.write.is_empty() && plan.remove.is_empty() {
            return Ok(done);
        }

        // Everything is made ready away from the checkout; a content that is missing, a
        // filter that fails or a full disk ends it here.
        let work = tempfile::Builder::new()
            .prefix("restore-")
            .tempdir_in(&self.shelf.dir)
            .map_err(|error| untouched(error.to_string()))?;
        let staged = work.path().join("staged");
        let aside = work.path().join("aside");
        for dir in [&staged, &aside] {
            std::fs::create_dir_all(dir).map_err(|error| untouched(error.to_string()))?;
        }
        self.repo
            .write_below(&plan.write, &self.shelf.objects(), work.path(), &staged)
            .await
            .map_err(|error| untouched(format!("the files could not be made ready ({error})")))?;

        // The files as they are are kept before any is touched: from here on, also when this
        // process is stopped halfway, an undo brings them back.
        self.shelf
            .keep(&self.repo, &self.now)
            .await
            .map_err(|error| {
                untouched(format!("a copy of the files as they are failed ({error})"))
            })?;
        let before = self.now.target_tree.clone();
        let clean = before == self.now.base_tree;
        let clock = stamp(Utc::now());
        // The plan made sure that nothing is there.
        let empty: Vec<String> = plan
            .write
            .iter()
            .map(|(path, _)| path.clone())
            .filter(|path| nothing_shown.contains(path))
            .collect();
        let mut absent: Vec<String> = self.repo.ignored(&empty).await.into_iter().collect();
        absent.sort();
        let unmarked = self
            .index
            .mark_left(&before, &self.line.head, clean, &clock, absent);
        self.shelf.save(&mut self.index).map_err(untouched)?;

        let moves = Moves {
            remove: plan.remove,
            write: plan.write.into_iter().map(|(path, _)| path).collect(),
            known: plan.known,
        };
        let root = self.repo.root.clone();
        let place = Place {
            root: &root,
            stay: folder,
        };
        let mut failed = None;
        match swap::swap(place, &staged, &aside, &moves) {
            Err(failure) => failed = Some((failure.reason, failure.stranded)),
            Ok(mut swapped) => {
                done.written = moves.write;
                done.removed = moves.remove;
                self.spare_ignored(place, &target, &mut swapped, &mut done)
                    .await;
                match self.settle(place, &target, &mut swapped, &mut done).await {
                    Ok(unsure) => self.index.mark_unsure(&before, unsure),
                    // What cannot be looked at again could not be undone either.
                    Err(error) => failed = Some((error, swapped.take_all_back(place))),
                }
            }
        }
        if let Some((reason, stranded)) = failed {
            if stranded.is_empty() {
                // The files are as they were, so there is no restore to undo.
                self.index.unmark_left(&before, unmarked);
                let _ = self.shelf.save(&mut self.index);
                return Err(untouched(reason));
            }
            let stranded: Vec<String> = stranded
                .iter()
                .map(|(path, at)| format!("{path} (now {})", at.display()))
                .collect();
            return Err(format!(
                "{reason}. Not every file could be put back where it was: {}. Their contents are in {}",
                stranded.join(", "),
                work.keep().display()
            ));
        }
        if done.written.is_empty() && done.removed.is_empty() {
            self.index.unmark_left(&before, unmarked);
            let _ = self.shelf.save(&mut self.index);
            return Ok(done);
        }
        done.before = Some(short(&before).to_string());
        // The files are in place; what is left to do is housekeeping.
        if let Err(error) = self.shelf.tidy(&mut self.index, Utc::now(), KEEP_BYTES) {
            tracing::debug!(%error, "old states were not dropped");
        }
        Ok(done)
    }
}
