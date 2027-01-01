// @ts-check
// The declarations are the SDK generator's output. The browser owns no retry
// queue. In particular a disconnect never turns an action into a new action.
/** @typedef {import('./proto').Event} SessionEvent */
/** @typedef {import('./proto').Hello} Hello */
export class Wire {
  /** @param {string} key what the login returned; the cookie alone opens nothing
   * @param {(event:SessionEvent, sub:string)=>void} receive
   * @param {()=>void} lost */
  constructor(key, receive, lost) {
    this.seq = 0;
    this.socket = new WebSocket(
      (location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/ws",
      // A browser cannot set another header here. The server answers with the
      // first one only.
      ["healix", "healix.key." + key],
    );
    const timeout = setTimeout(() => this.socket.close(), 10000);
    this.pending = new Map();
    this.ready = new Promise((resolve, reject) => {
      this.socket.onopen = () => {
        clearTimeout(timeout);
        resolve(true);
      };
      this.socket.onclose = () => {
        clearTimeout(timeout);
        reject(new Error());
        for (const p of this.pending.values()) p.reject(new Error());
        this.pending.clear();
        lost();
      };
    });
    this.socket.onmessage = ({ data }) => {
      try {
        const msg = JSON.parse(data);
        if (msg.method === "event") return receive(msg.params.event, msg.params.sub);
        if (msg.method === "event.batch") {
          const { events, sub } = msg.params;
          if (!Array.isArray(events) || events.length < 2 || events.length > 32 || !events[0]?.session)
            throw new Error();
          // Validate the entire group before advancing a single cursor.
          let last = 0;
          for (const event of events) {
            if (!Number.isSafeInteger(event.seq) || event.seq <= last || event.session !== events[0].session ||
                !["message.user", "message.assistant", "tool.output"].includes(event.kind)) throw new Error();
            last = event.seq;
          }
          for (const event of events) receive(event, sub);
          return;
        }
        const call = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (call && msg.error) {
          const outcome = msg.error.data?.outcome;
          const refused = msg.error.data?.reason !== "unknown_outcome" && outcome !== "pending" && outcome !== "unknown_outcome";
          call.reject(Object.assign(new Error(msg.error.message), { refused, outcome }));
        } else if (call) call.resolve(msg.result);
      } catch {
        this.socket.close();
      }
    };
  }
  /** @returns {Promise<Hello>} */
  async hello() {
    await this.ready;
    return this.call("hello", { protocol: 1, protocol_min: 1, role: "operator" });
  }
  /** @returns {Promise<import('./proto').SessionSummary[]>} */
  list() {
    return this.call("session.list");
  }
  /** @param {string} search @param {string | undefined} cursor */
  history(search, cursor) {
    return this.call("session.list", { page: true, limit: 100, search, search_workspace: true, cursor });
  }
  // Follow the live cursor independently of the recent history limit.
  async live() {
    const rows = new Map();
    const visited = new Set();
    let cursor;
    do {
      const page = await this.call("session.list", { live: true, limit: 100, cursor });
      for (const row of page.rows) rows.set(row.id, row);
      cursor = page.next_cursor;
      if (visited.has(cursor)) throw new Error();
      visited.add(cursor);
    } while (cursor != null);
    return rows;
  }
  /** @param {import('./proto').Submit} body */
  submit(body, request = crypto.randomUUID()) {
    return this.call("task.submit", { ...body, request_id: request });
  }
  /** @param {import('./proto').CreateSession} body */
  create(body) {
    return this.call("session.create", body, true);
  }
  /** @param {string} method @param {object} [params] @returns {Promise<any>} */
  async call(method, params = {}, change = false) {
    if (this.socket.readyState !== WebSocket.OPEN || this.pending.size >= 64) throw new Error();
    const id = ++this.seq;
    if (change) params = { ...params, request_id: crypto.randomUUID() };
    const data = JSON.stringify({ jsonrpc: "2.0", method, id, params });
    const timer = setTimeout(() => this.socket.close(), 30000);
    try {
      return await new Promise((resolve, reject) => {
        this.pending.set(id, { resolve, reject });
        this.socket.send(data);
      });
    } finally {
      this.pending.delete(id);
      clearTimeout(timer);
    }
  }
}
