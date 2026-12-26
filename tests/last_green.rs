//! Last Green from end to end: a check passes, a later one fails, and the files go back.

mod support;

use std::path::Path;
use std::process::Stdio;

use serde_json::{json, Value};
use support::{text_of, Fake, McpClient, Sandbox, KEY};

const GOOD: &str = "pub fn one() -> u8 { 1 } // not committed yet\n";

fn write(sandbox: &Sandbox, path: &str, text: &str) {
    std::fs::write(sandbox.project.join(path), text).unwrap();
}

fn read(sandbox: &Sandbox, path: &str) -> String {
    std::fs::read_to_string(sandbox.project.join(path)).unwrap()
}

/// The files `fixture gate` passes on, and then the ones it fails on.
fn make_good(sandbox: &Sandbox) {
    write(sandbox, "src/lib.rs", GOOD);
}

fn make_bad(sandbox: &Sandbox) {
    write(sandbox, "src/lib.rs", "pub fn one() -> u8 { oops }\n");
    write(sandbox, "src/broken.rs", "junk\n");
}

async fn gate(client: &mut McpClient) -> Value {
    client
        .call("check", json!({"command": "fixture gate"}))
        .await
}

#[tokio::test]
async fn an_agent_sees_what_changed_and_goes_back_and_forth() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;

    assert!(client.instructions.contains("ask the user first"));
    let none = client.call("last_green", json!({})).await;
    assert!(
        text_of(&none).starts_with("No state of this branch that passed is kept yet."),
        "{none}"
    );
    assert_eq!(none["structuredContent"]["found"], false);

    make_good(&sandbox);
    let passed = gate(&mut client).await;
    assert_eq!(passed["structuredContent"]["passed"], true, "{passed}");
    assert_eq!(passed["structuredContent"]["last_passed"], Value::Null);

    make_bad(&sandbox);
    let failed = gate(&mut client).await;
    let text = text_of(&failed);
    assert!(text.contains("This command last passed "), "{text}");
    assert!(
        text.contains("Changed since: src/broken.rs, src/lib.rs."),
        "{text}"
    );
    let last = &failed["structuredContent"]["last_passed"];
    assert_eq!(last["changed"], json!(["src/broken.rs", "src/lib.rs"]));
    assert_eq!(last["same_files"], false);
    assert_eq!(last["branch"], "main");

    let look = client.call("last_green", json!({"diff": true})).await;
    let text = text_of(&look);
    assert!(
        text.contains("`fixture gate` fails now and passed then."),
        "{text}"
    );
    assert!(text.contains("+pub fn one() -> u8 { oops }"), "{text}");
    let structured = &look["structuredContent"];
    assert_eq!(structured["last_green"]["state"], last["state"]);
    assert_eq!(structured["changed_count"], 2);
    // The run it passed in can be read by the id it is given with.
    let run_id = &structured["last_green"]["passed"][0]["run_id"];
    let run = client.call("run_output", json!({"run_id": run_id})).await;
    assert!(text_of(&run).contains("fine"), "{run}");

    let back = client.call("restore_last_green", json!({})).await;
    assert_ne!(back["isError"], true, "{back}");
    assert_eq!(back["structuredContent"]["exact"], true);
    assert_eq!(read(&sandbox, "src/lib.rs"), GOOD);
    assert!(!sandbox.project.join("src/broken.rs").exists());
    assert_eq!(gate(&mut client).await["structuredContent"]["passed"], true);

    let undone = client
        .call("restore_last_green", json!({"undo": true}))
        .await;
    assert!(text_of(&undone).starts_with("Undone. "), "{undone}");
    assert_eq!(read(&sandbox, "src/broken.rs"), "junk\n");

    let wrong = client
        .call("restore_last_green", json!({"state": "0000000000"}))
        .await;
    assert_eq!(wrong["isError"], true);
    let why = "restore_last_green did not go back: no state 0000000000 is kept for this checkout.";
    assert_eq!(text_of(&wrong).lines().next(), Some(why));
    client.stop().await;
}

#[tokio::test]
async fn only_what_ran_remotely_and_came_to_an_end_counts() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("MACHINESTREAM_LOCAL_FALLBACK", "1");
    let mut client = McpClient::start(command).await;
    make_good(&sandbox);

    // Declined by the service, so it runs on this machine, on files that may change meanwhile.
    let local = client
        .call("check", json!({"command": "true #refuse"}))
        .await;
    assert_eq!(local["structuredContent"]["where"], "local", "{local}");
    let look = client.call("last_green", json!({})).await;
    assert_eq!(look["structuredContent"]["found"], false, "{look}");

    gate(&mut client).await;
    write(&sandbox, "src/lib.rs", "something else\n");
    // A failure of the host says nothing about the files.
    let fault = client
        .call("check", json!({"command": "fixture hostfault"}))
        .await;
    assert_ne!(fault["structuredContent"]["passed"], true, "{fault}");
    let look = client.call("last_green", json!({})).await;
    assert_eq!(look["structuredContent"]["failing_now"], json!([]));
    client.stop().await;
}

#[tokio::test]
async fn checks_side_by_side_are_one_state() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let both = json!({"checks": [{"command": "fixture gate"}, {"command": "fixture echo lint"}]});
    make_good(&sandbox);
    client.call("check_parallel", both.clone()).await;
    make_bad(&sandbox);
    client.call("check_parallel", both).await;
    // The second passed on the bad files too, which does not make them a way back.
    let look = client.call("last_green", json!({})).await;
    let last = &look["structuredContent"]["last_green"];
    let mut passed: Vec<&str> = last["passed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|seen| seen["command"].as_str().unwrap())
        .collect();
    passed.sort_unstable();
    assert_eq!(passed, ["fixture echo lint", "fixture gate"], "{look}");
    client.call("restore_last_green", json!({})).await;
    assert_eq!(read(&sandbox, "src/lib.rs"), GOOD);
    client.stop().await;
}

#[tokio::test]
async fn switched_off_it_keeps_nothing_and_offers_nothing() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("MACHINESTREAM_LAST_GREEN", "off");
    let mut client = McpClient::start(command).await;
    assert!(!client.instructions.contains("last_green"));
    let list = client.request("tools/list", json!({})).await;
    let listed = list["result"]["tools"].to_string();
    assert!(!listed.contains("last_green"), "{listed}");
    assert!(!listed.contains("\"proof\""), "{listed}");
    make_good(&sandbox);
    gate(&mut client).await;
    make_bad(&sandbox);
    let failed = gate(&mut client).await;
    assert_eq!(failed["structuredContent"]["passed"], false);
    assert_eq!(failed["structuredContent"]["last_passed"], Value::Null);
    assert!(!sandbox.cache().join("green").exists());
    let refused = client.call("restore_last_green", json!({})).await;
    assert_eq!(refused["isError"], true);
    assert!(text_of(&refused).contains("MACHINESTREAM_LAST_GREEN=off"));
    client.stop().await;
}

struct Said {
    code: i32,
    out: String,
    err: String,
}

/// Run the command line. `answer` is what a person types; none is no terminal.
async fn cli(sandbox: &Sandbox, fake: &Fake, answer: Option<&str>, args: &[&str]) -> Said {
    let input = sandbox.home.join("answers.txt");
    let mut command = sandbox.command(fake, Some(KEY));
    command.args(args).stdin(Stdio::null());
    if let Some(answer) = answer {
        std::fs::write(&input, answer).unwrap();
        command.env("MACHINESTREAM_SETUP_INPUT", &input);
    }
    let output = command.output().await.unwrap();
    Said {
        code: output.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// The names of the folders and files below `dir`, `dir` itself left out.
fn listed(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn a_person_goes_back_from_the_command_line() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let gate = ["run", "--", "fixture", "gate"];

    let none = cli(&sandbox, &fake, None, &["last-green"]).await;
    assert_eq!(none.code, 0, "{}", none.err);
    assert!(none.out.contains("ask your agent to run a check"));

    make_good(&sandbox);
    assert_eq!(cli(&sandbox, &fake, None, &gate).await.code, 0);
    make_bad(&sandbox);
    let failed = cli(&sandbox, &fake, None, &gate).await;
    assert_eq!(failed.code, 1, "the command's own status");
    assert!(
        failed
            .err
            .contains("Changed since: src/broken.rs, src/lib.rs."),
        "{}",
        failed.err
    );
    assert!(failed.err.contains("machinestream-mcp last-green restore"));

    let look = cli(&sandbox, &fake, None, &["last-green"]).await;
    assert!(look.out.starts_with("Last green: "), "{}", look.out);
    assert!(
        look.out
            .contains("  new       src/broken.rs\n  modified  src/lib.rs"),
        "{}",
        look.out
    );

    // The patch alone goes to a pipe, so git can take it back out.
    let diff = cli(&sandbox, &fake, None, &["last-green", "diff"]).await;
    assert!(diff.out.starts_with("diff --git "), "{}", diff.out);
    let patch = sandbox.home.join("since.patch");
    std::fs::write(&patch, &diff.out).unwrap();
    support::git(
        &sandbox.project,
        &["apply", "--check", "--reverse", patch.to_str().unwrap()],
    );

    // Nothing is changed without a yes.
    let unasked = cli(&sandbox, &fake, None, &["last-green", "restore"]).await;
    assert_eq!(unasked.code, 1);
    assert!(unasked.err.contains("Add --yes once"), "{}", unasked.err);
    let declined = cli(&sandbox, &fake, Some("\n"), &["last-green", "restore"]).await;
    assert_eq!(declined.code, 0);
    assert!(declined.out.contains("Go back? [y/N]"));
    assert!(
        declined.out.contains(
            "Going back will:\n  take out     src/broken.rs\n  change back  src/lib.rs\n"
        ),
        "{}",
        declined.out
    );
    assert!(declined.out.ends_with("Nothing was changed.\n"));
    assert_eq!(read(&sandbox, "src/broken.rs"), "junk\n");

    let agreed = cli(&sandbox, &fake, Some("y\n"), &["last-green", "restore"]).await;
    assert!(agreed.out.contains("Restored. The files are exactly"));
    assert_eq!(read(&sandbox, "src/lib.rs"), GOOD);
    let again = cli(&sandbox, &fake, None, &["last-green", "restore"]).await;
    assert_eq!(again.code, 0, "nothing to ask about: {}", again.err);
    assert!(again.out.contains("There is nothing to put back."));

    let undone = cli(&sandbox, &fake, None, &["last-green", "undo", "--yes"]).await;
    assert!(undone.out.starts_with("Undone. "), "{}", undone.out);
    assert_eq!(read(&sandbox, "src/broken.rs"), "junk\n");

    let list = cli(&sandbox, &fake, None, &["last-green", "list"]).await;
    assert_eq!(list.out.lines().count(), 2, "{}", list.out);
    assert!(list.out.contains("main: passed `fixture gate`"));
    assert!(list
        .out
        .contains("main: replaced by a restore; failed `fixture gate`"));
    let json = cli(&sandbox, &fake, None, &["last-green", "list", "--json"]).await;
    let states: Value = serde_json::from_str(&json.out).unwrap();
    let state = states["states"][0]["state"].as_str().unwrap();
    let named = cli(
        &sandbox,
        &fake,
        None,
        &["last-green", "restore", state, "--yes", "--json"],
    )
    .await;
    let named: Value = serde_json::from_str(&named.out).unwrap();
    assert_eq!(named["exact"], true, "{named}");

    // Structured output leaves no room for a question.
    let unasked = cli(
        &sandbox,
        &fake,
        Some("y\n"),
        &["last-green", "undo", "--json"],
    )
    .await;
    assert_eq!(unasked.code, 1);
    assert!(unasked.err.contains("Add --yes once"), "{}", unasked.err);

    let doctor = cli(&sandbox, &fake, None, &["doctor"]).await;
    assert!(
        doctor
            .out
            .contains("last green: 2 states kept for this checkout"),
        "{}",
        doctor.out
    );
    let kept = listed(&sandbox.cache().join("green"));
    assert_eq!(kept.len(), 2, "one checkout: {kept:?}");
    assert!(kept[1].starts_with("fixture-project-"), "{kept:?}");
}

#[tokio::test]
async fn outside_a_repository_it_says_so() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let outside = sandbox.home.join("plain");
    std::fs::create_dir_all(&outside).unwrap();
    let mut command = sandbox.command(&fake, None);
    command.current_dir(&outside).arg("last-green");
    let output = command.output().await.unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "this folder is not inside a git repository.\n"
    );
}

#[tokio::test]
async fn an_agent_and_a_person_read_what_passed_on_a_commit() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    assert!(client.instructions.contains("`proof`"));

    // The checks pass with a new file, and the commit goes without it.
    make_good(&sandbox);
    write(&sandbox, "src/new.rs", "pub fn two() -> u8 { 2 }\n");
    gate(&mut client).await;
    support::git(&sandbox.project, &["add", "src/lib.rs"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", "Half of it"]);
    let half = client.call("proof", json!({})).await;
    assert_eq!(half["structuredContent"]["proven"], false, "{half}");
    assert_eq!(half["structuredContent"]["markdown"], Value::Null);
    let text = text_of(&half);
    assert!(text.contains("\n  missing  src/new.rs\n"), "{text}");
    let none = cli(&sandbox, &fake, None, &["proof", "--markdown"]).await;
    assert_eq!((none.code, none.out.as_str()), (1, ""));
    assert!(none.err.contains("missing  src/new.rs"), "{}", none.err);

    // With the file in it, what passed counts, and nothing has run again.
    support::git(&sandbox.project, &["add", "-A"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", "The rest"]);
    let calls = fake.calls().len();
    let whole = client.call("proof", json!({"commit": "HEAD"})).await;
    let structured = &whole["structuredContent"];
    assert_eq!(structured["proven"], true, "{whole}");
    assert_eq!(structured["passed"][0]["command"], "fixture gate");
    assert!(structured["passed"][0]["seconds"].is_number(), "{whole}");
    let markdown = structured["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("\n- `fixture gate` passed in "),
        "{markdown}"
    );
    assert_eq!(fake.calls().len(), calls);
    let said = cli(&sandbox, &fake, None, &["proof", "--markdown"]).await;
    assert_eq!((said.code, said.out.trim_end()), (0, markdown));
    let said = cli(&sandbox, &fake, None, &["proof", "HEAD~1", "--json"]).await;
    let half: Value = serde_json::from_str(&said.out).unwrap();
    assert_eq!((said.code, &half["proven"]), (1, &json!(false)));
    assert_eq!(half["subject"], "Half of it");

    for (arguments, why) in [
        (
            json!({"commit": "nowhere"}),
            "proof has no answer: no commit is called nowhere.",
        ),
        (
            json!({"commit": 5}),
            "proof looked at nothing: commit must be a string.",
        ),
    ] {
        let refused = client.call("proof", arguments).await;
        assert_eq!(refused["isError"], true);
        assert_eq!(text_of(&refused).lines().next(), Some(why));
    }
    // For a script, not knowing is another thing than no.
    let unknown = cli(&sandbox, &fake, None, &["proof", "nowhere"]).await;
    assert_eq!(unknown.code, 2, "{}", unknown.err);
    // And a commit with a failure on it is not a tested one, whatever else passed.
    write(&sandbox, "src/broken.rs", "junk\n");
    gate(&mut client).await;
    client
        .call("check", json!({"command": "fixture echo lint"}))
        .await;
    support::git(&sandbox.project, &["add", "-A"]);
    support::git(&sandbox.project, &["commit", "-q", "-m", "Red"]);
    let red = cli(&sandbox, &fake, None, &["proof", "--markdown"]).await;
    assert_eq!(red.code, 1);
    assert!(
        red.out
            .contains("- `fixture gate` failed (exit 1)\n- `fixture echo lint` passed"),
        "{}",
        red.out
    );
    client.stop().await;
}

/// A type check takes the files along that its config names and git ignores. No commit has them,
/// so its result is not told without them.
#[tokio::test]
async fn files_that_went_along_with_a_type_check_are_named() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.project.join("generated")).unwrap();
    write(&sandbox, "generated/client.ts", "export const one = 1;\n");
    write(&sandbox, ".gitignore", "generated/\n");
    let config = r#"{"compilerOptions": {"noEmit": true}, "include": ["src", "generated"]}"#;
    write(&sandbox, "tsconfig.json", config);
    let code = "import { one } from '../generated/client';\nexport const two = one + 1;\n";
    write(&sandbox, "src/app.ts", code);
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let both = json!({"checks": [{"command": "npx tsc --noEmit"}, {"command": "fixture gate"}]});
    let ran = client.call("check_parallel", both).await;
    assert_eq!(ran["structuredContent"]["summary"]["passed"], 2, "{ran}");
    support::git(&sandbox.project, &["add", "-A"]);
    support::git(
        &sandbox.project,
        &["commit", "-q", "-m", "An import nobody else has"],
    );
    let proof = client.call("proof", json!({})).await;
    let structured = &proof["structuredContent"];
    // The second one had them, too.
    for one in structured["passed"].as_array().unwrap() {
        assert_eq!(
            one["with_ignored_files"],
            json!(["generated/client.ts"]),
            "{proof}"
        );
    }
    let markdown = structured["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("- `npx tsc --noEmit` passed"),
        "{markdown}"
    );
    // Others read the folder that the config names, and not what somebody calls a file in it.
    let named = ", with files that git ignores: `generated`\n";
    assert_eq!(markdown.matches(named).count(), 2, "{markdown}");
    client.stop().await;
}
