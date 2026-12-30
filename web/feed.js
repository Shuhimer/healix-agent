// One pane's bounded event window. The caller handles sequence validation,
// connection state and rendering. No DOM or socket is needed to replay rows.
export function timeline({ t, budget, evict = () => {} }) {
  const records = [];
  const tools = new Map();
  let stream = null;
  function reset() {
    records.length = 0;
    tools.clear();
    stream = null;
  }
  function add(row) {
    records.push(row);
    trim();
    return row;
  }
  function trim() {
    const cap = budget();
    if (records.length <= cap) return;
    for (const gone of records.splice(0, records.length - cap + 100)) {
      if (gone.call) tools.delete(gone.call);
      if (gone === stream) stream = null;
      evict(gone);
    }
  }
  function push(kind, p) {
    switch (kind) {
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
        item.done = kind !== "tool.output";
        item.failed = kind === "tool.failed";
        item.diff = p.diff;
        item.changed = true;
        if (item.done) tools.delete(p.call_id);
        break;
      }
      case "task.failed":
        add({ kind: "failure", text: p.error || t("failed") });
        break;
    }
  }
  return { records, push, reset, trim };
}
