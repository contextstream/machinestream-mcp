# Releasing

Nothing here runs by itself.

1. Set the version with `node scripts/release/version.mjs X.Y.Z`, which writes it wherever it belongs, and add it to `CHANGELOG.md`. `npm test` checks that all of them agree.
2. Run the checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `npm test`, and the live test (see the README).
3. Build the five binaries and their checksums, on Linux x86_64, from a clean checkout of the commit to release:

   ```sh
   XWIN_ACCEPT_LICENSE=1 scripts/release/build.sh all
   ```

   It writes `dist/` with `machinestream-mcp-linux-x64`, `-linux-arm64`, `-macos-x64`, `-macos-arm64`, `-windows-x64.exe`, each one packed beside it (`.gz`), and `SHA256SUMS`, and checks each binary before it says OK. The head of the script says what it needs, how each binary is built and how it is checked.
4. Tag `vX.Y.Z`, push the tag, and publish the release with those files:

   ```sh
   gh release create vX.Y.Z dist/* --verify-tag --title vX.Y.Z --notes "See CHANGELOG.md for what changed."
   ```

   The install scripts download from `releases/latest/download/`, so a published release is what `curl -fsSL https://machinestream.io/install.sh | sh` installs from then on. Install it that way once and run `machinestream-mcp --version`. The site serves copies of `install.sh` and `install.ps1` from this repository: update them there when they change here.
5. Pack the Claude Desktop bundle with `scripts/release/bundle.sh` and add it to the release (`gh release upload vX.Y.Z dist/machinestream-mcp.mcpb`). Its launcher downloads the binary from the release, so do this after step 4. The script writes the bundle's checksum into `server.json`. Then let the plugin fetch the new version, with checksums of its own: `node scripts/release/version.mjs --plugin dist/SHA256SUMS`. When the new npm archive is available, update the pinned [Kiro installation link](../README.md#install) to that release and test tool discovery in a clean environment. Commit the updated files. This is what brings the version to people who have the plugin, so it comes after the release and never before: until then there is nothing to fetch.
6. Publish the entry in the MCP registry under `io.contextstream/machinestream-mcp`. It points to the verified bundle from step 5. Use the authorized domain signer for `contextstream.io` and the publisher’s [DNS login](https://modelcontextprotocol.io/registry/authentication). Supply signing material via the protected file input. Never put a key in an argument, log or shell history.

   ```sh
   mcp-publisher validate server.json
   mcp-publisher publish server.json
   mcp-publisher logout
   ```
7. When the npm package is wanted: `npm pack`, add the file to the release as well, and publish exactly that file. It takes a sign-in to npm that may publish for `@contextstream`, and no checkout:

   ```sh
   npm publish https://github.com/contextstream/machinestream-mcp/releases/download/vX.Y.Z/contextstream-machinestream-mcp-X.Y.Z.tgz
   ```

   Check it with `npx -y @contextstream/machinestream-mcp@X.Y.Z --version`. The launcher downloads from `releases/download/vX.Y.Z/`, so the release must be public first. Then the registry entry can name the package beside the bundle.

To move to a newer engine, change the tag of the four `mcp-*` git dependencies in `Cargo.toml`, run `cargo update -p mcp-client -p mcp-tools -p mcp-session -p mcp-types`, and repeat step 2.
