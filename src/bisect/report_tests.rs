use super::*;
use crate::green::About;

fn commit(id: &str, subject: &str, parent: &str) -> Commit {
    Commit {
        id: id.repeat(40),
        tree: format!("tree of {id}"),
        parents: vec![parent.repeat(40)],
        subject: subject.to_string(),
    }
}

fn looked(commit: Commit, verdict: Verdict) -> Looked {
    Looked {
        commit,
        verdict,
        why: None,
        fails_less: false,
        run_id: Some("20260101-000000-abcd".to_string()),
        exit: None,
        result: None,
        runs: 2,
        was_other: false,
    }
}

/// Of a search that found `b`, by a run on it and one on `a`.
fn report(now: DateTime<Utc>) -> Report {
    let first = commit("b", "Add taxes", "a");
    let start = commit("a", "Start", "0");
    let once_more = |commit: &Commit, verdict| looked(commit.clone(), verdict);
    Report {
        command: "cargo test".to_string(),
        cwd: "api".to_string(),
        with: vec!["api/tests/tax.rs".to_string()],
        again: vec![
            once_more(&first, Verdict::Fails),
            once_more(&start, Verdict::Passes),
        ],
        without: None,
        parted: None,
        what_counts: None,
        changed: Vec::new(),
        own_tests: Vec::new(),
        as_committed: false,
        nothing: None,
        stopped: None,
        looked: vec![
            looked(commit("c", "Add \u{1b}[31mred", "b"), Verdict::Fails),
            looked(start.clone(), Verdict::Passes),
            looked(first.clone(), Verdict::Fails),
        ],
        end: End::Broke(Box::new(Found {
            first,
            about: About {
                author: "Jane Doe".to_string(),
                at: (now - chrono::Duration::hours(50)).to_rfc3339(),
                files: vec!["src/lib.rs".to_string()],
                files_count: 3,
            },
            passes: Some(start),
            or: Others::default(),
            began: None,
            came_back: None,
        })),
        output: Some(("left: 5\nright: 6".to_string(), 40)),
        patch: Some((
            "-    prices.sum()\n+    prices.skip(1).sum()".to_string(),
            2,
        )),
        took: Duration::from_millis(2100),
    }
}

#[test]
fn a_report_leads_with_the_commit_and_says_the_next_step() {
    let now = Utc::now();
    let mut report = report(now);
    let said = report.text(Reader::Agent, now);
    assert_eq!(
        said,
        "bbbbbbbbbb (Add taxes) is the first commit on which `cargo test` in api fails.\n\
         \x20 Jane Doe, 2 d ago\n\
         \x20 src/lib.rs\n\
         \x20 and 2 more files\n\
         It passes on aaaaaaaaaa (Start). Run again on both, it came out the same.\n\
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
    let last_line = |report: &Report| {
        let said = report.text(Reader::Person, now);
        said.lines().last().unwrap().to_string()
    };
    assert_eq!(last_line(&report), "Next: git show bbbbbbbbbb");
    // A long one is cut, and then there is more to read.
    report.patch = Some(("+ one line".to_string(), 900));
    let said = report.text(Reader::Agent, now);
    for part in [
        "\nWhat it changed (1 of 900 lines):\n+ one line\n",
        "\nNext: Read all that it changed with `git show bbbbbbbbbb`. Fix it in the files",
    ] {
        assert!(said.contains(part), "{part:?}\n{said}");
    }
    let structured = report.structured();
    assert_eq!(structured["outcome"], "found");
    assert_eq!(structured["first_failing"]["subject"], "Add taxes");
    assert_eq!(structured["last_passing"]["subject"], "Start");
    assert_eq!(structured["made_sure"], true);
    // Every field is described.
    let known = &schema()["properties"];
    for key in structured.as_object().unwrap().keys() {
        assert!(known.get(key).is_some(), "{key}");
    }
    // `git show` has nothing to say of what a merge brought.
    if let End::Broke(found) = &mut report.end {
        found.first.parents.push("d".repeat(40));
    }
    let next = "Next: git diff bbbbbbbbbb^ bbbbbbbbbb";
    assert_eq!(last_line(&report), next);
}

/// What it says of how sure it is, by the runs there were.
#[test]
fn a_report_says_how_sure_it_is() {
    let now = Utc::now();
    let says = |change: &dyn Fn(&mut Report)| {
        let mut report = report(now);
        change(&mut report);
        let is_sure = report.structured()["made_sure"].as_bool().unwrap();
        let said = report.text(Reader::Person, now);
        let line = said.lines().find(|line| line.starts_with("It passes on "));
        (line.unwrap().to_string(), is_sure)
    };
    let start = "It passes on aaaaaaaaaa (Start).";
    let same = " Run again on both, it came out the same";
    assert_eq!(says(&|_| {}), (format!("{start}{same}."), true));
    let known = " It came out so more than once.";
    let nothing_ran = says(&|report| report.again.clear());
    assert_eq!(nothing_ran, (format!("{start}{known}"), true));
    let not_again = " It could not run once more, to make sure.";
    let once = says(&|report| {
        report.again.clear();
        report.looked[2].runs = 1;
    });
    assert_eq!(once, (format!("{start}{not_again}"), false));
    let unsteady = says(&|report| {
        report.looked[2].was_other = true;
        report.looked[2].runs = 4;
    });
    let but = " each time, though before this search it had also come out the other way.";
    assert_eq!(unsteady, (format!("{start}{same}{but}"), true));
    let one = says(&|report| drop(report.again.pop()));
    assert_eq!(one.0, format!("{start} Run again, it came out the same."));
    // It passes where it had nothing to do.
    let none = says(&|report| report.looked[1].why = Some("no test ran".into()));
    let but = "It passes on aaaaaaaaaa (Start), but no test ran there.";
    assert_eq!(none.0, format!("{but}{same}."));
}

#[test]
fn a_report_says_how_else_it_ended() {
    let now = Utc::now();
    let has = |said: &str, parts: &[&str]| {
        for part in parts {
            assert!(said.contains(part), "{part:?}\n{said}");
        }
    };
    let mut report = report(now);
    let mut never = looked(commit("9", "Before", "8"), Verdict::Nothing);
    never.why = Some("it has no api".to_string());
    report.looked.push(never);
    report.with.clear();
    report.end = End::NeverPassed {
        oldest: commit("a", "Start", "9"),
        before: Some(commit("9", "Before", "8")),
        is_shallow: false,
    };
    // It passes on a commit beside those.
    has(
        &report.text(Reader::Person, now),
        &["`cargo test` in api fails on aaaaaaaaaa (Start), and no commit before that was found that it passes on. It passes on aaaaaaaaaa (Start), which did not lead there.\n"],
    );
    report.looked[1].verdict = Verdict::Fails;
    let said = report.text(Reader::Agent, now);
    let start = "`cargo test` in api fails on every commit that was looked at, back to aaaaaaaaaa (Start).\n\
         Before that, on 9999999999 (Before), there was nothing to check: it has no api.\n\
         Its output there (2 of 40 lines):\n";
    assert!(said.starts_with(start), "{said}");
    has(
        &said,
        &[
            "\n  nothing 9999999999 (Before): it has no api\n",
            "\nNext: To look further back, put what the older commits lack onto each of them with `with`: the test's own file, for example.",
        ],
    );
    has(
        &report.text(Reader::Person, now),
        &["onto each of them: --with and the test's own file, for example."],
    );
    // The new tests went along by themselves.
    let mut without = looked(commit("c", "Red", "b"), Verdict::Passes);
    let new = vec!["api/tests/tax.rs".to_string()];
    report.without = Some((new.clone(), Box::new(without.clone())));
    report.with = new.clone();
    has(
        &report.text(Reader::Agent, now),
        &[
            "\nOnto each commit went, as it is in the checkout: api/tests/tax.rs. Without that, the check passes.\n",
            "\nNext: No commit was found that passes with the tests that are not committed. When they are about something else that is not, no commit broke it",
        ],
    );
    without.verdict = Verdict::Fails;
    report.without = Some((new, Box::new(without)));
    has(
        &report.text(Reader::Agent, now),
        &[" Without that, there is nothing to check.\n"],
    );
    report.with.push("pin.toml".to_string());
    has(
        &report.text(Reader::Agent, now),
        &[": api/tests/tax.rs, pin.toml. Without api/tests/tax.rs, there is nothing to check.\n"],
    );
    report.without = None;

    // It failed in another way before.
    report.looked[1] = Looked {
        why: Some("error[E0432]: unresolved import `shop::tax`".to_string()),
        ..looked(commit("a", "Start", "9"), Verdict::FailsOtherwise)
    };
    let end = |passes: Option<Commit>, began: Option<Commit>| {
        let or = Others {
            named: vec![commit("e", "Move", "d")],
            count: 3,
            untried: 2,
        };
        End::Broke(Box::new(Found {
            first: commit("b", "Add taxes", "a"),
            about: About::default(),
            passes,
            or,
            began,
            came_back: None,
        }))
    };
    let older = commit("7", "Older", "6");
    report.looked.push(looked(older.clone(), Verdict::Passes));
    report.end = end(Some(older.clone()), Some(commit("a", "Start", "9")));
    let said = report.text(Reader::Person, now);
    has(&said, &[
        "bbbbbbbbbb (Add taxes) is the first commit on which it fails like this.\n",
        "\nOn the one before it, aaaaaaaaaa (Start), it fails in another way: error[E0432]: unresolved import `shop::tax`. It had passed until aaaaaaaaaa (Start), and failed in another way from there on: error[E0432]: unresolved import `shop::tax`. Run again on both, it came out the same.\n",
        "\nIt could not be checked on these, so what broke it may be in one of them: eeeeeeeeee (Move); and 2 more. 2 of them were not tried, as they lie between others of them.\n",
        "\nNext: git show bbbbbbbbbb, and git show aaaaaaaaaa",
    ]);
    has(
        &report.text(Reader::Agent, now),
        &["\nNext: What broke it may be older: read `git show aaaaaaaaaa` as well. Fix it in"],
    );
    let structured = report.structured();
    assert_eq!(structured["failed_otherwise_since"]["subject"], "Start");
    assert_eq!(structured["looked_at"][1]["outcome"], "fails_otherwise");
    assert_eq!(structured["could_also_be_count"], 3);
    // Nobody knows of a commit that it passes on.
    report.end = end(None, None);
    has(
        &report.text(Reader::Person, now),
        &["unresolved import `shop::tax`. No commit was found that it passes on. Run again"],
    );
    report.end = end(None, Some(commit("a", "Start", "9")));
    has(
        &report.text(Reader::Person, now),
        &["`shop::tax`. It had failed in another way since aaaaaaaaaa (Start) already, and no commit before that was found that it passes on: error[E0432]: unresolved import `shop::tax`. Run again"],
    );
    // A test of one's own that is not committed is not forgotten in silence.
    report.own_tests = vec!["api/tests/cart.rs".to_string()];
    has(
        &report.text(Reader::Agent, now),
        &["\nThese tests are not committed as they are in the checkout, and had no part in it: api/tests/cart.rs. To look with one of them on each commit, name it in `with`.\n"],
    );
    report.own_tests.clear();
    // Any failure counts, and the search went from where two ways parted.
    report.what_counts = Some("any failure");
    if let End::Broke(found) = &mut report.end {
        found.came_back = Some(commit("6", "Older still", "4"));
    }
    report.stopped = Some(5);
    report.parted = Some((commit("5", "Release", "4"), older));
    has(
        &report.text(Reader::Agent, now),
        &[
            "\nWhat it merged fails too, since 6666666666 (Older still) or an older one, though that had been repaired here.\n",
            "\nIt fails in more than one way on the same files, so any failure counted.\n",
            "\nHow it fails: its time limit of 5 s stopped it.\n",
            "\n5555555555 (Release) did not lead here, so the search went from where the two ways parted: 7777777777 (Older).\n",
        ],
    );

    report.end = End::Unsteady(commit("b", "Add taxes", "a"));
    assert_eq!(report.structured()["outcome"], "unsteady");
    report.end = End::Passes(commit("c", "Red", "b"));
    has(
        &report.text(Reader::Person, now),
        &["`cargo test` in api passes on cccccccccc (Red), so no commit broke it.\n"],
    );
    report.as_committed = true;
    has(
        &report.text(Reader::Person, now),
        &["\nNext: Your checkout holds nothing that is not committed. So when it fails there,"],
    );
    report.changed = vec!["api/tests/tax.rs".to_string()];
    report.looked[0].why = Some("no test ran".to_string());
    has(
        &report.text(Reader::Person, now),
        &[
            " passes on cccccccccc (Red), where no test ran, so no commit broke it.\n",
            "\nNext: api/tests/tax.rs is not in your checkout as it is in the commit.",
        ],
    );
}
