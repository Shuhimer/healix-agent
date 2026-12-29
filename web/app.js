import { layout } from "./layout.js";
import { completion } from "./completion.js";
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
function translate() {
  document.documentElement.lang = lang;
  for (const el of document.querySelectorAll('[data-part="language"]'))
    el.textContent = lang === "ko" ? "EN" : "한국어";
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
function menu(open) {
  $("workspace").classList.toggle("menu", open);
  $("menu").setAttribute("aria-expanded", String(open));
  $("desk").inert = open;
  if (open) $("close").focus();
}

$("close").onclick = $("scrim").onclick = () => {
  menu(false);
  desk.cancelSplit?.();
  $("menu").focus();
};
document.onkeydown = (e) => {
  if (e.key === "Escape") {
    menu(false);
    desk.cancelSplit?.();
  }
};
for (const e of document.querySelectorAll("[data-dismiss]")) e.onclick = () => e.closest("dialog").close();
$("files").onclose = () => {
  if (!$("files").open) $("diff").replaceChildren();
};
let live = new Map(),
  recent = [],
  recentAt = 0,
  pageSize = 100,
  generation = 0,
  pendingList = 0,
  stale = false,
  mode = "";
function working(s) {
  return s.tasks > (s.tasks_queued || 0);
}
function group(s) {
  if (!live.has(s.id)) return "";
  if (s.approvals || ["waiting_for_input", "waiting_for_approval"].includes(s.state)) return "waiting";
  if (s.processes || s.agents || working(s) || s.state === "running") return "busy";
  return "connectedOnly";
}
function list() {
  const term = $("search").value.toLocaleLowerCase();
  const scope = $("scope").value;
  const entries = sessions.filter((s) => {
    if (scope !== "all" && (scope === "live" ? !live.has(s.id) : scope !== group(s))) return false;
    return !term || (s.name + " " + s.workspace + " " + s.id).toLocaleLowerCase().includes(term);
  });
  $("count").textContent = entries.length;
  const coverage = !online || stale
    ? t("stale")
    : hello.capabilities.includes("live_sessions")
      ? t("live") + " · " + live.size
      : t("legacyList");
  const caption = mode ? t(mode) + " — " + coverage : coverage;
  if ($("coverage").textContent !== caption) $("coverage").textContent = caption;
  const focusedItem = document.activeElement;
  const frag = document.createDocumentFragment();
  let restore;
  for (const s of entries.slice(0, pageSize)) {
    const row = node("div", "entry");
    row.dataset.id = s.id;
    const item = button("", guarded(() => attach(s.id)), "session");
    item.setAttribute("aria-current", String(s.id === focused));
    item.disabled = !online;
    const state = group(s);
    const name = seen(s.name || s.id);
    const detail = [seen(s.workspace), s.id.slice(-8)];
    if (state && s.controller) detail.push(t("controller") + " " + seen(s.controller));
    if (s.agents) detail.push(t("agents") + " " + s.agents);
    item.title = detail.join(" · ");
    const label = state ? t(state) : s.updated_at?.slice(0, 10) || t("history");
    item.append(
      node("span", "dot " + (state === "waiting" ? "wait" : state)),
      node("b", "", name),
      node("small", "", (s.auto_approve ? t("auto") + " · " : "") + label + " · " + (seen(s.workspace).split(/[\\/]/).pop() || s.id.slice(-8))),
      node("small", "", detail.slice(1).join(" · ")),
    );
    row.append(item);
    if (!tabs.has(s.id) && hello?.role === "operator") {
      const watch = button(t("view"), guarded(() => attach(s.id, true)), "watch");
      watch.setAttribute("aria-label", t("view") + " · " + name);
      watch.disabled = !online;
      row.append(watch);
    }
    if (focusedItem?.parentElement?.dataset.id === s.id)
      restore = focusedItem.classList.contains("watch") ? row.lastElementChild : item;
    frag.append(row);
  }
  if (entries.length > pageSize) {
    const more = button(t("more"), () => {
      pageSize += 100;
      list();
      $("sessions").querySelectorAll(".session")[pageSize - 100]?.focus();
    }, "more");
    if (focusedItem?.classList.contains("more")) restore = more;
    frag.append(more);
  }
  $("sessions").replaceChildren(frag);
  restore?.focus({ preventScroll: true });
}
$("scope").onchange = $("search").oninput = () => {
  pageSize = 100;
  $("sessions").scrollTop = 0;
  list();
};
async function reload(full = true) {
  const socket = link,
    key = ++generation;
  pendingList++;
  const supported = hello.capabilities.includes("live_sessions");
  try {
    const next = supported ? await socket.live() : new Map();
    if (socket !== link || !online || key !== generation) return;
    const removed = [...live.keys()].some((id) => !next.has(id));
    if (full || !supported || removed || Date.now() - recentAt >= 15000) {
      const rows = await socket.list();
      if (socket !== link || !online || key !== generation) return;
      recent = rows.filter((s) => s.state !== "archived");
      recentAt = Date.now();
    }
    live = next;
    // Old daemons only have the capped list. Mark its coverage explicitly.
    if (!supported) {
      for (const s of recent)
        if (s.clients || s.processes || working(s) || s.approvals) live.set(s.id, s);
    }
    const order = { waiting: 0, busy: 1, connectedOnly: 2 };
    const rows = [...live.values()].sort((a, b) =>
      order[group(a)] - order[group(b)] || b.updated_at.localeCompare(a.updated_at),
    );
    sessions = [...rows, ...recent.filter((s) => !live.has(s.id))];
    stale = false;
    for (const view of tabs.values()) view.refresh(sessions.find((s) => s.id === view.id));
    list();
    status();
  } catch (err) {
    if (socket !== link || key !== generation) return;
    stale = true;
    list();
    throw err;
  } finally {
    pendingList--;
  }
}
function pollList() {
  if (!document.hidden && online && !pendingList) guarded(() => reload(false))();
}
$("new").onclick = () => {
  if (!online || hello.role !== "operator" || !space()) return;
  menu(false);
  $("create").reset();
  $("cwd").value = tabs.get(focused)?.summary()?.workspace || "";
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
    $("prompt").focus();
  } catch (err) {
    $("dialog").close();
    throw err;
  } finally {
    send.disabled = false;
  }
});
// One transport per login. A pane owns its handlers for its entire lifetime.
// Only the focused pane has the page's original IDs.
let link,
  hello,
  focused = "",
  sessions = [],
  online = false,
  reconnect,
  failures = 0,
  refresh,
  tabsFrame;
const tabs = new Map(),
  closing = new Set();
const template = document.querySelector("main");
template.remove();
for (const el of template.querySelectorAll("[id]")) {
  el.dataset.part = el.id;
  el.removeAttribute("id");
}
const desk = layout($("desk"), t, {
  focus,
  close: guarded(closeTab),
  open: picker,
  newSession: () => $("new").click(),
  visibility: () => queueMicrotask(visibility),
});
function guarded(f) {
  return async (...args) => {
    const socket = link;
    try {
      await f(...args);
    } catch (e) {
      if (socket === link && online) tabs.get(focused)?.notice(e.message || t("unknown"));
    }
  };
}
function picker() {
  if (!online) return;
  if (matchMedia("(max-width:760px)").matches) menu(true);
  else $("search").focus();
}
function status() {
  $("new").disabled = !online || hello?.role !== "operator";
  $("status").textContent = t(online ? "online" : "disconnected");
  $("status").classList.toggle("off", !online);
  scheduleTabs();
}
function scheduleTabs() {
  if (!tabsFrame) tabsFrame = requestAnimationFrame(updateTabs);
}
function updateTabs() {
  cancelAnimationFrame(tabsFrame);
  tabsFrame = 0;
  desk.update(
    [...tabs.values()].map((v) => v.describe()),
    focused,
  );
}
function visibility() {
  const ids = desk.visible();
  for (const v of tabs.values()) v.setVisible(ids.includes(v.id));
}
function focus(id) {
  if (!tabs.has(id)) return;
  for (const el of $("desk").querySelectorAll("[data-part][id]")) el.removeAttribute("id");
  focused = id;
  for (const el of tabs.get(id).element.querySelectorAll("[data-part]")) el.id = el.dataset.part;
  updateTabs();
  desk.show(id);
  visibility();
  list();
}
function space() {
  if (tabs.size < 8) return true;
  tabs.get(focused)?.notice(t("tabsFull"));
  return false;
}
async function attach(id, watch = false) {
  if (!online || !id || closing.has(id)) return;
  menu(false);
  if (tabs.has(id)) return focus(id);
  if (!space()) return;
  tabs.get("")?.dispose();
  tabs.delete("");
  const view = pane(
    id,
    sessions.find((s) => s.id === id),
    watch,
  );
  tabs.set(id, view);
  for (const tab of tabs.values()) tab.trim();
  focus(id);
  translate();
  view.refresh(view.summary());
  try {
    await view.join();
  } catch (err) {
    if (online && tabs.get(id) === view) view.notice(err.message || t("unknown"));
  }
}
async function closeTab(id) {
  const view = tabs.get(id);
  if (!id || !view || (view.dirty() && !confirm(t("discardDraft")))) return;
  const sub = view.dispose();
  tabs.delete(id);
  if (!tabs.size) placeholder();
  else if (id === focused) focus(tabs.keys().next().value);
  else updateTabs();
  if (!online) return;
  const socket = link;
  closing.add(id);
  try {
    if (sub) await socket.call("event.unsubscribe", { sub });
    await socket.call("session.detach", { session: id });
  } catch {
    // Closing this connection also releases any remaining attachment.
    socket.socket.close();
  } finally {
    closing.delete(id);
  }
}
function placeholder() {
  const blank = pane("", null);
  tabs.set("", blank);
  focus("");
  translate();
  blank.refresh();
}
function clearTabs() {
  for (const view of tabs.values()) view.dispose();
  tabs.clear();
  sessions = [];
  recent = [];
  live.clear();
  mode = "";
  $("scope").value = "all";
  pageSize = 100;
  desk.reset();
  $("diff").replaceChildren();
  $("create").reset();
  $("search").value = "";
  placeholder();
}
document.addEventListener("visibilitychange", () => {
  for (const v of tabs.values()) v.rearm();
  if (poll) pollList();
});
window.addEventListener("beforeunload", (e) => {
  if ([...tabs.values()].some((v) => v.dirty())) {
    e.preventDefault();
    e.returnValue = true;
  }
});
function pane(sid, summary, watch = false) {
  const element = template.cloneNode(true);
  element.dataset.session = sid;
  const $ = (id) =>
    element.querySelector('[data-part="' + id + '"]') ||
    (["new", "files", "diff"].includes(id) ? document.getElementById(id) : null);
  function bind(el, id) {
    el.dataset.part = id;
    if (sid === focused) el.id = id;
  }

  function notice(s = "") {
    $("notice").textContent = s;
    $("notice").hidden = !s;
  }
  let sub = "",
    current = summary,
    active = false,
    running = "",
    preferred = "queue",
    control = false,
    observe = watch || hello?.role === "observer";
  let visible = false,
    unread = false,
    savedTop,
    disposed = false;
  let last = 0,
    waiting = [],
    question,
    stream,
    attached = false,
    epoch = 0,
    delivery = {},
    composing = false;
  const feed = $("feed"),
    scroll = $("scroll"),
    draft = $("prompt"),
    choice = $("busyChoice"),
    decision = $("decision");
  scroll.onscroll = () => {
    if (visible) savedTop = scroll.scrollTop;
  };
  function canAct() {
    return !disposed && visible && online && attached && control && !!sid && hello?.role === "operator";
  }
  const dialog = document.getElementById("autoDialog");
  const method = "session.auto_approve";
  let review, changing = false;
  function cancelReview() {
    if (!review) return;
    review = null;
    dialog.onclose = null;
    dialog.querySelector("[data-confirm]").onclick = null;
    dialog.close();
  }
  function syncAuto() {
    const scope = current?.auto_approve;
    const allowed = canAct() && hello.capabilities.includes(method);
    if (!allowed || scope) cancelReview();
    $("auto").hidden = !allowed || !!scope;
    $("auto").disabled = changing;
    $("autoStatus").hidden = !scope;
    $("autoOff").hidden = !allowed || !scope;
    $("autoOff").disabled = changing;
    if (!scope) return;
    const details = [t("auto"), t("autoFiles")];
    if (scope.cargo) details.push("Cargo");
    if (scope.node) details.push("npm");
    if (scope.reject) details.push(t("autoReject"));
    details.push(
      scope.minutes ? Math.ceil(scope.remaining_secs / 60) + " " + t("autoMinutes") : t("autoTask"),
      t("autoUses") + " " + scope.uses,
    );
    const badge = $("autoStatus").firstElementChild;
    const text = details.join(" · ");
    if (badge.textContent !== text) badge.textContent = text;
  }
  async function changeScope(action, options = {}) {
    if (changing || !canAct()) return;
    const key = epoch;
    changing = true;
    syncAuto();
    try {
      const row = await link.call(method, { session: sid, action, ...options }, true);
      if (key === epoch && canAct() && row.id === sid) current = row;
    } finally {
      changing = false;
      sync();
      if (key === epoch) guarded(reload)();
    }
  }
  $("autoOff").onclick = guarded(() => changeScope("off"));
  $("auto").onclick = guarded(async () => {
    if (!canAct() || dialog.open || current.auto_approve || !hello.capabilities.includes(method)) return;
    // A response belongs only to this dialog opening, pane and connection.
    const ticket = (review = {});
    const confirm = dialog.querySelector("[data-confirm]");
    const field = (id) => dialog.querySelector("#" + id);
    const cargo = field("cargo"), npm = field("node"), reject = field("reject"), minutes = field("minutes");
    cargo.checked = npm.checked = reject.checked = false;
    cargo.disabled = npm.disabled = confirm.disabled = true;
    minutes.value = "0";
    field("autoTarget").textContent = "";
    field("isolation").textContent = t("autoChecking");
    dialog.onclose = () => {
      if (!dialog.open) cancelReview();
    };
    dialog.showModal();
    try {
      const preview = await link.call(method, { session: sid, action: "preview" }, true);
      if (review !== ticket || !dialog.open || !canAct()) return;
      if (!preview.token || !preview.workspace) throw new Error();
      field("autoTarget").textContent = [
        t("host") + " · " + seen(hello.hostname) + " (" + seen(location.host) + ")",
        t("session") + " · " + seen(preview.name) + " (" + seen(sid) + ")",
        t("cwd") + " · " + seen(preview.workspace),
      ].join("\n");
      field("isolation").textContent = t(preview.commands ? "autoIsolated" : "autoFilesOnly");
      cargo.disabled = !(preview.commands && preview.cargo);
      npm.disabled = !(preview.commands && preview.node);
      confirm.disabled = false;
      confirm.onclick = guarded(async () => {
        if (review !== ticket || !dialog.open || !canAct()) return;
        cancelReview();
        await changeScope("enable", {
          token: preview.token,
          cargo: cargo.checked && !cargo.disabled,
          node: npm.checked && !npm.disabled,
          minutes: Number(minutes.value),
          reject: reject.checked,
        });
      });
    } catch {
      if (review === ticket) field("isolation").textContent = t("autoError");
    }
  });
  function updateTask(id) {
    if (running !== id) choice.value = preferred;
    running = id;
    active = !!id;
  }
  choice.onchange = () => sync();
  function sync() {
    syncAuto();
    const view = !canAct();
    $("release").hidden = view;
    if (!visible || !attached || waiting.length || question) commands.reset();
    scheduleTabs();
    $("access").hidden = !sid || !view || !online || !attached;
    $("access").firstElementChild.textContent =
      t("readonly") + (current?.controller ? " · " + t("controller") + " " + current.controller : "");
    $("take").hidden = hello?.role !== "operator";
    $("changes").disabled = !online || !sid;
    $("bottom").hidden = !sid;
    draft.disabled = view;
    draft.readOnly = !!delivery.pending;
    $("send").disabled =
      view || !!delivery.pending || !draft.value.trim() || !!question || waiting.length > 0;
    $("stop").hidden = !active || view;
    choice.hidden = !active || view || !!question || !!waiting.length;
    choice.disabled = choice.hidden || !!delivery.pending;
    if (choice.hidden) choice.value = preferred;
    const guarded = running && hello?.capabilities.includes("tasks.busy_actions");
    for (const item of choice.options) {
      item.disabled = item.value === "join" ? !hello?.capabilities.includes("tasks.join")
        : item.value !== "queue" && !guarded;
    }
    draft.placeholder = t(active && choice.value === "join" ? "join" : "message");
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
  function gitStatus(parent, key) {
    const report = node("section");
    report.setAttribute("role", "status");
    const read = button(t("gitStatus"), async () => {
      const stillOpen = () =>
        online && key === epoch && sid === focused && $("files").open && parent.contains(read);
      if (!stillOpen()) return;
      read.disabled = true;
      report.textContent = t("gitReading");
      let status;
      try {
        status = await link.call("workspace.status", { session: sid });
      } catch {
        // Missing Git, a non-repository and sandbox refusal never imply a clean tree.
      }
      if (!stillOpen()) return;
      read.disabled = false;
      if (!status?.git || !Array.isArray(status.changes)) {
        report.textContent = t("gitUnavailable");
        return;
      }
      report.replaceChildren(said("p", [status.root, status.branch].filter(Boolean).join(" · ")));
      report.append(said("pre", status.changes.join("\n") || t("gitClean")));
      if (status.changes.length >= 200) report.append(node("p", "cut", t("gitLimit")));
    });
    parent.append(read, report);
  }
  $("changes").onclick = guarded(async () => {
    const key = epoch;
    const files = await link.call("session.changes", { session: sid });
    if (key !== epoch || sid !== focused || disposed || !online || $("files").open) return;
    const diff = $("diff");
    diff.replaceChildren(said("p", [current?.name, sid].filter(Boolean).join(" · ")));
    if (hello.capabilities.includes("workspaces")) gitStatus(diff, key);
    diff.append(node("h3", "", t("sessionDiff") + " · " + files.length));
    const states = new Map([["created", "fileAdded"], ["changed", "fileModified"], ["deleted", "fileDeleted"]]);
    for (const f of files) {
      const block = node("details");
      block.open = files.length === 1;
      block.append(said("summary", t(states.get(f.state) ?? "changes") + " · " + f.path));
      if (f.changed_since) block.append(node("p", "cut", t("fileExternal")));
      const render = () => {
        if (block.open && !block.querySelector("pre")) showDiff(block, f.diff || t("empty"));
      };
      block.ontoggle = render;
      render();
      diff.append(block);
    }
    if (!files.length) diff.append(node("p", "", t("empty")));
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
    return !!shown && !sending && visible && !document.hidden && performance.now() - since >= PAUSE;
  }
  function rearm() {
    // Nobody read it while the tab was behind another.
    since = performance.now();
    arm();
  }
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
      bind(input, "answer");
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
      bind(actions.firstChild, "deny");
      bind(actions.lastChild, "approve");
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
    trim();
    return row;
  }
  function trim() {
    const budget = Math.floor(12000 / Math.max(1, tabs.size));
    if (records.length > budget) {
      for (const gone of records.splice(0, records.length - budget + 100)) {
        if (gone.call) tools.delete(gone.call);
        if (gone === stream) stream = null;
        mounted.get(gone)?.remove();
        mounted.delete(gone);
      }
      trimmed = true;
    }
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
      bind(before, "older");
      feed.prepend(before);
    } else if (trimmed && records.length <= limit && !$("recent")) {
      const note = node("small", "", t("recent"));
      bind(note, "recent");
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
    if (e.kind === "approval.scope_ended") {
      current.auto_approve = null;
      sync();
    }
    if (e.kind === "client.control") {
      cancelReview();
      commands.reset();
      control = p.client === hello.client_id;
      observe = !control;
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
      if (e.kind.startsWith("task.")) {
        // A queued task or the end of an input that joined the active
        // task does not change the target of a busy action.
        const id = e.task || p.id;
        if (id && ["running", "waiting_for_input", "waiting_for_approval"].includes(p.state)) {
          updateTask(id);
        } else if (id === running && ["completed", "failed", "interrupted", "cancelled", "paused"].includes(p.state)) {
          updateTask("");
        }
      }
      sync();
      clearTimeout(refresh);
      refresh = setTimeout(guarded(reload), 180);
    }
    if (visible && !frame) frame = requestAnimationFrame(render);
    if (!visible && !unread && ["message.assistant", "task.failed", "task.completed"].includes(e.kind)) {
      unread = true;
      scheduleTabs();
    }
  }
  async function join() {
    if (!sid || !online || disposed) return;
    const socket = link,
      key = ++epoch;
    notice();
    const a = await socket.call("session.attach", {
      session: sid,
      mode: observe ? "read_only" : "interactive",
      tail: 5000,
      or_readonly: true,
      without_steps: true,
    });
    if (key !== epoch) return;
    current = a.session;
    control = a.mode === "interactive";
    observe = !control;
    preferred = a.while_busy !== "queue" && hello.capabilities.includes("tasks.join") ? "join" : "queue";
    choice.value = preferred;
    updateTask(a.running_task ?? a.tasks?.find((row) =>
      ["running", "waiting_for_input", "waiting_for_approval"].includes(row.state))?.id ?? "");
    waiting = a.approvals || [];
    question = a.question;
    resetFeed();
    trimmed = !!a.events_left_out || a.events.length >= 5000;
    for (const item of a.events) event(item, true);
    last = a.seq;
    list();
    if (visible) render();
    drawChoice();
    sync();
    scroll.scrollTop = scroll.scrollHeight;
    sub = crypto.randomUUID();
    try {
      await socket.call("event.subscribe", { sub, filter: { session: sid }, after: a.seq });
    } catch (error) {
      socket.socket.close();
      throw error;
    }
    if (key !== epoch) return;
    if (delivery.uncertain) await checkReceipt(socket, delivery);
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
      observe = false;
      control = true;
      drawChoice();
      sync();
      draft.focus();
    }
  });
  $("theme").onclick = () => {
    const d = document.documentElement.dataset;
    d.theme = d.theme === "dark" ? "light" : "dark";
  };
  $("menu").onclick = () => menu(true);
  $("release").onclick = guarded(async () => {
    if (!canAct()) return;
    const key = epoch;
    await link.call("session.release", { session: sid }, true);
    if (epoch !== key) return;
    commands.reset();
    observe = true;
    control = false;
    drawChoice();
    sync();
  });
  const commands = completion({
    draft,
    form: $("compose"),
    t,
    context: () =>
      sid && visible
        ? {
            sid,
            link,
            hello,
            online: online && attached && !disposed,
            canAct: canAct() && !delivery.pending && !waiting.length && !question,
          }
        : null,
    async action(name, text) {
      if (!visible || disposed || !online || !attached) return false;
      if (name === "sessions") return picker();
      if (name === "changes") return $("changes").click();
      if (!canAct()) return false;
      if (name === "new") return $("new").click();
      if (name === "stop") return link.call("session.interrupt", { session: sid }, true);
      if (name === "send" && text && !question && !waiting.length && !delivery.pending) return send(text);
      return false;
    },
  });
  draft.oninput = () => {
    sync();
    if (!composing) commands.input();
  };
  draft.oncompositionstart = () => {
    composing = true;
    commands.reset();
  };
  draft.oncompositionend = () => {
    composing = false;
    commands.input();
  };
  draft.onkeydown = (e) => {
    if (!e.isComposing && !composing && e.keyCode !== 229 && commands.key(e)) {
      e.preventDefault();
      return;
    }
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !composing && e.keyCode !== 229) {
      e.preventDefault();
      if (!$("send").disabled) $("compose").requestSubmit();
    }
  };
  $("compose").onsubmit = guarded(async (e) => {
    e.preventDefault();
    if (!canAct() || composing || $("send").disabled) return;
    const prompt = draft.value.trim();
    const key = epoch;
    if (await commands.submit(prompt)) return;
    if (key === epoch && canAct() && !$("send").disabled && draft.value.trim() === prompt) await send(prompt);
  });
  function received(attempt, row) {
    if (row?.id !== attempt.task || row.session !== attempt.session) return false;
    if (attempt === delivery) {
      attempt.uncertain = false;
      if (draft.value === attempt.input) draft.value = "";
      attempt.input = "";
    }
    return true;
  }

  // A missing row can race a delayed write. Only a positive match is a receipt.
  async function checkReceipt(socket, attempt) {
    const key = epoch;
    const row = await socket.call("task.get", { id: attempt.task }).catch(() => null);
    if (key !== epoch || socket !== link || attempt !== delivery) return;
    notice(received(attempt, row) ? t("received") : t("unknown") + " " + attempt.task);
  }

  async function send(prompt) {
    if (delivery.uncertain && delivery.input.trim() === draft.value.trim() && !confirm(t("duplicate"))) return false;
    const action = active ? choice.value : "queue";
    const target = running;
    if (action === "interrupt" && !confirm(t("busyConfirm"))) return false;
    if (action === "fork" && !space()) return false;
    const request = crypto.randomUUID();
    const socket = link, key = epoch;
    const attempt = (delivery = { pending: true, input: draft.value, session: sid, task: "tsk_" + request });
    let submitting = false;
    notice();
    sync();
    draft.focus();
    try {
      if (action === "fork" || action === "interrupt") {
        if (!target || !hello.capabilities.includes("tasks.busy_actions")) return false;
        const args = { session: sid, expected_task: target };
        const result = await socket.call("session." + action, args, true);
        // Never continue a multi-step action across a disconnect or control loss.
        if (key !== epoch || socket !== link || !canAct() || question || waiting.length) return false;
        if (action === "fork") {
          if (!result.id || result.id === sid) throw new Error();
          attempt.session = result.id;
        } else if (result.task !== target) throw new Error();
      }
      const body = { session: attempt.session, prompt };
      if (hello.capabilities.includes("tasks.join")) body.join = action === "join";
      submitting = true;
      const row = await socket.submit(body, request);
      if (!received(attempt, row)) throw new Error();
      if (action === "fork" && key === epoch && focused === sid && canAct()) await attach(attempt.session);
    } catch (err) {
      if (!submitting || err.refused) {
        attempt.input = "";
        if (attempt === delivery) notice(err.message || t("unknown"));
      } else {
        attempt.uncertain = true;
        if (online && socket === link) await checkReceipt(socket, attempt);
      }
      return false;
    } finally {
      attempt.pending = false;
      if (!submitting) attempt.input = "";
      if (attempt === delivery) {
        choice.value = preferred;
        sync();
      }
    }
  }
  $("stop").onclick = guarded(async () => {
    if (canAct()) await link.call("session.interrupt", { session: sid }, true);
  });
  $("language").onclick = () => {
    lang = lang === "ko" ? "en" : "ko";
    translate();
    list();
    for (const view of tabs.values()) view.translate();
  };
  function disconnect() {
    attached = control = false;
    epoch++;
    sub = "";
    commands.reset();
    drawChoice();
    sync();
    if (sid === focused) $("files").close();
    notice(t("offline"));
  }
  return {
    id: sid,
    element,
    join,
    disconnect,
    notice,
    rearm,
    trim,
    summary: () => current,
    dirty: () => !!(draft.value || delivery.pending || typed.size),
    describe: () => ({
      id: sid,
      element,
      name: seen(current?.name || sid),
      unread,
      approvals: waiting.length + Number(!!question),
      readonly: !control,
      state: (current?.auto_approve ? t("auto") + " · " : "") + t(
        !attached ? "disconnected" : waiting.length || question ? "waiting" : active ? "busy" : "idle",
      ),
    }),
    refresh(row) {
      if (row) {
        current = row;
        // A list read can predate the latest event and cannot identify the
        // task. Once attached, trust the snapshot and the ordered event feed.
        if (!attached) active = working(row);
      }
      sync();
    },
    translate() {
      commands.reset();
      drawChoice();
      if (!records.length) empty();
      sync();
    },
    receive(id, e) {
      if (sub && sub === id) event(e);
    },
    setVisible(next) {
      feed.setAttribute("aria-live", sid === focused ? "polite" : "off");
      if (visible === next) return;
      visible = next;
      if (next) {
        unread = false;
        render();
        scroll.scrollTop = savedTop ?? scroll.scrollHeight;
      } else {
        cancelAnimationFrame(frame);
        frame = 0;
        commands.reset();
      }
      drawChoice();
      rearm();
      sync();
    },
    dispose() {
      const previous = sub;
      disposed = true;
      disconnect();
      clearTimeout(arming);
      resetFeed();
      element.remove();
      return previous;
    },
  };
}
placeholder();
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
  if (message === "ended") clearTabs();
  $("workspace").hidden = true;
  $("auth").hidden = false;
  $("error").textContent = message && t(message);
  $("code").focus();
}
let poll;
function lock() {
  online = false;
  for (const view of tabs.values()) view.disconnect();
  clearTimeout(refresh);
  clearInterval(poll);
  poll = null;
  $("dialog").close();
  $("files").close();
  menu(false);
  status();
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
      if (link === socket && online) tabs.get(e.session)?.receive(id, e);
    },
    async () => {
      if (socket !== link) return;
      lock();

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
        clearTabs();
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
      status();
      const infoMode = await socket.call("daemon.info").catch(() => null);
      if (socket !== link || !online) return;
      mode = infoMode?.mode === "daemon" || infoMode?.mode === "standalone" ? infoMode.mode : "";
      await reload();
      if (socket !== link || !online) return;
      const pending = [...tabs.values()].sort((a, b) => Number(b.id === focused) - Number(a.id === focused));
      async function resume() {
        while (pending.length && socket === link && online) {
          const tab = pending.shift();
          if (!tab.id) tab.translate();
          else if (sessions.some((s) => s.id === tab.id)) {
            try {
              await tab.join();
            } catch (e) {
              if (socket === link && online) tab.notice(e.message || t("unknown"));
            }
          } else tab.notice(t("unavailableTab"));
        }
      }
      await Promise.all([resume(), resume()]);
      if (socket !== link || !online) return;
      poll = setInterval(pollList, info.capabilities.includes("live_sessions") ? 2000 : 15000);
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
  clearTabs();
  await done;
  location.replace("/");
};
window.addEventListener("pagehide", () => {
  link?.socket.close();
});
connect();
