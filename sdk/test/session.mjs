import { test } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { spawn } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { createHealix } from "../dist/index.js";

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), "sdk-"));
  const shutdown = [];
  t.after(async () => {
    // Release the executable and database before removing the directory.
    for (const stop of shutdown.reverse()) await stop();
    rmSync(cwd, { recursive: true, force: true, maxRetries: 5 });
  });
  const home = join(cwd, "home");
  const executable = join(cwd, "도구 healix.exe");
  copyFileSync(process.env.HEALIX_BIN, executable);
  const script = join(cwd, "steps.json");
  mkdirSync(join(home, "config"), { recursive: true });
  writeFileSync(
    script,
    JSON.stringify([
      { when: "stream", text: "ready now", linger_ms: 120 },
      { when: "pause", until: "never", text: "unexpected" },
      { when: "recover", until: "resume", text: "continued" },
      {
        when: "change",
        step: 0,
        tool_calls: [{ name: "write", arguments: { path: "change.txt", content: "accepted" } }],
      },
      { when: "ask", step: 0, tool_calls: [{ name: "ask_user", arguments: { question: "Which color?" } }] },
      { when: "plan", step: 0, tool_calls: [{ name: "plan_propose", arguments: { plan: "Read one file" } }] },
      { when: "picture", text: "{{images}} pictures" },
      { text: "done" },
    ]),
  );
  const healix = {
    model: { provider: "mock", name: "mock" },
    providers: { mock: { kind: "mock", models: ["mock"], script } },
    agent: { auto_title: false },
    policy: { approval_timeout_secs: 10 },
  };
  writeFileSync(join(home, "config", "settings.json"), JSON.stringify({ healix }));
  return { executable, cwd, home, shutdown };
}

test("mock streams, prompts and decisions belong to one session", { timeout: 90000 }, async (t) => {
  const f = fixture(t);
  const client = await createHealix(f);
  f.shutdown.push(() => client.close());
  await assert.rejects(client.sessions.create({ cwd: f.cwd, permission: "autonomous" }), { code: "RPC" });
  const s = await client.sessions.create({ cwd: f.cwd, permission: "interactive", model: "mock/mock" });
  assert.ok((await client.sessions.list()).some((x) => x.id === s.id));
  const view = await client.sessions.resume(s.id, true);
  assert.equal(view.readOnly, true);
  await assert.rejects(view.run("change").next(), { code: "DENIED" });
  await client.sessions.resume(s.id);
  const history = await Array.fromAsync(s.run("stream"));
  assert.equal(
    history
      .filter((e) => e.type === "text")
      .map((e) => e.text)
      .join(""),
    "ready now",
  );
  const end = history.at(-1);
  assert.equal(end.type, "result");
  assert.equal((await s.result(end.task.id)).result, "ready now");
  const png =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIW2P4//8/AwAI/AL+KDv7FAAAAABJRU5ErkJggg==";
  const image = await Array.fromAsync(
    s.run("picture [Image #1]", { images: [{ name: "[Image #1]", data: png }] }),
  );
  assert.equal(image.at(-1).task.result, "1 pictures");
  for (const decision of ["ignore", "deny", "approve"]) {
    let asked = 0;
    for await (const e of s.run("change")) {
      if (e.type === "approval") {
        asked++;
        if (decision !== "ignore") await e[decision]();
      }
    }
    assert.equal(asked, 1);
    assert.equal(existsSync(join(f.cwd, "change.txt")), decision === "approve");
  }
  assert.equal(readFileSync(join(f.cwd, "change.txt"), "utf8"), "accepted");
  let saw = false;
  for await (const e of s.run("ask")) {
    if (e.type === "question") {
      await e.answer("green");
      saw = true;
    }
  }
  assert.ok(saw);
  const planner = await client.sessions.create({ cwd: f.cwd, planning: true });
  let planned = false;
  for await (const e of planner.run("plan")) {
    if (e.type === "plan") {
      await e.answer("no");
      planned = true;
    }
  }
  assert.ok(planned);
  const resumed = await client.sessions.resume(s.id);
  let stopped;
  for await (const e of resumed.run("pause")) {
    if (e.event?.kind === "task.started") await resumed.interrupt();
    if (e.type === "result") stopped = e.task;
  }
  assert.equal(stopped.state, "cancelled");
  await client.close();
  assert.throws(() => process.kill(client.hello.pid, 0));
});

test(
  "daemon mode never starts one, reconnects after seq and never resubmits",
  { timeout: 60000 },
  async (t) => {
    const f = { ...fixture(t), mode: "daemon" };
    await assert.rejects(createHealix(f), { code: "UNAVAILABLE" });
    const daemon = spawn(f.executable, ["--home", f.home, "daemon", "run"], { stdio: "ignore" });
    const exit = once(daemon, "close");
    f.shutdown.push(async () => {
      daemon.kill();
      await exit;
    });
    let client;
    for (let n = 0; n < 40 && !client; n++) {
      try {
        client = await createHealix(f);
      } catch {
        await sleep(125);
      }
    }
    assert.ok(client);
    f.shutdown.push(() => client.close());
    const s = await client.sessions.create({ cwd: f.cwd });
    let task,
      reconnected = false;
    const initial = client.hello.client_id;
    const seq = [];
    for await (const e of s.run("recover")) {
      if (e.type === "submitted") task = e.id;
      if (e.event) seq.push(e.event.seq);
      if (e.event?.kind === "task.started") {
        writeFileSync(join(f.cwd, "resume"), "");
        await client.reconnect();
        reconnected = true;
      }
      if (e.type === "result") assert.equal(e.task.result, "continued");
    }
    assert.ok(task && reconnected);
    assert.equal(client.hello.client_id, initial);
    assert.equal(seq.length, new Set(seq).size);
    const log = [];
    for await (const event of s.events(0)) {
      if (event.task === task) log.push(event.seq);
      if (event.task === task && event.kind === "task.completed") break;
    }
    assert.deepEqual(
      seq.filter((n) => log.includes(n)),
      log,
    );
    assert.equal((await s.tasks()).filter((x) => x.prompt === "recover").length, 1);
    await client.close();
  },
);

test("results span UTF-8 pages but lists stay short", async (t) => {
  const f = fixture(t);
  const text = JSON.stringify({ answer: "테스트".repeat(120000) });
  writeFileSync(join(f.cwd, "steps.json"), JSON.stringify([{ text }]));
  const client = await createHealix(f);
  f.shutdown.push(() => client.close());
  const s = await client.sessions.create({ cwd: f.cwd });
  const { task } = (await Array.fromAsync(s.run("report"))).at(-1);
  assert.equal(task.result.length, text.length);
  assert.equal(task.result, text);
  assert.equal(task.result_truncated, false);
  assert.equal((await s.result(task.id)).result, text);
  const [summary] = await s.tasks();
  assert.equal(summary.result_truncated, true);
  assert.ok(Buffer.byteLength(summary.result) < 4100);
});

test("reviewed changes, guarded session settings and per-run effort", { timeout: 90000 }, async (t) => {
  const f = fixture(t);
  const client = await createHealix(f);
  f.shutdown.push(() => client.close());
  const s = await client.sessions.create({ cwd: f.cwd, permission: "interactive", model: "mock/mock" });
  const initial = await s.get();
  assert.ok((await client.models.list()).includes("mock/mock"));
  assert.equal((await s.setEffort("high", initial)).effort, "high");
  await assert.rejects(s.setPermission("read_only", initial), { code: "RPC" });
  assert.equal((await s.setPermission("read_only", await s.get())).permission, "read_only");
  assert.equal((await s.setPermission("interactive", await s.get())).permission, "interactive");
  assert.equal((await s.setModel("mock/mock", await s.get())).model, "mock/mock");
  const child = await s.fork("review-fork");
  assert.notEqual(child.id, s.id);
  assert.equal(child.name, "review-fork");
  for await (const e of s.run("change", { effort: "low" })) {
    if (e.type === "approval") await e.approve();
  }
  assert.equal((await s.get()).effort, "high");
  const [file] = await s.fileChanges();
  assert.equal(file.relative, "change.txt");
  assert.equal(file.can_undo, true);
  await assert.rejects(s.undoFile(file), { code: "DENIED" });
  await assert.rejects(s.undoFile({ ...file }, { confirm: true }), { code: "DENIED" });
  assert.ok(existsSync(join(f.cwd, "change.txt")));
  await s.undoFile(file, { confirm: true });
  assert.ok(!existsSync(join(f.cwd, "change.txt")));
  await assert.rejects(s.undoFile(file, { confirm: true }), { code: "DENIED" });
  const view = await client.sessions.resume(s.id, true);
  await assert.rejects(view.setModel("mock/mock", await view.get()), { code: "DENIED" });
  await assert.rejects(view.compact(), { code: "DENIED" });
  await assert.rejects(view.fork(), { code: "DENIED" });
  await assert.rejects(view.undoFile(file, { confirm: true }), { code: "DENIED" });
});

test("the receipt for a rejected change has no private reply", async (t) => {
  const f = fixture(t);
  const client = await createHealix(f);
  f.shutdown.push(() => client.close());
  const error = await client.sessions.create({ cwd: f.cwd, permission: "autonomous" }).catch((e) => e);
  assert.equal(error.code, "RPC");
  assert.equal(typeof error.requestId, "string");
  assert.deepEqual(await client.requestStatus(error.requestId), { outcome: "failed" });
});
