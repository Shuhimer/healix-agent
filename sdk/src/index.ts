import { Link } from "./bridge.js";
import type { Options } from "./bridge.js";
import type { Compaction, FileChange, Profile, CreateSession, Event, SessionSummary, Submit, TaskResultPage, TaskSummary } from "./proto.js";

export { HealixError } from "./bridge.js";
export type { Options } from "./bridge.js";
export type * from "./proto.js";

export type Effort = "default" | "low" | "medium" | "high" | "xhigh";
export type RunOptions = Pick<Submit, "model" | "images" | "max_steps" | "timeout_secs" | "join"> & { effort?: Effort };
export type RunEvent =
  | { type: "submitted"; id: string }
  | { type: "result"; task: TaskSummary }
  | { type: "text"; text: string; event: Event }
  | { type: "reset" | "event"; event: Event }
  | { type: "approval"; event: Event; approve(): Promise<void>; deny(): Promise<void> }
  | { type: "question"; event: Event; answer(text: string): Promise<void> }
  | { type: "plan"; event: Event; answer(decision: "yes" | "no"): Promise<void> };

export class Session {
  constructor(
    private readonly link: Link,
    readonly id: string,
    readonly readOnly: boolean,
  ) {}
  private readonly reviews = new WeakMap<FileChange, string>();

  async get() {
    return this.link.request<SessionSummary>("session.get", { session: this.id });
  }

  private writable(capability: string) {
    if (this.readOnly) throw this.link.error("DENIED");
    this.link.require(capability);
  }

  private async update(expected: SessionSummary, patch: object) {
    this.writable("session.guarded_update");
    if (expected?.id !== this.id) throw this.link.error("DENIED");
    const { model, permission, effort, planning, accept_edits, auto_approve } = expected;
    const expected_mode = { model, permission, effort, planning, accept_edits, auto_approve: !!auto_approve };
    return this.link.request<SessionSummary>("session.update", { session: this.id, expected_mode, ...patch }, true);
  }

  async setModel(model: string, expected: SessionSummary) {
    return this.update(expected, { model });
  }

  async setEffort(effort: Effort, expected: SessionSummary) {
    this.writable("session.effort");
    return this.update(expected, { effort });
  }

  async setPermission(mode: Profile | "accept_edits" | "plan", expected: SessionSummary) {
    const patch = mode === "plan" ? { planning: true } :
      { permission: mode === "accept_edits" ? "interactive" : mode, accept_edits: mode === "accept_edits" };
    return this.update(expected, patch);
  }

  async fork(name?: string, history = true) {
    this.writable("sessions");
    return this.link.request<SessionSummary>("session.fork", { session: this.id, name, history }, true);
  }

  async compact(focus = "") {
    this.writable("sessions");
    return this.link.request<Compaction>("session.compact", { session: this.id, focus }, true);
  }

  async fileChanges() {
    this.link.require("session.undo_file");
    const rows = await this.link.request<FileChange[]>("session.file_changes", { session: this.id });
    for (const row of rows) {
      Object.freeze(row);
      if (!this.readOnly && row.can_undo === true && !row.changed_since &&
          Number.isSafeInteger(row.file_id) && Number.isSafeInteger(row.last)) {
        this.reviews.set(row, this.link.hello.client_id);
      }
    }
    return rows;
  }

  async undoFile(file: FileChange, options: { confirm: true }) {
    this.writable("session.undo_file");
    if (options?.confirm !== true || !this.reviews.has(file) ||
        this.reviews.get(file) !== this.link.hello.client_id) throw this.link.error("DENIED");
    this.reviews.delete(file);
    await this.link.request("session.undo_file", { session: this.id, file_id: file.file_id, last: file.last }, true);
  }

  async tasks() {
    return this.link.request<TaskSummary[]>("task.list", { session: this.id });
  }
  async result(id: string) {
    const task = await this.link.request<TaskSummary>("task.get", { id });
    if (task.session !== this.id) throw this.link.error("DENIED");
    const cut = task.result_truncated ?? Buffer.byteLength(task.result) > 4000;
    if (cut) {
      if (!this.link.hello.capabilities.includes("task.result")) throw this.link.error("TRUNCATED");
      const parts: string[] = [];
      let total: number | undefined;
      let offset = 0;
      do {
        const page = await this.link.request<TaskResultPage>("task.result", {
          id: task.id,
          attempt: task.attempt,
          offset,
        });
        total ??= page.total;
        if (!Number.isSafeInteger(total) || total !== page.total || typeof page.text !== "string" || !page.text)
          throw this.link.error("FRAME");
        offset += Buffer.byteLength(page.text);
        if (offset > total) throw this.link.error("FRAME");
        parts.push(page.text);
      } while (offset < total);
      task.result = parts.join("");
    }
    task.result_truncated = false;
    return task;
  }
  events(after = 0, signal?: AbortSignal) {
    return this.link.events({ session: this.id }, after, signal);
  }
  async interrupt() {
    if (this.readOnly) throw this.link.error("DENIED");
    await this.link.request("session.interrupt", { session: this.id }, true);
  }
  async detach() {
    await this.link.request("session.detach", { session: this.id });
  }
  async *run(prompt: string, options: RunOptions = {}): AsyncGenerator<RunEvent> {
    if (this.readOnly) throw this.link.error("DENIED");
    const { images, join, model, effort, max_steps, timeout_secs } = options;
    if (effort !== undefined) this.link.require("session.effort");
    if (images?.length) this.link.require("images");
    if (join) this.link.require("tasks.join");
    const session = this.id;
    const { id } = await this.link.request<TaskSummary>(
      "task.submit",
      { session, prompt, images, join, model, effort, max_steps, timeout_secs },
      true,
    );
    yield { type: "submitted", id };
    // The server retains the final message but removes its deltas. When
    // replay crosses that boundary, only emit the unseen suffix.
    let partial = "";
    for await (const event of this.link.events({ session, task: id }, 0)) {
      const p = event.payload as Record<string, unknown>;
      if (event.task !== id || event.session !== session) continue;
      if (event.kind === "message.delta" && typeof p.text === "string") {
        partial += p.text;
        yield { type: "text", text: p.text, event };
      } else if (event.kind === "message.assistant" && typeof p.text === "string") {
        const text = p.text.startsWith(partial) ? p.text.slice(partial.length) : p.text;
        if (!p.text.startsWith(partial)) yield { type: "reset", event };
        partial = "";
        if (text) yield { type: "text", text, event };
        else yield { type: "event", event };
      } else if (event.kind === "message.reset") {
        partial = "";
        yield { type: "reset", event };
      } else if (event.kind === "approval.requested") {
        const { id: approval, fingerprint } = p;
        let sent = false;
        const decide = async (decision: "approve" | "deny") => {
          if (sent || !approval || !fingerprint) throw this.link.error("DENIED");
          sent = true;
          await this.link.request("approval.resolve", { id: approval, fingerprint, decision }, true);
        };
        try {
          yield { type: "approval", event, approve: () => decide("approve"), deny: () => decide("deny") };
        } finally {
          if (!sent) await decide("deny");
        }
      } else if (event.kind === "input.requested") {
        const question = p.id;
        if (p.plan) {
          this.link.require("plan");
          const { fingerprint } = p.plan as Record<string, unknown>;
          yield {
            type: "plan",
            event,
            answer: async (answer) => {
              if (answer !== "yes" && answer !== "no") throw this.link.error("DENIED");
              await this.link.request("plan.answer", { session, id: question, fingerprint, answer }, true);
            },
          };
        } else {
          yield {
            type: "question",
            event,
            answer: async (text) => {
              await this.link.request("question.answer", { session, question, text }, true);
            },
          };
        }
      } else {
        yield { type: "event", event };
        if (
          event.kind === "task.completed" ||
          event.kind === "task.failed" ||
          (event.kind === "task.progress" && p.state === "cancelled")
        ) {
          yield { type: "result", task: await this.result(id) };
          return;
        }
      }
    }
  }
}

export async function createHealix(options: Options = {}) {
  const link = new Link({ ...options });
  await link.connect();
  const resume = async (session: string, readOnly = false) => {
    const r = await link.request<{ mode: string; session: SessionSummary }>("session.attach", {
      session,
      mode: readOnly ? "read_only" : "interactive",
      or_readonly: true,
      tail: 1,
    });
    return new Session(link, r.session.id, r.mode !== "interactive");
  };
  return {
    get hello() {
      return structuredClone(link.hello);
    },
    models: {
      list: async () => {
        link.require("models");
        const { models } = await link.request<{ models: Array<{ model: string }> }>("model.list", { online: false });
        return models.map((row) => row.model);
      },
    },
    requestStatus: async (requestId: string) => {
      link.require("request.status");
      return link.request<{ outcome: "succeeded" | "failed" | "pending" | "unknown_outcome" }>(
        "request.status", { request_id: requestId },
      );
    },
    sessions: {
      list: async () => {
        if (!link.hello.capabilities.includes("session_pages"))
          return link.request<SessionSummary[]>("session.list");
        const instance = link.hello.instance_id;
        const sessions = new Map<string, SessionSummary>();
        const seen = new Set<string>();
        let cursor: string | null = null;
        for (;;) {
          const page: { rows: SessionSummary[]; next_cursor: string | null } = await link.request(
            "session.list",
            { page: true, cursor },
          );
          if (link.hello.instance_id !== instance) throw link.error("LOST");
          if (!Array.isArray(page?.rows) || page.rows.length > 100) throw link.error("FRAME");
          for (const row of page.rows) {
            if (typeof row?.id !== "string") throw link.error("FRAME");
            if (!sessions.has(row.id)) sessions.set(row.id, row);
          }
          cursor = page.next_cursor;
          if (cursor === null) return [...sessions.values()];
          if (!page.rows.length || typeof cursor !== "string" || seen.has(cursor)) throw link.error("FRAME");
          seen.add(cursor);
        }
      },
      create: async (params: Omit<CreateSession, "request_id"> = {}) => {
        if (params.effort != null) link.require("session.effort");
        const s = await link.request<SessionSummary>("session.create", params, true);
        return resume(s.id);
      },
      resume,
    },
    reconnect: () => link.connect(),
    close: () => link.close(),
  };
}
