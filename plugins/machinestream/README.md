# MachineStream

Your agent's tests, type checks, linters and builds, run remotely on the exact state of your checkout: committed, uncommitted and untracked files. The same exit code and output your machine gives.

In Claude Code:

```text
/plugin install machinestream --marketplace contextstream/machinestream-mcp
```

The lines for Codex and Copilot CLI are in the [README of the project](https://github.com/contextstream/machinestream-mcp#as-a-plugin).

Then say to your agent: **"Set up MachineStream."** In Claude Code, `/machinestream:setup` does the same. It signs you in through the browser, shows the price and asks. Until you say yes, nothing is sent and nothing costs.

## What your agent gets

- `check` and `check_parallel` run one command, or several at once, and say whether a failure is yours or was there before.
- `bisect` finds the commit that broke a test, without touching your checkout.
- `last_green` and `restore_last_green` compare with the last state that passed, and go back to it when you agree.
- `proof` says what passed on exactly a commit, for its pull request.
- `status`, `setup` and `run_output` for the rest.

Three skills go with them: `setup`, `verify-changes` and `what-broke-it`.

## What it runs, fetches and sends

- **It runs one program**, the MCP server `machinestream-mcp`, started by the script `start` in this folder. Its source is in [the same repository](https://github.com/contextstream/machinestream-mcp).
- **It fetches that program once** for each version of the plugin (about 10 MB), from the repository's GitHub release. It is kept only when it has the checksum in `SHA256SUMS` beside this file. It lives in the data folder that your client gives the plugin, and goes when the plugin does.
- **A check sends a snapshot of your checkout** to MachineStream, and the command. Files that git ignores and files that look like credentials stay on your machine. [What leaves your machine](https://github.com/contextstream/machinestream-mcp#what-leaves-your-machine) has all of it, and [SECURITY.md](https://github.com/contextstream/machinestream-mcp/blob/main/SECURITY.md) how it is guarded.
- **It changes no settings by itself.** In Claude Code, `setup` offers to let the checks that Claude types go there by themselves. That adds three hooks and one permission to your Claude Code settings, after a yes of yours, and `routing off` takes them out again.

It needs git, macOS or Linux, and a ContextStream account, which is free to start. On Windows use the [installer](https://github.com/contextstream/machinestream-mcp#machinestream-mcp) instead. `MACHINESTREAM_MCP_BINARY` names a program of your own to start, and then nothing is fetched.

Docs: [machinestream.io/docs](https://machinestream.io/docs). Price: [machinestream.io/pricing](https://machinestream.io/pricing).
