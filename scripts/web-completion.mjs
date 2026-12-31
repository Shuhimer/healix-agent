// Node 24+, no browser dependencies. Exercise each composer with a separate
// event target and a controllable link. web-browser.cjs covers native input.
import test from "node:test";
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { completion } from "../web/completion.js";

class Element extends EventTarget {
  children = [];
  value = "";
  selectionStart = 0;
  selectionEnd = 0;
  append(...children) {
    this.children.push(...children);
  }
  prepend(child) {
    this.children.unshift(child);
  }
  before(child) {
    this.panel = child;
  }
  replaceChildren(...children) {
    this.children = children;
  }
  querySelector() {
    return null;
  }
  setAttribute(name, value) {
    this[name] = value;
  }
  focus() {}
  scrollIntoView() {}
  setRangeText(value, start, end) {
    this.value = this.value.slice(0, start) + value + this.value.slice(end);
    this.selectionStart = this.selectionEnd = start + value.length;
  }
  find(cls) {
    if (this.className === cls) return this;
    return this.children.map((child) => child.find(cls)).find(Boolean);
  }
}
globalThis.document = { createElement: () => new Element() };

function pane(call, capabilities = ["commands", "files", "mcp", "undo"], catalog = {}) {
  const draft = new Element(),
    form = new Element(),
    actions = [];
  const ctx = {
    sid: "a",
    link: { call },
    online: true,
    canAct: true,
    hello: { role: "operator", hostname: "local", capabilities },
  };
  const api = completion({
    catalog: () => catalog,
    draft,
    form,
    context: () => ctx,
    t: (k) => k,
    action: async (...args) => {
      actions.push(args);
    },
  });
  draft.addEventListener("input", api.input);
  function type(value, pos = value.length) {
    draft.value = value;
    draft.selectionStart = draft.selectionEnd = pos;
    api.input();
  }
  return { ...api, type, ctx, draft, form, actions, find: (cls) => form.panel.find(cls) };
}

test("suggestions fill without sending, including during Korean input", async () => {
  const p = pane(() => assert.fail(), []);
  p.type("/s");
  assert.ok(p.find("cmd-option"));
  for (const event of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true }]) {
    p.key({ key: "Enter", ...event });
    assert.equal(p.draft.value, "/s");
  }
  p.draft.dispatchEvent(new Event("compositionstart"));
  p.draft.dispatchEvent(new Event("compositionend"));
  p.key({ key: "Enter" });
  assert.equal(p.draft.value, "/s");
  await sleep(100);
  p.type("/st");
  assert.equal(p.key({ key: "ArrowDown" }), true);
  assert.equal(p.key({ key: "Enter" }), true);
  assert.equal(p.draft.value, "/stop ");
  assert.deepEqual(p.actions, []);
  p.type("/");
  assert.equal(p.key({ key: "Escape" }), true);
  assert.equal(p.form.panel.hidden, true);
  assert.equal(await p.submit("ordinary"), false);
});

test("only the latest file query follows the one in flight", async () => {
  const requests = [];
  const p = pane((method, body) => {
    assert.equal(method, "file.find");
    return new Promise((resolve) => requests.push({ body, resolve }));
  });
  p.type("a@host");
  await sleep(180);
  assert.equal(requests.length, 0);
  p.type("(@한)");
  p.type("(@한)", 3);
  await sleep(180);
  assert.deepEqual(requests[0].body, { session: "a", query: "한" });
  p.type("한 @old");
  await sleep(180);
  p.type("한 @new 뒤", 6);
  await sleep(180);
  assert.equal(requests.length, 1);
  requests[0].resolve({ files: ["late"] });
  await sleep(0);
  assert.equal(p.find("cmd-option"), undefined);
  assert.equal(requests[1].body.query, "new");
  requests[1].resolve({ files: ['a"b', "bad\nname", "bad\u202e", "x @y", "../etc", "설계 문서/"] });
  await sleep(0);
  assert.equal(p.key({ key: "Tab" }), true);
  assert.equal(p.draft.value, '한 @"설계 문서/ 뒤');
  await sleep(180);
  assert.equal(requests[2].body.query, "설계 문서/");
  requests[2].resolve({ files: ["설계 문서/예시.md"] });
  await sleep(0);
  assert.equal(p.key({ key: "Enter" }), true);
  assert.equal(p.draft.value, '한 @"설계 문서/예시.md" 뒤');
  assert.deepEqual(p.actions, []);
});

test("stale file replies cannot fill a different range, session or link", async () => {
  for (const invalidate of [
    (p) => {
      p.draft.selectionEnd = 1;
    },
    (p) => {
      p.ctx.sid = "b";
    },
    (p) => {
      p.ctx.link = {};
    },
    (p) => p.reset(),
  ]) {
    const deferred = Promise.withResolvers();
    const p = pane(() => deferred.promise);
    p.type("@a");
    await sleep(180);
    invalidate(p);
    deferred.resolve({ files: ["wrong"] });
    await sleep(0);
    assert.equal(p.find("cmd-option"), undefined);
  }
});

test("built-ins win, previews are inert and old daemons require explicit literal submission", async () => {
  const calls = [];
  const p = pane(async (method, body) => {
    calls.push(method);
    assert.equal(body.session, "a");
    if (method === "command.list")
      return { commands: [{ name: "status" }, { name: "검토", source: "file" }] };
    if (method === "session.get") return { id: "a", name: "test" };
    assert.equal(method, "command.expand");
    assert.equal(body.name, "검토");
    assert.equal(body.arguments, "abc");
    return { prompt: "<script>\u202e/stop" };
  });
  p.type("/status");
  await p.submit("/status");
  assert.ok(calls.includes("session.get"));
  assert.ok(!calls.includes("command.expand"));
  p.type("/검토 abc");
  await p.submit(p.draft.value);
  assert.equal(p.find("cmd-preview").textContent, "<script>\\u{202e}/stop");
  assert.deepEqual(p.actions, []);
  const stale = p.find("cmd-confirm");
  p.type("/검토 abcd");
  await stale.onclick();
  assert.deepEqual(p.actions, []);
  p.type("/검토 abc");
  await p.submit(p.draft.value);
  const send = p.find("cmd-confirm");
  await Promise.all([send.onclick(), send.onclick()]);
  assert.deepEqual(p.actions, [["send", "<script>\u202e/stop"]]);
  const old = pane(() => assert.fail(), []);
  old.type("/etc/passwd");
  assert.equal(await old.submit(old.draft.value), true);
  assert.equal(old.draft.value, "/etc/passwd");
  assert.deepEqual(old.actions, []);
  await old.find("cmd-literal").onclick();
  assert.deepEqual(old.actions, [["send", "/etc/passwd"]]);
});

test("read-only menus and stale interruption targets never mutate a session", async () => {
  let id = "task";
  const p = pane(async () => ({ id: "a", name: "one", recent_tasks: [{ state: "running", id }] }));
  p.type("/stop");
  await p.submit("/stop");
  id = "another";
  await p.find("cmd-confirm").onclick();
  assert.deepEqual(p.actions, []);
  p.ctx.canAct = false;
  p.ctx.hello.role = "observer";
  p.type("/stop");
  await p.submit("/stop");
  assert.equal(p.find("cmd-confirm"), undefined);
  await p.form.find("cmd-menu").onclick();
  assert.ok(p.find("cmd-view"));
  assert.deepEqual(p.actions, []);
});

test("permission history is read-only, bounded and requires server support", async () => {
  const p = pane(async (method, body) => {
    assert.equal(method, "session.auto_history");
    assert.deepEqual(body, { session: "a" });
    return {
      auto_approve: null,
      rows: [
        { reason: "write" },
        { reason: "scope_changed" },
        ...Array(19).fill({ reason: "untrusted-label" }),
      ],
    };
  }, ["session.auto_history"]);
  p.ctx.canAct = false;
  p.ctx.hello.role = "observer";
  await p.form.find("cmd-menu").onclick();
  const item = p.form.panel.children.find((row) => row.textContent?.startsWith("/permissions"));
  assert.ok(item);
  await item.onclick();
  const text = p.find("cmd-result").textContent;
  assert.match(text, /autoInactive/);
  assert.match(text, /autoReason_write/);
  assert.match(text, /autoReason_scope_changed/);
  assert.equal(text.match(/autoReason_unknown/g)?.length, 18);
  assert.doesNotMatch(text, /untrusted-label/);
  assert.deepEqual(p.actions, []);
  const old = pane(() => assert.fail(), []);
  old.type("/permissions");
  await old.submit("/permissions");
  assert.equal(old.find("cmd-heading").textContent, "cmdUnavailable");
  assert.deepEqual(old.actions, []);
});

test("model choice needs guarded updates and never runs a project command", async () => {
  for (const caps of [[], ["models"], ["session.guarded_update"]]) {
    const p = pane(() => assert.fail(), caps);
    p.type("/model");
    await p.submit("/model");
    assert.equal(p.find("cmd-heading").textContent, "cmdUnavailable");
    assert.deepEqual(p.actions, []);
  }
  const p = pane(() => assert.fail(), ["models", "session.guarded_update"]);
  p.type("/model");
  await p.submit("/model");
  assert.deepEqual(p.actions, [["model"]]);
  p.ctx.canAct = false;
  p.type("/model");
  await p.submit("/model");
  assert.deepEqual(p.actions, [["model"]]);
});

test("effort uses the guarded session picker only on capable servers", async () => {
  for (const caps of [[], ["session.effort"], ["session.guarded_update"], ["session.effort", "session.guarded_update"]]) {
    const p = pane(() => assert.fail(), caps);
    p.type("/effort");
    await p.submit("/effort");
    assert.deepEqual(p.actions, caps.length === 2 ? [["effort"]] : []);
  }
});

test("activity commands only open pane-local views",async()=>{
  for (const [name,arg] of [["activity","TASK"],["jobs",""],["agents",""]]) {
    const p=pane(async method => {
      assert.equal(method, "command.list");
      return {commands:[{name, description:"project command"}]};
    });
    const query="/"+name+(arg?" "+arg:"");
    p.type(query);
    assert.equal(await p.submit(query),true);
    assert.deepEqual(p.actions,[[name,arg]]);
  }
});

test("familiar aliases stay local and a custom command retains precedence", async () => {
  const p = pane(async method => {
    assert.equal(method,"session.get");
    return {input_tokens:123,cost:{totals:[]}};
  },["undo","models","session.guarded_update"]);
  for (const [alias,action] of [["resume","sessions"],["diff","changes"],["models","model"]]) {
    p.type("/"+alias);
    await p.submit(p.draft.value);
    assert.equal(p.actions.at(-1)?.[0],action);
  }
  p.type("/cost");
  await p.submit("/cost");
  assert.match(p.find("cmd-result").textContent,/123/);
  const custom = pane(async method => method==="command.list" ? {commands:[{name:"cost",source:"local"}]} : {prompt:"mine"});
  custom.type("/cost");
  await custom.submit("/cost");
  assert.equal(custom.find("cmd-preview").textContent,"mine");
});

test("changing commands require a fresh explicit click and cannot follow a tab switch", async () => {
  for (const name of ["fork","plan","compact","review","undo"]) {
    const read = async method => {
      if (method === "command.list") return {commands:[{name:"review",source:"built-in"}]};
      if (method === "command.expand") return {prompt:"Check the diff"};
      return {name:"A"};
    };
    const p=pane(read,["session.undo_file","sessions","plan","session.guarded_update","tasks","commands"]);
    p.type("/"+name);
    await p.submit(p.draft.value);
    assert.deepEqual(p.actions,[]);
    const button=p.find("cmd-confirm");
    assert.ok(button,name);
    p.ctx.sid="other";
    await button.onclick();
    assert.deepEqual(p.actions,[]);
    const q=pane(read,p.ctx.hello.capabilities);
    q.type("/"+name);
    await q.submit(q.draft.value);
    await q.find("cmd-confirm").onclick();
    assert.equal(q.actions.length,1);
    if (name === "review") assert.deepEqual(q.actions[0], ["review","Check the diff"]);
  }
});

test("a terminal-only command links to terminal help without sending a prompt", async () => {
  const p = pane(() => assert.fail(), [], {doctor:"Check the installation"});
  p.type("/doctor");
  await p.submit("/doctor");
  assert.match(p.find("cmd-result").textContent,/Check the installation/);
  assert.deepEqual(p.actions, []);
  p.type("/help doctor");
  await p.submit("/help doctor");
  assert.match(p.find("cmd-result").textContent,/doctor/);
});
