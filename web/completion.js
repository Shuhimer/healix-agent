// One composer owns its queries, command previews and keyboard selection.
import { seen } from "./text.js";

/** @typedef {import('./proto').Hello} Hello */
/** @typedef {{sid:string, hello:Hello, link:{call:(method:string, params:object) => Promise<any>}, online:boolean, canAct:boolean}} Context */
const views = ["help", "sessions", "activity", "agents", "jobs", "status", "context", "changes", "mcp", "permissions", "model", "effort"];
const aliases = new Map(Object.entries({resume:"sessions",history:"sessions",diff:"changes",cancel:"stop",models:"model",cost:"usage"}));
const operations = new Map(Object.entries({fork:"sessions",compact:"sessions",plan:"session.guarded_update",review:"commands",undo:"session.undo_file"}));
views.push("usage");
const builtins = [...views, "new", "stop", ...operations.keys()];
const terminal = ["shell", "editor", "login", "logout", "settings", "config"];
const commandName = /^[\p{L}\p{N}_.:-]+$/u;
const capable = (s, name) => s.hello.capabilities?.includes(name);
const writable = (s) => s?.online && s.canAct && s.hello?.role === "operator";
const liveTask = (info) =>
  info.recent_tasks?.find((task) =>
    ["running", "waiting_for_input", "waiting_for_approval"].includes(task.state),
  );

function node(tag, cls, text = "") {
  const el = document.createElement(tag);
  el.className = cls;
  el.textContent = text;
  return el;
}

function button(cls, text, click) {
  const el = node("button", cls, text);
  el.type = "button";
  el.onclick = click;
  return el;
}

// Match named() in crates/agent/src/attach.rs. Keep the remainder of the
// prompt untouched when completing before another word or closing delimiter.
function mention(prefix) {
  const match = /(?:^|[\p{White_Space}([{"'])@(?:"([^"\n]*)|([^\p{White_Space}"]*))$/u.exec(prefix);
  if (!match) return;
  const query = match[1] ?? match[2];
  const start = prefix.length - query.length - (match[1] === undefined ? 1 : 2);
  return { query, start };
}

// An inserted name must round-trip through the daemon's prompt parser as
// exactly one mention. In particular a space followed by @ starts another.
function safe(name) {
  return (
    typeof name === "string" &&
    name &&
    seen(name) === name &&
    !/^@.* /u.test(name) &&
    !/["\\\n\t]|<untrusted|[\p{White_Space}([{"']@|^(?:\/|~\/|[a-z]:)|(?:^|\/)\.\.?(?:\/|$)/iu.test(name)
  );
}

function paths(names, query) {
  return names
    .filter((name) => safe(name) && !(name.endsWith("/") && name === query))
    .slice(0, 50)
    .map((name) => {
      const dir = name.endsWith("/");
      const quote = /\s/.test(name);
      return { label: name, insert: "@" + (quote ? '"' : "") + name + (quote && !dir ? '"' : ""), dir };
    });
}

/** @param {{draft:HTMLTextAreaElement, form:HTMLFormElement, t:(key:string)=>string,
 * context:()=>Context|null, catalog?:()=>Record<string,string>, action:(name:string, argument?:string)=>Promise<unknown>}} options */
export function completion({ draft, form, t, context, action, catalog = () => ({}) }) {
  const panel = node("div", "cmd-panel");
  panel.hidden = true;
  form.before(panel);
  const menu = button("cmd-menu", "/", openViews);
  (form.querySelector(".bar") || form).prepend(menu);
  const announce = node("span", "cmd-announce");
  announce.setAttribute("role", "status");
  form.append(announce);
  let revision = 0,
    choices,
    timer,
    pending,
    looking = false,
    commands;
  let composing = false,
    confirmed = false,
    ended = -Infinity;

  function dismiss() {
    revision++;
    choices = pending = undefined;
    clearTimeout(timer);
    panel.hidden = true;
    panel.replaceChildren();
    announce.textContent = "";
    menu.setAttribute("aria-expanded", "false");
  }
  function reset() {
    dismiss();
    composing = false;
    commands = undefined;
    menu.setAttribute("aria-label", t("cmdMenu"));
    menu.title = t("cmdMenu");
  }
  reset();

  function snapshot() {
    return { ...context(), revision, text: draft.value, pos: draft.selectionStart };
  }
  function current(s) {
    const now = context();
    return (
      now?.online &&
      now.sid === s.sid &&
      now.link === s.link &&
      s.revision === revision &&
      s.text === draft.value
    );
  }
  function editable(s) {
    return current(s) && writable(context()) && !draft.readOnly && !draft.disabled;
  }
  function atCaret(s) {
    return editable(s) && !composing && s.pos === draft.selectionStart && s.pos === draft.selectionEnd;
  }
  function open(title, ...children) {
    choices = undefined;
    const header = node("div", "cmd-head");
    header.append(
      node("strong", "cmd-heading", title),
      button("cmd-close", t("close"), () => {
        dismiss();
        (draft.disabled ? menu : draft).focus();
      }),
    );
    panel.replaceChildren(header, ...children);
    panel.hidden = false;
    panel.scrollTop = 0;
    announce.textContent = title;
  }
  function openViews() {
    if (!panel.hidden) return dismiss();
    const s = snapshot();
    if (!s.sid || !s.online) return;
    const items = views.map((name) =>
      button("cmd-view", "/" + name + " · " + t("cmd_" + name), () => {
        if (current(s)) return run(name, "", true);
      }),
    );
    open(t("cmdMenu"), ...items);
    menu.setAttribute("aria-expanded", "true");
    items[0].focus();
  }
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      dismiss();
      (draft.disabled ? menu : draft).focus();
    }
  });

  function highlight() {
    const { rows, index } = choices;
    rows.forEach((row, i) => row.setAttribute("aria-current", String(index === i)));
    rows[index].scrollIntoView({ block: "nearest" });
    announce.textContent = index + 1 + "/" + rows.length + " " + rows[index].textContent;
  }
  function suggest(s, start, items, title) {
    if (!atCaret(s) || !items.length) return;
    const rows = items.map((item) => {
      const row = button("cmd-option", item.label, () => {
        if (!atCaret(s)) return;
        const end = s.pos + Number(s.text.startsWith('@"', start) && s.text[s.pos] === '"');
        const space = item.dir || /^(?:\s|[,.;:!?)\]}"'])/.test(s.text.slice(end)) ? "" : " ";
        draft.setRangeText(item.insert + space, start, end, "end");
        draft.focus();
        draft.dispatchEvent(new Event("input", { bubbles: true }));
      });
      if (item.detail) row.append(node("small", "cmd-detail", item.detail));
      return row;
    });
    const index = Math.max(
      0,
      rows.findIndex((row) => row.textContent === choices?.rows[choices.index].textContent),
    );
    open(title, ...rows);
    choices = { rows, index, s };
    highlight();
  }

  // Only one file.find at a time. Edits replace the pending query, including
  // while the previous lookup is still in flight.
  async function lookup() {
    if (looking || !pending) return;
    const { s, query, start } = pending;
    pending = undefined;
    if (!atCaret(s)) return;
    looking = true;
    try {
      const result = await s.link.call("file.find", { session: s.sid, query });
      if (atCaret(s)) suggest(s, start, paths(result.files, query), t("cmdFiles"));
    } catch {
      if (atCaret(s)) open(t("cmdUnavailable"));
    } finally {
      looking = false;
      if (pending) lookup();
    }
  }

  function custom(s) {
    if (!capable(s, "commands")) return Promise.resolve([]);
    if (commands?.link !== s.link || commands.sid !== s.sid) {
      const list = s.link
        .call("command.list", { session: s.sid })
        .then((reply) =>
          reply.commands.filter(
            ({ name }) =>
              commandName.test(name) &&
              !builtins.includes(name) &&
              !terminal.includes(name) &&
              seen(name) === name,
          ),
        );
      commands = { link: s.link, sid: s.sid, list };
    }
    return commands.list;
  }
  function slash(s, extra = []) {
    const query = s.text.slice(1, s.pos).toLowerCase();
    const names = builtins.map((name) => ({ name, description: t("cmd_" + name) }));
    const shortcuts = [...aliases].filter(([name]) => !extra.some(c => c.name === name))
      .map(([name, target]) => ({name, description: t("cmd_" + target)}));
    const local = Object.entries(catalog())
      .filter(([name]) => !builtins.includes(name) && !aliases.has(name) && !extra.some(c => c.name === name))
      .map(([name,description]) => ({name,description,source:t("cmdTerminal")}));
    const items = [...names, ...shortcuts, ...extra, ...local]
      .filter(
        ({ name, description }) =>
          name.toLowerCase().startsWith(query) || (query && description?.toLowerCase().includes(query)),
      )
      .sort(
        (a, b) =>
          Number(b.name.toLowerCase().startsWith(query)) - Number(a.name.toLowerCase().startsWith(query)),
      )
      .slice(0, 50)
      .map(({ name, description, source }) => ({
        label: "/" + name,
        insert: "/" + name,
        detail: [seen(description), seen(source)].filter(Boolean).join(" · "),
      }));
    suggest(s, 0, items, t("cmdMenu"));
  }
  function input() {
    dismiss();
    const s = snapshot();
    if (!s.sid || !atCaret(s)) return;
    const prefix = s.text.slice(0, s.pos);
    if (/^\/[^\s/]*$/.test(prefix) && (s.pos === s.text.length || /\s/.test(s.text[s.pos]))) {
      slash(s);
      if (capable(s, "commands")) {
        custom(s)
          .then((items) => {
            if (atCaret(s)) slash(s, items);
          })
          .catch(() => {
            if (current(s)) commands = undefined;
          });
      }
      return;
    }
    commands = undefined;
    const token = mention(prefix);
    if (!token || !capable(s, "files")) return;
    timer = setTimeout(() => {
      pending = { s, ...token };
      lookup();
    }, 150);
  }

  draft.addEventListener("compositionstart", () => {
    composing = true;
    confirmed = false;
    dismiss();
  });
  draft.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (composing || e.isComposing || e.keyCode === 229)) confirmed = true;
  });
  draft.addEventListener("compositionend", () => {
    composing = false;
    ended = confirmed ? -Infinity : performance.now();
    input();
  });
  draft.addEventListener("selectionchange", () => {
    if (choices && !atCaret(choices.s)) dismiss();
  });
  function key(event) {
    if (event.isComposing || composing || event.keyCode === 229) return event.key === "Enter";
    // Some browsers report compositionend just before the confirming Enter.
    if (event.key === "Enter" && performance.now() - ended < 50) return true;
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return false;
    if (event.key === "Escape") {
      const visible = !panel.hidden;
      dismiss();
      return visible;
    }
    if (!choices || !atCaret(choices.s)) return false;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const n = choices.rows.length;
      choices.index = (choices.index + (event.key === "ArrowDown" ? 1 : -1) + n) % n;
      highlight();
      return true;
    }
    if (event.key !== "Tab" && event.key !== "Enter") return false;
    choices.rows[choices.index].onclick();
    return true;
  }

  function clear(s) {
    if (!current(s)) return;
    draft.value = "";
    draft.dispatchEvent(new Event("input", { bubbles: true }));
  }

  function confirm(s, label, operation, cls = "cmd-confirm") {
    const confirmButton = button(cls, label, async () => {
      if (confirmButton.disabled || !editable(s)) return;
      confirmButton.disabled = true;
      try {
        if ((await operation()) !== false) clear(s);
        // The submission owner may already have cleared the draft.
        if (revision === s.revision) dismiss();
      } catch {
        if (current(s)) open(t("unknown"));
      }
    });
    return confirmButton;
  }

  function literal(s) {
    return confirm(s, t("cmdLiteral"), () => action("send", s.text), "cmd-literal");
  }

  function result(name, data) {
    if (name === "usage") {
      const cost = data.cost;
      const amounts = Object.entries(cost?.amounts || {});
      return [
        t("input") + " · " + seen(data.input_tokens ?? "—"),
        t("output") + " · " + seen(data.output_tokens ?? "—"),
        ...amounts.map(([currency,value]) => seen(currency) + " " + seen(value)),
        ...(!amounts.length || cost?.unpriced ? [t("cmdUnpriced")] : []),
        ...(cost?.unknown ? [t("cmdMissing") + " " + seen(cost.unknown)] : []),
        ...(Object.keys(cost?.estimated || {}).length || (amounts.length && !cost?.reported) ? [t("cmdEstimatedCost")] : []),
      ].join("\n");
    }
    if (name === "permissions") {
      const scope = data.auto_approve;
      const lines = [scope ? t("autoFiles") + " · " + t("autoScope") : t("autoInactive")];
      if (scope) {
        if (scope.cargo) lines.push("cargo check / build / test / clippy");
        if (scope.node) lines.push("npm test / npm run build");
        lines.push(
          scope.bound ? t("autoBound") : t("autoWaiting"),
          scope.minutes ? Math.ceil(scope.remaining_secs / 60) + " " + t("autoMinutes") : t("autoTask"),
          scope.reject ? t("autoReject") : t("autoAsk"),
          t("autoUses") + " " + Number(scope.uses),
        );
      }
      lines.push("", t(data.rows.length ? "autoRecent" : "autoEmpty"));
      const known = ["write", "edit", "cargo", "npm", "outside_scope", "scope_changed", "used"];
      for (const row of data.rows.slice(0, 20)) {
        const key = known.includes(row.reason) ? row.reason : "unknown";
        lines.push(seen(row.at ?? "—") + " · " + t("autoReason_" + key));
      }
      return lines.join("\n");
    }
    if (name === "mcp") {
      return data.map((m) => [m.server, m.state, m.tools].map(seen).join(" · ")).join("\n") || t("cmdNoMcp");
    }
    const fields =
      name === "status"
        ? [
            ["session", data.name],
            ["cwd", data.workspace],
            ["cmdModel", data.model],
            ["cmdState", data.state],
            ["controller", data.controller],
          ]
        : [
            ["cmdMessages", data.messages],
            ["cmdEstimated", data.estimated_tokens],
            ["cmdWindow", data.context_window],
            ["input", data.input_tokens],
            ["output", data.output_tokens],
            ["cmdCached", data.cached_tokens],
          ];
    return fields.map(([label, value]) => t(label) + " · " + seen(value ?? "—")).join("\n");
  }

  async function run(name, args, fromMenu = false) {
    dismiss();
    const s = snapshot();
    if (!s.sid || !s.online || (!fromMenu && !editable(s))) return;
    const call = (method, params) => s.link.call(method, { session: s.sid, ...params });
    const done = () => (fromMenu ? dismiss() : clear(s));
    try {
      if (aliases.has(name) && !(await custom(s)).some(c => c.name === name)) name = aliases.get(name);
      if (!current(s)) return;
      if (name === "help") {
        const query = args === "all" ? "" : args.replace(/^\//,"").toLowerCase();
        const rows = [
          ...builtins.map(k => "/" + k + " · " + t("cmd_" + k)),
          ...[...aliases].map(([k,target]) => "/" + k + " → /" + target),
          ...Object.entries(catalog()).filter(([k]) => !builtins.includes(k) && !aliases.has(k))
            .map(([k,value]) => "/" + k + " · " + value + " · " + t("cmdTerminal")),
        ].filter(row => row.toLowerCase().includes(query));
        done();
        open(t("cmdMenu"), node("p","cmd-help",t("cmdHelp")),node("pre","cmd-result",rows.join("\n") || t("cmdUnknown")));
        return;
      }
      if (operations.has(name)) {
        if (!editable(s) || !capable(s, operations.get(name)) || (name === "plan" && !capable(s,"plan")) ||
            (args && !["review","compact","fork"].includes(name))) return open(t("cmdUnavailable"));
        const data = await call("session.get");
        if (!editable(s)) return;
        let argument = args;
        let source = "";
        if (name === "review") {
          const reply = await call("command.list");
          const review = reply.commands.find(c => c.name === "review");
          if (!review || !editable(s)) return;
          source = seen(review.source);
          argument = (await call("command.expand", {name, arguments:args})).prompt;
          if (!editable(s) || typeof argument !== "string" || !argument.trim()) return;
        }
        open(t("cmd_" + name),
          node("p","cmd-source",[s.hello.hostname,data.name,s.sid,source].filter(Boolean).map(seen).join(" · ")),
          node("pre","cmd-preview",seen(argument || t("cmd_" + name))),
          confirm(s,t("cmd_" + name),() => action(name,argument)));
        return;
      }
      if (!builtins.includes(name)) {
        const found = commandName.test(name) && (await custom(s)).find((c) => c.name === name);
        if (!editable(s)) return;
        if (!found && Object.hasOwn(catalog(),name)) {
          return open(t("cmdTerminal"),node("pre","cmd-result","/" + name + " · " + catalog()[name]));
        }
        if (!found) return open(t("cmdUnknown"), literal(s));
        const { prompt } = await call("command.expand", { name, arguments: args });
        if (!editable(s)) return;
        if (typeof prompt !== "string" || !prompt.trim()) throw new Error();
        open(
          t("cmdPreview"),
          node("p", "cmd-source", "/" + name + " · " + seen(found.source)),
          node("pre", "cmd-preview", seen(prompt)),
          confirm(s, t("cmdSubmit"), () => action("send", prompt)),
          literal(s),
        );
        return;
      }
      if (["activity", "jobs", "agents"].includes(name)) {
        if ((await action(name, args)) !== false && current(s)) done();
        return;
      }
      if (
        args ||
        (name === "permissions" && !capable(s, "session.auto_history")) ||
        (name === "effort" && (!capable(s, "session.guarded_update") || !capable(s, "session.effort") || !editable(s))) ||
        (name === "model" && (!capable(s, "session.guarded_update") || !capable(s, "models") || !editable(s))) ||
        (name === "mcp" && !capable(s, "mcp")) ||
        (name === "changes" && !capable(s, "undo"))
      ) {
        return open(t("cmdUnavailable"), ...(fromMenu ? [] : [literal(s)]));
      }
      if (["new", "changes", "sessions", "model", "effort"].includes(name)) {
        if ((await action(name)) !== false && current(s)) done();
        return;
      }
      const method =
        { permissions: "session.auto_history", context: "session.context", mcp: "mcp.list" }[name] ?? "session.get";
      const data = await call(method);
      if (!current(s)) return;
      if (name === "stop") {
        const task = liveTask(data);
        if (!editable(s)) return;
        if (!task?.id) return open(t("cmdInactive"));
        open(
          t("cmdInterrupt"),
          node("p", "cmd-source", [s.hello.hostname, data.name, s.sid, task.id].map(seen).join(" · ")),
          node("pre", "cmd-preview", seen(task.prompt)),
          confirm(s, t("stop"), async () => {
            const latest = await call("session.get");
            if (!editable(s) || liveTask(latest)?.id !== task.id) throw new Error();
            return action("stop");
          }),
        );
        return;
      }
      const text = result(name, data);
      done();
      const edit = [];
      if (name === "permissions" && capable(s, "session.guarded_update") && writable(context())) {
        const after = snapshot();
        edit.push(button("cmd-settings", t("settingMode"), () => {
          if (!editable(after)) return;
          dismiss();
          return action("permission");
        }));
      }
      open(t("cmd_" + name), ...edit, node("pre", "cmd-result", text));
    } catch {
      if (current(s)) open(t("cmdUnavailable"), ...(fromMenu ? [] : [literal(s)]));
    }
  }
  async function submit(text) {
    if (!text.startsWith("/")) {
      dismiss();
      return false;
    }
    const name = text.slice(1).split(/\s/, 1)[0];
    await run(name, text.slice(name.length + 1).trim());
    return true;
  }
  return { input, key, submit, reset };
}

// A single unsent image stays in this composer. The server validates the
// original bytes again, enforces the session's budget and checks the model.
export function imageDraft({ $, t, allowed, sync, notice, openReader }) {
  const input = $("pictureInput"), preview = $("picture"), picker = $("pictureChoose");
  const canvas = preview.querySelector("canvas"), remove = preview.querySelector('[data-label="pictureRemove"]');
  const replace = $("pictureReplace"), zoom = $("pictureZoom");
  let original;
  const draft = $("prompt");
  let data = "", loading = false, generation = 0;
  function clear() {
    generation++;
    if (!loading && !data) return;
    original = null;
    data = input.value = "";
    loading = false;
    preview.hidden = true;
    canvas.getContext("2d").clearRect(0, 0, 44, 44);
  }
  async function add(files, replacing = false) {
    if (!allowed()) return notice(t("picturePrompt"));
    const file = files[0];
    if (loading || (data && !replacing) || files.length !== 1 || !file.size || file.size > 3750000 ||
        !["image/png", "image/jpeg", "image/webp"].includes(file.type)) return notice(t("pictureType"));
    const revision = ++generation;
    loading = true;
    sync();
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const ascii = (at, n) => String.fromCharCode(...bytes.slice(at, at+n));
      const valid = file.type === "image/png" ? ascii(0, 8) === "\x89PNG\r\n\x1a\n"
        : file.type === "image/jpeg" ? ascii(0, 3) === "\xff\xd8\xff"
        : ascii(0, 4) === "RIFF" && ascii(8, 4) === "WEBP";
      if (!valid) throw new Error();
      const bitmap = await createImageBitmap(file, { resizeWidth: 44, resizeHeight: 44 });
      try {
        if (revision !== generation || !allowed()) return;
        canvas.getContext("2d").drawImage(bitmap, 0, 0);
      } finally {
        bitmap.close();
      }
      const parts = [];
      for (let i = 0; i < bytes.length; i += 8192) parts.push(String.fromCharCode(...bytes.subarray(i, i + 8192)));
      original = file;
      data = btoa(parts.join(""));
      preview.hidden = false;
      notice();
      draft.focus();
    } catch {
      if (revision === generation) notice(t("pictureType"));
    } finally {
      if (revision === generation) {
        loading = false;
        sync();
      }
    }
  }
  picker.onclick = () => {
    if (allowed()) input.click();
  };
  input.onchange = () => {
    if (input.files.length) add(Array.from(input.files), !!data);
    input.value = "";
  };
  replace.onclick = picker.onclick;
  zoom.onclick = async () => {
    if (!original || loading) return;
    const version = generation;
    try {
      const bitmap = await createImageBitmap(original);
      try {
        if (version !== generation || !zoom.isConnected || !allowed()) return;
        const large = document.createElement("canvas");
        const factor = Math.min(1, 2000 / Math.max(bitmap.width, bitmap.height));
        large.width = Math.max(1, bitmap.width * factor);
        large.height = Math.max(1, bitmap.height * factor);
        large.getContext("2d").drawImage(bitmap, 0, 0, large.width, large.height);
        openReader(t("zoom"), large);
      } finally { bitmap.close(); }
    } catch { notice(t("pictureType")); }
  };
  remove.onclick = () => {
    clear();
    sync();
    draft.focus();
  };
  draft.onpaste = e => {
    if (!e.clipboardData?.files.length) return;
    e.preventDefault();
    add(e.clipboardData.files);
  };
  const compose = $("compose");
  compose.ondragover = e => {
    if (e.dataTransfer?.types.includes("Files")) e.preventDefault();
  };
  compose.ondrop = e => {
    if (!e.dataTransfer?.files.length) return;
    e.preventDefault();
    add(e.dataTransfer.files);
  };
  return {
    clear,
    pending: () => loading,
    revision: () => generation,
    data: () => data,
    sync(supported, pending) {
      picker.hidden = !supported;
      picker.disabled = !allowed() || loading || !!data;
      replace.disabled = zoom.disabled = !allowed() || loading;
      remove.disabled = pending;
    },
  };
}
