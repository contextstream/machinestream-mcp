//! The search, on real repositories in temporary folders and with a judge that knows the answer.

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
    known: HashMap<String, Known>,
    asked: usize,
    /// Of which commits, without those it was asked for once more.
    ids: Vec<String>,
    /// What it says when it is asked once more; of the first commit first.
    again: Option<Vec<Verdict>>,
}

impl<F: Fn(&str) -> Verdict + Send> Rule<F> {
    fn looked(&self, commit: &Commit, verdict: Verdict) -> Looked {
        let spec = CheckSpec {
            command: "fixture".to_string(),
            cwd: None,
        };
        Looked {
            commit: commit.clone(),
            verdict,
            why: (!matches!(verdict, Verdict::Passes | Verdict::Fails))
                .then(|| "it has none".into()),
            run_id: Some(format!("run-{}", self.asked)),
            exit: None,
            result: Some(Box::new(check::not_signed_in(&spec))),
        }
    }
}

impl<F: Fn(&str) -> Verdict + Send> Judge for &mut Rule<F> {
    fn known(&self, tree: &str) -> Option<Known> {
        self.known.get(tree).cloned()
    }

    async fn judge(&mut self, commit: &Commit) -> Result<Looked, String> {
        self.asked += 1;
        self.ids.push(commit.id.clone());
        Ok(self.looked(commit, (self.says)(&commit.id)))
    }

    fn begins_with(&mut self, looked: &Looked) {
        assert_eq!(looked.verdict, Verdict::Fails);
    }

    async fn again(&mut self, commits: &[Commit]) -> Result<Vec<Looked>, String> {
        let said = |(at, commit): (usize, &Commit)| {
            let verdict = match &self.again {
                Some(again) => *again.get(at)?,
                None => (self.says)(&commit.id),
            };
            Some(self.looked(commit, verdict))
        };
        Ok(commits.iter().enumerate().filter_map(said).collect())
    }
}

fn rule<F: Fn(&str) -> Verdict>(says: F) -> Rule<F> {
    Rule {
        says,
        known: HashMap::new(),
        asked: 0,
        ids: Vec::new(),
        again: None,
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
    let mut search = Search::new(repo, judge, &|_, _| {});
    let end = search.run(good, bad).await?;
    Ok((end, search.looked))
}

/// The commit that was found.
fn found(end: &End) -> &str {
    match end {
        End::Broke { first, or, .. } => {
            assert!(or.is_empty(), "{or:?}");
            &first.id
        }
        other => panic!("{other:?}"),
    }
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
            // 40 commits are cut in two six times, after the ways to both ends.
            assert!(judge.asked <= 13, "{place}: {} times", judge.asked);
        }
    }
    let mut judge = rule(broken_at(&commits, 20));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let End::Broke { about, first, .. } = end else {
        panic!("{end:?}")
    };
    assert_eq!((about.author.as_str(), about.files_count), ("Jane Doe", 1));
    assert_eq!(
        (about.files, first.subject),
        (vec!["c20".to_string()], "c20".to_string())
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
    // A commit that did not lead here says nothing of what broke it.
    let mut judge = rule(broken_at(&commits, 3));
    for good in [&commits[11], &commits[8]] {
        let error = search(&repo, &mut judge, Some(good), &commits[8])
            .await
            .unwrap_err();
        assert!(error.contains(" is not in the history of "), "{error}");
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
    let tree = |at: usize| history.git(&["rev-parse", &format!("{}^{{tree}}", commits[at])]);
    let mut judge = rule(broken_at(&commits, 50));
    let known = |verdict| Known {
        verdict,
        why: None,
        run_id: "before".to_string(),
        exit: 1,
    };
    judge.known.insert(tree(63), known(Verdict::Fails));
    judge.known.insert(tree(48), known(Verdict::Passes));
    judge.known.insert(tree(10), known(Verdict::Passes));
    let (end, looked) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[50]);
    // From the newest that is known to pass on: 15 commits are left.
    assert!(judge.asked <= 4, "{} times", judge.asked);
    let from_before = looked
        .iter()
        .filter(|one| one.run_id.as_deref() == Some("before"));
    assert_eq!(from_before.count(), 2);
    // When both ends are known, nothing is left to ask.
    judge.known.insert(tree(50), known(Verdict::Fails));
    judge.known.insert(tree(57), known(Verdict::Fails));
    judge.known.insert(tree(49), known(Verdict::Passes));
    judge.asked = 0;
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!((found(&end), judge.asked), (commits[50].as_str(), 0));
    // Two commits with the same files are one.
    history.git(&["commit", "-q", "--allow-empty", "-m", "nothing"]);
    let mut judge = rule(|id: &str| match id == commits[63] {
        true => panic!("{id} has the files of the one after it"),
        false => broken_at(&commits[..63], 63)(id),
    });
    judge.known.insert(tree(63), known(Verdict::Fails));
    judge.again = Some(vec![Verdict::Fails, Verdict::Passes]);
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[63]);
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
    // Away from the place it changes nothing.
    let mut judge = rule(without(vec![3, 12, 13], 18));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    assert_eq!(found(&end), commits[18]);
    // Just before it, nobody can say which of them it was.
    let mut judge = rule(without(vec![16, 17], 18));
    let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
    let End::Broke { first, or, .. } = &end else {
        panic!("{end:?}")
    };
    assert_eq!(first.id, commits[18]);
    let mut also: Vec<&str> = or.iter().map(|commit| commit.subject.as_str()).collect();
    also.sort_unstable();
    assert_eq!(also, ["c16", "c17"]);
    // With too many of them there is no end to it.
    let mut judge = rule(without((2..22).collect(), 23));
    let (end, _) = search(&repo, &mut judge, Some(&commits[0]), "HEAD")
        .await
        .unwrap();
    assert!(matches!(end, End::Narrowed { .. }), "{end:?}");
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
            assert!(judge.asked <= 16, "{came} {broke}: {}", judge.asked);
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
        let End::Broke { first, began, .. } = &end else {
            unreachable!()
        };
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
    // From each of these on it comes out so.
    for (since, first, began) in [
        // It was repaired in between.
        (vec![(5, Otherwise), (12, Passes), (30, Fails)], 30, None),
        (vec![(20, Otherwise), (37, Passes), (38, Fails)], 38, None),
        // It never was, and looks different since.
        (vec![(25, Otherwise), (36, Fails)], 36, Some(25)),
        (vec![(12, Otherwise), (13, Fails)], 13, Some(12)),
        // For a while something else hid it.
        (vec![(10, Fails), (34, Otherwise), (36, Fails)], 10, None),
    ] {
        let comes_out = |id: &str| {
            let at = commits.iter().position(|one| one == id).unwrap();
            let last = since.iter().rfind(|(from, _)| at >= *from);
            last.map_or(Passes, |(_, verdict)| *verdict)
        };
        let mut judge = rule(comes_out);
        let (end, _) = search(&repo, &mut judge, None, "HEAD").await.unwrap();
        assert_eq!(found(&end), commits[first], "{since:?}");
        let End::Broke { began: earlier, .. } = end else {
            unreachable!()
        };
        let earlier = earlier.map(|commit| commit.id);
        assert_eq!(
            earlier,
            began.map(|at: usize| commits[at].clone()),
            "{since:?}"
        );
        assert!(judge.asked <= 16, "{since:?}: {}", judge.asked);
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
}

/// Histories with branches and merges, and any commit that broke it.
///
/// `BISECT_ROUNDS` runs more of it, `BISECT_SEED` starts at another place.
#[tokio::test]
async fn any_history_gives_the_commit_that_broke_it() {
    let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let rounds: u64 = number("BISECT_ROUNDS").unwrap_or(12);
    let first: u64 = number("BISECT_SEED").unwrap_or(1);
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
        let mut judge = rule(
            |id: &str| match (is_broken(id), files(id).is_superset(&came_with)) {
                (true, _) => Verdict::Fails,
                (false, true) => Verdict::Passes,
                (false, false) => without,
            },
        );
        let repo = history.repo().await;
        let good = [None, Some(commits[0].as_str())][roll(2)];
        let (end, _) = search(&repo, &mut judge, good, "HEAD").await.unwrap();
        let first = match &end {
            End::Broke { first, or, .. } => {
                assert!(or.is_empty(), "seed {seed}: {or:?}");
                first
            }
            End::NeverPassed { oldest, .. } if without == Verdict::Nothing => oldest,
            _ => panic!("seed {seed}: {end:?}"),
        };
        let parents_pass = !first.parents.iter().any(|parent| is_broken(parent));
        assert!(is_broken(&first.id) && parents_pass, "seed {seed}: {end:?}");
        let culprit = repo.commit(culprit).await.unwrap();
        if culprit.parents.len() == 1 {
            assert_eq!(first.id, culprit.id, "seed {seed}");
        }
        let count = judge.ids.len();
        judge.ids.sort();
        judge.ids.dedup();
        assert_eq!(judge.ids.len(), count, "seed {seed}: one was asked twice");
    }
}

fn commit(id: &str, subject: &str, parent: &str) -> Commit {
    Commit {
        id: id.repeat(40),
        tree: format!("tree of {id}"),
        parents: vec![parent.repeat(40)],
        subject: subject.to_string(),
    }
}

#[test]
fn a_report_leads_with_the_commit_and_says_the_next_step() {
    let looked = |commit: Commit, verdict| Looked {
        commit,
        verdict,
        why: None,
        run_id: Some("20260101-000000-abcd".to_string()),
        exit: None,
        result: None,
    };
    let now = Utc::now();
    let first = commit("b", "Add taxes", "a");
    let mut report = Report {
        command: "cargo test".to_string(),
        cwd: "api".to_string(),
        with: vec!["api/tests/tax.rs".to_string()],
        again: vec![looked(first.clone(), Verdict::Fails)],
        changed: Vec::new(),
        new_tests: Vec::new(),
        nothing: None,
        looked: vec![
            looked(commit("c", "Add \u{1b}[31mred", "b"), Verdict::Fails),
            looked(commit("a", "Start", "0"), Verdict::Passes),
            looked(first.clone(), Verdict::Fails),
        ],
        end: End::Broke {
            first,
            about: About {
                author: "Jane Doe".to_string(),
                at: (now - chrono::Duration::hours(50)).to_rfc3339(),
                files: vec!["src/lib.rs".to_string()],
                files_count: 3,
            },
            or: Vec::new(),
            began: None,
        },
        output: Some(("left: 5\nright: 6".to_string(), 40)),
        patch: Some((
            "-    prices.sum()\n+    prices.skip(1).sum()".to_string(),
            2,
        )),
        took: Duration::from_millis(2100),
    };
    let said = report.text(Reader::Agent, now);
    assert_eq!(
        said,
        "bbbbbbbbbb (Add taxes) is the first commit on which `cargo test` in api fails.\n\
         \x20 Jane Doe, 2 d ago\n\
         \x20 src/lib.rs\n\
         \x20 and 2 more files\n\
         It passes on aaaaaaaaaa (Start). Run again on the first, it failed again.\n\
         Its output there (2 of 40 lines):\n\
         \x20 left: 5\n\
         \x20 right: 6\n\
         Run 20260101-000000-abcd.\n\
         What it changed:\n\
         -    prices.sum()\n\
         +    prices.skip(1).sum()\n\n\
         Onto each commit went, as it is in the checkout: api/tests/tax.rs.\n\
         Looked at:\n\
         \x20 fails   cccccccccc (Add ?[31mred), known\n\
         \x20 passes  aaaaaaaaaa (Start), known\n\
         \x20 fails   bbbbbbbbbb (Add taxes), known\n\
         3 commits in 2.1 s, 3 of them without a run. The checkout was not touched.\n\
         Next: Fix it in the files as they are now, and run the check again."
    );
    assert!(report
        .text(Reader::Person, now)
        .ends_with("\nNext: git show bbbbbbbbbb"));
    // A long one is cut, and then there is more to read.
    report.patch = Some(("+ one line".to_string(), 900));
    let said = report.text(Reader::Agent, now);
    assert!(
        said.contains("\nWhat it changed (1 of 900 lines):\n+ one line\n"),
        "{said}"
    );
    let next = "\nNext: Read all that it changed with `git show bbbbbbbbbb`. Fix it in the files";
    assert!(said.contains(next), "{said}");
    let structured = report.structured();
    assert_eq!(structured["outcome"], "found");
    assert_eq!(structured["first_failing"]["subject"], "Add taxes");
    assert_eq!(structured["last_passing"]["subject"], "Start");
    // Every field is described.
    let known = &schema()["properties"];
    for key in structured.as_object().unwrap().keys() {
        assert!(known.get(key).is_some(), "{key}");
    }

    // The other ways it may end.
    let mut never = looked(commit("9", "Before", "8"), Verdict::Nothing);
    never.why = Some("it has no api".to_string());
    report.looked.push(never);
    report.with.clear();
    report.end = End::NeverPassed {
        oldest: commit("a", "Start", "9"),
        before: Some(commit("9", "Before", "8")),
        is_shallow: false,
    };
    let said = report.text(Reader::Agent, now);
    assert!(
        said.starts_with(
            "`cargo test` in api fails on every commit that was looked at, back to aaaaaaaaaa (Start).\n\
             Before that, on 9999999999 (Before), there was nothing to check yet: it has no api.\nLooked at:\n"
        ),
        "{said}"
    );
    assert!(
        said.contains("\n  nothing 9999999999 (Before): it has no api\n"),
        "{said}"
    );
    assert!(
        said.contains("\nNext: To look further back, put what the older commits lack onto"),
        "{said}"
    );
    // It failed in another way before.
    report.looked[1] = Looked {
        why: Some("error[E0432]: unresolved import `shop::tax`".to_string()),
        ..looked(commit("a", "Start", "9"), Verdict::FailsOtherwise)
    };
    report.end = End::Broke {
        first: commit("b", "Add taxes", "a"),
        about: About::default(),
        or: vec![commit("e", "Move", "d")],
        began: Some(commit("a", "Start", "9")),
    };
    let said = report.text(Reader::Person, now);
    for part in [
        "bbbbbbbbbb (Add taxes) is the first commit on which it fails like this.\n",
        "\nOn the one before it, aaaaaaaaaa (Start), it fails in another way: error[E0432]: unresolved import `shop::tax`. Run again on the first, it failed again.\n",
        "\nIt had passed until aaaaaaaaaa (Start), and failed in another way from there on: error[E0432]",
        "\nIt could not run on these, so what broke it may be in one of them: eeeeeeeeee (Move).\n",
    ] {
        assert!(said.contains(part), "{part:?}\n{said}");
    }
    let structured = report.structured();
    assert_eq!(structured["failed_otherwise_since"]["subject"], "Start");
    assert_eq!(structured["looked_at"][1]["outcome"], "fails_otherwise");
    report.end = End::Unsteady(commit("b", "Add taxes", "a"));
    assert_eq!(report.structured()["outcome"], "unsteady");
    report.changed = vec!["api/tests/tax.rs".to_string()];
    report.end = End::Passes(commit("c", "Red", "b"));
    let said = report.text(Reader::Person, now);
    assert!(
        said.contains("\nNext: api/tests/tax.rs is not in your checkout as it is in the commit."),
        "{said}"
    );
}
