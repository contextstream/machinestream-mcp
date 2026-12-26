//! The CLI and the Streamable HTTP transport against the fake service.

mod support;

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use support::{
    Fake, Sandbox, Sessions, KEY, KEY_EMAIL, MINTED_EMAIL, MINTED_KEY, SECOND_EMAIL, SECOND_KEY,
};
use tokio::io::{AsyncBufReadExt, BufReader};

struct Ran {
    code: i32,
    stdout: String,
    stderr: String,
}

async fn run_cli(sandbox: &Sandbox, fake: &Fake, key: Option<&str>, args: &[&str]) -> Ran {
    let output = sandbox
        .command(fake, key)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .expect("the binary runs");
    Ran {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[tokio::test]
async fn run_streams_the_output_and_ends_with_the_commands_status() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();

    let passed = run_cli(
        &sandbox,
        &fake,
        Some(KEY),
        &["run", "--", "fixture", "echo", "from", "the", "cli"],
    )
    .await;
    assert_eq!(passed.code, 0, "{}", passed.stderr);
    assert_eq!(passed.stdout, "from the cli\n");
    assert!(
        passed.stderr.contains("Passed (exit 0)"),
        "{}",
        passed.stderr
    );
    assert!(passed.stderr.contains("ran remotely"), "{}", passed.stderr);

    let failed = run_cli(&sandbox, &fake, Some(KEY), &["run", "--", "fixture fail"]).await;
    assert_eq!(failed.code, 101, "the command's own exit status");
    assert!(failed.stdout.contains("error[E0001]"));
    assert!(
        failed.stderr.contains("src/lib.rs:1:1"),
        "{}",
        failed.stderr
    );
}

#[tokio::test]
async fn run_falls_back_to_this_machine_unless_told_not_to() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();

    // A command the check tool does not take runs here, with nothing sent.
    let local = run_cli(
        &sandbox,
        &fake,
        Some(KEY),
        &["run", "--", "echo", "ran-here"],
    )
    .await;
    assert_eq!(local.code, 0);
    assert_eq!(local.stdout, "ran-here\n");
    assert!(fake.calls().is_empty());

    let held = run_cli(
        &sandbox,
        &fake,
        Some(KEY),
        &["run", "--no-local", "--", "echo", "ran-here"],
    )
    .await;
    assert_eq!(held.code, 75);
    assert_eq!(held.stdout, "");

    // A command the service turns away runs here after a line that says why.
    let refused = run_cli(
        &sandbox,
        &fake,
        Some(KEY),
        &["run", "--", "fixture echo x #refuse"],
    )
    .await;
    assert!(
        refused
            .stderr
            .contains("running it here instead (the fixture service declines this command)"),
        "{}",
        refused.stderr
    );
    // Its time limit is one of the service, and somebody who set one gets to know that.
    for command in ["fixture echo x #refuse", "echo not-a-check"] {
        let limited = ["run", "--timeout-seconds", "30", "--", command];
        let limited = run_cli(&sandbox, &fake, Some(KEY), &limited).await;
        let says = "the limit of 30 s is for a run on MachineStream, so this one has none";
        assert!(limited.stderr.contains(says), "{}", limited.stderr);
    }
    let refused_held = run_cli(
        &sandbox,
        &fake,
        Some(KEY),
        &["run", "--no-local", "--", "fixture refuse"],
    )
    .await;
    assert_eq!(refused_held.code, 75);
    assert!(refused_held
        .stderr
        .contains("not running it here (--no-local)"));

    // Signed out, the command still runs here.
    let signed_out = run_cli(&sandbox, &fake, None, &["run", "--", "echo", "no-account"]).await;
    assert_eq!(signed_out.code, 0);
    assert_eq!(signed_out.stdout, "no-account\n");
}

#[tokio::test]
async fn status_and_doctor_report_readiness() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();

    let status = run_cli(&sandbox, &fake, Some(KEY), &["status", "--json"]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
    let value: Value = serde_json::from_str(&status.stdout).unwrap();
    assert_eq!(value["ready"], true);
    assert_eq!(value["account"], KEY_EMAIL);

    assert_eq!(value["last_7_days"]["ran_seconds"], 7260);

    let ready = run_cli(&sandbox, &fake, Some(KEY), &["status"]).await;
    let week = "Your last 7 days: 12 commands ran on MachineStream, 2 h 1 min in all. 3 more were answered from an earlier result: 1 min that did not run again.\n";
    assert!(ready.stdout.contains(week), "{}", ready.stdout);
    let next = ready.stdout.lines().last().unwrap();
    let asks = "Next: ask your agent for a check, or run one yourself: ";
    assert!(next.starts_with(asks), "{next}");
    assert!(next.contains("machinestream-mcp check '"), "{next}");

    let signed_out = run_cli(&sandbox, &fake, None, &["status"]).await;
    assert_eq!(signed_out.code, 1);
    let next = signed_out.stdout.lines().last().unwrap();
    assert!(next.starts_with("Next: "), "{next}");
    assert!(next.ends_with("machinestream-mcp setup"), "{next}");

    std::fs::write(sandbox.project.join(".env"), "TOKEN=fixture\n").unwrap();
    std::fs::write(sandbox.project.join("notes.txt"), "scratch\n").unwrap();
    let doctor = run_cli(&sandbox, &fake, Some(KEY), &["doctor", "--explain-upload"]).await;
    assert_eq!(doctor.code, 0, "{}{}", doctor.stdout, doctor.stderr);
    for line in [
        "] git: git version",
        "] checkout: fixture-project, a snapshot can be taken",
        "] credentials: from MACHINESTREAM_API_KEY (fingerprint ",
        "] service: reachable",
        "] remote checks: on",
        "] catalog: check, echo",
        "What a check of this checkout would send (nothing was sent):",
        "Changed or new since the last commit: 1 file(s)",
        "+ notes.txt",
        "! .env (",
        "The last commit: 2 tracked file(s)",
    ] {
        assert!(
            doctor.stdout.contains(line),
            "missing {line:?} in:\n{}",
            doctor.stdout
        );
    }
    assert!(!doctor.stdout.contains(KEY), "the key is never printed");
    assert!(
        fake.calls().is_empty() && fake.hellos().is_empty(),
        "nothing was sent"
    );

    let broken = run_cli(&sandbox, &fake, None, &["doctor"]).await;
    assert_eq!(broken.code, 1);
    assert!(broken.stdout.contains("[FAIL] credentials: none"));
}

#[tokio::test]
async fn login_saves_the_shared_login_and_logout_forgets_it() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let login = run_cli(&sandbox, &fake, None, &["login", "--no-browser"]).await;
    assert_eq!(login.code, 0, "{}{}", login.stdout, login.stderr);
    assert!(login
        .stdout
        .contains("https://example.test/device?user_code=FIXT-CODE"));
    assert!(login.stdout.contains("Code: FIXT-CODE"));
    assert!(login
        .stdout
        .contains(&format!("Signed in as {MINTED_EMAIL}.")));
    assert!(
        !login.stdout.contains(MINTED_KEY),
        "the key is never printed"
    );
    let saved = sandbox.home.join(".contextstream").join("credentials.json");
    let credentials: Value =
        serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    assert_eq!(credentials["api_key"], MINTED_KEY);
    assert_eq!(
        credentials["api_url"],
        fake.api_url.as_str(),
        "a non-default API is remembered"
    );

    // The saved login is used when no key is in the environment.
    let status = run_cli(&sandbox, &fake, None, &["status", "--json"]).await;
    let value: Value = serde_json::from_str(&status.stdout).unwrap();
    assert_eq!(value["account"], MINTED_EMAIL);
    assert_eq!(value["credential_source"], "saved login");

    let logout = run_cli(&sandbox, &fake, None, &["logout"]).await;
    assert_eq!(logout.code, 0);
    assert!(!saved.exists());
    let again = run_cli(&sandbox, &fake, None, &["logout"]).await;
    assert!(again.stdout.contains("There was no saved login."));
}

#[tokio::test]
async fn install_writes_a_clients_configuration() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let printed = run_cli(
        &sandbox,
        &fake,
        None,
        &["install", "codex", "--print", "--npx"],
    )
    .await;
    assert_eq!(printed.code, 0);
    assert!(printed.stdout.contains("[mcp_servers.machinestream]"));
    assert!(printed
        .stdout
        .contains("args = [\"-y\", \"@contextstream/machinestream-mcp\"]"));
    assert!(
        !sandbox.home.join(".codex").exists(),
        "--print writes nothing"
    );

    let written = run_cli(&sandbox, &fake, None, &["install", "cursor", "--npx"]).await;
    assert_eq!(written.code, 0, "{}", written.stderr);
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(sandbox.project.join(".cursor/mcp.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        config,
        json!({"mcpServers": {"machinestream": {"command": "npx", "args": ["-y", "@contextstream/machinestream-mcp"]}}})
    );
    let again = run_cli(&sandbox, &fake, None, &["install", "cursor", "--npx"]).await;
    assert!(again.stdout.contains("already set up"));

    // Without --npx the entry starts this very binary.
    let binary = run_cli(
        &sandbox,
        &fake,
        None,
        &["install", "claude-code", "--print"],
    )
    .await;
    assert!(binary
        .stdout
        .contains(env!("CARGO_BIN_EXE_machinestream-mcp")));

    let version = run_cli(&sandbox, &fake, None, &["--version"]).await;
    assert_eq!(
        version.stdout.trim(),
        format!("machinestream-mcp {}", env!("CARGO_PKG_VERSION"))
    );
}

/// A server started with `serve --http` on a free port.
struct HttpServer {
    _child: tokio::process::Child,
    base: String,
    http: reqwest::Client,
}

impl HttpServer {
    async fn start(sandbox: &Sandbox, fake: &Fake, key: Option<&str>) -> Self {
        Self::start_with(sandbox, fake, key, &[]).await
    }

    async fn start_with(
        sandbox: &Sandbox,
        fake: &Fake,
        key: Option<&str>,
        env: &[(&str, &str)],
    ) -> Self {
        Self::start_in(sandbox, fake, key, env, &sandbox.project).await
    }

    async fn start_in(
        sandbox: &Sandbox,
        fake: &Fake,
        key: Option<&str>,
        env: &[(&str, &str)],
        root: &Path,
    ) -> Self {
        let mut child = sandbox
            .command(fake, key)
            .envs(env.iter().copied())
            .args(["serve", "--http", "127.0.0.1:0", "--root"])
            .arg(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let base = line
            .split_whitespace()
            .find_map(|word| word.strip_suffix("/mcp"))
            .unwrap_or_else(|| panic!("no address in {line:?}"))
            .to_string();
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Self {
            _child: child,
            base,
            http: reqwest::Client::new(),
        }
    }

    /// One JSON-RPC message to `/mcp`. Returns the session id header and the answer.
    async fn post(
        &self,
        session: Option<&str>,
        key: Option<&str>,
        root: Option<&str>,
        message: Value,
    ) -> (Option<String>, Value) {
        let mut request = self
            .http
            .post(format!("{}/mcp", self.base))
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .body(message.to_string());
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        if let Some(root) = root {
            request = request.header("X-MachineStream-Root", root);
        }
        let response = request.send().await.unwrap();
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response.text().await.unwrap();
        // The answer is JSON, or the last JSON `data:` line of an event stream.
        let answer = serde_json::from_str::<Value>(&body).ok().or_else(|| {
            body.lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
                .rfind(|value| value.get("id").is_some())
        });
        (session, answer.unwrap_or(Value::Null))
    }

    async fn session(&self, key: Option<&str>) -> String {
        self.session_as(key, "fixture-http").await
    }

    async fn session_as(&self, key: Option<&str>, client: &str) -> String {
        let (session, answer) = self
            .post(
                None,
                key,
                None,
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": client, "version": "0"}}}),
            )
            .await;
        assert_eq!(
            answer["result"]["serverInfo"]["name"], "machinestream",
            "{answer}"
        );
        let told = answer["result"]["instructions"].as_str().unwrap();
        assert!(told.contains("`check`"), "{told}");
        assert!(!told.contains("last_green"), "not over HTTP: {told}");
        let session = session.expect("a session id");
        self.post(
            Some(&session),
            key,
            None,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        session
    }

    async fn call(
        &self,
        session: &str,
        key: Option<&str>,
        root: Option<&str>,
        name: &str,
        arguments: Value,
    ) -> Value {
        self.post(
            Some(session),
            key,
            root,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}}),
        )
        .await
        .1
    }
}

#[tokio::test]
async fn http_serves_several_accounts_and_keeps_their_runs_apart() {
    let fake = Fake::start().await;
    fake.sessions(Sessions::On);
    let sandbox = Sandbox::new();
    let server = HttpServer::start(&sandbox, &fake, None).await;

    let health: Value = server
        .http
        .get(format!("{}/healthz", server.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");

    let alpha = server.session(Some(KEY)).await;
    let beta = server.session(Some(SECOND_KEY)).await;
    let status = server
        .call(&alpha, Some(KEY), None, "status", json!({}))
        .await;
    assert_eq!(
        status["result"]["structuredContent"]["account"], KEY_EMAIL,
        "{status}"
    );
    assert_eq!(
        status["result"]["structuredContent"]["credential_source"],
        "request header"
    );
    let status = server
        .call(&beta, Some(SECOND_KEY), None, "status", json!({}))
        .await;
    assert_eq!(
        status["result"]["structuredContent"]["account"],
        SECOND_EMAIL
    );

    let check = server
        .call(
            &alpha,
            Some(KEY),
            None,
            "check",
            json!({"command": "fixture echo over http"}),
        )
        .await;
    assert_eq!(
        check["result"]["structuredContent"]["passed"], true,
        "{check}"
    );

    // Several accounts share these files, so none may put another state of them in place.
    let (_, list) = server
        .post(
            Some(&alpha),
            Some(KEY),
            None,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}),
        )
        .await;
    let listed = list["result"]["tools"].to_string();
    assert!(listed.contains("run_output"), "{listed}");
    assert!(!listed.contains("last_green"), "{listed}");
    assert!(!listed.contains("\"proof\""), "{listed}");
    for tool in ["last_green", "restore_last_green", "proof"] {
        let refused = server.call(&alpha, Some(KEY), None, tool, json!({})).await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    assert!(!sandbox.cache().join("green").exists());

    // One account's saved runs are not shown to another.
    let own = server
        .call(&alpha, Some(KEY), None, "run_output", json!({}))
        .await;
    assert!(own["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("over http"));
    let other = server
        .call(&beta, Some(SECOND_KEY), None, "run_output", json!({}))
        .await;
    assert_eq!(other["result"]["isError"], true);
    let other_status = server
        .call(&beta, Some(SECOND_KEY), None, "status", json!({}))
        .await;
    assert_eq!(
        other_status["result"]["structuredContent"]["recent_runs"],
        json!([])
    );

    // Without a key, tools answer with what to send; nothing is run for anyone.
    let anonymous = server.session(None).await;
    let setup = server
        .call(&anonymous, None, None, "setup", json!({}))
        .await;
    assert_eq!(
        setup["result"]["structuredContent"]["state"],
        "needs_authorization_header"
    );
    let unsigned = server
        .call(
            &anonymous,
            None,
            None,
            "check",
            json!({"command": "fixture echo x"}),
        )
        .await;
    assert_eq!(
        unsigned["result"]["structuredContent"]["reason_code"],
        "not_signed_in"
    );
    // What lets a check skip the API is kept on disk, so it is not for other people's accounts.
    assert!(fake.state.grants.lock().unwrap().is_empty());
}

#[tokio::test]
async fn http_asks_claude_code_which_worktree_before_running_a_check() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    support::git(
        &sandbox.project,
        &["worktree", "add", "-q", "-b", "other", "../other"],
    );
    let server = HttpServer::start(&sandbox, &fake, Some(KEY)).await;
    let session = server.session_as(None, "claude-code").await;
    let ask = json!({"command": "fixture echo here"});
    let refused = server
        .call(&session, None, None, "check", ask.clone())
        .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        support::text_of(&refused["result"]).contains("more than one checkout"),
        "{refused}"
    );
    assert!(fake.hellos().is_empty());

    let project = sandbox.project.canonicalize().unwrap();
    let mut named = ask.clone();
    named["cwd"] = json!(project);
    let ran = server.call(&session, None, None, "check", named).await;
    assert_eq!(
        ran["result"]["structuredContent"]["checkout"],
        json!(project),
        "{ran}"
    );
    let other = server.session(None).await;
    let ran = server.call(&other, None, None, "check", ask).await;
    assert_eq!(ran["result"]["structuredContent"]["passed"], true, "{ran}");
}

/// `--root .` is what somebody types who is there.
#[tokio::test]
async fn http_takes_a_folder_as_it_is_typed() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let server = HttpServer::start_in(&sandbox, &fake, Some(KEY), &[], Path::new(".")).await;
    let session = server.session(None).await;
    let project = sandbox.project.canonicalize().unwrap();
    for cwd in [None, Some("src".into()), Some(project.join("src"))] {
        let ask = json!({"command": "fixture echo x", "cwd": cwd});
        let ran = server.call(&session, None, None, "check", ask).await;
        let result = &ran["result"]["structuredContent"];
        assert_eq!(result["passed"], true, "{ran}");
        assert_eq!(result["checkout"], project.to_str().unwrap(), "{ran}");
    }
}

#[tokio::test]
async fn http_keeps_sessions_inside_the_allowed_folders_and_never_runs_locally() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    std::fs::create_dir(sandbox.project.join("web")).unwrap();
    let server = HttpServer::start_with(
        &sandbox,
        &fake,
        Some(KEY),
        &[("MACHINESTREAM_LOCAL_FALLBACK", "1")],
    )
    .await;
    // The process's own key serves a request that carries none.
    let session = server.session(None).await;
    let status = server.call(&session, None, None, "status", json!({})).await;
    assert_eq!(status["result"]["structuredContent"]["account"], KEY_EMAIL);

    let inside = server
        .call(&session, None, Some("web"), "status", json!({}))
        .await;
    assert!(
        inside["result"]["structuredContent"]["checkout"]["folder"]
            .as_str()
            .unwrap()
            .ends_with("/web"),
        "{inside}"
    );
    for outside in ["/etc", "../..", "missing"] {
        let refused = server
            .call(&session, None, Some(outside), "status", json!({}))
            .await;
        assert_eq!(refused["error"]["code"], -32602, "{outside}: {refused}");
    }

    // A call names its folder the same way, and gets no further.
    let web = sandbox.project.join("web");
    let named = json!({"command": "fixture echo x", "cwd": web});
    let there = server.call(&session, None, None, "check", named).await;
    let folder = &there["result"]["structuredContent"]["cwd"];
    assert_eq!(folder, "web", "{there}");
    let status = json!({"cwd": web});
    let there = server.call(&session, None, None, "status", status).await;
    let folder = &there["result"]["structuredContent"]["checkout"]["folder"];
    assert!(folder.as_str().unwrap().ends_with("/web"), "{there}");
    for (tool, arguments) in [
        ("check", json!({"command": "fixture echo x", "cwd": "/etc"})),
        ("last_green", json!({"cwd": sandbox.home})),
    ] {
        let refused = server.call(&session, None, None, tool, arguments).await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        let text = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("outside the folders"), "{text}");
    }

    // Several commands run in the folder of the call, and in those below it.
    std::fs::create_dir(web.join("src")).unwrap();
    let several = json!({"cwd": "web", "checks": [
        "fixture echo x", {"command": "fixture echo y", "cwd": "src"}]});
    let there = server
        .call(&session, None, None, "check_parallel", several)
        .await;
    let checks = &there["result"]["structuredContent"]["checks"];
    assert_eq!(checks[0]["cwd"], "web", "{there}");
    assert_eq!(checks[1]["cwd"], "web/src", "{there}");
    let text = there["result"]["content"][0]["text"].as_str().unwrap();
    let project = sandbox.project.canonicalize().unwrap();
    let checkout = format!("Checkout: {}", project.display());
    assert!(text.contains(&checkout), "{text}");

    // Even with the local fallback switched on, a caller over HTTP never gets a command
    // run on the server's own machine.
    let refused = server
        .call(
            &session,
            None,
            None,
            "check",
            json!({"command": "echo on-the-server #refuse"}),
        )
        .await;
    assert_eq!(
        refused["result"]["structuredContent"]["ran"], false,
        "{refused}"
    );
    assert_eq!(refused["result"]["structuredContent"]["where"], "none");

    // A Host that is not this server's is refused before anything is read.
    let rebinding = server
        .http
        .post(format!("{}/mcp", server.base))
        .header("Host", "attacker.example")
        .header("Content-Type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(rebinding.status(), 403);
}

/// `setup` with only the sandbox's own folders to find clients in: there is nothing on the PATH
/// but git, which a snapshot needs.
async fn run_setup(
    sandbox: &Sandbox,
    fake: &Fake,
    key: Option<&str>,
    args: &[&str],
    answers: Option<&str>,
) -> Ran {
    let empty = sandbox.home.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();
    #[cfg(unix)]
    if !empty.join("git").exists() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let git = std::env::split_paths(&path).map(|folder| folder.join("git"));
        let git = git.into_iter().find(|git| git.is_file()).unwrap();
        std::os::unix::fs::symlink(git, empty.join("git")).unwrap();
    }
    let input = sandbox.home.join("answers.txt");
    let mut command = sandbox.command(fake, key);
    command.env("PATH", &empty).arg("setup").args(args);
    match answers {
        Some(answers) => {
            std::fs::write(&input, answers).unwrap();
            command.env("MACHINESTREAM_SETUP_INPUT", &input);
        }
        // A path that cannot be opened stands for "no terminal".
        None => {
            command.env(
                "MACHINESTREAM_SETUP_INPUT",
                sandbox.home.join("no-terminal"),
            );
        }
    }
    let output = command.stdin(Stdio::null()).output().await.unwrap();
    Ran {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// The last question of a setup: whether to see it work on the project it was started in.
#[cfg(unix)]
#[tokio::test]
async fn setup_offers_to_run_a_check_of_the_project() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".cursor")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(sandbox.project.join(name), text).unwrap();
    // Nothing in it that could be shown.
    let ran = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n\n")).await;
    assert!(!ran.stdout.contains("See it work"), "{}", ran.stdout);

    write(
        "package.json",
        r#"{"devDependencies": {"typescript": "5"}}"#,
    );
    write("tsconfig.json", "{}");
    let question =
        "See it work on this project? `npx tsc --noEmit` runs on MachineStream, and once more to show the cache.\n  (20 Context Credits per 10 s of run time) [Y/n]";
    // Without a word it runs nothing.
    let ran = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\nn\n")).await;
    assert!(ran.stdout.contains(question), "{}", ran.stdout);
    let ran = run_setup(&sandbox, &fake, Some(KEY), &["--yes"], Some("\n\n")).await;
    assert!(!ran.stdout.contains("See it work"), "{}", ran.stdout);
    assert_eq!(fake.hellos().len(), 0);
    // Enter is a yes. The second time nothing has changed, so nothing has to run.
    let ran = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n\n")).await;
    assert_eq!(ran.code, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        ran.stdout
            .contains("[ok] npx tsc --noEmit: Passed (exit 0)"),
        "{}{}",
        ran.stdout,
        ran.stderr
    );
    assert!(
        ran.stdout.contains("[ok] Once more: Passed (exit 0)"),
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("Ready."), "{}", ran.stdout);
    // One that fails is shown as what it is, and is no failure of the setup.
    write("broken.ts", "");
    write("tsconfig.json", r#"{"strict": true}"#);
    let ran = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n\n")).await;
    assert_eq!(ran.code, 0, "{}", ran.stdout);
    assert!(
        ran.stdout.contains("[--] npx tsc --noEmit: Failed (exit "),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains("Once more"), "{}", ran.stdout);
}

/// Claude Code and Codex can be told to keep their files elsewhere, and read them only there.
#[tokio::test]
async fn setup_connects_a_client_where_it_keeps_its_files() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let elsewhere = sandbox.home.join("elsewhere");
    let mut command = sandbox.command(&fake, Some(KEY));
    command
        .env("CLAUDE_CONFIG_DIR", elsewhere.join("claude"))
        .env("CODEX_HOME", elsewhere.join("codex"))
        .args(["setup", "--client", "claude-code,codex", "--skip-login"]);
    let output = command.stdin(Stdio::null()).output().await.unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    for wanted in [
        "[ok] Claude Code: connected (~/elsewhere/claude/.claude.json)",
        "[ok] Codex: connected (~/elsewhere/codex/config.toml)",
    ] {
        assert!(said.contains(wanted), "{said}");
    }
    let program = env!("CARGO_BIN_EXE_machinestream-mcp");
    assert_eq!(
        entry_command(&elsewhere.join("claude/.claude.json")),
        program
    );
    let codex = std::fs::read_to_string(elsewhere.join("codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.machinestream]"), "{codex}");
    assert!(!sandbox.home.join(".claude.json").exists());
    assert!(!sandbox.home.join(".codex").exists());

    // Which folder that is depends on where the client is started.
    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("CLAUDE_CONFIG_DIR", ".claude-dev").args([
        "setup",
        "--client",
        "claude-code,codex",
        "--skip-login",
    ]);
    let output = command.stdin(Stdio::null()).output().await.unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        said.contains("[--] Claude Code: CLAUDE_CONFIG_DIR is .claude-dev, which is another folder wherever Claude Code is started. Give it a whole path, and run this again\n"),
        "{said}"
    );
    assert!(!said.contains("CODEX_HOME"), "{said}");
}

fn entry_command(path: &std::path::Path) -> Value {
    let config: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    config["mcpServers"]["machinestream"]["command"].clone()
}

#[tokio::test]
async fn setup_yes_connects_every_client_found_and_enables_nothing() {
    let fake = Fake::start().await;
    fake.state
        .enabled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".cursor")).unwrap();
    std::fs::create_dir_all(sandbox.home.join(".codex")).unwrap();

    let ran = run_setup(&sandbox, &fake, Some(KEY), &["--yes"], None).await;
    assert_eq!(ran.code, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("1. Cursor"), "{}", ran.stdout);
    assert!(ran.stdout.contains("2. Codex"), "{}", ran.stdout);
    assert!(
        ran.stdout
            .contains("[ok] Cursor: connected (~/.cursor/mcp.json)"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .contains("[ok] Codex: connected (~/.codex/config.toml)"),
        "{}",
        ran.stdout
    );
    // The entries start this very binary by its path, not through npx.
    assert_eq!(
        entry_command(&sandbox.home.join(".cursor/mcp.json")),
        env!("CARGO_BIN_EXE_machinestream-mcp")
    );
    let codex = std::fs::read_to_string(sandbox.home.join(".codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.machinestream]"));
    assert!(codex.contains(env!("CARGO_BIN_EXE_machinestream-mcp")));
    // --yes never turns on anything that costs.
    assert!(
        ran.stdout
            .contains("Remote checks are off for this account."),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("Price: ") || ran.stdout.contains("Context Credits per 10 s"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("Almost ready: remote checks are off."),
        "{}",
        ran.stdout
    );
    assert!(fake.state.settings_changes.lock().unwrap().is_empty());

    // A rerun changes nothing.
    let again = run_setup(&sandbox, &fake, Some(KEY), &["--yes"], None).await;
    assert!(
        again.stdout.contains("[ok] Cursor: already connected"),
        "{}",
        again.stdout
    );
}

/// The plugin brings the server along, and Claude Code would start both.
#[tokio::test]
async fn setup_leaves_claude_code_to_its_plugin() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let claude = sandbox.home.join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let plugins = |on: bool| {
        let settings = json!({"enabledPlugins": {"machinestream@machinestream": on, "x@y": true}});
        std::fs::write(claude.join("settings.json"), settings.to_string()).unwrap();
    };
    plugins(true);
    let ran = run_setup(&sandbox, &fake, Some(KEY), &["--yes"], None).await;
    let said = "[ok] Claude Code: connected by its MachineStream plugin";
    assert!(ran.stdout.contains(said), "{}", ran.stdout);
    let servers = sandbox.home.join(".claude.json");
    assert!(!servers.exists(), "nothing was written");
    // One that is turned off brings nothing.
    plugins(false);
    let ran = run_setup(&sandbox, &fake, Some(KEY), &["--yes"], None).await;
    assert!(!ran.stdout.contains(said), "{}", ran.stdout);
    assert_eq!(
        entry_command(&servers),
        env!("CARGO_BIN_EXE_machinestream-mcp")
    );

    // The other way round, the plugin's server says so.
    let status = async |launcher: &str| {
        let mut command = sandbox.command(&fake, Some(KEY));
        command
            .env("CLAUDECODE", "1")
            .env("MACHINESTREAM_MCP_LAUNCHER", launcher);
        let mut client = support::McpClient::start(command).await;
        support::text_of(&client.call("status", json!({})).await)
    };
    let twice = "Claude Code has both";
    assert!(status("plugin").await.contains(twice));
    assert!(!status("npx").await.contains(twice));
}

#[tokio::test]
async fn plugin_settings_and_duplicate_entries_are_scoped_to_the_checkout() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let top = sandbox.project.canonicalize().unwrap();
    let shared = top.join(".claude");
    std::fs::create_dir_all(&shared).unwrap();
    let write = |file: &str, on| {
        let settings = json!({"enabledPlugins": {"machinestream@machinestream": on}});
        std::fs::write(shared.join(file), settings.to_string()).unwrap();
    };
    write("settings.json", true);
    let args = ["--client", "claude-code", "--skip-login"];
    let ran = run_setup(&sandbox, &fake, None, &args, None).await;
    assert!(
        ran.stdout.contains("connected by its MachineStream plugin"),
        "{}",
        ran.stdout
    );
    let user = sandbox.home.join(".claude.json");
    assert!(!user.exists());
    write("settings.local.json", false);
    let ran = run_setup(&sandbox, &fake, None, &args, None).await;
    assert!(!ran.stdout.contains("connected by its MachineStream plugin"));
    assert!(user.exists());
    let twice = async || {
        let ran = run_cli(&sandbox, &fake, Some(KEY), &["status"]).await;
        ran.stdout.contains("Claude Code has both")
    };
    assert!(!twice().await);
    write("settings.local.json", true);
    assert!(twice().await);
    let entry = json!({"mcpServers":{"machinestream":{"command":"machinestream-mcp"}}});
    let local = json!({"projects":{(top.to_str().unwrap()):entry}});
    std::fs::write(&user, local.to_string()).unwrap();
    assert!(twice().await);
    std::fs::write(&user, "{}").unwrap();
    assert!(!twice().await);
    std::fs::write(top.join(".mcp.json"), entry.to_string()).unwrap();
    assert!(twice().await);
    let mut command = sandbox.command(&fake, Some(KEY));
    command.env("CLAUDECODE", "1");
    let mut client = support::McpClient::start(command).await;
    assert!(
        support::text_of(&client.call("status", json!({})).await).contains("Claude Code has both")
    );
}

#[tokio::test]
async fn a_plugin_never_writes_its_own_path_to_settings_or_hooks() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let file = sandbox
        .home
        .join("machinestream-mcp-plugin-linux-x64-0.7.0");
    // Give the binary a plugin name without opening it for writing. A concurrent
    // child can inherit a copy's write descriptor and make the first exec fail
    // with ETXTBSY. The temporary directory may be on another filesystem.
    let binary = env!("CARGO_BIN_EXE_machinestream-mcp");
    if std::fs::hard_link(binary, &file).is_err() {
        std::fs::copy(binary, &file).unwrap();
    }
    for args in [
        &["setup", "--yes", "--skip-login"][..],
        &["install", "cursor"],
        &["routing", "on"],
    ] {
        let mut command = sandbox.command(&fake, None);
        command.env("MACHINESTREAM_MCP_LAUNCHER", "plugin");
        let direct = tokio::process::Command::new(&file)
            .env_clear()
            .env("HOME", &sandbox.home)
            .current_dir(&sandbox.project)
            .args(args)
            .output()
            .await
            .unwrap();
        for out in [direct, command.args(args).output().await.unwrap()] {
            assert!(!out.status.success(), "{out:?}");
            let said = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
            assert!(said.contains("standalone installer"), "{said}");
        }
    }
    assert!(!sandbox.home.join(".claude/settings.json").exists());
    assert!(!sandbox.home.join(".cursor/mcp.json").exists());
    assert!(!sandbox.project.join(".cursor/mcp.json").exists());
}

/// What it tells somebody to type has to work where they type it.
#[tokio::test]
async fn a_command_is_named_by_its_path_where_its_name_would_not_be_found() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let own = env!("CARGO_BIN_EXE_machinestream-mcp");
    let tools = sandbox.home.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let git = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(git.stdout).unwrap();
    std::os::unix::fs::symlink(git.trim(), tools.join("git")).unwrap();
    let next = async || {
        let mut command = sandbox.command(&fake, None);
        command.env("PATH", &tools).arg("status");
        let output = command.output().await.unwrap();
        let said = String::from_utf8(output.stdout).unwrap();
        said.lines().last().unwrap_or_default().to_string()
    };
    assert_eq!(next().await, format!("Next: {own} setup"));
    std::fs::write(tools.join("machinestream-mcp"), "").unwrap();
    assert_eq!(next().await, "Next: machinestream-mcp setup");
}

/// An upgrade puts a new program in the place of the one a session still runs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_server_that_was_replaced_names_the_program_that_is_there_now() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".claude")).unwrap();
    let program = sandbox.home.join("machinestream-mcp");
    let put_there = || {
        // Copied by another process: one that this one still has open for writing does not start.
        let new = sandbox.home.join("new");
        let copy = std::process::Command::new("cp")
            .arg(env!("CARGO_BIN_EXE_machinestream-mcp"))
            .arg(&new)
            .status();
        assert!(copy.unwrap().success());
        std::fs::rename(new, &program).unwrap();
    };
    put_there();
    let like = sandbox.command(&fake, Some(KEY));
    let variables = like.as_std().get_envs();
    let mut command = tokio::process::Command::new(&program);
    command
        .env_clear()
        .envs(variables.filter_map(|(name, value)| Some((name, value?))))
        .env("CLAUDECODE", "1")
        .current_dir(&sandbox.project)
        .kill_on_drop(true);
    let mut client = support::McpClient::start(command).await;
    put_there();
    let said = support::text_of(&client.call("setup", json!({})).await);
    assert!(said.contains("`~/machinestream-mcp routing on`"), "{said}");
}

#[tokio::test]
async fn setup_with_flags_connects_named_clients_and_enables_on_request() {
    let fake = Fake::start().await;
    fake.state
        .enabled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let sandbox = Sandbox::new();
    let ran = run_setup(
        &sandbox,
        &fake,
        Some(KEY),
        &["--client", "windsurf,gemini-cli", "--enable-remote-checks"],
        None,
    )
    .await;
    assert_eq!(ran.code, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        ran.stdout.contains("[ok] Windsurf: connected"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .contains("[ok] Gemini CLI: connected (~/.gemini/settings.json)"),
        "{}",
        ran.stdout
    );
    assert!(sandbox
        .home
        .join(".codeium/windsurf/mcp_config.json")
        .is_file());
    assert_eq!(
        fake.state.settings_changes.lock().unwrap().as_slice(),
        [json!({"enabled": true})]
    );
    assert!(
        ran.stdout.contains("[ok] Remote checks: on"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.trim_end().ends_with("Ready. Restart your agent, open a project and say: \"Run my tests with MachineStream.\""),
        "{}",
        ran.stdout
    );

    // Signed out and told to skip the sign-in: it says what is left.
    let skipped = run_setup(
        &sandbox,
        &fake,
        None,
        &["--client", "cursor", "--skip-login"],
        None,
    )
    .await;
    assert_eq!(skipped.code, 0);
    assert!(
        skipped.stdout.contains("Not signed in (skipped)"),
        "{}",
        skipped.stdout
    );
    let next = skipped.stdout.lines().last().unwrap();
    assert!(next.starts_with("Almost ready: sign in with `"), "{next}");
    assert!(next.contains("machinestream-mcp login`"), "{next}");
}

#[tokio::test]
async fn setup_without_a_terminal_says_so_and_changes_nothing() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".cursor")).unwrap();
    let ran = run_setup(&sandbox, &fake, Some(KEY), &[], None).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.stdout
            .contains("There is no terminal to ask on, so nothing was changed."),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("machinestream-mcp setup --yes"),
        "{}",
        ran.stdout
    );
    assert!(!sandbox.home.join(".cursor/mcp.json").exists());
}

#[tokio::test]
async fn setup_asks_on_the_terminal_signs_in_and_enables_after_a_yes() {
    let fake = Fake::start().await;
    fake.state
        .enabled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".cursor")).unwrap();
    std::fs::create_dir_all(sandbox.home.join(".codex")).unwrap();
    // Answers: connect the second client only, then yes to remote checks.
    let ran = run_setup(&sandbox, &fake, None, &["--no-browser"], Some("2\ny\n")).await;
    assert_eq!(ran.code, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("Connect which?"), "{}", ran.stdout);
    assert!(
        ran.stdout.contains("[ok] Codex: connected"),
        "{}",
        ran.stdout
    );
    assert!(
        !sandbox.home.join(".cursor/mcp.json").exists(),
        "only the picked client"
    );
    assert!(
        ran.stdout.contains("and enter the code FIXT-CODE"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .contains(&format!("[ok] Signed in as {MINTED_EMAIL}")),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("Turn remote checks on now? [y/N]"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("[ok] Remote checks: on"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("Ready. Restart your agent"),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains(MINTED_KEY), "the key is never printed");

    // Enter at the remote-checks question is a no.
    let fake = Fake::start().await;
    fake.state
        .enabled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.home.join(".cursor")).unwrap();
    let declined = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n\n")).await;
    assert_eq!(declined.code, 0, "{}", declined.stdout);
    assert!(
        declined.stdout.contains("[ok] Cursor: connected"),
        "{}",
        declined.stdout
    );
    assert!(
        declined.stdout.contains("[--] Remote checks: off."),
        "{}",
        declined.stdout
    );
    assert!(fake.state.settings_changes.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn setup_offers_to_let_claude_code_send_its_checks() {
    const QUESTION: &str = "Let Claude Code do that? [Y/n]";
    let fake = Fake::start().await;
    let with_claude_code = || {
        let sandbox = Sandbox::new();
        std::fs::create_dir_all(sandbox.home.join(".claude")).unwrap();
        let settings = sandbox.home.join(".claude/settings.json");
        (sandbox, settings)
    };

    // Enter is a yes to a question that says what it means.
    let (sandbox, settings) = with_claude_code();
    let agreed = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n\n")).await;
    assert_eq!(agreed.code, 0, "{}{}", agreed.stdout, agreed.stderr);
    assert!(agreed.stdout.contains(QUESTION), "{}", agreed.stdout);
    assert!(
        agreed
            .stdout
            .contains("[ok] Claude Code: sends the checks it types to MachineStream by itself"),
        "{}",
        agreed.stdout
    );
    assert!(
        agreed
            .stdout
            .contains("Ready. Restart Claude Code and work as usual"),
        "{}",
        agreed.stdout
    );
    let written: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    let hook = &written["hooks"]["PreToolUse"][0]["hooks"][0]["command"];
    assert!(hook.as_str().unwrap().ends_with(" hook claude-code"));
    let rule = written["permissions"]["allow"][0].as_str().unwrap();
    assert!(rule.ends_with("machinestream-mcp check *)"), "{rule}");
    // Asked once: the next setup finds it on.
    let again = run_setup(&sandbox, &fake, Some(KEY), &[], Some("\n")).await;
    assert_eq!(again.code, 0, "{}", again.stdout);
    assert!(!again.stdout.contains(QUESTION), "{}", again.stdout);

    // A no, nobody to ask, and a scripted setup leave the settings alone.
    for (args, answers) in [
        (&[][..], Some("\nn\n")),
        (&[][..], Some("\n")),
        (&["--yes"][..], None),
        (&["--client", "claude-code"][..], None),
    ] {
        let (sandbox, settings) = with_claude_code();
        let ran = run_setup(&sandbox, &fake, Some(KEY), args, answers).await;
        assert_eq!(ran.code, 0, "{args:?}: {}", ran.stdout);
        assert!(!settings.exists(), "{args:?}: {}", ran.stdout);
        assert!(
            ran.stdout.contains("machinestream-mcp routing on"),
            "{args:?}: {}",
            ran.stdout
        );
        assert_eq!(ran.stdout.contains(QUESTION), args.is_empty());
    }

    // Asked for by name.
    let (sandbox, settings) = with_claude_code();
    let flagged = run_setup(
        &sandbox,
        &fake,
        Some(KEY),
        &["--yes", "--route-checks"],
        None,
    )
    .await;
    assert_eq!(flagged.code, 0, "{}", flagged.stdout);
    assert!(settings.is_file());

    // Not while remote checks are off: there is nowhere to send them.
    let off = Fake::start().await;
    off.state
        .enabled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let (sandbox, settings) = with_claude_code();
    let early = run_setup(
        &sandbox,
        &off,
        Some(KEY),
        &["--yes", "--route-checks"],
        None,
    )
    .await;
    assert!(!settings.exists(), "{}", early.stdout);
    assert!(
        early.stdout.contains("while remote checks are off"),
        "{}",
        early.stdout
    );
}

#[tokio::test]
async fn a_newer_version_is_named_and_asked_for_once_a_day() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let page = format!("{}/releases/latest", fake.api_url);
    let ask = |command: &'static str, switch: &'static str| {
        let mut ran = sandbox.command(&fake, Some(KEY));
        ran.arg(command)
            .env("MACHINESTREAM_UPDATE_CHECK", switch)
            .env("MACHINESTREAM_RELEASE_PAGE", &page)
            .stdin(Stdio::null());
        async move { String::from_utf8(ran.output().await.unwrap().stdout).unwrap() }
    };
    let asked = || {
        fake.state
            .asked_for_release
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    assert!(!ask("status", "off").await.contains("newer version"));
    assert_eq!(asked(), 0);
    let said = ask("status", "on").await;
    assert!(
        said.contains("A newer version is out: 99.1.0 (this is "),
        "{said}"
    );
    assert!(ask("doctor", "on").await.contains("99.1.0"));
    assert_eq!(asked(), 1, "the answer is kept for a day");
}

/// What an agent checked here, every push checks: the file for that is written from what passed.
#[tokio::test]
async fn the_checks_that_pass_here_are_written_down_for_every_push() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let file = sandbox.project.join(".machinestream.yml");
    let run = |args: &'static [&'static str]| {
        let mut command = sandbox.command(&fake, Some(KEY));
        command.args(args).stdin(Stdio::null());
        async move {
            let output = command.output().await.unwrap();
            assert!(output.status.success(), "{args:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
    };
    let said = run(&["push-checks", "--write"]).await;
    assert!(
        said.contains("No check of the whole project passed"),
        "{said}"
    );
    assert!(!file.exists());

    run(&["check", "fixture gate"]).await;
    // Nobody is there to say yes.
    let said = run(&["push-checks"]).await;
    assert!(
        said.contains("    checks:\n      fixture: fixture gate\n"),
        "{said}"
    );
    assert!(said.contains("Nothing was written."), "{said}");
    assert!(!file.exists());
    let said = run(&["push-checks", "--write"]).await;
    assert!(
        said.contains("https://console.machinestream.io/pushes"),
        "{said}"
    );
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(written, "checks:\n  fixture: fixture gate\n");

    // A file that is there is somebody's own.
    run(&["check", "fixture echo hello"]).await;
    let said = run(&["push-checks", "--write"]).await;
    assert!(said.contains("is left as it is"), "{said}");
    assert!(said.contains("fixture: fixture echo hello"), "{said}");
    assert!(!said.contains("fixture gate"), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
}

/// Where files are named by SHA-256, the engine takes the last commit for an empty one: a check
/// would run on no files, and may well pass there.
#[tokio::test]
async fn a_repository_with_other_ids_is_not_checked() {
    let fake = Fake::start().await;
    let sandbox = Sandbox::new();
    let other = sandbox.home.join("other");
    std::fs::create_dir_all(&other).unwrap();
    support::git(
        &other,
        &["init", "-q", "-b", "main", "--object-format=sha256"],
    );
    std::fs::write(other.join("a.txt"), "a\n").unwrap();
    support::git(&other, &["add", "-A"]);
    support::git(&other, &["commit", "-q", "-m", "start"]);
    let run = |args: &'static [&'static str]| {
        let mut command = sandbox.command(&fake, Some(KEY));
        command.current_dir(&other).args(args).stdin(Stdio::null());
        async move {
            let output = command.output().await.unwrap();
            let said = String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr);
            (output.status.code().unwrap_or(-1), said)
        }
    };
    let (code, said) = run(&["check", "fixture echo x"]).await;
    assert_eq!(code, 75, "{said}");
    assert!(said.contains("names its files by SHA-256"), "{said}");
    assert_eq!(fake.hellos().len(), 0, "nothing was sent");
    for args in [
        &["status"][..],
        &["doctor"],
        &["doctor", "--explain-upload"],
    ] {
        let (_, said) = run(args).await;
        assert!(said.contains("names its files by SHA-256"), "{said}");
    }
}
