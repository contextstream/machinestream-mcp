import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = join(fileURLToPath(import.meta.url), "../../..");
const read = (file) => readFileSync(join(root, file), "utf8");
const json = (file) => JSON.parse(read(file));

test("the version is the same wherever it is written", () => {
  const { version } = json("package.json");
  for (const file of ["Cargo.toml", "Cargo.lock"]) {
    const own = read(file).match(/name = "machinestream-mcp"\nversion = "([^"]+)"/);
    assert.equal(own?.[1], version, file);
  }
  assert.equal(json("mcpb/manifest.json").version, version);
  // Gemini CLI takes the newest release's source as its extension, launcher and all.
  assert.equal(json("gemini-extension.json").version, version);
  const server = json("server.json");
  assert.equal(server.version, version);
  assert.match(read("CHANGELOG.md"), new RegExp(`^## ${version.replaceAll(".", "\\.")}$`, "m"));
  for (const entry of server.packages) assert.equal(entry.version, version);
});

test("the registry entry names a bundle of this version and says what it holds", () => {
  const { version, mcpName } = json("package.json");
  const server = json("server.json");
  assert.equal(server.name, mcpName);
  const bundle = server.packages.find((entry) => entry.registryType === "mcpb");
  assert.ok(bundle.identifier.endsWith(`/releases/download/v${version}/machinestream-mcp.mcpb`));
  assert.match(bundle.fileSha256, /^[0-9a-f]{64}$/);
});

test("the bundle lists every tool of the server", () => {
  const listed = json("mcpb/manifest.json").tools.map((tool) => tool.name);
  const [, own] = read("src/catalog.rs").match(/BUILTIN: \[&str; \d+\] = \[([^\]]*)\]/);
  assert.deepEqual(listed, [...own.matchAll(/"([^"]+)"/g)].map(([, name]) => name));
});
