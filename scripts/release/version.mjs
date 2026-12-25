#!/usr/bin/env node
// Set the version everywhere it is written, or the bundle's checksum in the registry entry.
//
//   node scripts/release/version.mjs 1.2.3
//   node scripts/release/version.mjs --bundle dist/machinestream-mcp.mcpb
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(fileURLToPath(import.meta.url), "../../..");
const RELEASES = "https://github.com/contextstream/machinestream-mcp/releases/download";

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
  for (const file of ["package.json", "mcpb/manifest.json"]) {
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

const [first, bundle] = process.argv.slice(2);
if (first === "--bundle" && bundle) {
  const sum = createHash("sha256").update(readFileSync(bundle)).digest("hex");
  put("server.json", /"fileSha256": "[0-9a-f]{64}"/, `"fileSha256": "${sum}"`);
  console.log(`server.json: the bundle's sha256 is ${sum}`);
} else if (/^\d+\.\d+\.\d+$/.test(first ?? "")) {
  setVersion(first);
  console.log(`The version is ${first} everywhere. Next: CHANGELOG.md.`);
} else {
  console.error("usage: version.mjs X.Y.Z | version.mjs --bundle FILE");
  process.exit(2);
}
