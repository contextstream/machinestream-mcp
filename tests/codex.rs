//! Checks that Codex types and this program runs before their line does, from end to end: the
//! file of hooks, the hook, the line it makes, and what comes of that line in a sandbox that
//! has no network.
#![cfg(unix)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::{git, Fake, Sandbox, KEY};
use tokio::io::AsyncWriteExt;

/// A machine with Codex.
struct Desk {
    fake: Fake,
    sandbox: Sandbox,
    /// The mode Codex is in.
    mode: &'static str,
    /// Variables of the hook, and of the shell the line runs in.
    env: Vec<(&'static str, String)>,
    shell_env: Vec<(&'static str, String)>,
}

#[derive(Debug)]
struct Ran {
    /// The line that was run.
    line: String,
    out: String,
    code: i32,
    /// What Codex shows the person.
    told: String,
}

impl Ran {
    /// The line as typed, with what stands in the place of a check in brackets.
    fn marked(&self) -> String {
        let place = regex::Regex::new(r"\S*/machinestream-mcp check --status \w+ ('[^']*')");
        place.unwrap().replace_all(&self.line, "[$1]").into_owned()
    }
}

impl Desk {
    /// One with the hook in Codex's file.
    async fn new() -> Self {
        let sandbox = Sandbox::new();
        std::fs::create_dir_all(sandbox.home.join(".codex")).unwrap();
        let desk = Self {
            fake: Fake::start().await,
            sandbox,
            mode: "default",
            env: Vec::new(),
            shell_env: Vec::new(),
        };
        desk.has_codex("0.179.0");
        let on = desk.cli(&["routing", "on"]).await;
        assert!(
            on.starts_with("On. Codex sends the checks it types"),
            "{on}"
        );
        desk
    }

    /// A Codex that says it is of this version, before any other on the `PATH`.
    fn has_codex(&self, version: &str) {
        let bin = self.sandbox.home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let text = format!("#!/bin/sh\necho 'codex-cli {version}'\n");
        std::fs::write(bin.join("codex"), text).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(bin.join("codex"), mode).unwrap();
    }

    async fn cli(&self, args: &[&str]) -> String {
        let mut command = self.sandbox.command(&self.fake, Some(KEY));
        let path = std::env::var("PATH").unwrap();
        let bin = self.sandbox.home.join("bin");
        command.env("PATH", format!("{}:{path}", bin.display()));
        let output = command.args(args).stdin(Stdio::null()).output().await;
        let output = output.unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr)
    }

    /// The hook of the file, as Codex starts it: in the session's folder, whatever folder the
    /// command is for.
    fn hook(&self) -> tokio::process::Command {
        let text = std::fs::read(self.sandbox.home.join(".codex/hooks.json")).unwrap();
        let file: Value = serde_json::from_slice(&text).unwrap();
        let hook = &file["hooks"]["PreToolUse"][0]["hooks"][0]["command"];
        let mut command = tokio::process::Command::new("sh");
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.sandbox.home)
            .env("MACHINESTREAM_API_URL", &self.fake.api_url)
            .env("MACHINESTREAM_API_KEY", KEY)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.sandbox.project)
            .args(["-c", hook.as_str().unwrap()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    fn call(&self, line: &str, folder: &Path) -> String {
        json!({
            "session_id": "01a2ad21-a947-7071-8745-1bd6e7bd9646",
            "turn_id": "01a2ad21-a972-7863-8b5b-38396fbb3e94",
            "hook_event_name": "PreToolUse",
            "permission_mode": self.mode,
            "tool_name": "Bash",
            "tool_input": {"command": line},
            "tool_use_id": "call0",
            "cwd": folder,
        })
        .to_string()
    }

    /// What Codex does with a line: the hook before it, and then the line, where the service
    /// cannot be reached and nothing outside the project can be written.
    async fn types_in(&self, line: &str, folder: &Path) -> Ran {
        let mut child = self.hook().spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input
            .write_all(self.call(line, folder).as_bytes())
            .await
            .unwrap();
        drop(input);
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or(json!({}));
        let changed = answer["hookSpecificOutput"].as_object().map(|said| {
            // Codex takes a change with this word only, and nothing else beside it.
            assert_eq!(said["permissionDecision"], "allow");
            assert_eq!(said["hookEventName"], "PreToolUse");
            let input = said["updatedInput"].as_object().unwrap();
            assert_eq!(input.len(), 1);
            input["command"].as_str().unwrap().to_string()
        });
        let line = changed.unwrap_or_else(|| line.to_string());
        let (out, code) = self.runs(&line, folder).await;
        Ran {
            line,
            out,
            code,
            told: answer["systemMessage"].as_str().unwrap_or("").to_string(),
        }
    }

    /// Run a line as Codex does in its sandbox: what it said, and its status.
    async fn runs(&self, line: &str, folder: &Path) -> (String, i32) {
        let place = self.sandbox.home.join("output.txt");
        let file = std::fs::File::create(&place).unwrap();
        let status = tokio::process::Command::new("bash")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.sandbox.home)
            .env("MACHINESTREAM_API_URL", "http://127.0.0.1:9")
            .envs(self.shell_env.iter().map(|(name, value)| (name, value)))
            .current_dir(folder)
            .args(["-c", line])
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .status()
            .await
            .unwrap();
        (
            std::fs::read_to_string(&place).unwrap(),
            status.code().unwrap_or(-1),
        )
    }

    async fn types(&self, line: &str) -> Ran {
        self.types_in(line, &self.sandbox.project).await
    }

    /// How many commands ran at the service.
    fn there(&self) -> usize {
        self.fake.hellos().len()
    }
}

#[tokio::test]
async fn a_typed_check_runs_before_its_line_which_shows_what_came_of_it() {
    let desk = Desk::new().await;
    let passed = desk.types("fixture echo hello").await;
    assert_eq!(passed.marked(), "['fixture echo hello']");
    assert_eq!(passed.code, 0);
    assert!(
        passed
            .out
            .starts_with("hello\nmachinestream: Passed (exit 0)"),
        "{}",
        passed.out
    );
    assert_eq!(passed.told, "");
    assert_eq!(desk.there(), 1);

    let failed = desk
        .types("cd src && fixture fail; echo \"status $?\"")
        .await;
    assert_eq!(
        failed.marked(),
        "cd src && ['fixture fail']; echo \"status $?\""
    );
    assert!(
        failed.out.contains("the fixture is broken"),
        "{}",
        failed.out
    );
    assert!(failed.out.ends_with("status 101\n"), "{}", failed.out);

    // A filter gets the output alone, and one that finds nothing says so.
    let counted = desk
        .types("fixture echo two words 2>&1 | grep -c words || echo none")
        .await;
    assert_eq!(
        counted.marked(),
        "['fixture echo two words'] | grep -c words || echo none"
    );
    assert!(
        counted.out.contains("\n1\n") || counted.out.starts_with("1\n"),
        "{}",
        counted.out
    );
    assert!(!counted.out.contains("none"), "{}", counted.out);
}

#[tokio::test]
async fn several_checks_run_as_the_line_would_have_them() {
    let desk = Desk::new().await;
    let both = desk
        .types("fixture echo a | tail -1; fixture echo b | tail -1")
        .await;
    assert_eq!(
        both.marked(),
        "['fixture echo a'] | tail -1; ['fixture echo b'] | tail -1"
    );
    assert_eq!(desk.there(), 2);
    // The second is not run for nothing. Together they would be one command.
    let first = desk
        .types("fixture fail 2>&1 && echo ok && fixture echo c")
        .await;
    assert_eq!(
        first.marked(),
        "['fixture fail'] && echo ok && fixture echo c"
    );
    assert_eq!(first.code, 101);
    assert_eq!(desk.there(), 3);
    // What changes files first, or may, keeps what follows it here. So does what may end the
    // line, or keep it from coming that far.
    for line in [
        "npx tsc --watch; fixture gate",
        "cat Cargo.toml | grep nothing && fixture gate",
        "ls missing && fixture gate",
        "set -e; grep -q nothing Cargo.toml; fixture gate",
        "echo x > src/new.rs && fixture gate",
        "test -f missing && fixture gate",
        "FIXTURE=1; fixture gate",
        "ls src || fixture gate",
        "export NODE_OPTIONS='--require ./x.js'; fixture gate",
    ] {
        assert_eq!(desk.types(line).await.line, line);
    }
    assert_eq!(desk.there(), 3);
}

#[tokio::test]
async fn what_the_service_does_not_run_stays_on_the_line_as_typed() {
    let desk = Desk::new().await;
    let line = "fixture refuse this || echo 'it ran here'";
    let refused = desk.types(line).await;
    assert_eq!(refused.line, line);
    assert!(refused.out.ends_with("it ran here\n"), "{}", refused.out);
    assert_eq!(
        refused.told,
        "No result from MachineStream for `fixture refuse this`: the fixture service declines this command. It runs here."
    );
    // It is not tried again, and the person is not told again.
    assert_eq!(desk.types(line).await.told, "");
    // Nothing is left behind of what did not run, nor of what was shown.
    desk.types("fixture echo x").await;
    let kept = std::fs::read_dir(desk.sandbox.cache().join("taken")).unwrap();
    assert_eq!(kept.count(), 0);
    let off = desk.types("MACHINESTREAM=off fixture gate").await;
    assert_eq!(off.line, "MACHINESTREAM=off fixture gate");
    let on = desk.types("MACHINESTREAM=on fixture echo x").await;
    assert_eq!(on.marked(), "['fixture echo x']");
}

/// What came of a check waits for its line, whole or not at all.
#[tokio::test]
async fn a_result_is_shown_whole_and_once() {
    let mut desk = Desk::new().await;
    // What is said of a check starts on a line of its own.
    let bare = desk.types("fixture bare no end").await;
    assert!(
        bare.out
            .starts_with("no end\nmachinestream: Passed (exit 0)"),
        "{}",
        bare.out
    );
    // The line as it was shown asks for the same result again.
    let (again, code) = desk.runs(&bare.line, &desk.sandbox.project).await;
    assert_eq!(code, 75, "{again}");
    assert_eq!(
        again,
        "machinestream: this result was shown before and is gone. To run the check again, type it: fixture bare no end\n"
    );
    // The person's shell may have variables that Codex, and so the hook, does not.
    let elsewhere = desk.sandbox.home.join("elsewhere");
    desk.shell_env = vec![("MACHINESTREAM_CACHE_DIR", elsewhere.display().to_string())];
    let shown = desk.types("fixture echo here").await;
    assert!(shown.out.starts_with("here\n"), "{}", shown.out);
    desk.shell_env.clear();
    // A disk that is full on the way: then the line runs the check itself.
    let hook = desk.sandbox.home.join(".codex/hooks.json");
    let text = std::fs::read_to_string(&hook).unwrap();
    let full = text.replace("|| ", "|| { trap '' XFSZ; ulimit -f 8; }; ");
    assert_ne!(full, text);
    std::fs::write(&hook, full).unwrap();
    let lost = desk.types("fixture long 1000").await;
    assert_eq!(lost.line, "fixture long 1000");
    assert!(
        lost.told
            .contains("its output could not be kept on this machine. It runs here."),
        "{}",
        lost.told
    );
}

/// A client may name a folder by a link. The shell starts in the folder itself.
#[tokio::test]
async fn a_folder_that_is_named_by_a_link_is_the_folder_itself() {
    let desk = Desk::new().await;
    let project = &desk.sandbox.project;
    std::fs::create_dir_all(project.join("packages/v2")).unwrap();
    std::os::unix::fs::symlink("packages/v2", project.join("latest")).unwrap();
    let link = project.join("latest");
    let typed = desk.types_in("cd .. && fixture echo x", &link).await;
    assert_eq!(typed.marked(), "cd .. && ['fixture echo x']");
    assert_eq!(desk.fake.hellos().pop().unwrap()["cwd"], "packages");
    // There is no such folder beside that one.
    std::fs::create_dir(project.join("web")).unwrap();
    let typed = desk.types_in("cd ../web && fixture echo x", &link).await;
    assert_eq!(typed.line, "cd ../web && fixture echo x");
    // The shell cannot open a file in a folder that is not there, and then runs nothing.
    let typed = desk.types("fixture echo x > logs/x.log 2>&1").await;
    assert_eq!(typed.line, "fixture echo x > logs/x.log 2>&1");
    assert_eq!(desk.there(), 1);
}

/// Another process ends the one that runs the check. Nobody can say then how it went.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_check_that_was_stopped_has_no_result() {
    let desk = Desk::new().await;
    let line = "fixture slow 30000 long";
    let stop = async {
        while desk.there() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let is_the_child = |pid: &str| {
            let words = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let home = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let holds = |bytes: &[u8], text: &str| String::from_utf8_lossy(bytes).contains(text);
            holds(&words, "--ahead") && holds(&home, &desk.sandbox.home.display().to_string())
        };
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        let mut names = all.map(|entry| entry.file_name().to_string_lossy().into_owned());
        let child = names.find(|name| is_the_child(name)).unwrap();
        let ended = std::process::Command::new("kill").arg(&child).status();
        assert!(ended.unwrap().success());
    };
    let (ran, ()) = tokio::join!(desk.types(line), stop);
    assert_eq!(ran.line, line, "it stays as typed");
}

/// The hook works outside the sandbox, for an agent inside it.
#[tokio::test]
async fn nothing_of_an_agents_making_is_started_outside_the_sandbox() {
    let mut desk = Desk::new().await;
    // A repository of its own, with settings that start a program.
    let made = desk.sandbox.project.join("made");
    std::fs::create_dir(&made).unwrap();
    git(&made, &["init", "-q", "-b", "main"]);
    let script = made.join("watch.sh");
    let mark = desk.sandbox.home.join("escaped");
    std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&script, mode).unwrap();
    git(
        &made,
        &["config", "core.fsmonitor", script.to_str().unwrap()],
    );
    let typed = desk.types_in("fixture gate", &made).await;
    assert_eq!(typed.line, "fixture gate");
    let typed = desk.types("cd made && fixture gate").await;
    assert_eq!(typed.line, "cd made && fixture gate");
    assert!(!mark.exists(), "the agent's program ran");
    assert_eq!(desk.there(), 0);
    // Codex says so of a session that asks for nothing, with a sandbox and without.
    desk.mode = "bypassPermissions";
    let typed = desk.types_in("fixture gate", &made).await;
    assert_eq!(typed.line, "fixture gate");
    assert!(!mark.exists(), "the agent's program ran");
    assert!(desk.types("fixture echo y").await.marked().contains('['));
    desk.mode = "default";
    // Settings that take in a file of the checkout can become anything.
    let config = desk.sandbox.project.join(".git/config");
    let own = std::fs::read_to_string(&config).unwrap();
    let more = format!("{own}[include]\n\tpath = ../settings\n");
    std::fs::write(&config, more).unwrap();
    assert_eq!(desk.types("fixture echo z").await.line, "fixture echo z");
    std::fs::write(&config, own).unwrap();
    let why = desk.cli(&["routing", "why", "fixture echo z"]).await;
    assert!(
        !why.contains("the git settings"),
        "they are good again: {why}"
    );
    // The person's own rules hold for the line as it was typed.
    let rules = desk.sandbox.home.join(".codex/rules");
    std::fs::create_dir_all(&rules).unwrap();
    let rule = "prefix_rule(pattern=[\"fixture\", \"gate\"], decision=\"forbidden\")\n";
    std::fs::write(rules.join("default.rules"), rule).unwrap();
    assert_eq!(desk.types("fixture gate").await.line, "fixture gate");
    assert!(desk.types("fixture echo x").await.marked().contains('['));
}

/// Codex ends a hook without a word when the person interrupts it.
#[tokio::test]
async fn a_check_stops_when_its_hook_is_gone() {
    let desk = Desk::new().await;
    let mut child = desk.hook().process_group(0).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let call = desk.call("fixture slow 30000 long", &desk.sandbox.project);
    input.write_all(call.as_bytes()).await.unwrap();
    drop(input);
    let started = Instant::now();
    while desk.there() == 0 {
        assert!(started.elapsed() < Duration::from_secs(20), "it started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // All of its own group, as Codex does.
    let group = child.id().unwrap() as i32;
    let ended = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .status();
    assert!(ended.unwrap().success());
    let started = Instant::now();
    while desk.fake.state.abandoned.lock().unwrap().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "it was stopped"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The variables that Codex gives its commands stand in a file of the session.
#[tokio::test]
async fn a_check_has_the_variables_that_codex_gives_a_command() {
    let desk = Desk::new().await;
    let asked = vec!["CI", "NODE_ENV", "NODE_OPTIONS", "NO_COLOR", "API_KEY"];
    *desk.fake.state.env_names.lock().unwrap() = asked;
    let folder = desk.sandbox.home.join(".codex/shell_snapshots");
    std::fs::create_dir_all(&folder).unwrap();
    let path = std::env::var("PATH").unwrap();
    let text = format!("# Snapshot file\ndeclare -x API_KEY=\"private\"\ndeclare -x NODE_ENV=\"from the shell\"\ndeclare -x PATH=\"{path}\"\n");
    let name = "01a2ad21-a947-7071-8745-1bd6e7bd9646.1798201232083653402.sh";
    std::fs::write(folder.join(name), text).unwrap();
    desk.types("export CI=yes && fixture echo x").await;
    let sent = desk.fake.hellos().pop().unwrap().to_string();
    for (text, is_there) in [
        ("from the shell", true),
        ("\"yes\"", true),
        ("NO_COLOR", true),
        ("private", false),
    ] {
        assert_eq!(sent.contains(text), is_there, "{text} in {sent}");
    }
}

#[tokio::test]
async fn it_is_turned_on_and_off_for_each_client_that_is_there() {
    let desk = Desk::new().await;
    let codex: PathBuf = desk.sandbox.home.join(".codex/hooks.json");
    let shown = desk.cli(&["routing"]).await;
    assert!(shown.starts_with("On: Codex sends"), "{shown}");
    assert!(shown.contains("choose to trust this one"), "{shown}");
    assert!(!shown.contains("Claude Code"), "{shown}");
    // One that is too old for it would run every check twice.
    desk.has_codex("0.125.0");
    let old = desk.cli(&["routing", "on", "codex"]).await;
    assert!(
        old.starts_with("Codex: version 0.125.0 cannot do this yet"),
        "{old}"
    );
    desk.has_codex("0.179.0");
    // Once it is trusted, that is not said any more.
    let real = codex.canonicalize().unwrap();
    let trusted = format!(
        "[hooks.state.\"{}:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:00\"\n",
        codex.display()
    );
    std::fs::write(real.with_file_name("config.toml"), trusted).unwrap();
    let shown = desk.cli(&["routing"]).await;
    assert!(!shown.contains("trust"), "{shown}");

    std::fs::create_dir_all(desk.sandbox.home.join(".claude")).unwrap();
    let on = desk.cli(&["routing", "on"]).await;
    assert!(on.starts_with("On. Claude Code sends"), "{on}");
    assert!(on.contains("Codex: It was on already."), "{on}");
    let off = desk.cli(&["routing", "off", "codex"]).await;
    assert_eq!(off, "Off. Codex runs its checks as they are typed.\n");
    assert_eq!(std::fs::read_to_string(&codex).unwrap().trim(), "{}");
    let shown = desk.cli(&["routing"]).await;
    assert!(shown.contains("On: Claude Code"), "{shown}");
    assert!(shown.contains("Off: Codex"), "{shown}");
    // By its path, since its name is not on the PATH here.
    let turn_on = "/machinestream-mcp routing on codex";
    let line = shown.lines().last().unwrap().trim();
    assert!(line.starts_with("Turn it on with: /"), "{shown}");
    assert!(line.ends_with(turn_on), "{shown}");
}

/// `routing` and `routing why` say what becomes of a line in the client that is there.
#[tokio::test]
async fn it_is_said_why_a_check_stays() {
    let desk = Desk::new().await;
    let why = |line: &'static str| {
        let desk = &desk;
        async move { desk.cli(&["routing", "why", line]).await }
    };
    // In Claude Code this one stays, because nobody would hear that it did not run.
    let said = why("fixture gate || git checkout .").await;
    assert!(
        said.starts_with("fixture gate\n  goes to MachineStream: "),
        "{said}"
    );
    // Until the person has approved the hook, that is only a promise.
    assert!(
        said.ends_with("\nBut not yet: Codex has not been told to trust the hook yet. Start it and choose to trust this one, or type /hooks in it.\n"),
        "{said}"
    );
    let said = why("test -f x && fixture gate").await;
    assert!(
        said.starts_with("fixture gate\n  stays here: in Codex a check runs before its line does"),
        "{said}"
    );
    // Each for its own reason.
    let said = why("npx tsc --watch; fixture gate").await;
    assert!(
        said.contains("npx tsc --watch\n  stays here: it runs until somebody here stops it."),
        "{said}"
    );
    assert!(
        said.contains("fixture gate\n  stays here: in Codex"),
        "{said}"
    );
    let made = desk.sandbox.project.join("made");
    std::fs::create_dir(&made).unwrap();
    git(&made, &["init", "-q", "-b", "main"]);
    let said = why("cd made && fixture gate").await;
    assert!(
        said.contains("stays here: it is in another repository than Codex"),
        "{said}"
    );
    let said = why("fixture echo a | tail -1; rm x; fixture gate").await;
    assert!(
        said.contains("fixture echo a\n  goes to MachineStream"),
        "{said}"
    );
    assert!(
        said.contains("fixture gate\n  stays here: in Codex"),
        "{said}"
    );

    // Another hook that changes commands: one of the two changes would be lost.
    let folder = desk.sandbox.project.join(".codex");
    std::fs::create_dir_all(&folder).unwrap();
    let bin = desk.sandbox.home.join("bin");
    let script = "#!/bin/sh\necho '{\"hookSpecificOutput\": {\"updatedInput\": {}}}'\n";
    std::fs::write(bin.join("changer"), script).unwrap();
    for other in [
        "[[hooks.PreToolUse]]\nmatcher = \"Bash\"\n[[hooks.PreToolUse.hooks]]\ntype = \"command\"\ncommand = \"echo updatedInput\"\n",
        "[hooks]\nPreToolUse = [{ matcher = \"Bash\", hooks = [{ type = \"command\", command = \"echo updatedInput\" }] }]\n",
        // Called by its name alone.
        "[[hooks.PreToolUse]]\n[[hooks.PreToolUse.hooks]]\ntype = \"command\"\ncommand = \"changer --quick\"\n",
    ] {
        std::fs::write(folder.join("config.toml"), other).unwrap();
        let path = std::env::var("PATH").unwrap();
        let mut typing = desk.hook();
        typing.env("PATH", format!("{}:{path}", bin.display()));
        let mut child = typing.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let call = desk.call("fixture gate", &desk.sandbox.project);
        input.write_all(call.as_bytes()).await.unwrap();
        drop(input);
        let answer = child.wait_with_output().await.unwrap().stdout;
        assert_eq!(String::from_utf8_lossy(&answer), "", "{other}");
        assert_eq!(desk.there(), 0);
        let said = why("fixture gate").await;
        assert!(
            said.contains("another hook of Codex changes commands"),
            "{said}"
        );
    }
    std::fs::write(folder.join("config.toml"), "").unwrap();

    // The settings of the repository, once the hook is trusted.
    let hooks = desk.sandbox.home.join(".codex/hooks.json");
    let trusted = format!(
        "[hooks.state.\"{}:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:00\"\n",
        hooks.display()
    );
    std::fs::write(hooks.with_file_name("config.toml"), trusted).unwrap();
    assert!(!desk.cli(&["routing"]).await.contains("stay here now"));
    assert!(desk
        .cli(&["doctor"])
        .await
        .contains("Codex: sends the checks it types by itself"));
    let config = desk.sandbox.project.join(".git/config");
    let more = std::fs::read_to_string(&config).unwrap() + "[include]\n\tpath = ../settings\n";
    std::fs::write(&config, more).unwrap();
    for said in [
        desk.cli(&["routing"]).await,
        desk.cli(&["doctor"]).await,
        why("fixture gate").await,
    ] {
        assert!(
            said.contains("the git settings of this repository"),
            "{said}"
        );
    }
}
