import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { setTimeout as pause } from "node:timers/promises";
import { MAX_FRAME, PROTOCOL, PROTOCOL_MIN, messages } from "./proto.js";
import type { Hello, Event, Filter, Role } from "./proto.js";

export interface Options {
  executable?: string;
  home?: string;
  mode?: "daemon" | "standalone";
  language?: "en" | "ko";
  role?: Role;
  serverId?: string;
}

type Code = keyof typeof messages.en;
export class HealixError extends Error {
  constructor(
    readonly code: Code,
    language: "en" | "ko" = "en",
    readonly rpcCode?: number,
    readonly requestId?: string,
    readonly outcome?: "pending" | "not_started" | "unknown_outcome",
  ) {
    super(messages[language][code]);
    this.name = "HealixError";
  }
}

// Never forward command output, server error strings or user arguments into
// exceptions. A caller may use the stable error codes for its own messages.
type Reply = { resolve: (result: unknown) => void; reject: (error: HealixError) => void };
type Delivery = (value: Event | HealixError) => void;
const decoder = new TextDecoder("utf-8", { fatal: true });

class Bridge {
  private child;
  private next = 0;
  private pending = new Map<number, Reply>();
  private exit: Promise<void>;
  readonly subscriptions = new Map<string, Delivery>();
  failure?: HealixError;
  hello!: Hello;

  constructor(
    private options: Options,
    private clientId: string,
  ) {
    const args = options.home ? ["--home", options.home] : [];
    args.push("bridge", "--stdio");
    if (options.mode !== "daemon") args.push("--embedded");
    this.child = spawn(options.executable ?? "healix", args, {
      stdio: ["pipe", "pipe", "ignore"],
      shell: false,
      windowsHide: true,
    });
    this.exit = new Promise((resolve) =>
      this.child.once("close", () => {
        this.fail(this.error(this.hello ? "LOST" : "UNAVAILABLE"));
        resolve();
      }),
    );
    this.child.on("error", () => this.fail(this.error("UNAVAILABLE")));
    this.child.stdin.on("error", () => this.fail(this.error("LOST")));
    this.child.stdout.on("error", () => this.fail(this.error("LOST")));
  }

  error(code: Code, rpc?: number) {
    return new HealixError(code, this.options.language, rpc);
  }

  async start() {
    const ready = this.wait(0, 15000);
    let parts: Buffer[] = [],
      length = 0;
    this.child.stdout.on("data", (chunk: Buffer) => {
      try {
        while (chunk.length && !this.failure) {
          const pos = chunk.indexOf(10);
          const part = pos < 0 ? chunk : chunk.subarray(0, pos);
          length += part.length;
          if (length >= MAX_FRAME) throw this.error("FRAME");
          parts.push(part);
          if (pos < 0) break;
          this.receive(JSON.parse(decoder.decode(Buffer.concat(parts, length))));
          length = 0;
          parts = [];
          chunk = chunk.subarray(pos + 1);
        }
      } catch {
        this.fail(this.error("FRAME"));
      }
    });
    const marker = (await ready) as Record<string, unknown>;
    if (!marker["healix-bridge"] || marker.error) throw this.error("UNAVAILABLE");
    if ((marker.embedded === true) !== (this.options.mode !== "daemon")) throw this.error("VERSION");
    this.hello = await this.request<Hello>("hello", {
      protocol: PROTOCOL,
      protocol_min: PROTOCOL_MIN,
      role: this.options.role ?? "operator",
      client: { name: "healix-sdk", id: this.clientId },
    });
    const h = this.hello;
    if (
      !Number.isInteger(h?.protocol) ||
      h.protocol < PROTOCOL_MIN ||
      h.protocol > PROTOCOL ||
      !h.server_id ||
      !Array.isArray(h.capabilities) ||
      !["sessions", "tasks", "events.resume", "approvals"].every((c) => h.capabilities.includes(c))
    ) {
      throw this.error("VERSION");
    }
    if (this.options.serverId && this.options.serverId !== h.server_id) throw this.error("IDENTITY");
  }

  private receive(frame: any) {
    if (this.pending.has(0)) return this.pending.get(0)!.resolve(frame);
    if (frame.jsonrpc !== "2.0") throw this.error("FRAME");
    if (frame.method === "event") {
      const { sub, event } = frame.params;
      if (!Number.isSafeInteger(event.seq) || event.seq < 0 || typeof event.kind !== "string")
        throw this.error("FRAME");
      return this.subscriptions.get(sub)?.(event);
    }
    const reply = this.pending.get(frame.id);
    if (!reply) return;
    if (frame.error) {
      const n = frame.error.code;
      const code = n === -32003 ? "VERSION" : n === -32001 || n === -32002 ? "DENIED" : "RPC";
      const data = frame.error.data;
      const outcome = data?.outcome === "pending" || data?.outcome === "not_started" ? data.outcome
        : data?.reason === "unknown_outcome" ? "unknown_outcome" : undefined;
      reply.reject(new HealixError(code, this.options.language, n, undefined, outcome));
    } else reply.resolve(frame.result);
  }

  private wait(id: number, timeout: number): Promise<unknown> {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.fail(this.error("LOST")), timeout);
      const done = () => {
        clearTimeout(timer);
        this.pending.delete(id);
      };
      this.pending.set(id, {
        resolve: (v) => {
          done();
          resolve(v);
        },
        reject: (e) => {
          done();
          reject(e);
        },
      });
    });
  }

  async request<T>(method: string, params: object): Promise<T> {
    if (this.failure) throw this.failure;
    const id = ++this.next;
    const line = JSON.stringify({ jsonrpc: "2.0", method, id, params }) + "\n";
    if (Buffer.byteLength(line) > MAX_FRAME) throw this.error("FRAME");
    if (this.pending.size >= 64 || this.child.stdin.writableLength > MAX_FRAME) throw this.error("OVERFLOW");
    const reply = this.wait(id, 60000);
    this.child.stdin.write(line);
    return (await reply) as T;
  }

  private fail(e: HealixError) {
    if (this.failure) return;
    this.failure = e;
    for (const reply of this.pending.values()) reply.reject(e);
    for (const deliver of this.subscriptions.values()) deliver(e);
    this.child.stdin.end();
  }

  async close() {
    this.fail(this.error("CLOSED"));
    const deadline = setTimeout(() => this.child.kill("SIGKILL"), 5000);
    try {
      await this.exit;
    } finally {
      clearTimeout(deadline);
    }
  }
}

export class Link {
  private bridge!: Bridge;
  private connecting?: Promise<void>;
  private closed = false;
  private readonly clientId = randomUUID();
  constructor(private readonly options: Options) {}

  get hello() {
    return this.bridge.hello;
  }
  error(code: Code) {
    return new HealixError(code, this.options.language);
  }

  async connect() {
    if (this.closed) throw this.error("CLOSED");
    if (this.connecting) return this.connecting;
    if (this.bridge && this.options.mode !== "daemon") throw this.error("LOST");
    const expected = this.bridge?.hello?.server_id ?? this.options.serverId;
    this.connecting = (async () => {
      if (this.bridge) await this.bridge.close();
      if (this.closed) throw this.error("CLOSED");
      const next = new Bridge({ ...this.options, serverId: expected }, this.clientId);
      try {
        await next.start();
        if (this.closed) throw this.error("CLOSED");
        this.bridge = next;
      } catch (err) {
        await next.close();
        throw err;
      }
    })();
    try {
      await this.connecting;
    } finally {
      this.connecting = undefined;
    }
  }

  async close() {
    this.closed = true;
    await this.connecting?.catch(() => {});
    await this.bridge?.close();
  }

  async request<T>(method: string, params: object = {}, change = false): Promise<T> {
    if (this.closed) throw this.error("CLOSED");
    if (this.connecting || this.bridge.failure) throw this.error("LOST");
    if (!change) return this.bridge.request<T>(method, params);
    const id = randomUUID();
    try {
      return await this.bridge.request<T>(method, { ...params, request_id: id });
    } catch (e) {
      if (!(e instanceof HealixError)) throw e;
      throw new HealixError(e.code, this.options.language, e.rpcCode, id,
        e.code === "LOST" ? "unknown_outcome" : e.outcome);
    }
  }

  require(cap: string) {
    if (!this.hello.capabilities.includes(cap)) throw this.error("VERSION");
  }

  // Only subscriptions return after loss. No mutation or answer is retried.
  async *events(filter: Filter, after: number, signal?: AbortSignal): AsyncGenerator<Event> {
    let retries = 0;
    while (!this.closed && !signal?.aborted) {
      // Several readers can share a reconnect. A failed handshake consumes
      // the same budget as losing the pipe before receiving another event.
      if (this.connecting || this.bridge.failure) {
        const failed = this.bridge;
        const reason = failed.failure;
        if (reason && (!["LOST", "CLOSED"].includes(reason.code) || this.options.mode !== "daemon"))
          throw reason;
        if (retries >= 3) throw reason ?? this.error("LOST");
        retries++;
        try {
          if (this.connecting) await this.connecting;
          else {
            await pause(150 * retries);
            if (this.closed || signal?.aborted) return;
            if (this.bridge === failed) await this.connect();
          }
        } catch (err) {
          if (this.closed || signal?.aborted) return;
          if (
            !(err instanceof HealixError) ||
            !["LOST", "UNAVAILABLE"].includes(err.code) ||
            this.options.mode !== "daemon" ||
            retries >= 3
          ) throw err;
        }
        continue;
      }
      const bridge = this.bridge;
      const sub = randomUUID();
      const queue: Event[] = [];
      let wake: (() => void) | undefined;
      let error: HealixError | undefined;
      let bytes = 0;
      const notify = () => wake?.();
      signal?.addEventListener("abort", notify);
      bridge.subscriptions.set(sub, (value) => {
        if (error) return;
        if (value instanceof HealixError) error = value;
        else if (
          (bytes += Buffer.byteLength(JSON.stringify(value))) > 2 * MAX_FRAME ||
          queue.length >= 4096
        ) {
          error = this.error("OVERFLOW");
        } else queue.push(value);
        notify();
      });
      try {
        await bridge.request("event.subscribe", { sub, after, filter });
        while (!signal?.aborted) {
          const event = queue.shift();
          if (!event) {
            if (error) throw error;
            await new Promise<void>((resolve) => {
              wake = resolve;
            });
            continue;
          }
          bytes -= Buffer.byteLength(JSON.stringify(event));
          if (event.seq > 0 && event.seq <= after) continue;
          if (event.seq > 0) after = event.seq;
          retries = 0;
          yield event;
        }
        return;
      } catch (err) {
        if (this.closed || signal?.aborted) return;
        if (!bridge.failure || err !== bridge.failure) throw err;
      } finally {
        signal?.removeEventListener("abort", notify);
        bridge.subscriptions.delete(sub);
        if (!bridge.failure) await bridge.request("event.unsubscribe", { sub }).catch(() => {});
      }
    }
  }
}
