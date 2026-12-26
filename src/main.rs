use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use machinestream_mcp::bisect;
use machinestream_mcp::cli;
use machinestream_mcp::config::{self, Settings};
use machinestream_mcp::engine::Engine;
use machinestream_mcp::green::Ask;
use machinestream_mcp::http::{self, HttpOptions};
use machinestream_mcp::install::Client;
use machinestream_mcp::push_checks;
use machinestream_mcp::ready;
use machinestream_mcp::routing;
use machinestream_mcp::server::{MachineStream, Roots};
use machinestream_mcp::setup_cli;
use machinestream_mcp::steady;
use rmcp::ServiceExt;

/// MCP server for MachineStream: remote builds, tests, lints and type checks for AI coding
/// agents. With no subcommand it speaks MCP on stdin and stdout.
#[derive(Parser)]
#[command(name = "machinestream-mcp", version, about, long_about = None)]
struct Cli {
    /// The folder checks are about (default: MACHINESTREAM_ROOT, else the current folder).
    #[arg(long, global = true, value_name = "DIR")]
    root: Vec<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Connect your MCP clients, sign in and get ready, in one go.
    Setup {
        /// Connect every client found without asking. Never turns on anything that costs.
        #[arg(long)]
        yes: bool,
        /// Connect exactly these clients (comma separated).
        #[arg(long, value_enum, value_delimiter = ',', value_name = "CLIENTS")]
        client: Vec<Client>,
        /// Turn remote checks on without asking (they are billed in Context Credits by run time).
        #[arg(long)]
        enable_remote_checks: bool,
        /// Turn extra languages on (Java/Kotlin, .NET, Ruby, PHP, C/C++, Bun, Deno, Dart, Elixir, Zig, Swift).
        #[arg(long)]
        more_engines: bool,
        /// Do not sign in.
        #[arg(long)]
        skip_login: bool,
        /// Print the sign-in link without opening a browser.
        #[arg(long)]
        no_browser: bool,
        /// Let Claude Code and Codex send the checks they type by themselves, without asking (see `routing`).
        #[arg(long)]
        route_checks: bool,
    },
    /// Sign in through the browser and save the login.
    Login {
        /// Print the link without opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget the saved login.
    Logout,
    /// Say whether remote checks are ready here and what they cost.
    Status {
        /// Print the structured form.
        #[arg(long)]
        json: bool,
    },
    /// Run a command remotely and end with its own exit status.
    ///
    /// A command the service does not run is run here, unless --no-local.
    Run {
        /// A folder inside the repository to run in.
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
        /// Stop the command after this many seconds on MachineStream. One that runs here has no limit.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=3600))]
        timeout_seconds: Option<u64>,
        /// Run on exactly the files of this commit, and leave the checkout as it is.
        ///
        /// An id, a branch or a tag. Such a command never runs here.
        #[arg(long, value_name = "COMMIT")]
        commit: Option<String>,
        /// A file or folder of the checkout that goes onto the commit as it is now: a new test, to
        /// see it fail without the fix. May be given more than once.
        #[arg(long, value_name = "PATH", requires = "commit")]
        with: Vec<String>,
        /// Run again even if the same command already ran on exactly these files.
        #[arg(long)]
        fresh: bool,
        /// Run it so many times on exactly the same files, and say how often it failed: for a test
        /// that may be flaky. It ends with 0 when all of them passed.
        #[arg(long, value_name = "TIMES", value_parser = clap::value_parser!(u64).range(2..=steady::MOST))]
        times: Option<u64>,
        /// Do not run the command here when it is not run remotely (exit 75 instead).
        #[arg(long)]
        no_local: bool,
        /// The command, after `--`.
        #[arg(last = true, required = true, value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// Run one check remotely, or not at all: nothing runs on this machine.
    ///
    /// Claude Code hands the checks it types to this command, and in Codex a hook runs them with
    /// it (see `routing`). It ends with the check's own exit status, or with 75 when the service
    /// did not run it.
    Check {
        /// Run again even if the same command already ran on exactly these files.
        #[arg(long)]
        fresh: bool,
        /// Run it so many times on exactly the same files, and say how often it failed.
        #[arg(long, value_name = "TIMES", conflicts_with = "taken", value_parser = clap::value_parser!(u64).range(2..=steady::MOST))]
        times: Option<u64>,
        /// Say nothing beside the output of a command that ran.
        #[arg(long)]
        quiet: bool,
        /// End with 0 when the service ran the command, and keep its own status under KEY.
        #[arg(long, value_name = "KEY", hide = true)]
        taken: Option<String>,
        /// Keep the output under KEY as well, instead of printing it.
        #[arg(long, hide = true, requires = "taken")]
        hold: bool,
        /// It runs before its line does: keep what is said of it as well, and end with the input.
        #[arg(long, hide = true, requires = "taken")]
        ahead: bool,
        /// End with the status that is kept under KEY.
        #[arg(long, value_name = "KEY", hide = true, conflicts_with = "taken")]
        status: Option<String>,
        /// The command.
        #[arg(
            required_unless_present = "status",
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "COMMAND"
        )]
        command: Vec<String>,
    },
    /// Let Claude Code and Codex send the checks they type to MachineStream by themselves, or stop it.
    Routing {
        #[command(subcommand)]
        action: Option<Routing>,
    },
    /// Have every push to GitHub checked: write .machinestream.yml from the checks that pass here.
    PushChecks {
        /// Write the file without asking.
        #[arg(long)]
        write: bool,
    },
    /// Answer an editor's hook, or read the list of commands for it.
    #[command(hide = true)]
    Hook {
        #[arg(value_enum)]
        call: HookCall,
    },
    /// Show the last state that passed its checks and what changed since, or go back to it.
    ///
    /// The files of each passing check are kept on this machine, uncommitted work included.
    LastGreen {
        #[command(subcommand)]
        action: Option<LastGreen>,
        /// Print the structured form.
        #[arg(long, global = true)]
        json: bool,
    },
    /// Say which checks passed on exactly the files of a commit, with Markdown for a pull request.
    ///
    /// Ends with 0 when some passed and none failed, with 1 when not, and with 2 when nobody can say.
    Proof {
        /// The commit, when it is not the one that is checked out.
        #[arg(value_name = "COMMIT")]
        commit: Option<String>,
        /// Print the Markdown alone. When there is nothing to show, the reason goes to stderr.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Print the structured form.
        #[arg(long)]
        json: bool,
        /// First run on exactly the commit what passed here in the last day, where that is not
        /// known. The checkout is not touched.
        #[arg(long)]
        run: bool,
    },
    /// Find the commit that broke a check, without touching the checkout.
    ///
    /// The command runs remotely on one commit after another, each with exactly its files. Ends
    /// with 0 when a commit was found, with 1 when none was (it passes, it never passed, or it
    /// comes out in two ways on the same files), and with 2 when it could not be looked for.
    Bisect {
        /// A commit it passed on. Without one, it is looked for.
        #[arg(long, value_name = "COMMIT")]
        good: Option<String>,
        /// A commit it fails on, when that is not the one that is checked out.
        #[arg(long, value_name = "COMMIT")]
        bad: Option<String>,
        /// A file or folder of the checkout that goes onto each commit as it is now. Tests that
        /// are not committed go by themselves when the check does not fail without them. May be
        /// given more than once.
        #[arg(long, value_name = "PATH")]
        with: Vec<String>,
        /// A folder inside the repository to run in.
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
        /// Stop the command after this many seconds on each commit. That counts as a failure when
        /// it is stopped on the bad commit too, and elsewhere as a commit that cannot be checked.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=3600))]
        timeout_seconds: Option<u64>,
        /// Print the structured form.
        #[arg(long)]
        json: bool,
        /// The command that fails.
        #[arg(
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "COMMAND"
        )]
        command: Vec<String>,
    },
    /// Check git, credentials, the service and the catalog.
    Doctor {
        /// Show what a snapshot of this checkout would send, without sending it.
        #[arg(long)]
        explain_upload: bool,
    },
    /// Write (or print) the MCP configuration for a client.
    Install {
        #[arg(value_enum)]
        client: Client,
        /// Only print the configuration.
        #[arg(long)]
        print: bool,
        /// Use the client's user-wide file where it also has a project one.
        #[arg(long)]
        global: bool,
        /// Start the server through `npx -y @contextstream/machinestream-mcp` instead of this binary's path.
        #[arg(long, hide = true)]
        npx: bool,
    },
    /// Serve MCP over Streamable HTTP.
    Serve {
        /// The address to listen on, for example 127.0.0.1:8808.
        #[arg(long, value_name = "ADDR")]
        http: SocketAddr,
        /// A Host name clients use to reach this server (repeatable). Loopback names are always accepted.
        #[arg(long, value_name = "HOST")]
        allowed_host: Vec<String>,
        /// Accept any Host header (when a proxy in front already checks it).
        #[arg(long)]
        any_host: bool,
    },
}

#[derive(Subcommand)]
enum Routing {
    /// Turn it on in the user settings of Claude Code and Codex, or of the one you name.
    On {
        #[arg(value_enum)]
        client: Option<routing::cli::Typing>,
    },
    /// Turn it off, and take everything it added out of the settings.
    Off {
        #[arg(value_enum)]
        client: Option<routing::cli::Typing>,
    },
    /// Say what would become of a command typed in this folder, and why.
    Why {
        #[arg(
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "COMMAND"
        )]
        command: Vec<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum HookCall {
    ClaudeCode,
    Codex,
    Refresh,
    Ready,
}

/// Which kept state is meant: without either, the last one that passed.
#[derive(clap::Args)]
struct Which {
    /// The state with this id, or the start of it.
    #[arg(value_name = "STATE", conflicts_with = "command")]
    state: Option<String>,
    /// The last state this command passed on, written exactly as it was run.
    #[arg(long, value_name = "COMMAND")]
    command: Option<String>,
}

impl From<Which> for Ask {
    fn from(which: Which) -> Self {
        Self {
            state: which.state,
            command: which.command,
        }
    }
}

#[derive(Subcommand)]
enum LastGreen {
    /// Show what changed since then, as a patch.
    Diff {
        #[command(flatten)]
        which: Which,
    },
    /// Put the files back. What is there now is kept first, and `undo` brings it back.
    Restore {
        #[command(flatten)]
        which: Which,
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Bring back the files the last restore replaced.
    Undo {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// List every state that is kept for this checkout.
    List,
}

/// A hook call longer than this is cut, and so not understood. It holds a command's output.
const MAX_HOOK_CALL: u64 = 32 * 1024 * 1024;

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let debug = config::debug_logging();
    let filter = EnvFilter::new(if debug {
        "machinestream_mcp=debug,rmcp=info,warn"
    } else {
        "machinestream_mcp=warn,error"
    });
    // Logs go to stderr only: in stdio mode stdout carries the protocol.
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    if debug {
        builder.json().init();
    } else {
        builder.with_target(false).without_time().init();
    }
}

/// Whether `folder` is that of the plugin that started this program, and not a project.
fn is_the_plugins(folder: &Path) -> bool {
    let plugin = std::env::var_os(config::ENV_PLUGIN_ROOT).map(PathBuf::from);
    let plugin = plugin.and_then(|plugin| plugin.canonicalize().ok());
    let folder = folder.canonicalize().ok();
    plugin
        .zip(folder)
        .is_some_and(|(plugin, folder)| folder.starts_with(plugin))
}

/// The folder that somebody named for this process.
fn named_folder(roots: &[PathBuf]) -> Option<PathBuf> {
    let named = || std::env::var_os("MACHINESTREAM_ROOT").filter(|folder| !folder.is_empty());
    roots
        .first()
        .cloned()
        .or_else(|| named().map(PathBuf::from))
}

fn working_folder(roots: &[PathBuf]) -> PathBuf {
    named_folder(roots)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// A shell command line from words, quoting the ones that need it.
fn join_command(words: &[String]) -> String {
    if words.len() == 1 {
        return words[0].clone();
    }
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Answer one hook call from standard input. It comes before every shell command, so nothing
/// is set up for it that it does not need, and whatever goes wrong in it is no reason to say
/// a word: the command then runs as it was typed.
fn answer_hook(answer: fn(&str) -> Option<String>) {
    let mut call = String::new();
    let read = std::io::stdin()
        .take(MAX_HOOK_CALL)
        .read_to_string(&mut call);
    if read.is_err() {
        return;
    }
    if !config::debug_logging() {
        std::panic::set_hook(Box::new(|_| {}));
    }
    if let Ok(Some(answer)) = std::panic::catch_unwind(|| answer(&call)) {
        println!("{answer}");
    }
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(Command::Hook {
        call: call @ (HookCall::ClaudeCode | HookCall::Codex),
    }) = &cli.command
    {
        if config::debug_logging() {
            init_logging();
        }
        answer_hook(match call {
            HookCall::Codex => routing::codex::answer,
            _ => routing::claude::answer,
        });
        return Ok(());
    }
    // Before any thread starts: the engine reads its API address from the environment.
    config::export_for_engine();
    init_logging();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let root = working_folder(&cli.root);
    let code = runtime.block_on(async move {
        Ok::<i32, anyhow::Error>(match cli.command {
            None => {
                serve_stdio(match named_folder(&cli.root) {
                    Some(folder) => Roots::Named(folder),
                    None => Roots::Started(Some(root).filter(|root| !is_the_plugins(root))),
                })
                .await?;
                0
            }
            Some(Command::Setup {
                yes,
                client,
                enable_remote_checks,
                more_engines,
                skip_login,
                no_browser,
                route_checks,
            }) => {
                setup_cli::run(
                    &root,
                    setup_cli::SetupArgs {
                        yes,
                        clients: client,
                        enable_remote_checks,
                        enable_more_engines: more_engines,
                        skip_login,
                        no_browser,
                        route_checks,
                    },
                )
                .await
            }
            Some(Command::Login { no_browser }) => cli::login(no_browser).await,
            Some(Command::Logout) => cli::logout(),
            Some(Command::Status { json }) => cli::status(&root, json).await,
            Some(Command::Run {
                cwd,
                commit,
                with,
                timeout_seconds,
                fresh,
                times,
                no_local,
                command,
            }) => {
                cli::run(
                    &root,
                    cli::RunArgs {
                        command: join_command(&command),
                        cwd,
                        commit,
                        with,
                        timeout_seconds,
                        fresh,
                        times,
                        no_local,
                    },
                )
                .await
            }
            Some(Command::Check {
                status: Some(key),
                command,
                ..
            }) => routing::cli::status(&key, &join_command(&command)),
            Some(Command::Check {
                fresh,
                times,
                quiet,
                taken,
                hold,
                ahead,
                command,
                ..
            }) => {
                if cli.root.is_empty() {
                    let command = join_command(&command);
                    routing::cli::check(routing::cli::CheckArgs {
                        command,
                        fresh,
                        times,
                        quiet,
                        taken,
                        hold,
                        ahead,
                    })
                    .await
                } else {
                    eprintln!(
                        "check is about the folder it is run in: --root does not go with it."
                    );
                    2
                }
            }
            Some(Command::Routing { action }) => {
                let action = match action {
                    None => routing::cli::Action::Show,
                    Some(Routing::On { client }) => routing::cli::Action::On(client),
                    Some(Routing::Off { client }) => routing::cli::Action::Off(client),
                    Some(Routing::Why { command }) => {
                        routing::cli::Action::Why(join_command(&command))
                    }
                };
                routing::cli::routing(&root, action).await
            }
            Some(Command::PushChecks { write }) => push_checks::run(&root, write).await,
            Some(Command::Hook {
                call: HookCall::Ready,
            }) => {
                if let Some(engine) = Engine::connect(&Settings::resolve(), &root).await {
                    ready::prepare(&engine).await;
                }
                0
            }
            Some(Command::Hook { .. }) => {
                routing::cli::refresh_hints().await;
                0
            }
            Some(Command::LastGreen { action, json }) => {
                let action = match action {
                    None => cli::GreenAction::Show,
                    Some(LastGreen::Diff { which }) => cli::GreenAction::Diff(which.into()),
                    Some(LastGreen::Restore { which, yes }) => cli::GreenAction::Restore {
                        ask: which.into(),
                        yes,
                    },
                    Some(LastGreen::Undo { yes }) => cli::GreenAction::Undo { yes },
                    Some(LastGreen::List) => cli::GreenAction::List,
                };
                cli::last_green(&root, action, json).await
            }
            Some(Command::Bisect {
                good,
                bad,
                with,
                cwd,
                timeout_seconds,
                json,
                command,
            }) => {
                let ask = bisect::Ask {
                    command: join_command(&command),
                    cwd,
                    good,
                    bad,
                    with,
                    timeout_seconds,
                };
                cli::bisect(&root, ask, json).await
            }
            Some(Command::Proof {
                commit,
                markdown,
                json,
                run,
            }) => {
                let form = match (markdown, json) {
                    (true, _) => cli::ProofForm::Markdown,
                    (_, true) => cli::ProofForm::Json,
                    _ => cli::ProofForm::Text,
                };
                cli::proof(&root, commit.as_deref(), form, run).await
            }
            Some(Command::Doctor { explain_upload }) => cli::doctor(&root, explain_upload).await,
            Some(Command::Install {
                client,
                print,
                global,
                npx,
            }) => cli::install(&root, client, print, global, npx),
            Some(Command::Serve {
                http,
                allowed_host,
                any_host,
            }) => {
                let roots = if cli.root.is_empty() {
                    vec![root]
                } else {
                    cli.root.clone()
                };
                http::serve(HttpOptions {
                    addr: http,
                    roots,
                    allowed_hosts: allowed_host,
                    any_host,
                })
                .await?;
                0
            }
        })
    })?;
    // The runtime is dropped without waiting for background work (a catalog read).
    std::process::exit(code);
}

async fn serve_stdio(roots: Roots) -> anyhow::Result<()> {
    let server = MachineStream::new(roots);
    server.prefetch().await;
    // It has its client's name now.
    let running = server.clone().serve(rmcp::transport::stdio()).await?;
    let client = running
        .peer()
        .peer_info()
        .map(|info| info.client_info.name.clone());
    server.get_ready(client.as_deref());
    running.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_given_as_words_is_joined_for_a_shell() {
        let words = |list: &[&str]| list.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(
            join_command(&words(&["cargo test -p api"])),
            "cargo test -p api"
        );
        assert_eq!(
            join_command(&words(&["cargo", "test", "-p", "api"])),
            "cargo test -p api"
        );
        assert_eq!(
            join_command(&words(&["pytest", "-k", "a b"])),
            "pytest -k 'a b'"
        );
        assert_eq!(join_command(&words(&["echo", "it's"])), "echo 'it'\\''s'");
    }

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
