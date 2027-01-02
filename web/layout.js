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

// Leaves are opaque session IDs. Geometry is independent of the stable DOM
// nodes that own editors, selection, subscriptions and scroll positions.
const gap = 12;
const clamp = (n, low, high) => Math.max(low, Math.min(high, n));
const branch = (axis, a, b, ratio = 0.5) => (!a ? b : !b ? a : { axis, ratio, a, b });
const leaves = (n) => (!n ? [] : typeof n === "string" ? [n] : [...leaves(n.a), ...leaves(n.b)]);
function mapTree(n, edit) {
  return !n || typeof n === "string"
    ? edit(n)
    : branch(n.axis, mapTree(n.a, edit), mapTree(n.b, edit), n.ratio);
}
function preset([a, b, c, d], mode, x = 0.5, y = 0.5) {
  if (mode === "single") return a;
  if (mode === "below") return branch("y", a, b, y);
  if (mode === "right" || !c) return branch("x", a, b, x);
  return d
    ? branch("x", branch("y", a, c, y), branch("y", b, d, y), x)
    : branch("y", branch("x", a, b, x), c, y);
}
function minimum(n) {
  if (typeof n === "string") return [300, 248];
  const a = minimum(n.a),
    b = minimum(n.b);
  return a.map((size, i) => (n.axis === "xy"[i] ? size + b[i] + gap : Math.max(size, b[i])));
}
function savedTree(saved, valid) {
  const seen = new Set();
  function parse(n, depth) {
    if (typeof n === "string") {
      if (!n || seen.has(n) || seen.size >= 4 || !saved.ids.includes(n)) throw Error();
      seen.add(n);
      return valid.has(n) ? n : "";
    }
    if (
      !n ||
      Object.keys(n).length !== 4 ||
      depth >= 3 ||
      !["x", "y"].includes(n.axis) ||
      !Number.isFinite(n.ratio) ||
      n.ratio <= 0 ||
      n.ratio >= 1
    )
      throw Error();
    return branch(n.axis, parse(n.a, depth + 1), parse(n.b, depth + 1), n.ratio);
  }
  try {
    if ("tree" in saved) return parse(saved.tree, 0);
    if (
      !["single", "right", "below", "grid"].includes(saved.mode) ||
      !Array.isArray(saved.slots) ||
      saved.slots.length > 4
    )
      return "";
    return parse(preset(saved.slots, saved.mode, saved.width, saved.height), 0);
  } catch {
    return "";
  }
}
function box(el, x, y, w, h) {
  Object.assign(el.style, { left: x + "px", top: y + "px", width: w + "px", height: h + "px" });
}

export function layout(root, t, callbacks) {
  const bar = add(root, "div", "layout-bar");
  const strip = add(bar, "div", "layout-tabs", "tablist");
  const controls = add(bar, "div", "layout-controls");
  const status = add(root, "div", "layout-status", "status");
  const grid = add(root, "div", "layout-panes");
  const preview = add(document.body, "div", "layout-drop");
  preview.hidden = true;
  const menu = add(document.body, "dialog", "tab-menu");
  const pins = new Set(),
    entries = new Map(),
    dividers = new Map();
  const phone = matchMedia("(max-width:760px)");
  let tabs = [],
    tree = "",
    shown = [],
    active = "",
    pending = "",
    serial = 0;
  let sidebar = 272,
    rail = 0,
    gesture,
    resizing,
    scrollFrame,
    lastGeometry;
  const entryFor = (id) => entries.get(tabs.find((tab) => tab.id === id)?.element);
  const buttons = {
    open: action(controls, "open", callbacks.open),
    new: action(controls, "new", callbacks.newSession),
    pin: action(controls, "pin", () => {
      if (!pins.delete(active)) pins.add(active);
      update(tabs, active);
    }),
    grid: action(controls, "grid", () => {
      // Fill free slots from the active tab outward. Its next focus
      // target can then stay on screen when a grid pane closes.
      const index = tabs.findIndex(tab => tab.id === active);
      const nearby = tabs.slice(index + 1).concat(tabs.slice(0,index).reverse());
      const ids = [...new Set([...leaves(tree), ...pins, ...nearby.map(tab => tab.id)])];
      setTree(preset(ids, "grid"));
    }),
    right: action(controls, "right", () => split("right")),
    below: action(controls, "below", () => split("below")),
    swap: action(controls, "swap", () => {
      const ids = leaves(tree);
      setTree(mapTree(tree, () => ids.pop()));
    }),
    equal: action(controls, "equal", () => {
      function reset(n) {
        if (typeof n === "string") return;
        n.ratio = 0.5;
        reset(n.a);
        reset(n.b);
      }
      reset(tree);
      draw();
    }),
    single: action(controls, "single", () => setTree(active)),
  };
  function setTree(next) {
    tree = next;
    pending = "";
    draw();
  }
  function split(direction) {
    const ids = leaves(tree);
    const other = ids.find((id) => id !== active) || tabs.find((tab) => tab.id !== active)?.id;
    if (!other) {
      pending = direction;
      callbacks.open();
      return;
    }
    setTree(preset(ids.length === 2 ? ids : [active, other], direction));
  }
  function select(id) {
    if (pending && id !== active && active) tree = preset([active, id], pending);
    else if (!leaves(tree).includes(id)) tree = mapTree(tree, (old) => (old === active ? id : old));
    active = id;
    pending = "";
  }
  function show(id) {
    if (!tabs.some((tab) => tab.id === id)) return;
    select(id);
    draw();
  }

  function move(id, target, edge) {
    if (!entryFor(id) || !entryFor(target) || target === id || !leaves(tree).includes(target)) return;
    const visible = leaves(tree).includes(id);
    if (edge === "center") {
      tree = mapTree(tree, (v) => (v === target ? id : v === id ? target : v));
    } else {
      if (!visible && leaves(tree).length >= 4) return;
      const axis = ["left", "right"].includes(edge) ? "x" : "y";
      const before = ["left", "top"].includes(edge);
      const next = mapTree(tree, (v) => (v === id ? "" : v));
      tree = mapTree(next, (v) => (v === target ? branch(axis, before ? id : v, before ? v : id) : v));
    }
    pending = "";
    callbacks.focus(id);
    announce(edge, id);
  }
  function announce(action, id) {
    status.textContent = t("move" + action) + " · " + entryFor(id).title.textContent;
  }
  function reorder(id, index) {
    const order = tabs.map((t) => t.id).filter((v) => v !== id);
    if (!entryFor(id)) return;
    order.splice(clamp(index, 0, order.length), 0, id);
    callbacks.order(order);
    const item = entryFor(id);
    item.group.scrollIntoView({ block: "nearest", inline: "nearest" });
    status.textContent = item.title.textContent + " · " + (order.indexOf(id) + 1) + " / " + order.length;
    callbacks.moved();
  }
  function tabMenu(id) {
    if (gesture?.drag || menu.open) return;
    menu.replaceChildren();
    label(menu, t("tabArrange"));
    add(menu, "strong", "").textContent = entryFor(id).title.textContent;
    const targets = leaves(tree).filter((v) => v !== id);
    const target = add(menu, "select", "");
    target.dataset.target = "";
    label(target, t("tabTarget"));
    for (const v of targets) target.add(new Option(entryFor(v).title.textContent, v));
    target.hidden = !targets.length;
    if (targets.includes(active)) target.value = active;
    const i = tabs.findIndex((tab) => tab.id === id);
    for (const action of ["left", "right", "top", "bottom", "center", "prev", "next"]) {
      const button = add(menu, "button", "");
      button.dataset.move = action;
      button.textContent = t("move" + action);
      const delta = action === "prev" ? -1 : action === "next" ? 1 : 0;
      button.disabled = delta
        ? !tabs[i + delta]
        : !targets.length || (action !== "center" && targets.length === 4);
      button.onclick = () => {
        menu.close();
        if (delta) reorder(id, i + delta);
        else move(id, target.value, action);
        entryFor(id)?.tab.focus();
      };
    }
    const close = add(menu, "button", "");
    close.textContent = t("close");
    close.onclick = () => menu.close();
    menu.showModal();
  }
  function begin(g) {
    if (gesture !== g) return;
    g.drag = true;
    g.tab.setPointerCapture(g.pointer);
    document.body.classList.add("tab-dragging");
    callbacks.moved();
    paint(g);
  }
  function paint(g) {
    cancelAnimationFrame(scrollFrame);
    const { x, y, id } = g;
    g.drop = null;
    preview.hidden = true;
    const at = document.elementFromPoint(x, y);
    if (strip.contains(at)) {
      const r = strip.getBoundingClientRect();
      const others = tabs.filter((v) => v.id !== id).map((v) => entryFor(v.id).group.getBoundingClientRect());
      const index = others.findIndex((rect) => x < rect.left + rect.width / 2);
      const line = index < 0 ? others.at(-1)?.right : others[index].left;
      if (line == null) return;
      const n = index < 0 ? others.length : index;
      g.drop = () => reorder(id, n);
      preview.dataset.edge = "order";
      box(preview, clamp(line, r.left + 2, r.right - 2) - 2, r.top + 4, 4, r.height - 8);
      const speed = x < r.left + 32 ? -9 : x > r.right - 32 ? 9 : 0;
      if (speed)
        scrollFrame = requestAnimationFrame(() => {
          if (gesture !== g) return;
          strip.scrollLeft += speed;
          paint(g);
        });
    } else {
      const panel = at?.closest(".layout-panel");
      const target = panel?.querySelector("main")?.dataset.session;
      if (!target || target === id || phone.matches) return;
      const r = panel.getBoundingClientRect();
      const a = (x - r.left) / r.width,
        b = (y - r.top) / r.height;
      const min = Math.min(a, b, 1 - a, 1 - b);
      const edge =
        min > 0.26 ? "center" : min === a ? "left" : min === b ? "top" : min === 1 - a ? "right" : "bottom";
      if (edge !== "center" && leaves(tree).length === 4 && !leaves(tree).includes(id)) return;
      const w = r.width / (["left", "right"].includes(edge) ? 2 : 1);
      const h = r.height / (["top", "bottom"].includes(edge) ? 2 : 1);
      preview.dataset.edge = edge;
      box(preview, edge === "right" ? r.right - w : r.left, edge === "bottom" ? r.bottom - h : r.top, w, h);
      g.drop = () => move(id, target, edge);
    }
    preview.hidden = false;
  }
  function finish(commit) {
    const g = gesture;
    if (!g) return;
    gesture = null;
    clearTimeout(g.timer);
    cancelAnimationFrame(scrollFrame);
    if (!g.drag && !g.pan) return;
    document.body.classList.remove("tab-dragging");
    preview.hidden = true;
    if (g.tab.hasPointerCapture(g.pointer)) g.tab.releasePointerCapture(g.pointer);
    suppress = performance.now() + 450;
    callbacks.moved();
    if (commit && g.drag) g.drop?.();
  }
  let suppress = 0;
  document.addEventListener(
    "pointerdown",
    () => {
      suppress = 0;
    },
    true,
  );
  document.addEventListener(
    "click",
    (e) => {
      if (
        gesture?.drag ||
        (performance.now() < suppress &&
          e.detail &&
          (e.target.closest(".layout-label") || e.target.closest('[data-part="decision"]')))
      ) {
        e.stopImmediatePropagation();
        e.preventDefault();
      }
    },
    true,
  );
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && (gesture || resizing)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        finish(false);
        if (resizing) {
          resizing.adjust(resizing.value);
          resizing.el.releasePointerCapture(resizing.id);
          callbacks.moved();
        }
      }
    },
    true,
  );
  window.addEventListener("blur", () => finish(false));
  function draggable(entry) {
    const { tab } = entry;
    tab.setAttribute("aria-haspopup", "dialog");
    tab.setAttribute("aria-keyshortcuts", "Shift+F10");
    tab.oncontextmenu = (e) => {
      e.preventDefault();
      tabMenu(entry.id);
    };
    tab.onpointerdown = (e) => {
      if (e.button || !e.isPrimary || gesture || resizing) return;
      const g = (gesture = {
        id: entry.id,
        tab,
        pointer: e.pointerId,
        x: e.clientX,
        y: e.clientY,
        x0: e.clientX,
        y0: e.clientY,
        left: strip.scrollLeft,
        touch: e.pointerType === "touch",
      });
      if (g.touch) g.timer = setTimeout(() => begin(g), 390);
    };
    tab.onlostpointercapture = (e) => {
      if (gesture?.pointer === e.pointerId) finish(false);
    };
  }
  document.addEventListener("pointermove", (e) => {
    const g = gesture;
    if (!g || g.pointer !== e.pointerId) return;
    g.x = e.clientX;
    g.y = e.clientY;
    if (g.drag) return paint(g);
    if (g.pan || Math.hypot(g.x - g.x0, g.y - g.y0) > 6) {
      if (!g.touch) return begin(g);
      clearTimeout(g.timer);
      g.pan = true;
      strip.scrollLeft = g.left + g.x0 - g.x;
    }
  });
  document.addEventListener("pointerup", (e) => {
    const g = gesture;
    if (!g || g.pointer !== e.pointerId) return;
    if (g.drag) paint(Object.assign(g, { x: e.clientX, y: e.clientY }));
    finish(true);
  });
  document.addEventListener("pointercancel", (e) => {
    if (gesture?.pointer === e.pointerId) finish(false);
  });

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
    entry.rail = separator(element, "activity-divider");
    element.querySelector(".activity-panel").addEventListener("toggle", callbacks.moved);
    draggable(entry);
    entry.close = action(group, "close", () => callbacks.close(entry.id));
    const focus = () => {
      if (entry.id !== active) callbacks.focus(entry.id);
    };
    panel.addEventListener("pointerdown", focus, true);
    panel.addEventListener("focusin", focus);
    tab.onclick = focus;
    group.onauxclick = e => {
      if (e.button !== 1) return;
      e.preventDefault();
      if (!pins.has(entry.id)) callbacks.close(entry.id);
    };
    tab.onkeydown = (e) => {
      if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
        e.preventDefault();
        tabMenu(entry.id);
        return;
      }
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
    if (active !== focusedId || !tree) select(focusedId);
    tree = mapTree(tree, (id) => (tabs.some((tab) => tab.id === id) ? id : ""));
    if (!leaves(tree).includes(focusedId)) tree = focusedId;
    strip.setAttribute("aria-label", t("tabs"));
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
        .filter(Boolean)
        .join(" · ");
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
    for (const [index, tab] of tabs.entries()) {
      const group = entries.get(tab.element).group;
      if (strip.children[index] !== group) strip.insertBefore(group, strip.children[index] || null);
    }
    if (announcements.length) status.textContent = announcements.join(". ");
    draw();
    if (lostFocus) strip.querySelector('[aria-selected="true"]')?.focus();
  }

  // All separators share keyboard, pointer and range semantics. Constrain
  // the displayed value without changing a saved ratio on viewport shrink.
  function separator(parent, cls) {
    const el = add(parent, "div", cls, "separator");
    el.tabIndex = 0;
    let options;
    function adjust(value) {
      const o = options;
      o.change(clamp(value, o.min, o.max));
      callbacks.moved();
      draw();
    }
    el.onkeydown = (e) => {
      if (e.altKey || e.metaKey || e.ctrlKey || e.shiftKey || e.isComposing) return;
      const { value, min, max, initial, x } = options;
      const steps = x ? { ArrowLeft: -24, ArrowRight: 24 } : { ArrowUp: -24, ArrowDown: 24 };
      const n = { Home: min, End: max, Enter: initial }[e.key] ?? value + steps[e.key];
      if (!Number.isFinite(n)) return;
      e.preventDefault();
      adjust(n);
    };
    el.ondblclick = () => adjust(options.initial);
    el.onpointerdown = (e) => {
      if (!e.isPrimary || e.button || gesture || resizing) return;
      el.setPointerCapture(e.pointerId);
      resizing = {
        el,
        adjust,
        id: e.pointerId,
        start: options.x ? e.clientX : e.clientY,
        value: options.value,
      };
      callbacks.moved();
    };
    el.onpointermove = (e) => {
      if (resizing?.el === el && resizing.id === e.pointerId)
        adjust(resizing.value + (options.x ? e.clientX : e.clientY) - resizing.start);
    };
    el.onpointercancel = (e) => {
      if (resizing?.el === el && resizing.id === e.pointerId) adjust(resizing.value);
    };
    el.onlostpointercapture = () => {
      if (resizing?.el !== el) return;
      resizing = null;
      callbacks.moved();
    };
    return {
      el,
      sync(o) {
        options = o;
        label(el, t(o.label || "splitResize"));
        el.setAttribute("aria-orientation", o.x ? "vertical" : "horizontal");
        for (const [key, n] of [
          ["min", o.min],
          ["max", o.max],
          ["now", o.value],
        ])
          el.setAttribute("aria-value" + key, String(Math.round((n * 100) / o.size)));
      },
    };
  }
  const side = separator(root.parentElement, "sidebar-divider");
  function place(n, x, y, w, h, path, used) {
    if (typeof n === "string") {
      const entry = entryFor(n);
      if (!entry) return;
      // Focus can hide the mobile tab strip before ResizeObserver runs.
      // A sole pane should follow its container in the same layout pass.
      if (path === "root") Object.assign(entry.panel.style, { left: "0", top: "0", width: "100%", height: "100%" });
      else box(entry.panel, x, y, w, h);
      const initial = clamp(Math.round(w * 0.34), 332, 460);
      const max = Math.max(280, w - 360);
      const width = clamp(rail || initial, 280, max);
      entry.panel.style.setProperty("--activity-width", width + "px");
      entry.rail.sync({
        x: true,
        min: w - max,
        max: w - 280,
        value: w - width,
        size: w,
        initial: w - initial,
        label: "activityResize",
        change: (v) => {
          rail = w - v;
        },
      });
      return;
    }
    const across = n.axis === "x",
      i = across ? 0 : 1;
    const size = (across ? w : h) - gap;
    const min = minimum(n.a)[i],
      max = size - minimum(n.b)[i];
    const value = clamp(Math.round(size * n.ratio), min, max);
    let handle = dividers.get(path);
    if (!handle) {
      handle = separator(grid, "layout-divider");
      handle.el.dataset.path = path;
      dividers.set(path, handle);
    }
    used.add(path);
    handle.sync({
      x: across,
      min,
      max,
      value,
      size,
      initial: size / 2,
      change: (v) => {
        n.ratio = v / size;
      },
    });
    const dx = across ? value : 0,
      dy = across ? 0 : value;
    box(handle.el, x + dx, y + dy, across ? gap : w, across ? h : gap);
    place(n.a, x, y, across ? value : w, across ? h : value, path + "0", used);
    place(
      n.b,
      x + dx + (across ? gap : 0),
      y + dy + (across ? 0 : gap),
      across ? size - value : w,
      across ? h : size - value,
      path + "1",
      used,
    );
  }
  function fits(n) {
    const [w, h] = minimum(n);
    return !phone.matches && grid.clientWidth >= w && grid.clientHeight >= h;
  }
  function draw() {
    const width = root.parentElement.clientWidth;
    const max = Math.max(220, Math.min(540, width - 400));
    const left = clamp(sidebar, 220, max);
    root.parentElement.style.setProperty("--sidebar", left + "px");
    side.sync({
      x: true,
      min: 220,
      max,
      size: width || 1,
      value: left,
      initial: 272,
      label: "sidebarResize",
      change: (v) => {
        sidebar = v;
      },
    });
    const slots = leaves(tree);
    const split = slots.length > 1 && fits(tree);
    const visible = split ? slots : [active];
    buttons.right.hidden = !active || !fits(branch("x", "a", "b"));
    buttons.below.hidden = !active || !fits(branch("y", "a", "b"));
    buttons.grid.hidden = tabs.length < 3 || !fits(preset(["a", "b", "c", "d"], "grid"));
    buttons.swap.hidden = buttons.equal.hidden = !split;
    buttons.single.hidden = slots.length < 2;
    grid.dataset.mode = split ? "split" : "single";
    grid.dataset.count = String(visible.length);
    const used = new Set();
    place(split ? tree : active, 0, 0, grid.clientWidth, grid.clientHeight, "root", used);
    for (const [path, h] of dividers)
      if (!used.has(path)) {
        h.el.remove();
        dividers.delete(path);
      }
    const geometry = JSON.stringify([tree, visible, left, rail, grid.clientWidth, grid.clientHeight]);
    if (lastGeometry !== geometry) callbacks.moved();
    lastGeometry = geometry;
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
    pinned: (id) => pins.has(id),
    cancelGesture() {
      finish(false);
      menu.close();
      resizing = null;
    },
    busy: () => !!gesture?.drag || !!resizing,
    valid: (saved, ids) => !!savedTree(saved, ids),
    snapshot() {
      return { active, tree, pins: [...pins], sidebar, rail };
    },
    restore(saved, valid) {
      const next = savedTree(saved, valid);
      if (!leaves(next).includes(active)) return;
      for (const id of saved.pins) if (valid.has(id)) pins.add(id);
      tree = next;
      sidebar = Number.isFinite(saved.sidebar) ? clamp(saved.sidebar, 220, 540) : 272;
      rail = Number.isFinite(saved.rail) ? clamp(saved.rail, 0, 4096) : 0;
      update(tabs, active);
    },
    cancelSplit() {
      pending = "";
    },
    reset() {
      tabs = [];
      shown = [];
      active = pending = status.textContent = "";
      tree = "";
      sidebar = 272;
      rail = 0;
      finish(false);
      menu.close();
      for (const entry of entries.values()) entry.panel.remove();
      entries.clear();
      strip.replaceChildren();
      pins.clear();
      for (const h of dividers.values()) h.el.remove();
      dividers.clear();
    },
  };
}

// Only the session's own decision card can accept or decline a request.
// The inbox is a directory; tab titles and OS alerts get fixed labels only.
export function inbox(t, navigate) {
  const byId = (id) => document.getElementById(id);
  const dialog = byId("inbox"),
    list = byId("inboxList"),
    toggle = byId("alerts");
  const trigger = action(document.querySelector(".layout-controls"), "attention", open);
  trigger.setAttribute("aria-haspopup", "dialog");
  trigger.setAttribute("aria-controls", "inbox");
  trigger.setAttribute("aria-keyshortcuts", "Alt+J");
  const count = add(trigger, "b", "layout-badge");
  let rows = [],
    connected = false,
    enabled = false,
    generation = 0,
    latest,
    lastDraw;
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
        const permission =
          Notification.permission === "default"
            ? await Notification.requestPermission()
            : Notification.permission;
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
    const revision = JSON.stringify([
      connected,
      document.documentElement.lang,
      rows.map((s) => [s.id, s.status, s.count, s.name, s.workspace, s.controller]),
    ]);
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
        .filter(Boolean)
        .join(" · ");
      add(button, "strong", "").textContent = seen(entry.name || entry.id);
      add(button, "small", "").textContent = [
        seen(entry.workspace),
        seen(entry.id).slice(-8),
        entry.controller && t("controller") + " " + seen(entry.controller),
      ]
        .filter(Boolean)
        .join(" · ");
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
    const pending = items.filter((s) => s.status !== "busy");
    const working = items.length - pending.length;
    const failed = pending.filter((s) => s.status === "failed").length;
    const n = pending.reduce((total, row) => total + row.count, 0);
    count.hidden = !n;
    count.textContent = n ? String(n) : "";
    label(trigger, t("inbox") + (n ? " · " + n : "") + " (Alt+J)");
    const state = !online
      ? t("disconnected")
      : stale
        ? t("stale")
        : [
            n > failed && n - failed + " " + t("waiting"),
            failed && failed + " " + t("failed"),
            working && working + " " + t("busy"),
          ]
            .filter(Boolean)
            .join(" · ");
    const title = ["HEALIX", state].filter(Boolean).join(" · ");
    if (document.title !== title) document.title = title;
    byId("inboxStatus").textContent = state || t("idle");
    rows = pending.concat(items.filter((s) => s.status === "busy"));
    if (dialog.open) draw();
  }
  return { open, update, notify, reset };
}
