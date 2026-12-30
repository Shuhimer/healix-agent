// The event window is independent of the browser, connection and other panes.
import test from "node:test";
import assert from "node:assert/strict";
import { timeline } from "../web/feed.js";

const title = (k) => k === "failed" ? "실패" : k;
test("parallel tools, partial answers and resets stay in the receiving pane", () => {
  const a = timeline({ t: title, budget: () => 12000 });
  const b = timeline({ t: title, budget: () => 12000 });
  a.push("message.delta", { text: "draft" });
  b.push("message.delta", { text: "다른" });
  a.push("tool.started", { call_id: "tool", tool: "read" });
  a.push("tool.started", { call_id: "next", tool: "glob" });
  a.push("message.reset", {});
  a.push("tool.output", { call_id: "tool", chunk: "a" });
  a.push("tool.failed", { call_id: "next", preview: "denied" });
  a.push("tool.completed", { call_id: "tool", chunk: "b" });
  assert.deepEqual(a.records.map(r => [r.title, r.text, r.done, r.failed]), [
    ["read", "ab", true, false], ["glob", "denied", true, true],
  ]);
  a.reset();
  a.push("task.failed", {});
  assert.deepEqual(a.records, [{ kind: "failure", text: "실패" }]);
  b.push("message.assistant", { text: "다른 대화" });
  assert.deepEqual(b.records, [{ kind: "assistant", text: "다른 대화", changed: true }]);
});

test("eviction releases stream and tool rows even when tab count changes", () => {
  let count = 1;
  const removed = [];
  const a = timeline({ t: title, budget: () => 12000 / count, evict: row => removed.push(row) });
  a.push("message.delta", { text: "old" });
  a.push("tool.started", { call_id: "old", tool: "read" });
  for (let i = 0; i < 2000; i++) a.push("task.failed", { error: String(i) });
  count = 8;
  a.trim();
  assert.equal(removed.length, 602);
  assert.equal(a.records.length, 1400);
  a.push("message.delta", { text: "new" });
  a.push("tool.completed", { call_id: "old", preview: "result" });
  assert.deepEqual(a.records.slice(-2).map(r => r.text), ["new", "result"]);
  assert.equal(removed[0].text, "old");
  assert.equal(removed[1].text, "");
});

test("each pipe owns its progress line and the final snapshot replaces a partial prefix", () => {
  const a = timeline({ t: title, budget: () => 100 });
  const push = (kind, payload) => a.push(kind, { call_id: "p", ...payload });
  push("tool.started", { tool: "shell" });
  push("tool.output", { stderr: false, chunk: "0%\r25%\r" });
  push("tool.output", { stderr: true, chunk: "경고\r" });
  push("tool.output", { stderr: false, chunk: "50%\r" });
  push("tool.output", { stderr: true, chunk: "\n다음" });
  assert.equal(a.records[0].text, "50%\n경고\n다음");
  push("tool.output", { replace: true, chunk: "출력끝\n오류끝" });
  assert.equal(a.records[0].text, "출력끝\n오류끝");
  push("tool.failed", { program_output: true, preview: "[exit 7]\n출력끝\n오류끝" });
  assert.equal(a.records[0].text, "[exit 7]\n출력끝\n오류끝");
});
