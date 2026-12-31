import { test } from "node:test";
import assert from "node:assert/strict";
import { syncBuiltinESMExports } from "node:module";
import childProcess from "node:child_process";
import { createHealix } from "../dist/index.js";

// Use real pipes with a deliberately small, old protocol peer.
for (const [name, hello] of [
  [
    "protocol too old",
    { protocol: 0, server_id: "old", capabilities: ["sessions", "tasks", "events.resume", "approvals"] },
  ],
  [
    "no resumable events",
    { protocol: 1, server_id: "old", capabilities: ["sessions", "tasks", "approvals"] },
  ],
])
  test(name, async (t) => {
    const spawn = childProcess.spawn;
    t.mock.method(childProcess, "spawn", (_file, _args, options) =>
      spawn(
        process.execPath,
        [
          "-e",
          `
    console.log(JSON.stringify({"healix-bridge":"old"}));
    process.stdin.once("data",()=>console.log(JSON.stringify({jsonrpc:"2.0",id:1,result:${JSON.stringify(hello)}})));
    process.stdin.resume();
  `,
        ],
        options,
      ),
    );
    syncBuiltinESMExports();
    try {
      await assert.rejects(createHealix({ mode: "daemon" }), { code: "VERSION" });
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
    }
  });

test("an unknown outcome is never submitted again", async (t) => {
  const spawn = childProcess.spawn;
  let calls = 0;
  t.mock.method(childProcess, "spawn", (_file, _args, options) => {
    calls++;
    return spawn(
      process.execPath,
      [
        "-e",
        `
      console.log(JSON.stringify({"healix-bridge":"test"}));
      require("node:readline").createInterface({input:process.stdin}).on("line",line=>{
        const {method,id} = JSON.parse(line);
        if(method==="task.submit") process.exit(1);
        const result = method==="hello" ?
          {protocol:1,server_id:"one",capabilities:["sessions","tasks","events.resume","approvals"]} :
          {mode:"interactive",session:{id:"x"}};
        console.log(JSON.stringify({jsonrpc:"2.0",id,result}));
      });
    `,
      ],
      options,
    );
  });
  syncBuiltinESMExports();
  try {
    const client = await createHealix({ mode: "daemon" });
    try {
      const session = await client.sessions.resume("x");
      await assert.rejects(session.run("change").next(), { code: "LOST" });
      assert.equal(calls, 1);
    } finally {
      await client.close();
    }
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

test("a reconnect never replaces the server identity", async (t) => {
  const spawn = childProcess.spawn;
  let generation = 0;
  t.mock.method(childProcess, "spawn", (_file, _args, options) =>
    spawn(
      process.execPath,
      [
        "-e",
        `
    console.log(JSON.stringify({"healix-bridge":"test"}));
    process.stdin.once("data",()=>console.log(JSON.stringify({jsonrpc:"2.0",id:1,result:{
      protocol:1,server_id:"server-${++generation}",capabilities:["sessions","tasks","events.resume","approvals"]
    }})));
    process.stdin.resume();
  `,
      ],
      options,
    ),
  );
  syncBuiltinESMExports();
  try {
    const client = await createHealix({ mode: "daemon" });
    try {
      await assert.rejects(client.reconnect(), { code: "IDENTITY" });
    } finally {
      await client.close();
    }
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  }
});

for (const outages of [0, 1, 2, 3]) test(
  `a broken pipe resumes only the subscription after ${outages} failed reconnects`,
  { timeout: 30000 },
  async (t) => {
    let generation = 0;
    const spawn = childProcess.spawn;
    t.mock.method(childProcess, "spawn", (_file, _args, options) =>
      spawn(
        process.execPath,
        [
          "-e",
          `
    const generation = ${++generation};
    if (generation > 1 && generation <= 1 + ${outages}) process.exit(1);
    console.log(JSON.stringify({"healix-bridge":"test"}));
    require("node:readline").createInterface({input:process.stdin}).on("line",line=>{
      const {id,method,params} = JSON.parse(line);
      const reply = result=>console.log(JSON.stringify({jsonrpc:"2.0",id,result}));
      switch(method) {
        case "hello":
          return reply({protocol:1,server_id:"one",capabilities:["sessions","tasks","events.resume","approvals"]});
        case "session.attach":
          if (generation!==1) process.exit(2);
          return reply({session:{id:"x"},mode:"read_only"});
        case "event.subscribe":
          if(params.after!==(generation===1?10:11)) process.exit(3);
          reply({});
          for(const seq of generation===1 ? [11] : [11,12,13]){
            const event={seq,kind:"tool.started",session:"x",payload:{}};
            console.log(JSON.stringify({jsonrpc:"2.0",method:"event",params:{event,sub:params.sub}}));
          }
          if(generation===1) setTimeout(()=>process.exit(0),100);
          return;
        case "event.unsubscribe":
          return reply({});
        default:process.exit(4);
      }
    });
  `,
        ],
        options,
      ),
    );
    syncBuiltinESMExports();
    try {
      const client = await createHealix({ mode: "daemon" });
      try {
        const session = await client.sessions.resume("x", true);
        const seen = [];
        if (outages === 3) {
          const events = session.events(10);
          assert.equal((await events.next()).value.seq, 11);
          await assert.rejects(events.next(), { code: "UNAVAILABLE" });
          assert.equal(generation, 4);
          return;
        }
        for await (const event of session.events(10)) {
          seen.push(event.seq);
          if (event.seq === 13) break;
        }
        assert.deepEqual(seen, [11, 12, 13]);
        assert.equal(generation, 2 + outages);
      } finally {
        await client.close();
      }
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
    }
  },
);

test("an old daemon cannot pass a shortened result off as complete", async () => {
  const { Session } = await import("../dist/index.js");
  const peer = {
    hello: { capabilities: ["tasks"] },
    async request(method, { id }) {
      assert.equal(method, "task.get");
      return { session: "x", id, result: id === "short" ? "ok" : "가".repeat(1340) };
    },
    error(code) {
      return Object.assign(new Error(code), { code });
    },
  };
  const session = new Session(peer, "x", true);
  assert.equal((await session.result("short")).result, "ok");
  await assert.rejects(session.result("long"), { code: "TRUNCATED" });
});

for (const paged of [true, false])
  test(`session history follows only advertised pages (paged=${paged})`, async (t) => {
    const spawn = childProcess.spawn;
    t.mock.method(childProcess, "spawn", (_file, _args, options) =>
      spawn(process.execPath, ["-e", `
        console.log(JSON.stringify({"healix-bridge":"test"}));
        require("node:readline").createInterface({input:process.stdin}).on("line",line=>{
          const {method,id,params} = JSON.parse(line);
          const hello = {protocol:1,server_id:"one",capabilities:["sessions","tasks","events.resume","approvals"]};
          if (${paged}) hello.capabilities.push("session_pages");
          const page = params?.cursor === "after" ? {rows:[{id:"b"}],next_cursor:null} : {rows:[{id:"a"}],next_cursor:"after"};
          const result = method==="hello" ? hello : params?.page ? page : [{id:"legacy"}];
          console.log(JSON.stringify({jsonrpc:"2.0",id,result}));
        });
      `], options),
    );
    syncBuiltinESMExports();
    try {
      const client = await createHealix({ mode: "daemon" });
      try {
        assert.deepEqual((await client.sessions.list()).map((row) => row.id), paged ? ["a", "b"] : ["legacy"]);
      } finally {
        await client.close();
      }
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
    }
  });

test("missing capabilities fail before sending a mutation or a review", async () => {
  const { Session } = await import("../dist/index.js");
  const peer = {
    require(cap) { throw Object.assign(new Error(cap), { code: "VERSION" }); },
    request() { assert.fail("unexpected RPC"); },
  };
  const s = new Session(peer, "s", false);
  await assert.rejects(s.fileChanges(), { code: "VERSION" });
  await assert.rejects(s.setPermission("interactive", { id: "s" }), { code: "VERSION" });
  await assert.rejects(s.run("prompt", { effort: "high" }).next(), { code: "VERSION" });
});

test("effort travels on the submitted task only", async () => {
  const { Session } = await import("../dist/index.js");
  const peer = {
    require(cap) { assert.equal(cap, "session.effort"); },
    async request(method, params, change) {
      assert.equal(method, "task.submit");
      assert.equal(params.effort, "xhigh");
      assert.equal(change, true);
      return { id: "test" };
    },
  };
  const run = new Session(peer, "s", false).run("prompt", { effort: "xhigh" });
  assert.equal((await run.next()).value.id, "test");
  await run.return();
});
