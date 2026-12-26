---
name: setup
description: Set up MachineStream. Signs the user in, shows the price, and turns remote checks on when they agree. Use it when the user asks to set up, sign in to or turn on MachineStream, or when one of its tools says that something is missing.
---

Set up MachineStream with the user, one step at a time. Nothing is turned on and nothing costs before they say yes.

1. Call the `setup` tool of the machinestream server.
2. If it returns a sign-in link and a code, give the user both. When they have approved it, call `setup` again: it goes on from there.
3. If remote checks are off, tell the user what the answer says: the price, their balance, and that each check sends a snapshot of the checkout. Ask whether to turn them on. Only after a yes, call `setup` with `enable_remote_checks: true`.
4. For automatic shell checks in Claude Code, point the user to the standalone installer at https://machinestream.io/docs. Do not register a program from the plugin directory as a hook.
5. When everything is ready, offer to run one of this project's checks with the `check` tool. Pass the absolute path of your current working folder as `cwd` and verify the checkout in the result.
