import { Link } from "./bridge.js";
import type { Options } from "./bridge.js";
import type { CreateSession, Event, SessionSummary, Submit, TaskResultPage, TaskSummary } from "./proto.js";

export { HealixError } from "./bridge.js";
export type { Options } from "./bridge.js";
export type * from "./proto.js";

export type RunOptions = Pick<Submit, "model" | "images" | "max_steps" | "timeout_secs" | "join">;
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
    const { images, join, model, max_steps, timeout_secs } = options;
    if (images?.length) this.link.require("images");
    if (join) this.link.require("tasks.join");
    const session = this.id;
    const { id } = await this.link.request<TaskSummary>(
      "task.submit",
      { session, prompt, images, join, model, max_steps, timeout_secs },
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
        const s = await link.request<SessionSummary>("session.create", params, true);
        return resume(s.id);
      },
      resume,
    },
    reconnect: () => link.connect(),
    close: () => link.close(),
  };
}
