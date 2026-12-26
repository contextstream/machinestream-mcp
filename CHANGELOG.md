# Changelog

## Unreleased

- **Codex sends its checks by itself, on macOS and Linux.** It goes on typing `npm test`. Its sandbox has no network, so a hook runs the check on MachineStream before the line does, and the line then shows the output and ends with the exit status. Setup offers it, and Codex asks you once whether to trust the hook. With MachineStream installed: `machinestream-mcp routing on`. What a line does stays the same, and what MachineStream does not run stays on it as typed. It takes Codex 0.131 or newer. `routing on|off codex` and `routing on|off claude-code` are about one of them alone.
- `cd link && cd .. && npm test`: a check is now looked up in the folder that the shell goes to, also behind a link.

## 0.7.0

- **A check is about the checkout your agent works in.** The tools went on in the folder that the session had started in. After Claude Code had moved into a worktree (`EnterWorktree`) or to another folder (`/cd`), or when an agent had a worktree of its own, `check` could say "passed" for files that nobody had changed. Now each call names its folder, the absolute path as `cwd`, which any agent knows of itself. In doubt nothing runs, and the answer asks for it: always in Claude Code, and elsewhere when the repository has more than one checkout. A folder that is not there, or is of another project, is refused and never replaced. Each of these results names its checkout. The checks that Claude Code types were right before, because they run where they are typed.
- **Your agent reads what a tool says.** Claude Code, Codex and VS Code show their model only the JSON of a result where it has some. So the output of a failing check, what changed since it last passed and what to do next did not get there, and it took another call to read them. Results are text alone now. `MACHINESTREAM_STRUCTURED=on` brings the JSON back for programs.
- **It installs from inside your agent.** In Claude Code that takes one line: `/plugin install machinestream --marketplace contextstream/machinestream-mcp`. This repository is a marketplace for the plugins of Claude Code, Codex and Copilot CLI now, and an extension of Gemini CLI. The plugin brings the server and three skills: `setup`, `verify-changes` and `what-broke-it`. The README has the line for each client.
- The download is less than half as large, about 10 MB. The programs of a release also come packed, and the install scripts, the npm launcher and the plugin take those.
- A new worktree or clone is not offered the states that passed in an earlier one in the same place. They were told as changes since, and `restore_last_green` would have put files there that had been thrown away.
- `run_output` without a run reads the newest one of this session or its checkout, and says which that is. It took the newest of the whole machine, which could be another project's.
- `check_parallel` takes the files of `with` from the folder that the call names, as `check` does. And both take them by their absolute path too.
- A check says more of your machine in a checkout with files of a version manager, and still starts nothing of it. No tool is asked for its version in the checkout any more. It is asked in a folder of its own that holds the plain versions the checkout names, so a check runs with the Node or the Python you use there. Before, such a tool was not asked at all.
- A file whose ends of lines git changes when you commit it goes along as git would commit it. So a check that passed before the commit counts for the commit, and `proof` finds it.
- A failure that comes from the cache says how to run the check once more on the same files, for one that does not always come out so: `fresh: true`, or `machinestream-mcp check --fresh 'npm test'`.
- Where a message names a command for you to type, it works where you are: with the path of the program when its name is not on your `PATH`, also right after an upgrade.
- `setup` leaves Claude Code alone when its plugin brings the server already, and `status` says so when Claude Code starts it twice.
- `machinestream-mcp run --timeout-seconds` says so when the command runs on your machine, where that limit does not count. And the saved result of a check that passed no longer says how to find out since when it fails.
- The code shared with the ContextStream MCP server is now that of its 1.0.216.

## 0.6.0

- **A check runs on any commit, beside your work:** a branch, a tag or a pull request that was fetched, with nothing checked out. The tools `check` and `check_parallel` take `commit`, and so does `machinestream-mcp run --commit REF -- npm test`. Such a command never runs on your machine.
- **`with` puts files of the checkout onto that commit.** So you see whether a new test catches the bug: on the last commit, without your fix, it has to fail.
- **`bisect` finds the commit that broke a check,** as a tool for your agent and as `machinestream-mcp bisect npm test`, while the checkout stays as it is. It needs no good commit. It goes by how the check fails: a commit from before the test or the code it is about is not blamed, nor one that failed for another reason. It runs once more on both sides of the place it found, and names the commits that it could not check when one of them may be the one. And a new test that is in no commit goes onto each of them, so it finds an old bug too.
- A check that fails with changes in the checkout says how it came out on the last commit, when that is known: whether it failed there too, or in another way, or had nothing to check yet. Else it says how to find out without a stash.
- A prompt, `what-broke-it`, has your agent find out whether an uncommitted change or a commit broke a check, which one, and why. And a check that fails in a checkout with nothing uncommitted says that `bisect` can find the commit.
- A check that its time limit stopped says so, also as `timed_out` in the structured result, and not that it failed.
- `machinestream-mcp proof --run` first runs what passed in your checkout in the last day on exactly the commit, when you have other changes there.

## 0.5.1

- A check asks no tool for its version where a file of the checkout could start something by that. The files of more version managers are known now: the variables and options that `rbenv`, `pyenv`, `nodenv`, `jenv` and their sisters give to a program, the hooks of Volta, and those of RVM, Rye, aqua and vfox. Update if you use one of them. On a machine without one, nothing could be started.

## 0.5.0

- **`proof` says which checks passed on exactly the files of a commit,** as a tool for your agent and as `machinestream-mcp proof`, with a few lines of Markdown for the pull request. A check that passed before you committed counts, when the commit holds the same files. When it does not, the answer names what is different, such as a new file that was never added. What failed is told as well, and what a command says of your machine or your accounts is left out of the Markdown. It runs nothing and is free.
- A repository that names its files by SHA-256 is not checked any more. The snapshot of one came out empty, so a check ran there on no files, and could pass. Now it stays on your machine, and `status` says why.
- Setup connects Claude Code and Codex where they keep their files, also when `CLAUDE_CONFIG_DIR` or `CODEX_HOME` names another folder, or Claude Code still has its older file. Before, it wrote to the usual place, which they do not read then. A folder that is not a whole path is passed over, and setup says so.
- The code shared with the ContextStream MCP server is now that of its 1.0.213. A check gets your session's limit on open files. One that is stopped ends at once on MachineStream. A new worktree knows how long the checks of its repository take. And going back to the last state that passed also works where a file has become a folder that is staged.
- `push-checks` leaves out a command with a folder of your machine, a host or an account in it wherever that stands (`-C/home/me/app`, `--host db.example`), and no longer one with a switch or a pattern that only begins with a slash (`/p:CollectCoverage=true`, `/node_modules/`).
- A check whose output goes into a folder that is not there (`npm test > logs/test.log 2>&1; echo ${PIPESTATUS[0]}`) stays on the line as typed. In bash the 0 of the command before was shown for it.

## 0.4.0

- The first check of a session does not wait for the machine any more. When a client starts a session, or Claude Code types a command after a break, the machine wakes, takes the project over and installs its packages in the background. Only in checkouts whose checks ran remotely in the last week and may still do so, once at most between two checks, and for nothing. `MACHINESTREAM_PREPARE=off` never does it.
- Setup offers to run a first check of the project it was started in: its own type check, lint or tests. You see how it does on MachineStream before any agent does, and that the same check again comes from the cache.
- `machinestream-mcp push-checks` writes `.machinestream.yml` from the checks that pass in your checkout, so that [every push to GitHub](https://machinestream.io/docs/push-checks) runs them too. It asks first, and never changes a file that is there.
- `status` says what MachineStream did for you in the last seven days: how many commands ran there and for how long, and how many were answered from an earlier result instead. At a terminal its next step is a command to type, with a check of your own project in it.
- In a repository of many packages, the script of the package that a command names is read (`npm run lint -w web`, `pnpm --filter web lint`, `yarn workspace web lint`), and of all of them where all are meant. Before, a `lint` there that fixes files was sent once, for nothing.
- `export CI=true && npm test` goes, and so does a check behind the lines that load nvm: a check that is sent has such variables from your shell.
- Checks that an agent sends through the `check` and `check_parallel` tools are remembered with their times too, as typed ones are.

## 0.3.0

- Claude Code can send the checks it types to MachineStream by itself, on macOS and Linux. Setup asks for it, and `machinestream-mcp routing on` turns it on. Then `npm test` in Claude Code's shell runs remotely, with its pipes, its exit status and the rest of its line as they were, and without a permission question, because nothing of it can run on your machine. What changes files, watches them or needs your machine stays there, and so does a check that is quicker there. In a session that skips permission prompts, a check that MachineStream does not run runs on your machine at once. Pipes and files get the check's output and nothing else, and the agent sees how the check ended all the same.
- `machinestream-mcp routing why '<command>'` says where a command would run, and why. `MACHINESTREAM=off` in front of a command keeps it on your machine.
- `machinestream-mcp check '<command>'` runs a command remotely or not at all.
- A check answered from the cache comes back in about 0.7 seconds instead of 1.2: a check like one of the last minutes goes straight to the service.
- `machinestream-mcp run` and `check` stop the remote run when they are asked to end, also by a time limit or a terminal that closes, and not only by Ctrl-C. Under `nohup` they go on.
- A command with what looks like a secret on it (`STRIPE_SECRET_KEY=sk_live_... npm test`) is not sent, whoever asks for it. It is one for your machine.
- A check starts no program of the checkout any more. It asked a few tools for their version in the checkout, and a version manager then starts what a file there names, such as the Rust toolchain at a `path` in `rust-toolchain.toml`. Now a tool is only asked where those files hold plain versions.
- A TypeScript check whose config includes generated files that git ignores (`.next/types`, for example) takes them with it, so its answer is the one your machine gives.
- `status` and `doctor` say when a newer version is out. They ask GitHub at most once a day, and `MACHINESTREAM_UPDATE_CHECK=off` never asks.
- Last green sees that `npm test` and `npm test 2>&1 | tail -20` are the same check.
- A run whose output was shown and whose result does not count says so.

## 0.2.0

- When a command fails that passed before, the result says when it last passed and names the files changed since.
- Two new tools go back to the last state that passed. `last_green` shows that state and what is different now. `restore_last_green` puts its files back, uncommitted work included, after keeping the ones that are there, and `undo` brings those back. On the command line it is `machinestream-mcp last-green`, with `diff`, `restore`, `undo` and `list`.
- For this, the changed and new files of each passing remote check are kept in `~/.cache/machinestream/green`, readable by you only. They are never sent. `MACHINESTREAM_LAST_GREEN=off` switches it off.

## 0.1.2

This release contains security fixes. We recommend that everyone updates.

- Git is asked only about a real checkout, never about a folder inside it that merely looks like a repository.
- Tool versions for a warm-up are asked in your home folder and not in the repository.
- What the service says for you during a run, such as a missing library on its machine, is shown as a notice.
- The code shared with the ContextStream MCP server is now that of its 1.0.203, and `serde_json` is 1.0.157.

## 0.1.1

- When a connection breaks during a remote check, the client can rejoin the same run and resume after the last output it received.
- Setup now detects projects that need extra languages, supports `--more-engines`, and reports whether the current repository is ready for remote checks.

## 0.1.0

The first version.

- MCP tools: `check`, `check_parallel`, `status`, `setup` and `run_output`, each with a title, annotations, and structured content with an output schema where the result has a fixed shape.
- Progress notifications that carry the newest output lines, and cancellation.
- Tools the account's catalog defines are listed as the service describes them, read in the background and cached; changes are announced.
- Saved runs as MCP resources (`machinestream://runs/<id>`) and a `verify-changes` prompt.
- A billing estimate on every check result, and an optional usage log for per-use billing.
- An opt-in local fallback (`MACHINESTREAM_LOCAL_FALLBACK=1`).
- Install scripts for macOS, Linux and Windows (`install.sh`, `install.ps1`) that check the download against the release's checksums.
- `machinestream-mcp setup`: connects the MCP clients on the machine, signs in, shows the price and the balance, and turns remote checks on only after a yes.
- A command line: `login`, `logout`, `status`, `run`, `doctor` (with `--explain-upload`), `install` for seven clients, and `serve --http`.
- Streamable HTTP transport with a key per request, a folder allowlist and a health answer.
- An npm launcher that downloads the platform binary and checks it against the release's checksums.
- Manifests for the MCP registry, Claude Desktop bundles, Smithery, Glama and Docker.
