import { seen } from "./text.js";

const paths = {
  attention: "M4 16h16l-2-3V9a6 6 0 0 0-12 0v4zM10 19a2 2 0 0 0 4 0",
  open: "M4 6h16M4 12h16M4 18h16",
  new: "M12 5v14M5 12h14",
  close: "M6 6l12 12M6 18 18 6",
  right: "M3 4h18v16H3zM12 4v16M15 12h3m-1.5-1.5v3",
  below: "M3 4h18v16H3zM3 12h18M10.5 16h3M12 14.5v3",
  grid: "M3 4h18v16H3zM3 12h18M12 4v16",
  pin: "M8 3h8l-1 8 4 4H5l4-4zM12 15v6",
  single: "M3 4h18v16H3z",
  swap: "M3 8h17l-4-4M21 16H4l4 4",
  equal: "M5 9h14M5 15h14",
  view: "M2 12q10-15 20 0Q12 27 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
};
function icon(key) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", paths[key]);
  svg.append(path);
  return svg;
}
function add(parent, tag, cls, role) {
  const el = document.createElement(tag);
  el.className = cls;
  if (role) el.setAttribute("role", role);
  if (tag === "button") el.type = "button";
  parent.append(el);
  return el;
}
function label(el, text) {
  if (el.title === text) return;
  el.title = text;
  el.setAttribute("aria-label", text);
}
function action(parent, key, run) {
  const button = add(parent, "button", "icon");
  button.dataset.layout = key;
  button.append(icon(key));
  button.onclick = run;
  return button;
}

// Keep the tab order independent of the pane slots. A narrow viewport
// only hides a slot. Resizing never detaches a session or moves its editor.
export function layout(root, t, callbacks) {
  const bar = add(root, "div", "layout-bar");
  const strip = add(bar, "div", "layout-tabs", "tablist");
  const controls = add(bar, "div", "layout-controls");
  const status = add(root, "div", "layout-status", "status");
  const grid = add(root, "div", "layout-panes");
  const columns = separator(true);
  const rows = separator(false);
  const pins = new Set();
  const entries = new Map();
  let tabs = [],
    slots = [],
    shown = [],
    active = "",
    pending = "",
    mode = "single",
    serial = 0;
  const buttons = {
    open: action(controls, "open", callbacks.open),
    new: action(controls, "new", callbacks.newSession),
    pin: action(controls, "pin", () => {
      if (!pins.delete(active)) pins.add(active);
      update(tabs, active);
    }),
    grid: action(controls, "grid", () => {
      slots = [...new Set([...slots, ...pins, ...tabs.map((tab) => tab.id)])].slice(0, 4);
      pending = "";
      mode = "grid";
      equal();
      draw();
    }),
    right: action(controls, "right", () => split("right")),
    below: action(controls, "below", () => split("below")),
    swap: action(controls, "swap", () => {
      slots.reverse();
      draw();
    }),
    equal: action(controls, "equal", () => { equal(); callbacks.remember(); }),
    single: action(controls, "single", () => {
      single();
      draw();
    }),
  };
  function equal() {
    columns.resize(0.5);
    rows.resize(0.5);
  }
  function single() {
    slots = [active];
    pending = "";
    mode = "single";
  }
  function split(direction) {
    const other = slots.find((id) => id !== active) ?? tabs.find((tab) => tab.id !== active)?.id;
    if (!other) {
      pending = direction;
      callbacks.open();
      return;
    }
    if (slots.length !== 2) slots = [active, other];
    mode = direction;
    equal();
    draw();
  }
  function select(id) {
    if (pending && id !== active && active) {
      slots = [active, id];
      mode = pending;
      equal();
    } else if (!slots.includes(id)) {
      if (mode === "grid" && slots.length < 4) slots.push(id);
      else slots[Math.max(0, slots.indexOf(active))] = id;
    }
    active = id;
    pending = "";
  }
  function show(id) {
    if (!tabs.some((tab) => tab.id === id)) return;
    select(id);
    draw();
  }

  function create(element) {
    const panel = add(grid, "div", "layout-panel", "tabpanel");
    panel.append(element);
    const group = add(strip, "div", "layout-tab");
    const tab = add(group, "button", "layout-label", "tab");
    tab.id = "desk-tab-" + ++serial;
    panel.id = "desk-pane-" + serial;
    tab.setAttribute("aria-controls", panel.id);
    panel.setAttribute("aria-labelledby", tab.id);
    const copy = add(tab, "span", "layout-copy");
    const title = add(copy, "span", "layout-title");
    const state = add(copy, "small", "layout-state");
    const eye = icon("view");
    const pin = icon("pin");
    tab.append(pin, eye);
    const badge = add(tab, "span", "layout-badge");
    const entry = { panel, group, tab, title, state, eye, pin, badge };
    entry.close = action(group, "close", () => callbacks.close(entry.id));
    const focus = () => {
      if (entry.id !== active) callbacks.focus(entry.id);
    };
    panel.addEventListener("pointerdown", focus, true);
    panel.addEventListener("focusin", focus);
    tab.onclick = focus;
    tab.onkeydown = (e) => {
      if (e.altKey || e.metaKey || e.ctrlKey || e.shiftKey || e.isComposing) return;
      const i = tabs.findIndex((item) => item.id === entry.id);
      const target = { ArrowLeft: i - 1, ArrowRight: i + 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (typeof target !== "number") return;
      e.preventDefault();
      const next = tabs[(target + tabs.length) % tabs.length];
      tab.tabIndex = -1;
      const to = entries.get(next.element).tab;
      to.tabIndex = 0;
      to.focus();
    };
    return entry;
  }
  function update(next, focusedId) {
    tabs = next.map((item) => ({ ...item }));
    let lostFocus = false;
    for (const [element, entry] of entries) {
      if (tabs.some((tab) => tab.element === element)) continue;
      lostFocus ||=
        entry.group.contains(document.activeElement) || entry.panel.contains(document.activeElement);
      entry.group.remove();
      entry.panel.remove();
      pins.delete(entry.id);
      entries.delete(element);
    }
    if (active !== focusedId || !slots.length) select(focusedId);
    slots = slots.filter((id) => tabs.some((tab) => tab.id === id));
    if (mode !== "single" && slots.length < 2) single();
    else if (mode === "grid" && slots.length === 2) mode = "right";

    strip.setAttribute("aria-label", t("tabs"));
    label(columns.handle, t("splitResize"));
    label(rows.handle, t("splitResize"));
    buttons.pin.hidden = !active;
    buttons.pin.setAttribute("aria-pressed", String(pins.has(active)));
    for (const [key, word] of Object.entries({
      open: "tabOpen",
      new: "new",
      pin: pins.has(active) ? "tabUnpin" : "tabPin",
      grid: "splitGrid",
      right: "splitRight",
      below: "splitBelow",
      single: "splitSingle",
      swap: "splitSwap",
      equal: "splitEqual",
    }))
      label(buttons[key], t(word));
    buttons.new.disabled = !!document.getElementById("new")?.disabled;
    const announcements = [];
    for (const item of tabs) {
      const { id, element, approvals, unread, readonly, state } = item;
      const entry = entries.get(element) ?? create(element);
      entries.set(element, entry);
      const name = seen(item.name || t("select"));
      const attention = approvals ? t("tabAttention") + " " + Number(approvals) : "";
      const pinned = pins.has(id);
      entry.close.hidden = pinned;
      entry.pin.style.display = pinned ? "" : "none";
      const summary = [name, state, pinned && t("tabPinned"), readonly && t("readonly"), attention]
        .filter(Boolean).join(" · ");
      if (entry.id === id && entry.summary !== summary && !shown.includes(id)) announcements.push(summary);
      entry.id = id;
      entry.summary = summary;
      entry.group.hidden = !id;
      if (entry.title.textContent !== name) entry.title.textContent = name;
      if (entry.state.textContent !== state) entry.state.textContent = state ?? "";
      entry.eye.style.display = readonly ? "" : "none";
      label(entry.tab, unread ? summary + " · " + t("tabUnread") : summary);
      label(entry.close, t("tabClose") + " · " + name);
      entry.badge.hidden = !approvals && !unread;
      const count = approvals ? String(Number(approvals)) : "";
      if (entry.badge.textContent !== count) entry.badge.textContent = count;
    }
    if (announcements.length) status.textContent = announcements.join(". ");
    draw();
    if (lostFocus) strip.querySelector('[aria-selected="true"]')?.focus();
  }

  const gutter = 12;
  function draw() {
    const canRight = grid.clientWidth >= 840 + gutter && grid.clientHeight >= 320;
    const canBelow = grid.clientWidth >= 420 && grid.clientHeight >= 640 + gutter;
    const canGrid = canRight && canBelow;
    const split = { grid: canGrid, right: canRight, below: canBelow, single: false }[mode];
    const visible = split ? slots : [active];
    buttons.right.hidden = !active || !canRight;
    buttons.below.hidden = !active || !canBelow;
    buttons.grid.hidden = !canGrid || tabs.length < 3;
    buttons.swap.hidden = buttons.equal.hidden = !split;
    buttons.single.hidden = slots.length < 2;
    grid.dataset.mode = split ? mode : "single";
    grid.dataset.count = String(visible.length);
    columns.show(split && mode !== "below");
    rows.show(split && mode !== "right");
    const roving =
      strip.contains(document.activeElement) && document.activeElement.getAttribute("role") === "tab";
    const changed =
      strip.querySelector('[aria-selected="true"]') !==
      entries.get(tabs.find((item) => item.id === active)?.element)?.tab;
    for (const { id, element } of tabs) {
      const entry = entries.get(element);
      const position = visible.indexOf(id);
      const focused = active === id;
      element.hidden = entry.panel.hidden = position < 0;
      entry.panel.dataset.position = String(position);
      entry.panel.classList.toggle("layout-first", position === 0);
      entry.panel.classList.toggle("layout-current", focused);
      entry.group.classList.toggle("layout-visible", position >= 0);
      entry.group.classList.toggle("layout-current", focused);
      entry.tab.setAttribute("aria-selected", String(focused));
      if (changed || !roving) entry.tab.tabIndex = focused ? 0 : -1;
      entry.close.tabIndex = focused ? 0 : -1;
      if (focused && changed) entry.group.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
    callbacks.remember();
    if (visible.length !== shown.length || visible.some((id, i) => shown[i] !== id)) {
      shown = [...visible];
      callbacks.visibility();
    }
  }

  function separator(across) {
    const divider = add(grid, "div", "layout-divider", "separator");
    divider.tabIndex = 0;
    divider.hidden = true;
    let fraction = 0.5, drag = null;
    const extent = () => (across ? grid.clientWidth : grid.clientHeight) - gutter;
    function resize(value = fraction) {
      const size = extent(),
        min = across ? 420 : 320;
      if (size < 2 * min) return;
      fraction = Math.min(1 - min / size, Math.max(min / size, value));
      grid.style.setProperty(across ? "--width" : "--height", fraction * size + "px");
      divider.setAttribute("aria-orientation", across ? "vertical" : "horizontal");
      divider.setAttribute("aria-valuemin", String(Math.round((min / size) * 100)));
      divider.setAttribute("aria-valuemax", String(Math.round((1 - min / size) * 100)));
      divider.setAttribute("aria-valuenow", String(Math.round(fraction * 100)));
      if (drag) callbacks.remember();
    }
    divider.onkeydown = (e) => {
      if (e.altKey || e.metaKey || e.ctrlKey || e.shiftKey || e.isComposing) return;
      const delta = 24 / extent();
      const directions = across
        ? { ArrowLeft: -delta, ArrowRight: delta }
        : { ArrowUp: -delta, ArrowDown: delta };
      if (e.key === "Home") resize(0);
      else if (e.key === "End") resize(1);
      else if (e.key === "Enter") resize(0.5);
      else if (typeof directions[e.key] === "number") resize(fraction + directions[e.key]);
      else return;
      callbacks.remember();
      e.preventDefault();
    };
    divider.ondblclick = () => { resize(0.5); callbacks.remember(); };
    const coordinate = (e) => (across ? e.clientX : e.clientY);
    divider.onpointerdown = (e) => {
      if (e.button !== 0 || !e.isPrimary) return;
      divider.setPointerCapture(e.pointerId);
      drag = coordinate(e) - fraction * extent();
    };
    divider.onpointermove = (e) => {
      if (drag !== null && divider.hasPointerCapture(e.pointerId)) resize((coordinate(e) - drag) / extent());
    };
    divider.onlostpointercapture = () => {
      drag = null;
    };
    return {
      fraction: () => fraction,
      handle: divider,
      resize,
      show(visible) {
        divider.hidden = !visible;
        if (visible) resize();
      },
    };
  }
  new ResizeObserver(() => {
    if (tabs.length) draw();
  }).observe(grid);

  // A phone rotation or a narrower toolbar can push the active tab out
  // of view without changing the selection. Leave manual scrolling alone.
  new ResizeObserver(() => {
    strip.querySelector(".layout-current")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }).observe(strip);
  return {
    update,
    show,
    visible: () => [...shown],
    pinned: id => pins.has(id),
    snapshot() {
      return { active, slots, mode, pins: [...pins], width: columns.fraction(), height: rows.fraction() };
    },
    restore(saved, valid) {
      for (const id of saved.pins) if (valid.has(id)) pins.add(id);
      const ids = [...new Set(saved.slots.filter(id => valid.has(id)))].slice(0, 4);
      if (ids.includes(active) && (ids.length === 2 && ["right","below"].includes(saved.mode)
        || ids.length >= 3 && saved.mode === "grid")) {
        slots = ids;
        mode = saved.mode;
        if (Number.isFinite(saved.width)) columns.resize(saved.width);
        if (Number.isFinite(saved.height)) rows.resize(saved.height);
      }
      update(tabs, active);
    },
    cancelSplit() {
      pending = "";
    },
    reset() {
      tabs = [];
      shown = slots = [];
      active = pending = status.textContent = "";
      mode = "single";
      for (const entry of entries.values()) entry.panel.remove();
      entries.clear();
      strip.replaceChildren();
      pins.clear();
      rows.show(false);
      columns.show(false);
    },
  };
}

// Only the session's own decision card can accept or decline a request.
// The inbox is a directory; tab titles and OS alerts get fixed labels only.
export function inbox(t, navigate) {
  const byId = id => document.getElementById(id);
  const dialog = byId("inbox"), list = byId("inboxList"), toggle = byId("alerts");
  const trigger = action(document.querySelector(".layout-controls"), "attention", open);
  trigger.setAttribute("aria-haspopup", "dialog");
  trigger.setAttribute("aria-controls", "inbox");
  trigger.setAttribute("aria-keyshortcuts", "Alt+J");
  const count = add(trigger, "b", "layout-badge");
  let rows = [], connected = false, enabled = false, generation = 0, latest, lastDraw;
  const available = () => window.isSecureContext && typeof window.Notification === "function";

  function alerts() {
    toggle.disabled = !available() || Notification.permission === "denied";
    toggle.setAttribute("aria-pressed", String(enabled));
    toggle.textContent = t(enabled ? "alertsOff" : "alertsOn");
    byId("alertHint").textContent = t(toggle.disabled ? "alertsUnavailable" : "alertsHint");
  }
  function silence() {
    latest?.close();
    latest = undefined;
  }
  function reset() {
    generation++;
    enabled = false;
    silence();
    dialog.close();
    list.replaceChildren();
    lastDraw = undefined;
    rows = [];
    document.title = "HEALIX";
  }
  toggle.onclick = async () => {
    const revision = generation;
    toggle.disabled = true;
    try {
      if (enabled) {
        enabled = false;
        silence();
      } else {
        const permission = Notification.permission === "default"
          ? await Notification.requestPermission() : Notification.permission;
        if (revision === generation) enabled = permission === "granted";
      }
      alerts();
    } catch {
      toggle.disabled = true;
      byId("alertHint").textContent = t("alertsUnavailable");
    }
  };
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) silence();
  });
  function notify(key) {
    if (!enabled || !document.hidden || !available() || Notification.permission !== "granted") return;
    try {
      silence();
      latest = new Notification("HEALIX", { body: t(key), tag: "healix", silent: true });
      latest.onclick = () => window.focus();
    } catch {
      // Some mobile browsers expose the API but cannot construct a notification.
      enabled = false;
      alerts();
      byId("alertHint").textContent = t("alertsUnavailable");
    }
  }

  function open() {
    draw();
    alerts();
    dialog.showModal();
  }
  function draw() {
    // Leave focused controls in place across directory polls and typing.
    const revision = JSON.stringify([connected, document.documentElement.lang,
      rows.map(s => [s.id, s.status, s.count, s.name, s.workspace, s.controller])]);
    if (revision === lastDraw) return;
    lastDraw = revision;
    const selected = document.activeElement?.dataset.sessionId;
    let restore;
    const frag = document.createDocumentFragment();
    if (!rows.length) add(frag, "p", "").textContent = t("inboxEmpty");
    for (const entry of rows) {
      const button = add(frag, "button", "inbox-session");
      button.dataset.sessionId = entry.id;
      button.dataset.state = entry.status;
      button.disabled = !connected;
      add(button, "small", "").textContent = [t(entry.status), entry.count > 1 && String(entry.count)]
        .filter(Boolean).join(" · ");
      add(button, "strong", "").textContent = seen(entry.name || entry.id);
      add(button, "small", "").textContent = [seen(entry.workspace), seen(entry.id).slice(-8),
        entry.controller && t("controller") + " " + seen(entry.controller)].filter(Boolean).join(" · ");
      button.onclick = () => {
        if (!connected) return;
        dialog.close();
        navigate(entry.id);
      };
      if (selected === entry.id) restore = button;
    }
    list.replaceChildren(frag);
    if (selected) (restore || dialog.querySelector("[data-dismiss]")).focus({ preventScroll: true });
  }
  function update(items, online, stale) {
    connected = online && !stale;
    const pending = items.filter(s => s.status !== "busy");
    const working = items.length - pending.length;
    const failed = pending.filter(s => s.status === "failed").length;
    const n = pending.reduce((total, row) => total + row.count, 0);
    count.hidden = !n;
    count.textContent = n ? String(n) : "";
    label(trigger, t("inbox") + (n ? " · " + n : "") + " (Alt+J)");
    const state = !online ? t("disconnected") : stale ? t("stale")
      : [n > failed && n - failed + " " + t("waiting"), failed && failed + " " + t("failed"),
          working && working + " " + t("busy")].filter(Boolean).join(" · ");
    const title = ["HEALIX", state].filter(Boolean).join(" · ");
    if (document.title !== title) document.title = title;
    byId("inboxStatus").textContent = state || t("idle");
    rows = pending.concat(items.filter(s => s.status === "busy"));
    if (dialog.open) draw();
  }
  return { open, update, notify, reset };
}
