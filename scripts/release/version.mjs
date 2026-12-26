#!/usr/bin/env node
// Set the version everywhere it is written, or what can be known only after the release: the
// bundle's checksum in the registry entry, and the version and checksums that the plugin fetches.
//
//   node scripts/release/version.mjs 1.2.3
//   node scripts/release/version.mjs --bundle dist/machinestream-mcp.mcpb
//   node scripts/release/version.mjs --plugin dist/SHA256SUMS
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(fileURLToPath(import.meta.url), "../../..");
const RELEASES = "https://github.com/contextstream/machinestream-mcp/releases/download";
const PLUGIN = "plugins/machinestream";

/** Replace the one place `pattern` finds in `file`, and stop when it is not exactly one. */
function put(file, pattern, text) {
  const path = join(root, file);
  const before = readFileSync(path, "utf8");
  const found = before.match(new RegExp(pattern.source, `${pattern.flags}g`)) ?? [];
  if (found.length !== 1) throw new Error(`${file}: ${pattern} is there ${found.length} times`);
  writeFileSync(path, before.replace(pattern, () => text));
}

function setVersion(version) {
  const own = 'name = "machinestream-mcp"\nversion = ';
  put("Cargo.toml", /name = "machinestream-mcp"\nversion = "[^"]+"/, `${own}"${version}"`);
  put("Cargo.lock", /name = "machinestream-mcp"\nversion = "[^"]+"/, `${own}"${version}"`);
  for (const file of ["package.json", "mcpb/manifest.json", "gemini-extension.json"]) {
    put(file, /^  "version": "[^"]+"/m, `  "version": "${version}"`);
  }
  put("server.json", /^  "version": "[^"]+"/m, `  "version": "${version}"`);
  put("server.json", /^      "version": "[^"]+"/m, `      "version": "${version}"`);
  put(
    "server.json",
    /"identifier": "[^"]+\.mcpb"/,
    `"identifier": "${RELEASES}/v${version}/machinestream-mcp.mcpb"`,
  );
}

/** Have the plugin fetch the programs of this version, whose checksums are in `sums`. */
function setPlugin(sums) {
  const { version } = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
  for (const file of [".claude-plugin/plugin.json", "plugin.json"]) {
    put(`${PLUGIN}/${file}`, /^  "version": "[^"]+"/m, `  "version": "${version}"`);
  }
  writeFileSync(join(root, PLUGIN, "VERSION"), `${version}\n`);
  writeFileSync(join(root, PLUGIN, "SHA256SUMS"), readFileSync(sums));
  return version;
}

const [first, file] = process.argv.slice(2);
if (first === "--bundle" && file) {
  const sum = createHash("sha256").update(readFileSync(file)).digest("hex");
  put("server.json", /"fileSha256": "[0-9a-f]{64}"/, `"fileSha256": "${sum}"`);
  console.log(`server.json: the bundle's sha256 is ${sum}`);
} else if (first === "--plugin" && file) {
  console.log(`The plugin fetches ${setPlugin(file)} from now on.`);
} else if (/^\d+\.\d+\.\d+$/.test(first ?? "")) {
  setVersion(first);
  console.log(`The version is ${first} everywhere. Next: CHANGELOG.md.`);
} else {
  console.error("usage: version.mjs X.Y.Z | version.mjs --bundle FILE | version.mjs --plugin SHA256SUMS");
  process.exit(2);
}
