# MachineStream

Run your agent’s tests, builds, linters and type checks on a remote Linux machine. This plugin uses the standalone MachineStream MCP server. It includes eligible edits you haven’t committed and works without indexing your project.

Four agents ran **1,361 Pydantic tests each in 3.16 seconds total** across four warm checkouts. No result came from cache. [See the December 24, 2026 measurements](https://machinestream.io/docs#benchmarks).

Use your ContextStream account. Starter includes 10,000 credits a month. A 10-second remote check costs 20 credits. Cached results and local checks cost zero. [Estimate your usage](https://machinestream.io/pricing#estimator).

## Install on macOS or Linux

In Claude Code:

```text
/plugin install machinestream --marketplace contextstream/machinestream-mcp
```

The lines for Codex and Copilot CLI are in the [README of the project](https://github.com/contextstream/machinestream-mcp#as-a-plugin).

Then say to your agent: **"Set up MachineStream."** In Claude Code, `/machinestream:setup` does the same. It signs you in through the browser, shows the price and asks. Until you say yes, nothing is sent and nothing costs.

Ask the agent to pass the absolute path of its current Git worktree as `cwd`, run one test and report the checkout, location and exit code. [See what a remote result looks like](https://machinestream.io/try?utm_source=github&utm_medium=referral&utm_campaign=remote-checks&utm_content=docs#start).

## What your agent gets

- `check` and `check_parallel` run one command, or several at once, and say whether a failure is yours or was there before.
- `bisect` finds the commit that broke a test, without touching your checkout.
- `last_green` and `restore_last_green` compare with the last state that passed, and go back to it when you agree.
- `proof` says what passed on exactly a commit, for its pull request.
- `status`, `setup` and `run_output` for the rest.

Three skills go with them: `setup`, `verify-changes` and `what-broke-it`.

## What it runs, fetches and sends

- **It runs one program**, the MCP server `machinestream-mcp`, started by the script `start` in this folder. Its source is in [the same repository](https://github.com/contextstream/machinestream-mcp).
- **It fetches the program for your platform** from the GitHub release, once per version. It checks the program against `SHA256SUMS` in this plugin before saving it. Codex and Copilot CLI can keep the downloaded files in the plugin data directory after uninstall.
- **A check sends a snapshot of your checkout** to MachineStream, and the command. A snapshot can include files already committed to Git, including committed secrets. Review what leaves your machine before sending a private project. [What leaves your machine](https://github.com/contextstream/machinestream-mcp#what-leaves-your-machine) has all of it, and [SECURITY.md](https://github.com/contextstream/machinestream-mcp/blob/main/SECURITY.md) how it is guarded.
- **The plugin uses the MCP tools directly.** For automatic checks in Claude Code or to connect other clients, use the standalone installer.

You need git, macOS or Linux with glibc, and a ContextStream account. On Windows use the [installer](https://github.com/contextstream/machinestream-mcp#machinestream-mcp). If your client passes `MACHINESTREAM_MCP_BINARY` through to the starter, it runs that program without downloading anything. Codex may filter this variable and `HTTPS_PROXY`.

Docs: [machinestream.io/docs](https://machinestream.io/docs). Price: [machinestream.io/pricing](https://machinestream.io/pricing).
