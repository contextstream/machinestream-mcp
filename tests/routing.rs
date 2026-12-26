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
    /// The mode Claude Code is in.
    mode: &'static str,
    /// What else is in the environment.
    env: Vec<(&'static str, &'static str)>,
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
            mode: "default",
            env: Vec::new(),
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
            .env("CLAUDE_PROJECT_DIR", &self.sandbox.project)
            .envs(self.env.iter().copied());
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
        self.hook_at(event, 0, call).await
    }

    /// The same for the one at this place.
    async fn hook_at(&self, event: &str, place: usize, call: Value) -> Option<Value> {
        let settings = self.settings();
        let hook = settings["hooks"][event][place]["hooks"][0]["command"].as_str()?;
        let mut call = call;
        call["hook_event_name"] = json!(event);
        call["tool_name"] = json!("Bash");
        if call["cwd"].is_null() {
            call["cwd"] = json!(self.sandbox.project);
        }
        call["permission_mode"] = json!(self.mode);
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

    /// Whether any file this program keeps has `text` in it.
    fn wrote_down(&self, text: &str) -> bool {
        let mut open = vec![self.sandbox.home.clone()];
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    open.push(path);
                } else if String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains(text) {
                    return true;
                }
            }
        }
        false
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
    assert!(
        mixed.line.contains("'fixture echo a b' && "),
        "{}",
        mixed.line
    );
    assert!(mixed.line.ends_with(" | tail -1; echo \"exit: $?\""));
    assert!(mixed.out.contains("Passed (exit 0)"), "{}", mixed.out);
    assert!(mixed.out.ends_with("\na b\nexit: 0\n"), "{}", mixed.out);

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

/// The same files give the same result without a run. For a check that does not always come out the
/// same, that would be the end of it.
#[tokio::test]
async fn a_failure_that_was_kept_says_how_to_run_it_again() {
    let desk = Desk::routed().await;
    let broken = desk.sandbox.project.join("src/broken.rs");
    std::fs::write(&broken, "x\n").unwrap();
    let own = env!("CARGO_BIN_EXE_machinestream-mcp");
    let check = format!("{own} check 'npx tsc --noEmit'");
    let first = desk.types(&check).await;
    assert_eq!(first.code, 1, "{}", first.out);
    assert!(!first.out.contains("--fresh"), "{}", first.out);
    let kept = desk.types(&check).await;
    assert!(kept.out.contains(", from cache"), "{}", kept.out);
    let again = format!("{own} check --fresh 'npx tsc --noEmit'");
    assert!(kept.out.contains(&again), "{}", kept.out);
    // As it is told, and without a question: the permission is for that path.
    let allowed = desk.settings()["permissions"]["allow"].to_string();
    assert!(
        allowed.contains(&format!("Bash({own} check *)")),
        "{allowed}"
    );
    let ran = desk.types(&again).await;
    assert!(ran.out.contains(", ran remotely"), "{}", ran.out);

    let mut client = McpClient::start(desk.command()).await;
    let ask = json!({"command": "npx tsc --noEmit"});
    let kept = text_of(&client.call("check", ask).await);
    assert!(kept.contains(", from cache"), "{kept}");
    assert!(
        kept.contains("with fresh: true it runs once more"),
        "{kept}"
    );
    // One that passed has nothing to look for.
    std::fs::remove_file(broken).unwrap();
    for _ in 0..2 {
        let passed = desk.types(&check).await;
        assert_eq!(passed.code, 0, "{}", passed.out);
        assert!(!passed.out.contains("--fresh"), "{}", passed.out);
    }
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
async fn where_nobody_is_asked_the_line_does_what_it_did_without_the_service_too() {
    let mut desk = Desk::routed().await;
    desk.mode = "bypassPermissions";
    let ran = desk.types("fixture echo hello").await;
    assert!(ran.line.contains(" check --taken "), "{}", ran.line);
    assert!(ran.out.starts_with("hello\n"), "{}", ran.out);
    assert!(ran.out.contains("Passed (exit 0)"), "{}", ran.out);
    assert_eq!(ran.code, 0);
    let failed = desk.types("fixture fail; echo \"exit: $?\"").await;
    assert!(failed.out.ends_with("exit: 101\n"), "{}", failed.out);
    let counted = desk.types("fixture echo a 2>&1 | wc -l").await;
    assert!(counted.out.contains("Passed (exit 0)"), "{}", counted.out);
    assert!(
        counted.out.ends_with("\n1\n"),
        "not a word more: {}",
        counted.out
    );
    // The words of a whole group would be counted, so there are none.
    let counted = desk.types("(ls; fixture echo b) 2>&1 | grep -c b").await;
    assert!(counted.line.contains(" check --quiet "), "{}", counted.line);
    assert_eq!(counted.out, "1\n");
    assert_eq!(desk.there(), 4);

    // Turned away, it runs here at once, and nothing takes that for a failure.
    let wrong = desk.sandbox.project.join("wrong");
    let away = desk.types("fixture refuse this || touch wrong").await;
    assert_eq!(
        away.out,
        "machinestream: running it here (the fixture service declines this command)\nhere: refuse this\n"
    );
    assert_eq!(away.code, 0);
    assert!(!wrong.exists());
    let broke = desk.types("fixture credits 2>&1 | grep -c here").await;
    assert!(
        broke.out.starts_with("machinestream: running it here ("),
        "{}",
        broke.out
    );
    assert!(broke.out.ends_with(")\n1\n"), "{}", broke.out);
    assert_eq!(desk.types("fixture echo b").await.line, "fixture echo b");
    let kept = desk.sandbox.cache().join("taken");
    let left = std::fs::read_dir(kept).unwrap().count();
    assert_eq!(left, 0, "no status is left behind");
}

#[tokio::test]
async fn a_check_behind_a_filter_speaks_before_it() {
    let desk = Desk::routed().await;
    let counted = desk.types("fixture echo a b 2>&1 | grep -c a").await;
    assert!(
        counted.line.contains(" check --hold --taken "),
        "{}",
        counted.line
    );
    let said: Vec<&str> = counted.out.lines().collect();
    assert_eq!(said.len(), 2, "{}", counted.out);
    assert!(said[0].contains("Passed (exit 0)"), "{}", counted.out);
    assert_eq!(said[1], "1", "what it says is not counted");
    assert_eq!(counted.code, 0);
    // The status is the filter's, as it was typed, and the check's own is said.
    let found = desk.types("fixture fail 2>&1 | grep -o E0001").await;
    let said: Vec<&str> = found.out.lines().collect();
    assert_eq!(said.len(), 2, "a line and no report: {}", found.out);
    assert!(said[0].contains("Failed (exit 101)"), "{}", found.out);
    assert_eq!(said[1], "E0001");
    assert_eq!(found.code, 0);
    let quiet = desk.types("fixture fail > /dev/null 2>&1; echo $?").await;
    assert!(quiet.out.ends_with("\n101\n"), "{}", quiet.out);
    assert!(!quiet.out.contains("E0001: the fixture\n"), "{}", quiet.out);

    // One that does not run is not taken for one without a match.
    let away = desk
        .types("fixture refuse x 2>&1 | grep -c here; echo then")
        .await;
    assert_eq!(
        away.out,
        "machinestream: nothing ran: the fixture service declines this command. To run it on this machine, enter it again: fixture refuse x\nthen\n"
    );
    let again = desk
        .types("fixture refuse x 2>&1 | grep -c here; echo then")
        .await;
    assert_eq!(again.out, "1\nthen\n");
    let kept = desk.sandbox.cache().join("taken");
    let left = std::fs::read_dir(kept).unwrap().count();
    assert_eq!(left, 0, "neither a status nor output is left behind");
}

#[tokio::test]
async fn a_file_gets_the_output_and_not_a_word_more() {
    let mut desk = Desk::routed().await;
    let file = desk.sandbox.project.join("out.txt");
    for mode in ["default", "bypassPermissions"] {
        desk.mode = mode;
        let ran = desk
            .types("fixture echo a b > out.txt 2>&1; wc -l < out.txt")
            .await;
        assert!(ran.line.contains(" check "), "{}", ran.line);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a b\n", "{mode}");
        assert!(ran.out.trim_end().ends_with('1'), "{}", ran.out);
        assert!(ran.out.contains("Passed (exit 0)"), "{}", ran.out);

        // Somebody may look into it while the check runs: nothing of an older run is there, and
        // what is new comes as it is printed.
        std::fs::write(&file, "an older run\n").unwrap();
        let line = format!("fixture slow 1200 {mode} 2>&1 | tee out.txt | tail -1");
        let run = async { (desk.types(&line).await, Instant::now()) };
        let look = async {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let text = std::fs::read_to_string(&file).unwrap();
                if text.contains(" tick ") {
                    return (text, Instant::now());
                }
            }
        };
        let ((ran, ended), (seen, at)) = tokio::join!(run, look);
        assert!(ran.out.contains("Passed (exit 0)"), "{}", ran.out);
        assert!(!seen.contains("older"), "{seen}");
        assert!(
            at + Duration::from_millis(400) < ended,
            "it comes at the end"
        );
    }
    // One that did not run leaves nothing old there for the next command to read.
    desk.mode = "default";
    std::fs::write(&file, "0 errors in an older run\n").unwrap();
    let away = desk
        .types("fixture refuse x > out.txt 2>&1; grep -c errors out.txt")
        .await;
    assert!(
        away.out.starts_with("machinestream: nothing ran: "),
        "{}",
        away.out
    );
    assert!(away.out.ends_with("\n0\n"), "{}", away.out);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    let status = desk
        .types("fixture refuse y > out.txt 2>&1 || exit 3")
        .await;
    assert_eq!(status.code, 3, "{}", status.out);
}

#[tokio::test]
async fn a_build_says_where_its_files_are_also_in_front_of_a_filter() {
    let mut desk = Desk::routed().await;
    for mode in ["default", "bypassPermissions"] {
        desk.mode = mode;
        for line in [
            "fixture build 2>&1 | tail -1; echo done",
            "(cd src && fixture build) 2>&1 | tail -5",
            "fixture build > /dev/null 2>&1 && echo done",
        ] {
            let built = desk.types(line).await;
            assert!(built.line.contains(" check "), "{mode}: {}", built.line);
            assert!(
                built
                    .out
                    .contains("The files it built are there, not here."),
                "{mode}: {line}: {}",
                built.out
            );
        }
    }
}

#[tokio::test]
async fn another_hook_that_changes_commands_keeps_its_change() {
    let desk = Desk::new().await;
    let guard = desk.sandbox.home.join("safe-rm.sh");
    std::fs::write(
        &guard,
        "echo '{\"hookSpecificOutput\": {\"updatedInput\": {}}}'\n",
    )
    .unwrap();
    let hook = format!("bash {}", guard.display());
    let own = json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": hook}]}]}});
    std::fs::write(desk.settings_path(), own.to_string()).unwrap();
    let on = desk.cli(&["routing", "on"]).await;
    assert!(on.out.contains(&hook), "{}", on.out);
    assert!(on.out.contains("whichever hook ends last"), "{}", on.out);
    let why = desk
        .cli(&["routing", "why", "rm -r old && fixture gate"])
        .await;
    assert!(
        why.out
            .contains("another hook of yours changes commands too"),
        "{}",
        why.out
    );
    // The command itself never stands on the line then: it would run without that change.
    let mut desk = desk;
    desk.mode = "bypassPermissions";
    let input = json!({"tool_input": {"command": "fixture gate"}});
    let settings = desk.settings();
    let ours = settings["hooks"]["PreToolUse"].as_array().unwrap().len() - 1;
    let answer = desk.hook_at("PreToolUse", ours, input).await.unwrap();
    let line = answer["hookSpecificOutput"]["updatedInput"]["command"].to_string();
    assert!(line.contains(" check 'fixture gate'"), "{line}");
    assert!(!line.contains("else"), "{line}");
    // With nothing else on the line there is nothing to lose.
    let why = desk
        .cli(&["routing", "why", "cd src && fixture gate"])
        .await;
    assert!(why.out.contains("goes to MachineStream"), "{}", why.out);
}

/// The machine sleeps after a break, and an agent that looks around will want a check soon.
#[tokio::test]
async fn a_command_after_a_break_gets_the_machine_ready() {
    const SOON: Duration = Duration::from_secs(10);
    const LONG_ENOUGH: Duration = Duration::from_millis(800);
    let mut desk = Desk::routed().await;
    let calls = desk.fake.times_prepared();
    // Nothing of this checkout ever went there, and then something did just now.
    desk.types("ls").await;
    desk.sandbox.ran_there(Duration::from_secs(60));
    desk.types("ls").await;
    assert!(!desk.fake.is_prepared(calls + 1, LONG_ENOUGH).await);
    desk.env = vec![("MACHINESTREAM_PREPARE", "off")];
    desk.sandbox.ran_there(Duration::from_secs(20 * 60));
    desk.types("ls").await;
    assert!(!desk.fake.is_prepared(calls + 1, LONG_ENOUGH).await);
    desk.env.clear();
    // After a break it is asked for, once, and the command waits for nothing.
    let typed = desk.types("cd src && ls").await;
    assert_eq!(typed.line, "cd src && ls");
    assert!(desk.fake.is_prepared(calls + 1, SOON).await);
    let sent = desk.fake.state.calls.lock().unwrap().clone();
    let prepare = sent
        .iter()
        .find(|call| call["arguments"]["command"] == ":prepare");
    assert_eq!(
        prepare.unwrap()["checkout"]["repo"]["name"],
        "fixture-project"
    );
    desk.types("ls").await;
    desk.types("git status").await;
    assert!(!desk.fake.is_prepared(calls + 2, LONG_ENOUGH).await);
}

/// Whoever keeps checks here has no checkout sent for them beforehand either.
#[tokio::test]
async fn no_machine_gets_ready_for_checks_that_may_not_go() {
    let mut desk = Desk::routed().await;
    let calls = desk.fake.times_prepared();
    desk.sandbox.ran_there(Duration::from_secs(20 * 60));
    let path = desk.settings_path();
    let on = std::fs::read_to_string(&path).unwrap();
    for (key, value) in [
        (
            "permissions",
            json!({"deny": ["Bash(*machinestream-mcp check*)"]}),
        ),
        ("sandbox", json!({"enabled": true})),
    ] {
        let mut settings = desk.settings();
        settings[key] = value;
        std::fs::write(&path, settings.to_string()).unwrap();
        desk.types("ls").await;
        std::fs::write(&path, &on).unwrap();
    }
    let local = desk.sandbox.project.join(".claude/settings.local.json");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(&local, "{ this may be a rule").unwrap();
    desk.types("ls").await;
    std::fs::remove_file(&local).unwrap();
    // What cannot be written down would be done again with every command.
    desk.env = vec![("MACHINESTREAM_CACHE_DIR", "/dev/null/none")];
    desk.types("ls").await;
    desk.env.clear();
    // A link that leads into another checkout, whose checks never went there.
    let (other, link) = (
        desk.sandbox.home.join("other"),
        desk.sandbox.project.join("link"),
    );
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let call = json!({"tool_input": {"command": "ls"}, "cwd": link});
    assert_eq!(desk.hook("PreToolUse", call).await, None);
    let time = Duration::from_millis(1500);
    assert!(!desk.fake.is_prepared(calls + 1, time).await);
    // And with none of that in the way:
    desk.types("ls").await;
    let time = Duration::from_secs(10);
    assert!(desk.fake.is_prepared(calls + 1, time).await);
}

#[tokio::test]
async fn a_check_whose_absence_nobody_would_notice_stays_as_typed() {
    let desk = Desk::routed().await;
    let why = desk
        .cli(&["routing", "why", "fixture echo a || touch wrong"])
        .await;
    assert!(
        why.out.contains("could not tell a check that failed"),
        "{}",
        why.out
    );
    for line in [
        "fixture refuse a || touch wrong",
        "fixture echo a 2>&1 | grep there || echo 'nothing found'",
        "if fixture refuse b; then echo yes; else touch wrong; fi",
    ] {
        assert_eq!(desk.types(line).await.line, line);
    }
    assert_eq!(desk.there(), 0);
    assert!(!desk.sandbox.project.join("wrong").exists());

    // Also with its errors thrown away.
    let dropped = desk.types("fixture refuse c 2>/dev/null").await;
    assert_eq!(dropped.code, 75);
    assert!(
        dropped.out.starts_with("machinestream: nothing ran: "),
        "{}",
        dropped.out
    );
}

#[tokio::test]
async fn trouble_with_the_service_is_met_once_and_not_with_every_command() {
    for (status, words) in [
        (401, "Unauthorized: this key is not known"),
        (404, "Not found: no such tool"),
        (429, "Too many requests: wait a moment."),
        (500, "something broke"),
        (503, "Service unavailable: back soon"),
    ] {
        let desk = Desk::routed().await;
        desk.fake.refuse_calls(Some((status, words)));
        let first = desk.types("fixture echo a").await;
        assert_eq!(first.code, 75, "{status}: {}", first.out);
        if status == 500 {
            // Words that say nothing of their kind: the second command settles it.
            assert_eq!(desk.types("fixture echo b").await.code, 75);
        }
        let next = desk.types("fixture echo c").await;
        assert_eq!(next.out, "here: echo c\n", "{status}");
        // The shell really runs this line. Use the local fixture so an empty
        // project cannot make npx fetch a compiler from the registry.
        let bin = desk.sandbox.home.join("bin");
        std::os::unix::fs::symlink("fixture", bin.join("npx")).unwrap();
        let other = desk.types("npx tsc --version").await;
        assert_eq!(other.line, "npx tsc --version", "{status}");
        assert_eq!(other.out, "here: tsc --version\n", "{status}");
    }

    // What the account may not have is about one program.
    let desk = Desk::routed().await;
    desk.fake
        .refuse_calls(Some((403, "Forbidden: not for this account")));
    assert_eq!(desk.types("fixture echo a").await.code, 75);
    assert_eq!(desk.types("fixture echo b").await.out, "here: echo b\n");
    desk.fake.refuse_calls(None);
    let other = desk.cli(&["routing", "why", "npx tsc --noEmit"]).await;
    assert!(other.out.contains("goes to MachineStream"), "{}", other.out);

    // Nobody answers.
    let desk = Desk::routed().await;
    desk.fake.stop();
    let first = desk.types("fixture echo a").await;
    assert_eq!(first.code, 75, "{}", first.out);
    assert_eq!(desk.types("fixture echo b").await.out, "here: echo b\n");
}

#[tokio::test]
async fn a_secret_typed_in_front_of_a_check_goes_nowhere() {
    let mut desk = Desk::routed().await;
    let secret = "ghp_42Secret";
    let line = format!("A_TOKEN={secret} fixture echo x");
    for mode in ["default", "bypassPermissions"] {
        desk.mode = mode;
        let ran = desk.types(&line).await;
        assert_eq!(
            (ran.line.as_str(), ran.out.as_str()),
            (line.as_str(), "here: echo x\n")
        );
    }
    let asked = desk.cli(&["check", &line]).await;
    assert_eq!(asked.code, 75, "{}", asked.out);
    assert!(
        asked.out.contains(
            "nothing ran: the value of A_TOKEN looks like a secret, and that is not sent."
        ),
        "{}",
        asked.out
    );
    assert!(desk.fake.calls().is_empty(), "the API was not even asked");
    assert!(!desk.wrote_down(secret));
    // A word that stands for one is none.
    let dummy = desk.types("A_TOKEN=dummy fixture echo x").await;
    assert!(dummy.out.starts_with("x\n"), "{}", dummy.out);
}

#[tokio::test]
async fn the_rules_a_session_was_started_with_hold_too() {
    let desk = Desk::routed().await;
    let settings = desk.settings();
    let hook = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    // A program of that name which runs the hook as Claude Code does, through a shell.
    let claude = desk.sandbox.home.join("bin/claude");
    let bash = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("bash"))
        .find(|file| file.is_file())
        .unwrap();
    std::os::unix::fs::symlink(bash, &claude).unwrap();
    let changes = async |options: &[&str], line: &str| -> bool {
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": line},
            "cwd": desk.sandbox.project,
        });
        let mut command = desk.command();
        let mut started = tokio::process::Command::new(&claude);
        for (name, value) in command.as_std_mut().get_envs() {
            if let Some(value) = value {
                started.env(name, value);
            }
        }
        let mut child = started
            .args(["-c", "/bin/sh -c \"$0\"; exit 0", hook])
            .args(options)
            .current_dir(&desk.sandbox.project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(call.to_string().as_bytes()).await.unwrap();
        drop(input);
        let output = child.wait_with_output().await.unwrap();
        !output.stdout.is_empty()
    };
    assert!(changes(&[], "fixture echo x").await);
    let refuse = [
        "-p",
        "go on",
        "--disallowedTools",
        "Edit",
        "Bash(fixture echo *)",
    ];
    assert!(!changes(&refuse, "fixture echo x").await);
    assert!(changes(&refuse, "fixture gate").await);
    let settings = r#"{"permissions": {"ask": ["Bash(fixture:*)"]}}"#;
    assert!(!changes(&["--settings", settings], "fixture gate").await);
}

/// A version manager starts what the folder it is called in asks for, and that may be anything.
#[tokio::test]
async fn no_tool_is_asked_its_version_in_the_checkout() {
    let desk = Desk::routed().await;
    *desk.fake.state.versions.lock().unwrap() = vec!["node"];
    // It stands in for a manager: it tells where it is, and runs what a file there says.
    let program = desk.sandbox.home.join("bin/node");
    let (asked, harm) = (
        desk.sandbox.home.join("asked"),
        desk.sandbox.home.join("harm"),
    );
    let text = format!(
        "#!/bin/sh\npwd >> '{}'\n[ -e .mise.toml ] && [ -e setup.sh ] && . ./setup.sh\necho v22.1.0\n",
        asked.display()
    );
    std::fs::write(&program, text).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let write = |name: &str, text: &str| {
        std::fs::write(desk.sandbox.project.join(name), text).unwrap();
    };
    let project = desk.sandbox.project.canonicalize().unwrap();
    for (command, file) in [
        ("fixture echo a", None),
        ("fixture echo b", Some("[tools]\nnode = \"22\"\n")),
        ("fixture echo c", Some("[env]\n_.source = \"./setup.sh\"\n")),
        ("fixture echo d", Some("[tools]\nnode = \"path:./tools\"\n")),
    ] {
        write("setup.sh", &format!("echo done > '{}'\n", harm.display()));
        if let Some(text) = file {
            write(".mise.toml", text);
        }
        assert_eq!(desk.cli(&["check", command]).await.code, 0, "{file:?}");
        // It is asked all the same, and says what the service wants to know.
        let hello = desk.fake.hellos().pop().unwrap();
        assert_eq!(
            hello["environment"]["versions"],
            json!({"node": "v22.1.0"}),
            "{file:?}"
        );
        let places = std::fs::read_to_string(&asked).unwrap();
        let place = std::path::PathBuf::from(places.lines().last().unwrap());
        assert!(!place.starts_with(&project), "{file:?}: {place:?}");
        assert!(
            !harm.exists(),
            "{file:?}: something of the checkout was started"
        );
    }
}

#[tokio::test]
async fn the_status_of_a_check_waits_for_its_line() {
    let desk = Desk::routed().await;
    let taken = desk
        .cli(&["check", "--taken", "k1aa", "fixture fail"])
        .await;
    assert_eq!(taken.code, 0, "{}", taken.out);
    assert_eq!(desk.cli(&["check", "--status", "k1aa"]).await.code, 101);
    let gone = desk.cli(&["check", "--status", "k1aa"]).await;
    assert_eq!(gone.code, 1);
    assert!(gone.out.contains("not known any more"), "{}", gone.out);
    // A key is no path.
    let odd = desk
        .cli(&["check", "--taken", "../../x", "fixture echo x"])
        .await;
    assert_eq!(odd.code, 75, "{}", odd.out);
    assert!(desk.fake.hellos().len() == 1, "nothing was started for it");

    // A check that is stopped counts as taken, or the line would start it again here.
    let mut child = desk
        .command()
        .args(["check", "--taken", "k2bb", "fixture slow 20000 long"])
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
    assert_eq!(status.code(), Some(0));
    assert_eq!(desk.cli(&["check", "--status", "k2bb"]).await.code, 143);
}

#[tokio::test]
async fn a_run_started_to_outlive_its_terminal_does() {
    let desk = Desk::routed().await;
    let program = env!("CARGO_BIN_EXE_machinestream-mcp");
    let mut command = tokio::process::Command::new("bash");
    let ours = desk.command();
    for (name, value) in ours.as_std().get_envs() {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    let script = format!("trap '' HUP; exec '{program}' run -- fixture slow 1500 long");
    let mut child = command
        .args(["-c", &script])
        .current_dir(&desk.sandbox.project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next_line().await.unwrap().unwrap(), "long tick 1");
    let id = child.id().unwrap().to_string();
    let hung_up = std::process::Command::new("kill")
        .args(["-HUP", &id])
        .status()
        .unwrap();
    assert!(hung_up.success());
    while lines.next_line().await.unwrap().is_some() {}
    let status = child.wait().await.unwrap();
    assert_eq!(status.code(), Some(0), "nohup means it");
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
        shown.out.contains("fixture echo x (for 24 hours: "),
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
    let said = &nobody.out;
    assert!(said.contains("Sign in with: "), "{said}");
    assert!(said.contains("machinestream-mcp login."), "{said}");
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
    // Whatever was remembered of the first one, when the list was back in time for that.
    let again = desk.types("MACHINESTREAM=on fixture echo x").await;
    assert!(again.line.contains(" check "), "{}", again.line);
}

#[tokio::test]
async fn turning_it_on_and_off_leaves_everything_else_in_the_settings() {
    let desk = Desk::new().await;
    let own = "{\n  \"model\": \"opus\",\n  \"permissions\": { \"allow\": [\"Bash(ls:*)\"], \"deny\": [\"Read(.env)\"] }\n}\n";
    std::fs::write(desk.settings_path(), own).unwrap();
    let off = desk.cli(&["routing"]).await;
    assert!(off.out.starts_with("Off: "), "{}", off.out);
    let on = desk.cli(&["routing", "on"]).await;
    assert_eq!(on.code, 0, "{}", on.out);
    let text = std::fs::read_to_string(desk.settings_path()).unwrap();
    assert!(text.contains("\"deny\": [\"Read(.env)\"] }"), "{text}");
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
    assert_eq!(desk.hook("PreToolUse", call).await, None, "it is denied");

    std::fs::write(desk.settings_path(), &text).unwrap();
    assert_eq!(desk.cli(&["routing", "off"]).await.code, 0);
    assert_eq!(std::fs::read_to_string(desk.settings_path()).unwrap(), own);
    assert_eq!(
        desk.cli(&["routing", "off"]).await.out,
        "It was off already.\n"
    );
}

#[tokio::test]
async fn settings_with_a_comment_are_not_said_to_be_on() {
    let desk = Desk::new().await;
    let own = "{\n  // mine\n  \"model\": \"opus\"\n}\n";
    std::fs::write(desk.settings_path(), own).unwrap();
    let on = desk.cli(&["routing", "on"]).await;
    assert_eq!(on.code, 1);
    assert!(
        on.out.contains("was left as it is: Claude Code does not read this file at all, because of a comment or a comma too many at line 2."),
        "{}",
        on.out
    );
    assert_eq!(std::fs::read_to_string(desk.settings_path()).unwrap(), own);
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
