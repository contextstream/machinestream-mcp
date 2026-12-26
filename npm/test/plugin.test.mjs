// The plugin for agents' clients: its manifests, and the script that gets the program and starts it.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, cp, mkdir, mkdtemp, readFile, readdir, stat, utimes, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const root = path.join(fileURLToPath(import.meta.url), "../../..");
const plugin = path.join(root, "plugins/machinestream");
const read = async (file) => JSON.parse(await readFile(path.join(root, file), "utf8"));
const versionOf = async () => (await readFile(path.join(plugin, "VERSION"), "utf8")).trim();
const OS = { linux: "linux", darwin: "macos" }[process.platform];
const NAME = `machinestream-mcp-${OS}-${process.arch}`;
const installed = (version) => `machinestream-mcp-plugin-${OS}-${process.arch}-${version}`;
const onUnix = { skip: OS ? false : "the starter is for macOS and Linux", timeout: 20_000 };

test("the manifests of all clients say the same", async () => {
  const version = await versionOf();
  const claude = await read("plugins/machinestream/.claude-plugin/plugin.json");
  const open = await read("plugins/machinestream/plugin.json");
  for (const field of ["name", "version", "description", "homepage", "repository", "license"]) {
    assert.equal(claude[field], open[field], field);
  }
  assert.equal(claude.version, version);
  for (const file of [".claude-plugin/marketplace.json", ".agents/plugins/marketplace.json"]) {
    const { name, plugins } = await read(file);
    assert.deepEqual([name, plugins.length, plugins[0].name], ["machinestream", 1, claude.name], file);
    const source = plugins[0].source.path ?? plugins[0].source;
    assert.equal(path.join(root, source), plugin, file);
  }
  const { mcpServers } = await read("plugins/machinestream/mcp.json");
  assert.equal(mcpServers.machinestream.command, "./start");
  assert.equal(claude.mcpServers.machinestream.command, "${CLAUDE_PLUGIN_ROOT}/start");
  assert.ok((await stat(path.join(plugin, "start"))).mode & 0o111, "the starter can be started");
});

test("the plugin names the checksum of every program, of a version that is out", async () => {
  const sums = (await readFile(path.join(plugin, "SHA256SUMS"), "utf8")).trim().split("\n");
  const names = sums.map((line) => /^[0-9a-f]{64} {2}(\S+)$/.exec(line)?.[1]);
  assert.deepEqual(names.sort(), [
    "machinestream-mcp-linux-arm64",
    "machinestream-mcp-linux-x64",
    "machinestream-mcp-macos-arm64",
    "machinestream-mcp-macos-x64",
    "machinestream-mcp-windows-x64.exe",
  ]);
  // It moves on after a release, never before: until then there is nothing to get.
  const parts = (version) => version.split(".").map(Number);
  const [own, all] = [parts(await versionOf()), parts((await read("package.json")).version)];
  const order = own.map((part, at) => part - all[at]).find((difference) => difference !== 0) ?? 0;
  assert.ok(order <= 0, `${own} is not after ${all}`);
});

test("the skills are named after their folders and say when to use them", async () => {
  for (const name of await readdir(path.join(plugin, "skills"))) {
    const text = await readFile(path.join(plugin, "skills", name, "SKILL.md"), "utf8");
    const [, front] = /^---\n([\s\S]*?)\n---\n/.exec(text);
    assert.match(front, new RegExp(`^name: ${name}$`, "m"));
    const [, description] = /^description: (.*)$/m.exec(front);
    assert.match(description, /Use it when/);
    assert.ok(description.length < 1024 && !description.includes(": "), description);
  }
});

/** A copy of the plugin whose program is `body`, with the release of it on this machine. */
async function desk(t, body, { version = "1.2.3", sum, slow = 0 } = {}) {
  const dir = await mkdtemp(path.join(tmpdir(), "machinestream plugin "));
  const copy = path.join(dir, "plugin");
  await cp(plugin, copy, { recursive: true });
  const put = async (body, version, sum) => {
    const digest = sum ?? createHash("sha256").update(body).digest("hex");
    await writeFile(path.join(copy, "SHA256SUMS"), `${digest}  ${NAME}\n`);
    await writeFile(path.join(copy, "VERSION"), `${version}\n`);
    release.body = body;
  };
  const release = { body, asked: [] };
  const server = createServer((request, response) => {
    release.asked.push(request.url);
    if (request.url !== `/${NAME}.gz`) return void response.writeHead(404).end();
    const bytes = gzipSync(release.body);
    setTimeout(() => response.end(bytes), release.slow ?? slow);
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const stop = () => new Promise((done) => server.close(done));
  t.after(() => server.closeAllConnections());
  t.after(stop);
  await put(body, version, sum);
  const data = path.join(dir, "data");
  const env = {
    PATH: process.env.PATH,
    HOME: dir,
    PLUGIN_DATA: data,
    MACHINESTREAM_RELEASE_BASE_URL: `http://127.0.0.1:${server.address().port}`,
  };
  const begin = (more = {}, detached = false) =>
    spawn(path.join(copy, "start"), ["one", "two words"], { env: { ...env, ...more }, cwd: copy, detached });
  const start = (more) =>
    new Promise((done, fail) => {
      const child = begin(more);
      const said = { out: "", err: "" };
      child.stdout.on("data", (text) => (said.out += text));
      child.stderr.on("data", (text) => (said.err += text));
      child.on("error", fail);
      child.on("close", (code) => done({ code, ...said }));
    });
  return { dir, copy, data, release, put, begin, start, stop };
}

const program = (says) =>
  `#!/bin/sh\necho "${says} $# $2"\necho "$MACHINESTREAM_PLUGIN_ROOT|$MACHINESTREAM_MCP_LAUNCHER"\n`;

test("the starter gets the program once and becomes it", onUnix, async (t) => {
  const here = await desk(t, program("first"));
  const first = await here.start();
  assert.equal(first.code, 0, first.err);
  // Nothing but the program speaks on stdout: that is where the protocol is.
  assert.equal(first.out, `first 2 two words\n${here.copy}|plugin\n`);
  assert.match(first.err, /getting version 1\.2\.3/);
  const again = await here.start();
  assert.deepEqual([again.out, again.err], [first.out, ""]);
  assert.equal(here.release.asked.length, 1);

  // A new version of the plugin brings its program. An older one does not take it back.
  await here.put(program("second"), "1.10.0");
  assert.match((await here.start()).out, /^second /);
  await here.put(program("first"), "1.9.9");
  assert.match((await here.start()).out, /^second /);
  assert.equal(here.release.asked.length, 2);
  assert.deepEqual((await readdir(here.data)).sort(), [installed("1.10.0"), installed("1.2.3")]);
});

test("a program with another checksum is not kept", onUnix, async (t) => {
  const here = await desk(t, program("bad"), { sum: "0".repeat(64) });
  const refused = await here.start();
  assert.deepEqual([refused.code, refused.out], [1, ""]);
  assert.match(refused.err, /does not have the checksum/);
  assert.deepEqual(await readdir(here.data), []);

  // One that is there already goes on, as it does when the new one cannot be fetched.
  await here.put(program("good"), "1.2.3");
  assert.match((await here.start()).out, /^good /);
  await here.put(program("bad"), "1.2.4", "0".repeat(64));
  const kept = await here.start();
  assert.match(kept.out, /^good /);
  assert.match(kept.err, /starting the one that is there/);
  await here.stop();
  assert.match((await here.start()).out, /^good /);
});

test("a download goes on when the client loses its patience", onUnix, async (t) => {
  const here = await desk(t, program("late"), { slow: 1500 });
  const child = here.begin({}, true);
  await new Promise((done) => setTimeout(done, 700));
  process.kill(-child.pid, "SIGKILL");
  // The fetch has its own session and survives the client process group.
  await new Promise((done) => child.on("exit", done));
  await assert.rejects(stat(path.join(here.data, installed("1.2.3"))));
  await new Promise((done) => setTimeout(done, 2000));
  assert.match((await here.start()).out, /^late /);
  assert.equal(here.release.asked.length, 1);
});

test("a program of your own is started and nothing is fetched", onUnix, async (t) => {
  const here = await desk(t, program("theirs"));
  const own = path.join(here.dir, "my own program");
  await writeFile(own, program("own"));
  await chmod(own, 0o755);
  const ran = await here.start({ MACHINESTREAM_MCP_BINARY: own });
  assert.match(ran.out, /^own /);
  assert.equal(here.release.asked.length, 0);
});

test("each client's own data folder is used", onUnix, async (t) => {
  const here = await desk(t, program("kept"));
  const claude = path.join(here.dir, "claude data");
  await mkdir(claude);
  await here.start({ CLAUDE_PLUGIN_DATA: claude, PLUGIN_DATA: "" });
  assert.deepEqual((await readdir(claude)).sort(), [installed("1.2.3")]);
  await here.start({ PLUGIN_DATA: "" });
  const without = path.join(here.dir, ".local/share/machinestream/plugin");
  assert.deepEqual((await readdir(without)).sort(), [installed("1.2.3")]);
});

test("a late old fetch cannot replace a newer program", onUnix, async (t) => {
  const here = await desk(t, program("old"), { slow: 1400 });
  const old = here.start();
  for (let n = 0; n < 100 && !here.release.asked.length; n++) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.equal(here.release.asked.length, 1);
  here.release.slow = 0;
  await here.put(program("new"), "1.3.0");
  assert.match((await here.start()).out, /^new /);
  assert.match((await old).out, /^new /);
  assert.match((await here.start()).out, /^new /);
  assert.equal(here.release.asked.length, 2);
});

test("another platform in the same home is left alone, and abandoned downloads expire", onUnix, async (t) => {
  const here = await desk(t, program("native"));
  await mkdir(here.data);
  const other = path.join(here.data, installed("9.0.0").replace(OS, OS === "linux" ? "macos" : "linux"));
  await writeFile(other, program("other"), { mode: 0o755 });
  const stale = path.join(here.data, ".new.machinestream-stale.gz");
  const current = path.join(here.data, ".new.machinestream-active");
  await writeFile(stale, "");
  await utimes(stale, 1, 1);
  await writeFile(current, "");
  assert.match((await here.start()).out, /^native /);
  assert.ok(await stat(other));
  assert.ok(await stat(current));
  await assert.rejects(stat(stale), { code: "ENOENT" });
});

test("on musl the starter explains why it cannot run", { skip: OS !== "linux" }, async (t) => {
  const here = await desk(t, program("native"));
  await writeFile(path.join(here.dir, "ldd"), "#!/bin/sh\necho 'musl libc' >&2\n", { mode: 0o755 });
  const ran = await here.start({ PATH: `${here.dir}:${process.env.PATH}` });
  assert.match(ran.err, /no Linux program for musl/);
  assert.equal(ran.code, 1);
  assert.equal(here.release.asked.length, 0);
});
