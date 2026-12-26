//! Checks of a commit, whatever the checkout holds, and the search for the one that broke a check.

mod support;

use std::process::Stdio;

use serde_json::{json, Value};
use support::{text_of, Fake, McpClient, Sandbox, KEY};

struct Ran {
    code: i32,
    out: String,
    err: String,
}

async fn cli(sandbox: &Sandbox, fake: &Fake, args: &[&str]) -> Ran {
    let mut command = sandbox.command(fake, Some(KEY));
    let output = command.args(args).stdin(Stdio::null()).output();
    let output = output.await.unwrap();
    Ran {
        code: output.status.code().unwrap(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn write(sandbox: &Sandbox, path: &str, text: &str) {
    std::fs::write(sandbox.project.join(path), text).unwrap();
}

fn git_out(sandbox: &Sandbox, args: &[&str]) -> String {
    let mut git = std::process::Command::new("git");
    let output = git.args(args).current_dir(&sandbox.project).output();
    String::from_utf8_lossy(&output.unwrap().stdout)
        .trim()
        .to_string()
}

fn commit(sandbox: &Sandbox, subject: &str) -> String {
    support::git(&sandbox.project, &["add", "-A"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", subject]);
    git_out(sandbox, &["rev-parse", "HEAD"])
}

fn tree_of(sandbox: &Sandbox, commit: &str) -> String {
    git_out(sandbox, &["rev-parse", &format!("{commit}^{{tree}}")])
}

/// Everything in the checkout that somebody could miss.
fn checkout(sandbox: &Sandbox) -> (String, String, String) {
    (
        git_out(sandbox, &["status", "--porcelain", "--untracked-files=all"]),
        git_out(sandbox, &["diff", "HEAD"]),
        git_out(sandbox, &["for-each-ref"]),
    )
}

#[tokio::test]
async fn a_commit_is_checked_while_the_checkout_holds_something_else() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    write(&sandbox, "src/lib.rs", "pub fn two() -> u8 { 2 }\n");
    let second = commit(&sandbox, "Add two");
    write(&sandbox, "src/broken.rs", "junk\n");
    let before = checkout(&sandbox);

    // The checkout fails, and both commits pass.
    let own = cli(&sandbox, &fake, &["run", "--", "fixture", "gate"]).await;
    assert_eq!(own.code, 1, "{}", own.err);
    assert!(!own.err.contains("as it was committed"), "{}", own.err);
    for (name, subject) in [("HEAD", "Add two"), ("HEAD~1", "A fixture project")] {
        let args = ["run", "--commit", name, "--", "fixture", "gate"];
        let ran = cli(&sandbox, &fake, &args).await;
        assert_eq!((ran.code, ran.out.as_str()), (0, "fine\n"), "{}", ran.err);
        let id = git_out(&sandbox, &["rev-parse", name]);
        let told = format!(", on exactly commit {} ({subject}).", &id[..10]);
        assert!(ran.err.contains(&told), "{}", ran.err);
        let hello = fake.hellos().pop().unwrap();
        assert_eq!(hello["target_tree"], tree_of(&sandbox, name));
        assert_eq!(hello["base_tree"], hello["target_tree"]);
        let kept_as = &fake.calls().pop().unwrap()["checkout"]["repo"]["name"];
        assert_eq!(kept_as, "fixture-project-commits");
        assert_eq!(
            (&hello["overlay"], &hello["deletes"]),
            (&json!([]), &json!([]))
        );
    }
    assert_eq!(checkout(&sandbox), before);

    // It says of the commit that it passed, and of the checkout that it fails.
    let proof = cli(&sandbox, &fake, &["proof"]).await;
    assert_eq!(proof.code, 0, "{}", proof.out);
    assert!(proof.out.contains(&second[..10]), "{}", proof.out);
    let green = cli(&sandbox, &fake, &["last-green", "--json"]).await;
    let green: Value = serde_json::from_str(&green.out).unwrap();
    assert_eq!(green["found"], false, "{green}");
    let status = cli(&sandbox, &fake, &["status"]).await;
    let line = format!("- fixture gate on commit {}: passed", &second[..10]);
    assert!(status.out.contains(&line), "{}", status.out);
}

#[tokio::test]
async fn what_is_about_a_commit_never_runs_on_this_machine() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let calls = fake.calls().len();
    let none = cli(
        &sandbox,
        &fake,
        &["run", "--commit", "v9", "--", "touch", "made"],
    )
    .await;
    assert_eq!(none.code, 75);
    assert_eq!(
        none.err,
        "machinestream: nothing ran: no commit is called v9\n"
    );
    // One that the service does not take, and one that it declines.
    for command in ["touch made", "fixture refuse"] {
        let mut args = vec!["run", "--commit", "HEAD", "--"];
        args.extend(command.split(' '));
        let ran = cli(&sandbox, &fake, &args).await;
        assert_eq!(ran.code, 75, "{command}: {}", ran.err);
        assert!(
            ran.err
                .contains("not running it here (the checkout is not commit "),
            "{}",
            ran.err
        );
    }
    assert!(!sandbox.project.join("made").exists());
    assert!(fake.calls().len() <= calls + 1);

    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("MACHINESTREAM_LOCAL_FALLBACK", "1");
    let mut client = McpClient::start(command).await;
    let asked = json!({"command": "touch made #refuse", "commit": "HEAD"});
    let declined = client.call("check", asked).await;
    let structured = &declined["structuredContent"];
    assert_eq!(
        (&structured["ran"], &structured["run_locally"]),
        (&json!(false), &Value::Null)
    );
    assert!(
        text_of(&declined).contains("so running it here is no answer."),
        "{declined}"
    );
    assert!(!sandbox.project.join("made").exists());
    client.stop().await;
}

/// Was it me? Without a stash, and without a word when somebody knows it already.
#[tokio::test]
async fn whether_it_failed_before_the_changes_is_said() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    write(&sandbox, "src/broken.rs", "not committed\n");
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let own = json!({"command": "fixture gate"});
    let on_head = json!({"command": "fixture gate", "commit": "HEAD"});
    let hint = " To see whether it failed before your changes, make the same call with `commit: \"HEAD\"`: ";

    let failed = client.call("check", own.clone()).await;
    assert!(text_of(&failed).contains(hint), "{failed}");
    assert_eq!(failed["structuredContent"]["on_last_commit"], Value::Null);
    let head = client.call("check", on_head.clone()).await;
    assert_eq!(head["structuredContent"]["passed"], true);
    let run_id = head["structuredContent"]["run_id"].clone();
    let failed = client.call("check", own.clone()).await;
    let text = text_of(&failed);
    let passed = format!(
        "\nIt passed on the last commit (run {}), so something that is not committed broke it.\n",
        run_id.as_str().unwrap()
    );
    assert!(text.contains(&passed) && !text.contains(hint), "{text}");
    let known = json!({"passed": true, "run_id": run_id, "nothing": null, "otherwise": null});
    assert_eq!(failed["structuredContent"]["on_last_commit"], known);

    // It failed before, too.
    let tree = tree_of(&sandbox, "HEAD");
    fake.state.broken_trees.lock().unwrap().insert(tree.clone());
    client.call("check", on_head.clone()).await;
    let failed = client.call("check", own.clone()).await;
    let text = text_of(&failed);
    let same = ", so your changes may not be the reason.\n";
    assert!(
        text.contains("\nIt failed on the last commit too (run ") && text.contains(same),
        "{text}"
    );
    let typed = cli(&sandbox, &fake, &["run", "--", "fixture", "gate"]).await;
    assert!(
        typed
            .err
            .contains("machinestream: It failed on the last commit too (run "),
        "{}",
        typed.err
    );

    // The test is new: a failure without it says nothing of the changes.
    fake.state.empty_trees.lock().unwrap().insert(tree);
    client.call("check", on_head).await;
    let failed = client.call("check", own).await;
    let text = text_of(&failed);
    let nothing = "): error: no test target named `gate` in default-run packages.\n";
    assert!(
        text.contains("\nOn the last commit there was nothing to check yet (run ")
            && text.contains(nothing)
            && !text.contains("failed on the last commit"),
        "{text}"
    );
    client.stop().await;
}

/// A new test on the code as it was committed: it has to fail there, or it catches nothing.
#[tokio::test]
async fn a_new_test_goes_onto_a_commit_without_the_fix() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let first = tree_of(&sandbox, "HEAD");
    let broken = &fake.state.broken_trees;
    broken.lock().unwrap().insert(first.clone());
    write(&sandbox, "src/lib.rs", "pub fn fixed() {}\n");
    write(&sandbox, "src/new.rs", "a new test\n");
    let before = checkout(&sandbox);

    let args = [
        "run",
        "--commit",
        "HEAD",
        "--",
        "fixture",
        "gate",
        "src/new.rs",
    ];
    let without = cli(&sandbox, &fake, &args).await;
    assert_eq!(without.code, 75);
    let id = git_out(&sandbox, &["rev-parse", "HEAD"]);
    let why = format!(
        "machinestream: To take src/new.rs along as it is in the checkout, name it in `with`.\n\
         machinestream: not run remotely (commit {} has no src/new.rs); not running it here (the checkout is not commit {0})\n",
        &id[..10]
    );
    assert_eq!(without.err, why);
    assert_eq!(fake.calls().len(), 0);

    let mut args = vec!["run", "--commit", "HEAD", "--with", "src/new.rs"];
    args.extend(["--", "fixture", "gate", "src/new.rs"]);
    let with = cli(&sandbox, &fake, &args).await;
    assert_eq!(
        (with.code, with.out.as_str()),
        (1, "broken\n"),
        "{}",
        with.err
    );
    let told = format!(
        ", on commit {} (A fixture project) with src/new.rs.",
        &id[..10]
    );
    assert!(with.err.contains(&told), "{}", with.err);
    let hello = fake.hellos().pop().unwrap();
    assert_eq!(hello["base_tree"], first);
    assert_ne!(hello["target_tree"], first);
    assert_eq!(hello["overlay"].as_array().unwrap().len(), 1);
    assert_eq!(hello["overlay"][0][2], "src/new.rs");
    assert_eq!(checkout(&sandbox), before);
    // It says nothing of the commit as it is.
    let proof = cli(&sandbox, &fake, &["proof"]).await;
    assert!(
        proof.out.starts_with("No check of MachineStream passed on"),
        "{}",
        proof.out
    );

    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let asked =
        json!({"command": "fixture gate src/new.rs", "commit": "HEAD", "with": ["src/new.rs"]});
    let failed = client.call("check", asked).await;
    let structured = &failed["structuredContent"];
    assert_eq!(
        (&structured["exit_code"], &structured["with"]),
        (&json!(1), &json!(["src/new.rs"]))
    );
    for (asked, why) in [
        (
            json!({"command": "fixture gate", "with": ["src/new.rs"]}),
            "check was not run: with goes with commit: a check of the checkout has all of its files.",
        ),
        (
            json!({"command": "fixture gate", "commit": "HEAD", "with": [5]}),
            "check was not run: with must be a list of paths.",
        ),
    ] {
        let refused = client.call("check", asked).await;
        assert_eq!(text_of(&refused).lines().next(), Some(why));
    }
    let asked = json!({"command": "fixture gate", "commit": "HEAD", "with": "src/none.rs"});
    let none = client.call("check", asked).await;
    let text = text_of(&none);
    assert!(
        text.starts_with("Not run remotely: there is no src/none.rs in the checkout."),
        "{text}"
    );
    client.stop().await;
}

#[tokio::test]
async fn an_agent_checks_a_commit_beside_its_work() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let first = git_out(&sandbox, &["rev-parse", "HEAD"]);
    write(&sandbox, "src/broken.rs", "junk\n");
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let asked = json!({"command": "fixture gate", "commit": "main"});
    let one = client.call("check", asked).await;
    assert_eq!(one["structuredContent"]["passed"], true, "{one}");
    assert_eq!(one["structuredContent"]["commit"], first);
    let asked = json!({"checks": [{"command": "fixture gate"}, {"command": "fixture echo x"}], "commit": "main"});
    let both = client.call("check_parallel", asked).await;
    assert_eq!(both["structuredContent"]["summary"]["passed"], 2, "{both}");
    let own = client
        .call("check", json!({"command": "fixture gate"}))
        .await;
    let structured = &own["structuredContent"];
    assert_eq!(
        (&structured["passed"], &structured["commit"]),
        (&json!(false), &Value::Null)
    );
    // The pass on the commit is none of these files, so nothing is said to have changed since.
    assert_eq!(structured["last_passed"], Value::Null, "{own}");
    for (tool, asked) in [
        ("check", json!({"command": "fixture gate", "commit": "v9"})),
        (
            "check_parallel",
            json!({"checks": ["fixture gate", "fixture echo x"], "commit": "v9"}),
        ),
    ] {
        let none = client.call(tool, asked).await;
        let text = text_of(&none);
        let why = format!("{tool} was not run: no commit is called v9.");
        assert_eq!(text.lines().next(), Some(why.as_str()));
    }
    client.stop().await;
}

/// What passed on the work runs on exactly the commit, where the two are not the same.
#[tokio::test]
async fn a_commit_is_proven_with_other_changes_in_the_checkout() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let nothing = cli(&sandbox, &fake, &["proof", "--run"]).await;
    assert_eq!(nothing.code, 2, "{}", nothing.out);
    assert!(
        nothing.err.contains("nobody knows which ones to run"),
        "{}",
        nothing.err
    );

    write(&sandbox, "src/lib.rs", "pub fn two() -> u8 { 2 }\n");
    for command in ["fixture gate", "fixture echo lint"] {
        let ran = cli(&sandbox, &fake, &["run", "--", command]).await;
        assert_eq!(ran.code, 0, "{}", ran.err);
    }
    write(&sandbox, "README.md", "# another thing\n");
    support::git(&sandbox.project, &["add", "README.md"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", "Only the text"]);
    assert_eq!(cli(&sandbox, &fake, &["proof"]).await.code, 1);
    let before = checkout(&sandbox);
    let proof = cli(&sandbox, &fake, &["proof", "--run", "--markdown"]).await;
    assert_eq!(proof.code, 0, "{}", proof.err);
    for line in [
        "- `fixture gate` passed in ",
        "- `fixture echo lint` passed in ",
    ] {
        assert!(proof.out.contains(line), "{}", proof.out);
    }
    assert!(
        proof.err.contains("running on exactly commit "),
        "{}",
        proof.err
    );
    assert_eq!(checkout(&sandbox), before);
    // What is known is not run again.
    let calls = fake.calls().len();
    assert_eq!(cli(&sandbox, &fake, &["proof", "--run"]).await.code, 0);
    assert_eq!(fake.calls().len(), calls);
}

/// Nine commits on top of the first one, with a check that fails from the one `at` on.
fn broken_at(sandbox: &Sandbox, fake: &Fake, at: usize) -> Vec<String> {
    let mut commits = vec![git_out(sandbox, &["rev-parse", "HEAD"])];
    for n in 1..10 {
        write(
            sandbox,
            "src/lib.rs",
            &format!("pub fn step() -> u8 {{ {n} }}\n"),
        );
        commits.push(commit(sandbox, &format!("Step {n}")));
    }
    let trees = commits[at..].iter().map(|commit| tree_of(sandbox, commit));
    fake.state.broken_trees.lock().unwrap().extend(trees);
    commits
}

#[tokio::test]
async fn a_person_finds_the_commit_that_broke_it() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 4);
    write(
        &sandbox,
        "src/lib.rs",
        "pub fn mine() {} // not committed\n",
    );
    let before = checkout(&sandbox);
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    assert_eq!(found.code, 0, "{}{}", found.out, found.err);
    let named = format!("{} (Step 4)", &commits[4][..10]);
    for part in [
        "Looking for the commit that broke `fixture gate`. Your checkout stays as it is.\n",
        &format!("\n  fails   {} (Step 9), 0.2 s\n", &commits[9][..10]),
        &format!("\n\n{named} is the first commit on which it fails.\n  Fixture, "),
        &format!(
            "\nIt passes on {} (Step 3). Run again on both, it came out the same.\n",
            &commits[3][..10]
        ),
        "\nIts output there:\n  broken\n",
        " The checkout was not touched.\n",
        &format!("\nNext: git show {}\n", &commits[4][..10]),
    ] {
        assert!(found.out.contains(part), "{part:?}\n{}", found.out);
    }
    assert_eq!(checkout(&sandbox), before);
    assert_eq!(fake.state.unknown.lock().unwrap().len(), 0);

    // The second time nothing runs.
    let calls = fake.calls().len();
    let again = cli(&sandbox, &fake, &["bisect", "--json", "fixture", "gate"]).await;
    let again: Value = serde_json::from_str(&again.out).unwrap();
    assert_eq!(again["first_failing"]["commit"], commits[4]);
    assert_eq!((&again["runs"], fake.calls().len()), (&json!(0), calls));

    let passes = cli(
        &sandbox,
        &fake,
        &["bisect", "--bad", "HEAD~7", "fixture", "gate"],
    )
    .await;
    assert_eq!(passes.code, 1);
    assert!(
        passes.out.contains("so no commit broke it."),
        "{}",
        passes.out
    );
    let wrong = cli(
        &sandbox,
        &fake,
        &["bisect", "--good", "v9", "fixture", "gate"],
    )
    .await;
    assert_eq!(wrong.code, 2);
    assert_eq!(
        wrong.err,
        "It could not be looked for: no commit is called v9.\n"
    );
    let declined = cli(&sandbox, &fake, &["bisect", "fixture", "refuse"]).await;
    assert_eq!(declined.code, 2, "{}", declined.out);
    assert!(
        declined
            .err
            .contains("the fixture service declines this command"),
        "{}",
        declined.err
    );
    assert_eq!(checkout(&sandbox), before);
}

/// Once the API has vouched for the first runs of a search, the others go straight to the service.
#[tokio::test]
async fn a_search_does_not_ask_the_api_for_each_commit() {
    let fake = Fake::start().await;
    fake.sessions(support::Sessions::On);
    let sandbox = Sandbox::new();
    broken_at(&sandbox, &fake, 4);
    let found = cli(&sandbox, &fake, &["bisect", "--json", "fixture", "gate"]).await;
    let found: Value = serde_json::from_str(&found.out).unwrap();
    assert_eq!(found["outcome"], "found");
    // The first ones, and the two last ones, which ask for more than what is saved.
    let runs = found["runs"].as_u64().unwrap();
    let straight = fake.session_calls();
    assert!(runs == 9 && straight >= runs - 5, "{straight} of {runs}");
}

/// The check came later than the oldest commits, and the test is new.
#[tokio::test]
async fn a_search_is_not_misled_by_what_was_not_there_yet() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 4);
    let trees = commits[..3].iter().map(|commit| tree_of(&sandbox, commit));
    fake.state.empty_trees.lock().unwrap().extend(trees);
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    assert_eq!(found.code, 0, "{}", found.out);
    let named = format!(
        "\n\n{} (Step 4) is the first commit on which ",
        &commits[4][..10]
    );
    assert!(found.out.contains(&named), "{}", found.out);
    let unknown = "): error: no test target named `gate` in default-run packages\n";
    assert!(
        found.out.contains("\n  nothing ") && found.out.contains(unknown),
        "{}",
        found.out
    );
    let sure = "(Step 3). Run again on both, it came out the same.\n";
    assert!(found.out.contains(sure), "{}", found.out);
    // The same without a run: what failed for want of a test is still told from what broke.
    let calls = fake.calls().len();
    let again = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    assert!(again.out.contains(&named), "{}", again.out);
    assert_eq!(fake.calls().len(), calls);

    // It fails since it came.
    fake.state
        .empty_trees
        .lock()
        .unwrap()
        .insert(tree_of(&sandbox, &commits[3]));
    let never = cli(&sandbox, &fake, &["bisect", "fixture", "gate", "all"]).await;
    assert_eq!(never.code, 1, "{}", never.out);
    let oldest = format!(" back to {} (Step 4).\nBefore that, on {} (Step 3), there was nothing to check: error: no test target", &commits[4][..10], &commits[3][..10]);
    assert!(never.out.contains(&oldest), "{}", never.out);
}

#[tokio::test]
async fn a_new_test_goes_onto_each_commit_of_a_search() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 3);
    write(&sandbox, "src/new.rs", "a new test\n");
    let before = checkout(&sandbox);
    let args = ["bisect", "--json", "fixture", "gate", "src/new.rs"];
    let found = cli(&sandbox, &fake, &args).await;
    let found: Value = serde_json::from_str(&found.out).unwrap();
    assert_eq!(found["first_failing"]["commit"], commits[3], "{found}");
    assert_eq!(
        (&found["with"], &found["made_sure"]),
        (&json!(["src/new.rs"]), &json!(true))
    );
    let hellos = fake.hellos();
    assert!(
        hellos
            .iter()
            .all(|hello| hello["overlay"][0][2] == "src/new.rs"),
        "{hellos:?}"
    );
    // It is remembered with the test on it, and forgotten when the test is another one.
    let again = cli(&sandbox, &fake, &args).await;
    let again: Value = serde_json::from_str(&again.out).unwrap();
    assert_eq!(again["first_failing"]["commit"], commits[3], "{again}");
    assert_eq!(
        (&again["runs"], fake.hellos().len()),
        (&json!(0), hellos.len())
    );
    write(&sandbox, "src/new.rs", "another test\n");
    let other = cli(&sandbox, &fake, &args).await;
    let other: Value = serde_json::from_str(&other.out).unwrap();
    assert_eq!(other["runs"], found["runs"], "{other}");
    write(&sandbox, "src/new.rs", "a new test\n");
    assert_eq!(checkout(&sandbox), before);

    // One that is committed and was changed since goes along only when somebody says so.
    let passes = cli(
        &sandbox,
        &fake,
        &["bisect", "--bad", "HEAD~7", "fixture", "gate", "src/lib.rs"],
    )
    .await;
    assert_eq!(passes.code, 1, "{}", passes.out);
    let hint = "\nNext: src/lib.rs is not in your checkout as it is in the commit. To look with it";
    assert!(passes.out.contains(hint), "{}", passes.out);
    let mut args = vec!["bisect", "--bad", "HEAD~7", "--with", "src/lib.rs"];
    args.extend(["fixture", "gate", "src/lib.rs"]);
    let with = cli(&sandbox, &fake, &args).await;
    let went = "\nOnto each commit went, as it is in the checkout: src/lib.rs.\n";
    assert!(with.out.contains(went), "{}", with.out);
}

/// A run that its time limit stopped says nothing, unless that is what the search is about.
#[tokio::test]
async fn a_time_limit_is_no_failure_of_a_commit() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 6);
    // On its way from the newest one back, the search comes by these.
    for at in [5, 1] {
        let tree = tree_of(&sandbox, &commits[at]);
        fake.state.slow_trees.lock().unwrap().insert(tree);
    }
    let limited = ["bisect", "--timeout-seconds", "5", "fixture", "gate"];
    let found = cli(&sandbox, &fake, &limited).await;
    assert_eq!(found.code, 0, "{}{}", found.out, found.err);
    for part in [
        format!("\n  unknown {} (Step 5): its time limit of 5 s stopped it", &commits[5][..10]),
        format!("\n{} (Step 6) is the first commit on which it fails.\n", &commits[6][..10]),
        format!("\nIt could not be checked on these, so what broke it may be in one of them: {} (Step 5).\n", &commits[5][..10]),
    ] {
        assert!(found.out.contains(&part), "{part:?}\n{}", found.out);
    }
    // Without a limit it is another question. What failed within one might have been stopped by
    // it, and what passed within one passes.
    let before = fake.hellos().len();
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    let named = format!(
        "\n{} (Step 6) is the first commit on which it fails.\nIt",
        &commits[6][..10]
    );
    assert!(!found.out.contains("could not be checked"), "{}", found.out);
    let lines: Vec<&str> = found
        .out
        .lines()
        .filter(|line| !line.starts_with("  Fixture") && !line.starts_with("  src/"))
        .collect();
    assert!(lines.join("\n").contains(&named), "{}", found.out);
    let ran = fake.hellos()[before..].to_vec();
    let on = |commit: &str| {
        ran.iter()
            .any(|hello| hello["base_tree"] == tree_of(&sandbox, commit))
    };
    assert!(
        on(&commits[9]) && on(&commits[5]) && !on(&commits[4]),
        "{ran:?}"
    );

    // It takes too long since that commit.
    let slow = commits[7..].iter().map(|commit| tree_of(&sandbox, commit));
    *fake.state.slow_trees.lock().unwrap() = slow.collect();
    fake.state.broken_trees.lock().unwrap().clear();
    let limited = ["bisect", "--timeout-seconds", "6", "fixture", "gate"];
    let found = cli(&sandbox, &fake, &limited).await;
    let named = format!(
        "\n{} (Step 7) is the first commit on which it fails.\n",
        &commits[7][..10]
    );
    assert!(found.out.contains(&named), "{}", found.out);
    let how = "\nHow it fails: its time limit of 6 s stopped it.\n";
    assert!(found.out.contains(how), "{}", found.out);
}

/// The service counts the checks of a minute, and a search of quick ones may come to more.
#[tokio::test]
async fn a_search_waits_when_the_service_takes_no_more() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 5);
    let words =
        "Too many requests: Too many checks were started in the last minute; wait a moment.";
    fake.refuse_calls(Some((429, words)));
    let lifted = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        fake.refuse_calls(None);
    };
    let args = ["bisect", "fixture", "gate"];
    let (found, ()) = tokio::join!(cli(&sandbox, &fake, &args), lifted);
    assert_eq!(found.code, 0, "{}{}", found.out, found.err);
    for part in [
        "\n  The service takes no more checks for the moment. So this waits, and goes on.\n  fails   ".to_string(),
        format!("\n{} (Step 5) is the first commit on which it fails.\n", &commits[5][..10]),
    ] {
        assert!(found.out.contains(&part), "{part:?}\n{}", found.out);
    }
}

/// The command names no test, as `npm test` does not, and it passes without the new one.
#[tokio::test]
async fn new_tests_go_along_when_it_passes_without_them() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 5);
    let broken = std::mem::take(&mut *fake.state.broken_trees.lock().unwrap());
    fake.state.untested_trees.lock().unwrap().extend(broken);
    std::fs::create_dir_all(sandbox.project.join("tests")).unwrap();
    write(&sandbox, "tests/receipt.rs", "a new test\n");
    write(&sandbox, "notes.md", "not a test\n");
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    assert_eq!(found.code, 0, "{}", found.out);
    for part in [
        format!("\n  passes  {} (Step 9), 0.2 s\n  It passes there without the tests that are not committed. So they go along: tests/receipt.rs\n  fails   ", &commits[9][..10]),
        format!("\n{} (Step 5) is the first commit on which it fails.\n", &commits[5][..10]),
        "\nOnto each commit went, as it is in the checkout: tests/receipt.rs. Without that, the check passes.\n".to_string(),
    ] {
        assert!(found.out.contains(&part), "{part:?}\n{}", found.out);
    }

    // One that was changed goes too, as no commit has it as it is now.
    support::git(&sandbox.project, &["add", "tests"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", "Add a test"]);
    let tree = tree_of(&sandbox, "HEAD");
    fake.state.untested_trees.lock().unwrap().insert(tree);
    write(&sandbox, "tests/receipt.rs", "a new case in it\n");
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate", "each"]).await;
    let goes = "\n  It passes there without the tests that are not committed. So they go along: tests/receipt.rs\n";
    let named = format!(
        "\n{} (Step 5) is the first commit on which it fails.\n",
        &commits[5][..10]
    );
    assert!(
        found.out.contains(goes) && found.out.contains(&named),
        "{}",
        found.out
    );

    // When it passes with them too, something else in the checkout breaks it.
    fake.state.untested_trees.lock().unwrap().clear();
    let passes = cli(&sandbox, &fake, &["bisect", "fixture", "gate", "all"]).await;
    assert_eq!(passes.code, 1, "{}", passes.out);
    assert!(
        passes.out.contains(", so no commit broke it.\n"),
        "{}",
        passes.out
    );
    assert!(
        passes
            .out
            .contains("\nNext: When it fails in your checkout, what is not committed"),
        "{}",
        passes.out
    );
}

#[tokio::test]
async fn an_unsteady_check_finds_nobody() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 9);
    // Step 4 failed only that once, so everything points at it.
    let trees = commits[4..].iter().map(|commit| tree_of(&sandbox, commit));
    fake.state.broken_trees.lock().unwrap().clear();
    fake.state.unsteady_trees.lock().unwrap().extend(trees);
    let found = cli(&sandbox, &fake, &["bisect", "fixture", "gate"]).await;
    assert_eq!(found.code, 1, "{}", found.out);
    let said = format!(
        "\n\n`fixture gate` passed once and failed once on exactly the same files, those of {} (Step 4).",
        &commits[4][..10]
    );
    assert!(found.out.contains(&said), "{}", found.out);
}

#[tokio::test]
async fn an_agent_finds_the_commit_that_broke_it() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let commits = broken_at(&sandbox, &fake, 7);
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    assert!(
        client.instructions.contains("`bisect`"),
        "{}",
        client.instructions
    );
    // It is pointed to where it helps: the checkout holds nothing that is not committed.
    let hint = " The checkout is as it was committed: if this passed once, `bisect` with ";
    let own = json!({"command": "fixture gate"});
    let failed = client.call("check", own.clone()).await;
    assert!(text_of(&failed).contains(hint), "{failed}");
    write(&sandbox, "src/new.rs", "not committed\n");
    let failed = client.call("check", own).await;
    assert!(!text_of(&failed).contains(hint), "{failed}");
    let asked = json!({"command": "fixture gate", "good": "HEAD~9"});
    let found = client.call("bisect", asked).await;
    let structured = &found["structuredContent"];
    assert_eq!(structured["outcome"], "found", "{found}");
    assert_eq!(structured["first_failing"]["commit"], commits[7]);
    assert_eq!(structured["first_failing"]["files"], json!(["src/lib.rs"]));
    let patch = structured["first_failing"]["patch"].as_str().unwrap();
    let change = "\n-pub fn step() -> u8 { 6 }\n+pub fn step() -> u8 { 7 }";
    assert!(
        patch.starts_with("diff --git a/src/lib.rs b/src/lib.rs\n"),
        "{patch}"
    );
    assert!(patch.ends_with(change), "{patch}");
    assert_eq!(structured["last_passing"]["commit"], commits[6]);
    let text = text_of(&found);
    assert!(text.contains("\nLooked at:\n  fails   "), "{text}");
    let run_id = &structured["first_failing"]["run_id"];
    let run = client.call("run_output", json!({"run_id": run_id})).await;
    assert!(text_of(&run).contains("broken"), "{run}");
    for (asked, why) in [
        (json!({}), "bisect looked at nothing: command is required."),
        (
            json!({"command": "fixture gate", "good": "HEAD", "bad": "HEAD~1"}),
            "bisect has no answer: ",
        ),
    ] {
        let refused = client.call("bisect", asked).await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(text_of(&refused).starts_with(why), "{refused}");
    }
    client.stop().await;

    let mut client = McpClient::start(sandbox.command(&fake, None)).await;
    let refused = client
        .call("bisect", json!({"command": "fixture gate"}))
        .await;
    assert!(text_of(&refused).contains("not signed in"), "{refused}");
    client.stop().await;
}
