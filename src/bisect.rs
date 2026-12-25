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
//! ([`crate::nothing_there`]), a test does not compile on one from before the code it is about,
//! and a suite may have been red for another reason once: none of them has this failure
//! ([`crate::how_it_fails`]). When it had begun to fail earlier, in another way, that commit is
//! named too.
//!
//! A new test is in no commit: it goes onto each of them as it is in the checkout
//! ([`on_commit`]). And a check that comes out now one way and now the other blames whom it
//! happens to: so it runs once more on both sides of the place that was found.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use mcp_client::frames::Stop;

use crate::check::{self, CheckSpec};
use crate::engine::Engine;
use crate::format;
use crate::green::{Blob, GreenStore, Repo};
use crate::how_it_fails::failing_part;
use crate::on_commit::{self, Held};
use crate::own_programs::checkout_of;
use crate::runlog::RunStore;

mod report;
mod search;
mod there;

pub use report::{schema, Report};
use search::Search;
pub use search::{End, Hears, Looked, Said, Verdict};
use there::There;

/// Tests that are not committed and go along when the check passes without them, or finds nothing
/// to check.
const MOST_OWN_TESTS: usize = 20;
/// Lines shown of how it fails on the commit that was found, and of what that one changed.
const OUTPUT_LINES: usize = 20;
const PATCH_LINES: usize = 100;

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
    with.sort();
    with.dedup();
    let (mut own_tests, mut changed) = tokio::join!(repo.new_files(), repo.changed_files());
    own_tests.append(&mut changed);
    let goes = |path: &String| with.iter().any(|one| on_commit::is_below(path, one));
    own_tests.retain(|path| on_commit::is_a_test(path) && !goes(path));
    own_tests.sort();
    own_tests.dedup();
    let needed = on_commit::needed(&repo, &cwd, &ask.command, Some(&tree)).await;
    let outcomes = green.as_ref();
    let outcomes = outcomes.map(|it| it.outcomes(&cwd, &ask.command, ask.timeout_seconds));
    let outcomes = outcomes.unwrap_or_default();
    // Look at the commit that the search begins with.
    let begins = |with: Vec<String>, new: Vec<String>| {
        let judge = |held: Held| There {
            engine,
            store,
            repo: &repo,
            green: green.clone(),
            sessions,
            spec: CheckSpec {
                command: ask.command.clone(),
                cwd: ask.cwd.clone(),
            },
            folder: cwd.clone(),
            needed: needed.clone(),
            held: Arc::new(held),
            timeout_seconds: ask.timeout_seconds,
            has_run: !outcomes.is_empty(),
            outcomes: outcomes.clone(),
            roots: HashMap::new(),
            root: repo.root.to_string_lossy().into_owned(),
            looked_for: None,
            stop: stop.clone(),
            hears,
            said_it_waits: AtomicBool::new(false),
        };
        let repo = &repo;
        async move {
            let judge = judge(Held::of(root, with, new).await?);
            let mut search = Search::new(repo, judge, hears);
            let (bad, verdict) = search.begin(bad).await?;
            Ok::<_, String>((search, bad, verdict))
        }
    };
    let (mut search, mut commit, verdict) = begins(with.clone(), Vec::new()).await?;
    let mut without = None;
    let is_missing = search.judge.nothing().is_some();
    if (verdict == Verdict::Passes || is_missing) && (1..=MOST_OWN_TESTS).contains(&own_tests.len())
    {
        // It fails here, or nobody would ask. Tests that no commit has as they are may be why.
        let named = on_commit::named_among(&ask.command, &own_tests);
        let going = if named.is_empty() {
            own_tests.clone()
        } else {
            named
        };
        let how = match is_missing {
            true => "There is nothing to check there",
            false => "It passes there",
        };
        let new = on_commit::listed(&going);
        hears(Said::Goes(&format!(
            "{how} without the tests that are not committed. So they go along: {new}"
        )));
        let before = search.looked.pop();
        without = before.map(|one| (going.clone(), Box::new(one)));
        (search, commit, _) = begins(with, going).await?;
    }
    let end = search.run(ask.good.as_deref(), commit).await?;
    let with = search.judge.held.with.clone();
    own_tests.retain(|path| !with.contains(path));
    let mut report = Report {
        command: ask.command.clone(),
        cwd: cwd.clone(),
        with,
        nothing: search.judge.nothing().map(str::to_string),
        stopped: search.judge.stopped(),
        looked: search.looked,
        again: search.again,
        without,
        parted: search.parted,
        what_counts: search.what_counts,
        end,
        output: None,
        patch: None,
        changed: Vec::new(),
        own_tests,
        as_committed: false,
        took: started.elapsed(),
    };
    let telling = match &report.end {
        End::Broke(found) => Some(&found.first),
        End::Unknown(commit) => Some(commit),
        End::NeverPassed { .. } => report.looked.first().map(|one| &one.commit),
        _ => None,
    };
    if let Some(commit) = telling {
        // Also when it ran before this search.
        let run = report.of(commit).and_then(|one| one.run_id.as_deref());
        report.output = run.and_then(|run| store.read_log(run)).map(|text| {
            let part = failing_part(&text, OUTPUT_LINES);
            (part.text, text.lines().count())
        });
    }
    if let Some(found) = report.found() {
        let patch = repo.changes_of(&found.first).await.unwrap_or_default();
        let lines = patch.lines().count();
        let shown = patch.lines().take(PATCH_LINES).map(format::cut_line);
        let shown: Vec<String> = shown.collect();
        report.patch = (lines > 0).then(|| (shown.join("\n"), lines));
    }
    if let End::Passes(commit) = &report.end {
        let is_here = |tree: &str| *tree == commit.tree;
        let files = on_commit::checkout(root).await;
        report.as_committed =
            files.is_ok_and(|it| is_here(&it.target_tree) && it.withheld.is_empty());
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
