import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdtempSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

test(
  "the explicit embedded bridge works without a daemon and exits on EOF",
  { timeout: 20000 },
  async (t) => {
    const home = mkdtempSync(join(tmpdir(), "healix sdk 한글 "));
    const child = spawn(process.env.HEALIX_BIN, ["--home", home, "bridge", "--stdio", "--embedded"]);
    const exit = once(child, "close");
    t.after(async () => {
      if (child.exitCode === null) child.kill();
      await exit;
      rmSync(home, { recursive: true, force: true });
    });
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    const first = await lines.next();
    assert.ok(first.value && JSON.parse(first.value).embedded === true);
    child.stdin.write(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "hello",
        params: { protocol: 1, protocol_min: 1, role: "operator", name: "sdk" },
      }) + "\n",
    );
    const hello = JSON.parse((await lines.next()).value).result;
    assert.equal(hello.protocol, 1);
    assert.equal(hello.role, "operator");
    child.stdin.end();
    assert.equal((await exit)[0], 0);
  },
);

test("a child marked as agent cannot run its own operator bridge", { timeout: 15000 }, async (t) => {
  const home = mkdtempSync(join(tmpdir(), "sdk-child-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const child = spawn(process.env.HEALIX_BIN, ["--home", home, "bridge", "--stdio", "--embedded"], {
    env: { ...process.env, HEALIX_AGENT_CHILD: "1" },
  });
  let output = "";
  child.stdout.on("data", (x) => {
    output += x;
  });
  child.stdin.end();
  assert.notEqual((await once(child, "close"))[0], 0);
  assert.equal(output, "");
});
