//! `machinestream-mcp setup`: from installed to ready in one go.
//!
//! It finds the MCP clients on this machine, connects the ones the person picks to this
//! binary, signs in through the browser, shows the price and the balance, and turns remote
//! checks on only after a yes. Then it offers to let Claude Code send its checks by itself, and
//! to run a first check of the project it was started in.
//! Answers are read from the terminal even when the command's own input is a pipe (as when an
//! install script runs it).

use std::io::{BufRead, BufReader, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use crate::check::{CheckResult, CheckSpec, RunOptions};
use crate::checkouts::checkout_of;
use crate::cli::{run_there, Ended, Voice};
use crate::config::{self, Settings};
use crate::engine::Engine;
use crate::first_check;
use crate::format;
use crate::green::GreenStore;
use crate::install::{self, called, Client, Launch, Outcome};
use crate::routing::{self, cli::Typing};
use crate::setup::{self, Login, LoginState};
use crate::status;

/// A file to read answers from in place of the terminal, for scripted setups.
pub const ENV_INPUT: &str = "MACHINESTREAM_SETUP_INPUT";

/// What `setup` was asked to do.
#[derive(Debug, Default, Clone)]
pub struct SetupArgs {
    /// Connect every client found without asking. Never turns on anything that costs.
    pub yes: bool,
    /// Connect exactly these clients.
    pub clients: Vec<Client>,
    /// Turn remote checks on without asking.
    pub enable_remote_checks: bool,
    /// Turn extra languages on without asking (or in addition to auto-detected project languages).
    pub enable_more_engines: bool,
    /// Do not sign in.
    pub skip_login: bool,
    /// Print the sign-in link without opening a browser.
    pub no_browser: bool,
    /// Let Claude Code send the checks it types by itself, without asking.
    pub route_checks: bool,
}

/// Where answers come from.
trait Ask {
    /// Show `prompt` and read one line. `None` when there is nobody to answer.
    fn ask(&mut self, prompt: &str) -> Option<String>;
}

struct Lines<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    /// Write the answer after the prompt (input that is not typed leaves no trace of its own).
    echo: bool,
}

impl<R: BufRead, W: Write> Ask for Lines<R, W> {
    fn ask(&mut self, prompt: &str) -> Option<String> {
        let _ = write!(self.writer, "{prompt}");
        let _ = self.writer.flush();
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(read) if read > 0 => {
                let answer = line.trim().to_string();
                if self.echo {
                    let _ = writeln!(self.writer, "{answer}");
                }
                Some(answer)
            }
            _ => None,
        }
    }
}

/// Ask a yes or no question on this process's own terminal; anything but a yes is a no.
/// `None` when its input is no terminal: a program that runs this command gets an answer at
/// once, and no question on the terminal of the person it works for.
pub(crate) fn confirm(question: &str) -> Option<bool> {
    let mut asker = own_terminal().flatten()?;
    Some(yes(asker.ask(&format!("{question} [y/N] "))))
}

/// The terminal to ask on: this process's input when it is one, else the terminal device
/// (so a script that came through a pipe can still ask). `None` when there is neither.
fn terminal() -> Option<Box<dyn Ask>> {
    own_terminal().unwrap_or_else(terminal_device)
}

/// This process's input when it is a terminal, or the file that stands for one. `Some(None)`:
/// that file cannot be read.
fn own_terminal() -> Option<Option<Box<dyn Ask>>> {
    if let Some(path) = std::env::var_os(ENV_INPUT) {
        let asker = std::fs::File::open(path).ok().map(|file| {
            Box::new(Lines {
                reader: BufReader::new(file),
                writer: std::io::stdout(),
                echo: true,
            }) as Box<dyn Ask>
        });
        return Some(asker);
    }
    std::io::stdin().is_terminal().then(|| {
        Some(Box::new(Lines {
            reader: BufReader::new(std::io::stdin()),
            writer: std::io::stdout(),
            echo: false,
        }) as Box<dyn Ask>)
    })
}

fn terminal_device() -> Option<Box<dyn Ask>> {
    let (input, output) = if cfg!(windows) {
        ("CONIN$", "CONOUT$")
    } else {
        ("/dev/tty", "/dev/tty")
    };
    let reader = std::fs::File::open(input).ok()?;
    let writer = std::fs::OpenOptions::new().write(true).open(output).ok()?;
    Some(Box::new(Lines {
        reader: BufReader::new(reader),
        writer,
        echo: false,
    }))
}

/// Which of `found` an answer picks: empty for all, `n` for none, or numbers like `1,3`.
pub fn pick(found: &[Client], answer: &str) -> Result<Vec<Client>, String> {
    let answer = answer.trim().to_ascii_lowercase();
    match answer.as_str() {
        "" | "a" | "all" | "y" | "yes" => return Ok(found.to_vec()),
        "n" | "no" | "none" | "0" => return Ok(Vec::new()),
        _ => {}
    }
    let mut picked = Vec::new();
    for word in answer.split([',', ' ']).filter(|word| !word.is_empty()) {
        let client = word
            .parse::<usize>()
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|index| found.get(index))
            .ok_or_else(|| format!("{word} is not one of 1 to {}", found.len()))?;
        if !picked.contains(client) {
            picked.push(*client);
        }
    }
    Ok(picked)
}

fn yes(answer: Option<String>) -> bool {
    answer.is_some_and(|answer| matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// The same for a question whose answer is yes when somebody just presses Enter.
fn yes_or_enter(answer: Option<String>) -> bool {
    answer.as_deref() == Some("") || yes(answer)
}

/// `path` with the home folder written as `~`.
fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Decide whether setup should turn on the extra-languages switch (`more_engines`)
/// based on the current folder's detected manifests or an explicit `--more-engines` flag.
pub fn extra_languages_to_enable(
    root: &Path,
    checks: &mcp_client::remote_checks::RemoteChecks,
    requested: bool,
) -> (bool, Vec<String>) {
    let detected = mcp_tools::domains::remote_checks::local_languages(Some(root), checks)
        .map(|project| project.more)
        .unwrap_or_default();
    let should_enable = checks.more_engines != Some(true) && (requested || !detected.is_empty());
    (should_enable, detected)
}

/// Format an instant Day-1 repo proof line showing which detected languages in `root`
/// are ready for remote checks right now.
pub fn repo_ready_summary(
    root: &Path,
    checks: &mcp_client::remote_checks::RemoteChecks,
) -> Option<String> {
    let project = mcp_tools::domains::remote_checks::local_languages(Some(root), checks)?;
    let mut active = project.standard.clone();
    if checks.more_engines == Some(true) {
        active.extend(project.more.iter().cloned());
    }
    if active.is_empty() && project.more.is_empty() {
        return None;
    }
    if active.is_empty() {
        return Some(format!(
            "This project's languages ({}) can run on MachineStream too, once you turn them on: {} setup --more-engines",
            project.more.join(", "),
            called()
        ));
    }
    Some(format!(
        "This project's languages ({}) run on MachineStream. A repeat on unchanged files costs nothing, and neither does an idle machine.",
        active.join(", ")
    ))
}

fn step(ok: bool, text: &str) {
    println!("  [{}] {text}", if ok { "ok" } else { "--" });
}

/// Run the setup. Returns the process's exit status.
pub async fn run(root: &Path, args: SetupArgs) -> i32 {
    let folders = install::Folders::here();
    let home = &folders.home;
    let mut asker = terminal();
    let scripted = args.yes || !args.clients.is_empty();
    println!("MachineStream setup");
    println!();

    // 1. Which clients to connect.
    let found: Vec<Client> = Client::ALL
        .into_iter()
        .filter(|client| install::detected(*client, &folders, &install::on_path))
        .collect();
    let chosen: Vec<Client> = if !args.clients.is_empty() {
        args.clients.clone()
    } else if found.is_empty() {
        println!("  No MCP client was found on this machine.");
        println!("  Connect one later with: {} install <client>", called());
        Vec::new()
    } else {
        println!("  Clients found:");
        for (index, client) in found.iter().enumerate() {
            println!("    {}. {}", index + 1, client.label());
        }
        if args.yes {
            found.clone()
        } else {
            let Some(asker) = asker.as_mut() else {
                println!();
                println!("There is no terminal to ask on, so nothing was changed.");
                println!("Run `{0} setup` in a terminal, or `{0} setup --yes` to connect every client found.", called());
                return 1;
            };
            loop {
                let answer =
                    asker.ask("  Connect which? [Enter = all, numbers like 1,2, or n = none] ");
                let Some(answer) = answer else {
                    println!();
                    println!("No answer came, so nothing was changed.");
                    return 1;
                };
                match pick(&found, &answer) {
                    Ok(picked) => break picked,
                    Err(problem) => println!("  {problem}."),
                }
            }
        }
    };

    // 2. Connect them to this binary, by its own path.
    let mut failed = false;
    let binary = config::own_program().ok();
    let has_plugin = routing::claude::file().is_some_and(|file| file.has_our_plugin());
    for client in &chosen {
        if *client == Client::ClaudeCode && has_plugin {
            step(true, "Claude Code: connected by its MachineStream plugin");
            continue;
        }
        let Some(binary) = &binary else {
            step(
                false,
                &format!(
                    "{}: this program's own path could not be read",
                    client.label()
                ),
            );
            failed = true;
            continue;
        };
        let launch = if *client == Client::ClaudeDesktop && checkout_of(root).is_none() {
            // No project folder to point at: the entry is written without one.
            Launch::binary(binary)
        } else {
            install::launch_for(*client, Launch::binary(binary), root)
        };
        let target = install::target(*client, root, &folders, true);
        match install::install(&target, &launch) {
            Ok(Outcome::Written(path)) => step(
                true,
                &format!("{}: connected ({})", client.label(), short(&path, home)),
            ),
            Ok(Outcome::AlreadySet(path)) => step(
                true,
                &format!(
                    "{}: already connected ({})",
                    client.label(),
                    short(&path, home)
                ),
            ),
            Ok(Outcome::LeftAlone { path, reason, .. }) => {
                failed = true;
                step(
                    false,
                    &format!(
                        "{}: {} was left as it is ({reason}). Run `{} install {} --print` and add the entry by hand",
                        client.label(),
                        short(&path, home),
                        called(),
                        client.id()
                    ),
                );
            }
            Err(error) => {
                failed = true;
                step(
                    false,
                    &format!("{}: could not be written ({error})", client.label()),
                );
            }
        }
        if let Some(why) = install::passed_over(*client) {
            step(false, &format!("{}: {why}", client.label()));
        }
        if *client == Client::ClaudeDesktop && checkout_of(root).is_none() {
            println!("       Claude Desktop needs to know your project: run `{} install claude-desktop` inside it.", called());
        }
    }
    if !chosen.is_empty() {
        println!();
    }

    // 3. Sign in.
    let mut settings = Settings::resolve();
    if settings.signed_in() {
        step(true, "Signed in");
    } else if args.skip_login {
        step(
            false,
            &format!("Not signed in (skipped). Sign in with: {} login", called()),
        );
    } else {
        match sign_in(&settings.api_url, args.no_browser).await {
            Ok(Some(email)) => step(true, &format!("Signed in as {email}")),
            Ok(None) => step(true, "Signed in"),
            Err(reason) => {
                step(
                    false,
                    &format!(
                        "Sign-in did not complete: {reason}. Try again with: {} login",
                        called()
                    ),
                );
                failed = true;
            }
        }
        settings = Settings::resolve();
    }

    // 4. The price, the balance, and remote checks (only after a yes).
    let mut ready = false;
    let mut repo_proof: Option<String> = None;
    if let Some(engine) = Engine::connect(&settings, root).await {
        match engine.refresh_status().await {
            Ok(checks) if checks.enabled => {
                step(true, "Remote checks: on");
                println!("       {}", checks.price_line());
                if let Some(balance) = checks.balance_line() {
                    println!("       {balance}.");
                }
                let mut effective_checks = checks.clone();
                let (needs_more, detected_more) =
                    extra_languages_to_enable(root, &checks, args.enable_more_engines);
                if needs_more {
                    if !detected_more.is_empty() {
                        println!(
                            "       Detected {} in this folder (uses MachineStream's extra languages).",
                            detected_more.join(", ")
                        );
                    }
                    let agree_more = args.enable_more_engines
                        || args.enable_remote_checks
                        || (!scripted
                            && yes(asker.as_mut().and_then(|asker| {
                                asker.ask("  Turn extra languages on now? [y/N] ")
                            })));
                    if agree_more {
                        let (workspace, _) = engine.scope().await;
                        match mcp_tools::domains::remote_checks::settings(
                            &engine.client,
                            workspace.as_deref(),
                            None,
                            Some(true),
                        )
                        .await
                        {
                            Ok(now) if now.more_engines == Some(true) => {
                                step(true, "Extra languages: on");
                                effective_checks = now;
                            }
                            Ok(_) => step(
                                false,
                                "Extra languages are still off: the change was not applied",
                            ),
                            Err(error) => step(
                                false,
                                &format!(
                                    "Extra languages could not be turned on ({})",
                                    status::short_error(&engine.redact(&error.to_string()))
                                ),
                            ),
                        }
                    } else {
                        step(
                            false,
                            &format!("Extra languages: off. Turn them on any time with: {} setup --more-engines", called()),
                        );
                    }
                }
                repo_proof = repo_ready_summary(root, &effective_checks);
                ready = true;
            }
            Ok(checks) if !checks.available => {
                step(false, "Remote checks are unavailable for this account");
            }
            Ok(checks) => {
                let (needs_more, detected_more) =
                    extra_languages_to_enable(root, &checks, args.enable_more_engines);
                println!("  Remote checks are off for this account. Turning them on means checks your agent sends run remotely, billed in Context Credits by run time.");
                println!("       {}", checks.price_line());
                if let Some(balance) = checks.balance_line() {
                    println!("       {balance}.");
                }
                if !detected_more.is_empty() && needs_more {
                    println!(
                        "       Detected {} in this folder; extra languages will be enabled along with remote checks.",
                        detected_more.join(", ")
                    );
                }
                println!("       Details: {}", config::PRICING_URL);
                let agreed = args.enable_remote_checks
                    || (!scripted
                        && yes(asker
                            .as_mut()
                            .and_then(|asker| asker.ask("  Turn remote checks on now? [y/N] "))));
                if agreed {
                    let (workspace, _) = engine.scope().await;
                    let more_arg = needs_more.then_some(true);
                    match mcp_tools::domains::remote_checks::settings(
                        &engine.client,
                        workspace.as_deref(),
                        Some(true),
                        more_arg,
                    )
                    .await
                    {
                        Ok(now) if now.enabled => {
                            step(true, "Remote checks: on");
                            if needs_more && now.more_engines == Some(true) {
                                step(true, "Extra languages: on");
                            }
                            repo_proof = repo_ready_summary(root, &now);
                            ready = true;
                        }
                        Ok(_) => step(
                            false,
                            "Remote checks are still off: the change was not applied",
                        ),
                        Err(error) => step(
                            false,
                            &format!(
                                "Remote checks could not be turned on ({})",
                                status::short_error(&engine.redact(&error.to_string()))
                            ),
                        ),
                    }
                } else {
                    step(false, "Remote checks: off. Turn them on any time: ask your agent to set up MachineStream");
                }
            }
            Err(mcp_types::Error::Http {
                status: 401 | 403, ..
            }) => {
                step(
                    false,
                    &format!(
                        "The service did not accept this login. Sign in again with: {} login",
                        called()
                    ),
                );
                failed = true;
            }
            Err(error) => {
                step(
                    false,
                    &format!(
                        "MachineStream could not be reached ({})",
                        status::short_error(&engine.redact(&error.to_string()))
                    ),
                );
                failed = true;
            }
        }
    }

    // 5. Let the clients that can send their checks by themselves (only after a yes).
    let mut send_checks: Vec<Client> = Vec::new();
    if ready {
        routing::ready_again();
        let able = [
            (Client::ClaudeCode, Typing::ClaudeCode),
            (Client::Codex, Typing::Codex),
        ];
        let any_is_chosen = able.iter().any(|(client, _)| chosen.contains(client));
        for (client, typing) in able {
            // Asked for beside clients that cannot do it, it is about those here that can.
            let is_meant = args.route_checks && !any_is_chosen && typing.is_here();
            if !(chosen.contains(&client) || is_meant) {
                continue;
            }
            let (on, said) = routing::cli::offer(typing, args.route_checks, || {
                if scripted {
                    return false;
                }
                let name = client.label();
                println!("  {name} can send the checks it types (tests, builds, lints, type checks) to MachineStream by itself.");
                println!("       {}", match typing {
                    Typing::ClaudeCode => "They run without a permission question, because they cannot touch this machine, at the price above.",
                    Typing::Codex => "Its sandbox has no network, so a hook runs a check there first, at the price above, and the line then shows the result. Codex asks you once whether to trust that hook.",
                });
                let question = format!("  Let {name} do that? [Y/n] ");
                yes_or_enter(asker.as_mut().and_then(|asker| asker.ask(&question)))
            });
            step(on, &said);
            if on {
                send_checks.push(client);
            }
        }
        if !send_checks.is_empty() {
            routing::cli::refresh_hints().await;
        }
        let any_can = any_is_chosen || able.iter().any(|(_, typing)| typing.is_here());
        if args.route_checks && !any_can {
            step(
                false,
                "There is no Claude Code and no Codex on this machine to send checks by itself",
            );
        }
    } else if args.route_checks {
        step(false, &format!("Your agents run their checks here while remote checks are off. Have them sent later with: {} routing on", routing::PROGRAM));
    }

    // 6. See it work, on the person's own project. Enter is a yes here, so it is not asked on
    // the terminal of somebody whose program runs this.
    let is_asked_here = own_terminal().flatten().is_some();
    if ready && !scripted && is_asked_here && checkout_of(root).is_some() {
        if let (Some(asker), Some(engine)) =
            (asker.as_mut(), Engine::connect(&settings, root).await)
        {
            show_a_check(&engine, root, &settings, asker.as_mut()).await;
        }
    }

    println!();
    if let Some(proof) = repo_proof {
        println!("{proof}");
    }
    if !send_checks.is_empty() {
        let names: Vec<&str> = send_checks.iter().map(|client| client.label()).collect();
        let types = if names.len() == 1 {
            "it types"
        } else {
            "they type"
        };
        println!(
            "Ready. Restart {} and work as usual: the checks {types} run on MachineStream.",
            names.join(" and ")
        );
        if chosen.iter().any(|client| !send_checks.contains(client)) {
            println!("In your other agents, say: \"Run my tests with MachineStream.\"");
        }
    } else if ready && !chosen.is_empty() {
        println!("Ready. Restart your agent, open a project and say: \"Run my tests with MachineStream.\"");
    } else if ready {
        println!("Ready. Connect a client with `{} install <client>`, then say to your agent: \"Run my tests with MachineStream.\"", called());
    } else if settings.signed_in() {
        println!(
            "Almost ready: remote checks are off. In your agent, say: \"Set up MachineStream.\""
        );
    } else {
        println!("Almost ready: sign in with `{} login`, or say to your agent: \"Set up MachineStream.\"", called());
    }
    i32::from(failed)
}

/// Offer to run one of the project's checks now. It shows what an agent will get, and the next
/// one finds the machine ready.
async fn show_a_check(engine: &Arc<Engine>, root: &Path, settings: &Settings, asker: &mut dyn Ask) {
    routing::cli::refresh_hints().await;
    let Some(machine) = routing::Machine::read(settings) else {
        return;
    };
    let Some(command) = first_check::of(root, &|command| machine.takes(command, root)) else {
        return;
    };
    let Ok(checks) = engine.refresh_status().await else {
        return;
    };
    let price = checks.price_line();
    let price = price.split(". ").next().unwrap_or("").trim_end_matches('.');
    let question = format!(
        "  See it work on this project? `{command}` runs on MachineStream, and once more to show the cache.\n  ({price}) [Y/n] "
    );
    if !yes_or_enter(asker.ask(&question)) {
        return;
    }
    println!("       The first time it takes the project over and installs its packages.");
    let Some(result) = run_once(engine, &command).await else {
        step(false, &format!("{command}: stopped"));
        return;
    };
    let passed = result.passed() == Some(true);
    step(
        passed,
        &format!("{command}: {}", format::status_line(&result)),
    );
    if !result.ran || result.cached {
        return;
    }
    if passed {
        // Nothing changed, so there is nothing to run.
        if let Some(again) = run_once(engine, &command).await.filter(|one| one.cached) {
            step(true, &format!("Once more: {}", format::status_line(&again)));
        }
        return;
    }
    println!("       That is the project's own result. It ends like this, and your agent sees all of it:");
    let lines: Vec<&str> = result.output.trim_end().lines().collect();
    for line in &lines[lines.len().saturating_sub(12)..] {
        println!("         {line}");
    }
}

/// Run a command there, without printing what it prints. `None` when somebody stopped it.
async fn run_once(engine: &Arc<Engine>, command: &str) -> Option<Box<CheckResult>> {
    let started = std::time::Instant::now();
    let spec = CheckSpec {
        command: command.to_string(),
        cwd: None,
    };
    let options = RunOptions {
        timeout_seconds: None,
        fresh: false,
        local_fallback: false,
        tool: "setup",
        green: GreenStore::enabled(),
        at: None,
        held: None,
        short_lived: true,
        sessions: true,
    };
    let nowhere = tempfile::tempfile().ok()?;
    match run_there(engine, spec, &options, Voice::Agent, Some(nowhere)).await {
        Ended::Done { result, .. } => {
            if result.ran {
                let built = result.built && result.passed() == Some(true);
                routing::ran_there(
                    &engine.root,
                    command,
                    started.elapsed(),
                    result.cached,
                    built,
                );
            }
            Some(result)
        }
        Ended::Stopped(_) => None,
    }
}

/// Sign in through the browser. The account's email when it could be read.
pub async fn sign_in(api_url: &str, no_browser: bool) -> Result<Option<String>, String> {
    let login = Login::new();
    let (pending, state) = login.begin(api_url).await?;
    println!("  Sign in: open {}", pending.verification_uri);
    println!("           and enter the code {}", pending.user_code);
    if !no_browser && open::that(&pending.verification_uri).is_ok() {
        println!("           (opened in your browser)");
    }
    let limit = std::time::Duration::from_secs(pending.expires_in.clamp(60, 1800));
    match setup::wait(state, limit).await {
        LoginState::Done(email) => Ok(email),
        LoginState::Failed(reason) => Err(reason),
        LoginState::Waiting(_) | LoginState::Idle => Err("it was not approved in time".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUND: [Client; 3] = [Client::ClaudeCode, Client::Cursor, Client::Codex];

    #[test]
    fn enter_picks_every_client_found() {
        assert_eq!(pick(&FOUND, "").unwrap(), FOUND);
        assert_eq!(pick(&FOUND, " all ").unwrap(), FOUND);
        assert_eq!(pick(&FOUND, "Y").unwrap(), FOUND);
    }

    #[test]
    fn numbers_pick_some_and_n_picks_none() {
        assert_eq!(
            pick(&FOUND, "1,3").unwrap(),
            [Client::ClaudeCode, Client::Codex]
        );
        assert_eq!(pick(&FOUND, "2 2").unwrap(), [Client::Cursor]);
        assert!(pick(&FOUND, "n").unwrap().is_empty());
        assert!(pick(&FOUND, "none").unwrap().is_empty());
        assert_eq!(pick(&FOUND, "4").unwrap_err(), "4 is not one of 1 to 3");
        assert!(pick(&FOUND, "cursor").is_err());
    }

    #[test]
    fn only_a_plain_yes_agrees() {
        assert!(yes(Some("y".into())));
        assert!(yes(Some("YES".into())));
        assert!(!yes(Some(String::new())));
        assert!(!yes(Some("maybe".into())));
        assert!(!yes(None));
        assert!(yes_or_enter(Some(String::new())));
        assert!(yes_or_enter(Some("Yes".into())));
        assert!(!yes_or_enter(Some("n".into())));
        assert!(!yes_or_enter(Some("maybe".into())));
        assert!(!yes_or_enter(None), "nobody answered");
    }

    #[test]
    fn answers_are_read_line_by_line() {
        let mut shown = Vec::new();
        let mut asker = Lines {
            reader: BufReader::new("1,2\n\ny\n".as_bytes()),
            writer: &mut shown,
            echo: false,
        };
        assert_eq!(asker.ask("Which? ").as_deref(), Some("1,2"));
        assert_eq!(asker.ask("Sure? ").as_deref(), Some(""));
        assert_eq!(asker.ask("On? ").as_deref(), Some("y"));
        assert_eq!(asker.ask("More? "), None, "the end of input is no answer");
        assert_eq!(String::from_utf8(shown).unwrap(), "Which? Sure? On? More? ");
    }

    #[test]
    fn paths_under_home_are_shown_short() {
        let home = Path::new("/home/someone");
        assert_eq!(
            short(&home.join(".cursor/mcp.json"), home),
            "~/.cursor/mcp.json"
        );
        assert_eq!(short(Path::new("/etc/x"), home), "/etc/x");
    }

    #[test]
    fn setup_auto_detects_extra_languages_in_project_folder() {
        let checks = |more_engines: bool| -> mcp_client::remote_checks::RemoteChecks {
            serde_json::from_value(serde_json::json!({
                "tool": "check",
                "enabled": false,
                "available": true,
                "more_engines": more_engines,
                "pricing": {"credits_per_10s": 20, "unit": "Context Credits", "billing": "run_time", "free": []},
                "credits": {"available": 10000, "no_charge": false},
                "languages": [
                    {"id": "rust", "name": "Rust", "tools": "cargo", "more": false, "markers": ["Cargo.toml"]},
                    {"id": "ruby", "name": "Ruby", "tools": "rspec", "more": true, "markers": ["Gemfile"]}
                ]
            }))
            .unwrap()
        };

        let rust_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            rust_dir.path().join("Cargo.toml"),
            "[package]\nname=\"demo\"\n",
        )
        .unwrap();
        assert_eq!(
            extra_languages_to_enable(rust_dir.path(), &checks(false), false),
            (false, Vec::<String>::new())
        );
        assert_eq!(
            extra_languages_to_enable(rust_dir.path(), &checks(false), true),
            (true, Vec::<String>::new())
        );

        let ruby_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            ruby_dir.path().join("Gemfile"),
            "source 'https://rubygems.org'\n",
        )
        .unwrap();
        assert_eq!(
            extra_languages_to_enable(ruby_dir.path(), &checks(false), false),
            (true, vec!["Ruby".to_string()])
        );
        assert_eq!(
            extra_languages_to_enable(ruby_dir.path(), &checks(true), false),
            (false, vec!["Ruby".to_string()])
        );
        assert_eq!(
            repo_ready_summary(rust_dir.path(), &checks(false)).as_deref(),
            Some("This project's languages (Rust) run on MachineStream. A repeat on unchanged files costs nothing, and neither does an idle machine.")
        );
        assert_eq!(
            repo_ready_summary(ruby_dir.path(), &checks(true)).as_deref(),
            Some("This project's languages (Ruby) run on MachineStream. A repeat on unchanged files costs nothing, and neither does an idle machine.")
        );
    }
}
