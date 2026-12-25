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
        assert_eq!(
            text_of(&none),
            format!("{tool} was not run: no commit is called v9.")
        );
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
        &format!("\n\n{named} is the first commit on which `fixture gate` fails.\n  Fixture, "),
        &format!("\nIt passes on {} (Step 3).\n", &commits[3][..10]),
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
    let asked = json!({"command": "fixture gate", "good": "HEAD~9"});
    let found = client.call("bisect", asked).await;
    let structured = &found["structuredContent"];
    assert_eq!(structured["outcome"], "found", "{found}");
    assert_eq!(structured["first_failing"]["commit"], commits[7]);
    assert_eq!(structured["first_failing"]["files"], json!(["src/lib.rs"]));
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
