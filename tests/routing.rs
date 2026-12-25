//! Checks that Claude Code types and this program hands over, from end to end: the settings,
//! the hook, the line it makes, and what comes of it.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::{git, text_of, Fake, McpClient, Sandbox, KEY};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// A machine with Claude Code, and a `fixture` program that says it ran here.
struct Desk {
    fake: Fake,
    sandbox: Sandbox,
    key: Option<&'static str>,
}

struct Ran {
    /// The line that was run.
    line: String,
    out: String,
    code: i32,
}

impl Desk {
    async fn new() -> Self {
        let sandbox = Sandbox::new();
        std::fs::create_dir_all(sandbox.home.join(".claude")).unwrap();
        let bin = sandbox.home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("fixture");
        std::fs::write(
            &program,
            "#!/bin/sh\necho \"here: $*\"\n[ \"$1\" != fail ]\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            fake: Fake::start().await,
            sandbox,
            key: Some(KEY),
        }
    }

    /// One with the hook in Claude Code's settings.
    async fn routed() -> Self {
        let desk = Self::new().await;
        let on = desk.cli(&["routing", "on"]).await;
        assert_eq!(on.code, 0, "{}", on.out);
        desk
    }

    fn settings_path(&self) -> PathBuf {
        self.sandbox.home.join(".claude/settings.json")
    }

    fn settings(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.settings_path()).unwrap()).unwrap()
    }

    fn with_env(&self, command: &mut tokio::process::Command) {
        let path = std::env::var("PATH").unwrap_or_default();
        let bin = self.sandbox.home.join("bin");
        command
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("CLAUDECODE", "1")
            .env("CLAUDE_PROJECT_DIR", &self.sandbox.project);
    }

    fn command(&self) -> tokio::process::Command {
        let mut command = self.sandbox.command(&self.fake, self.key);
        self.with_env(&mut command);
        command
    }

    async fn cli(&self, args: &[&str]) -> Ran {
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        Ran {
            line: args.join(" "),
            out: String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr),
            code: output.status.code().unwrap_or(-1),
        }
    }

    /// Call the hook in the settings for an event, as Claude Code does.
    async fn hook(&self, event: &str, call: Value) -> Option<Value> {
        let settings = self.settings();
        let hook = settings["hooks"][event][0]["hooks"][0]["command"].as_str()?;
        let mut call = call;
        call["hook_event_name"] = json!(event);
        call["tool_name"] = json!("Bash");
        call["cwd"] = json!(self.sandbox.project);
        let mut command = tokio::process::Command::new("sh");
        command
            .env_clear()
            .env("HOME", &self.sandbox.home)
            .env("MACHINESTREAM_API_URL", &self.fake.api_url)
            .current_dir(&self.sandbox.project)
            .args(["-c", hook])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        self.with_env(&mut command);
        if let Some(key) = self.key {
            command.env("MACHINESTREAM_API_KEY", key);
        }
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(call.to_string().as_bytes()).await.unwrap();
        drop(input);
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        serde_json::from_slice(&output.stdout).ok()
    }

    /// What Claude Code does with a line it types: the hook before it, the line in a shell with
    /// both streams in one place, and the hook after it.
    async fn types(&self, line: &str) -> Ran {
        let input = json!({"command": line, "description": "Run it"});
        let answer = self.hook("PreToolUse", json!({"tool_input": input})).await;
        let changed = answer.map(|answer| {
            let said = &answer["hookSpecificOutput"];
            assert_eq!(
                said["permissionDecision"],
                Value::Null,
                "no decision of its own"
            );
            assert_eq!(said["updatedInput"]["description"], "Run it");
            said["updatedInput"]["command"]
                .as_str()
                .unwrap()
                .to_string()
        });
        let run = changed.unwrap_or_else(|| line.to_string());
        let place = self.sandbox.home.join("output.txt");
        let file = std::fs::File::create(&place).unwrap();
        let started = Instant::now();
        let mut shell = tokio::process::Command::new("bash");
        shell
            .env_clear()
            .env("HOME", &self.sandbox.home)
            .env("MACHINESTREAM_API_URL", &self.fake.api_url)
            .current_dir(&self.sandbox.project)
            .args(["-c", &run])
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file);
        self.with_env(&mut shell);
        if let Some(key) = self.key {
            shell.env("MACHINESTREAM_API_KEY", key);
        }
        let status = shell.status().await.unwrap();
        let code = status.code().unwrap_or(-1);
        let out = std::fs::read_to_string(&place).unwrap();
        let mut call = json!({
            "tool_input": {"command": run},
            "duration_ms": started.elapsed().as_millis() as u64,
        });
        let event = if code == 0 {
            call["tool_response"] = json!({"stdout": out});
            "PostToolUse"
        } else {
            call["error"] = json!(format!("Exit code {code}\n{out}"));
            "PostToolUseFailure"
        };
        self.hook(event, call).await;
        Ran {
            line: run,
            out,
            code,
        }
    }

    /// How many commands ran at the service.
    fn there(&self) -> usize {
        self.fake.hellos().len()
    }
}

#[tokio::test]
async fn a_typed_check_runs_there_and_the_rest_of_the_line_here() {
    let desk = Desk::routed().await;
    let passed = desk.types("fixture echo hello").await;
    assert!(
        passed
            .line
            .ends_with("machinestream-mcp check 'fixture echo hello'"),
        "{}",
        passed.line
    );
    assert_eq!(passed.code, 0, "{}", passed.out);
    assert!(passed.out.starts_with("hello\n"), "{}", passed.out);
    assert!(passed.out.contains("Passed (exit 0)"), "{}", passed.out);
    assert_eq!(passed.out.lines().count(), 2, "{}", passed.out);
    assert_eq!(desk.there(), 1);

    let line = "touch made-here && fixture echo a b 2>&1 | tail -1; echo \"exit: $?\"";
    let mixed = desk.types(line).await;
    assert_eq!(desk.there(), 2, "{}", mixed.line);
    assert!(desk.sandbox.project.join("made-here").is_file());
    assert!(mixed
        .line
        .contains("check 'fixture echo a b' 2>&1 | tail -1"));
    assert!(mixed.out.ends_with("exit: 0\n"), "{}", mixed.out);

    let failed = desk.types("fixture fail").await;
    assert_eq!(failed.code, 101);
    assert!(failed.out.contains("error[E0001]"), "{}", failed.out);
    assert!(
        failed
            .out
            .contains("run it here: MACHINESTREAM=off fixture fail"),
        "{}",
        failed.out
    );

    // Not a check, or not one the service takes.
    for line in [
        "ls README.md",
        "git status --short",
        "cat README.md | wc -l",
    ] {
        assert_eq!(desk.types(line).await.line, line);
    }
    assert_eq!(desk.there(), 3);
}

#[tokio::test]
async fn a_check_that_passed_before_names_what_changed_since() {
    let desk = Desk::routed().await;
    assert_eq!(desk.types("fixture gate").await.code, 0);
    std::fs::write(desk.sandbox.project.join("src/broken.rs"), "junk\n").unwrap();
    let failed = desk.types("fixture gate").await;
    assert_eq!(failed.code, 1);
    assert!(
        failed.out.contains("This command last passed"),
        "{}",
        failed.out
    );
    assert!(failed.out.contains("src/broken.rs"), "{}", failed.out);
}

#[tokio::test]
async fn a_build_says_where_its_files_are_and_a_check_after_it_how_to_have_them() {
    let desk = Desk::routed().await;
    let built = desk.types("fixture build").await;
    assert_eq!(built.code, 0, "{}", built.out);
    assert!(
        built
            .out
            .contains("The files it built are there, not here."),
        "{}",
        built.out
    );
    let hint = "run both on one line: fixture build && fixture fail";
    let failed = desk.types("fixture fail").await;
    assert!(failed.out.contains(hint), "{}", failed.out);
    // Built here since, it is this machine that has the files.
    assert_eq!(
        desk.types("MACHINESTREAM=off fixture build").await.out,
        "here: build\n"
    );
    let failed = desk.cli(&["check", "fixture fail"]).await;
    assert!(!failed.out.contains(hint), "{}", failed.out);
}

#[tokio::test]
async fn what_the_service_does_not_run_runs_here_when_it_is_typed_again() {
    let desk = Desk::routed().await;
    let refused = desk.types("fixture refuse this").await;
    assert_eq!(refused.code, 75);
    assert_eq!(
        refused.out,
        "machinestream: nothing ran: the fixture service declines this command. To run it on this machine, enter it again: fixture refuse this\n"
    );
    let again = desk.types("fixture refuse this").await;
    assert_eq!(again.line, "fixture refuse this");
    assert_eq!(again.out, "here: refuse this\n");
    // Another command still goes.
    assert!(desk.types("fixture echo x").await.line.contains(" check "));
    let shown = desk.cli(&["routing"]).await;
    assert!(shown.out.starts_with("On: "), "{}", shown.out);

    // Out of credits is about every command, until the service is found ready again.
    let broke = desk.types("fixture credits").await;
    assert_eq!(broke.code, 75, "{}", broke.out);
    let waits = desk.types("fixture echo y").await;
    assert_eq!(waits.out, "here: echo y\n");
    let shown = desk.cli(&["routing"]).await;
    assert!(
        shown.out.contains("Every check stays here now: "),
        "{}",
        shown.out
    );
    assert_eq!(desk.cli(&["status"]).await.code, 0);
    assert!(desk.types("fixture gate").await.line.contains(" check "));
}

#[tokio::test]
async fn the_switch_keeps_a_command_here_and_says_so() {
    let desk = Desk::routed().await;
    let kept = desk.types("MACHINESTREAM=off fixture echo x").await;
    assert_eq!(kept.out, "here: echo x\n");
    let next = desk.types("fixture echo x").await;
    assert_eq!(next.out, "here: echo x\n", "it was meant");
    let why = desk.cli(&["routing", "why", "fixture echo x"]).await;
    assert!(why.out.contains("stays here"), "{}", why.out);
    assert!(why.out.contains("on purpose"), "{}", why.out);
    let shown = desk.cli(&["routing"]).await;
    assert!(
        shown.out.contains("fixture echo x (for 7 days: "),
        "{}",
        shown.out
    );
    // Asked for by name it goes there, and is no longer kept: it runs where it is quicker.
    let asked = desk.types("MACHINESTREAM=on fixture echo x").await;
    assert!(
        asked.line.ends_with(" check 'fixture echo x'"),
        "{}",
        asked.line
    );
    assert_eq!(asked.code, 0);
    let why = desk.cli(&["routing", "why", "fixture echo x"]).await;
    assert!(!why.out.contains("on purpose"), "{}", why.out);
    let shown = desk.cli(&["routing"]).await;
    assert!(!shown.out.contains("Kept here"), "{}", shown.out);
}

#[tokio::test]
async fn check_runs_nothing_on_this_machine() {
    let mut desk = Desk::routed().await;
    let refused = desk.cli(&["check", "touch never"]).await;
    assert_eq!(refused.code, 75, "{}", refused.out);
    assert!(refused.out.contains("nothing ran: "), "{}", refused.out);
    let away = desk.cli(&["check", "fixture hostfault"]).await;
    assert_eq!(away.code, 75, "{}", away.out);
    assert_eq!(
        away.out,
        "Killed\nmachinestream: that run does not count: the failure was the host's, not your change: the fixture host failed. To run it on this machine, enter it again: fixture hostfault\n"
    );

    let elsewhere = desk
        .cli(&["--root", "/tmp", "check", "fixture echo x"])
        .await;
    assert_eq!(elsewhere.code, 2, "{}", elsewhere.out);
    let output = desk
        .command()
        .env("MACHINESTREAM_ROOT", "/")
        .args(["check", "fixture echo about this folder"])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "the folder it is run in");

    desk.key = None;
    let nobody = desk.cli(&["check", "touch never"]).await;
    assert_eq!(nobody.code, 75);
    assert!(
        nobody
            .out
            .contains("Sign in with: machinestream-mcp login."),
        "{}",
        nobody.out
    );
    assert!(!desk.sandbox.project.join("never").exists());
    assert_eq!(desk.types("fixture echo x").await.out, "here: echo x\n");
}

#[tokio::test]
async fn a_check_that_is_stopped_stops_there_too() {
    let desk = Desk::routed().await;
    let mut child = desk
        .command()
        .args(["check", "fixture slow 20000 long"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("it ends soon")
        .unwrap();
    assert_eq!(status.code(), Some(143));
    let deadline = Instant::now() + Duration::from_secs(5);
    while desk.fake.state.abandoned.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the service was told");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_list_of_commands_is_read_again_in_the_background() {
    let desk = Desk::new().await;
    // Turned on, and then the list is gone.
    assert_eq!(desk.cli(&["routing", "on"]).await.code, 0);
    let lists = || -> Vec<PathBuf> {
        std::fs::read_dir(desk.sandbox.home.join(".contextstream"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.to_string_lossy().contains("hints"))
            .collect()
    };
    let list = lists().pop().expect("a list is kept");
    std::fs::rename(&list, desk.sandbox.home.join("aside.json")).unwrap();
    assert_eq!(desk.types("fixture echo x").await.out, "here: echo x\n");
    let deadline = Instant::now() + Duration::from_secs(10);
    while lists().is_empty() {
        assert!(Instant::now() < deadline, "the list was read again");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(desk.types("fixture echo x").await.line.contains(" check "));
}

#[tokio::test]
async fn turning_it_on_and_off_leaves_everything_else_in_the_settings() {
    let desk = Desk::new().await;
    let own = "{\n  // mine\n  \"model\": \"opus\",\n  \"permissions\": { \"allow\": [\"Bash(ls:*)\"], \"deny\": [\"Read(.env)\"] },\n}\n";
    std::fs::write(desk.settings_path(), own).unwrap();
    let off = desk.cli(&["routing"]).await;
    assert!(off.out.starts_with("Off: "), "{}", off.out);
    let on = desk.cli(&["routing", "on"]).await;
    assert_eq!(on.code, 0, "{}", on.out);
    let text = std::fs::read_to_string(desk.settings_path()).unwrap();
    assert!(text.contains("// mine"), "{text}");
    assert!(text.contains("machinestream-mcp check *)"), "{text}");
    let again = desk.cli(&["routing", "on"]).await;
    assert_eq!(again.out, "It was on already.\n");
    assert_eq!(std::fs::read_to_string(desk.settings_path()).unwrap(), text);

    // Somebody else's rule holds for the line as it was typed.
    let denied = text.replace(
        "\"Read(.env)\"",
        "\"Read(.env)\", \"Bash(fixture echo secret*)\"",
    );
    std::fs::write(desk.settings_path(), denied).unwrap();
    let line = "fixture echo secret things";
    let call = json!({"tool_input": {"command": line}});
    // The file has comments, which this test's reader does not take: ask the program itself.
    let mut hook = desk
        .command()
        .args(["hook", "claude-code"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut asked = call.clone();
    asked["hook_event_name"] = json!("PreToolUse");
    asked["tool_name"] = json!("Bash");
    asked["cwd"] = json!(desk.sandbox.project);
    let mut input = hook.stdin.take().unwrap();
    input.write_all(asked.to_string().as_bytes()).await.unwrap();
    drop(input);
    let answered = hook.wait_with_output().await.unwrap();
    assert!(answered.stdout.is_empty(), "a denied line stays as typed");

    std::fs::write(desk.settings_path(), &text).unwrap();
    assert_eq!(desk.cli(&["routing", "off"]).await.code, 0);
    assert_eq!(std::fs::read_to_string(desk.settings_path()).unwrap(), own);
    assert_eq!(
        desk.cli(&["routing", "off"]).await.out,
        "It was off already.\n"
    );
}

#[tokio::test]
async fn the_server_says_so_to_claude_code_and_to_nobody_else() {
    let desk = Desk::new().await;
    let mut before = McpClient::start(desk.command()).await;
    assert!(!before.instructions.contains("MACHINESTREAM=off"));
    let status = before.call("status", json!({})).await;
    assert_eq!(
        status["structuredContent"]["claude_code_sends_checks"],
        false
    );
    let offered = before.call("setup", json!({})).await;
    assert!(
        text_of(&offered).contains(" routing on` in a terminal."),
        "{offered}"
    );
    before.stop().await;

    assert_eq!(desk.cli(&["routing", "on"]).await.code, 0);
    let mut after = McpClient::start(desk.command()).await;
    assert!(after.instructions.contains("MACHINESTREAM=off"));
    let status = after.call("status", json!({})).await;
    assert_eq!(
        status["structuredContent"]["claude_code_sends_checks"],
        true
    );
    let ready = after.call("setup", json!({})).await;
    assert!(!text_of(&ready).contains("routing on"), "{ready}");
    after.stop().await;

    let mut other = McpClient::start(desk.sandbox.command(&desk.fake, Some(KEY))).await;
    assert!(!other.instructions.contains("MACHINESTREAM=off"));
    let status = other.call("status", json!({})).await;
    assert_eq!(
        status["structuredContent"]["claude_code_sends_checks"],
        Value::Null
    );
    other.stop().await;
}

#[tokio::test]
async fn a_type_check_takes_the_generated_types_git_ignores_with_it() {
    let desk = Desk::routed().await;
    let project = &desk.sandbox.project;
    std::fs::create_dir_all(project.join(".next/types")).unwrap();
    std::fs::write(project.join(".gitignore"), ".next/\n").unwrap();
    std::fs::write(
        project.join(".next/types/routes.d.ts"),
        "type Routes = '/';\n",
    )
    .unwrap();
    std::fs::write(project.join("app.ts"), "const here: Routes = '/';\n").unwrap();
    std::fs::write(
        project.join("tsconfig.json"),
        r#"{"compilerOptions": {"noEmit": true}, "include": ["*.ts", ".next/types/**/*.ts"]}"#,
    )
    .unwrap();
    git(project, &["add", "-A"]);
    git(project, &["commit", "-q", "-m", "Types"]);
    let ran = desk.cli(&["check", "npx tsc --noEmit"]).await;
    let hello = desk.fake.hellos().pop().expect("it was sent");
    let sent = hello["overlay"].to_string();
    assert!(
        sent.contains(".next/types/routes.d.ts"),
        "{sent} {}",
        ran.out
    );
    assert!(!hello["exact"].is_null(), "{hello}");
}
