//! A check that is run again and again on the same files, to see whether it always comes out so.

mod support;

use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use support::{text_of, Fake, McpClient, Sandbox, KEY};

struct Ran {
    code: Option<i32>,
    out: String,
    err: String,
}

async fn cli(sandbox: &Sandbox, fake: &Fake, args: &[&str]) -> Ran {
    let mut command = sandbox.command(fake, Some(KEY));
    let output = command.args(args).stdin(Stdio::null()).output();
    let output = output.await.unwrap();
    Ran {
        code: output.status.code(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[tokio::test]
async fn an_agent_learns_how_often_a_check_fails_and_what() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let ask = json!({"command": "fixture dice pfgpp", "times": 5});
    let result = client.call_with_progress("check", ask, "again").await;
    assert_ne!(result["isError"], true, "{result}");
    let text = text_of(&result);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "Passed in 3 of 5 runs on exactly the same files, so it does not always come out the same."
    );
    assert!(lines[1].starts_with("Checkout: "), "{text}");
    assert!(lines[2].starts_with("Each took "), "{text}");
    let structured = &result["structuredContent"];
    let repeated = &structured["repeated"];
    let id = |run: usize| repeated["runs"][run]["run_id"].as_str().unwrap();
    for line in [
        format!("  2  rounds to the cent (first in run {})", id(1)),
        format!("  1  sorts the basket (first in run {})", id(2)),
        "not ok 2 - rounds to the cent".to_string(),
    ] {
        assert!(lines.contains(&line.as_str()), "{line}: {text}");
    }
    assert!(lines
        .last()
        .unwrap()
        .contains("the same call shows whether it holds"));
    assert_eq!(
        (
            &repeated["passed"],
            &repeated["failed"],
            &repeated["always_the_same"]
        ),
        (&json!(3), &json!(2), &json!(false))
    );
    // The rest is about the first one that failed, and the cost is that of all.
    assert_eq!(structured["run_id"], id(1));
    let one = repeated["credits_estimated"].as_u64().unwrap() / 5;
    assert!(one > 0, "{structured}");
    assert_eq!(structured["billing"]["credits_estimated"], one * 5);
    // Each was a run of its own, on the same files, and none came from the cache.
    let hellos = fake.hellos();
    assert_eq!(hellos.len(), 5);
    assert!(hellos
        .iter()
        .all(|one| one["target_tree"] == hellos[0]["target_tree"]));
    let calls = fake.state.calls.lock().unwrap().clone();
    assert!(
        calls.iter().all(|call| call["arguments"]["fresh"] == true),
        "{calls:?}"
    );
    let said = client.progress("again").join("\n");
    assert!(said.contains("passes  1 of 5"), "{said}");
    assert!(
        said.contains("fails   2 of 5, 1.2 s  rounds to the cent"),
        "{said}"
    );
}

#[tokio::test]
async fn one_that_always_comes_out_the_same_is_told_as_that() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    for (letters, times, says) in [
        ("p", 9, "Passed in all 9 runs on exactly the same files.\n"),
        ("p", 9, "\nNo failure was observed."),
        ("p", 2, "\nNo failure was observed."),
        (
            "f",
            3,
            "Failed in all 3 runs on exactly the same files (exit 1).\n",
        ),
        ("f", 3, "\nEvery observed run failed."),
    ] {
        let ask = json!({"command": format!("fixture dice {letters}"), "times": times});
        let text = text_of(&client.call("check", ask).await);
        assert!(text.contains(says), "{says}: {text}");
    }
    let ask = json!({"command": "fixture dice pf", "times": 3, "commit": "HEAD"});
    let text = text_of(&client.call("check", ask).await);
    assert!(
        text.starts_with("Passed in 1 of 3 runs on commit "),
        "{text}"
    );
}

#[tokio::test]
async fn it_ends_when_the_files_or_the_service_do() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let ask = json!({"command": "fixture dice ppx", "times": 9});
    let result = client.call("check", ask).await;
    let text = text_of(&result);
    let data = &result["structuredContent"];
    assert!(
        text.starts_with("Incomplete. 2 of 9 requested runs passed"),
        "{text}"
    );
    assert!(data["passed"].is_null(), "{result}");
    assert!(data["exit_code"].is_null(), "{result}");
    assert!(data["repeated"]["always_the_same"].is_null(), "{result}");
    assert_eq!(data["repeated"]["passed"], 2);
    let why = "9 runs were asked for, but the next one was not run (no more dice).";
    assert!(text.contains(why), "{text}");

    // Somebody goes on working, and then the runs say nothing of one state of the files.
    let ask = json!({"command": "fixture dice p", "times": 40});
    let call = json!({"name": "check", "arguments": ask});
    let before = fake.hellos().len();
    let id = client.begin("tools/call", call).await;
    tokio::time::timeout(Duration::from_secs(15), async {
        while fake.hellos().len() < before + 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first three checks should start");
    std::fs::write(sandbox.project.join("src/lib.rs"), "pub fn two() {}\n").unwrap();
    let answer = client.answer(id, Duration::from_secs(30)).await.unwrap();
    let text = text_of(&answer["result"]);
    let why = "40 runs were asked for, but the files changed meanwhile.";
    assert!(text.contains(why), "{text}");

    // A rejected series never asks the caller to run a local substitute.
    let ask = json!({"command": "fixture refuse", "times": 3});
    let refused = client.call("check", ask).await;
    assert_eq!(refused["structuredContent"]["ran"], false, "{refused}");
    assert_eq!(refused["structuredContent"]["repeated"], Value::Null);
    assert_eq!(refused["structuredContent"]["run_locally"], Value::Null);
    assert!(!text_of(&refused).contains("locally"));
    for times in [0, 1, 51] {
        let ask = json!({"command": "fixture dice p", "times": times});
        let wrong = client.call("check", ask).await;
        assert_eq!(wrong["isError"], true, "{wrong}");
    }
}

#[tokio::test]
async fn cached_runs_do_not_count_and_a_real_failure_is_kept() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    for (letters, counted) in [("c", 0), ("pc", 1)] {
        let command = format!("fixture dice {letters}");
        let result = client
            .call("check", json!({"command": command, "times": 4}))
            .await;
        let data = &result["structuredContent"];
        assert!(text_of(&result).starts_with("Incomplete."), "{result}");
        assert_eq!(data["repeated"]["passed"], counted);
        assert_eq!(data["repeated"]["failed"], 0);
        assert_eq!(data["command"], command);
        assert_eq!(data["passed"], Value::Null);
        assert_eq!(data["exit_code"], Value::Null);
    }
    let result = client
        .call(
            "check",
            json!({"command": "fixture dice fx", "times": 4, "max_output_lines": 0}),
        )
        .await;
    let data = &result["structuredContent"];
    assert_eq!(data["passed"], false);
    assert_eq!(data["exit_code"], 1);
    assert_eq!(data["truncated"], true);
    assert_eq!(data["repeated"]["always_the_same"], Value::Null);
    assert!(!text_of(&result).contains("not ok 2"));
}

#[tokio::test]
async fn somebody_at_a_terminal_sees_each_run() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    for (tool, command) in [
        ("run", ["--", "fixture", "dice", "pfp"].as_slice()),
        ("check", ["fixture dice pf"].as_slice()),
    ] {
        let ran = cli(
            &sandbox,
            &fake,
            &[&[tool, "--times", "3"], command].concat(),
        )
        .await;
        assert_eq!(ran.code, Some(1), "{}{}", ran.out, ran.err);
        assert!(
            ran.out.contains("  fails   2 of 3, 1.2 s  rounds"),
            "{}",
            ran.out
        );
        assert!(ran.out.contains("so it does not always come out the same."));
        assert!(ran.out.contains("the same command shows whether it holds"));
    }
    let steady = ["run", "--times", "3", "--", "fixture dice p"];
    let steady = cli(&sandbox, &fake, &steady).await;
    assert_eq!(steady.code, Some(0), "{}{}", steady.out, steady.err);
    let partial = cli(
        &sandbox,
        &fake,
        &["run", "--times", "4", "--", "fixture dice px"],
    )
    .await;
    assert_eq!(partial.code, Some(75), "{}{}", partial.out, partial.err);
    assert!(partial.out.contains("Incomplete."), "{}", partial.out);
    // This machine is another one, so it would say nothing of that.
    for command in ["fixture refuse", "echo here"] {
        let ran = ["run", "--times", "3", "--", command];
        let ran = cli(&sandbox, &fake, &ran).await;
        assert_eq!(ran.code, Some(75), "{}{}", ran.out, ran.err);
        assert!(
            ran.err.contains("not running it here (--times)"),
            "{}",
            ran.err
        );
        assert!(!ran.out.contains("here\n"), "{}", ran.out);
    }
}
