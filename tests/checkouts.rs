//! Which checkout a tool's answer is about, and what of it an agent reads.

mod support;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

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

/// Another repository beside `main`.
fn another(main: &Path, name: &str) -> PathBuf {
    let other = main.with_file_name(name);
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("other.txt"), "of another project\n").unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "Another project"]);
    other
}

/// The checkout a result says it is about.
fn named(result: &Value) -> Option<String> {
    let text = text_of(result);
    let mut lines = text.lines().skip(1);
    let line = lines.find_map(|line| line.strip_prefix("Checkout: "));
    line.map(str::to_string)
}

fn echo(cwd: &Path) -> Value {
    json!({"command": "fixture echo x", "cwd": cwd})
}

/// Several clients show their model the JSON of a result alone where it has some.
#[tokio::test]
async fn an_agent_gets_the_text_and_nothing_beside_it() {
    let desk = Desk::new().await;
    let mut command = desk.sandbox.command(&desk.fake, Some(KEY));
    command.env_remove("MACHINESTREAM_STRUCTURED");
    let mut client = McpClient::start(command).await;
    let there = |command: &str| json!({"command": command, "cwd": desk.main});
    let failed = client.call("check", there("fixture fail")).await;
    assert_eq!(failed["structuredContent"], Value::Null, "{failed}");
    let text = text_of(&failed);
    for part in ["Failed (exit 101)", "Failures:", "Output:", "Next: "] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // What it costs is for a program on the way.
    let costs = |result: &Value| result["_meta"]["io.machinestream/billing"].clone();
    assert!(costs(&failed)["credits_estimated"].is_u64(), "{failed}");
    let both = json!({"cwd": desk.main, "checks": ["fixture echo x", "fixture echo y"]});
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

/// An agent works in a worktree, and the server runs where the session was started.
#[tokio::test]
async fn a_check_is_about_the_checkout_it_names() {
    let desk = Desk::new().await;
    let mut files = Vec::new();
    for folder in [&desk.main, &desk.aside] {
        files.push(desk.files_of(folder).await);
    }
    assert_ne!(files[0], files[1]);
    let mut client = desk.client().await;
    for (top, files) in [&desk.aside, &desk.main]
        .into_iter()
        .zip(files.iter().rev())
    {
        for (folder, cwd) in [(top.clone(), ""), (top.join("src"), "src")] {
            let result = client.call("check", echo(&folder)).await;
            assert_eq!(desk.checked(), *files, "{result}");
            let structured = &result["structuredContent"];
            assert_eq!(structured["cwd"], cwd, "{result}");
            // The answer says which one it is about, for programs as well.
            assert_eq!(named(&result).as_deref(), top.to_str());
            assert_eq!(structured["checkout"], top.to_str().unwrap());
        }
        // So does one that nothing came of, and what holds anywhere.
        let failed = json!({"command": "", "cwd": top});
        let failed = client.call("check", failed).await;
        assert_eq!(failed["isError"], true);
        assert_eq!(named(&failed).as_deref(), top.to_str(), "{failed}");
        let status = client.call("status", json!({"cwd": top})).await;
        assert_eq!(named(&status).as_deref(), top.to_str(), "{status}");
    }
    // A tool that the account brings along is about a checkout too.
    let account = json!({"text": "hello", "cwd": desk.aside});
    let account = client.call("echo", account).await;
    assert_eq!(named(&account).as_deref(), desk.aside.to_str());
}

/// Nobody can tell the call of an agent that has a worktree from one of the session.
#[tokio::test]
async fn in_doubt_nothing_runs() {
    let desk = Desk::new().await;
    let mut client = desk.client().await;
    for (tool, mut arguments) in [
        ("check", json!({"command": "fixture echo x"})),
        (
            "check_parallel",
            json!({"checks": ["fixture echo x", "fixture echo y"]}),
        ),
        ("bisect", json!({"command": "fixture echo x"})),
        ("last_green", json!({})),
        ("restore_last_green", json!({})),
        ("proof", json!({})),
        ("echo", json!({"text": "hello"})),
    ] {
        for cwd in [None, Some("src")] {
            if let Some(cwd) = cwd {
                arguments["cwd"] = json!(cwd);
            }
            let asked = client.call(tool, arguments.clone()).await;
            assert_eq!(asked["isError"], true, "{tool}: {asked}");
            let text = text_of(&asked);
            assert!(text.contains("Call it again with `cwd`"), "{tool}: {text}");
            assert!(text.contains(desk.main.to_str().unwrap()), "{text}");
        }
    }
    assert_eq!(desk.fake.hellos().len(), 0, "nothing was run for them");
    // What holds for every checkout is said without asking.
    let status = client.call("status", json!({})).await;
    assert_eq!(status["structuredContent"]["ready"], true, "{status}");
}

/// The tools ask for the folder up front, wherever an agent may be somewhere else.
#[tokio::test]
async fn the_tools_ask_for_the_folder() {
    let desk = Desk::new().await;
    let about_a_checkout = [
        "check",
        "check_parallel",
        "last_green",
        "restore_last_green",
        "proof",
        "bisect",
        "echo",
    ];
    for (name, folder, is_required) in [
        ("an-editor", None, true),
        ("claude-code", None, true),
        ("claude-code", Some(&desk.main), true),
        // Whoever named a folder for this server meant that one.
        ("an-editor", Some(&desk.main), false),
    ] {
        let mut command = desk.sandbox.command(&desk.fake, Some(KEY));
        if let Some(folder) = folder {
            command.arg("--root").arg(folder);
        }
        let mut client = McpClient::start_as(name, command, json!({})).await;
        let list = client.request("tools/list", json!({})).await;
        for tool in list["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let schema = &tool["inputSchema"];
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            let is_about_one = about_a_checkout.contains(&name);
            let is_asked = required.contains(&json!("cwd"));
            assert_eq!(is_asked, is_about_one && is_required, "{name}: {schema}");
            if is_about_one {
                let text = schema["properties"]["cwd"]["description"].as_str().unwrap();
                assert!(text.contains("absolute path"), "{text}");
                assert_eq!(text.contains("Default: "), !is_required, "{text}");
                let form = &tool["outputSchema"]["properties"]["checkout"];
                assert!(form.is_object() || name == "echo", "{name}");
            }
        }
    }
}

/// Claude Code lists the folder its session is in at the moment.
#[tokio::test]
async fn a_session_is_followed_by_the_folder_its_client_lists() {
    let sandbox = Sandbox::new();
    let fake = Fake::start().await;
    let main = sandbox.project.canonicalize().unwrap();
    let other = another(&main, "other");
    let command = sandbox.command(&fake, Some(KEY));
    let folders = json!({"roots": {"listChanged": true}});
    let mut client = McpClient::start_as("claude-code", command, folders).await;
    // Its calls look like those of its agents, so what is checked has to be said all the same.
    client.folders = vec![main.clone()];
    let check = json!({"command": "fixture echo x"});
    let unsaid = client.call("check", check).await;
    let text = text_of(&unsaid);
    assert!(text.contains("an agent may have one of its own"), "{text}");
    assert_eq!(fake.hellos().len(), 0, "nothing was run for it");
    // One late answer: the call it was for gets no further, and the next one asks again.
    client.folders = vec![other.clone()];
    client.thinks = Duration::from_millis(2300);
    let late = client.call("check", echo(&other)).await;
    assert!(text_of(&late).contains("the client did not say"), "{late}");
    assert_eq!(fake.hellos().len(), 0, "nothing was run for it");
    let result = client.call("check", echo(&other)).await;
    assert_eq!(named(&result).as_deref(), other.to_str(), "{result}");
    for (folder, top) in [
        (main.clone(), &main),
        (other.clone(), &other),
        (main.join("src"), &main),
    ] {
        client.folders = vec![folder];
        let status = client.call("status", json!({})).await;
        assert_eq!(named(&status).as_deref(), top.to_str(), "{status}");
    }
    client.folders = vec![main.join("gone")];
    let status = client.call("status", json!({})).await;
    let text = text_of(&status);
    assert!(text.contains("there is no such folder"), "{text}");
    // Where the call says it, nobody has to be asked.
    let asked = |client: &McpClient| {
        let method = |note: &&Value| note["method"] == "roots/list";
        client.notifications.iter().filter(method).count()
    };
    let before = asked(&client);
    let result = client.call("check", echo(&main)).await;
    assert_eq!(named(&result).as_deref(), main.to_str(), "{result}");
    assert_eq!(asked(&client), before);
}

/// An editor lists what is open in it. The folder it started this server in may be one of those.
#[tokio::test]
async fn an_editor_with_several_folders_has_to_say_which() {
    let sandbox = Sandbox::new();
    let fake = Fake::start().await;
    let main = sandbox.project.canonicalize().unwrap();
    let other = another(&main, "other");
    let command = sandbox.command(&fake, Some(KEY));
    let mut client = McpClient::start_with(command, json!({"roots": {}})).await;
    client.folders = vec![other.clone(), main.clone()];
    let check = json!({"command": "fixture echo x"});
    let unsaid = client.call("check", check.clone()).await;
    let text = text_of(&unsaid);
    assert!(text.contains("several folders open"), "{text}");
    for folder in [&other, &main] {
        let result = client.call("check", echo(folder)).await;
        assert_eq!(named(&result).as_deref(), folder.to_str());
    }
    client.folders = vec![other.clone()];
    let result = client.call("check", check).await;
    assert_eq!(named(&result).as_deref(), other.to_str());
}

/// In the newest protocol a server asks nothing by itself. It answers a call with its question,
/// and the client makes the call again with the answer.
#[tokio::test]
async fn a_call_is_answered_with_the_question_for_the_folder() {
    let sandbox = Sandbox::new();
    let fake = Fake::start().await;
    let main = sandbox.project.canonicalize().unwrap();
    let other = another(&main, "other");
    let call = |arguments: Value, with: Value| {
        let mut call = json!({"name": "check", "arguments": arguments,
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
    let start = || McpClient::spawn(sandbox.command(&fake, Some(KEY)));
    let mut client = start().await;
    // Not where the call says it.
    let result = client
        .request("tools/call", call(echo(&main), Value::Null))
        .await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");
    let ran = fake.hellos().len();
    client.folders = vec![other.clone()];
    let question = client
        .request("tools/call", call(echo(&other), Value::Null))
        .await;
    let question = &question["result"];
    assert_eq!(question["resultType"], "input_required", "{question}");
    let questions = question["inputRequests"].as_object().unwrap();
    let (name, asked) = questions.iter().next().unwrap();
    assert_eq!(
        (questions.len(), &asked["method"]),
        (1, &json!("roots/list"))
    );
    assert_eq!(fake.hellos().len(), ran, "nothing has run yet");
    let answer = json!({name: client.listed()});
    let result = client
        .request("tools/call", call(echo(&other), answer))
        .await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");
    let result = &result["result"];
    assert_eq!(named(result).as_deref(), other.to_str(), "{result}");
    // Agents call at the same time, and each call gets its question answered.
    let third = another(&main, "third");
    let mut open = Vec::new();
    for _ in 0..8 {
        let asked = call(echo(&third), Value::Null);
        open.push(client.begin("tools/call", asked).await);
    }
    for id in open {
        // Another call may have been answered before this one.
        let is_it = |message: &&Value| message["id"] == id && !message["result"].is_null();
        let answer = match client.notifications.iter().find(is_it) {
            Some(answer) => answer.clone(),
            None => client.answer(id, Duration::from_secs(20)).await.unwrap(),
        };
        assert_eq!(answer["result"]["resultType"], "input_required", "{answer}");
    }
    // It has said that it is there, so that needs no question any more.
    let result = client
        .request("tools/call", call(echo(&other), Value::Null))
        .await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");

    // A client that never answers does not lose all its calls to the question.
    let mut silent = start().await;
    let mut kinds = Vec::new();
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let result = silent
            .request("tools/call", call(echo(&other), Value::Null))
            .await;
        kinds.push(result["result"]["resultType"].clone());
        if result["result"]["resultType"] == "complete" {
            let text = text_of(&result["result"]);
            assert!(text.contains("the client did not say"), "{text}");
        }
    }
    assert_eq!(
        kinds,
        [
            "input_required",
            "input_required",
            "input_required",
            "complete"
        ]
    );
}

/// Codex starts its servers once, and says beside each call where the call comes from.
#[tokio::test]
async fn a_client_can_say_beside_a_call_where_it_is() {
    let desk = Desk::new().await;
    let aside = desk.files_of(&desk.aside).await;
    let mut client = desk.client().await;
    let asks = &client.capabilities["experimental"]["codex/sandbox-state-meta"];
    assert!(asks.is_object(), "{}", client.capabilities);
    let call = |arguments: Value, folder: &Path| {
        let folder = url::Url::from_file_path(folder).unwrap();
        json!({"name": "check", "arguments": arguments,
            "_meta": {"codex/sandbox-state-meta": {"sandboxCwd": folder.to_string()}}})
    };
    let src = desk.aside.join("src");
    let ask = call(json!({"command": "fixture echo x"}), &src);
    let answer = client.request("tools/call", ask).await;
    assert_eq!(desk.checked(), aside);
    let result = &answer["result"]["structuredContent"];
    assert_eq!(result["cwd"], "src", "it runs where the agent is: {answer}");
    let ask = call(json!({"command": "fixture echo x", "cwd": ".."}), &src);
    let answer = client.request("tools/call", ask).await;
    assert_eq!(answer["result"]["structuredContent"]["cwd"], "", "{answer}");
    // It may be at work on another machine.
    let ran = desk.fake.hellos().len();
    let elsewhere = call(json!({"command": "fixture echo x"}), Path::new("/no/such"));
    let answer = client.request("tools/call", elsewhere).await;
    let text = text_of(&answer["result"]);
    assert!(text.contains("there is no such folder"), "{text}");
    assert_eq!(desk.fake.hellos().len(), ran, "nothing was run for it");
}

/// To put back the wrong checkout's files would cost somebody their work.
#[tokio::test]
async fn going_back_changes_the_checkout_that_is_named_and_no_other() {
    let desk = Desk::new().await;
    let mut client = desk.client().await;
    let mut good = Vec::new();
    for folder in [&desk.main, &desk.aside] {
        good.push(std::fs::read_to_string(folder.join("src/lib.rs")).unwrap());
        client.call("check", echo(folder)).await;
        std::fs::write(folder.join("src/lib.rs"), "pub fn broken( {\n").unwrap();
    }
    let now = || {
        [&desk.main, &desk.aside]
            .map(|folder| std::fs::read_to_string(folder.join("src/lib.rs")).unwrap())
    };
    let broken = now();
    // Neither a slip nor a folder that is somewhere else leads to one of them.
    another(&desk.main, "other");
    for cwd in ["../asid", "../other", "..", ".", "src"] {
        for tool in ["restore_last_green", "last_green", "proof"] {
            let refused = client.call(tool, json!({"cwd": cwd})).await;
            assert_eq!(refused["isError"], true, "{tool} {cwd}: {refused}");
        }
    }
    assert_eq!(now(), broken);
    // Nor does a copy that git ignores, which is what an agent may work in.
    let copy = desk.main.join(".claude/copy");
    std::fs::create_dir(&copy).unwrap();
    let refused = json!({"cwd": copy});
    let refused = client.call("restore_last_green", refused).await;
    let text = text_of(&refused);
    assert!(text.contains("changed nothing: git ignores"), "{text}");
    assert_eq!(now(), broken);
    let look = client.call("last_green", json!({"cwd": desk.aside})).await;
    let changed = &look["structuredContent"]["changed"][0]["path"];
    assert_eq!(changed, "src/lib.rs", "{look}");
    let back = json!({"cwd": desk.aside.join("src")});
    let back = client.call("restore_last_green", back).await;
    assert_ne!(back["isError"], true, "{back}");
    assert_eq!(named(&back).as_deref(), desk.aside.to_str(), "{back}");
    assert_eq!(now(), [broken[0].clone(), good[1].clone()]);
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
        assert_eq!(named(&result).as_deref(), desk.aside.to_str());
    }
    let mixed = json!({"checks": [
        {"command": "fixture echo x", "cwd": desk.aside},
        {"command": "fixture echo y", "cwd": desk.main},
    ]});
    let refused = client.call("check_parallel", mixed).await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(text_of(&refused).contains("in different checkouts"));
}

/// The files that go onto a commit are named from the folder the call is in.
#[tokio::test]
async fn what_goes_onto_a_commit_is_named_from_the_folder_of_the_call() {
    let desk = Desk::new().await;
    let api = desk.main.join("api");
    std::fs::create_dir(&api).unwrap();
    std::fs::write(api.join("old.txt"), "old\n").unwrap();
    git(&desk.main, &["add", "-A"]);
    git(&desk.main, &["commit", "-q", "-m", "A folder"]);
    for folder in [&desk.main, &api] {
        std::fs::write(folder.join("new.txt"), folder.to_str().unwrap()).unwrap();
    }
    let mut client = desk.client().await;
    let call = |arguments: Value| {
        let mut call = json!({"cwd": api, "commit": "HEAD", "with": ["new.txt"]});
        for (name, value) in arguments.as_object().unwrap() {
            call[name] = value.clone();
        }
        call
    };
    let one = call(json!({"command": "fixture echo x"}));
    client.call("check", one).await;
    let files = desk.checked();
    let several = call(json!({"checks": ["fixture echo y", "fixture echo z"]}));
    client.call("check_parallel", several).await;
    assert_eq!(desk.checked(), files);
    // Agents know a file by its whole path, as they do the folder.
    let whole = api.join("new.txt");
    let whole = call(json!({"command": "fixture echo z", "with": [whole]}));
    let before = desk.fake.hellos().len();
    let ran = client.call("check", whole).await;
    assert_eq!(ran["structuredContent"]["passed"], true, "{ran}");
    assert_eq!(desk.fake.hellos().len(), before + 1, "{ran}");
    assert_eq!(desk.checked(), files);
    let elsewhere = desk.main.with_file_name("new.txt");
    let elsewhere = call(json!({"command": "fixture echo z", "with": [elsewhere]}));
    let refused = client.call("check", elsewhere).await;
    assert!(
        text_of(&refused).contains("is no file of this repository"),
        "{refused}"
    );
}

/// Whoever lets an agent use the tool in one project does it for that one.
#[tokio::test]
async fn a_call_does_not_reach_other_repositories() {
    let desk = Desk::new().await;
    let other = another(&desk.main, "other");
    let mut client = desk.client().await;
    for tool in ["check", "last_green"] {
        let mut ask = json!({"cwd": other});
        if tool == "check" {
            ask["command"] = json!("fixture echo x");
        }
        let refused = client.call(tool, ask).await;
        assert_eq!(refused["isError"], true, "{refused}");
        let text = text_of(&refused);
        assert!(text.contains("another repository"), "{text}");
    }
    assert_eq!(desk.fake.hellos().len(), 0, "nothing was sent");
}

/// The runs of all projects are kept in one place.
#[tokio::test]
async fn the_newest_run_is_one_of_this_session() {
    let desk = Desk::new().await;
    let mut client = desk.client().await;
    let nothing = client.call("run_output", json!({})).await;
    assert_eq!(nothing["isError"], true, "{nothing}");
    client.call("check", echo(&desk.aside)).await;
    // Somebody else checks another project meanwhile.
    let other = another(&desk.main, "other");
    desk.files_of(&other).await;
    let own = client.call("run_output", json!({})).await;
    assert!(text_of(&own).contains("(fixture echo x: passed"), "{own}");
    assert_eq!(named(&own).as_deref(), desk.aside.to_str(), "{own}");
    // One that was typed in the session's checkout is one of its own.
    desk.files_of(&desk.main).await;
    let typed = client.call("run_output", json!({})).await;
    let text = text_of(&typed);
    assert!(text.contains("(fixture echo there: passed"), "{text}");
    assert_eq!(named(&typed).as_deref(), desk.main.to_str(), "{text}");
    let log = typed["structuredContent"]["log_path"].as_str().unwrap();
    assert!(text.contains(log), "{text}");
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
    client.call("check", echo(&desk.main)).await;
    assert_eq!(desk.checked(), main);
    // What an account has to do with is said without it.
    let setup = client.call("setup", json!({})).await;
    assert_ne!(setup["isError"], true, "{setup}");

    // A client that says beside a call where it is has nothing to be asked.
    let folder = url::Url::from_file_path(&desk.main).unwrap().to_string();
    let call = json!({"name": "check", "arguments": {"command": "fixture echo y"},
        "_meta": {"codex/sandbox-state-meta": {"sandboxCwd": folder}}});
    client.request("tools/call", call).await;
    assert_eq!(desk.checked(), main);
}
