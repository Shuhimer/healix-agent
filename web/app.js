import { settings, snapshot as modeSnapshot } from "./settings.js";
import { activity as sessionActivity, denial, timeline } from "./feed.js";
import { layout, inbox } from "./layout.js";
import { completion, imageDraft } from "./completion.js";
import { Wire } from "./wire.js";
import { markdown } from "./markdown.js";
import { seen } from "./text.js";
const $ = (id) => document.getElementById(id);
const words = await fetch("/words.json", { cache: "no-store" }).then((r) => r.json());
const terminalCommands = { en: JSON.parse(words.en.terminalCommands), ko: JSON.parse(words.ko.terminalCommands) };
const preferences = history.state?.healix;
let lang = ["en", "ko"].includes(preferences?.lang)
  ? preferences.lang : navigator.language.startsWith("ko") ? "ko" : "en";
function saveAppearance() {
  try {
    history.replaceState({ healix: {lang, theme: document.documentElement.dataset.theme} }, "");
  } catch {
    // A blocked history write does not prevent switching appearance.
  }
}
const t = (k) => words[lang][k] ?? k;
const icons = {
  image: "M3 4h18v16H3zM3 16l5-5 5 5 3-3 5 5M16 8h1v1h-1z",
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
document.documentElement.dataset.theme = ["dark", "light"].includes(preferences?.theme)
  ? preferences.theme : matchMedia("(prefers-color-scheme:dark)").matches ? "dark" : "light";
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
// The reader owns no actions against a session. Its contents are discarded
// on close, including when a decision or the connection changes.
const reader = $("reader"), content = $("readerContent");
let owner = null;
function openReader(title, element, rearm) {
  if (reader.open) return;
  $("readerTitle").textContent = title;
  content.replaceChildren(element);
  owner = rearm;
  reader.showModal();
  for (const view of tabs.values()) view.rearm();
}
reader.onclose = () => {
  if (reader.open) return;
  content.replaceChildren();
  owner = null;
  for (const view of tabs.values()) view.rearm();
};
function expandText(label, source, rearm) {
  const control = button(t("expand"), () => {
    openReader(t(label), node("pre", "", source.textContent), rearm);
  }, "expand-text");
  control.dataset.t = "expand";
  return control;
}
function codeControls(pre, lines) {
  const code = pre.querySelector("code");
  const actions = node("div", "code-actions");
  const copy = button(t("copyCode"), async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      copy.textContent = t("copied");
    } catch { copy.textContent = t("copyFallback"); }
  });
  copy.dataset.t = "copyCode";
  actions.append(copy, expandText("codeBlock", code));
  if (lines >= 32 || code.textContent.length > 4000) {
    const block = node("details", "long-code");
    block.append(node("summary", "", t("codeBlock") + " · " + lines.toLocaleString(lang) + " " + t("lines")));
    pre.replaceWith(block);
    block.append(actions, pre);
  } else pre.before(actions);
}
function timeSince(date) {
  const elapsed = Date.now() - Date.parse(date);
  return elapsed >= 0 ? Math.floor(elapsed / 1000) + " s" : "";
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
  if (e.isComposing) return;
  if (e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey && online && !document.querySelector("dialog[open]")) {
    if (e.code === "KeyJ") {
      e.preventDefault();
      menu(false);
      attention.open();
    } else if (e.code === "KeyG" && focused) {
      e.preventDefault();
      menu(false);
      $("findToggle").click();
    } else if (e.code === "KeyK") {
      e.preventDefault();
      picker();
      $("search").focus();
    }
  }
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
  historyQuery = "",
  historyCursor = null,
  searchTimer,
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
const favorites = new Set();
const visited = new Set();
const historyScopes = new Set(["all", "recovery", "projects", "completed", "failed"]);
const outcomes = { completed: "activityDone", failed: "activityFailed" };
function latestState(s) {
  return tabs.get(s.id)?.outcome() || s.last_task_state;
}
function problem(row) {
  const reason = row?.recovery_reason;
  if (!reason) return "";
  return ["transcript_missing", "transcript_invalid", "transcript_access"].includes(reason)
    ? t(reason) : t("recoveryRequired");
}
function list() {
  const term = $("search").value.toLocaleLowerCase();
  const scope = $("scope").value;
  const entries = sessions.filter((s) => {
    if (scope === "recovery") {
      if (!s.recovery_reason) return false;
    } else if (scope === "favorites") {
      if (!favorites.has(s.id)) return false;
    } else if (scope === "recent") {
      if (!visited.has(s.id)) return false;
    } else if (scope === "unread") {
      if (!tabs.get(s.id)?.describe().unread) return false;
    } else if (Object.hasOwn(outcomes, scope)) {
      if (latestState(s) !== scope || working(s)) return false;
    } else if (scope !== "all" && scope !== "projects" && (scope === "live" ? !live.has(s.id) : scope !== group(s))) return false;
    return !term || [s.name, s.title, s.workspace, s.id].some(value => value?.toLocaleLowerCase().includes(term));
  });
  if (scope === "projects") entries.sort((a,b) => (a.workspace || "").localeCompare(b.workspace || ""));
  if (scope === "recent") {
    const order = new Map([...visited].map((id,i) => [id,i]));
    entries.sort((a,b) => order.get(b.id) - order.get(a.id));
  }
  const moreHistory = historyScopes.has(scope) && historyQuery === $("search").value && historyCursor;
  $("count").textContent = entries.length + (moreHistory ? "+" : "");
  const coverage = !online || stale
    ? t("stale")
    : hello.capabilities.includes("live_sessions")
      ? t("live") + " · " + live.size
      : t("legacyList");
  const caption = mode ? t(mode) + " — " + coverage : coverage;
  if ($("coverage").textContent !== caption) $("coverage").textContent = caption;
  const focusedItem = document.activeElement;
  const frag = document.createDocumentFragment();
  let restore, project;
  if (!entries.length && !moreHistory) frag.append(node("p", "no-sessions", t("noSessions")));
  for (const s of entries.slice(0, pageSize)) {
    if (scope === "projects" && project !== s.workspace) {
      project = s.workspace;
      const heading = node("h3", "project-name", seen(project || t("cwd")));
      heading.title = heading.textContent;
      frag.append(heading);
    }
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
    const outcome = outcomes[latestState(s)];
    const label = problem(s) || (outcome && (!state || state === "connectedOnly") ? t(outcome)
      : state ? t(state) : s.updated_at?.slice(0, 10) || t("history"));
    if (tabs.get(s.id)?.describe().unread) detail.push(t("tabUnread"));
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
    const favorite = button(favorites.has(s.id) ? "★" : "☆", () => {
      if (!favorites.delete(s.id)) favorites.add(s.id);
      remember();
      list();
    }, "favorite");
    favorite.setAttribute("aria-pressed", String(favorites.has(s.id)));
    favorite.setAttribute("aria-label", t("favorites") + " · " + name);
    row.append(favorite);
    if (hello?.role === "operator") {
      const manage = button("…", () => manageSession(s), "manage");
      manage.title = t("manageSession") + " · " + name;
      manage.setAttribute("aria-label", manage.title);
      manage.setAttribute("aria-haspopup", "dialog");
      manage.disabled = !canManage(s);
      row.append(manage);
    }
    if (focusedItem?.parentElement?.dataset.id === s.id)
      restore = focusedItem.classList.contains("manage") ? row.querySelector(".manage") || item
        : focusedItem.classList.contains("favorite") ? favorite
        : focusedItem.classList.contains("watch") ? row.querySelector(".watch") || item : item;
    frag.append(row);
  }
  if (entries.length > pageSize || moreHistory) {
    const more = button(t("more"), guarded(async () => {
      const count = Math.min(pageSize, entries.length);
      if (entries.length > pageSize) {
        pageSize += 100;
        list();
      } else if (online && moreHistory) {
        more.disabled = true;
        try {
          await reload(true, moreHistory);
        } finally {
          more.disabled = false;
        }
      }
      if ($("sessions").contains(document.activeElement))
        $("sessions").querySelectorAll(".session")[count]?.focus();
    }), "more");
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
  clearTimeout(searchTimer);
  if (hello?.capabilities.includes("session_pages") && historyScopes.has($("scope").value)) {
    // Typing filters known sessions immediately, then searches older history.
    searchTimer = setTimeout(() => { if (online) guarded(reload)(); }, 160);
  }
};
async function reload(full = true, cursor) {
  const socket = link,
    key = ++generation;
  pendingList++;
  const revisions = new Map([...tabs.values()].map(view => [view, view.revision()]));
  const supported = hello.capabilities.includes("live_sessions");
  try {
    const next = supported ? await socket.live() : new Map();
    if (socket !== link || !online || key !== generation) return;
    const removed = [...live.keys()].some((id) => !next.has(id));
    const paged = hello.capabilities.includes("session_pages");
    const query = $("search").value;
    if (cursor && (historyQuery !== query || historyCursor !== cursor)) return;
    if (full || !supported || removed || Date.now() - recentAt >= 15000) {
      const page = paged ? await socket.history(query, cursor) : { rows: await socket.list() };
      if (socket !== link || !online || key !== generation || query !== $("search").value) return;
      const rows = page.rows.filter((s) => s.state !== "archived");
      // A refresh replaces the first page. Retain explicitly loaded history
      // across live polls and deduplicate sessions that moved past the cursor.
      if (cursor) pageSize += 100;
      const retain = !cursor && page.next_cursor && historyQuery === query && pageSize > 100;
      const ordered = cursor ? [...recent, ...rows] : retain ? [...rows, ...recent] : rows;
      const merged = new Map();
      for (const row of ordered) if (!merged.has(row.id)) merged.set(row.id, row);
      recent = [...merged.values()];
      if (!retain) historyCursor = page.next_cursor;
      historyQuery = query;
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
    lastSync = new Date();
    health();
    for (const view of tabs.values()) view.refresh(sessions.find((s) => s.id === view.id), revisions.get(view));
    list();
    status();
  } catch (err) {
    if (socket !== link || key !== generation) return;
    stale = true;
    updateInbox();
    list();
    throw err;
  } finally {
    pendingList--;
  }
}
function pollList() {
  if (!document.hidden && online && !pendingList) {
    guarded(() => reload(false))();
    if (Date.now() - sampledAt >= 15000) inspect(link);
  }
}
function canManage(row) {
  const tab = tabs.get(row.id);
  return online && !stale && hello.role === "operator" &&
    (tab ? !tab.describe().readonly : !row.controller);
}
function protectedTab(id) {
  return desk.pinned(id) || tabs.get(id)?.dirty();
}
function manageSession(row) {
  const id = row.id;
  if (!canManage(row)) return;
  const dialog = $("manageSession"), socket = link;
  const target = [hello.hostname, row.name, id].map(seen).join(" · ");
  $("sessionTarget").textContent = target;
  $("renameTo").value = row.name;
  $("manageError").textContent = "";
  const blocked = protectedTab(id);
  $("protectSession").hidden = !blocked;
  const actions = [$("renameSession"), $("archiveSession"), $("deleteSession")];
  const busy = pending => {
    dialog.querySelector("[data-dismiss]").disabled = pending;
    dialog.oncancel = pending ? event => event.preventDefault() : null;
    for (const button of actions) button.disabled = pending || (blocked && button !== actions[0]);
  };
  busy(false);
  const valid = () => dialog.open && socket === link &&
    sessions.some(s => s.id === id && s.name === row.name && canManage(s));
  $("manageForm").onsubmit = async e => {
    e.preventDefault();
    const button = e.submitter;
    if (!actions.includes(button) || button.disabled) return;
    const rename = button === $("renameSession"), remove = button === $("deleteSession");
    if (!valid() || (!rename && protectedTab(id))) {
      $("manageError").textContent = t("stale");
      return;
    }
    if (remove && !confirm(t("deleteSessionPrompt") + "\n" + target)) return;
    busy(true);
    $("manageError").textContent = "";
    try {
      const params = {session:id};
      if (rename) params.name = $("renameTo").value.trim();
      if (remove) params.confirm = id;
      const method = rename ? "session.update" : remove ? "session.delete" : "session.archive";
      await socket.call(method, params, true);
    } catch (err) {
      if (dialog.open && socket === link) {
        $("manageError").textContent = seen(err.message || t("unknown"));
        busy(false);
      }
      return;
    }
    if (socket !== link || !online) return;
    dialog.close();
    if (!rename) {
      favorites.delete(id);
      visited.delete(id);
      recent = recent.filter(s => s.id !== id);
      sessions = sessions.filter(s => s.id !== id);
      live.delete(id);
      if (tabs.has(id)) await closeTab(id, remove);
      remember();
      list();
    }
    if (online && socket === link) await guarded(reload)();
  };
  dialog.showModal();
  $("renameTo").select();
}
$("manageSession").onclose = () => {
  if ($("manageSession").open) return;
  $("sessionTarget").textContent = $("manageError").textContent = $("renameTo").value = "";
  $("manageForm").onsubmit = null;
};
$("new").onclick = () => {
  if (!online || hello.role !== "operator" || !space()) return;
  menu(false);
  $("create").reset();
  $("createError").textContent = "";
  $("cwd").value = tabs.get(focused)?.summary()?.workspace || "";
  $("dialog").showModal();
  $("sessionName").focus();
};
$("create").onsubmit = guarded(async (e) => {
  e.preventDefault();
  if (!online || hello.role !== "operator") return;
  const send = e.target.querySelector(".primary");
  if (send.disabled) return;
  const socket = link;
  const dialog = $("dialog");
  const cancel = dialog.querySelector("[data-dismiss]");
  send.disabled = cancel.disabled = true;
  dialog.oncancel = event => event.preventDefault();
  $("createError").textContent = "";
  let entry;
  try {
    entry = await socket.create({
      name: $("sessionName").value.trim() || undefined,
      cwd: $("cwd").value.trim() || undefined,
    });
  } catch (err) {
    if (socket === link && $("dialog").open)
      $("createError").textContent = seen(err.message || t("unknown"));
    return;
  } finally {
    send.disabled = cancel.disabled = false;
    dialog.oncancel = null;
  }
  if (socket !== link || !online || !dialog.open) return;
  dialog.close();
  await reload();
  if (socket !== link || !online) return;
  await attach(entry.id);
  $("prompt").focus();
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
  moved:()=>{for(const v of tabs.values()) v.rearm();},
  order(ids){
    const sorted=ids.map(id=>[id,tabs.get(id)]);
    tabs.clear();
    for(const [id,view] of sorted)tabs.set(id,view);
    updateTabs();
  },
  close: guarded(closeTab),
  open: picker,
  newSession: () => $("new").click(),
  visibility: () => queueMicrotask(visibility),
  remember,
});
const attention = inbox(t, guarded(id => attach(id)));
$("theme").onclick = () => {
  const d = document.documentElement.dataset;
  d.theme = d.theme === "dark" ? "light" : "dark";
  saveAppearance();
};
$("language").onclick = () => {
  lang = lang === "ko" ? "en" : "ko";
  saveAppearance();
  translate();
  health();
  list();
  for (const view of tabs.values()) view.translate();
};
document.querySelector(".layout-controls").append($("preferences"));
function updateInbox() {
  // Keep the live directory independent of search and pagination. The
  // event feed of an attached session is fresher than a concurrent poll.
  const entries = new Map();
  for (const row of live.values()) {
    const status = group(row);
    if (status === "busy" || status === "waiting")
      entries.set(row.id, { ...row, status, count: Math.max(1, row.approvals || 0) });
  }
  for (const tab of tabs.values()) {
    const current = tab.attention();
    if (!current) continue;
    if (current.status) entries.set(tab.id, current);
    else entries.delete(tab.id);
  }
  attention.update([...entries.values()], online, stale);
}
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
  // Background pages can suspend animation frames while tasks keep running.
  if (document.hidden && !$("workspace").hidden) updateInbox();
  if (!tabsFrame) tabsFrame = requestAnimationFrame(updateTabs);
}
function updateTabs() {
  cancelAnimationFrame(tabsFrame);
  tabsFrame = 0;
  if (!$("workspace").hidden) updateInbox();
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
  if (id) {
    visited.delete(id);
    visited.add(id);
    if (visited.size > 100) visited.delete(visited.values().next().value);
  }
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
  if (tabs.has(id)) {
    focus(id);
    return tabs.get(id).retry();
  }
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
  await view.join();
}
async function closeTab(id, deleted = false) {
  const view = tabs.get(id);
  if (!id || !view || (view.dirty() && !confirm(t("discardDraft")))) return;
  const order = [...tabs.keys()], index = order.indexOf(id);
  const neighbor = order[index+1] ?? order[index-1];
  const sub = view.dispose();
  tabs.delete(id);
  if (!tabs.size) placeholder();
  else if (id === focused) focus(neighbor);
  else updateTabs();
  list();
  if (!online) return;
  const socket = link;
  closing.add(id);
  try {
    if (sub) await socket.call("event.unsubscribe", { sub });
    if (!deleted) await socket.call("session.detach", { session: id });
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
// Layout memory is opt-in, origin and tab scoped, and contains only
// opaque IDs and geometry. A restored pane never takes control.
const layoutKey = "healix.layout";
const rememberBox = $("rememberTabs");
let layoutLoaded = false, savedLayout = "";
function forget() {
  rememberBox.checked = false;
  savedLayout = "";
  try { sessionStorage.removeItem(layoutKey); } catch {}
}
function remember() {
  if (!layoutLoaded || !rememberBox.checked || !hello) return;
  const generated = id => /^ses_[0-9a-f]{32}$/.test(id);
  const ids = [...tabs.keys()].filter(Boolean);
  const selected = [...favorites].filter(generated).slice(-100);
  if (!/^srv_[0-9a-f]{32}$/.test(hello.server_id) || !ids.every(generated)) return forget();
  const next = JSON.stringify({ server: hello.server_id, ids, favorites: selected, ...desk.snapshot() });
  if (next === savedLayout) return;
  try {
    sessionStorage.setItem(layoutKey, next);
    savedLayout = next;
  } catch {
    forget();
    tabs.get(focused)?.notice(t("noLayoutStorage"));
  }
}
rememberBox.onchange = () => rememberBox.checked ? remember() : forget();
// A refused web ticket can mean a daemon restart. Retain only the layout
// and unsent text, never a controller lease, queued RPC or decision.
let interrupted;
function suspendLayout() {
  if (!hello || !focused || !/^srv_[0-9a-f]{32}$/.test(hello.server_id)) return;
  interrupted = {
    server: hello.server_id, role: hello.role, remember: rememberBox.checked,
    ids: [...tabs.keys()], favorites: [...favorites], ...desk.snapshot(),
    drafts: new Map([...tabs].map(([id, view]) => [id, view.unsent()])),
  };
}
function restoreLayout() {
  if (layoutLoaded) return;
  layoutLoaded = true;
  const previous = interrupted;
  interrupted = null;
  if (previous && (previous.server !== hello.server_id || previous.role !== hello.role)) return forget();
  let data;
  try {
    data = previous ?? JSON.parse(sessionStorage.getItem(layoutKey));
  } catch { return forget(); }
  if (!data || data.server !== hello.server_id || !tabs.has("") ||
      ![data.ids, data.pins, data.favorites].every(Array.isArray)) return forget();
  const known = new Map(sessions.map(s => [s.id, s]));
  const valid = id => /^ses_[0-9a-f]{32}$/.test(id) && (previous || known.has(id));
  const ids = new Set(data.ids.slice(0, 8).filter(valid));
  for (const id of data.favorites.slice(0, 100)) if (valid(id)) favorites.add(id);
  if (ids.size && !desk.valid(data,ids)) return forget();
  if (ids.size) {
    tabs.get("").dispose();
    tabs.delete("");
    for (const id of ids) {
      const view = pane(id, known.get(id), true);
      if (previous) view.restoreText(previous.drafts.get(id));
      tabs.set(id, view);
    }
    focus(ids.has(data.active) ? data.active : ids.values().next().value);
    desk.restore(data, ids);
    translate();
    visibility();
  }
  rememberBox.checked = previous?.remember ?? true;
  remember();
  list();
}
$("closeDone").onclick = guarded(async () => {
  // Do not close anything with unsent work, activity, decisions or a pin.
  const control = $("closeDone");
  if (control.disabled || !online) return;
  const socket = link;
  control.disabled = true;
  try {
    await reload();
    for (const [id, view] of [...tabs]) {
      if (!online || socket !== link || stale) break;
      if (!id || tabs.get(id) !== view || desk.pinned(id) || view.dirty() || view.summary()?.tasks ||
          view.summary()?.approvals || view.attention()?.status !== "" || view.outcome() !== "completed") continue;
      await closeTab(id);
    }
  } finally { control.disabled = false; }
});
function clearTabs() {
  layoutLoaded = false;
  favorites.clear();
  visited.clear();
  forget();
  attention.reset();
  for (const view of tabs.values()) view.dispose();
  tabs.clear();
  sessions = [];
  recent = [];
  historyCursor = null;
  historyQuery = "";
  clearTimeout(searchTimer);
  live.clear();
  mode = "";
  stats = lastSync = undefined;
  $("scope").value = "all";
  pageSize = 100;
  desk.reset();
  $("diff").replaceChildren();
  $("create").reset();
  $("createError").textContent = "";
  $("search").value = "";
  placeholder();
}
document.addEventListener("visibilitychange", () => {
  for (const v of tabs.values()) v.rearm();
  if (!document.hidden) wake();
});
window.addEventListener("beforeunload", (e) => {
  if ([...tabs.values()].some((v) => v.dirty()) || [...(interrupted?.drafts.values() ?? [])].some(Boolean)) {
    e.preventDefault();
    e.returnValue = true;
  }
});
// A frame timestamp is shared across all panes. Stagger large replays,
// prioritizing the active pane while keeping live decisions immediate.
let paintedBurstAt = -1;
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
    attached = false,
    joining = false,
    failed = false,
    controlRevision = 0,
    epoch = 0,
    delivery = {},
    previousInput = "",
    composing = false;
  const feed = $("feed"),
    scroll = $("scroll"),
    draft = $("prompt"),
    choice = $("busyChoice"),
    decision = $("decision");
  scroll.onscroll = () => {
    if (visible) {
      const bottom = nearBottom();
      // Keep a single window when the reader scrolls up. A resize alone
      // (for example, switching to a grid) must not freeze a live tail.
      if (!reading && !bottom && scroll.scrollTop < savedTop && mounted.size >= limit) {
        reading = { rows: [...mounted.keys()], more: !!$("older"), frozen: true };
      } else if (reading?.frozen && bottom) showPage(null);
      savedTop = scroll.scrollTop;
      $("latest").hidden = !reading && bottom;
    }
  };
  function canAct() {
    return !disposed && visible && online && attached && control && !!sid && hello?.role === "operator";
  }
  const supportsImages = () => !!hello?.capabilities.includes("images") && typeof createImageBitmap === "function";
  const imageAllowed = () => canAct() && supportsImages() &&
    !active && !waiting.length && !question && !delivery.pending;
  const image = imageDraft({ $, t, allowed: imageAllowed, sync, notice, openReader });
  const activity = sessionActivity(sid);
  const panel = $("activityPanel"), listBox = panel.querySelector("section"), find = panel.querySelector("input");
  const labels = { all:"activityAll", agents:"agents", jobs:"activityJobs", thought:"activityThinking",
    tools:"activityTools", changes:"changes" };
  const states = { waiting:"waiting", running:"activityRunning", failed:"activityFailed",
    moved:"activityMoved", completed:"activityDone", cancelled:"activityStopped", unknown:"activityUnknown" };
  const detailRows = new Map(), stopping = new Set();
  let filter = "all", detailSub = "", activityFrame = 0, generation = 0;
  for (const group of Object.keys(labels)) {
    const tab = button("", () => { filter = group; drawActivity(); });
    tab.dataset.group = group;
    panel.querySelector("nav").append(tab);
  }
  const detailLive = () => panel.open && visible && online && attached && !disposed && !!sid;
  function paintActivity() {
    if (!activityFrame && visible && !disposed) activityFrame = requestAnimationFrame(drawActivity);
  }
  function drawActivity() {
    cancelAnimationFrame(activityFrame);
    activityFrame = 0;
    const rows = activity.rows();
    const commands = new Set(rows.filter(r => r.group === "jobs" && !r.instance).map(r => JSON.stringify([r.task,r.id])));
    const once = r => r.group !== "tools" || !commands.has(JSON.stringify([r.task,r.id]));
    const running = rows.filter(r => activity.active(r) && once(r));
    const pending = waiting[0];
    panel.hidden = !sid || (!panel.open && !rows.length && !pending) || (canAct() && !!(pending || question));
    const title = row => row.title || t(row.group === "thought" && activity.active(row)
      ? "activityThinkingLive" : labels[row.group]);
    const lead = running[0] || rows[0];
    panel.querySelector("summary small").textContent = seen(pending
      ? [t("approval"), pending.agent_role, pending.tool].filter(Boolean).join(" · ")
      : lead ? [t(states[lead.state]),title(lead),activity.active(lead) && timeSince(lead.start),
          lead.code != null && t("activityExit")+" "+lead.code].filter(Boolean).join(" · ") : "");
    panel.querySelector("summary b").textContent = !attached ? t("activityUnknown")
      : running.length ? String(running.length) : String(rows.filter(once).length);
    if (!panel.open || !visible || panel.hidden) return;
    for (const tab of panel.querySelectorAll("nav button")) {
      tab.textContent = t(labels[tab.dataset.group]);
      tab.setAttribute("aria-pressed", String(filter === tab.dataset.group));
    }
    const query = find.value.trim().toLowerCase();
    const visibleRows = rows.filter(row => (filter === "all" ? once(row) : row.group === filter) &&
      (!query || [title(row),row.id,row.task,row.text].some(v=>v?.toString().toLowerCase().includes(query))));
    const keep = new Set(visibleRows.map(row => row.key));
    for (const [key, el] of detailRows) if (!keep.has(key)) {
      el.remove();
      detailRows.delete(key);
    }
    listBox.querySelector(".activity-empty")?.remove();
    if (!visibleRows.length) listBox.append(node("p","activity-empty",t("activityEmpty")));
    let at = 0;
    for (const row of visibleRows) {
      let el = detailRows.get(row.key);
      if (!el) {
        el = node("details");
        const summary = node("summary");
        summary.append(node("span","activity-state"),node("span","activity-name"),node("small"));
        el.append(summary,node("p","meta"),node("div","actions"),node("pre"));
        el.ontoggle = () => {
          if (el.open && el.row.instance) readBackground(el.row);
          paintActivity();
        };
        detailRows.set(row.key, el);
      }
      if (listBox.children[at] !== el) listBox.insertBefore(el,listBox.children[at] || null);
      at++;
      el.row = row;
      el.dataset.state = row.state;
      const [summary, info, actions, output] = el.children;
      const metric = [
        activity.active(row) && timeSince(row.start),
        activity.active(row) && row.lastOutput && timeSince(row.lastOutput) && t("lastOutput") + " " + timeSince(row.lastOutput),
        row.timedOut && t("activityTimeout"),
        row.signal != null && t("activitySignal")+" "+row.signal,
        row.code != null && t("activityExit")+" "+row.code,
        row.bytes != null && row.bytes.toLocaleString(lang)+" B",
        row.elapsed != null && row.elapsed.toLocaleString(lang)+" ms",
      ].filter(Boolean);
      summary.children[0].textContent = t(states[row.state]);
      summary.children[1].textContent = seen([title(row),row.tool].filter(Boolean).join(" · "));
      summary.children[2].textContent = metric[0] || "";
      if (!el.open) continue;
      info.textContent = seen([row.instance && t("activityBackground"),row.id,...metric.slice(1),
        row.partial && t("activityPartial")].filter(Boolean).join(" · "));
      info.hidden = !info.textContent;
      const next = seen(row.text);
      if (output.textContent !== next) {
        const follow = output.scrollHeight - output.clientHeight - output.scrollTop < 32;
        output.textContent = next;
        if (follow) output.scrollTop = output.scrollHeight;
      }
      output.hidden = !next;
      const target = activity.target(row);
      const allowed = target && canAct() && hello.capabilities.includes(target.method);
      const movable = allowed && activity.move(row) && row.movable === hello.instance_id &&
        hello.capabilities.includes("command.background");
      const signature = JSON.stringify([epoch,lang,!!allowed,!!movable,!!row.instance,detailLive(),stopping.has(row.key)]);
      if (actions.dataset.key !== signature) {
        actions.dataset.key = signature;
        actions.replaceChildren();
        if (row.group === "jobs" || row.group === "agents") actions.append(expandText(labels[row.group], output));
        if (row.instance && detailLive()) actions.append(button(t("activityRefresh"), () => readBackground(el.row)));
        if (movable) {
          const move = button(t("activityMove"), guarded(async () => {
            const item = el.row, target = activity.move(item);
            if (!target || !detailLive() || !canAct() || !hello.capabilities.includes(target.method) ||
                item.movable !== hello.instance_id || stopping.has(item.key) || !el.open || !el.isConnected) return;
            stopping.add(item.key);
            drawActivity();
            try {
              await link.call(target.method, target.params, true);
            } finally {
              stopping.delete(item.key);
              paintActivity();
            }
          }));
          move.disabled = stopping.has(row.key);
          actions.append(move);
        }
        if (allowed) {
          const label = row.group === "agents" ? "activityCancel" : "activityStop";
          const stop = button(t(stopping.has(row.key) ? "activityLoading" : label), guarded(async () => {
            const item = el.row, target = activity.target(item);
            if (!target || !detailLive() || !canAct() || !hello.capabilities.includes(target.method) ||
                stopping.has(item.key) || !el.open || !el.isConnected) return;
            if (!confirm([t("activityConfirm"), seen(hello.hostname),seen(title(item)),seen(item.id)].join("\n"))) return;
            stopping.add(item.key);
            drawActivity();
            try {
              await link.call(target.method, target.params, true);
              if (item.instance) {
                await readBackground(item);
                stopping.delete(item.key);
                paintActivity();
              }
            } catch (error) {
              stopping.delete(item.key);
              paintActivity();
              throw error;
            }
          }),"activity-stop");
          stop.disabled = stopping.has(row.key);
          actions.append(stop);
        }
      }
      actions.hidden = !actions.childElementCount;
    }
  }
  const readBackground = guarded(async row => {
    if (!detailLive() || !hello.capabilities.includes("command.stop") || row.instance !== hello.instance_id) return;
    const key = epoch;
    const p = await link.call("process.output",{id:row.id,session:sid,instance_id:row.instance});
    if (key !== epoch || !detailLive() || p.instance_id !== row.instance) return;
    row.partial = p.partial || p.text.length > 64000;
    row.text = p.text.slice(-64000);
    row.bytes = p.bytes;
    row.code = p.exit_code;
    row.state = p.running ? "running" : p.exit_code === 0 ? "completed" : "failed";
    paintActivity();
  });
  const subscribeActivity = guarded(async () => {
    if (!detailLive() || panel.hidden || !hello.capabilities.includes("command.stop")) {
      const old = detailSub;
      detailSub = "";
      generation++;
      if (old && online && attached) await link.call("event.unsubscribe",{sub:old});
      return;
    }
    if (detailSub) return;
    const key = ++generation, socket = link;
    detailSub = crypto.randomUUID();
    try {
      await socket.call("event.subscribe",{sub:detailSub,filter:{session:sid,kinds:["command.output","agent.output"]},after:last});
      if (key !== generation || !detailLive()) return;
      const known = activity.rows();
      const data = await socket.call("command.active",{session:sid});
      if (key !== generation || !detailLive()) return;
      activity.snapshot(data,known);
      if (hello.capabilities.includes("agent.output")) {
        const children = await socket.call("agent.list",{session:sid});
        if (key !== generation || !detailLive()) return;
        activity.agents(children);
      }
      drawActivity();
    } catch (error) {
      if (key !== generation) return;
      const old = detailSub;
      detailSub = "";
      if (old) socket.call("event.unsubscribe",{sub:old}).catch(()=>{});
      throw error;
    }
  });
  function openActivity(group = "all", query = "") {
    filter = group;
    find.value = query;
    panel.hidden = false;
    panel.open = true;
    drawActivity();
    find.focus();
  }
  panel.ontoggle = () => { drawActivity(); subscribeActivity(); };
  find.oninput = paintActivity;
  element.addEventListener("keydown", e => {
    if (e.isComposing || disposed || !visible || !sid) return;
    if (e.key === "Escape" && !findBar.hidden && !element.querySelector("dialog[open]")) {
      e.preventDefault();
      toggleFind(false);
    } else if (e.key === "Escape" && panel.open) {
      panel.open = false;
      draft.focus();
    } else if (e.ctrlKey && e.key.toLowerCase() === "o" && !waiting.length && !question) {
      e.preventDefault();
      if (!panel.open) openActivity();
      else { panel.open = false; draft.focus(); }
    }
  });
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
    const presets = ["autoFilesOnly", "autoDev", "autoStrict"].map(field);
    for (const preset of presets) preset.disabled = true;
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
      for (const preset of presets) {
        preset.disabled = preset.id === "autoDev" && cargo.disabled && npm.disabled;
        preset.onclick = () => {
          if (review !== ticket || !dialog.open || !canAct()) return;
          cargo.checked = preset.id !== "autoFilesOnly" && !cargo.disabled;
          npm.checked = preset.id !== "autoFilesOnly" && !npm.disabled;
          reject.checked = preset.id === "autoStrict";
          minutes.value = "0";
        };
      }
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
  const pickerSettings = settings({
    $, t, notice,
    context: () => ({
      row: current, link, hello, epoch,
      canEdit: canAct() && !active && !changing && !delivery.pending && !waiting.length && !question,
    }),
    review: () => $(current?.auto_approve ? "autoOff" : "auto").click(),
    saved(row) {
      current = row;
      notice();
      sync();
      guarded(reload)();
    },
  });
  const phases = {
    waiting_for_model: "modelWaiting", thinking: "activityThinkingLive", responding: "modelResponding",
  };
  function workState() {
    if (!attached) return t(connectionState());
    if (waiting.length || question) return t("waiting");
    if (active) {
      if (current?.tool) return seen(current.tool);
      return t(phases[current?.activity] || "busy");
    }
    if (current?.agents) return t("agents") + " " + current.agents;
    return t(outcomes[outcome || current?.last_task_state] || "idle");
  }
  function showWork() {
    const label = [!canAct() && attached && t("readonly"), workState(),
      Number.isSafeInteger(current?.changed_files) && t("changedFiles") + " " + current.changed_files]
      .filter(Boolean).join(" · ");
    if ($("activity").textContent !== label) $("activity").textContent = label;
  }
  function updateTask(id) {
    if (running !== id) choice.value = preferred;
    running = id;
    active = !!id;
  }
  choice.onchange = () => sync();
  function sync() {
    syncAuto();
    paintActivity();
    if (canAct() && (waiting.length || question)) panel.open = false;
    const view = !canAct();
    image.sync(supportsImages(), !!delivery.pending);
    $("findToggle").disabled = !sid;
    $("release").hidden = view;
    if (!visible || !attached || waiting.length || question) commands.reset();
    scheduleTabs();
    $("access").hidden = !sid || !view || !online || !attached;
    $("access").firstElementChild.textContent =
      t("readonly") + (current?.controller ? " · " + t("controller") + " " + current.controller : "");
    $("take").hidden = hello?.role !== "operator";
    $("changes").disabled = !online || !sid || !attached;
    $("retryTab").hidden = !online || !failed || joining;
    $("bottom").hidden = !sid;
    draft.disabled = view;
    draft.readOnly = !!delivery.pending;
    $("send").disabled =
      view || !!delivery.pending || image.pending() || !draft.value.trim() || !!question || waiting.length > 0;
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
    showWork();
    pickerSettings.sync();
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
  // Search only this pane's retained rows; a match never subscribes to
  // historical events, fetches a file or offers a decision.
  const search = $("findChat"), findBar = $("findBar");
  let match = null;
  function findMatch(step = 0, jump = false) {
    const query = search.value.trim().toLocaleLowerCase();
    // Include the earlier page currently on screen even when its rows
    // have aged out of the rolling timeline.
    const rows = reading ? [...new Set([...reading.rows, ...records])] : records;
    const hits = query ? rows.filter(row => [row.title, row.text].some(value =>
      typeof value === "string" && value.toLocaleLowerCase().includes(query))) : [];
    const current = hits.indexOf(match);
    const at = current < 0 ? hits.length - 1 : (current + step + hits.length) % hits.length;
    feed.querySelector(".find-match")?.classList.remove("find-match");
    match = hits[at];
    $("findCount").textContent = (at + 1) + " / " + hits.length;
    $("findPrevious").disabled = $("findNext").disabled = !hits.length;
    if (!match) return;
    if (!mounted.has(match)) {
      const index = records.indexOf(match);
      if (index < 0) return;
      const start = Math.max(0, index - limit + 1);
      showPage(index >= records.length - limit ? null
        : { rows: records.slice(start, start + limit), more: start > 0 || trimmed });
    }
    const row = mounted.get(match);
    if (!row) return;
    row.classList.add("find-match");
    if (row.tagName === "DETAILS") row.open = true;
    row.tabIndex = -1;
    row.scrollIntoView({ block: "center", inline: "nearest" });
    if (jump) row.focus({ preventScroll: true });
  }
  function toggleFind(open) {
    findBar.hidden = !open;
    $("findToggle").setAttribute("aria-expanded", String(open));
    if (open) {
      search.focus();
      search.select();
      findMatch();
    } else {
      feed.querySelector(".find-match")?.classList.remove("find-match");
      match = null;
      $("findToggle").focus();
    }
  }
  $("findToggle").onclick = () => toggleFind(findBar.hidden);
  $("findClose").onclick = () => toggleFind(false);
  $("findPrevious").onclick = () => findMatch(-1);
  $("findNext").onclick = () => findMatch(1);
  search.oninput = () => { match = null; findMatch(); };
  search.onkeydown = e => {
    if (e.isComposing || e.key !== "Enter") return;
    e.preventDefault();
    findMatch(e.altKey ? 0 : e.shiftKey ? -1 : 1, e.altKey);
  };
  let taskFailed = false, outcome = "";

  function showDiff(parent, diff) {
    const pre = node("pre");
    const parts = seen(diff).split(/(?=^[-+])|(?<=\n)(?=[^-+])/m);
    const approving = parent === decision;
    const rest = approving ? parts.splice(5000).length : 0;
    const more = button(t("moreDiff"), addLines);
    let offset = 0;
    function addLines() {
      const end = Math.min(parts.length, offset + (approving ? 5000 : 400));
      const fragment = document.createDocumentFragment();
      for (; offset < end; offset++) {
        const part = parts[offset];
        fragment.append(node("span", part.startsWith("+") ? "add" : part.startsWith("-") ? "remove" : "", part));
      }
      pre.append(fragment);
      more.hidden = offset === parts.length;
    }
    addLines();
    parent.append(pre);
    if (!approving) parent.append(more, button(t("expand"), () => openReader(t("changes"), node("pre", "", parts.join(""))), "expand-text"));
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
  $("changes").onclick = guarded(() => showFiles(false));
  async function showFiles(latest) {
    const key = epoch;
    const socket = link;
    const files = await socket.call(latest ? "session.file_changes" : "session.changes", { session: sid });
    if (key !== epoch || sid !== focused || disposed || !online || $("files").open) return;
    const diff = $("diff");
    diff.replaceChildren(said("p", [current?.name, sid].filter(Boolean).join(" · ")));
    if (hello.capabilities.includes("workspaces")) gitStatus(diff, key);
    if (!latest && hello.capabilities.includes("session.undo_file")) {
      diff.append(button(t("cmd_undo"), guarded(async () => {
        if (key !== epoch || sid !== focused || !online || disposed) return;
        $("files").close();
        await showFiles(true);
      })));
    }
    diff.append(node("h3", "", t(latest ? "cmd_undo" : "sessionDiff") + " · " + files.length));
    const states = new Map([["created", "fileAdded"], ["changed", "fileModified"], ["deleted", "fileDeleted"]]);
    for (const f of files) {
      const block = node("details");
      block.open = files.length === 1;
      block.append(said("summary", t(states.get(f.state) ?? "changes") + " · " + f.path));
      if (f.changed_since) block.append(node("p", "cut", t("fileExternal")));
      const render = () => {
        if (block.open && !block.querySelector("pre")) showDiff(block, f.diff || t("empty"));
      };
      if (latest && f.can_undo && !f.changed_since && canAct() && !active &&
          Number.isSafeInteger(f.file_id) && Number.isSafeInteger(f.last)) {
        const valid = () => key === epoch && socket === link && canAct() && !active && !question &&
          !waiting.length && !delivery.pending && sid === focused && $("files").open && diff.contains(block);
        const undo = button(t("cmdRestore"), guarded(async () => {
          if (!valid() || undo.disabled) return;
          const scope = [hello.hostname, current?.name, sid, f.path].map(seen).join("\n");
          if (!confirm(t("cmdRestore") + "\n" + scope) || !valid()) return;
          undo.disabled = true;
          try {
            await socket.call("session.undo_file", {session:sid, file_id:f.file_id, last:f.last}, true);
          } catch (error) {
            if (valid()) $("files").close();
            throw error;
          }
          if (key !== epoch || sid !== focused || !diff.contains(block)) return;
          $("files").close();
          notice(t("cmdRestored"));
          await reload();
        }));
        block.append(undo);
      }
      block.ontoggle = render;
      render();
      diff.append(block);
    }
    if (!files.length) diff.append(node("p", "", t("empty")));
    $("files").showModal();
  }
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
    return !!shown && !desk.busy() && !reader.open && !owner && !sending && visible && !document.hidden && performance.now() - since >= PAUSE;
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
    const parts = [acts, epoch, lang, a, a ? null : q, a?.deny_options ? running : null];
    if (acts && parts.every((x, i) => x === drawn[i])) return arm();
    drawn = parts;
    if (owner === rearm) reader.close();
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
        if (a) waiting = waiting.filter((x) => x !== a);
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
      if (a.agent_role || a.agent_id) decision.append(
        said("p", [t("activityRequester"), a.agent_role, a.agent_id].filter(Boolean).join(" · ")),
      );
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
        said("p", t("reason") + " " + (a.reason || a.context?.summary || "")),
      );
      const wait = node("time");
      wait.dateTime = a.requested_at || "";
      wait.textContent = timeSince(wait.dateTime);
      if (wait.textContent) decision.firstElementChild.append(" · ", wait);
      if (a.context?.why) decision.append(said("p", t("why") + ": " + a.context.why));
      const diff = a.context?.diff;
      const raw = said(diff ? "code" : "pre", String(a.tool) + " " + JSON.stringify(a.args, null, 2));
      if (diff) decision.append(said("b", [a.tool, a.args?.path].filter(Boolean).join(" · ")));
      const whole = !diff || showDiff(decision, diff);
      if (diff) {
        const details = node("details");
        details.append(node("summary", "", t("approvalArgs")), raw, expandText("approvalArgs", raw, rearm));
        decision.append(expandText("changes", decision.querySelector("pre"), rearm), details);
      } else {
        decision.append(raw, expandText("approval", raw, rearm));
      }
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
      // Keep the controls outside the scrolling content, even for truncated diffs.
      const proposal = node("div", "proposal");
      proposal.tabIndex = 0;
      proposal.append(...decision.childNodes);
      const hint = node("div", "approval-hint");
      hint.setAttribute("role", "status");
      decision.append(proposal, hint);
      allow = () => {
        const reason = !whole ? "terminal" : !a.fingerprint || !a.args ? "approvalMissing"
          : !named() ? "type" : !meant() ? "approvalWait" : "";
        yes.disabled = !!reason;
        const message = reason ? t(reason) : "";
        if (hint.textContent !== message) hint.textContent = message;
      };
      actions.append(button(t("deny"), () => decide("deny")));
      const task = running;
      if (denial(a, task, "deny_stop")) {
        const refuse = explain => {
          if (!meant() || !canAct() || task !== running || a !== waiting[0] || key !== epoch) return;
          const target = [seen(host), seen(sid), seen(a.tool), seen(task)].join(" · ");
          if (!explain && !confirm(t("activityDenyStop") + "\n" + target)) return;
          const reason = explain ? window.prompt(t("activityReason") + "\n" + target) : undefined;
          if (reason === null || task !== running) return;
          const params = denial(a, task, explain ? "deny_explain" : "deny_stop", reason);
          if (!params) return notice(t("activityReason"));
          return resolve("approval.resolve",params);
        };
        const stop = button(t("activityDenyStop"), () => refuse(false));
        const explain = button(t("activityDenyExplain"), () => refuse(true));
        const approve = allow;
        allow = () => {
          approve();
          stop.disabled = explain.disabled = !meant();
        };
        actions.append(stop, explain);
      }
      actions.append(yes);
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

  // Each pane owns its DOM and schedules at most one render per frame.
  const mounted = new Map();
  // Only one historical page per pane is retained outside the rolling
  // timeline. New events keep arriving without pushing the reader ahead.
  const limit = 140;
  let frame = 0,
    burst = 0,
    sampled = 0,
    painted = 0,
    trimmed = false,
    reading = null,
    bookmark = null;
  const { records, push, reset, trim } = timeline({
    t,
    budget: () => Math.floor(12000 / Math.max(1, tabs.size)),
    // The mounted window is bounded independently. Retire its rows only
    // during a paint, so evictions cannot blank a pane between two frames.
    evict(gone) {
      if (!visible && !reading?.rows.includes(gone)) {
        mounted.get(gone)?.remove();
        mounted.delete(gone);
      }
      trimmed = true;
    },
  });
  function resetFeed() {
    reset();
    mounted.clear();
    trimmed = false;
    last = 0;
    cancelAnimationFrame(frame);
    frame = 0;
    feed.replaceChildren();
  }
  function nearBottom() {
    return scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 90;
  }
  function remember() {
    if (!mounted.size || !visible) return;
    const top = scroll.getBoundingClientRect().top;
    const rows = reading?.rows ?? [...mounted.keys()];
    const anchor = rows.find(r => mounted.get(r)?.getBoundingClientRect().bottom > top);
    const expanded = rows.filter(r => r.seq && mounted.get(r)?.open).map(r => r.seq);
    bookmark = {
      seq: anchor?.seq,
      offset: anchor ? mounted.get(anchor).getBoundingClientRect().top - top : 0,
      follow: !reading && nearBottom(),
      expanded,
      fallback: { rows, more: trimmed || records.length > limit },
    };
  }
  function restorePosition() {
    if (!bookmark) {
      scroll.scrollTop = savedTop ?? scroll.scrollHeight;
      return;
    }
    const at = bookmark;
    bookmark = null;
    let anchor;
    for (const [row, el] of mounted) {
      if (at.expanded.includes(row.seq) && row.kind === "tool") el.open = true;
      if (row.seq && row.seq === at.seq) anchor = el;
    }
    if (at.follow) scroll.scrollTop = scroll.scrollHeight;
    else if (anchor) scroll.scrollTop += anchor.getBoundingClientRect().top - scroll.getBoundingClientRect().top - at.offset;
    else scroll.scrollTop = savedTop ?? scroll.scrollHeight;
  }
  function showPage(page) {
    reading = page;
    bookmark = null;
    mounted.clear();
    feed.replaceChildren();
    render();
    scroll.scrollTop = scroll.scrollHeight;
  }
  $("latest").onclick = () => showPage(null);
  async function earlier() {
    const before = $("older");
    if (!online || !attached || !before || before.disabled) return;
    const first = reading?.rows[0] ?? records[Math.max(0, records.length - limit)];
    const i = records.indexOf(first);
    if (i > 0) {
      showPage({ rows: records.slice(Math.max(0, i - limit), i), more: trimmed || i > limit });
      return;
    }
    if (!first?.seq) return;
    before.disabled = true;
    const key = epoch, page = reading;
    try {
      // Go beyond the in-memory budget using a bounded page of finished
      // messages. Never feed historical events into live decision handlers.
      const events = await link.call("event.query", {
        filter: { session: sid, kinds: ["message.user", "message.assistant", "task.failed", "task.completed", "shell.completed", "tool.completed", "tool.failed"] },
        before: first.seq, limit: 40,
      });
      if (key !== epoch || reading !== page || !visible) return;
      const past = timeline({ t, budget: () => limit });
      for (const e of events)
        if (e.session === sid && e.seq < first.seq) past.push(e.kind, e.payload || {}, e.seq);
      if (past.records.length) showPage({ rows: past.records, more: events.length === 40 });
      else {
        if (reading) reading.more = false;
        else trimmed = false;
        before.remove();
      }
    } finally {
      before.disabled = false;
    }
  }
  // Several panes can receive thousands of stored messages together. Replay
  // every event, but avoid rebuilding the same window on every frame during
  // a burst. Interactive decisions and status changes bypass this delay.
  function paintFeed(now) {
    if (burst >= 24) {
      const arriving = sampled !== burst;
      sampled = burst;
      const due = now - painted >= (sid === focused ? 220 : 380);
      if ((arriving && !due) || paintedBurstAt === now) {
        frame = requestAnimationFrame(paintFeed);
        return;
      }
      paintedBurstAt = now;
    }
    render();
  }
  function render() {
    cancelAnimationFrame(frame);
    frame = burst = sampled = 0;
    painted = performance.now();
    const bottom = !reading && (mounted.size >= limit || nearBottom());
    $("latest").hidden = !reading && bottom;
    if (!records.length && !reading) {
      empty();
      return;
    }
    feed.querySelector(".empty")?.remove();
    const visible = reading?.rows ?? records.slice(-limit),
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
        const body = node("div", "body");
        if (r.kind === "assistant" || r.kind === "user") markdown(body, r.text, codeControls);
        else body.textContent = r.text;
        el.append(body);
      }
      r.changed = false;
      mounted.set(r, el);
      if (previous) {
        // Preserve deliberate expansion while a streamed code block grows.
        const folded = el.querySelectorAll(".long-code");
        previous.querySelectorAll(".long-code").forEach((part, index) => {
          if (part.open && folded[index]) folded[index].open = true;
        });
        previous.replaceWith(el);
      }
      else frag.append(el);
    }
    feed.append(frag);
    if ((reading ? reading.more : trimmed || records.length > limit) && !$("older")) {
      const before = button(t("older"), guarded(earlier));
      bind(before, "older");
      feed.prepend(before);
    }
    if (bottom) scroll.scrollTop = scroll.scrollHeight;
  }
  function relinquish(controller) {
    controlRevision++;
    pickerSettings.close();
    cancelReview();
    commands.reset();
    control = false;
    observe = true;
    current.controller = controller;
    drawChoice();
    sync();
  }
  function event(e, snapshot = false) {
    if (e.session !== sid || (e.seq && e.seq <= last)) return;
    if (e.seq) last = e.seq;
    const p = e.payload || {};
    if (!e.kind.startsWith("message.") && activity.push(e, snapshot) && !snapshot) {
      paintActivity();
      if (e.kind === "command.finished") stopping.delete("c:" + p.attempt_id);
      if (e.kind === "agent.updated" && p.state !== "running") stopping.delete("a:" + p.run_id);
    }
    push(e.kind, p, e.seq);
    if (snapshot) return;
    if (current && active && e.task === running) {
      const phase = e.kind === "thinking.started" ? "thinking"
        : e.kind === "thinking.completed" ? "waiting_for_model"
        : e.kind === "message.delta" ? "responding"
        : e.kind.startsWith("tool.") ? p.activity : "";
      if (phase && (phase !== current.activity || p.active_tool !== undefined)) {
        current = { ...current, activity: phase, tool: p.active_tool || "",
          changed_files: p.changed_files ?? current.changed_files };
        showWork();
        scheduleTabs();
      }
    }
    if (e.kind === "approval.scope_ended") {
      current.auto_approve = null;
      sync();
    }
    // A control loss may be transient (seq zero). It still invalidates a
    // pending takeover. Only attach or an explicit takeover can grant control.
    if (e.kind === "client.control" && p.client !== hello.client_id) relinquish(p.controller);
    if (e.kind === "approval.requested" && p.id && !waiting.some((x) => x.id === p.id)) {
      waiting.push(p);
      attention.notify("approval");
      drawChoice();
      sync();
    }
    if (e.kind === "approval.resolved" || e.kind === "approval.invalidated") {
      if (e.kind === "approval.invalidated") notice(t("approvalLost"));
      waiting = waiting.filter((x) => x.id !== p.id);
      drawChoice();
      sync();
    }
    if (e.kind === "input.requested") {
      if (!question || question.id !== p.id) attention.notify("question");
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
        if (!running || running === (e.task || p.id)) outcome = p.state;
        // A queued task or the end of an input that joined the active
        // task does not change the target of a busy action.
        const id = e.task || p.id;
        if (e.kind === "task.completed" || e.kind === "task.failed") {
          taskFailed = e.kind === "task.failed";
          attention.notify(taskFailed ? "failed" : "activityDone");
        }
        if (id && ["running", "waiting_for_input", "waiting_for_approval"].includes(p.state)) {
          taskFailed = false;
          updateTask(id);
        } else if (id === running && ["completed", "failed", "interrupted", "cancelled", "paused"].includes(p.state)) {
          updateTask("");
        }
      }
      if (waiting[0]?.deny_options) drawChoice();
      sync();
      clearTimeout(refresh);
      refresh = setTimeout(guarded(reload), 180);
    }
    if (visible && !reading && (e.kind.startsWith("message.") || e.kind.startsWith("tool.")
        || e.kind === "shell.completed" || e.kind === "task.failed" || (e.kind === "task.completed" && p.empty_answer))) {
      burst++;
      if (!frame) frame = requestAnimationFrame(paintFeed);
    }
    if (!visible && !unread && ["message.assistant", "task.failed", "task.completed"].includes(e.kind)) {
      unread = true;
      scheduleTabs();
    }
  }
  function connectionState() {
    return failed ? "attachFailed" : joining ? "attaching" : "disconnected";
  }
  $("retryTab").onclick = () => join();
  async function join() {
    if (!sid || !online || disposed || joining || attached) return;
    const socket = link, key = ++epoch;
    joining = true;
    failed = false;
    notice();
    sync();
    try {
      await restore(socket, key);
    } catch (err) {
      if (key !== epoch || socket !== link || !online) return;
      failed = true;
      notice(problem(current) || err.message || t("unavailableTab"));
    } finally {
      if (key === epoch) {
        joining = false;
        sync();
      }
    }
  }
  async function restore(socket, key) {
    const a = await socket.call("session.attach", {
      session: sid,
      mode: observe ? "read_only" : "interactive",
      tail: 5000,
      or_readonly: true,
      without_steps: true,
    });
    if (key !== epoch) return;
    current = a.session;
    outcome = current.last_task_state || "";
    control = !observe && a.mode === "interactive";
    observe = !control;
    preferred = a.while_busy !== "queue" && hello.capabilities.includes("tasks.join") ? "join" : "queue";
    choice.value = preferred;
    updateTask(a.running_task ?? a.tasks?.find((row) =>
      ["running", "waiting_for_input", "waiting_for_approval"].includes(row.state))?.id ?? "");
    waiting = a.approvals || [];
    question = a.question;
    remember();
    resetFeed();
    activity.reset(hello.server_id);
    stopping.clear();
    detailRows.clear();
    listBox.replaceChildren();
    trimmed = !!a.events_left_out || a.events.length >= 5000;
    for (const item of a.events) event(item, true);
    activity.agents(a.agents || []);
    // A fresh tail may have moved past the message that was on screen.
    // Retain just that one page until the reader asks for the latest.
    if (!reading && bookmark?.seq && !bookmark.follow && !records.slice(-limit).some(r => r.seq === bookmark.seq))
      reading = bookmark.fallback;
    last = a.seq;
    list();
    if (visible) render();
    drawChoice();
    sync();
    if (visible) restorePosition();
    sub = crypto.randomUUID();
    try {
      const request = { sub, filter: { session: sid, exclude: ["command.output","agent.output"] }, after: a.seq };
      if (hello.capabilities.includes("event.batch")) request.batch_events = true;
      await socket.call("event.subscribe", request);
    } catch (error) {
      socket.socket.close();
      throw error;
    }
    if (key !== epoch) return;
    if (delivery.uncertain) await checkReceipt(socket, delivery);
    if (key !== epoch) return;
    attached = true;
    controlRevision++;
    subscribeActivity();
    drawChoice();
    sync();
  }
  $("take").onclick = guarded(async () => {
    if (!online || !attached || !sid || !confirm(t("confirm"))) return;
    const key = epoch, before = controlRevision;
    await link.call("session.control", { session: sid, takeover: true }, true);
    if (key === epoch && before === controlRevision) {
      controlRevision++;
      observe = false;
      control = true;
      drawChoice();
      sync();
      draft.focus();
    }
  });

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
    catalog: () => terminalCommands[lang],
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
      if (["activity", "jobs", "agents"].includes(name)) return openActivity(name === "activity" ? "all" : name, text);
      if (name === "sessions") return picker();
      if (name === "changes") return $("changes").click();
      if (!canAct()) return false;
      if (name === "model" || name === "effort" || name === "permission") return pickerSettings.open(name);
      if (name === "new") return $("new").click();
      if (["undo","compact","review","plan","fork"].includes(name)) {
        if (active || changing || delivery.pending || waiting.length || question || sid !== focused) {
          notice(t("cmdUnavailable"));
          return false;
        }
        if (name === "undo") return showFiles(true);
        if (name === "review") return send(text);
        const key = epoch, socket = link;
        const valid = () => key === epoch && socket === link && canAct() && sid === focused;
        if (name === "plan") {
          const row = await socket.call("session.update", {
            session:sid, planning:true, expected_mode:modeSnapshot(current)
          }, true);
          if (valid() && row.id === sid) { current = row; sync(); }
        } else if (name === "compact") {
          const row = await socket.call("session.compact", {session:sid,focus:text}, true);
          if (valid()) notice(t(row.compacted ? "cmdCompressed" : "cmdUnchanged"));
        } else {
          if (!space()) return false;
          const row = await socket.call("session.fork", {session:sid,history:true,name:text || undefined}, true);
          if (valid()) await reload();
          if (valid() && row.id) await attach(row.id);
        }
        return;
      }
      if (name === "stop") return link.call("session.interrupt", { session: sid }, true);
      if (name === "send" && text && !question && !waiting.length && !delivery.pending) return send(text);
      return false;
    },
  });
  draft.oninput = () => {
    sync();
    if (!composing) commands.input();
  };
  draft.addEventListener("compositionstart", () => {
    composing = true;
    commands.reset();
  });
  draft.addEventListener("compositionend", () => {
    composing = false;
    commands.input();
  });
  draft.onkeydown = (e) => {
    if (e.isComposing || composing || e.keyCode === 229) return;
    if (commands.key(e)) {
      e.preventDefault();
      return;
    }
    if (e.key === "ArrowUp" && !e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey &&
        !draft.value && previousInput && canAct()) {
      e.preventDefault();
      draft.value = previousInput;
      draft.setSelectionRange(draft.value.length, draft.value.length);
      draft.dispatchEvent(new Event("input", { bubbles: true }));
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      if (!$("send").disabled) $("compose").requestSubmit();
    }
  };
  $("compose").onsubmit = guarded(async (e) => {
    e.preventDefault();
    if (!canAct() || composing || $("send").disabled) return;
    const prompt = draft.value.trim();
    const key = epoch;
    if (image.data() && (!imageAllowed() || prompt.startsWith("/"))) return notice(t("picturePrompt"));
    if (await commands.submit(prompt)) return;
    if (key === epoch && canAct() && !$("send").disabled && draft.value.trim() === prompt) await send(prompt);
  });
  function received(attempt, row) {
    if (row?.id !== attempt.task || row.session !== attempt.session) return false;
    if (attempt === delivery) {
      attempt.uncertain = false;
      if (attempt.imageRevision === image.revision()) image.clear();
      // Keep only this pane's last acknowledged input, in memory.
      if (attempt.session === sid && attempt.input) previousInput = attempt.input;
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
    if (received(attempt, row)) return notice(t("received"));
    if (hello.capabilities.includes("request.status")) {
      const receipt = await socket.call("request.status", { request_id: attempt.task.slice(4) }).catch(() => null);
      if (key !== epoch || socket !== link || attempt !== delivery) return;
      if (receipt?.outcome === "pending") return notice(t("requestPending") + " " + attempt.task);
    }
    notice(t("unknown") + " " + attempt.task);
  }

  async function send(prompt) {
    if (image.pending() || (image.data() && (!imageAllowed() || prompt !== draft.value.trim() || prompt.startsWith("/")))) {
      notice(t("picturePrompt"));
      return false;
    }
    if (delivery.uncertain && delivery.input.trim() === draft.value.trim() && !confirm(t("duplicate"))) return false;
    const action = active ? choice.value : "queue";
    const target = running;
    if (action === "interrupt" && !confirm(t("busyConfirm"))) return false;
    if (action === "fork" && !space()) return false;
    const request = crypto.randomUUID();
    const socket = link, key = epoch;
    const attempt = (delivery = {
      pending: true, imageRevision: image.revision(), input: draft.value, session: sid, task: "tsk_" + request,
    });
    let submitting = false;
    if (reading) showPage(null);
    const pending = setTimeout(() => {
      if (attempt === delivery && attempt.pending && key === epoch) $("submitProgress").hidden = false;
    }, 1500);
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
      if (image.data()) body.images = [{ name: "[Image #1]", data: image.data() }];
      if (hello.capabilities.includes("tasks.join")) body.join = action === "join";
      submitting = true;
      const row = await socket.submit(body, request);
      if (!received(attempt, row)) throw new Error();
      if (action === "fork" && key === epoch && focused === sid && canAct()) await attach(attempt.session);
    } catch (err) {
      if (!submitting || err.refused) {
        attempt.input = "";
        if (attempt === delivery) notice(err.outcome === "not_started" || /database (?:table )?is locked|SQLITE_BUSY/i.test(err.message)
          ? t("storageBusy") : err.message || t("unknown"));
      } else {
        attempt.uncertain = true;
        if (online && socket === link) await checkReceipt(socket, attempt);
      }
      return false;
    } finally {
      clearTimeout(pending);
      if (attempt === delivery) $("submitProgress").hidden = true;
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

  const tick = setInterval(() => {
    if (!visible || !online || !attached || document.hidden) return;
    const wait = decision.querySelector("time");
    if (wait) wait.textContent = timeSince(wait.dateTime);
    if (active || panel.open || current?.agents || current?.processes) paintActivity();
  }, 1000);
  function disconnect() {
    if (detailSub && online && attached) link.call("event.unsubscribe",{sub:detailSub}).catch(()=>{});
    detailSub = "";
    generation++;
    activity.offline();
    detailRows.clear();
    listBox.replaceChildren();
    $("submitProgress").hidden = true;
    joining = failed = attached = control = false;
    epoch++;
    sub = "";
    commands.reset();
    drawChoice();
    sync();
    if (sid === focused) {
      reader.close();
      $("files").close();
    }
    notice(t("offline"));
  }
  return {
    id: sid,
    element,
    join,
    retry: () => failed && join(),
    disconnect,
    notice,
    rearm,
    trim,
    summary: () => current,
    attention: () => {
      if (!sid || !attached) return null;
      const count = waiting.length + Number(!!question);
      const status = count ? (waiting.length ? "approval" : "question")
        : active || current?.agents || current?.processes ? "busy" : taskFailed ? "failed" : "";
      return { ...current, id: sid, status, count: count || 1 };
    },
    unsent: () => draft.value,
    restoreText(text) {
      draft.value = text;
    },
    dirty: () => !!(draft.value || image.data() || image.pending() || delivery.pending || delivery.uncertain || typed.size),
    describe: () => ({
      id: sid,
      element,
      name: seen(current?.name || sid),
      unread,
      approvals: waiting.length + Number(!!question),
      readonly: !control,
      state: (current?.auto_approve ? t("auto") + " · " : "") + workState(),
    }),
    outcome: () => active ? "running" : outcome || current?.last_task_state,
    revision: () => controlRevision,
    refresh(row, revision) {
      if (row) {
        current = row;
        if (attached && control && revision === controlRevision && row.controlled_by_me === false)
          return relinquish(row.controller);
        // A list read can predate the latest event and cannot identify the
        // task. Once attached, trust the snapshot and the ordered event feed.
        if (!attached) active = working(row);
      }
      sync();
    },
    translate() {
      commands.reset();
      drawChoice();
      if (!records.length && !reading) empty();
      sync();
    },
    receive(id, e) {
      if (sub && sub === id) event(e);
      if (detailSub && detailSub === id && detailLive() && ["command.output","agent.output"].includes(e.kind) && activity.push(e))
        paintActivity();
    },
    setVisible(next) {
      feed.setAttribute("aria-live", sid === focused ? "polite" : "off");
      if (visible === next) return;
      visible = next;
      subscribeActivity();
      if (next) {
        unread = false;
        render();
        restorePosition();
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
      image.clear();
      disconnect();
      clearTimeout(arming);
      clearInterval(tick);
      cancelAnimationFrame(activityFrame);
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
  if (!key) forget();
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
// Never include paths or diagnostic text from a server in the health strip.
// The credentials, tabs and last snapshot stay local to this browser tab.
let stats, lastSync, sampledAt, retryAt, timer, restoring;
let sample = 0;
function metrics() {
  const number = v => Number.isSafeInteger(v) && v >= 0 ? v : undefined;
  const pressure = stats?.pressure;
  return {
    disk: ["normal", "warn", "conserve", "critical"].includes(pressure) ? t("pressure_" + pressure) : undefined,
    low: ["warn", "conserve", "critical"].includes(pressure),
    pending: number(stats?.pending_outcomes),
    age: number(stats?.oldest_pending_ms),
    needed: number(stats?.recovery_required),
    waitingWrites: number(stats?.waiting_writes),
    longestWrite: number(stats?.oldest_write_wait_ms),
    activeWrite: number(stats?.active_write_ms),
    writeFailures: number(stats?.write_failure_ms),
    lastWrite: number(stats?.last_write_ms),
    walBytes: number(stats?.wal_bytes),
    walProgress: number(stats?.checkpointed_frames),
    walFrames: number(stats?.wal_frames),
    walAge: number(stats?.wal_sample_ms),
  };
}
function health() {
  const m = metrics();
  const second = ms => Math.ceil(ms / 1000) + t("sec");
  const time = lastSync?.toLocaleTimeString(lang);
  const notice = [];
  if (!online) {
    if (retryAt) notice.push(t("retryIn") + " " + second(Math.max(0, retryAt - Date.now())));
    else notice.push(t("connecting"));
    if (time) notice.push(t("lastSync") + " " + time);
  } else if (restoring) {
    notice.push(t("restoring") + " " + restoring);
  } else {
    if (m.low) notice.push(t("pressure") + " · " + m.disk);
    if (m.pending) notice.push(t("pendingResults") + " " + m.pending);
    if (m.needed) notice.push(t("recoveryRequired") + " " + m.needed);
  }
  $("connection").hidden = !notice.length;
  const line = notice.join(" · ");
  if ($("connectionNote").textContent !== line) $("connectionNote").textContent = line;
  $("reconnect").hidden = online;
  $("storageDetails").hidden = !online || !!restoring;
  if (!$("healthPanel").open) return;
  const items = [
    [mode ? t(mode) : t("health"), t(online ? "online" : "disconnected")],
    [t("lastSync"), time],
    [t("pressure"), m.disk],
    [t("pendingResults"), m.pending],
    [t("oldestPending"), m.age === undefined ? undefined : second(m.age)],
    [t("recoveryRequired"), m.needed],
    [t("waitingWrites"), m.waitingWrites],
    [t("longestWrite"), m.longestWrite],
    [t("activeWrite"), m.activeWrite],
    [t("writeFailures"), m.writeFailures],
    [t("lastWrite"), m.lastWrite],
    [t("walBytes"), m.walBytes],
    [t("walProgress"), m.walProgress],
    [t("walFrames"), m.walFrames],
    [t("walAge"), m.walAge],
  ];
  $("healthStats").replaceChildren(...items.flatMap(([name, value]) =>
    [node("dt", "", name), node("dd", "", value ?? t("notReported"))]));
  $("refreshHealth").disabled = !online;
  $("recoveryNotice").hidden = !online || !m.needed;
}
async function inspect(socket) {
  const id = ++sample;
  sampledAt = Date.now();
  const info = await socket.call("daemon.info").catch(() => null);
  if (id !== sample || socket !== link || !online) return;
  if (info?.mode === "daemon" || info?.mode === "standalone") mode = info.mode;
  stats = info?.storage;
  health();
}
$("health").onclick = $("storageDetails").onclick = () => {
  $("healthPanel").showModal();
  health();
  if (online) inspect(link);
};
$("refreshHealth").onclick = () => {
  if (online) inspect(link);
};
$("recoveries").onclick = () => {
  $("healthPanel").close();
  $("search").value = "";
  $("scope").value = "recovery";
  $("scope").onchange();
  picker();
};
function stopRetry() {
  clearTimeout(reconnect);
  clearInterval(timer);
  retryAt = restoring = null;
}
function signIn(message = "") {
  stopRetry();
  $("connection").hidden = true;
  if (message === "ended") {
    suspendLayout();
    clearTabs();
  }
  document.title = "HEALIX";
  $("workspace").hidden = true;
  $("auth").open = true;
  $("auth").hidden = false;
  $("error").textContent = message && t(message);
  $("code").focus();
}
let poll;
function lock() {
  online = false;
  desk.cancelGesture();
  for (const view of tabs.values()) view.disconnect();
  clearTimeout(refresh);
  clearInterval(poll);
  poll = null;
  $("inbox").close();
  $("healthPanel").close();
  $("confirmLogout").close();
  $("dialog").close();
  $("manageSession")?.close();
  $("files").close();
  menu(false);
  status();
  list();
}
function retryNow() {
  if (key && link && !online && link.socket.readyState === WebSocket.CLOSED) connect();
}
function wake() {
  if (!online) retryNow();
  else if (poll) pollList();
}
$("reconnect").onclick = retryNow;
window.addEventListener("online", wake);
window.addEventListener("pageshow", wake);
window.addEventListener("offline", () => {
  if (online) {
    lock();
    link.socket.close();
  }
});
function connect() {
  stopRetry();
  if (!key) return signIn();
  health();
  $("reconnect").disabled = true;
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
      restoring = null;
      $("reconnect").disabled = false;
      health();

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
      // The browser can stay asleep for hours. Back off indefinitely, but
      // never mistake transport errors for an expired login.
      const delay = [1000, 2000, 4000, 8000, 15000][failures] ?? 30000;
      failures = Math.min(failures + 1, 5);
      const wait = Math.round(delay * (0.9 + Math.random() * 0.1));
      retryAt = Date.now() + wait;
      health();
      timer = setInterval(health, 1000);
      reconnect = setTimeout(connect, wait);
    },
  );
  link = socket;
  old?.socket.close();
  socket
    .hello()
    .then(async (info) => {
      if (link !== socket) return;
      if (info.protocol !== 1 || (hello && hello.server_id !== info.server_id)) {
        keep("");
        link = null;
        socket.socket.close();
        lock();
        clearTabs();
        interrupted = null;
        hello = null;
        signIn(info.protocol !== 1 ? "incompatible" : "identity");
        return;
      }
      hello = info;
      online = true;
      $("host").textContent = info.hostname;
      $("workspace").hidden = false;
      $("auth").open = false;
      $("auth").hidden = true;
      status();
      await inspect(socket);
      if (socket !== link || !online) return;
      await reload();
      if (socket !== link || !online) return;
      restoreLayout();
      const priority = view => view.id === focused ? 0 : view.element.hidden ? 2 : 1;
      const pending = [...tabs.values()].sort((a, b) => priority(a) - priority(b));
      const total = pending.length;
      let done = 0;
      if (focused) restoring = "0/" + total;
      health();
      async function resume() {
        while (pending.length && socket === link && online) {
          const tab = pending.shift();
          if (!tab.id) tab.translate();
          // A search filter or a page boundary must never decide which
          // already-open tabs can reattach to this same daemon.
          else await tab.join();
          if (restoring && socket === link && online) {
            restoring = ++done + "/" + total;
            health();
          }
        }
      }
      await Promise.all([resume(), resume()]);
      if (socket !== link || !online) return;
      failures = 0;
      restoring = null;
      health();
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
$("logout").onclick = () => {
  if ([...tabs.values()].some(view => view.dirty())) $("confirmLogout").showModal();
  else logout();
};
$("discardLogout").onclick = logout;
async function logout() {
  interrupted = null;
  stopRetry();
  $("connection").hidden = true;
  // Without the key nobody can use what the server may still remember.
  const done = post("/logout").catch(() => {});
  keep("");
  link?.socket.close();
  link = null;
  lock();
  clearTabs();
  await done;
  location.replace("/");
}
window.addEventListener("pagehide", () => {
  link?.socket.close();
});
// Before the module is ready the native dialog records the submit button,
// without navigating, copying the code or placing it in the URL.
const earlyLogin = $("auth").returnValue === "login";
connect();
if (earlyLogin && !key) $("login").requestSubmit();
