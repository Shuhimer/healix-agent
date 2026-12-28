import { Wire } from "./wire.js";
import { seen } from "./text.js";
const $ = (id) => document.getElementById(id);
const words = await fetch("/words.json", { cache: "no-store" }).then((r) => r.json());
let lang = navigator.language.startsWith("ko") ? "ko" : "en";
const t = (k) => words[lang][k] ?? k;
const icons = {
  plus: "M12 5v14M5 12h14",
  menu: "M3 6h18M3 12h18M3 18h18",
  close: "M5 5l14 14M19 5L5 19",
  files: "M13 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V10zM13 3v7h7M8 14h8M8 17h5",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6",
  exit: "M10 4H4v16h6M10 12h11m-5-5 5 5-5 5",
  up: "M12 20V4m-7 7 7-7 7 7",
  moon: "M20 14A9 9 0 0 1 10 3a9.1 9.1 0 1 0 10 11Z",
  stop: "M5 5h14v14H5Z",
};
for (const el of document.querySelectorAll("[data-icon]")) {
  const ns = "http://www.w3.org/2000/svg",
    svg = document.createElementNS(ns, "svg"),
    p = document.createElementNS(ns, "path");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  p.setAttribute("d", icons[el.dataset.icon]);
  svg.append(p);
  el.prepend(svg);
}
document.documentElement.dataset.theme = matchMedia("(prefers-color-scheme:dark)").matches ? "dark" : "light";
$("theme").onclick = () => {
  const d = document.documentElement.dataset;
  d.theme = d.theme === "dark" ? "light" : "dark";
};
function translate() {
  document.documentElement.lang = lang;
  $("language").textContent = lang === "ko" ? "EN" : "한국어";
  for (const e of document.querySelectorAll("[data-t]")) e.textContent = t(e.dataset.t);
  for (const e of document.querySelectorAll("[data-placeholder],[data-label]")) {
    const text = t(e.dataset.placeholder || e.dataset.label);
    e.setAttribute("aria-label", text);
    if (e.dataset.placeholder) e.placeholder = text;
    else e.title = text;
  }
}
translate();
function node(tag, cls = "", text = "") {
  const e = document.createElement(tag);
  e.className = cls;
  e.textContent = text;
  return e;
}
function logo() {
  const img = node("img");
  img.alt = "";
  img.src = "/mark.svg";
  return img;
}
// For what somebody decides about.
function said(tag, text) {
  return node(tag, "", seen(text));
}
function button(text, action, cls = "") {
  const b = node("button", cls, text);
  b.type = "button";
  b.onclick = action;
  return b;
}
function notice(s = "") {
  $("notice").textContent = s;
  $("notice").hidden = !s;
}
let link,
  hello,
  sid = "",
  sub = "",
  sessions = [],
  current,
  online = false,
  control = false,
  active = false;
let last = 0,
  waiting = [],
  question,
  stream,
  attached = false,
  reconnect,
  failures = 0,
  refresh,
  epoch = 0,
  delivery = {},
  composing = false;
const feed = $("feed"),
  scroll = $("scroll"),
  draft = $("prompt"),
  decision = $("decision");
function canAct() {
  return online && attached && control && !!sid && hello?.role === "operator";
}
function sync() {
  const view = !canAct();
  $("new").disabled = !online || hello?.role !== "operator";
  $("status").textContent = t(online ? "online" : "disconnected");
  $("status").classList.toggle("off", !online);
  $("access").hidden = !sid || !view || !online || !attached;
  $("access").firstElementChild.textContent =
    t("readonly") + (current?.controller ? " · " + t("controller") + " " + current.controller : "");
  $("take").hidden = hello?.role !== "operator";
  $("changes").disabled = !online || !sid;
  $("bottom").hidden = !sid;
  draft.disabled = view;
  draft.readOnly = !!delivery.pending;
  $("send").disabled = view || !!delivery.pending || !draft.value.trim() || !!question || waiting.length > 0;
  $("stop").hidden = !active || view;
  draft.placeholder = t(active ? "join" : "message");
  $("activity").textContent = t(
    view ? "readonly" : question || waiting.length ? "waiting" : active ? "busy" : "idle",
  );
  $("model").textContent = current?.model || "";
  $("permission").textContent = current?.permission || "";
  $("title").textContent = current?.name || t("select");
  $("path").textContent = current?.workspace || "";
  $("usage").textContent = current
    ? t("input") +
      " " +
      Number(current.input_tokens || 0).toLocaleString(lang) +
      " · " +
      t("output") +
      " " +
      Number(current.output_tokens || 0).toLocaleString(lang) +
      " " +
      t("usage")
    : "";
}
function guarded(f) {
  return async (...args) => {
    const socket = link;
    try {
      await f(...args);
    } catch (e) {
      if (socket === link && online) notice(e.message || t("unknown"));
    }
  };
}
function menu(open) {
  $("workspace").classList.toggle("menu", open);
  $("menu").setAttribute("aria-expanded", String(open));
  document.querySelector("main").inert = open;
  if (open) $("close").focus();
}
$("menu").onclick = () => menu(true);
$("close").onclick = $("scrim").onclick = () => {
  menu(false);
  $("menu").focus();
};
document.onkeydown = (e) => {
  if (e.key === "Escape") menu(false);
};
for (const e of document.querySelectorAll("[data-dismiss]")) e.onclick = () => e.closest("dialog").close();
function list() {
  const term = $("search").value.toLocaleLowerCase();
  const entries = sessions.filter((s) => (s.name + " " + s.workspace).toLocaleLowerCase().includes(term));
  $("count").textContent = entries.length;
  const frag = document.createDocumentFragment();
  for (const s of entries) {
    const item = button(
      "",
      guarded(() => attach(s.id)),
      "session",
    );
    item.setAttribute("aria-current", String(s.id === sid));
    item.disabled = !online;
    const state = s.approvals || s.state?.startsWith("waiting") ? "wait" : s.tasks ? "busy" : "";
    const folder = s.workspace?.split(/[\\/]/).pop() || "";
    item.append(
      node("span", "dot " + state),
      node("b", "", s.name),
      node(
        "small",
        "",
        folder +
          " · " +
          (state === "wait" ? t("waiting") : state ? t("busy") : s.updated_at?.slice(0, 10) || s.state),
      ),
    );
    frag.append(item);
  }
  $("sessions").replaceChildren(frag);
}
$("search").oninput = list;
async function reload() {
  const socket = link;
  const rows = await socket.list();
  if (socket !== link || !online) return;
  sessions = rows.filter((s) => s.state !== "archived");
  const s = sessions.find((x) => x.id === sid);
  if (s) {
    current = s;
    active = !!s.tasks;
  }
  list();
  sync();
}
function empty() {
  const e = node("div", "empty");
  e.append(logo(), node("h2", "", t(sid ? "ready" : "select")), node("p", "", t(sid ? "begin" : "intro")));
  if (!sid && hello?.role === "operator") e.append(button(t("new"), () => $("new").click(), "primary"));
  feed.replaceChildren(e);
}
// Says what is left out, and returns whether all is shown.
function showDiff(parent, diff) {
  const pre = node("pre");
  const parts = seen(diff).split(/(?=^[-+])|(?<=\n)(?=[^-+])/m);
  const rest = parts.splice(5000).length;
  for (const part of parts) {
    pre.append(node("span", part.startsWith("+") ? "add" : part.startsWith("-") ? "remove" : "", part));
  }
  parent.append(pre);
  if (rest) parent.append(node("p", "cut", t("cut").replace("{n}", rest.toLocaleString(lang))));
  return !rest;
}
$("changes").onclick = guarded(async () => {
  const key = epoch;
  const files = await link.call("session.changes", { session: sid });
  if (key !== epoch) return;
  const diff = $("diff");
  diff.replaceChildren();
  for (const f of files) {
    diff.append(said("h3", f.path));
    showDiff(diff, f.diff || f.state);
  }
  if (!files.length) diff.textContent = t("empty");
  $("files").showModal();
});
// A click so soon after a request appeared was meant for the one before it.
// The terminal waits as long: PAUSE in crates/app/src/chat/choice.rs.
const PAUSE = 500;
// What was typed for a request stays with it while others come and go.
const typed = new Map();
function keepTyped(input) {
  const request = shown;
  input.value = typed.get(request) || "";
  input.addEventListener("input", () => typed.set(request, input.value));
}
let shown = "",
  drawn = [],
  since = 0,
  sending = false,
  allow = () => {},
  arming;
function arm() {
  clearTimeout(arming);
  allow();
  const left = PAUSE - (performance.now() - since);
  if (shown && left > 0) arming = setTimeout(arm, left + 1);
}
function meant() {
  return !!shown && !sending && !document.hidden && performance.now() - since >= PAUSE;
}
document.addEventListener("visibilitychange", () => {
  // Nobody read it while the tab was behind another.
  since = performance.now();
  arm();
});
function drawChoice() {
  const a = waiting[0],
    q = question,
    plan = q?.plan,
    acts = canAct() && !!(a || q);
  // Nothing about it changed. Drawing it again would interrupt who is typing.
  const parts = [acts, epoch, lang, a, a ? null : q];
  if (acts && parts.every((x, i) => x === drawn[i])) return arm();
  drawn = parts;
  decision.replaceChildren();
  decision.hidden = true;
  allow = () => {};
  if (!acts) {
    shown = "";
    if (!a && !q) typed.clear();
    return;
  }
  decision.hidden = false;
  const now = JSON.stringify([sid, a ? "approval" : "question", (a || q).id, (a || plan)?.fingerprint]);
  if (shown !== now) {
    shown = now;
    since = performance.now();
  }
  const key = epoch;
  const actions = node("div", "actions");
  const resolve = guarded(async (method, params) => {
    if (!canAct() || key !== epoch || a !== waiting[0] || (!a && q !== question)) return;
    for (const b of decision.querySelectorAll("button,input")) b.disabled = true;
    sending = true;
    try {
      await link.call(method, params, true);
      if (key !== epoch) return;
      if (a) waiting = waiting.filter((x) => x.id !== a.id);
      else if (q === question) question = null;
    } finally {
      sending = false;
      drawn = [];
      drawChoice();
      sync();
    }
  });
  decision.append(node("b", "", t(a ? "approval" : plan ? "plan" : "question")));
  if (a) {
    const host = hello.hostname;
    decision.append(
      said(
        "p",
        t("host") +
          " " +
          host +
          " · " +
          t("session") +
          " " +
          current.name +
          " (" +
          sid +
          ") · " +
          t("risk") +
          " " +
          a.risk,
      ),
      said("pre", String(a.tool) + " " + JSON.stringify(a.args, null, 2)),
      said("p", t("reason") + " " + (a.reason || a.context?.summary || "")),
    );
    if (a.context?.why) decision.append(said("p", t("why") + ": " + a.context.why));
    const whole = !a.context?.diff || showDiff(decision, a.context.diff);
    if (!whole) decision.append(node("p", "", t("terminal")));
    const decide = (answer) =>
      resolve("approval.resolve", { id: a.id, decision: answer, fingerprint: a.fingerprint });
    const yes = button(t("approve"), () => decide("approve"), "primary");
    let named = () => true;
    if (!/^R[0-3]$/.test(a.risk) || a.context?.privileged) {
      const confirm = node("input");
      confirm.autocomplete = "off";
      confirm.placeholder = t("type");
      confirm.setAttribute("aria-label", t("type"));
      keepTyped(confirm);
      confirm.oninput = () => allow();
      named = () => !!host && confirm.value === host;
      decision.append(confirm);
    }
    allow = () => {
      yes.disabled = !meant() || !whole || !named() || !a.fingerprint || !a.args;
    };
    actions.append(
      button(t("deny"), () => decide("deny")),
      yes,
    );
  } else if (plan) {
    decision.append(said("pre", plan.text), said("p", plan.permission_after));
    const decide = (answer) =>
      resolve("plan.answer", { session: sid, id: q.id, answer, fingerprint: plan.fingerprint });
    const yes = button(t("accept"), () => decide("yes"), "primary");
    allow = () => {
      yes.disabled = !meant() || !plan.fingerprint;
    };
    actions.append(
      button(t("reject"), () => decide("no")),
      yes,
    );
  } else {
    const input = node("input");
    input.id = "answer";
    input.autocomplete = "off";
    keepTyped(input);
    input.setAttribute("aria-label", seen(q.question));
    decision.append(said("p", q.question), input);
    const send = (text) => {
      if (text.trim()) return resolve("question.answer", { session: sid, question: q.id, text });
    };
    input.onkeydown = (e) => {
      if (e.key === "Enter" && !e.isComposing && e.keyCode !== 229) send(input.value);
    };
    const options = (q.options || []).map((option) => button(seen(option), () => send(option)));
    actions.append(...options);
    allow = () => {
      for (const b of options) b.disabled = !meant();
    };
    actions.append(button(t("answer"), () => send(input.value), "primary"));
  }
  if (a || plan) {
    actions.firstChild.id = "deny";
    actions.lastChild.id = "approve";
  }
  decision.append(actions);
  arm();
}

// Keep a bounded event window and only mount the visible end of it. Mutations
// to previous rows (tool results and text deltas) are collected per frame.
const records = [],
  tools = new Map(),
  mounted = new Map();
let frame = 0,
  trimmed = false,
  limit = 140;
function resetFeed() {
  records.length = 0;
  tools.clear();
  mounted.clear();
  stream = null;
  trimmed = false;
  limit = 140;
  last = 0;
  cancelAnimationFrame(frame);
  frame = 0;
  feed.replaceChildren();
}
function add(row) {
  records.push(row);
  if (records.length > 12000) {
    for (const gone of records.splice(0, 2000)) if (gone.call) tools.delete(gone.call);
    trimmed = true;
  }
  return row;
}
function render() {
  frame = 0;
  const bottom = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 90;
  if (!records.length) {
    empty();
    return;
  }
  feed.querySelector(".empty")?.remove();
  const visible = records.slice(-limit),
    keep = new Set(visible);
  for (const [row, el] of mounted)
    if (!keep.has(row)) {
      el.remove();
      mounted.delete(row);
    }
  const frag = document.createDocumentFragment();
  for (const r of visible) {
    let el = mounted.get(r);
    if (el && !r.changed) continue;
    const previous = el;
    if (r.kind === "tool") {
      el = node("details", "tool");
      el.open = previous?.open || false;
      el.append(node("summary", "", (r.failed ? "× " : r.done ? "✓ " : "… ") + r.title));
      if (r.text) el.append(node("pre", "", r.text));
      if (r.diff) showDiff(el, r.diff);
    } else {
      el = node("article", "message " + r.kind);
      if (r.kind === "assistant") {
        const label = node("div", "row", "HEALIX");
        label.prepend(node("span", "avatar"));
        el.append(label);
      }
      el.append(node("div", "body", r.text));
    }
    r.changed = false;
    mounted.set(r, el);
    if (previous) previous.replaceWith(el);
    else frag.append(el);
  }
  feed.append(frag);
  if (records.length > limit && !$("older")) {
    const before = button(t("older"), () => {
      const y = scroll.scrollHeight;
      limit += 140;
      mounted.clear();
      feed.replaceChildren();
      render();
      scroll.scrollTop += scroll.scrollHeight - y;
    });
    before.id = "older";
    feed.prepend(before);
  } else if (trimmed && records.length <= limit && !$("recent")) {
    const note = node("small", "", t("recent"));
    note.id = "recent";
    feed.prepend(note);
  }
  if (bottom) scroll.scrollTop = scroll.scrollHeight;
}
function event(e, snapshot = false) {
  if (e.session !== sid || (e.seq && e.seq <= last)) return;
  if (e.seq) last = e.seq;
  const p = e.payload || {};
  switch (e.kind) {
    case "message.user":
      stream = null;
      add({ kind: "user", text: p.text });
      break;
    case "message.delta":
      stream ??= add({ kind: "assistant", text: "" });
      stream.text += p.text || "";
      stream.changed = true;
      break;
    case "message.assistant":
      if (stream) {
        stream.text = p.text;
        stream.changed = true;
        stream = null;
      } else if (p.text) add({ kind: "assistant", text: p.text });
      break;
    case "message.reset":
      if (stream) {
        records.splice(records.indexOf(stream), 1);
        stream = null;
      }
      break;
    case "tool.started":
      tools.set(p.call_id, add({ kind: "tool", title: p.summary || p.tool, call: p.call_id, text: "" }));
      break;
    case "tool.output":
    case "tool.completed":
    case "tool.failed": {
      const item = tools.get(p.call_id) ?? add({ kind: "tool", title: p.tool || p.call_id, text: "" });
      item.text = (item.text + (p.chunk || "")).slice(-64000) || p.preview || p.brief || "";
      item.done = e.kind !== "tool.output";
      item.failed = e.kind === "tool.failed";
      item.diff = p.diff;
      item.changed = true;
      if (item.done) tools.delete(p.call_id);
      break;
    }
    case "task.failed":
      add({ kind: "failure", text: p.error || t("failed") });
      break;
  }
  if (snapshot) return;
  if (e.kind === "client.control") {
    control = p.client === hello.client_id;
    current.controller = p.controller;
    drawChoice();
    sync();
  }
  if (e.kind === "approval.requested" && p.id && !waiting.some((x) => x.id === p.id)) {
    waiting.push(p);
    drawChoice();
    sync();
  }
  if (e.kind === "approval.resolved") {
    waiting = waiting.filter((x) => x.id !== p.id);
    drawChoice();
    sync();
  }
  if (e.kind === "input.requested") {
    question = p;
    drawChoice();
    sync();
  }
  if (e.kind === "input.resolved") {
    question = null;
    drawChoice();
    sync();
  }
  if (e.kind.startsWith("task.") || e.kind.startsWith("session.")) {
    active =
      !["task.completed", "task.failed", "task.cancelled", "task.interrupted"].includes(e.kind) &&
      p.state !== "cancelled";
    sync();
    clearTimeout(refresh);
    refresh = setTimeout(guarded(reload), 180);
  }
  if (!frame) frame = requestAnimationFrame(render);
}
async function attach(id) {
  if (!online || !id) return;
  menu(false);
  const key = ++epoch,
    socket = link,
    old = sid,
    previous = sub;
  control = false;
  attached = false;
  sub = "";
  sid = "";
  question = null;
  waiting = [];
  if (id !== old) {
    draft.value = "";
    delivery = {};
  }
  $("files").close();
  notice();
  drawChoice();
  sync();
  if (previous) await socket.call("event.unsubscribe", { sub: previous });
  if (old && old !== id) await socket.call("session.detach", { session: old });
  if (key !== epoch) return;
  const a = await socket.call("session.attach", {
    session: id,
    mode: "interactive",
    tail: 5000,
    or_readonly: true,
    without_steps: true,
  });
  if (key !== epoch) return;
  sid = id;
  if (delivery.uncertain) notice(t("unknown"));
  current = a.session;
  control = a.mode === "interactive";
  active = a.tasks?.length > 0;
  waiting = a.approvals || [];
  question = a.question;
  resetFeed();
  trimmed = !!a.events_left_out || a.events.length >= 5000;
  for (const item of a.events) event(item, true);
  last = a.seq;
  list();
  render();
  drawChoice();
  sync();
  scroll.scrollTop = scroll.scrollHeight;
  sub = "watch-" + key;
  try {
    await socket.call("event.subscribe", { sub, filter: { session: id }, after: a.seq });
  } catch (error) {
    socket.socket.close();
    throw error;
  }
  if (key !== epoch) return;
  attached = true;
  drawChoice();
  sync();
}
$("take").onclick = guarded(async () => {
  if (!online || !attached || !sid || !confirm(t("confirm"))) return;
  const key = epoch;
  await link.call("session.control", { session: sid, takeover: true }, true);
  if (key === epoch) {
    control = true;
    drawChoice();
    sync();
    draft.focus();
  }
});
$("new").onclick = () => {
  if (!online) return;
  menu(false);
  $("create").reset();
  $("cwd").value = current?.workspace || "";
  $("dialog").showModal();
  $("sessionName").focus();
};
$("create").onsubmit = guarded(async (e) => {
  e.preventDefault();
  if (!online || hello.role !== "operator") return;
  const send = e.target.querySelector(".primary");
  if (send.disabled) return;
  send.disabled = true;
  try {
    const entry = await link.create({
      name: $("sessionName").value.trim(),
      cwd: $("cwd").value.trim() || undefined,
    });
    $("dialog").close();
    await reload();
    await attach(entry.id);
    draft.focus();
  } catch (err) {
    $("dialog").close();
    throw err;
  } finally {
    send.disabled = false;
  }
});
draft.oninput = sync;
draft.oncompositionstart = () => {
  composing = true;
};
draft.oncompositionend = () => {
  composing = false;
};
draft.onkeydown = (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !composing && e.keyCode !== 229) {
    e.preventDefault();
    if (!$("send").disabled) $("compose").requestSubmit();
  }
};
$("compose").onsubmit = guarded(async (e) => {
  e.preventDefault();
  if (!canAct() || composing || $("send").disabled) return;
  const prompt = draft.value.trim();
  // Changing sessions discards this object. A late reply cannot clear
  // the next draft, even after switching back to the same session.
  const attempt = (delivery = { pending: true });
  notice();
  sync();
  draft.focus();
  try {
    await link.submit({ session: sid, prompt, join: active && hello.capabilities.includes("tasks.join") });
    if (attempt === delivery) draft.value = "";
  } catch (err) {
    attempt.uncertain = !online;
    throw err;
  } finally {
    attempt.pending = false;
    if (attempt === delivery) sync();
  }
});
$("stop").onclick = guarded(async () => {
  if (canAct()) await link.call("session.interrupt", { session: sid }, true);
});
$("language").onclick = () => {
  lang = lang === "ko" ? "en" : "ko";
  translate();
  list();
  drawChoice();
  if (!records.length) empty();
  sync();
};
// The cookie reaches every program on this host, whatever its port. This half
// of the login stays with this origin and this tab.
const KEY = "healix.key";
let key = "";
try {
  key = sessionStorage.getItem(KEY) || "";
} catch {
  // Storage is off. The login lasts until a reload.
}
function keep(value) {
  key = value;
  try {
    if (value) sessionStorage.setItem(KEY, value);
    else sessionStorage.removeItem(KEY);
  } catch {}
}
function post(path) {
  const headers = { "X-Healix-Key": key };
  return fetch(path, { method: "POST", headers, redirect: "error", signal: AbortSignal.timeout(10000) });
}
function signIn(message = "") {
  notice();
  $("workspace").hidden = true;
  $("auth").hidden = false;
  $("error").textContent = message && t(message);
  $("code").focus();
}
let poll;
function lock() {
  online = false;
  sub = "";
  attached = false;
  control = false;
  epoch++;
  clearTimeout(refresh);
  clearInterval(poll);
  $("dialog").close();
  $("files").close();
  menu(false);
  drawChoice();
  sync();
  list();
}
function connect() {
  clearTimeout(reconnect);
  if (!key) return signIn();
  const old = link,
    used = key;
  const socket = new Wire(
    used,
    (e, id) => {
      if (link === socket && online && id === sub) event(e);
    },
    async () => {
      if (socket !== link) return;
      lock();
      notice(t("offline"));
      // A socket does not say why it was refused.
      const refused = await post("/session").then(
        (r) => r.status === 401,
        () => false,
      );
      // Somebody may have signed in again while this was asked.
      if (socket !== link || used !== key) return;
      if (refused) {
        keep("");
        return signIn("ended");
      }
      if (++failures > 5) return signIn("offline");
      reconnect = setTimeout(connect, Math.min(5000, 500 * 2 ** failures));
    },
  );
  link = socket;
  old?.socket.close();
  socket
    .hello()
    .then(async (info) => {
      if (link !== socket) return;
      if (info.protocol !== 1 || (hello && hello.server_id !== info.server_id)) {
        $("error").textContent = t(info.protocol !== 1 ? "incompatible" : "identity");
        link = null;
        socket.socket.close();
        lock();
        $("workspace").hidden = true;
        $("auth").hidden = false;
        return;
      }
      hello = info;
      online = true;
      failures = 0;
      $("host").textContent = info.hostname;
      $("workspace").hidden = false;
      $("auth").hidden = true;
      notice();
      sync();
      await reload();
      if (socket !== link || !online) return;
      if (sid && sessions.some((s) => s.id === sid)) await attach(sid);
      else {
        sid = "";
        current = null;
        resetFeed();
        empty();
        sync();
      }
      poll = setInterval(() => {
        if (!document.hidden && online) guarded(reload)();
      }, 15000);
    })
    .catch(() => socket.socket.close());
}
$("login").onsubmit = async (e) => {
  e.preventDefault();
  const code = $("code").value.trim();
  $("code").value = "";
  try {
    const res = await fetch("/login", { method: "POST", body: code, redirect: "error" });
    if (!res.ok) throw Error();
    keep(await res.text());
    failures = 0;
    $("error").textContent = "";
    connect();
  } catch {
    $("error").textContent = t("invalid");
  }
};
$("logout").onclick = async () => {
  // Without the key nobody can use what the server may still remember.
  const done = post("/logout").catch(() => {});
  keep("");
  link = null;
  lock();
  await done;
  location.replace("/");
};
window.addEventListener("pagehide", () => {
  link?.socket.close();
});
connect();
