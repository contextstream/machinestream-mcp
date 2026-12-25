//! Checks that go straight to the service, on a session the API vouched for.

mod support;

use std::process::Stdio;
use std::time::Duration;

use serde_json::json;
use support::{Fake, McpClient, Sandbox, Sessions, KEY};

struct Ran {
    code: i32,
    stdout: String,
    stderr: String,
}

async fn run(sandbox: &Sandbox, fake: &Fake, command: &str) -> Ran {
    let output = sandbox
        .command(fake, Some(KEY))
        .args(["run", "--no-local", "--", command])
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    Ran {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Run `command` until a run of it goes straight to the service.
async fn make_known(sandbox: &Sandbox, fake: &Fake, command: &str) {
    for _ in 0..50 {
        run(sandbox, fake, command).await;
        if fake.session_calls() > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no run of it went straight to the service");
}

#[tokio::test]
async fn a_repeated_check_goes_straight_to_the_service() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    make_known(&sandbox, &fake, "fixture echo hello").await;
    let (asked, straight) = (fake.calls().len(), fake.session_calls());

    let ran = run(&sandbox, &fake, "fixture echo hello").await;
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "hello\n");
    assert!(ran.stderr.contains("Passed (exit 0)"), "{}", ran.stderr);
    assert_eq!(fake.calls().len(), asked, "the API was not asked");
    assert_eq!(fake.session_calls(), straight + 1);

    // The files as they are now go with it.
    let before = fake.hellos().pop().unwrap()["target_tree"].clone();
    std::fs::write(sandbox.project.join("new.txt"), "new\n").unwrap();
    let changed = run(&sandbox, &fake, "fixture echo hello").await;
    assert_eq!(changed.stdout, "hello\n");
    assert_eq!(fake.session_calls(), straight + 2);
    assert_ne!(fake.hellos().pop().unwrap()["target_tree"], before);

    // Another command is asked for, as every first one is.
    let failed = run(&sandbox, &fake, "fixture fail").await;
    assert_eq!(failed.code, 101);
    assert_eq!(fake.calls().len(), asked + 1);
    let again = run(&sandbox, &fake, "fixture fail").await;
    assert_eq!(again.code, 101, "{}", again.stderr);
    assert!(again.stdout.contains("error[E0001]"));
    assert_eq!(fake.calls().len(), asked + 1);

    // What is kept for that is this user's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let kept = sandbox.home.join(".contextstream/session-grants");
        let mode = std::fs::metadata(kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}

#[tokio::test]
async fn a_session_that_does_not_carry_a_check_costs_nothing_but_the_try() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    make_known(&sandbox, &fake, "fixture echo hello").await;
    fake.sessions(Sessions::Refused);
    let (asked, hellos) = (fake.calls().len(), fake.hellos().len());

    let ran = run(&sandbox, &fake, "fixture echo hello").await;
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "hello\n", "once");
    assert_eq!(
        fake.calls().len(),
        asked + 1,
        "made as every call was before"
    );
    assert_eq!(fake.hellos().len(), hellos + 1);
    assert_eq!(ran.stderr.lines().count(), 2, "{}", ran.stderr);
}

#[tokio::test]
async fn a_server_keeps_its_session_for_the_next_check() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    let mut client = McpClient::start(sandbox.command(&fake, Some(KEY))).await;
    let mut straight = 0;
    for round in 0..40 {
        let result = client
            .call("check", json!({"command": "fixture echo hello"}))
            .await;
        assert_eq!(result["structuredContent"]["passed"], true, "{result}");
        straight = fake.session_calls();
        if straight == 3 {
            break;
        }
        assert!(round < 39, "checks go on a session");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(straight, 3);
    let opened = &fake.state.sessions_opened;
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 1);
    client.stop().await;
}

#[tokio::test]
async fn a_check_that_asks_for_none_gets_none() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("CONTEXTSTREAM_SESSION_GRANT", "off");
    let mut client = McpClient::start(command).await;
    for _ in 0..3 {
        client
            .call("check", json!({"command": "fixture echo hello"}))
            .await;
    }
    client.stop().await;
    assert!(fake.state.grants.lock().unwrap().is_empty());
    assert_eq!(fake.session_calls(), 0);
}

/// Start `command`, and ask it to end once it has printed something.
#[cfg(unix)]
async fn start_and_stop(sandbox: &Sandbox, fake: &Fake, command: &str) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut child = sandbox
        .command(fake, Some(KEY))
        .args(["run", "--no-local", "--", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next_line().await.unwrap().unwrap(), "long tick 1");
    let id = child.id().unwrap().to_string();
    let asked = std::process::Command::new("kill")
        .args(["-TERM", &id])
        .status()
        .unwrap();
    assert!(asked.success());
    assert_eq!(child.wait().await.unwrap().code(), Some(143));
}

#[cfg(unix)]
#[tokio::test]
async fn a_check_that_is_stopped_on_a_session_stops_there_too() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    let mut started = 0;
    while fake.session_calls() == 0 {
        start_and_stop(&sandbox, &fake, "fixture slow 30000 long").await;
        started += 1;
        assert!(started < 20, "a run of it goes straight to the service");
    }
    for _ in 0..100 {
        if fake.state.abandoned.lock().unwrap().len() == started {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the service heard of every stop");
}
