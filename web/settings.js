// One modal per pane. Keep the choices and the snapshot for each opening
// together, so a late reply cannot change the next pane or connection.
import { seen } from "./text.js";

export function snapshot(row) {
  return {
    model: row.model,
    permission: row.permission,
    ...(row.effort !== undefined ? { effort: row.effort } : {}),
    accept_edits: row.accept_edits,
    planning: row.planning,
    auto_approve: !!row.auto_approve,
  };
}

function mode(row) {
  if (row.planning) return "plan";
  if (row.accept_edits && row.permission === "interactive") return "accept_edits";
  return row.permission;
}

export function settings({ $, t, context, review, saved, notice }) {
  const dialog = $("settings"), select = $("settingChoice"), apply = $("settingApply");
  const auto = dialog.querySelector("[data-auto]");
  let ticket;
  const capable = (s, name) => s.hello?.capabilities.includes(name);
  const available = (s, field) => s.canEdit && s.row?.kind === "chat" &&
    capable(s, "session.guarded_update") && (field !== "effort" || capable(s, "session.effort")) && (field !== "model" || capable(s, "models"));
  const label = (field) => t({model: "cmdModel", permission: "settingMode", effort: "settingEffort"}[field]);
  const value = (field, row) => field === "effort" ? row.effort || "default" : field === "model" ? row.model : mode(row);
  function display(field, v) {
    if (field === "effort") return v === "default" ? t("effortDefault") : seen(v);
    return field === "model" ? seen(v) || t("cmdModel") : t("mode_" + v);
  }
  const payload = (field, v) => {
    if (field === "effort") return { effort: v };
    if (field === "model") return { model: v };
    if (v === "plan") return { planning: true };
    return { permission: v === "accept_edits" ? "interactive" : v, accept_edits: v === "accept_edits" };
  };
  function close() {
    ticket = null;
    dialog.close();
    select.replaceChildren();
  }
  function current(key, s = context()) {
    return key && key === ticket && dialog.open && key.link === s.link && key.epoch === s.epoch &&
      available(s, key.field) &&
      JSON.stringify(key.expected) === JSON.stringify(snapshot(s.row));
  }
  function sync() {
    const s = context();
    if (ticket && !current(ticket, s)) close();
    for (const field of ["model", "effort", "permission"]) {
      const b = $(field);
      b.disabled = !available(s, field);
      const name = s.row ? display(field, value(field, s.row)) : label(field);
      if (field === "effort") {
        b.hidden = !capable(s, "session.effort");
        const initial = s.row?.effort_default;
        b.firstElementChild.textContent = s.row?.effort || initial || label(field);
      } else b.firstElementChild.textContent = name;
      b.title = label(field) + " · " + name + (b.disabled ? " · " + t("settingUnavailable") : "");
      b.setAttribute("aria-label", b.title);
    }
  }
  function choose() {
    const key = ticket;
    if (!current(key)) return;
    const next = select.value;
    apply.disabled = !key.choices.has(next) || next === key.before;
    if (key.field === "effort") {
      const initial = context().row.effort_default;
      $("settingHint").textContent = initial ? t("effortHint") + " · " + t("effortDefault") + " " + seen(initial) : t("effortDormant");
      return;
    }
    $("settingHint").textContent = key.field === "model"
      ? (next || t("settingNoModels")) : t("hint_" + next);
  }
  async function open(field) {
    const s = context();
    if (ticket || !available(s, field)) return false;
    const key = ticket = {
      field, epoch: s.epoch, link: s.link, expected: snapshot(s.row),
      before: value(field, s.row), choices: new Set(),
    };
    const title = label(field);
    dialog.setAttribute("aria-label", title);
    $("settingTitle").textContent = title;
    $("settingTarget").textContent = [s.hello.hostname, s.row.name, s.row.id].map(seen).join(" · ");
    $("settingBefore").textContent = t("settingCurrent") + " · " + display(field, key.before);
    select.setAttribute("aria-label", title);
    select.replaceChildren();
    select.disabled = apply.disabled = true;
    $("settingHint").textContent = t("settingLoading");
    $("settingWarning").hidden = !s.row.auto_approve;
    auto.hidden = field !== "permission" || !capable(s, "session.auto_approve");
    auto.textContent = t(s.row.auto_approve ? "autoOff" : "auto");
    dialog.showModal();
    try {
      if (field === "model") {
        // Only configured names. Never spend credentials on a service
        // lookup because a dialog was opened.
        const result = await s.link.call("model.list", { online: false });
        if (!current(key)) return false;
        for (const { model } of result.models) {
          if (typeof model === "string" && model && seen(model) === model && !/[\r\n\t]/u.test(model))
            key.choices.add(model);
        }
      } else if (field === "effort") {
        for (const level of ["default", "low", "medium", "high", "xhigh"]) key.choices.add(level);
      } else {
        key.choices.add("interactive");
        if (capable(s, "accept_edits")) key.choices.add("accept_edits");
        if (capable(s, "plan")) key.choices.add("plan");
        for (const level of ["read_only", "supervised", "autonomous"]) key.choices.add(level);
      }
      if (!key.choices.has(key.before)) select.add(new Option(t("settingChoose"), ""));
      for (const v of key.choices) select.add(new Option(display(field, v), v));
      select.value = key.choices.has(key.before) ? key.before : "";
      select.disabled = !key.choices.size;
      choose();
      if (!select.disabled) select.focus();
    } catch {
      if (current(key)) $("settingHint").textContent = t("cmdUnavailable");
    }
    return true;
  }
  dialog.onclose = () => {
    if (!dialog.open) close();
  };
  $("settingCancel").onclick = close;
  select.onchange = choose;
  auto.onclick = () => {
    if (!current(ticket) || auto.hidden || ticket.saving) return;
    close();
    review();
  };
  apply.onclick = async () => {
    const key = ticket;
    if (!current(key) || key.saving || !key.choices.has(select.value) || select.value === key.before) return;
    key.saving = true;
    select.disabled = apply.disabled = true;
    auto.hidden = true;
    const { row } = context();
    try {
      const changed = await key.link.call("session.update", {
        session: row.id, expected_mode: key.expected, ...payload(key.field, select.value),
      }, true);
      if (!current(key) || changed.id !== row.id) return;
      close();
      saved(changed);
    } catch (e) {
      if (!current(key)) return;
      close();
      notice(e.refused ? t("settingRefused") : t("unknown"));
    }
  };
  $("effort").onclick = () => open("effort");
  $("model").onclick = () => open("model");
  $("permission").onclick = () => open("permission");
  return { sync, close, open };
}
