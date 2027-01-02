// One pane's bounded event window. The caller handles sequence validation,
// connection state and rendering. No DOM or socket is needed to replay rows.
function appendPipe(pipe, chunk) {
  let text = pipe.text;
  for (const c of chunk) {
    if (pipe.cr && c !== "\n" && c !== "\r") text = text.slice(0, text.lastIndexOf("\n") + 1);
    pipe.cr = c === "\r";
    if (!pipe.cr) text += c;
  }
  pipe.text = text.slice(-64000);
}

export function timeline({ t, budget, evict = () => {} }) {
  const records = [];
  const tools = new Map();
  let stream = null;
  function reset() {
    records.length = 0;
    tools.clear();
    stream = null;
  }
  function add(row, seq) {
    if (seq) row.seq = seq;
    records.push(row);
    trim();
    return row;
  }
  function trim() {
    const cap = budget();
    if (records.length <= cap) return;
    for (const gone of records.splice(0, records.length - cap + 100)) {
      if (tools.get(gone.call) === gone) tools.delete(gone.call);
      if (gone === stream) stream = null;
      evict(gone);
    }
  }
  function push(kind, p, seq) {
    switch (kind) {
      case "message.user":
        stream = null;
        add({ kind: "user", text: p.text }, seq);
        break;
      case "message.delta":
        stream ??= add({ kind: "assistant", text: "" }, seq);
        stream.text += p.text || "";
        stream.changed = true;
        break;
      case "message.assistant":
        if (stream) {
          if (stream.text !== p.text) stream.changed = true;
          stream.text = p.text;
          if (seq) stream.seq = seq;
          stream = null;
        } else if (p.text) add({ kind: "assistant", text: p.text }, seq);
        break;
      case "message.reset":
        if (stream) {
          records.splice(records.indexOf(stream), 1);
          stream = null;
        }
        break;
      case "tool.started":
        tools.set(p.call_id, add({ kind: "tool", title: p.summary || p.tool, call: p.call_id, text: "" }, seq));
        break;
      case "tool.output":
      case "tool.completed":
      case "tool.failed": {
        const item = tools.get(p.call_id) ?? add({ kind: "tool", title: p.tool || p.call_id, call: p.call_id, text: "" }, seq);
        if (p.replace || p.program_output) {
          item.text = p.replace ? p.chunk : p.preview;
          delete item.pipes;
        } else if (typeof p.stderr === "boolean") {
          item.pipes ??= [{ text: "" }, { text: "" }];
          appendPipe(item.pipes[Number(p.stderr)], p.chunk);
          const [out, err] = item.pipes;
          item.text = out.text + (out.text && err.text && !out.text.endsWith("\n") ? "\n" : "") + err.text;
        } else {
          item.text = (item.text + (p.chunk || "")).slice(-64000) || p.preview || p.brief || "";
        }
        item.done = kind !== "tool.output";
        item.failed = kind === "tool.failed";
        item.diff = p.diff;
        item.changed = true;
        if (item.done) tools.delete(p.call_id);
        else if (p.call_id) tools.set(p.call_id, item);
        break;
      }
      case "shell.completed":
        add({kind:"tool",title:"! "+p.command,text:p.text,done:true,failed:!p.ok}, seq);
        break;
      case "task.completed":
        if (p.empty_answer) add({ kind: "notice", text: t("noFinalAnswer") }, seq);
        break;
      case "task.failed":
        add({ kind: "failure", text: p.empty_answer ? t("emptyAnswer") : p.error || t("failed") }, seq);
        break;
    }
  }
  return { records, push, reset, trim };
}

// Per-pane detail history. Durable lifecycle events have a sequence number.
// A command preview is volatile and can only update its existing invocation.
export function activity(session) {
  const map = new Map();
  let host, last = 0;
  const rank = { waiting: 0, failed: 1, running: 2, cancelled: 3, unknown: 4, moved: 5, completed: 5 };
  const rows = () => [...map.values()].reverse().sort((a, b) => rank[a.state] - rank[b.state]);
  const active = row => row?.state === "running" || row?.state === "waiting";
  function put(key, data) {
    const row = { key, ...data };
    map.set(key, row);
    if (map.size > 96) {
      const gone = [...map.values()].find(r => !active(r)) || map.values().next().value;
      map.delete(gone.key);
    }
    return row;
  }
  // Each preview replaces the bounded tail. It never grants control or
  // resurrects a finished run, even when agent.list races the feed.
  function childOutput(p) {
    const row = map.get("a:" + p?.run_id);
    if (!p?.run_id || !active(row) || p.id !== row.id ||
        !Number.isSafeInteger(p.revision) || p.revision <= (row.revision || 0)) return false;
    row.revision = p.revision;
    row.partial = !!p.partial;
    row.text = [row.taskText, (p.text || "").slice(-16384)].filter(Boolean).join("\n");
    return true;
  }
  function agent(p, replay, snapshot = false, at) {
    if (!p?.id) return;
    const key = "a:" + (p.run_id || p.id);
    const state = p.state === "running" ? replay ? "unknown" : p.approval_id ? "waiting" : "running"
      : p.state === "completed" ? "completed" : p.state === "cancelled" ? "cancelled" : "failed";
    const prior = map.get(key);
    if (prior && prior.state !== "unknown" && p.run_id && p.state === "running" && (snapshot || !active(prior))) {
      if (snapshot && p.preview?.id === p.id && p.preview.run_id === p.run_id) childOutput(p.preview);
      return;
    }
    const start = p.started_at || prior?.start;
    const duration = Date.parse(p.updated_at || at) - Date.parse(start);
    const elapsed = p.state !== "running" && duration >= 0 ? duration : undefined;
    const taskText = (p.task || "").slice(0, 8192);
    const keep = p.state === "running" && active(prior) && prior.revision;
    put(key, { group: "agents", title: p.role, id: p.id, run: p.run_id, state, tool: p.tool, taskText,
      text: keep ? prior.text : [taskText, p.result].filter(Boolean).join("\n").slice(0, 8192),
      revision: keep || 0, partial: !!keep && prior.partial, start, elapsed });
    if (!replay && p.preview?.id === p.id && p.preview.run_id === p.run_id) childOutput(p.preview);
  }
  function command(p, replay) {
    if (p.host_id !== host || p.session_id !== session || !p.attempt_id) return;
    const key = "c:" + p.attempt_id;
    const previous = map.get(key);
    if (previous?.moved || previous && ((!active(previous) && previous.state !== "unknown") || (previous.bytes || 0) > (p.bytes || 0))) return;
    put(key, { group: "jobs", state: replay ? "unknown" : "running", title: p.summary || p.tool, lastOutput: previous?.lastOutput,
      id: p.call_id, attempt: p.attempt_id, task: p.task_id, start: p.started_at, bytes: p.bytes,
      movable: p.movable === true && p.instance_id, cancellable: p.cancellable, partial: p.partial, text: p.tail || "", operator: p.operator,
      pipes: p.offsets ? [{text:p.tail.slice(0,p.stdout_chars),end:p.offsets[0]},
        {text:p.tail.slice(p.stdout_chars+p.separator),end:p.offsets[1]}] : undefined });
  }
  function push(e, replay = false) {
    if (e.session !== session || (e.seq && e.seq <= last)) return false;
    if (e.seq) last = e.seq;
    const p = e.payload || {}, kind = e.kind;
    if (kind.startsWith("command.")) {
      if (p.host_id !== host || p.session_id !== session || !p.attempt_id) return false;
      const key = "c:" + p.attempt_id;
      const row = map.get(key);
      if (kind === "command.started") {
        command(p, replay);
      } else if (kind === "command.moved" && p.id && p.instance_id) {
        // Keep a terminal record for the old attempt. A late snapshot
        // cannot turn it back into a live foreground command.
        put(key,{...row, group:"jobs", moved:true, state:"moved", cancellable:false,
          task:p.task_id, id:p.call_id, text:p.id, pipes:undefined});
        const job = "b:" + p.instance_id + ":" + p.id;
        if (!map.has(job)) put(job,{group:"jobs",title:p.summary,id:p.id,instance:p.instance_id,
          bytes:p.bytes,state:replay ? "unknown" : "running"});
      } else if (kind === "command.finished") {
        put(key, { ...row, group: "jobs", title: row?.title || p.tool, id: p.call_id, task: p.task_id,
          state: p.cancelled ? "cancelled" : p.ok ? "completed" : "failed", bytes: p.bytes,
          code: p.exit_code, signal: p.signal, timedOut: p.timed_out, partial:p.partial, pipes:undefined, cancellable: false });
      } else if (kind === "command.output" && active(row) && row.id === p.call_id && row.task === p.task_id) {
        const i = Number(!!p.stderr);
        row.pipes ??= [{text: row.text, end: 0}, {text: "", end: 0}];
        const pipe = row.pipes[i];
        if (p.end <= pipe.end) return false;
        row.partial ||= p.partial || pipe.end !== p.offset;
        pipe.end = p.end;
        row.lastOutput = e.at;
        appendPipe(pipe, p.chunk || "");
        const [out, err] = row.pipes;
        const separator = out.text && err.text && !out.text.endsWith("\n") ? "\n" : "";
        row.text = (out.text + separator + err.text).slice(-64000);
        row.bytes = p.bytes;
      } else return false;
    } else if (kind === "agent.output") {
      return !replay && childOutput(p);
    } else if (kind === "agent.updated") {
      agent(p, replay, false, e.at);
    } else if (kind.startsWith("thinking.")) {
      const key = "t:" + e.task;
      if (kind === "thinking.started" ||
          (kind === "thinking.completed" && !active(map.get(key)) && p.elapsed_ms == null)) {
        put(key, { group: "thought", state: kind === "thinking.completed" ? "completed" : replay ? "unknown" : "running", task:e.task, text: "", start:kind === "thinking.started" ? e.at : undefined });
      } else {
        const row = map.get(key);
        if (!row) return false;
        if (kind === "thinking.completed") {
          row.state = "completed";
          row.elapsed = p.elapsed_ms;
        } else if (kind === "thinking.summary" && !replay) row.text = (p.text || "").slice(0, 4096);
      }
    } else if (kind.startsWith("tool.") && kind !== "tool.output") {
      const key = "u:" + e.task + ":" + p.call_id;
      if (kind === "tool.started") {
        put(key, { group: "tools", task:e.task, id:p.call_id, title: p.summary, start:e.at, tool: p.tool, state: replay ? "unknown" : "running" });
      } else if (kind === "tool.failed" || kind === "tool.completed") {
        const group = p.diff ? "changes" : "tools";
        put(key, { group, task:e.task, id:p.call_id, tool: p.tool, title: map.get(key)?.title || p.tool, state: kind === "tool.completed" ? "completed" : "failed",
          elapsed: p.duration_ms, text: (p.preview || p.brief || "").slice(0, 32768) });
        if (["exec","shell"].includes(p.tool)) {
          const job = map.get("c:" + p.attempt_id);
          if (job && !job.moved && job.task === e.task && job.id === p.call_id) job.text = p.preview;
        }
      }
    } else if (kind === "shell.completed") {
      const job = map.get("c:" + p.attempt_id);
      if (job && !job.moved && job.task === p.task_id) job.text = p.text;
    } else if (kind.startsWith("task.") && ["completed","failed","cancelled","interrupted"].includes(p.state)) {
      const row = map.get("t:" + e.task);
      if (active(row)) row.state = "unknown";
    } else return false;
    return true;
  }
  function target(row) {
    if (!row || map.get(row.key) !== row || !active(row) || !host) return null;
    if (row.group === "agents" && row.id && row.run)
      return {method:"agent.cancel_guarded",params:{session,id:row.id,run_id:row.run,server_id:host}};
    if (row.group === "jobs" && row.instance && row.id)
      return {method:"process.stop_guarded",params:{session,host_id:host,id:row.id,instance_id:row.instance}};
    if (row.group === "jobs" && row.cancellable && row.task && row.attempt && row.id)
      return {method:"command.stop",params:{session,session_id:session,host_id:host,task_id:row.task,
        attempt_id:row.attempt,call_id:row.id}};
    return null;
  }
  function move(row) {
    const stop = target(row);
    if (stop?.method !== "command.stop" || !row.movable) return null;
    return {method:"command.background",params:{...stop.params,instance_id:row.movable}};
  }
  return {
    rows, push, target, active, move,
    reset(server) { host = server; last = 0; map.clear(); },
    offline() {
      for (const row of map.values()) {
        if (active(row)) row.state = "unknown";
        if (row.group === "thought") row.text = "";
        if (row.group === "agents" && row.revision) {
          row.text = row.taskText;
          row.revision = 0;
        }
      }
    },
    agents(items) { if (Array.isArray(items)) for (const a of items) agent(a, false, true); },
    snapshot(data, known = []) {
      const live = new Set((data.items || []).map(p => p.attempt_id));
      for (const row of known) {
        if (row.attempt && active(row) && !live.has(row.attempt) && map.get(row.key) === row) row.state = "unknown";
      }
      for (const p of data.items || []) command(p, false);
      for (const p of data.background || []) {
        if (p.host_id !== host || p.session_id !== session) continue;
        const key = "b:" + p.instance_id + ":" + p.id;
        put(key, {group:"jobs",title:p.summary,id:p.id,instance:p.instance_id,bytes:p.bytes,
          state:p.running ? "running" : p.exit_code === 0 ? "completed" : "failed", code:p.exit_code});
      }
    },
  };
}

// These two responses are bound to the current task, even when a daemon
// reuses an approval id. The original one-time refusal remains unchanged.
export function denial(a, task, decision, reason) {
  if (a?.deny_options !== true || !task || a.context?.caller?.task !== task ||
      !a.id || !a.fingerprint || !["deny_stop", "deny_explain"].includes(decision)) return null;
  const params = { id: a.id, fingerprint: a.fingerprint, decision, expected_task: task };
  if (decision === "deny_explain") {
    if (typeof reason !== "string" || !reason.trim() || [...reason.trim()].length > 512 ||
        /[\p{Cc}\u2028\u2029]/u.test(reason)) return null;
    params.reason = reason.trim();
  }
  return params;
}
