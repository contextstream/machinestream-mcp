//! The search, on real repositories in temporary folders and with a judge that knows the answer.

use std::collections::{HashMap, HashSet};
use std::process::Command;

use super::*;

struct History {
    dir: tempfile::TempDir,
}

impl History {
    fn new() -> Self {
        let history = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        history.git(&["init", "-q", "-b", "main"]);
        history
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=Jane Doe",
                "-c",
                "user.email=jane@t.example",
            ])
            .args(["-c", "merge.ff=false", "-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A commit with a file of its own in it, so that no two have the same files. Its id.
    fn commit(&self, name: &str) -> String {
        std::fs::write(self.dir.path().join(name), name).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", name]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// `count` commits, one after another.
    fn line(count: usize) -> (Self, Vec<String>) {
        let history = Self::new();
        let commits = (0..count).map(|n| history.commit(&format!("c{n}")));
        let commits = commits.collect();
        (history, commits)
    }

    async fn repo(&self) -> Repo {
        Repo::open(self.dir.path()).await.unwrap()
    }

    /// Whether `one` is in the history of `other`, or is it.
    fn leads_to(&self, one: &str, other: &str) -> bool {
        let mut git = Command::new("git");
        git.args(["merge-base", "--is-ancestor", one, other]);
        let status = git.current_dir(self.dir.path()).status();
        status.unwrap().success()
    }
}

/// A judge by a rule. It counts how often it was asked.
struct Rule<F> {
    says: F,
    /// What is known of the files of a tree, and whether somebody checked them in a checkout.
    known: HashMap<String, (Looked, bool)>,
    asked: usize,
    /// Of which commits, without those it was asked for once more.
    ids: Vec<String>,
    /// What it says when it is asked once more for the first time; of the first commit first.
    again: Option<Vec<Verdict>>,
    /// Any failure is the one that is looked for.
    is_any: bool,
    /// Another failure is a part of the one that is looked for.
    fails_less: bool,
}

fn looked(commit: &Commit, verdict: Verdict) -> Looked {
    let spec = crate::check::CheckSpec {
        command: "fixture".to_string(),
        cwd: None,
    };
    Looked {
        commit: commit.clone(),
        verdict,
        why: (!matches!(verdict, Verdict::Passes | Verdict::Fails)).then(|| "it has none".into()),
        fails_less: false,
        run_id: Some("run".to_string()),
        exit: Some(i32::from(verdict != Verdict::Passes)),
        result: Some(Box::new(crate::check::not_signed_in(&spec))),
        runs: 1,
        was_other: false,
    }
}

impl<F: Fn(&str) -> Verdict + Send> Rule<F> {
    fn says(&self, commit: &Commit) -> Verdict {
        match (self.says)(&commit.id) {
            Verdict::FailsOtherwise if self.is_any => Verdict::Fails,
            verdict => verdict,
        }
    }

    /// `runs` came out so on the files of `commit`.
    fn knows(&mut self, commit: &Commit, verdict: Verdict, runs: u32, in_a_checkout: bool) {
        let known = Looked {
            result: None,
            runs,
            ..looked(commit, verdict)
        };
        self.known
            .insert(commit.tree.clone(), (known, in_a_checkout));
    }
}

impl<F: Fn(&str) -> Verdict + Send> Judge for &mut Rule<F> {
    async fn known(&mut self, commit: &Commit) -> Result<Option<Looked>, String> {
        let known = self.known.get(&commit.tree).cloned();
        Ok(known.map(|(known, _)| Looked {
            commit: commit.clone(),
            ..known
        }))
    }

    fn passed_in_a_checkout(&self, tree: &str) -> bool {
        let known = self.known.get(tree);
        known.is_some_and(|(known, here)| *here && known.verdict == Verdict::Passes)
    }

    async fn run(&mut self, commit: &Commit) -> Result<Looked, String> {
        self.asked += 1;
        self.ids.push(commit.id.clone());
        let mut looked = looked(commit, self.says(commit));
        looked.fails_less = self.fails_less && looked.verdict == Verdict::FailsOtherwise;
        Ok(looked)
    }

    fn begins_with(&mut self, _looked: &Looked) {}

    async fn again(&mut self, commits: &[Commit]) -> Result<Vec<Looked>, String> {
        let again = self.again.take();
        let said = |(at, commit): (usize, &Commit)| {
            let verdict = match &again {
                Some(again) => *again.get(at)?,
                None => self.says(commit),
            };
            Some(looked(commit, verdict))
        };
        Ok(commits.iter().enumerate().filter_map(said).collect())
    }

    fn narrows(&mut self, _other: &Looked) -> &'static str {
        self.is_any = true;
        "any failure"
    }

    async fn reads_again(&mut self, looked: &Looked) -> Looked {
        let mut again = looked.clone();
        if again.verdict == Verdict::FailsOtherwise {
            again.verdict = Verdict::Fails;
        }
        again
    }
}

fn rule<F: Fn(&str) -> Verdict>(says: F) -> Rule<F> {
    Rule {
        says,
        known: HashMap::new(),
        asked: 0,
        ids: Vec::new(),
        again: None,
        is_any: false,
        fails_less: false,
    }
}

/// Fails from the commit at `place` on.
fn broken_at(commits: &[String], place: usize) -> impl Fn(&str) -> Verdict + '_ {
    move |id| {
        let at = commits.iter().position(|one| one == id).unwrap();
        match at >= place {
            true => Verdict::Fails,
            false => Verdict::Passes,
        }
    }
}

async fn search<F: Fn(&str) -> Verdict + Send>(
    repo: &Repo,
    judge: &mut Rule<F>,
    good: Option<&str>,
    bad: &str,
) -> Result<(End, Vec<Looked>), String> {
    let mut search = Search::new(repo, judge, &|_| {});
    let (bad, _) = search.begin(bad).await?;
    let end = search.run(good, bad).await?;
    Ok((end, search.looked))
}

/// What was found.
fn broke(end: &End) -> &Found {
    match end {
        End::Broke(found) => found,
        other => panic!("{other:?}"),
    }
}

/// The commit that was found, and no other may be it.
fn found(end: &End) -> &str {
    let found = broke(end);
    assert_eq!(found.or.count, 0, "{found:?}");
    &found.first.id
}

#[tokio::test]
async fn the_first_commit_that_fails_is_found_wherever_it_is() {
    let (history, commits) = History::line(40);
    let repo = history.repo().await;
    for place in [1, 2, 3, 7, 20, 32, 38, 39] {
        for good in [None, Some(commits[0].as_str())] {
            let mut judge = rule(broken_at(&commits, place));
            let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
            assert_eq!(found(&end), commits[place], "{place} {good:?}");
            // 40 commits are cut in two six times, after the ways to both ends. Which of two that
            // cut it as well comes first is git's choice, here and below.
            assert!(judge.asked <= 15, "{place}: {} times", judge.asked);
        }
    }
    let mut judge = rule(broken_at(&commits, 20));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let Found { about, first, .. } = broke(&end);
    assert_eq!((about.author.as_str(), about.files_count), ("Jane Doe", 1));
    assert_eq!(
        (about.files[0].as_str(), first.subject.as_str()),
        ("c20", "c20")
    );
    assert!(chrono::DateTime::parse_from_rfc3339(&about.at).is_ok());
}

#[tokio::test]
async fn what_ends_the_search_at_once_is_said() {
    let (history, commits) = History::line(12);
    let repo = history.repo().await;
    let ends = |place: usize, good: Option<usize>| {
        let (repo, commits) = (&repo, &commits);
        async move {
            let mut judge = rule(broken_at(commits, place));
            let good = good.map(|at| commits[at].as_str());
            search(repo, &mut judge, good, "HEAD").await.unwrap().0
        }
    };
    assert!(matches!(ends(12, None).await, End::Passes(at) if at.id == commits[11]));
    let never = ends(0, None).await;
    let End::NeverPassed {
        oldest,
        before,
        is_shallow,
    } = never
    else {
        panic!("{never:?}")
    };
    assert_eq!(
        (oldest.id, before, is_shallow),
        (commits[0].clone(), None, false)
    );
    assert!(matches!(ends(3, Some(5)).await, End::FailsThere(at) if at.id == commits[5]));
    let mut judge = rule(|_: &str| Verdict::Unknown);
    let end = search(&repo, &mut judge, None, "HEAD").await.unwrap().0;
    assert!(matches!(end, End::Unknown(at) if at.id == commits[11]));
    // One that came later says nothing of what broke it.
    let mut judge = rule(broken_at(&commits, 3));
    for (good, why) in [
        (&commits[11], " is not in the history of "),
        (&commits[8], " is the good commit and the bad one"),
    ] {
        let error = search(&repo, &mut judge, Some(good), &commits[8]);
        let error = error.await.unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    let error = search(&repo, &mut judge, Some("v0"), "HEAD")
        .await
        .unwrap_err();
    assert_eq!(error, "no commit is called v0");
}

#[tokio::test]
async fn what_is_known_already_is_not_asked_again() {
    let (history, commits) = History::line(64);
    let repo = history.repo().await;
    let mut all = Vec::new();
    for id in &commits {
        all.push(repo.commit(id).await.unwrap());
    }
    let (passes, fails) = (Verdict::Passes, Verdict::Fails);
    let mut judge = rule(broken_at(&commits, 50));
    judge.knows(&all[63], fails, 1, true);
    judge.knows(&all[48], passes, 1, true);
    judge.knows(&all[10], passes, 1, true);
    let (end, looked) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[50]);
    // From the newest that passed in a checkout on: 15 commits are left.
    assert!(judge.asked <= 7, "{} times", judge.asked);
    let from_before = looked.iter().filter(|one| one.result.is_none());
    assert_eq!(from_before.count(), 2);

    // A search that is made again takes the same way, so it asks nothing. One that was stopped
    // goes on where it was.
    for place in [1, 9, 33, 50, 62] {
        let mut first = rule(broken_at(&commits, place));
        search(&repo, &mut first, None, "HEAD").await.unwrap();
        for stopped in 0..=first.ids.len() {
            let mut judge = rule(broken_at(&commits, place));
            for id in &first.ids[..stopped] {
                let commit = all.iter().find(|one| one.id == *id).unwrap();
                let verdict = broken_at(&commits, place)(id);
                judge.knows(commit, verdict, 1, false);
            }
            let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
            assert_eq!(found(&end), commits[place]);
            assert_eq!(judge.ids, first.ids[stopped..], "{place} {stopped}");
        }
    }

    // It broke at 4, was repaired at 7 and broke once more at 12. That it failed at 5 and at 6
    // says nothing of now.
    let mut judge = rule(|id: &str| {
        let at = commits.iter().position(|one| one == id).unwrap();
        match at {
            4..=6 | 12.. => Verdict::Fails,
            _ => Verdict::Passes,
        }
    });
    for at in [4, 5, 6] {
        judge.knows(&all[at], fails, 2, true);
    }
    judge.knows(&all[3], passes, 2, true);
    let end = search(&repo, &mut judge, None, &commits[14]).await;
    assert_eq!(found(&end.unwrap().0), commits[12]);

    // Two commits with the same files are one.
    history.git(&["commit", "-q", "--allow-empty", "-m", "nothing"]);
    let mut judge = rule(|id: &str| match id == commits[63] {
        true => panic!("{id} has the files of the one after it"),
        false => broken_at(&commits[..63], 63)(id),
    });
    judge.knows(&all[63], fails, 1, true);
    judge.again = Some(vec![Verdict::Fails, Verdict::Passes]);
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[63]);
}

/// One run is no proof, whenever it was.
#[tokio::test]
async fn a_commit_is_named_by_more_than_one_run() {
    let (history, commits) = History::line(3);
    let repo = history.repo().await;
    let (passes, fails) = (Verdict::Passes, Verdict::Fails);
    let ends = |runs: (u32, u32), was_other: bool, says: Verdict| {
        let (repo, commits) = (&repo, &commits);
        async move {
            // It passes always. What is known of the last one says something else.
            let mut judge = rule(move |_: &str| says);
            let last = repo.commit(&commits[2]).await.unwrap();
            let before = repo.commit(&commits[1]).await.unwrap();
            judge.knows(&last, fails, runs.0, true);
            judge.knows(&before, passes, runs.1, true);
            for (known, _) in judge.known.values_mut() {
                known.was_other = was_other;
            }
            let mut search = Search::new(repo, &mut judge, &|_| {});
            let (bad, _) = search.begin("HEAD").await.unwrap();
            let end = search.run(None, bad).await.unwrap();
            (end, search.again.len())
        }
    };
    let (end, again) = ends((1, 1), false, passes).await;
    assert!(
        matches!(&end, End::Unsteady(at) if at.id == commits[2]),
        "{end:?}"
    );
    assert_eq!(again, 2);
    // It came out so twice on both, so nothing has to run.
    let (end, again) = ends((2, 2), false, passes).await;
    assert_eq!((found(&end), again), (commits[2].as_str(), 0));
    // Where it came out the other way too, that is not enough.
    let (end, again) = ends((2, 2), true, passes).await;
    assert!(
        matches!(&end, End::Unsteady(at) if at.id == commits[2]),
        "{end:?}"
    );
    assert_eq!(again, 2);
    let (end, again) = ends((4, 4), true, passes).await;
    assert_eq!((found(&end), again), (commits[2].as_str(), 0));
}

#[tokio::test]
async fn a_commit_that_cannot_be_checked_is_passed_over() {
    let (history, commits) = History::line(24);
    let repo = history.repo().await;
    let without = |unknown: Vec<usize>, place: usize| {
        let commits = &commits;
        move |id: &str| match unknown.iter().any(|at| commits[*at] == id) {
            true => Verdict::Unknown,
            false => broken_at(commits, place)(id),
        }
    };
    let subjects = |or: &Others| {
        let mut subjects: Vec<String> = or.named.iter().map(|one| one.subject.clone()).collect();
        subjects.sort_unstable();
        subjects
    };
    // Away from the place it changes nothing.
    let mut judge = rule(without(vec![3, 12, 13], 18));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[18]);
    // Just before it, nobody can say which of them it was.
    let mut judge = rule(without(vec![16, 17], 18));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let Found {
        first, or, passes, ..
    } = broke(&end);
    assert_eq!((&first.id, or.count, or.untried), (&commits[18], 2, 0));
    assert_eq!(subjects(or), ["c16", "c17"]);
    assert_eq!(passes.as_ref().unwrap().id, commits[15]);
}

/// Many commits side by side that do not build, wherever they are. Git's own search asks one
/// after another.
#[tokio::test]
async fn many_commits_that_cannot_be_checked_do_not_end_it() {
    let (history, commits) = History::line(120);
    let repo = history.repo().await;
    for (from, to, place) in [
        (40, 80, 20),
        (40, 80, 39),
        (40, 80, 81),
        (40, 80, 100),
        (2, 118, 119),
        (60, 61, 90),
    ] {
        let mut judge = rule(|id: &str| {
            let at = commits.iter().position(|one| one == id).unwrap();
            match (from..to).contains(&at) {
                true => Verdict::Unknown,
                false => broken_at(&commits, place)(id),
            }
        });
        let good = Some(commits[0].as_str());
        let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
        let Found { first, or, .. } = broke(&end);
        assert!(judge.asked <= 26, "{from} {to} {place}: {}", judge.asked);
        // Only when it is among them, or just after them, is there more to say.
        let (expected, count) = match (from..=to).contains(&place) {
            true => (to, to - from),
            false => (place, 0),
        };
        assert_eq!(first.id, commits[expected], "{from} {to} {place}");
        assert_eq!(or.count, count, "{from} {to} {place}: {or:?}");
        let tried = count - or.untried;
        assert!(tried <= 2 * MOST_UNKNOWN, "{from} {to} {place}: {tried}");
        assert_eq!(or.named.len(), count.min(OTHERS_NAMED));
    }
}

/// It broke, was repaired, and broke once more. The last time is the one that matters now.
#[tokio::test]
async fn a_failure_that_was_repaired_for_a_while_is_looked_for_where_it_came_back() {
    use Verdict::{Fails, Passes};
    let (history, commits) = History::line(60);
    let repo = history.repo().await;
    let at = |id: &str| commits.iter().position(|one| one == id).unwrap();
    for (places, first) in [
        // From the newest one back it is looked for at 58, 57, 55, 51, 43, 27 and 0.
        (vec![(5, Fails), (30, Passes), (42, Fails)], 42),
        (vec![(5, Fails), (33, Passes), (38, Fails)], 38),
        (vec![(0, Fails), (10, Passes), (20, Fails)], 20),
        (
            vec![
                (5, Fails),
                (12, Passes),
                (26, Fails),
                (34, Passes),
                (36, Fails),
            ],
            36,
        ),
    ] {
        let comes_out = since(&places);
        let mut judge = rule(|id: &str| comes_out(at(id)));
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert_eq!(at(found(&end)), first, "{places:?}");
        assert!(judge.asked <= 20, "{places:?}: {}", judge.asked);
    }
}

/// As when a second test of the same thing came long after the first one had broken, or a test
/// got another name: nothing on the way back passes, and before it there was nothing to check.
#[tokio::test]
async fn the_commit_since_when_it_fails_at_all_is_told_too() {
    use Verdict::{Fails, FailsOtherwise as Otherwise, Nothing, Passes, Unknown};
    let (history, commits) = History::line(40);
    let repo = history.repo().await;
    let at = |id: &str| commits.iter().position(|one| one == id).unwrap();
    for (before, places, first, began) in [
        (
            Nothing,
            vec![(10, Passes), (13, Otherwise), (35, Fails)],
            35,
            Some(13),
        ),
        (
            Unknown,
            vec![(10, Passes), (13, Otherwise), (35, Fails)],
            35,
            Some(13),
        ),
        // It failed since it came.
        (Nothing, vec![(13, Otherwise), (35, Fails)], 35, Some(13)),
        // It does not look the same each time, or something else hid it.
        (
            Passes,
            vec![
                (5, Fails),
                (30, Otherwise),
                (32, Fails),
                (33, Otherwise),
                (36, Fails),
            ],
            5,
            None,
        ),
        (
            Nothing,
            vec![(5, Fails), (30, Otherwise), (36, Fails)],
            5,
            None,
        ),
    ] {
        let mut all = vec![(0, before)];
        all.extend(&places);
        let comes_out = since(&all);
        let mut judge = rule(|id: &str| comes_out(at(id)));
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        let (found, since) = match &end {
            End::Broke(found) => (&found.first, found.began.as_ref()),
            // It fails since there is something to check.
            End::NeverPassed { oldest, .. } => (oldest, None),
            other => panic!("{other:?}"),
        };
        let found = (at(&found.id), since.map(|commit| at(&commit.id)));
        assert_eq!(found, (first, began), "{before:?} {places:?}: {end:?}");
    }
}

/// Something is always red, and something else broke, was repaired, and broke again.
#[tokio::test]
async fn what_fails_less_says_that_it_was_repaired() {
    use Verdict::{Fails, FailsOtherwise as Otherwise};
    let (history, commits) = History::line(40);
    let repo = history.repo().await;
    let at = |id: &str| commits.iter().position(|one| one == id).unwrap();
    for (broke, repaired, again) in [(3, 20, 30), (3, 28, 36), (10, 14, 17), (5, 6, 39)] {
        let places = [
            (0, Otherwise),
            (broke, Fails),
            (repaired, Otherwise),
            (again, Fails),
        ];
        let comes_out = since(&places);
        let mut judge = rule(|id: &str| comes_out(at(id)));
        judge.fails_less = true;
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert_eq!(at(found(&end)), again, "{broke} {repaired} {again}");
        // Another failure in between says nothing.
        judge.fails_less = false;
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert!(
            [broke, again].contains(&at(found(&end))),
            "{broke} {repaired} {again}"
        );
    }
}

/// A merge of an old branch puts a file back as it was before it was repaired.
#[tokio::test]
async fn a_merge_that_brings_an_old_failure_back_is_the_one() {
    let (history, commits) = History::line(3);
    history.git(&["checkout", "-q", "-b", "old"]);
    let old: Vec<String> = (0..3).map(|n| history.commit(&format!("o{n}"))).collect();
    history.git(&["checkout", "-q", "main"]);
    // m0 repairs it.
    let main: Vec<String> = (0..5).map(|n| history.commit(&format!("m{n}"))).collect();
    history.git(&["merge", "-q", "-m", "merge", "old"]);
    let merge = history.git(&["rev-parse", "HEAD"]);
    let after: Vec<String> = (5..8).map(|n| history.commit(&format!("m{n}"))).collect();
    let repo = history.repo().await;
    // Broken since 1, or from the start.
    for since in [1, 0] {
        for good in [None, Some(main[2].as_str())] {
            let mut judge = rule(|id: &str| {
                let passes = main.iter().chain(&commits[..since]).any(|one| one == id);
                if passes {
                    Verdict::Passes
                } else {
                    Verdict::Fails
                }
            });
            let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
            assert_eq!(found(&end), merge, "{since} {good:?}");
            let Found {
                came_back, passes, ..
            } = broke(&end);
            assert_eq!(came_back.as_ref().unwrap().id, commits[2]);
            assert_eq!(passes.as_ref().unwrap().id, main[4]);
        }
    }
    // It was never repaired: then the merge has nothing to do with it.
    let mut judge = rule(|id: &str| match id == commits[0] {
        true => Verdict::Passes,
        false => Verdict::Fails,
    });
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[1]);
    assert!(old.len() + after.len() == 6 && broke(&end).came_back.is_none());
}

/// What the check says of each commit of a line: from each of these places on it comes out so.
fn since(places: &[(usize, Verdict)]) -> impl Fn(usize) -> Verdict + '_ {
    move |at| {
        let last = places.iter().rfind(|(from, _)| at >= *from);
        last.map_or(Verdict::Passes, |(_, verdict)| *verdict)
    }
}

/// A test that was away for a while, or a script. What broke it may have come meanwhile.
#[tokio::test]
async fn nothing_to_check_on_the_way_is_no_answer() {
    use Verdict::{Fails, Nothing, Passes};
    let (history, commits) = History::line(16);
    let repo = history.repo().await;
    for (places, first, others) in [
        // It had failed before it went.
        (vec![(5, Fails), (9, Nothing), (13, Fails)], 5, 0),
        (vec![(2, Fails), (3, Nothing), (13, Fails)], 2, 0),
        // It passed before it went, and fails since it is there again.
        (vec![(9, Nothing), (13, Fails)], 13, 4),
        // It was there and passed before it broke.
        (vec![(3, Nothing), (6, Passes), (13, Fails)], 13, 0),
        // It came after the good one, broke, and was away for a while.
        (
            vec![
                (0, Nothing),
                (3, Passes),
                (5, Fails),
                (9, Nothing),
                (13, Fails),
            ],
            5,
            0,
        ),
    ] {
        for good in [None, Some(commits[1].as_str())] {
            let comes_out = since(&places);
            let at = |id: &str| commits.iter().position(|one| one == id).unwrap();
            let mut judge = rule(|id: &str| comes_out(at(id)));
            let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
            let found = broke(&end);
            let found = (at(&found.first.id), found.or.count);
            assert_eq!(found, (first, others), "{places:?} {good:?}");
        }
    }
}

/// A random test runs more rounds with `BISECT_ROUNDS`, and others with `BISECT_SEED`.
fn from_env(name: &str, or: u64) -> u64 {
    let given = std::env::var(name).ok();
    given.and_then(|text| text.parse().ok()).unwrap_or(or)
}

/// Lines of commits with any outcomes. What is said of them holds, whatever they are.
#[tokio::test]
async fn whatever_is_said_of_a_line_is_true() {
    use Verdict::{Fails, FailsOtherwise, Nothing, Passes, Unknown};
    let (history, commits) = History::line(48);
    let repo = history.repo().await;
    let place = |id: &str| commits.iter().position(|one| one == id).unwrap();
    // One that did not hold once: what may hold what broke it was not named.
    let places = [
        (15, Unknown),
        (23, Nothing),
        (33, Passes),
        (38, FailsOtherwise),
        (42, Nothing),
        (47, Fails),
    ];
    let comes_out = since(&places);
    let mut judge = rule(|id: &str| comes_out(place(id)));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let Found { or, began, .. } = broke(&end);
    assert_eq!((or.count, place(&began.as_ref().unwrap().id)), (5, 38));
    let (first, rounds) = (from_env("BISECT_SEED", 1), from_env("BISECT_ROUNDS", 40));
    for seed in first..first + rounds {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = |sides: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % sides as u64) as usize
        };
        let mut places: Vec<(usize, Verdict)> = (0..1 + roll(6))
            .map(|_| {
                let verdicts = [Passes, Fails, FailsOtherwise, Nothing, Unknown];
                (roll(47), verdicts[roll(5)])
            })
            .collect();
        places.sort_by_key(|(at, _)| *at);
        places.push((47, Fails));
        let comes_out = since(&places);
        let mut judge = rule(|id: &str| comes_out(place(id)));
        let good = roll(3) == 0;
        let good = good.then(|| commits[roll(40)].as_str());
        let (end, looked) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
        let what = format!("seed {seed} {places:?} {good:?}: {end:?}");
        assert!(judge.asked <= 47, "{}: {what}", judge.asked);
        match &end {
            End::Broke(found) => {
                let Found {
                    first,
                    passes,
                    or,
                    began,
                    ..
                } = &**found;
                let at = place(&first.id);
                assert_eq!(comes_out(at), Fails, "{what}");
                // Just before it, it does not fail so, or nobody can tell.
                let before = comes_out(at - 1);
                assert_ne!(before, Fails, "{what}");
                if or.count == 0 && passes.is_some() {
                    assert!(matches!(before, Passes | FailsOtherwise), "{what}");
                }
                for one in &or.named {
                    let is_tried = looked.iter().any(|look| look.commit.id == one.id);
                    let verdict = comes_out(place(&one.id));
                    let is_open = matches!(verdict, Nothing | Unknown);
                    assert!(is_open || !is_tried, "{what}");
                    assert!(place(&one.id) < at, "{what}");
                }
                if let Some(passes) = passes {
                    let passes = place(&passes.id);
                    assert!(comes_out(passes) == Passes && passes < at, "{what}");
                    // The others are all between the two, and all that is between them is named.
                    if began.is_none() && before != FailsOtherwise {
                        assert_eq!(or.count, at - 1 - passes, "{what}");
                    }
                }
                if let Some(began) = began {
                    let since = place(&began.id);
                    assert_eq!(comes_out(since), FailsOtherwise, "{what}");
                    assert!(since < at, "{what}");
                    assert_ne!(comes_out(since - 1), FailsOtherwise, "{what}");
                    let passed = looked.iter().any(|one| {
                        let is_before = place(&one.commit.id) < at;
                        is_before && one.verdict == Passes
                    });
                    assert_eq!(passes.is_some(), passed, "{what}");
                }
            }
            End::NeverPassed { oldest, before, .. } => {
                let at = place(&oldest.id);
                assert_eq!(comes_out(at), Fails, "{what}");
                let passed = looked.iter().any(|one| {
                    let is_before = place(&one.commit.id) < at;
                    is_before && matches!(one.verdict, Passes | FailsOtherwise)
                });
                assert!(!passed, "{what}");
                match before {
                    Some(before) => {
                        let verdict = comes_out(place(&before.id));
                        assert!(matches!(verdict, Nothing | Unknown), "{what}");
                        assert_eq!(place(&before.id), at - 1, "{what}");
                    }
                    None => assert_eq!(at, 0, "{what}"),
                }
            }
            End::FailsThere(at) => assert_eq!(comes_out(place(&at.id)), Fails, "{what}"),
            other => panic!("{other:?}: {what}"),
        }
    }
}

/// Before there was something to check, before the code it is about, or where it cannot run.
#[tokio::test]
async fn a_check_that_came_later_is_looked_for_where_it_is() {
    let (history, commits) = History::line(60);
    let repo = history.repo().await;
    // It comes out like `before` until `came`, then it passes, and from `broke` on it fails.
    let since = |before: Verdict, came: usize, broke: usize| {
        let commits = &commits;
        move |id: &str| match commits.iter().position(|one| one == id).unwrap() < came {
            true => before,
            false => broken_at(commits, broke)(id),
        }
    };
    let (nothing, otherwise) = (Verdict::Nothing, Verdict::FailsOtherwise);
    for before in [nothing, otherwise, Verdict::Unknown] {
        for (came, broke) in [
            (20, 21),
            (20, 35),
            (31, 32),
            (45, 57),
            (57, 58),
            (58, 59),
            (1, 2),
        ] {
            let mut judge = rule(since(before, came, broke));
            let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
            assert_eq!(found(&end), commits[broke], "{before:?} {came} {broke}");
            assert!(judge.asked <= 18, "{came} {broke}: {}", judge.asked);
        }
    }
    // When it never passed, the commit it came with is named, and the one before that. That says
    // nothing against the commit, unless the check was there and failed in another way.
    for came in [1, 7, 31, 58, 59] {
        for before in [nothing, Verdict::Unknown] {
            let mut judge = rule(since(before, came, came));
            let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
            let End::NeverPassed { oldest, before, .. } = end else {
                panic!("{end:?}")
            };
            assert_eq!(oldest.id, commits[came], "{came}");
            assert_eq!(before.unwrap().id, commits[came - 1], "{came}");
        }
        let mut judge = rule(since(otherwise, came, came));
        let (end, looked) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert_eq!(found(&end), commits[came], "{came}");
        let Found { first, began, .. } = broke(&end);
        assert_eq!(*began, None);
        let before = just_before(first, &looked).unwrap();
        assert_eq!(
            (&before.commit.id, before.verdict),
            (&commits[came - 1], otherwise)
        );
    }
}

/// A suite that was red once for another reason, and a failure that changed its looks.
#[tokio::test]
async fn another_failure_on_the_way_is_not_the_one_that_is_looked_for() {
    use Verdict::{Fails, FailsOtherwise as Otherwise, Passes};
    let (history, commits) = History::line(40);
    let repo = history.repo().await;
    for (places, first, began) in [
        // It was repaired in between.
        (vec![(5, Otherwise), (12, Passes), (30, Fails)], 30, None),
        (vec![(20, Otherwise), (37, Passes), (38, Fails)], 38, None),
        // It never was, and looks different since.
        (vec![(25, Otherwise), (36, Fails)], 36, Some(25)),
        (vec![(12, Otherwise), (13, Fails)], 13, Some(12)),
        // As when a test got another name long after it broke.
        (vec![(2, Otherwise), (36, Fails)], 36, Some(2)),
        (vec![(1, Otherwise), (39, Fails)], 39, Some(1)),
        // For a while something else hid it.
        (vec![(10, Fails), (34, Otherwise), (36, Fails)], 10, None),
    ] {
        let comes_out = since(&places);
        let mut judge = rule(|id: &str| {
            let at = commits.iter().position(|one| one == id);
            comes_out(at.unwrap())
        });
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert_eq!(found(&end), commits[first], "{places:?}");
        let earlier = broke(&end).began.as_ref().map(|commit| &commit.id);
        let began = began.map(|at: usize| &commits[at]);
        assert_eq!(earlier, began, "{places:?}");
        assert!(judge.asked <= 19, "{places:?}: {}", judge.asked);
    }
}

#[tokio::test]
async fn a_check_that_comes_out_in_two_ways_blames_nobody() {
    let (history, commits) = History::line(12);
    let repo = history.repo().await;
    let (passes, fails) = (Verdict::Passes, Verdict::Fails);
    for (again, unsteady) in [
        (vec![fails, passes], None),
        (vec![passes, passes], Some(&commits[7])),
        (vec![fails, fails], Some(&commits[6])),
        // What could not run again says nothing against it.
        (vec![Verdict::Unknown, passes], None),
        (vec![], None),
    ] {
        let mut judge = rule(broken_at(&commits, 7));
        judge.again = Some(again.clone());
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        match unsteady {
            None => assert_eq!(found(&end), commits[7], "{again:?}"),
            Some(id) => assert!(matches!(&end, End::Unsteady(at) if at.id == *id), "{end:?}"),
        }
    }
}

/// It fails now in one way and now in another, on the same files.
#[tokio::test]
async fn a_failure_with_two_looks_is_one_failure() {
    use Verdict::{Fails, FailsOtherwise};
    let (history, commits) = History::line(20);
    let repo = history.repo().await;
    let at = |id: &str| commits.iter().position(|one| one == id).unwrap();
    let says = |id: &str| match at(id) {
        ..=4 => Verdict::Passes,
        5..=13 => FailsOtherwise,
        _ => Fails,
    };
    let ends = |again: Vec<Verdict>| {
        let repo = &repo;
        async move {
            let mut judge = rule(says);
            judge.again = Some(again);
            let mut search = Search::new(repo, &mut judge, &|_| {});
            let (bad, _) = search.begin("HEAD").await.unwrap();
            let end = search.run(None, bad).await.unwrap();
            let looks = search.looked.iter().map(|one| one.verdict);
            (end, search.what_counts.is_some(), looks.collect::<Vec<_>>())
        }
    };
    // It looks as if something else had begun at 14.
    let (end, any_failure, _) = ends(vec![Fails, FailsOtherwise]).await;
    assert_eq!((found(&end), any_failure), (commits[14].as_str(), false));
    // But run once more, either of them fails as the other one did.
    for again in [vec![FailsOtherwise, FailsOtherwise], vec![Fails, Fails]] {
        let (end, any_failure, looks) = ends(again).await;
        assert_eq!((found(&end), any_failure), (commits[5].as_str(), true));
        assert!(!looks.contains(&FailsOtherwise));
        assert_eq!(broke(&end).began, None);
    }
}

/// What was named as good is on another branch, as a release is.
#[tokio::test]
async fn a_good_commit_beside_the_way_is_taken_where_the_ways_part() {
    let (history, commits) = History::line(5);
    history.git(&["checkout", "-q", "-b", "release"]);
    history.commit("r1");
    history.git(&["tag", "v1.0"]);
    history.git(&["checkout", "-q", "main"]);
    let more: Vec<String> = (5..12).map(|n| history.commit(&format!("c{n}"))).collect();
    let commits = [commits, more].concat();
    let repo = history.repo().await;
    let ends = |place: usize| {
        let (repo, commits) = (&repo, &commits);
        async move {
            let mut judge = rule(broken_at(commits, place));
            let mut search = Search::new(repo, &mut judge, &|_| {});
            let (bad, _) = search.begin("HEAD").await.unwrap();
            let end = search.run(Some("v1.0"), bad).await.unwrap();
            (end, search.parted.clone(), search.looked.len())
        }
    };
    let (end, parted, looked) = ends(9).await;
    assert_eq!(found(&end), commits[9]);
    let (named, parted) = parted.unwrap();
    assert_eq!((named.subject.as_str(), &parted.id), ("r1", &commits[4]));
    assert!(looked <= 5, "{looked}");
    // It was repaired on the release alone.
    let (end, ..) = ends(3).await;
    assert!(
        matches!(&end, End::FailsThere(at) if at.id == commits[4]),
        "{end:?}"
    );
    // Two histories that have nothing in common.
    history.git(&["checkout", "-q", "--orphan", "other"]);
    history.commit("o1");
    let mut judge = rule(|_: &str| Verdict::Fails);
    let error = search(&repo, &mut judge, Some("v1.0"), "HEAD").await;
    let error = error.unwrap_err();
    assert!(error.contains(" (r1) is not in the history of "), "{error}");
}

/// What broke it is on a branch from before the test came, where nobody can see it.
#[tokio::test]
async fn a_branch_without_the_test_is_named_beside_its_merge() {
    let (history, commits) = History::line(3);
    history.git(&["checkout", "-q", "-b", "feature"]);
    let feature: Vec<String> = (0..4).map(|n| history.commit(&format!("f{n}"))).collect();
    history.git(&["checkout", "-q", "main"]);
    // The test comes with m0.
    let main: Vec<String> = (0..4).map(|n| history.commit(&format!("m{n}"))).collect();
    history.git(&["merge", "-q", "-m", "merge", "feature"]);
    let merge = history.git(&["rev-parse", "HEAD"]);
    history.commit("m4");
    let repo = history.repo().await;
    for good in [None, Some(commits[0].as_str()), Some(main[1].as_str())] {
        let mut judge = rule(|id: &str| {
            let is_before = commits.iter().chain(&feature).any(|one| one == id);
            match (is_before, main.iter().any(|one| one == id)) {
                (true, _) => Verdict::Nothing,
                (_, true) => Verdict::Passes,
                _ => Verdict::Fails,
            }
        });
        let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
        let Found {
            first, or, passes, ..
        } = broke(&end);
        assert_eq!(first.id, merge, "{good:?}");
        assert_eq!(passes.as_ref().unwrap().id, main[3], "{good:?}");
        let mut named: Vec<&str> = or.named.iter().map(|one| one.subject.as_str()).collect();
        named.sort_unstable();
        assert_eq!(named, ["f0", "f1", "f2", "f3"], "{good:?}");
    }
}

#[tokio::test]
async fn a_clone_without_its_history_is_told() {
    let (history, commits) = History::line(9);
    let dir = tempfile::tempdir().unwrap();
    let from = format!("file://{}", history.dir.path().display());
    let into = dir.path().join("clone");
    history.git(&["clone", "-q", "--depth", "3", &from, into.to_str().unwrap()]);
    let repo = Repo::open(&into).await.unwrap();
    let mut judge = rule(|_: &str| Verdict::Fails);
    let (end, looked) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let End::NeverPassed {
        oldest, is_shallow, ..
    } = end
    else {
        panic!("{end:?}")
    };
    assert_eq!(
        (oldest.id, is_shallow, looked.len()),
        (commits[6].clone(), true, 3)
    );
    // The oldest one it has names a parent that is not there. What it changed, nobody can say.
    let first = repo.commit("HEAD~2").await.unwrap();
    assert_eq!(first.parents, [commits[5].clone()]);
    let about = repo.about(&first).await.unwrap();
    assert_eq!((about.author.as_str(), about.files_count), ("Jane Doe", 0));
}

/// Histories with branches and merges, and any commit that broke it.
#[tokio::test]
async fn any_history_gives_the_commit_that_broke_it() {
    let (first, rounds) = (from_env("BISECT_SEED", 1), from_env("BISECT_ROUNDS", 12));
    for seed in first..first + rounds {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = |sides: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % sides as u64) as usize
        };
        let history = History::new();
        let mut commits = vec![history.commit("start")];
        let mut branches = vec!["main".to_string()];
        for n in 0..12 + roll(20) {
            let on = branches[roll(branches.len())].clone();
            history.git(&["checkout", "-q", &on]);
            match roll(5) {
                0 if branches.len() < 4 => {
                    let new = format!("b{n}");
                    history.git(&["checkout", "-q", "-b", &new]);
                    branches.push(new);
                    commits.push(history.commit(&format!("c{n}")));
                }
                1 => {
                    let from = branches[roll(branches.len())].clone();
                    if !history.leads_to(&from, "HEAD") {
                        history.git(&["merge", "-q", "-m", &format!("merge {n}"), &from]);
                        commits.push(history.git(&["rev-parse", "HEAD"]));
                    }
                }
                _ => commits.push(history.commit(&format!("c{n}"))),
            }
        }
        history.git(&["checkout", "-q", "main"]);
        let head = history.git(&["rev-parse", "HEAD"]);
        let leads_here = |commit: &&String| history.leads_to(commit, &head);
        let here: Vec<&String> = commits.iter().skip(1).filter(leads_here).collect();
        if here.is_empty() {
            continue;
        }
        let culprit = here[roll(here.len())];
        // What it is about came with that commit, or with one before it.
        let leads_there = |commit: &&&String| history.leads_to(commit, culprit);
        let before: Vec<&&String> = here.iter().filter(leads_there).collect();
        let came = before[roll(before.len())];
        let without = [Verdict::Nothing, Verdict::FailsOtherwise, Verdict::Passes][roll(3)];
        // It fails where all of that commit's files are: wherever the commit went. For a merge
        // that may be another one of the same two.
        let files = |id: &str| -> HashSet<String> {
            let files = history.git(&["ls-tree", "--name-only", id]);
            files.lines().map(str::to_string).collect()
        };
        let bad_files = files(culprit);
        let came_with = files(came);
        let is_broken = |id: &str| files(id).is_superset(&bad_files);
        // On the files of some of them it cannot run.
        let tree = |id: &str| history.git(&["rev-parse", &format!("{id}^{{tree}}")]);
        let mut unknown: HashSet<String> = HashSet::new();
        if roll(3) == 0 {
            unknown.extend((0..1 + roll(6)).map(|_| tree(&commits[roll(commits.len())])));
            unknown.remove(&tree(&head));
        }
        let says = |id: &str| match (is_broken(id), files(id).is_superset(&came_with)) {
            _ if !unknown.is_empty() && unknown.contains(&tree(id)) => Verdict::Unknown,
            (true, _) => Verdict::Fails,
            (false, true) => Verdict::Passes,
            (false, false) => without,
        };
        let is_open = |id: &str| matches!(says(id), Verdict::Unknown | Verdict::Nothing);
        let mut judge = rule(says);
        let repo = history.repo().await;
        let good = [None, Some(commits[0].as_str())][roll(2)];
        let (end, looked) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
        let culprit = repo.commit(culprit).await.unwrap();
        let none = Others::default();
        let (first, or) = match &end {
            End::Broke(found) => (&found.first, &found.or),
            End::NeverPassed { oldest, .. } => {
                let passes = |one: &Looked| {
                    let leads_there = history.leads_to(&one.commit.id, &oldest.id);
                    leads_there && one.verdict == Verdict::Passes
                };
                assert!(!looked.iter().any(passes), "seed {seed}: {end:?}");
                (oldest, &none)
            }
            _ => panic!("seed {seed}: {end:?}"),
        };
        assert_eq!(says(&first.id), Verdict::Fails, "seed {seed}: {end:?}");
        // On each of the ones before it, it does not fail, or nobody can tell.
        for parent in first.parents.iter().filter(|parent| !is_open(parent)) {
            assert!(!is_broken(parent), "seed {seed}: {end:?}");
        }
        // Those that may be it as well could not be checked, or lie between such.
        for one in &or.named {
            let is_tried = looked.iter().any(|look| look.commit.id == one.id);
            assert!(!is_tried || is_open(&one.id), "seed {seed}: {end:?}");
        }
        let is_named = first.id == culprit.id || or.named.iter().any(|one| one.id == culprit.id);
        let has_more = or.count > or.named.len();
        // It may have failed before those on which it could not run, and nobody looked there.
        let is_seen = matches!(end, End::Broke(_)) || unknown.is_empty();
        if culprit.parents.len() == 1 && is_seen {
            let looked: Vec<String> = looked.iter().map(Looked::line).collect();
            let culprit = culprit.text();
            let looked = looked.join("\n");
            assert!(
                is_named || has_more,
                "seed {seed}: {culprit}\n{looked}\n{end:?}"
            );
        }
        if unknown.is_empty() && first.parents.len() == 1 {
            assert_eq!(or.count, 0, "seed {seed}: {or:?}");
        }
        let count = judge.ids.len();
        judge.ids.sort();
        judge.ids.dedup();
        assert_eq!(judge.ids.len(), count, "seed {seed}: one was asked twice");
    }
}
