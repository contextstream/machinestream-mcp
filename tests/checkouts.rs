//! Which checkout a tool's answer is about, and what of it an agent reads.

mod support;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{json, Value};
use support::{git, text_of, Fake, McpClient, Sandbox, KEY};

/// A project, and a worktree of it with a change that nobody committed.
struct Desk {
    fake: Fake,
    sandbox: Sandbox,
    main: PathBuf,
    aside: PathBuf,
}

impl Desk {
    async fn new() -> Self {
        let sandbox = Sandbox::new();
        let main = sandbox.project.canonicalize().unwrap();
        let aside = main.join(".claude/worktrees/aside");
        let path = aside.to_str().unwrap();
        git(&main, &["worktree", "add", "-q", "-b", "aside", path]);
        std::fs::write(aside.join("src/lib.rs"), "pub fn one() -> u8 { 2 }\n").unwrap();
        // As Claude Code does, or the worktree would be a file of the project.
        std::fs::write(main.join(".git/info/exclude"), ".claude\n").unwrap();
        Self {
            fake: Fake::start().await,
            sandbox,
            main,
            aside,
        }
    }

    /// Lock the worktree as Claude Code does for `whom`. This process is the client here.
    fn lock(&self, whom: &str) {
        let lock = self.main.join(".git/worktrees/aside/locked");
        let text = format!("claude {whom} (pid {} start 7)", std::process::id());
        std::fs::write(lock, text).unwrap();
    }

    fn unlock(&self) {
        std::fs::remove_file(self.main.join(".git/worktrees/aside/locked")).unwrap();
    }

    async fn client(&self) -> McpClient {
        McpClient::start(self.sandbox.command(&self.fake, Some(KEY))).await
    }

    /// The files that were checked last, by the id of their tree.
    fn checked(&self) -> Value {
        self.fake.hellos().pop().unwrap()["target_tree"].clone()
    }

    /// The files that `folder` has, by the check that is made there.
    async fn files_of(&self, folder: &Path) -> Value {
        let ran = self
            .sandbox
            .command(&self.fake, Some(KEY))
            .args(["run", "--no-local", "--", "fixture echo there"])
            .current_dir(folder)
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        self.checked()
    }
}

/// Several clients show their model the JSON of a result alone where it has some.
#[tokio::test]
async fn an_agent_gets_the_text_and_nothing_beside_it() {
    let desk = Desk::new().await;
    let mut command = desk.sandbox.command(&desk.fake, Some(KEY));
    command.env_remove("MACHINESTREAM_STRUCTURED");
    let mut client = McpClient::start(command).await;
    let failed = client
        .call("check", json!({"command": "fixture fail"}))
        .await;
    assert_eq!(failed["structuredContent"], Value::Null, "{failed}");
    let text = text_of(&failed);
    for part in ["Failed (exit 101)", "Failures:", "Output:", "Next: "] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // What it costs is for a program on the way.
    let costs = |result: &Value| result["_meta"]["io.machinestream/billing"].clone();
    assert!(costs(&failed)["credits_estimated"].is_u64(), "{failed}");
    let both = json!({"checks": ["fixture echo x", "fixture echo y"]});
    let both = costs(&client.call("check_parallel", both).await);
    assert!(both["credits_estimated"].is_u64(), "{both}");
    assert_eq!(both["checks"].as_array().unwrap().len(), 2, "{both}");
    let status = client.call("status", json!({})).await;
    assert_eq!(status["structuredContent"], Value::Null);
    let list = client.request("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools.len() >= 9);
    for tool in tools {
        // A client may refuse the answer of a tool that names a form and does not give it.
        assert_eq!(tool.get("outputSchema"), None, "{}", tool["name"]);
    }
}

#[tokio::test]
async fn a_check_follows_the_session_into_its_worktree() {
    let desk = Desk::new().await;
    let (main, aside) = (
        desk.files_of(&desk.main).await,
        desk.files_of(&desk.aside).await,
    );
    assert_ne!(main, aside);
    let mut client = desk.client().await;
    let check = json!({"command": "fixture echo x"});
    let names = |result: &Value, folder: &Path| {
        let text = text_of(result);
        let line = format!("Checkout: {}", folder.display());
        assert_eq!(text.lines().nth(1), Some(line.as_str()), "{text}");
    };

    // Where there is more than one, the answer says which one it is about.
    let result = client.call("check", check.clone()).await;
    assert_eq!(desk.checked(), main);
    names(&result, &desk.main);

    // Claude Code moves into it, and tells nobody.
    desk.lock("session aside");
    let result = client.call("check", check.clone()).await;
    assert_eq!(desk.checked(), aside);
    names(&result, &desk.aside);
    let status = client.call("status", json!({})).await;
    let folder = &status["structuredContent"]["checkout"]["folder"];
    assert_eq!(folder, desk.aside.to_str().unwrap());

    // The first one can still be asked for.
    let mut there = check.clone();
    there["cwd"] = json!(desk.main);
    let result = client.call("check", there).await;
    assert_eq!(desk.checked(), main);
    names(&result, &desk.main);

    // It leaves again.
    desk.unlock();
    client.call("check", check.clone()).await;
    assert_eq!(desk.checked(), main);
}

/// Claude Code lists the folder its session is in, also in a worktree that it did not lock.
#[tokio::test]
async fn a_session_is_followed_by_the_folder_its_client_lists() {
    let desk = Desk::new().await;
    let (main, aside) = (
        desk.files_of(&desk.main).await,
        desk.files_of(&desk.aside).await,
    );
    let command = desk.sandbox.command(&desk.fake, Some(KEY));
    let folders = json!({"roots": {"listChanged": true}});
    let mut client = McpClient::start_as("claude-code", command, folders).await;
    for (folder, files, cwd) in [
        (desk.main.clone(), &main, ""),
        (desk.aside.clone(), &aside, ""),
        (desk.aside.join("src"), &aside, "src"),
        (desk.main.clone(), &main, ""),
    ] {
        client.folders = vec![folder];
        let check = json!({"command": "fixture echo x"});
        let result = client.call("check", check).await;
        assert_eq!(desk.checked(), *files, "{result}");
        assert_eq!(result["structuredContent"]["cwd"], cwd, "{result}");
    }
    // One that does not answer is not asked again, and the lock is what is left.
    client.folders = Vec::new();
    let asked = |client: &McpClient| {
        let method = |note: &&Value| note["method"] == "roots/list";
        client.notifications.iter().filter(method).count()
    };
    let before = asked(&client);
    desk.lock("session aside");
    for _ in 0..2 {
        client
            .call("check", json!({"command": "fixture echo x"}))
            .await;
        assert_eq!(desk.checked(), aside);
    }
    assert_eq!(asked(&client), before + 1);
}

/// An editor lists what is open in it. The folder it started this server in is one of those.
#[tokio::test]
async fn an_editor_with_several_folders_keeps_the_one_it_started_with() {
    let desk = Desk::new().await;
    let main = desk.files_of(&desk.main).await;
    let command = desk.sandbox.command(&desk.fake, Some(KEY));
    let mut client = McpClient::start_with(command, json!({"roots": {}})).await;
    client.folders = vec![desk.aside.clone(), desk.main.clone()];
    client
        .call("check", json!({"command": "fixture echo x"}))
        .await;
    assert_eq!(desk.checked(), main);
}

/// In the newest protocol a server asks nothing by itself. It answers a call with its question,
/// and the client makes the call again with the answer.
#[tokio::test]
async fn a_call_is_answered_with_the_question_for_the_folder() {
    let desk = Desk::new().await;
    let (main, aside) = (
        desk.files_of(&desk.main).await,
        desk.files_of(&desk.aside).await,
    );
    let ran = desk.fake.hellos().len();
    let call = |with: Value| {
        let mut call = json!({"name": "check", "arguments": {"command": "fixture echo x"},
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "claude-code", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {"roots": {}},
        }});
        if !with.is_null() {
            call["inputResponses"] = with;
        }
        call
    };
    let start = || McpClient::spawn(desk.sandbox.command(&desk.fake, Some(KEY)));
    let mut client = start().await;
    client.folders = vec![desk.aside.clone()];
    let question = client.request("tools/call", call(Value::Null)).await;
    let question = &question["result"];
    assert_eq!(question["resultType"], "input_required", "{question}");
    let questions = question["inputRequests"].as_object().unwrap();
    let (name, asked) = questions.iter().next().unwrap();
    assert_eq!(
        (questions.len(), &asked["method"]),
        (1, &json!("roots/list"))
    );
    assert_eq!(desk.fake.hellos().len(), ran, "nothing has run yet");
    let answer = json!({name: client.listed()});
    let result = client.request("tools/call", call(answer)).await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");
    assert_eq!(desk.checked(), aside);

    // A client that says it has folders and never answers gets its checks all the same.
    let mut silent = start().await;
    let question = silent.request("tools/call", call(Value::Null)).await;
    assert_eq!(question["result"]["resultType"], "input_required");
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let result = silent.request("tools/call", call(Value::Null)).await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");
    assert_eq!(desk.checked(), main);
}

/// Nobody can tell a call of an agent from one of the session that has it.
#[tokio::test]
async fn a_session_with_agents_in_worktrees_is_asked_which_checkout() {
    let desk = Desk::new().await;
    let (main, aside) = (
        desk.files_of(&desk.main).await,
        desk.files_of(&desk.aside).await,
    );
    desk.lock("agent agent-a722fad2bd419aff3");
    let mut client = desk.client().await;
    let ran = desk.fake.hellos().len();
    for (tool, arguments) in [
        ("check", json!({"command": "fixture echo x"})),
        ("check", json!({"command": "fixture echo x", "cwd": "src"})),
        (
            "check_parallel",
            json!({"checks": ["fixture echo x", "fixture echo y"]}),
        ),
        ("bisect", json!({"command": "fixture echo x"})),
        ("last_green", json!({})),
        ("restore_last_green", json!({})),
        ("proof", json!({})),
    ] {
        let asked = client.call(tool, arguments).await;
        assert_eq!(asked["isError"], true, "{tool}: {asked}");
        let text = text_of(&asked);
        assert!(text.contains("Call it again with `cwd`"), "{tool}: {text}");
        assert!(text.contains(desk.main.to_str().unwrap()), "{text}");
    }
    assert_eq!(desk.fake.hellos().len(), ran, "nothing was run for them");
    for (folder, files) in [(&desk.aside, &aside), (&desk.main, &main)] {
        let ask = json!({"command": "fixture echo x", "cwd": folder});
        client.call("check", ask).await;
        assert_eq!(desk.checked(), *files);
    }
    // What holds for every checkout is said without asking.
    let status = client.call("status", json!({})).await;
    assert_eq!(status["structuredContent"]["ready"], true, "{status}");
}

/// Codex starts its servers once, and says beside each call where the call comes from.
#[tokio::test]
async fn a_client_can_say_beside_a_call_where_it_is() {
    let desk = Desk::new().await;
    let aside = desk.files_of(&desk.aside).await;
    let mut client = desk.client().await;
    let asks = &client.capabilities["experimental"]["codex/sandbox-state-meta"];
    assert!(asks.is_object(), "{}", client.capabilities);
    let folder = url::Url::from_file_path(desk.aside.join("src")).unwrap();
    let call = |arguments: Value| {
        json!({"name": "check", "arguments": arguments,
            "_meta": {"codex/sandbox-state-meta": {"sandboxCwd": folder.to_string()}}})
    };
    let ask = call(json!({"command": "fixture echo x"}));
    let answer = client.request("tools/call", ask).await;
    assert_eq!(desk.checked(), aside);
    let result = &answer["result"]["structuredContent"];
    assert_eq!(result["cwd"], "src", "it runs where the agent is: {answer}");
    let ask = call(json!({"command": "fixture echo x", "cwd": ".."}));
    let answer = client.request("tools/call", ask).await;
    assert_eq!(answer["result"]["structuredContent"]["cwd"], "", "{answer}");
}

/// To put back the wrong checkout's files would cost somebody their work.
#[tokio::test]
async fn going_back_changes_the_checkout_the_session_is_in() {
    let desk = Desk::new().await;
    desk.lock("session aside");
    let mut client = desk.client().await;
    let good = std::fs::read_to_string(desk.aside.join("src/lib.rs")).unwrap();
    client
        .call("check", json!({"command": "fixture echo x"}))
        .await;
    for folder in [&desk.main, &desk.aside] {
        std::fs::write(folder.join("src/lib.rs"), "pub fn broken( {\n").unwrap();
    }
    let look = client.call("last_green", json!({})).await;
    let changed = &look["structuredContent"]["changed"][0]["path"];
    assert_eq!(changed, "src/lib.rs", "{look}");
    let back = client.call("restore_last_green", json!({})).await;
    assert_ne!(back["isError"], true, "{back}");
    let line = format!("Checkout: {}", desk.aside.display());
    assert!(text_of(&back).contains(&line), "{}", text_of(&back));
    let now = |folder: &Path| std::fs::read_to_string(folder.join("src/lib.rs")).unwrap();
    assert_eq!(now(&desk.aside), good);
    assert_eq!(now(&desk.main), "pub fn broken( {\n");
}

#[tokio::test]
async fn several_commands_run_in_the_folder_the_call_names() {
    let desk = Desk::new().await;
    let aside = desk.files_of(&desk.aside).await;
    let mut client = desk.client().await;
    let src = desk.aside.join("src");
    for arguments in [
        json!({"cwd": desk.aside, "checks": ["fixture echo x", {"command": "fixture echo y", "cwd": "src"}]}),
        json!({"checks": [{"command": "fixture echo x", "cwd": desk.aside}, {"command": "fixture echo y", "cwd": src}]}),
    ] {
        let result = client.call("check_parallel", arguments).await;
        let checks = &result["structuredContent"]["checks"];
        assert_eq!(checks[0]["cwd"], "", "{result}");
        assert_eq!(checks[1]["cwd"], "src", "{result}");
        assert_eq!(checks[1]["exit_code"], 0, "{result}");
        assert_eq!(desk.checked(), aside);
    }
    let mixed =
        json!({"checks": [{"command": "fixture echo x", "cwd": desk.aside}, "fixture echo y"]});
    let refused = client.call("check_parallel", mixed).await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(text_of(&refused).contains("in different checkouts"));
}

/// Whoever lets an agent use the tool in one project does it for that one.
#[tokio::test]
async fn a_call_does_not_reach_other_repositories() {
    let desk = Desk::new().await;
    let other = desk.main.with_file_name("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("secret.txt"), "not yours\n").unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "Another project"]);
    let mut client = desk.client().await;
    for cwd in [other.to_str().unwrap(), "../other"] {
        let ask = json!({"command": "fixture echo x", "cwd": cwd});
        let refused = client.call("check", ask).await;
        assert_ne!(refused["structuredContent"]["ran"], true, "{refused}");
    }
    let refused = client.call("last_green", json!({"cwd": other})).await;
    let text = text_of(&refused);
    assert!(text.contains("another repository"), "{text}");
    assert_eq!(desk.fake.hellos().len(), 0, "nothing was sent");
}

/// Some clients start the server of a plugin in the plugin's folder, which is no project, though
/// it may lie in a checkout.
#[tokio::test]
async fn a_server_that_a_plugin_started_asks_which_project() {
    let desk = Desk::new().await;
    let main = desk.files_of(&desk.main).await;
    let plugin = desk.aside.join("plugins/machinestream");
    std::fs::create_dir_all(&plugin).unwrap();
    let mut command = desk.sandbox.command(&desk.fake, Some(KEY));
    command
        .current_dir(&plugin)
        .env("MACHINESTREAM_PLUGIN_ROOT", &plugin);
    let mut client = McpClient::start(command).await;
    let ran = desk.fake.hellos().len();
    for (tool, arguments) in [
        ("check", json!({"command": "fixture echo x"})),
        ("last_green", json!({})),
        ("status", json!({})),
    ] {
        let asked = client.call(tool, arguments).await;
        assert_eq!(asked["isError"], true, "{tool}: {asked}");
        let text = text_of(&asked);
        assert!(text.contains("Call it again with `cwd`"), "{tool}: {text}");
    }
    assert_eq!(desk.fake.hellos().len(), ran, "nothing was run for them");
    let named = json!({"command": "fixture echo x", "cwd": desk.main});
    client.call("check", named).await;
    assert_eq!(desk.checked(), main);
    // What an account has to do with is said without it.
    let setup = client.call("setup", json!({})).await;
    assert_ne!(setup["isError"], true, "{setup}");

    // So the tools ask for it from the start, of a client that has no other way to say it.
    let asks = |list: &Value| -> Vec<String> {
        let tools = list["result"]["tools"].as_array().unwrap().iter();
        let required = |tool: &&Value| {
            let all = tool["inputSchema"]["required"].as_array();
            all.is_some_and(|all| all.contains(&json!("cwd")))
        };
        let name = |tool: &Value| tool["name"].as_str().unwrap().to_string();
        tools.filter(required).map(name).collect()
    };
    let list = client.request("tools/list", json!({})).await;
    let about_a_checkout = [
        "check",
        "check_parallel",
        "status",
        "last_green",
        "restore_last_green",
        "proof",
        "bisect",
    ];
    assert_eq!(asks(&list), about_a_checkout);
    let from_the_plugin = || {
        let mut command = desk.sandbox.command(&desk.fake, Some(KEY));
        command
            .current_dir(&plugin)
            .env("MACHINESTREAM_PLUGIN_ROOT", &plugin);
        command
    };
    for (name, can) in [
        ("codex-mcp-client", json!({})),
        ("an-editor", json!({"roots": {}})),
    ] {
        let mut other = McpClient::start_as(name, from_the_plugin(), can).await;
        let list = other.request("tools/list", json!({})).await;
        assert!(asks(&list).is_empty(), "{name}");
    }

    // A client that says beside a call where it is has nothing to be asked.
    let folder = url::Url::from_file_path(&desk.main).unwrap().to_string();
    let call = json!({"name": "check", "arguments": {"command": "fixture echo y"},
        "_meta": {"codex/sandbox-state-meta": {"sandboxCwd": folder}}});
    client.request("tools/call", call).await;
    assert_eq!(desk.checked(), main);
}
