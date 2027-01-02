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

test("activity isolates command lifetimes, recovers gaps and never revives stale controls", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  const first = { session_id: "s", host_id: "host", task_id: "t", call_id: "one", attempt_id: "a", cancellable: true };
  const send = (kind, payload, seq = 0) => a.push({ session: "s", task: "t", kind, seq, payload });
  a.reset("host");
  send("command.started", { ...first, host_id:"foreign" },1);
  send("command.started", { ...first, session_id:"other" },2);
  assert.equal(a.rows().length,0);
  send("command.started", first,3);
  send("command.output", { ...first, offset:0,end:2,chunk:"가\r" });
  send("command.output", { ...first, offset:2,end:4,chunk:"나\n" });
  assert.equal(a.rows()[0].text,"나\n");
  send("command.output", { ...first, offset:10,end:15,chunk:"뒤" });
  assert.equal(a.rows()[0].partial,true);
  send("command.finished",{...first,ok:false,cancelled:true},4);
  send("command.output", { ...first,offset:15,end:20,chunk:"late" });
  send("command.started", first,3);
  assert.equal(a.rows()[0].state,"cancelled");
  assert.equal(a.target(a.rows()[0]),null);
  send("command.started",{ ...first,attempt_id:"b" },5);
  assert.equal(a.target(a.rows().find(x=>x.state==="running")).params.attempt_id,"b");
  a.reset("other");
  assert.equal(a.rows().length,0);
});

test("replay cannot expose stale stops or retain private summaries after disconnect", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  a.reset("h");
  a.push({ session:"s",kind:"command.started",seq:1,payload:{host_id:"h",session_id:"s",task_id:"t",attempt_id:"gone",call_id:"x",cancellable:true}},true);
  assert.equal(a.target(a.rows()[0]),null);
  a.push({session:"s",task:"t",kind:"thinking.started",seq:2,payload:{}});
  a.push({session:"s",task:"t",kind:"thinking.summary",seq:0,payload:{text:"volatile"}});
  assert.ok(a.rows().some(row=>row.text==="volatile"));
  a.offline();
  assert.ok(!JSON.stringify(a.rows()).includes("volatile"));
});

test("activity controls follow the agent invocation, including same-role siblings", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  a.reset("host");
  const child = {role:"review",id:"one",state:"running",run_id:"first",approval_id:"approval"};
  a.agents([child,{...child,id:"two",run_id:"second",approval_id:null}]);
  const [waiting] = a.rows();
  assert.equal(waiting.state,"waiting");
  assert.deepEqual(a.target(waiting), {method:"agent.cancel_guarded",params:{
    session:"s",id:"one",run_id:"first",server_id:"host"
  }});
  a.push({session:"s",seq:2,kind:"agent.updated",payload:{...child,state:"completed"}});
  assert.equal(a.target(waiting),null);
  assert.equal(a.target(a.rows()[0]).params.id,"two");
  a.offline();
  assert.ok(a.rows().every(row => !a.target(row)));
});

test("a terminal preview is authoritative for one attempt; activity history stays bounded", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  a.reset("host");
  const ids = {session_id:"s",host_id:"host",task_id:"t",call_id:"call",operator:true};
  for (let i=0; i<5000; i++) {
    const payload = {...ids,attempt_id:String(i),summary:"echo x"};
    a.push({session:"s",seq:i*2+1,kind:"command.started",payload});
    a.push({session:"s",seq:i*2+2,kind:"command.finished",payload:{...payload,ok:true,exit_code:0}});
  }
  assert.ok(a.rows().length<=100);
  a.push({session:"s",seq:10001,kind:"shell.completed",payload:{...ids,attempt_id:"4998",text:"표식"}});
  assert.equal(a.rows().find(r=>r.text==="표식").attempt,"4998");
  assert.equal(a.rows().filter(r=>r.text==="표식").length,1);
});

test("extended refusals require a matching live request and never grant permission", async () => {
  const { denial } = await import("../web/feed.js");
  const request = {id:"a", fingerprint:"fp", deny_options:true, context:{caller:{task:"t"}}};
  assert.equal(denial(request, "t", "approve"), null);
  assert.equal(denial({...request,deny_options:false}, "t", "deny_stop"), null);
  assert.equal(denial(request, "next", "deny_stop"), null);
  assert.equal(denial(request, "t", "deny_stop").expected_task,"t");
  for (const reason of ["", " ", "a\nb", "가".repeat(513), null])
    assert.equal(denial(request, "t", "deny_explain", reason),null);
  assert.deepEqual(denial(request, "t","deny_explain"," 보류 "),{
    id:"a",fingerprint:"fp",decision:"deny_explain",expected_task:"t",reason:"보류"
  });
});

test("output after eviction shares one row until the final replacement", () => {
  const a = timeline({ t: title, budget: () => 120 });
  a.push("tool.started", { call_id: "old", tool: "shell" });
  for (let i = 0; i < 120; i++) a.push("task.failed", {});
  const before = a.records.length;
  a.push("tool.output", { call_id: "old", chunk: "first" });
  a.push("tool.output", { call_id: "old", chunk: " next" });
  assert.equal(a.records.at(-1).text, "first next");
  a.push("tool.completed", { call_id: "old", program_output: true, preview: "final" });
  assert.equal(a.records.length, before + 1);
  assert.equal(a.records.at(-1).text, "final");
});

test("a background handoff retires the foreground controls and requires an instance", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  a.reset("h");
  const p = {session_id:"s",host_id:"h",task_id:"t",attempt_id:"a",call_id:"c",cancellable:true,movable:true};
  a.push({session:"s",seq:1,kind:"command.started",payload:p});
  assert.equal(a.move(a.rows()[0]),null);
  p.instance_id = "run";
  a.snapshot({items:[p]});
  const [row] = a.rows();
  assert.deepEqual(a.move(row), {method:"command.background",params:{
    session:"s",session_id:"s",host_id:"h",task_id:"t",attempt_id:"a",call_id:"c",instance_id:"run"
  }});
  a.push({session:"s",seq:2,kind:"command.moved",payload:{...p,id:"proc_1",running:true}});
  a.snapshot({items:[p]});
  assert.equal(a.move(row),null);
  assert.equal(a.target(row),null);
  assert.equal(a.rows().filter(a.active).length,1);
  const [job] = a.rows();
  assert.equal(job.id,"proc_1");
  assert.equal(a.target(job).method,"process.stop_guarded");
  a.offline();
  assert.equal(a.target(job),null);
});

test("child previews are per run, bounded and reconciled against live updates", async () => {
  const {activity} = await import("../web/feed.js");
  const a = activity("s");
  a.reset("host");
  const child = {role:"tester",id:"a",run_id:"r",state:"running",task:"question"};
  a.agents([child]);
  const piece = (revision, text, run_id="r") => ({id:"a",run_id,revision,text});
  const send = p => a.push({session:"s",kind:"agent.output",payload:p});
  assert.ok(send(piece(3,"progress")));
  assert.ok(!send(piece(4,"wrong","old")));
  assert.ok(!send(piece(2,"stale")));
  a.agents([{...child,preview:piece(1,"stale")}]);
  assert.equal(a.rows()[0].text,"question\nprogress");
  for (let n=4;n<10004;n++) send(piece(n,String(n)));
  assert.equal(a.rows()[0].text,"question\n10003");
  a.push({session:"s",kind:"agent.updated",payload:{...child,state:"completed",result:"answer"}});
  a.agents([{...child,preview:piece(99999,"stale")}]);
  assert.ok(!send(piece(10005,"late")));
  assert.equal(a.rows()[0].text,"question\nanswer");
  assert.equal(a.target(a.rows()[0]),null);
});

test("a completion-only public summary has no invented interval or private fallback", async () => {
  const {activity} = await import("../web/feed.js");
  const a = activity("s");
  const event = (kind, payload) => a.push({session:"s",task:"t",kind,payload});
  event("thinking.completed",{});
  event("thinking.summary",{text:"first"});
  assert.equal(a.rows()[0].text,"first");
  assert.equal(a.rows()[0].elapsed,undefined);
  event("thinking.completed",{});
  assert.equal(a.rows()[0].text,"");
  event("thinking.summary",{text:"second",reasoning:"hidden"});
  assert.equal(a.rows()[0].text,"second");
  assert.ok(!JSON.stringify(a.rows()).includes("hidden"));
});

test("live activity retains the latest accepted output time per attempt and ends agent timing", async () => {
  const { activity } = await import("../web/feed.js");
  const a = activity("s");
  a.reset("host");
  const task = { session_id:"s", host_id:"host", task_id:"t", call_id:"x", attempt_id:"one" };
  const push = (kind, at, payload) => a.push({ kind, session:"s", at, payload });
  const first = "2026-01-01T00:00:00Z", next = "2026-01-01T00:00:45Z";
  push("command.started", first, task);
  push("command.output", next, { ...task, offset:0, end:1, chunk:"A" });
  push("command.output", first, { ...task, offset:0, end:1, chunk:"A" });
  assert.equal(a.rows()[0].lastOutput, next);
  const agent = { id:"a", run_id:"r", role:"test", state:"running", started_at:first };
  push("agent.updated", first, agent);
  push("agent.updated", next, { ...agent, state:"completed" });
  assert.equal(a.rows().find(r => r.id === "a").elapsed, 45000);
});

test("a grouped notification has one ordered session and cannot carry a decision", async () => {
  const { Wire } = await import("../web/wire.js");
  const previousSocket = globalThis.WebSocket, previousLocation = globalThis.location;
  try {
    globalThis.location = { protocol: "https:", host: "local.invalid" };
    globalThis.WebSocket = class {
      close() { this.closed = true; }
    };
    const first = { session: "s", kind: "message.assistant", seq: 4 };
    const output = { session: "s", kind: "tool.output", seq: 6 };
    const check = (events, valid = false) => {
      const got = [];
      const link = new Wire("", (event, sub) => got.push([sub,event]), () => {});
      link.socket.onopen();
      link.socket.onmessage({ data: JSON.stringify({method:"event.batch", params:{sub:"a", events}}) });
      assert.deepEqual(got, valid ? events.map(e => ["a",e]) : []);
      assert.equal(!!link.socket.closed, !valid);
      link.socket.onclose();
    };
    check([first, output], true);
    check([output, first]);
    check([first, { ...output, session: "elsewhere" }]);
    check([first, { ...output, kind: "approval.requested" }]);
    check([first, { ...output, seq: 0 }]);
    check(Array.from({length:33}, (_,i) => ({ ...first, seq:i+1 })));
  } finally {
    globalThis.WebSocket = previousSocket;
    if (previousLocation === undefined) delete globalThis.location;
    else globalThis.location = previousLocation;
  }
});

test("empty model responses are visible without replacing tool output or normal answers", () => {
  const a = timeline({ t: title, budget: () => 12000 });
  a.push("task.failed", { empty_answer: true, error: "raw fallback" });
  a.push("tool.completed", { tool: "glob", preview: "sample.txt" });
  a.push("task.completed", { empty_answer: true });
  a.push("message.assistant", { text: "OK" });
  a.push("task.completed", { result: "OK" });
  assert.deepEqual(a.records.map(r => r.text), ["emptyAnswer", "sample.txt", "noFinalAnswer", "OK"]);
});
