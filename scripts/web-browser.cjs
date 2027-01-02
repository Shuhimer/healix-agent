// Developer-only E2E. Node 24+, Playwright, and a local Chromium installation.
// node scripts/web-browser.cjs PATH_TO_HEALIX [CAPTURE_DIRECTORY]
const assert = require("node:assert/strict");
const { isDeepStrictEqual } = require("node:util");
const { execFileSync, spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const http = require("node:http");
const fs = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const { DatabaseSync } = require("node:sqlite");
const { setTimeout: sleep } = require("node:timers/promises");
const { chromium } = require("playwright");

const executable = resolve(process.argv[2]);
const captures = process.argv[3] && resolve(process.argv[3]);
const root = fs.mkdtempSync(join(tmpdir(), "healix-browser-"));
const home = join(root, "home");
const cwd = join(root, "atlas");
const script = join(root, "mock.json");
const env = { HOME: root, USERPROFILE: root, HEALIX_HOME: home, PATH: process.env.PATH, LANG: "C.UTF-8" };
const options = { cwd, env, stdio: ["ignore", "pipe", "pipe"] };
const run = (...args) => JSON.parse(execFileSync(executable, ["--json", ...args], { ...options, timeout: 25000 }));
const hostile =
  '<script>window.injected=true</script><img src="https://outside.invalid/test" onerror="window.injected=true">[run](javascript:alert(1))';
const fileName = "<img onerror=alert(42)>.txt";
const answer =
  "The cache was warm, but each refresh still downloaded the full manifest. I found two places to fix that.";
const reply =
  "The second request should reuse the ETag. When the server returns 304, keep the local index and skip the download.";
// Overrides the direction and hides a character.
const masked = "a\u202eb\u200bc";
// Pushes what follows out of sight, to the side and downwards.
const gaps = "start" + " ".repeat(300) + "side\n" + "\n".repeat(400) + "below\n        indented\n";
const long = Array.from({ length: 6000 }, (_, i) => "line " + i).join("\n") + "\n";
const prompt = "Why is the package index still slow on a warm cache?";

async function until(test, label) {
  const deadline = Date.now() + 30000;
  do {
    if (await test()) return;
    await sleep(80);
  } while (Date.now() < deadline);
  throw new Error("Timed out waiting for " + label);
}

function setup() {
  fs.mkdirSync(join(home, "config"), { recursive: true });
  fs.mkdirSync(cwd);
  fs.writeFileSync(join(cwd, "sample guide.md"), "reference");
  fs.mkdirSync(join(cwd, ".healix", "commands"), {recursive:true});
  fs.writeFileSync(join(cwd, ".healix", "commands", "inspect.md"), "Inspect $ARGUMENTS");
  fs.writeFileSync(
    script,
    JSON.stringify([
      { system: "You name conversations", text: "Index refresh" },
      { when: "warm cache", text: answer, linger_ms: 200 },
      { when: "first change", text: reply },
      { when: "Compare cold and warm", text: "A cold run downloads the manifest. A warm run should only validate it." },
      { when: "roll this out", text: "Start with the preview channel. Watch the cache hit rate and the error count." },
      { when: "List the rollout checkpoints",
        text:Array.from({length:40}, (_,i) => "Checkpoint " + (i+1)).join("\n\n") },
      { when: "Wait for the next build", text:"Build", linger_ms:3000, after_linger:" verified." },
      { when: "Write the release note", step:0,
        tool_calls:[{name:"write",arguments:{path:"release-note.txt",content:"Skip unchanged downloads."}}] },
      { when: "unsafe output", text: hostile },
      { when: "inspect picture", text: "{{images}} pictures received" },
      { when: "hold", until: "never", text: "Unexpected reply" },
      {
        when: "edit",
        step: 0,
        tool_calls: [{ name: "write", arguments: { path: fileName, content: "approved text" } }],
      },
      {
        when: "twice",
        step: 0,
        tool_calls: ["one.txt", "two.txt"].map((path) => ({ name: "write", arguments: { path, content: "x" } })),
      },
      {
        when: "masked",
        step: 0,
        tool_calls: [{ name: "write", arguments: { path: "masked.txt", content: masked } }],
      },
      {
        when: "gaps",
        step: 0,
        tool_calls: [{ name: "write", arguments: { path: "gaps.txt", content: gaps } }],
      },
      {
        when: "too long",
        step: 0,
        tool_calls: [{ name: "write", arguments: { path: "long.txt", content: long } }],
      },
      { when: "ask", step: 0, tool_calls: [{ name: "ask_user", arguments: { question: "Which color?" } }] },
      { when: "plan", step: 0, tool_calls: [{ name: "plan_propose", arguments: { plan: "Read the manifest" } }] },
      { text: "Finished reviewing." },
    ]),
  );
  const healix = {
    web: { enabled: true, port: 0 },
    execution: { while_busy: "queue" },
    model: { provider: "mock", name: "mock" },
    providers: { mock: { kind: "mock", models: ["mock", "second"], script } },
    agent: { auto_title: false },
    policy: { approval_timeout_secs: 90 },
  };
  fs.writeFileSync(join(home, "config", "settings.json"), JSON.stringify({ healix }));
}

// What a socket with these headers is answered, as any program could send it.
function handshake(url, headers) {
  return new Promise((done, failed) => {
    const req = http.request(url + "/ws", {
      headers: {
        Origin: url,
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Version": "13",
        "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
        ...headers,
      },
    });
    req.on("upgrade", (res, socket) => {
      socket.destroy();
      done(res.statusCode);
    });
    req.on("response", (res) => {
      res.resume();
      done(res.statusCode);
    });
    req.on("error", failed);
    req.end();
  });
}

// Another program of this machine, on a port of its own. The browser sends it
// the cookie as soon as a page of it is opened.
async function thief(context, url) {
  let taken = "";
  const server = http.createServer((req, res) => {
    taken ||= req.headers.cookie || "";
    res.setHeader("content-type", "text/html");
    res.end("<title>dev server</title>");
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    const page = await context.newPage();
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    assert.match(taken, /^healix=[0-9a-f]{64}$/, "The browser no longer sends the cookie to other ports");
    assert.equal(await page.evaluate(() => sessionStorage.length), 0);
    assert.equal(await handshake(url, { Cookie: taken }), 401);
    assert.equal(await handshake(url, { Cookie: taken, "Sec-WebSocket-Protocol": "healix" }), 401);
    const made = "healix, healix.key." + taken.split("=")[1];
    assert.equal(await handshake(url, { Cookie: taken, "Sec-WebSocket-Protocol": made }), 401);
    await page.close();
  } finally {
    server.closeAllConnections();
    server.close();
  }
}

// Seed only the test daemon's private event log. Its real subscription delivers
// the burst to the real page. No rendered rows or server responses are mocked.
async function measure(page, db, ...ids) {
  const labels = ids.length === 1 ? ["Batch event "]
    : ids.length === 2 ? ["Left event ", "Right event "]
    : ids.map((_, i) => "Grid event " + i + ".");
  const total = 10000;
  await page.evaluate(() => {
    const m = (window.meter = { frames: 0, worstMs: 0, start: performance.now() });
    let last = m.start;
    function tick(now) {
      if (m.done) return;
      m.frames++;
      m.worstMs = Math.max(m.worstMs, now - last);
      last = now;
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  });
  await page.evaluate(({ids, labels}) => {
    window.batchFrames = 0;
    window.delivered = new Map(ids.map((id,i) => [id, { label:labels[i], count:0, ordered:true }]));
  }, {ids, labels});
  const insert = db.prepare(
    "INSERT INTO session_events(at,session_id,kind,payload) VALUES(?,?,'message.assistant',?)",
  );
  db.exec("BEGIN IMMEDIATE");
  try {
    const at = new Date().toISOString();
    for (let i = 1; i <= total; i++) {
      ids.forEach((id, index) => insert.run(at, id, JSON.stringify({ text: labels[index] + i })));
    }
    db.exec("COMMIT");
  } catch (error) {
    db.exec("ROLLBACK");
    throw error;
  }
  await page.waitForFunction(
    ([n, ids, labels]) => ids.every((id, index) => {
      const feed = document.querySelector('main[data-session="' + id + '"] [data-part="feed"]');
      if (!feed || !feed.checkVisibility() || (!index && feed.id !== "feed")) return false;
      const text = feed.textContent;
      return text.includes(labels[index] + n) && labels.every((label, i) => i === index || !text.includes(label));
    }),
    [total, ids, labels],
    { timeout: 60000 },
  );
  const metrics = await page.evaluate(async () => {
    await new Promise(requestAnimationFrame);
    await new Promise(requestAnimationFrame);
    const m = window.meter;
    m.done = true;
    return {
      renderMs: Math.round(performance.now() - m.start),
      frames: m.frames,
      largestFrameGapMs: Math.round(m.worstMs),
      retainedRows: document.querySelector("#feed").childElementCount,
      visibleRows: document.querySelectorAll('main:not([hidden]) .message').length,
    };
  });
  console.log({ chromium: page.context().browser().version(), total: ids.length * total, ...metrics });
  const received = await page.evaluate(() => {
    const rows = [...window.delivered.values()];
    window.delivered = null;
    return { frames: window.batchFrames, rows };
  });
  assert.ok(received.frames > 0, "An opted-in browser received the whole backlog one frame per event");
  assert.ok(received.rows.every(r => r.count === total && r.ordered), "Missing, repeated or reordered event");
  assert.ok(metrics.visibleRows <= ids.length * 140);
  assert.ok(metrics.frames > 1 && metrics.largestFrameGapMs < 2000, "UI stopped rendering during replay");
}

async function point(locator, x = 0.5, y = 0.5) {
  const box = await locator.boundingBox();
  assert.ok(box, "Missing " + locator);
  return [box.x + box.width * x, box.y + box.height * y];
}

async function resizeBoundary(page, handle) {
  assert.equal(await handle.getAttribute("role"), "separator");
  const value = () => handle.getAttribute("aria-valuenow");
  const original = await value();
  const horizontal = await handle.getAttribute("aria-orientation") === "horizontal";
  await handle.press("Home");
  const min = await value();
  await handle.press("End");
  const max = await value();
  assert.ok(Number(min) < Number(original) && Number(original) < Number(max));
  await handle.press("Enter");
  assert.equal(await value(), original);
  await handle.press(horizontal ? "ArrowUp" : "ArrowLeft");
  assert.notEqual(await value(), original);
  await handle.press("Enter");
  const [x, y] = await point(handle);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(horizontal ? x : x + 24, horizontal ? y + 24 : y, {steps: 6});
  await page.mouse.up();
  assert.notEqual(await value(), original);
  await handle.dblclick();
  assert.equal(await value(), original);
}

// Real pointer capture and hit testing. All four sessions stay attached during
// layout changes, even when a compact viewport temporarily hides three of them.
async function exerciseSplit(browser, url) {
  const names = ["cache-audit", "index-sync", "benchmarks", "rollout"];
  const ids = [];
  for (const name of names) ids.push(run("session", "create", name, "-C", cwd).id);
  const desktop = { width: 1560, height: 980 };
  const context = await browser.newContext({ viewport: desktop, locale: "en-US", hasTouch: true });
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  const errors = [], calls = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("websocket", ws => ws.on("framesent", ({payload}) => {
    const {method} = JSON.parse(payload);
    if (["session.attach", "session.detach", "event.subscribe", "event.unsubscribe",
      "task.submit", "approval.resolve"].includes(method)) calls.push(method);
  }));
  const tab = i => page.locator(".layout-label").filter({hasText: names[i]});
  const pane = i => page.locator('main[data-session="' + ids[i] + '"]');
  const part = (i, name) => pane(i).locator('[data-part="' + name + '"]');
  const boxes = () => Promise.all(ids.map((_,i) => pane(i).boundingBox()));
  const split = path => page.locator('.layout-divider[data-path="root' + path + '"]:visible');
  const order = () => page.locator(".layout-title").allTextContents();
  const shot = async name => {
    if (captures) await page.screenshot({path: join(captures, "split-" + name + ".png")});
  };
  const viewport = async size => {
    await page.setViewportSize(size);
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  };
  const start = async (i, at) => {
    await tab(i).scrollIntoViewIfNeeded();
    await page.mouse.move(...await point(tab(i)));
    await page.mouse.down();
    await page.mouse.move(...at, {steps: 10});
  };
  const preview = edge => page.locator('.layout-drop[data-edge="' + edge + '"]').waitFor();
  const drop = async (i, target, edge) => {
    const coords = {left:[.06,.5], right:[.94,.5], top:[.5,.06], bottom:[.5,.94], center:[.5,.5]};
    await start(i, await point(pane(target), ...coords[edge]));
    await preview(edge);
    await page.mouse.up();
    await page.locator(".layout-drop").waitFor({state:"hidden"});
  };
  const keyboard = async (i, move, target) => {
    await tab(i).press("Shift+F10");
    const menu = page.locator(".tab-menu");
    if (target !== undefined) await menu.locator("[data-target]").selectOption(ids[target]);
    await menu.locator('[data-move="' + move + '"]').press("Enter");
    await menu.waitFor({state:"hidden"});
  };
  await page.goto(url);
  await page.waitForFunction(() => document.querySelector("#login h1").textContent);
  await page.locator("#code").fill(run("web", "login").code);
  await page.locator("#code").press("Enter");
  await page.locator("#new").waitFor();
  const send = async text => {
    await page.locator("#prompt:enabled").fill(text);
    await page.locator("#send").click();
  };
  for (const [i, question] of [prompt, "What is the first change?", "Compare cold and warm runs.", "How should we roll this out?"].entries()) {
    await page.locator(".session").filter({hasText:names[i]}).first().click();
    await pane(i).locator("#prompt:enabled").waitFor();
    await send(question);
    await part(i, "activity").filter({hasText:"Completed"}).waitFor();
  }
  assert.equal(await page.locator("#theme").count(), 1);
  assert.equal(await page.locator("#language").count(), 1);
  await resizeBoundary(page, page.locator(".sidebar-divider:visible"));
  await tab(0).click();
  await page.locator("#prompt").fill("Check the fallback path before merging");
  await page.locator("#pictureInput").setInputFiles({name:"chart.png", mimeType:"image/png",
    buffer:Buffer.from(await page.evaluate(() => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 64;
      const chart = canvas.getContext("2d");
      chart.fillStyle = "#30705b";
      [20,44,31,52].forEach((height,i) => chart.fillRect(5 + i*14, 58-height, 11, height));
      return canvas.toDataURL().split(",")[1];
    }), "base64")});
  await page.locator("#picture").waitFor();
  const attached = calls.length;
  assert.deepEqual(await order(), names);
  await start(2, await point(tab(1), .05));
  await preview("order");
  await page.mouse.up();
  assert.deepEqual(await order(), [names[0], names[2], names[1], names[3]]);
  await keyboard(2, "next");
  assert.deepEqual(await order(), names);
  await keyboard(2, "prev");
  assert.deepEqual(await order(), [names[0], names[2], names[1], names[3]]);
  await keyboard(2, "next");
  const before = await boxes();
  for (const escape of [true, false]) {
    await start(1, await point(pane(0), .95));
    await preview("right");
    if (escape) await page.keyboard.press("Escape");
    else await page.mouse.move(10, 100);
    await page.mouse.up();
    assert.deepEqual(await boxes(), before);
  }
  // A quick finger swipe belongs to scrolling. A long press can either be
  // cancelled by the OS or dropped like a mouse drag.
  const cdp = await context.newCDPSession(page);
  const touch = (type, at) => cdp.send("Input.dispatchTouchEvent",
    {type:"touch" + type, touchPoints:at ? [{x:at[0],y:at[1]}] : []});
  for (const end of ["Swipe", "Cancel", "End"]) {
    await touch("Start", await point(tab(1)));
    if (end !== "Swipe") await sleep(650);
    await touch("Move", await point(pane(0), .95));
    if (end !== "Swipe") await preview("right");
    await touch(end === "Cancel" ? end : "End");
    if (end !== "End") assert.deepEqual(await boxes(), before);
  }
  await split("").waitFor();
  const [x, y] = await point(split(""));
  const width = (await boxes())[0].width;
  await touch("Start", [x,y]);
  await touch("Move", [x-36,y]);
  await touch("End");
  assert.ok((await boxes())[0].width < width);
  await split("").press("Enter");
  await cdp.detach();
  for (const [width,height] of [[1024,768],[1100,700]]) {
    await viewport({width,height});
    for (const i of [0,1]) {
      const send = await part(i,"send").boundingBox(), box = await part(i,"model").boundingBox();
      assert.ok(send && box && send.x > box.x && send.y < box.y + box.height && send.x + send.width <= width);
    }
  }
  await viewport(desktop);
  await shot("2");
  for (const edge of ["left", "top", "bottom", "right"]) {
    await keyboard(1, edge, 0);
    const [a,b] = await boxes();
    const axis = ["left", "right"].includes(edge) ? "x" : "y";
    assert.ok(["left", "top"].includes(edge) ? b[axis] < a[axis] : b[axis] > a[axis]);
  }
  await drop(1, 0, "left");
  let [a,b] = await boxes();
  assert.ok(b.x < a.x && b.y === a.y);
  await drop(1, 0, "top");
  [a,b] = await boxes();
  assert.ok(b.y < a.y && b.x === a.x);
  await drop(1, 0, "right");
  await drop(2, 0, "center");
  assert.equal(await pane(0).isVisible(), false);
  await keyboard(0, "center", 2);
  assert.deepEqual((await boxes()).slice(2), [null,null]);
  await drop(2, 0, "bottom");
  await shot("3");
  for (const path of ["", "0"]) await resizeBoundary(page, split(path));
  await start(3, await point(pane(1), .5, .94));
  await preview("bottom");
  await shot("drag");
  await page.mouse.up();
  await split("1").waitFor();
  const four = await boxes();
  assert.ok(four[0].x < four[1].x && four[2].y > four[0].y && four[3].y > four[1].y);
  for (const path of ["", "0", "1"]) await resizeBoundary(page, split(path));
  await split("0").press("ArrowDown");
  const changed = await boxes();
  assert.ok(changed[0].height > four[0].height && changed[2].height < four[2].height);
  for (const i of [1,3]) assert.deepEqual(changed[i], four[i]);
  await split("1").press("ArrowUp");
  assert.deepEqual((await boxes())[0], changed[0]);
  await shot("4");
  const positioned = await boxes();
  await drop(2,3,"center");
  const swapped = await boxes();
  assert.deepEqual(swapped[2], positioned[3]);
  assert.deepEqual(swapped[3], positioned[2]);
  assert.ok(swapped[2].x > swapped[3].x);
  await viewport({width:360, height:780});
  assert.equal((await boxes()).filter(Boolean).length, 1);
  await viewport(desktop);
  assert.deepEqual(await boxes(), swapped);
  assert.equal(await part(0, "prompt").inputValue(), "Check the fallback path before merging");
  assert.ok(await part(0,"picture").isVisible());
  assert.equal(calls.length, attached, "No reattachment or submission during a layout change");

  await tab(3).click();
  await send("List the rollout checkpoints");
  await part(3, "feed").getByText("Checkpoint 40", {exact:false}).first().waitFor();
  const reading = part(3, "scroll");
  await reading.evaluate(el => { el.scrollTop = 100; });
  await drop(3, 2, "center");
  assert.equal(await reading.evaluate(el => el.scrollTop), 100);

  await tab(1).click();
  await send("Wait for the next build");
  await part(1, "feed").getByText("Build", {exact:true}).waitFor();
  await page.locator("#stop").waitFor();
  await drop(1, 0, "center");
  assert.ok(await part(1,"stop").isVisible());
  await part(1, "feed").getByText("Build verified.").waitFor();
  assert.deepEqual(calls.slice(attached), ["task.submit", "task.submit"]);

  await tab(2).click();
  await send("Write the release note");
  await page.locator("#decision").waitFor();
  const confirmation = page.locator("#decision input");
  if (await confirmation.isVisible()) await confirmation.fill(await page.locator("#host").textContent());
  await page.locator("#approve:enabled").waitFor();
  await page.locator("#approve").scrollIntoViewIfNeeded();
  await start(3, await point(page.locator("#approve")));
  await page.mouse.up();
  assert.equal(calls.includes("approval.resolve"), false);
  await tab(2).click();
  await page.locator("#approve:enabled").waitFor();
  // Run the stale click in the same input event after the layout's
  // pointerup handler. Round trips to the driver can exceed the reading pause.
  await part(2, "approve").evaluate(button => {
    window.addEventListener("pointerup", () => {
      window.disabledAfterMove = button.disabled;
      button.click();
    }, {once:true});
  });
  await drop(3, 2, "center");
  assert.equal(await page.evaluate(() => window.disabledAfterMove), true,
    "Moved approvals need a fresh reading interval");
  assert.equal(calls.includes("approval.resolve"), false);
  await tab(2).click();
  await page.locator("#approve:enabled").waitFor();
  await page.locator("#deny:enabled").click();
  await page.locator("#decision").waitFor({state:"hidden"});
  assert.equal(fs.existsSync(join(cwd, "release-note.txt")), false);

  await page.locator("#workspaceOptions").click();
  await page.locator("#rememberTabs").check();
  const saved = () => page.evaluate(() => JSON.parse(sessionStorage.getItem("healix.layout")));
  const snapshot = await saved();
  function leaves(node) {
    if (typeof node === "string") return [node];
    assert.deepEqual(Object.keys(node).sort(), ["a","axis","b","ratio"]);
    return [...leaves(node.a), ...leaves(node.b)];
  }
  assert.deepEqual(leaves(snapshot.tree).sort(), [...ids].sort());
  const positions = await boxes();
  await page.reload();
  await until(async () => (await boxes()).every(Boolean), "all four panes restored");
  // A health notice can change the available height after attachments
  // arrive. Wait for the exact pre-reload geometry, including every ratio.
  await until(async () => isDeepStrictEqual(await boxes(), positions), "restored pane geometry");
  assert.deepEqual(await boxes(), positions);
  assert.deepEqual((await saved()).tree, snapshot.tree);
  const restore = async layout => {
    await page.evaluate(data => sessionStorage.setItem("healix.layout", JSON.stringify(data)), layout);
    await page.reload();
    await page.locator("#new").waitFor();
  };
  await restore({server:snapshot.server, ids, active:ids[0], mode:"right", slots:ids.slice(0,2),
    width:.55, height:.5, favorites:[], pins:[]});
  await split("").waitFor();
  assert.deepEqual(leaves((await saved()).tree), ids.slice(0,2));
  await restore({...snapshot, tree:{axis:"x",ratio:1.8,a:ids[0],b:ids[0]}});
  assert.equal(await page.locator(".layout-divider:visible").count(), 0);
  assert.deepEqual(errors, []);
  await context.close();
  for (const id of ids) run("session", "delete", id, "--yes");
  console.log("Pointer, keyboard, touch, independent dividers, live tasks and split restoration passed.");
}

// Each login owns a fresh browser context. Never put a code into a URL.
async function exerciseSessions(browser, url) {
  const context = await browser.newContext({viewport:{width:1280,height:830}, locale:"en-US"});
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  const failures = [], writes = [];
  page.on("pageerror", e => failures.push(e.message));
  page.on("websocket", ws => ws.on("framesent", ({payload}) => {
    const {method, params} = JSON.parse(payload);
    if (["session.update","session.archive","session.delete"].includes(method)) writes.push([method, params]);
  }));
  const other = run("session", "create", "archive-this-session", "-C", cwd);
  await page.goto(url);
  await page.waitForFunction(() => document.querySelector("#login h1").textContent);
  await page.locator("#code").fill(run("web","login").code);
  await page.locator("#code").press("Enter");
  const row = id => page.locator('.entry[data-id="' + id + '"]');
  const open = id => row(id).locator(".manage").click();
  const manage = page.locator("#manageSession");
  await page.locator("#new").click();
  const invalid = join(cwd, "not-a-directory");
  await page.locator("#sessionName").fill("keep-this-name");
  await page.locator("#cwd").fill(invalid);
  await page.locator("#create .primary").click();
  await page.waitForFunction(() => !document.querySelector("#create .primary").disabled);
  assert.ok(await page.locator("#dialog").isVisible(), "Rejected create must keep the dialog open");
  assert.ok(await page.locator("#createError").innerText());
  assert.equal(await page.locator("#sessionName").inputValue(), "keep-this-name");
  assert.equal(await page.locator("#cwd").inputValue(), invalid);
  await page.locator("#sessionName").fill("");
  await page.locator("#cwd").fill(cwd);
  await page.locator("#create .primary").click();
  await page.locator("#prompt:enabled").waitFor();
  const id = await page.locator("main:has(#prompt)").getAttribute("data-session");
  const get = session => run("session", "show", session);
  assert.equal((await get(id)).name, id.slice(-8));
  await open(id);
  await page.locator("#renameTo").fill(other.name);
  await page.locator("#renameSession").click();
  await page.locator("#manageError").filter({hasText:/\S/}).waitFor();
  assert.equal((await get(id)).name, id.slice(-8));
  await page.locator("#renameTo").fill("renamed-review");
  await page.locator("#renameSession").click();
  await manage.waitFor({state:"hidden"});
  await row(id).getByText("renamed-review", {exact:true}).waitFor();
  await page.locator("#title").filter({hasText:"renamed-review"}).waitFor();
  assert.equal((await get(id)).name, "renamed-review");
  await page.locator("#prompt").fill("keep my draft");
  await open(id);
  assert.ok(await page.locator("#deleteSession").isDisabled());
  assert.ok(await page.locator("#archiveSession").isDisabled());
  assert.ok(await page.locator("#protectSession").innerText());
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#prompt").inputValue(), "keep my draft");
  await page.locator("#prompt").fill("");
  await page.locator('[data-layout="pin"]').click();
  await open(id);
  assert.ok(await page.locator("#deleteSession").isDisabled());
  await page.keyboard.press("Escape");
  await page.locator('[data-layout="pin"]').click();
  await open(id);
  const confirmDelete = async accept => {
    const dialog = page.waitForEvent("dialog");
    const click = page.locator("#deleteSession").click();
    const question = await dialog;
    assert.ok(question.message().includes("renamed-review") && question.message().includes(id));
    if (accept) await question.accept();
    else await question.dismiss();
    await click;
  };
  await confirmDelete(false);
  assert.ok(!writes.some(([method]) => method === "session.delete"));
  assert.equal((await get(id)).name, "renamed-review");
  await confirmDelete(true);
  await manage.waitFor({state:"hidden"});
  await row(id).waitFor({state:"detached"});
  assert.equal(writes.filter(([method]) => method === "session.delete").length, 1);
  assert.equal(writes.at(-1)[1].confirm, id);
  assert.ok(!run("session","list").some(s => s.id === id));
  await row(other.id).locator(".watch").click();
  await page.locator("#take").waitFor();
  assert.ok(await row(other.id).locator(".manage").isDisabled());
  page.once("dialog", question => question.accept());
  await page.locator("#take").click();
  await page.locator("#prompt:enabled").waitFor();
  await open(other.id);
  await page.locator("#archiveSession").click();
  await manage.waitFor({state:"hidden"});
  await row(other.id).waitFor({state:"detached"});
  assert.equal((await get(other.id)).state, "archived");
  assert.deepEqual(failures, []);
  await context.close();
  console.log("Create retry, generated name, rename, archive, delete and observer safeguards passed.");
}

async function exerciseReturn(browser, url, restart) {
  const ids = [];
  for (const name of ["receipt-first","receipt-next","receipt-end"]) {
    ids.push(run("session", "create", name, "-C", cwd).id);
  }
  async function visit(early = false) {
    const context = await browser.newContext({viewport:{width:1430,height:860},locale:"en-US"});
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    let release;
    if (early) {
      const pending = new Promise(resolve => {release=resolve;});
      await page.route("**/words.json", async route => { await pending; await route.continue(); });
    }
    await page.goto(url,{waitUntil:"domcontentloaded"});
    if (!early) await page.waitForFunction(() => document.querySelector("#login h1").textContent);
    await page.locator("#code").fill(run("web","login").code);
    await page.locator("#code").press("Enter");
    release?.();
    await page.locator("#new").waitFor();
    return page;
  }
  async function open(page,id) {
    await page.locator('.entry[data-id="'+id+'"] .session').click();
    await page.locator('main[data-session="'+id+'"] #prompt:enabled').waitFor();
  }
  async function preferences(){
    const page = await visit();
    await page.locator("#language").click();
    await page.locator("#theme").click();
    const selected = () => page.evaluate(() => [document.documentElement.lang,document.documentElement.dataset.theme]);
    const expected = await selected();
    await page.reload();
    await page.locator("#new").waitFor();
    assert.deepEqual(await selected(),expected);
    await page.context().close();
  }
  async function neighbor(){
    const page = await visit();
    for(const id of ids) await open(page,id);
    const tabs = page.locator(".layout-tab");
    await tabs.nth(1).locator('[role="tab"]').click();
    await tabs.nth(1).locator('[data-layout="close"]').click();
    await page.locator('main[data-session="'+ids[2]+'"] #prompt').waitFor();
    await page.locator('[data-layout="pin"]').click();
    await tabs.nth(1).locator('[role="tab"]').click({button:"middle"});
    assert.equal(await tabs.count(),2);
    await page.locator('[data-layout="pin"]').click();
    await page.locator("#prompt").fill("Unsaved");
    page.once("dialog",d=>d.dismiss());
    await tabs.nth(1).locator('[role="tab"]').click({button:"middle"});
    assert.equal(await tabs.count(),2);
    page.once("dialog",d=>d.accept());
    await tabs.nth(1).locator('[role="tab"]').click({button:"middle"});
    await page.locator('main[data-session="'+ids[0]+'"] #prompt').waitFor();
    assert.equal(await tabs.count(),1);
    await page.context().close();
  }
  async function earlyLogin(){
    const page = await visit(true);
    await page.context().close();
  }
  async function restartLogin(){
    const page = await visit();
    const drafts = ["Unsent tab A", "Unsent tab B"];
    for (const [i,id] of ids.slice(0,2).entries()) {
      await open(page,id);
      await page.locator("#prompt").fill(drafts[i]);
    }
    await page.locator('[data-layout="right"]').click();
    const boundary = page.locator(".layout-divider");
    await boundary.press("ArrowRight");
    const size = await boundary.getAttribute("aria-valuenow");
    const sent = [];
    page.on("websocket",socket=>socket.on("framesent",({payload})=>sent.push(JSON.parse(payload).method)));
    await restart();
    await page.locator("#login").waitFor();
    assert.equal(await page.locator(".layout-tab:visible").count(),0);
    await page.locator("#code").fill(run("web","login").code);
    await page.locator("#code").press("Enter");
    await page.locator("#new").waitFor();
    await boundary.waitFor();
    assert.equal(await boundary.getAttribute("aria-valuenow"),size);
    for(const [i,id] of ids.slice(0,2).entries()) {
      const editor = page.locator('main[data-session="'+id+'"] textarea');
      assert.equal(await editor.inputValue(),drafts[i]);
      assert.ok(await editor.isDisabled());
    }
    assert.ok(!sent.includes("task.submit") && !sent.includes("approval.resolve"));
    assert.doesNotMatch(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage,history.state])),/Unsent/);
    await page.locator("#logout").click();
    await page.locator("#discardLogout").click();
    await page.locator("#login").waitFor();
    await page.locator("#code").fill(run("web","login").code);
    await page.locator("#code").press("Enter");
    await page.locator("#new").waitFor();
    assert.equal(await page.locator(".layout-tab:visible").count(),0);
    await page.context().close();
  }
  for (const check of [preferences,neighbor,earlyLogin,restartLogin]) {
    await check();
    console.log(check.name + " passed");
  }
}

async function exercise() {
  let browser, daemon, terminal, follow, db;
  setup();
  try {
    daemon = spawn(executable, ["daemon", "run"], { ...options, stdio: "ignore" });
    await until(() => {
      assert.equal(daemon.exitCode, null, "Daemon exited before startup");
      try {
        return run("web", "status").state === "on";
      } catch {
        return false;
      }
    }, "web listener");
    // A real terminal bridge holds one session while a browser joins it.
    terminal = spawn(executable, ["bridge", "--stdio"], { ...options, stdio: ["pipe", "pipe", "ignore"] });
    const lines = createInterface({ input: terminal.stdout })[Symbol.asyncIterator]();
    assert.ok(!JSON.parse((await lines.next()).value).error);
    let id = 0;
    const rpc = async (method, params) => {
      const msg = { jsonrpc: "2.0", id: ++id, method, params: { ...params, request_id: randomUUID() } };
      terminal.stdin.write(JSON.stringify(msg) + "\n");
      const reply = JSON.parse((await lines.next()).value);
      assert.equal(reply.id, id);
      assert.ok(!reply.error, method + " failed");
      return reply.result;
    };
    await rpc("hello", { protocol: 1, protocol_min: 1, role: "operator", client: { name: "Terminal" } });
    const demo = await rpc("session.create", { name: "release-notes", cwd });
    await rpc("session.create", { name: "migration-plan", cwd, planning: true });
    await rpc("session.create", { name: "retry-policy", cwd });
    const attached = await rpc("session.attach", { session: demo.id, mode: "interactive" });
    assert.equal(attached.mode, "interactive");
    await rpc("task.submit", { session: demo.id, prompt: "Review the changelog." });
    db = new DatabaseSync(join(home, "data", "healix.db"), { timeout: 3000 });
    await until(
      () => db.prepare("SELECT state FROM agent_tasks WHERE session_id=?").get(demo.id)?.state === "completed",
      "terminal task",
    );
    browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
    await exerciseSplit(browser, run("web", "status").url);
    const { url, code } = run("web", "login");
    const context = await browser.newContext({ viewport: { width: 1340, height: 860 }, locale: "en-US" });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    const unexpected = [];
    await page.route("**/*", (route) => {
      const dest = new URL(route.request().url());
      if (dest.origin === url) return route.continue();
      unexpected.push(dest.hostname);
      return route.abort();
    });
    page.on("pageerror", (err) => unexpected.push(err.name));
    page.on("dialog", async (d) => {
      if (d.type() !== "confirm") unexpected.push(d.type());
      await d.accept();
    });
    // Observe the original browser's live socket so we can close it mid-approval.
    await page.addInitScript(() => {
      window.submits = 0;
      window.receipts = [];
      window.streamed = 0;
      window.decisions = 0;
      window.gitRequests = [];
      window.subscriptions = 0;
      window.watches = new Map();
      window.childWatches = new Map();
      window.WebSocket = class extends WebSocket {
        constructor(...args) {
          super(...args);
          window.connection = this;
          this.subscriptions = new Set();
          this.addEventListener("message", event => {
            const { data } = event;
            if (this.discard && JSON.parse(data).id === this.discard) {
              event.stopImmediatePropagation();
              this.close();
            }
            const message = JSON.parse(data);
            if (window.legacyReplay && message.result?.capabilities?.includes("event.batch")) {
              event.stopImmediatePropagation();
              message.result.capabilities = message.result.capabilities.filter(item => item !== "event.batch");
              return this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(message) }));
            }
            if (message.params?.event?.kind === "message.delta") window.streamed++;
            if (window.delivered && ["event.batch", "event"].includes(message.method)) {
              if (message.method === "event.batch") window.batchFrames++;
              for (const event of message.params.events || [message.params.event]) {
                const row = window.delivered.get(event.session);
                if (row && event.kind === "message.assistant" && event.payload.text?.startsWith(row.label)) {
                  row.ordered &&= event.payload.text === row.label + (++row.count);
                }
              }
            }
          });
        }
        send(data) {
          const { method, params } = JSON.parse(data);
          if (method === "hello" && window.foreign) {
            const result = { protocol: 1, server_id: "different-server" };
            const id = JSON.parse(data).id;
            return this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ id, result }) }));
          }
          if (method === "daemon.info" && window.storageSample) {
            const result = { mode: "daemon", storage: window.storageSample };
            const id = JSON.parse(data).id;
            return this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ id, result }) }));
          }
          if (method === "session.list" && params.page) {
            if (window.recoveryExample && !params.cursor) {
              const id = JSON.parse(data).id;
              const result = { rows: [
                { id: "problem", name: "Needs repair", workspace: "", recovery_reason: "transcript_missing" },
                { id: "normal", name: "Another session", workspace: "" },
              ] };
              return this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify({ id, result }) }));
            }
            window.historySearch = params.search;
            if (params.cursor) window.usedCursor = true;
          }
          if (method === "session.attach" && window.failAttach) {
            window.failAttach--;
            const id = JSON.parse(data).id;
            setTimeout(() => this.dispatchEvent(new MessageEvent("message", {
              data: JSON.stringify({ id, error: { code: -32603, message: "Temporary failure" } }),
            })), 5);
            return;
          }
          if (method === "workspace.status") window.gitRequests.push(params.session);
          if (method === "task.submit") {
            window.submits++;
            window.lastJoin = params.join;
            const fault = window.submitFault;
            window.submitFault = "";
            if (fault === "accepted") {
              window.unacknowledged = this;
              this.discard = JSON.parse(data).id;
              window.expectedReceipt = "tsk_" + params.request_id.replace(/^req_/, "");
            }
            if (fault === "drop") return this.close();
            if (fault === "locked") {
              const id = JSON.parse(data).id;
              window.releaseLocked = () => this.dispatchEvent(new MessageEvent("message", {
                data: JSON.stringify({ id, error: { code: -32603, message: "database is locked: Error code 5" } }),
              }));
              return;
            }
            if (fault === "reject") {
              const { id } = JSON.parse(data);
              const error = { code: -32001, message: "refused" };
              return this.dispatchEvent(new MessageEvent("message", {
                data: JSON.stringify({ jsonrpc: "2.0", id, error }),
              }));
            }
          }
          if (method === "task.get") window.receipts.push(params.id);
          if (method === "approval.resolve") window.decisions++;
          if (method === "event.subscribe") {
            window.requestedBatch ||= !!params.batch_events;
            window.subscriptions++;
            this.subscriptions.add(params.sub);
            if (params.filter.kinds?.includes("agent.output")) window.childWatches.set(params.filter.session,params.sub);
            else window.watches.set(params.filter.session, params.sub);
          }
          if (method === "event.unsubscribe") this.subscriptions.delete(params.sub);
          super.send(data);
        }
      };
    });
    const response = await page.goto(url);
    assert.equal(response.status(), 200, "The gateway must include an offline browser client");
    // The texts come with the handlers. Before that Enter would do nothing.
    await page.waitForFunction(() => document.querySelector("#login h1").textContent);
    await page.locator("#code").fill(code);
    await page.locator("#code").press("Enter");
    await page.locator("#new").waitFor();
    await thief(context, url);
    const stored = () => page.evaluate(() => [localStorage.length, Object.keys(sessionStorage)]);
    assert.deepEqual(await stored(), [0, ["healix.key"]]);
    // A new tab has the cookie and not the key, and does not even try.
    const tab = await context.newPage();
    let sockets = 0;
    tab.on("websocket", () => sockets++);
    await tab.goto(url);
    await tab.locator("#login").waitFor();
    await sleep(300);
    assert.ok(!(await tab.locator("#workspace").isVisible()));
    assert.equal(sockets, 0);
    await tab.close();
    await page.reload();
    await page.locator("#new").waitFor();
    console.log("A cookie on another port, a new tab and a reload passed.");
    const promptBox = page.locator("#prompt");
    const session = (name) => page.locator(".session").filter({ hasText: name }).first();
    const show = (text) => page.locator("#feed").getByText(text, { exact: false }).first().waitFor();
    const ready = () => page.waitForFunction(() => !document.querySelector("#prompt").disabled);
    const send = async (value) => {
      await ready();
      await promptBox.fill(value);
      await page.locator("#send").click();
    };
    const state = (id, text, expected = "completed") =>
      until(
        () =>
          db
            .prepare(
              "SELECT state FROM agent_tasks WHERE session_id=? AND prompt=? ORDER BY created_at DESC LIMIT 1",
            )
            .get(id, text)?.state === expected,
        expected + " state for " + text,
      );
    // A rejected attach is local to the tab. Both retry routes work even
    // when the transport remains healthy. A retry never submits a prompt.
    await page.evaluate(() => { window.failAttach = 2; });
    await session("migration-plan").click();
    await page.locator("#notice").getByText("Temporary failure").waitFor();
    assert.ok(await promptBox.isDisabled());
    await session("migration-plan").click();
    await page.waitForFunction(() => window.failAttach === 0);
    await page.locator("#retryTab").click();
    await ready();
    assert.equal(await page.evaluate(() => window.submits), 0);
    // A laptop must permit two working editors next to the session directory.
    for (const [width, height] of [[1024, 768], [1100, 700]]) {
      await page.setViewportSize({ width, height });
      await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
      assert.ok(await page.locator('[data-layout="right"]').isVisible(), "side split offered at " + width);
    }
    await page.setViewportSize({ width: 1340, height: 860 });
    // Let the old retry budget expire with real browser network errors.
    const outage = Math.max(22, Number(process.env.HEALIX_BROWSER_OUTAGE_SECONDS || 22));
    await promptBox.fill("draft through a long outage");
    await context.setOffline(true);
    await page.evaluate(() => window.connection.close());
    await sleep(outage * 1000);
    assert.ok(await page.locator("#workspace").isVisible(), "A network outage must not sign a user out");
    assert.ok(await page.locator("#reconnect").isVisible());
    assert.ok(await promptBox.isDisabled());
    await context.setOffline(false);
    await ready();
    assert.equal(await promptBox.inputValue(), "draft through a long outage");
    assert.equal(await page.evaluate(() => window.submits), 0);
    await page.locator("#logout").click();
    await page.locator("#confirmLogout").waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await promptBox.inputValue(), "draft through a long outage");
    await promptBox.fill("");
    console.log("Draft, sign-out protection and automatic return after " + outage + "s offline passed.");

    // A synthetic diagnostic reply must expose only known counters, with no
    // paths, command output or raw database error from an old daemon.
    await page.evaluate(() => {
      window.storageSample = {pressure:"conserve", pending_outcomes:2, oldest_pending_ms:18000,
        waiting_writes:4, oldest_write_wait_ms:2345, active_write_ms:987, wal_bytes:10240,
        last_write_ms:"private diagnostic", recovery_required:3, error:"private diagnostic"};
    });
    await page.locator("#health").click();
    await page.locator("#refreshHealth").click();
    await page.locator("#healthPanel").getByText(/18s/).waitFor();
    const health = await page.locator("#healthPanel").innerText();
    assert.ok(!health.includes("private diagnostic"));
    assert.match(health, /Pending results.*2/s);
    assert.match(health, /Recovery required.*3/s);
    assert.match(health, /Writes waiting.*4.*2345.*987.*10240/s);
    await page.evaluate(() => { window.recoveryExample = true; });
    await page.locator("#recoveries").click();
    await session("Needs repair").getByText(/Transcript missing/).waitFor();
    assert.equal(await session("Another session").count(), 0);
    await page.evaluate(() => { window.recoveryExample = false; });
    await page.locator("#scope").selectOption("all");
    await session("retry-policy").waitFor();
    await page.locator("#health").click();
    await page.evaluate(() => { window.storageSample = {}; });
    await page.locator("#refreshHealth").click();
    await page.locator("#healthPanel").getByText("Unavailable", {exact:true}).first().waitFor();
    await page.evaluate(() => { window.storageSample = null; });
    await page.keyboard.press("Escape");
    console.log("Storage delay and optional legacy diagnostics passed.");
    await page.evaluate(() => {
      const session = document.querySelector("main:has(#prompt)").dataset.session;
      const sub = window.watches.get(session);
      const event = {session, kind: "client.control", seq: 0, payload: {client: "other", controller: "other"}};
      window.connection.dispatchEvent(new MessageEvent("message", {data: JSON.stringify({method:"event", params:{sub,event}})}));
    });
    await page.locator("#take").waitFor();
    assert.ok(await promptBox.isDisabled(), "A transient control loss must immediately block typing");
    await page.locator(".layout-tab [data-layout=close]").click();
    console.log("Failed attach, reselect and explicit retry passed.");

    db.exec(`WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<105)
      INSERT INTO sessions(id,name,created_at,updated_at)
      SELECT printf('past-%04d',i),printf('older-chat-%04d',i),'0001','0001' FROM n`);
    await page.locator("#search").fill("older-chat-0001");
    await session("older-chat-0001").waitFor();
    assert.equal(await page.evaluate(() => window.historySearch), "older-chat-0001");
    await page.locator("#search").fill("older-chat");
    await page.locator("#sessions .more").click();
    await session("older-chat-0001").waitFor();
    assert.ok(await page.evaluate(() => window.usedCursor));
    assert.equal(await page.locator(".session").count(), 105);
    db.exec("DELETE FROM sessions WHERE id GLOB 'past-*'");
    await page.locator("#search").fill("");
    await session("retry-policy").waitFor();
    console.log("Server search and older history pages passed.");

    // Discover a session from another workspace, even before opening a tab.
    const elsewhere = join(root, "other-directory");
    fs.mkdirSync(elsewhere);
    const watch = await rpc("session.create", { name: "remote-work", cwd: elsewhere });
    await rpc("session.attach", { session: watch.id, mode: "read_only" });
    assert.equal(await page.locator("#scope").count(), 1, "A live directory should be available");
    await page.locator("#scope").selectOption("live");
    await session("remote-work").waitFor();
    assert.equal(await page.locator(".session").count(), 2);
    assert.equal(await page.evaluate(() => window.connection.subscriptions.size), 0);
    await page.locator("#search").fill("other-directory");
    assert.equal(await page.locator(".session").count(), 1);
    await page.locator(".watch").click();
    await page.locator("#take").waitFor();
    assert.ok(await promptBox.isDisabled());
    assert.equal((await rpc("session.get", { session: watch.id })).controller, null);
    await page.locator(".layout-tab [data-layout=close]").click();
    await rpc("session.detach", { session: watch.id });
    await session("remote-work").waitFor({ state: "hidden" });
    await page.locator("#search").fill("");
    await page.locator("#scope").selectOption("all");
    console.log("Live discovery, directory search, view without control and removal passed.");
    await session("release-notes").click();
    await show("Review the changelog.");
    await page.locator("#take").waitFor();
    assert.ok(await promptBox.isDisabled());
    const model = page.locator("button#model"), permission = page.locator("button#permission");
    const effort = page.locator("button#effort");
    assert.equal(await effort.count(), 1);
    assert.ok(await effort.isDisabled());
    assert.equal(await model.count(), 1, "The model label should open the session picker");
    assert.ok(await model.isDisabled() && await permission.isDisabled());
    assert.ok(await page.locator("#pictureChoose").isDisabled());
    await page.locator("#take").click();
    await ready();
    const settings = page.locator("dialog.settings[open]");
    const selectSetting = settings.locator("select");
    const applySetting = settings.locator(".primary");
    const modelOf = async () => (await rpc("session.get", { session: demo.id })).model;
    const beforeSettings = await page.evaluate(() => window.submits);
    await promptBox.fill("draft before settings");
    await model.click();
    await selectSetting.selectOption("mock/second");
    assert.equal(await modelOf(), "mock/mock");
    await page.keyboard.press("Escape");
    assert.equal(await promptBox.inputValue(), "draft before settings");
    await send("/model");
    await selectSetting.selectOption("mock/second");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await modelOf()) === "mock/second", "new model");
    await model.getByText("mock/second").first().waitFor();
    await send("/effort");
    await selectSetting.selectOption("xhigh");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await rpc("session.get", {session:demo.id})).effort === "xhigh", "session effort");
    await effort.click();
    await selectSetting.selectOption("default");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await rpc("session.get", {session:demo.id})).effort === null, "default effort");
    await permission.click();
    await selectSetting.selectOption("read_only");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await rpc("session.get", {session:demo.id})).permission === "read_only", "read-only profile");
    await send("/permissions");
    await page.locator(".cmd-settings").click();
    await selectSetting.selectOption("interactive");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await rpc("session.get", {session:demo.id})).permission === "interactive", "ask before edits");
    await model.click();
    await selectSetting.selectOption("mock/mock");
    await rpc("session.control", {session:demo.id, takeover:true});
    await page.locator("#take").waitFor();
    assert.equal(await settings.count(), 0);
    assert.equal(await modelOf(), "mock/second");
    await page.locator("#take").click();
    await ready();
    await model.click();
    await selectSetting.selectOption("mock/mock");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await modelOf()) === "mock/mock", "original model");
    assert.equal(await page.evaluate(() => window.submits), beforeSettings);
    console.log("Model and permission changes, observer guard, drafts and takeover passed.");
    const auto = page.locator("#auto");
    const review = page.locator("#autoDialog");
    assert.equal(await auto.count(), 1, "Session auto-approval control is missing");
    await permission.click();
    await settings.locator("[data-auto]").click();
    await review.locator("[data-confirm]:enabled").waitFor();
    assert.ok(await review.locator("[data-cancel]").evaluate(el => document.activeElement === el));
    assert.equal(await review.locator("select").inputValue(), "0");
    assert.ok((await review.innerText()).includes("release-notes"));
    await page.keyboard.press("Enter");
    await review.waitFor({ state: "hidden" });
    assert.ok(!(await rpc("session.get", { session: demo.id })).auto_approve);
    await auto.click();
    await review.locator("[data-confirm]:enabled").waitFor();
    assert.equal(await review.locator("#autoStrict").count(), 1);
    await review.locator("#autoStrict").click();
    assert.ok(await review.locator("#reject").isChecked());
    for (const id of ["cargo", "node"]) {
      const box = review.locator("#" + id);
      assert.equal(await box.isChecked(), await box.isEnabled());
    }
    assert.ok(!(await rpc("session.get", { session: demo.id })).auto_approve);
    await review.locator("#autoFilesOnly").click();
    for (const id of ["cargo", "node", "reject"]) assert.ok(!(await review.locator("#" + id).isChecked()));
    await rpc("session.control", { session: demo.id, takeover: true });
    await page.locator("#take").waitFor();
    assert.ok(!(await review.isVisible()));
    assert.ok(!(await auto.isVisible()));
    await page.locator("#take").click();
    await ready();
    await auto.click();
    await review.locator("select").selectOption("30");
    await review.locator("[data-confirm]:enabled").click();
    await page.locator("#autoStatus").waitFor();
    assert.equal((await rpc("session.get", { session: demo.id })).auto_approve.minutes, 30);
    const beforePermissions = await page.evaluate(() => window.submits);
    await send("/permissions");
    const report = page.locator(".cmd-result").filter({ hasText: "No recent decisions" });
    await report.waitFor();
    assert.ok((await report.textContent()).includes("Files"));
    assert.ok((await report.textContent()).includes("Waiting for foreground work"));
    assert.equal(await page.evaluate(() => window.submits), beforePermissions);
    await page.locator("#autoOff").click();
    await page.locator("#autoStatus").waitFor({ state: "hidden" });
    assert.ok(!(await rpc("session.get", { session: demo.id })).auto_approve);
    console.log("Session auto-approval cancellation, controller loss, timed activation and revocation passed.");
    await send("Check the release date.");
    await state(demo.id, "Check the release date.");
    const history = await rpc("session.attach", { session: demo.id, mode: "read_only", tail: 100 });
    assert.ok(
      history.events.some((e) => e.kind === "message.user" && e.payload.text === "Check the release date."),
    );

    await promptBox.fill("keep this draft");
    await session("migration-plan").click();
    await page.waitForFunction(() => document.querySelector("#title").textContent.includes("migration-plan"));
    assert.equal(await promptBox.inputValue(), "");
    await session("release-notes").click();
    await page.waitForFunction(() => document.querySelector("#title").textContent.includes("release-notes"));
    assert.equal(await promptBox.inputValue(), "keep this draft");
    const layoutButton = name => page.locator('[data-layout="' + name + '"]');
    const visiblePanes = page.locator("main:visible");
    await layoutButton("right").click();
    await until(async () => await visiblePanes.count() === 2, "side by side");
    const planPane = visiblePanes.filter({hasText:"migration-plan"});
    await planPane.locator('[data-part="model"]').click();
    await selectSetting.selectOption("mock/second");
    await applySetting.click();
    await settings.waitFor({ state: "hidden" });
    await until(async () => (await rpc("session.get", {session:"migration-plan"})).model === "mock/second", "second pane only");
    assert.equal(await modelOf(), "mock/mock");
    await visiblePanes.filter({hasText:"release-notes"}).locator('[data-part="prompt"]').click();
    await auto.click();
    await review.locator("[data-confirm]:enabled").click();
    await page.locator("#autoStatus").waitFor();
    assert.equal(await page.locator('[data-part="autoStatus"]:visible').count(), 1);
    assert.equal((await rpc("session.get", { session: demo.id })).auto_approve.minutes, 0);
    await page.locator("#autoOff").click();
    await page.locator("#autoStatus").waitFor({ state: "hidden" });
    const divider = page.locator(".layout-divider:visible");
    const oldSize = await divider.getAttribute("aria-valuenow");
    await divider.press("ArrowLeft");
    assert.notEqual(await divider.getAttribute("aria-valuenow"), oldSize);
    await layoutButton("equal").click();
    await layoutButton("swap").click();
    await layoutButton("below").click();
    assert.equal(await divider.getAttribute("aria-orientation"), "horizontal");
    await layoutButton("single").click();
    assert.equal(await visiblePanes.count(), 1);
    const beforeMenu = await page.evaluate(() => window.submits);
    await promptBox.fill("@sample");
    await page.locator(".cmd-option").filter({hasText:"sample guide.md"}).first().waitFor();
    await promptBox.press("Tab");
    assert.equal((await promptBox.inputValue()).trim(), '@"sample guide.md"');
    await promptBox.fill("/sta");
    await page.locator(".cmd-option").filter({hasText:"/status"}).first().click();
    assert.equal((await promptBox.inputValue()).trim(), "/status");
    await promptBox.press("Enter");
    await page.locator(".cmd-result").filter({ hasText: "release-notes" }).waitFor();
    assert.equal(await promptBox.inputValue(), "");
    await send("/cost");
    await page.locator(".cmd-result").filter({hasText:"Input"}).waitFor();
    await send("/help doctor");
    await page.locator(".cmd-result").filter({hasText:"/doctor"}).waitFor();
    await send("/inspect changes");
    await page.locator(".cmd-preview").filter({ hasText: "Inspect changes" }).waitFor();
    assert.equal(await page.evaluate(() => window.submits), beforeMenu);
    await page.locator(".cmd-confirm").click();
    await state(demo.id, "Inspect changes");
    assert.equal(await page.evaluate(() => window.submits), beforeMenu + 1);
    await promptBox.fill("");
    await page.locator("#new").click();
    await page.locator("#sessionName").fill("index-refresh");
    await page.locator("#cwd").fill(cwd);
    await page.locator("#cwd").press("Enter");
    await session("index-refresh").waitFor();
    await ready();
    const active = run("session", "list").find((s) => s.name === "index-refresh");
    assert.ok(active);
    let screen = "";
    follow = spawn(executable, ["--json", "attach", "index-refresh", "--follow"], options);
    follow.stdout.on("data", (data) => {
      screen += data;
    });
    await until(() => screen.includes("client.attached"), "terminal following the browser session");
    assert.ok(await page.locator("#model").textContent());
    assert.ok(await page.locator("#permission").textContent());
    const beforeLock = await page.evaluate(() => (window.submitFault = "locked", window.submits));
    await send("wait for the writer");
    await page.locator("#submitProgress").waitFor();
    assert.ok(await page.locator("#send").isDisabled());
    await page.evaluate(() => window.releaseLocked());
    await page.locator("#notice").filter({ hasText: "Storage is busy" }).waitFor();
    assert.equal(await promptBox.inputValue(), "wait for the writer");
    assert.equal(await page.evaluate(() => window.submits), beforeLock + 1);
    const initial = await page.evaluate(() => window.submits);
    await promptBox.fill("한글");
    await promptBox.evaluate((el) => {
      el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, isComposing: true }));
      el.dispatchEvent(new CompositionEvent("compositionend", { data: "글", bubbles: true }));
    });
    assert.equal(await page.evaluate(() => window.submits), initial);
    assert.equal(await promptBox.inputValue(), "한글");
    await page.evaluate(() => (window.submitFault = "reject"));
    await promptBox.press("Enter");
    await page.waitForFunction(() => document.querySelector("#notice").textContent === "refused");
    assert.equal(await promptBox.inputValue(), "한글");
    const subscribed = await page.evaluate(() => (window.submitFault = "drop", window.subscriptions));
    await promptBox.press("Enter");
    await page.waitForFunction(n => window.subscriptions > n, subscribed);
    await ready();
    assert.equal(await promptBox.inputValue(), "한글");
    assert.equal(await page.evaluate(() => window.submits), initial + 2);
    assert.ok(await page.locator("#notice").isVisible());
    const prior = await page.evaluate(() => (window.submitFault = "accepted", window.subscriptions));
    await send(prompt);
    // Another tab may still be subscribing after the previous disconnect.
    // Require the connection that lost the receipt to have been replaced.
    await page.waitForFunction(n =>
      window.unacknowledged?.readyState === WebSocket.CLOSED &&
      window.connection !== window.unacknowledged &&
      window.connection.readyState === WebSocket.OPEN &&
      window.connection.subscriptions.size > 0 && window.subscriptions > n, prior);
    await ready();
    await page.waitForFunction(() => window.receipts.includes(window.expectedReceipt));
    assert.ok(await page.evaluate(() => window.receipts.includes(window.expectedReceipt)), "missing read-only receipt check");
    await page.waitForFunction(() => !document.querySelector("#prompt").value);
    assert.equal(await page.evaluate(() => window.submits), initial + 3);
    await show(answer);
    await state(active.id, prompt);
    // A confirmed delivery can be recalled even after receipt recovery.
    await promptBox.dispatchEvent("compositionstart");
    await promptBox.press("ArrowUp");
    assert.equal(await promptBox.inputValue(), "");
    await promptBox.dispatchEvent("compositionend");
    await promptBox.fill("한글");
    await promptBox.press("ArrowUp");
    assert.equal(await promptBox.inputValue(), "한글");
    await promptBox.fill("");
    await promptBox.press("ArrowUp");
    const recalled = await promptBox.inputValue();
    await promptBox.fill("");
    const rendered = await page.evaluate(async () => {
      const { markdown } = await import("/markdown.js");
      const node = document.createElement("div");
      node.className = "message";
      document.querySelector("#feed").append(node);
      markdown(node, "https://example.org/");
      const simple = node.querySelector("a")?.href;
      node.replaceChildren();
      const raw = "https://example.org/a_b?q=hello&lang=ko";
      markdown(node, raw + ".");
      const a = node.querySelector("a");
      const result = {simple, href:a?.href, label:a?.textContent, rel:a?.rel, text:node.textContent};
      if (a) {
        const range = document.createRange();
        const period = a.nextSibling;
        for (let width = 88; width < 200; width++) {
          node.style.width = width + "px";
          range.selectNodeContents(a);
          const last = Array.from(range.getClientRects()).at(-1);
          range.selectNodeContents(period);
          if (range.getBoundingClientRect().top > last.top + 2) result.orphan = width;
        }
      }
      node.replaceChildren();
      markdown(node, "\n\n`https://example.org/code` https://user:pass@example.org https://bad\\host javascript:alert(1)\n\n```js\nconst value = '<script>';\n```");
      result.unsafe = node.querySelectorAll("a,img,script").length;
      result.code = node.querySelector("pre code").textContent;
      result.highlight = !!node.querySelector("pre code span");
      node.remove();
      return result;
    });
    assert.deepEqual([recalled, rendered.href, rendered.label, rendered.text, rendered.unsafe, rendered.highlight],
      [prompt, "https://example.org/a_b?q=hello&lang=ko", "https://example.org/a_b?q=hello&lang=ko",
        "https://example.org/a_b?q=hello&lang=ko.", 0, true]);
    assert.equal(rendered.simple, "https://example.org/");
    assert.ok(rendered.rel.includes("noreferrer"));
    assert.equal(rendered.orphan, undefined);
    assert.equal(rendered.code, "const value = '<script>';");

    await until(() => screen.includes(answer), "web reply in the terminal");
    assert.ok(await page.evaluate(() => window.streamed > 0));
    const next = "What would be your first change?";
    await promptBox.fill(next);
    await promptBox.press("Enter");
    await state(active.id, next);
    await show(reply);
    await page.locator("#stop").waitFor({ state: "hidden" });
    await page.waitForFunction(() => /[1-9]/.test(document.querySelector("#usage").textContent));
    await page.locator("#title").click();
    if (captures) {
      fs.mkdirSync(captures, { recursive: true });
      await page.screenshot({ path: join(captures, "desktop.png"), animations: "disabled" });
      await layoutButton("right").click();
      await promptBox.fill("/");
      await page.locator(".cmd-option").first().waitFor();
      await page.screenshot({ path: join(captures, "split.png"), animations: "disabled" });
      await promptBox.fill("");
      await layoutButton("single").click();
    }
    await page.setViewportSize({ width: 360, height: 780 });
    const mobileTargets = ["#send", "#compose .cmd-menu", "#model", "#permission", "#menu", "#changes",
      '[data-layout="attention"]', '.layout-current [data-layout="close"]'];
    for (const key of mobileTargets) {
      const size = await page.locator(key).first().boundingBox();
      assert.ok(size && size.width >= 44 && size.height >= 44, "Touch target " + key);
    }
    await page.setViewportSize({ width: 360, height: 400 });
    await promptBox.focus();
    assert.ok(await page.locator("#scroll").evaluate(el => el.clientHeight >= 165));
    // On a phone a health warning hides the tab strip as soon as the
    // composer takes focus. Do not wait a frame to reclaim that height.
    const phone = await page.evaluate(async () => {
      const prompt = document.getElementById("prompt");
      const notice = document.getElementById("connection");
      const hidden = notice.hidden;
      prompt.blur();
      notice.hidden = false;
      const panes = document.querySelector(".layout-panes");
      await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
      notice.hidden = false;
      const before = panes.clientHeight;
      prompt.focus();
      const result = {
        before, after: panes.clientHeight, panel: prompt.closest(".layout-panel").clientHeight,
        transcript: document.getElementById("scroll").clientHeight,
      };
      notice.hidden = hidden;
      return result;
    });
    assert.ok(phone.after > phone.before, "Focusing the composer hides the tab strip");
    assert.equal(phone.panel, phone.after, "Panel must fill the space immediately");
    assert.ok(phone.transcript >= 165);
    assert.ok(await page.locator("#send").evaluate(el => el.getBoundingClientRect().bottom <= 400));
    await page.setViewportSize({ width: 360, height: 780 });
    await page.locator("#theme").click();
    assert.equal(await page.locator("html").getAttribute("data-theme"), "dark");
    await page.locator("#language").click();
    await page.waitForFunction(() => document.documentElement.lang.startsWith("ko"));
    await page.waitForFunction(() => document.documentElement.scrollWidth <= window.innerWidth);
    const activeTab = page.locator('[role="tab"][aria-selected="true"]');
    await until(async () => activeTab.evaluate((el) => {
      const rect = el.getBoundingClientRect(), strip = el.closest('[role="tablist"]').getBoundingClientRect();
      return rect.right <= strip.right + 1 && rect.left >= strip.left - 1;
    }), "selected tab in view");
    await page.locator("#menu").click();
    await page.locator("#close").click();
    await page.locator("#scroll").evaluate((el) => {
      el.scrollTop = el.scrollHeight;
    });
    await model.click();
    await settings.waitFor();
    assert.ok(await settings.evaluate(el => el.scrollWidth <= el.clientWidth && el.clientWidth <= 360));
    await page.keyboard.press("Escape");
    if (captures) await page.screenshot({ path: join(captures, "mobile.png"), animations: "disabled" });
    await page.locator("#theme").click();
    await page.locator("#language").click();
    await page.setViewportSize({ width: 1340, height: 860 });
    console.log("Login, terminal control, bidirectional chat, streaming, IME, language and mobile layout passed.");

    await page.locator("#scope").selectOption("projects");
    await page.locator(".project-name").filter({hasText:"atlas"}).first().waitFor();
    await session("index-refresh").locator("..").locator(".favorite").click();
    await page.locator("#scope").selectOption("favorites");
    assert.equal(await page.locator(".session").count(), 1);
    await session("index-refresh").waitFor();
    await page.locator("#scope").selectOption("recent");
    assert.ok((await page.locator(".session").first().innerText()).includes("index-refresh"));
    await page.locator("#scope").selectOption("all");
    // Images stay in the selected composer until a normal prompt is sent.
    const insertPicture = (drop, type, bytes = 0) => promptBox.evaluate((box, [drop, type, bytes]) => {
      const transfer = new DataTransfer();
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 12;
      const png = canvas.toDataURL().split(",")[1];
      const data = bytes ? new Uint8Array(bytes) : Uint8Array.from(atob(png), ch => ch.charCodeAt(0));
      transfer.items.add(new File([data], "private-name.png", { type }));
      box.dispatchEvent(drop ? new DragEvent("drop", {dataTransfer:transfer, bubbles:true, cancelable:true})
        : new ClipboardEvent("paste", {clipboardData:transfer, bubbles:true, cancelable:true}));
    }, [drop, type, bytes]);
    const preview = page.locator("#picture");
    const previousSubmits = await page.evaluate(() => window.submits);
    await insertPicture(true, "text/html");
    assert.ok(await preview.isHidden());
    await insertPicture(true, "image/png", 3750001);
    assert.ok(await preview.isHidden());
    await insertPicture(true, "image/png");
    await preview.waitFor();
    const choose = page.waitForEvent("filechooser");
    await page.locator("#pictureReplace").click();
    const original = await preview.locator("canvas").evaluate(c => c.toDataURL());
    await (await choose).setFiles({name:"second.png",mimeType:"image/png",buffer:Buffer.from(original.split(",")[1],"base64")});
    await page.setViewportSize({width:360,height:680});
    await page.locator("#pictureZoom").click();
    await page.locator("#reader canvas").waitFor();
    assert.equal(await page.locator("#reader canvas").evaluate(c=>c.width), 44);
    assert.ok(await page.locator("#reader").evaluate(el => el.getBoundingClientRect().width <= 360));
    await page.keyboard.press("Escape");
    await preview.locator('[data-label="pictureRemove"]').click();
    await page.setViewportSize({width:1340,height:860});
    await preview.waitFor({state:"hidden"});
    await insertPicture(false, "image/png");
    await preview.waitFor();
    assert.equal(await page.evaluate(() => window.submits), previousSubmits);
    // A dropped receipt is reconciled by id, never by replaying the bytes.
    await page.evaluate(() => { window.submitFault = "accepted"; });
    await send("inspect picture");
    await page.waitForFunction(() => window.receipts.includes(window.expectedReceipt));
    await ready();
    await show("1 pictures received");
    await preview.waitFor({state:"hidden"});
    assert.equal(await page.evaluate(() => window.submits), previousSubmits + 1);
    await send("unsafe output");
    await show("javascript:alert(1)");
    await state(active.id, "unsafe output");
    const decision = page.locator("#decision");
    const approve = page.locator("#approve");
    const deny = page.locator("#deny");
    await send("edit once");
    await deny.waitFor();
    await decision.locator("time").waitFor();
    await page.setViewportSize({width:360,height:400});
    await deny.scrollIntoViewIfNeeded();
    assert.ok(await deny.evaluate(b => b.getBoundingClientRect().bottom <= 401));
    await decision.locator(".expand-text").first().click();
    await page.locator("#reader pre").filter({hasText:"approved text"}).waitFor();
    await page.keyboard.press("Escape");
    assert.ok(await approve.isDisabled(), "Returning to an approval rearms the reading pause");
    await page.setViewportSize({width:1340,height:860});
    // The inbox only takes the operator to the decision, including in a hidden tab.
    const decisionsBefore = await page.evaluate(() => window.decisions);
    await session("release-notes").click();
    await page.waitForFunction(() => document.title.includes("Waiting for you"));
    assert.ok(!(await page.title()).includes("index-refresh"));
    await page.keyboard.press("Alt+j");
    const inbox = page.locator("#inbox");
    await inbox.waitFor();
    assert.equal(await inbox.locator("#approve,#deny").count(), 0);
    await inbox.getByRole("button").filter({hasText:"index-refresh"}).click();
    await inbox.waitFor({ state: "hidden" });
    await deny.waitFor();
    assert.equal(await page.evaluate(() => window.decisions), decisionsBefore);
    const summary = await decision.textContent();
    for (const detail of [
      "write",
      fileName,
      "approved text",
      "Host",
      "Session",
      "index-refresh",
      "Risk",
      "Reason",
    ]) {
      assert.ok(summary.includes(detail), "Missing approval detail: " + detail);
    }
    assert.match(summary, /R[0-5]/);
    const beforeReconnect = await page.evaluate(() => window.subscriptions);
    const counts = await page.evaluate(() => [window.submits, window.decisions]);
    // Typing into the composer must never activate a decision button.
    for (const line of ["please use another name", "Ruse another name", "ㅛㅁ 다른 이름"]) {
      await promptBox.fill("");
      await promptBox.pressSequentially(line, { delay: 15 });
      await promptBox.press("Enter");
      assert.equal(await promptBox.inputValue(), line);
      assert.deepEqual(await page.evaluate(() => [window.submits, window.decisions]), counts);
      assert.ok(await deny.isVisible());
    }
    await promptBox.fill("");
    console.log("Typing at a pending web approval kept the draft without a decision.");
    // Capture the disconnected state in the actual close event, before
    // automatic reconnection can race later Playwright calls.
    const disconnected = await page.evaluate(() => new Promise(resolve => {
      const ws = window.connection;
      ws.addEventListener("close", () => {
        const approval = document.querySelector("#approve");
        const notice = document.querySelector("#notice");
        resolve({
          stale: !notice.hidden && notice.textContent.includes("Connection lost"),
          input: document.querySelector("#prompt").disabled,
          settings: document.querySelector("#model").disabled && document.querySelector("#permission").disabled,
          send: document.querySelector("#send").disabled,
          approval: !approval || approval.disabled || !approval.checkVisibility(),
        });
      }, { once: true });
      ws.close();
    }));
    assert.deepEqual(disconnected, { stale: true, input: true, settings: true, send: true, approval: true });
    await page.waitForFunction(n => window.connection.readyState === WebSocket.OPEN && window.subscriptions > n, beforeReconnect);
    await until(
      async () => (await page.locator("#take").isVisible()) || (await deny.isVisible()),
      "session reattached",
    );
    if (await page.locator("#take").isVisible()) await page.locator("#take").click();
    await deny.waitFor();
    assert.deepEqual(await page.evaluate(() => [window.submits, window.decisions]), counts);
    await deny.click();
    await state(active.id, "edit once");
    assert.equal(fs.existsSync(join(cwd, fileName)), false);
    await send("edit again");
    await approve.waitFor();
    const confirmation = decision.locator("input");
    if (await confirmation.isVisible()) {
      assert.ok(await approve.isDisabled());
      await confirmation.fill(await page.locator("#host").textContent());
    }
    await approve.click();
    await state(active.id, "edit again");
    assert.equal(fs.readFileSync(join(cwd, fileName), "utf8"), "approved text");
    await page.locator("#changes").click();
    await page.locator("#diff").getByText(fileName, { exact: false }).first().waitFor();
    assert.ok((await page.locator("#diff").textContent()).includes("approved text"));
    const diff = page.getByRole("dialog", { name: "Changes" }).locator("#diff");
    assert.match(await diff.textContent(), /index-refresh/);
    const details = diff.locator("details").first();
    assert.ok(await details.locator("pre").isVisible());
    await details.locator("summary").click();
    assert.ok(await details.locator("pre").isHidden());
    await details.locator("summary").click();
    assert.deepEqual(await page.evaluate(() => window.gitRequests), []);
    const git = diff.getByRole("button", { name: "Git status" });
    await git.click();
    const gitReport = diff.getByRole("status");
    await gitReport.getByText("Git status unavailable").waitFor();
    assert.deepEqual(await page.evaluate(() => window.gitRequests), [active.id]);
    execFileSync("git", ["init", "--quiet"], options);
    const repository = await rpc("workspace.status", { session: active.id });
    if (repository.git) {
      await git.click();
      await gitReport.getByText(fileName, { exact: false }).waitFor();
      assert.ok((await gitReport.textContent()).includes("??"));
      console.log("Git status showed the new file from the session workspace.");
    } else {
      console.log("Git unavailable in the daemon sandbox. Only the unavailable state was verified.");
    }
    assert.equal(await page.locator("#feed script,#feed img,#feed a,#diff img,#decision img").count(), 0);
    assert.equal(await page.evaluate(() => window.injected), undefined);
    await page.keyboard.press("Escape");

    await send("/undo");
    await page.locator(".cmd-confirm").click();
    await diff.getByRole("button", { name: "Undo this file" }).click();
    await until(() => !fs.existsSync(join(cwd,fileName)), "undo one reviewed file");
    await page.locator("#files").waitFor({state:"hidden"});
    console.log("Web command catalog, cost and selective undo passed.");

    // The fastest second click there can be: in the moment when the next
    // request is drawn, with the host name typed where that is asked for.
    // Refusing is possible at that moment.
    await page.evaluate(() => {
      window.typeHost = () => {
        const input = document.querySelector("#decision input");
        if (!input) return;
        input.value = document.querySelector("#host").textContent;
        input.dispatchEvent(new Event("input"));
      };
      window.quick = [];
      window.watcher = new MutationObserver(() => {
        const yes = document.querySelector("#approve");
        if (!yes || !document.querySelector("#decision").textContent.includes("two.txt")) return;
        window.typeHost();
        window.quick.push([yes.disabled, document.querySelector("#deny").disabled]);
        yes.click();
      });
      window.watcher.observe(document.querySelector("#decision"), { childList: true });
    });
    const decided = await page.evaluate(() => window.decisions);
    await send("twice");
    await decision.getByText("one.txt", { exact: false }).first().waitFor();
    await page.evaluate(() => window.typeHost());
    await approve.click();
    await page.waitForFunction(() => window.quick.length > 0);
    await sleep(300);
    assert.equal(await page.evaluate(() => window.decisions), decided + 1, "A request that nobody read was approved");
    assert.equal(fs.existsSync(join(cwd, "two.txt")), false);
    const quick = await page.evaluate(() => (window.watcher.disconnect(), window.quick));
    assert.deepEqual(quick[0], [true, false]);
    await page.waitForFunction(() => !document.querySelector("#approve").disabled);
    // Drawn again, and not made to wait again. The host name stays.
    const again = await page.evaluate(() => {
      document.querySelector("#language").click();
      document.querySelector("#language").click();
      return document.querySelector("#approve").disabled;
    });
    assert.equal(again, false);
    // Nobody reads what is behind another tab.
    const behind = await page.evaluate(() =>
      [true, false].map((hidden) => {
        Object.defineProperty(document, "hidden", { value: hidden, configurable: true });
        document.dispatchEvent(new Event("visibilitychange"));
        return document.querySelector("#approve").disabled;
      }),
    );
    assert.deepEqual(behind, [true, true]);
    await approve.click();
    await state(active.id, "twice");
    assert.ok(fs.existsSync(join(cwd, "one.txt")) && fs.existsSync(join(cwd, "two.txt")));

    await send("masked");
    await deny.waitFor();
    const clear = await decision.textContent();
    assert.ok(clear.includes("a\\u{202e}b\\u{200b}c"), clear);
    assert.ok(!/[\u202e\u200b]/.test(clear));
    await deny.click();
    await state(active.id, "masked");
    await send("gaps");
    await deny.waitFor();
    const drawn = await decision.locator("pre").last().textContent();
    assert.ok(drawn.includes("+start [300 spaces] side\n+⏎ [400 empty lines]\n+below\n+        indented"), drawn);
    await deny.click();
    await state(active.id, "gaps");

    await send("too long");
    await deny.waitFor();
    // Reserve room for a real status strip even on a healthy CI machine.
    await page.evaluate(() => { window.storageSample = {pressure:"conserve"}; });
    await page.locator("#health").click();
    await page.locator("#refreshHealth").click();
    await page.locator("#connection").waitFor();
    await page.keyboard.press("Escape");
    // Scroll the proposal independently of the decision controls.
    const pinnedDecision = async () => {
      for (const action of [deny, approve]) {
        assert.ok(await action.evaluate(button => {
          const rect = button.getBoundingClientRect();
          const card = button.closest('[data-part="decision"]').getBoundingClientRect();
          return rect.top >= card.top && rect.bottom <= Math.min(card.bottom, innerHeight)
            && button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
        }), "A long proposal hid a decision button");
      }
    };
    for (const [width, height] of [[1340, 860], [360, 400]]) {
      await page.setViewportSize({ width, height });
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      await pinnedDecision();
      const proposal = decision.locator(".proposal");
      const raw = proposal.locator("details");
      assert.equal(await raw.evaluate(d => d.open), false);
      assert.ok(await proposal.evaluate(p => !!(p.querySelector("pre").compareDocumentPosition(
        p.querySelector("details")) & Node.DOCUMENT_POSITION_FOLLOWING)));
      assert.match(await decision.getByRole("status").innerText(), /Decide in the terminal/);
      await raw.locator("summary").click();
      assert.match(await raw.innerText(), /long\.txt/);
      await proposal.evaluate(p => { p.scrollTop = p.scrollHeight; });
      await pinnedDecision();
      assert.ok(await approve.isDisabled());
      await raw.locator("summary").click();
      await proposal.evaluate(p => { p.scrollTop = 0; });
    }
    await page.setViewportSize({ width: 1340, height: 860 });

    assert.match(await decision.locator(".cut").textContent(), /^1,00\d more lines/);
    await decision.getByText("Decide in the terminal", { exact: false }).waitFor();
    await page.evaluate(() => window.typeHost());
    await sleep(700);
    assert.ok(await approve.isDisabled(), "A request that is not shown in full could be approved");
    await deny.click();
    await state(active.id, "too long");
    await page.evaluate(() => { window.storageSample = null; });
    assert.equal(fs.existsSync(join(cwd, "long.txt")), false);
    console.log("A double click, drawing again, characters that nobody sees, gaps and a long diff passed.");

    // Another request comes while somebody types. The events are what the
    // server sends; only their moment is chosen here.
    const arrive = (kind, payload) =>
      page.evaluate(
        ([kind, payload, session]) => {
          const sub = (kind === "agent.output" ? window.childWatches : window.watches).get(session);
          const data = { method: "event", params: { sub, event: { kind, payload, session } } };
          window.connection.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(data) }));
        },
        [kind, payload, active.id],
      );
    const request = (id) => ({ id, fingerprint: id, tool: "shell", args: { command: id }, risk: "R4" });
    // A browser permission alone does not opt the tab in. Simulate the API
    // and visibility so no desktop alerts escape this test.
    await page.evaluate(() => {
      window.alertLog = [];
      window.Notification = class {
        static permission = "granted";
        constructor(title, options) { window.alertLog.push([title, options]); }
        close() {}
      };
      Object.defineProperty(document, "hidden", { configurable: true, value: true });
    });
    await arrive("approval.requested", request("hidden-before"));
    await arrive("approval.resolved", { id: "hidden-before" });
    assert.deepEqual(await page.evaluate(() => window.alertLog), []);
    await page.evaluate(() => { delete document.hidden; });
    await layoutButton("attention").click();
    await inbox.locator("#alerts").click();
    assert.equal(await inbox.locator("#alerts").getAttribute("aria-pressed"), "true");
    await page.keyboard.press("Escape");
    await page.evaluate(() => Object.defineProperty(document, "hidden", { configurable: true, value: true }));
    await arrive("approval.requested", request("private-command"));
    await arrive("approval.requested", request("private-command"));
    assert.deepEqual(await page.evaluate(() => window.alertLog.map(([name, opts]) => [name, opts.body])),
      [["HEALIX", "Approval requested"]]);
    assert.ok(!JSON.stringify(await page.evaluate(() => window.alertLog)).includes("private-command"));
    await arrive("approval.resolved", { id: "private-command" });
    await page.evaluate(() => { delete document.hidden; });
    await layoutButton("attention").click();
    await inbox.locator("#alerts").click();
    assert.equal(await inbox.locator("#alerts").getAttribute("aria-pressed"), "false");
    await page.keyboard.press("Escape");
    await send("ask");
    await page.locator("#answer").fill("Bl");
    const words = { why: "already\u200b approved" };
    await arrive("approval.requested", { ...request("first"), reason: "deletes files", context: words });
    await decision.getByText('"first"').waitFor();
    await decision.getByText("The agent says (not checked): already\\u{200b} approved", { exact: true }).waitFor();
    const typing = decision.locator("input");
    await typing.pressSequentially("half");
    await arrive("approval.requested", request("second"));
    assert.equal(await typing.inputValue(), "half");
    await typing.pressSequentially("way");
    assert.equal(await typing.inputValue(), "halfway", "Typing goes on where it was");
    await arrive("approval.resolved", { id: "first" });
    await decision.getByText('"second"').waitFor();
    assert.equal(await typing.inputValue(), "", "What was typed for one request is not taken for the next");
    await arrive("approval.resolved", { id: "second" });
    await arrive("approval.requested", request("lost-lease"));
    await decision.getByText('"lost-lease"').waitFor();
    await arrive("approval.invalidated", { id: "lost-lease" });
    await decision.getByText('"lost-lease"').waitFor({ state: "hidden", timeout: 4000 });
    assert.match(await page.locator("#notice").innerText(), /lost its session lease/);
    assert.equal(await page.locator("#answer").inputValue(), "Bl");
    await page.locator("#answer").pressSequentially("ue");
    console.log("Typing while another request arrives passed.");
    await page.locator("#answer").press("Enter");
    await state(active.id, "ask");
    const md = page.locator("#feed .assistant .body").last();
    await arrive("message.delta", { text: "## Markdown test\n\n**Strong** and `inline`" });
    await md.locator("h2").waitFor({timeout:4000});
    assert.equal(await md.locator("strong").innerText(), "Strong");
    await arrive("message.delta", { text: "\n\n```rust\nlet a = 1;" });
    await md.locator("pre code").waitFor();
    await arrive("message.assistant", { text: [
      "## Markdown test", "", "> quoted", "", "- [x] ready", "- *item*", "", "1. one", "",
      "| File | Status |", "| --- | --- |", "| a.rs | **ok** |", "",
      "```rust", "let x = \"<script>\";", "```", "",
      "[docs](https://example.org/doc) ![bad](https://outside.invalid/img)",
      "[bad](data:text/html,abc) [bad](javascript:alert) <img src=x onerror=alert()>",
    ].join("\n") });
    await md.locator("td strong").waitFor();
    assert.equal(await md.locator("blockquote").innerText(), "quoted");
    assert.equal(await md.locator("ul em").innerText(), "item");
    assert.equal(await md.locator("ol li").innerText(), "one");
    assert.equal(await md.locator("pre code").textContent(), 'let x = "<script>";');
    assert.equal(await md.locator("script,img,iframe,object").count(), 0);
    assert.equal(await md.locator("a").count(), 1);
    assert.equal(await md.locator("a").getAttribute("href"), "https://example.org/doc");
    assert.ok((await md.locator("a").getAttribute("rel")).includes("noreferrer"));
    await md.locator(".expand-text").click();
    assert.equal(await page.locator("#reader pre").textContent(), 'let x = "<script>";');
    await page.keyboard.press("Escape");
    await arrive("message.assistant", { text: "```js\n" + "const x = 1;\n".repeat(250) + "```" });
    await md.locator("details summary").click();
    assert.equal(await md.locator("pre code").textContent(), "const x = 1;\n".repeat(250).trimEnd());
    console.log("Streaming Markdown, tables, code and hostile content passed.");
    await page.keyboard.press("Alt+g");
    const lookup = page.locator("#findChat");
    await lookup.fill("markdown test");
    await page.locator("#feed .find-match").filter({hasText:"Markdown test"}).waitFor();
    await lookup.fill("unsafe output");
    await page.locator("#findNext").click();
    assert.equal(await page.locator("#feed .find-match").count(), 1);
    await page.locator("#findPrevious").click();
    await lookup.press("Alt+Enter");
    assert.ok(await page.locator("#feed .find-match").evaluate(el => el === document.activeElement));
    await page.keyboard.press("Escape");
    assert.ok(await lookup.isHidden());
    await page.locator("#findToggle").click();
    await lookup.fill("NO-MATCH-987654321");
    await page.waitForFunction(() => document.querySelector("#findCount").textContent === "0 / 0");
    await page.keyboard.press("Escape");
    console.log("Inbox navigation, private opt-in alerts, image drafts and in-session search passed.");
    // Feed a public summary and an untrusted child result through the
    // real browser subscription without contacting a provider.
    await arrive("thinking.started", {});
    await arrive("thinking.summary", { text: "Visible public summary" });
    await arrive("thinking.completed", { elapsed_ms: 420 });
    await arrive("agent.updated", { id: "run-demo", role: "Review helper", state: "completed",
      result: "<img src=x onerror=alert(1)> ending" });
    const inspector = page.locator("#activityPanel");
    await inspector.locator(":scope > summary").click();
    await resizeBoundary(page, page.locator(".activity-divider:visible"));
    const side = await inspector.boundingBox();
    const transcript = await page.locator("#scroll").boundingBox();
    assert.ok(side.x >= transcript.x + transcript.width - 1 && side.height >= 500, "Independent activity rail");
    await page.setViewportSize({ width: 360, height: 780 });
    assert.ok(await inspector.evaluate(el => el.getBoundingClientRect().right <= 360));
    await page.setViewportSize({ width: 1340, height: 860 });
    const childRun = {id:"child-detail",run_id:"trial",role:"Test helper",state:"running",
      started_at:new Date(Date.now()-5000).toISOString()};
    await page.waitForFunction(sid => window.childWatches.has(sid),active.id);
    await arrive("agent.updated",childRun);
    const liveChild = inspector.locator("section details").filter({ hasText: "Test helper" });
    await liveChild.locator("summary").click();
    const initialAge = await liveChild.locator("summary small").textContent();
    assert.ok(parseInt(initialAge,10) >= 5);
    await until(async () => initialAge !== await liveChild.locator("summary small").textContent(), "child clock advances");
    await arrive("agent.output",{...childRun,revision:2,text:"<script>trial()</script> live"});
    await arrive("agent.output",{...childRun,revision:1,text:"stale"});
    await liveChild.getByText("<script>trial()</script> live").waitFor();
    assert.equal(await liveChild.locator("script").count(),0);
    await arrive("agent.updated",{...childRun,state:"completed",result:"trial done"});
    await arrive("agent.output",{...childRun,revision:3,text:"late"});
    await liveChild.getByText("trial done").waitFor();
    const childRow = inspector.locator("section details").filter({ hasText: "Review helper" });
    await childRow.locator("summary").click();
    await childRow.getByText("<img src=x", { exact: false }).waitFor();
    assert.equal(await inspector.locator("img,script").count(), 0);
    const search = inspector.locator("input");
    await search.fill("Visible public summary");
    const thoughtRow = inspector.locator("section details").filter({ hasText: "420 ms" });
    await thoughtRow.locator("summary").click();
    await thoughtRow.getByText("Visible public summary").waitFor();
    if (captures) await inspector.screenshot({ path: join(captures, "activity.png"), animations: "disabled" });
    await search.fill("");
    await inspector.locator(":scope > summary").click();
    console.log("Inspecting a public summary and a hostile child result passed.");
    await send("hold");
    await state(active.id, "hold", "running");
    await page.locator("#stop").click();
    await state(active.id, "hold", "cancelled");
    await send("hold busy");
    await state(active.id, "hold busy", "running");
    const busy = page.locator("#busyChoice");
    assert.equal(await busy.count(), 1, "Running work needs a choice of how to submit");
    await busy.waitFor();
    assert.equal(await busy.inputValue(), "queue", "The server default goes first");
    await send("later");
    await state(active.id, "later", "queued");
    assert.equal(await page.evaluate(() => window.lastJoin), false);
    await busy.selectOption("join");
    await send("also");
    await state(active.id, "also", "queued");
    assert.equal(await page.evaluate(() => window.lastJoin), true);
    await page.waitForFunction(() => document.querySelector("#busyChoice").value === "queue");
    await busy.selectOption("fork");
    await send("separate review");
    await page.waitForFunction(id => document.querySelector("main:has(#prompt)").dataset.session !== id, active.id);
    const copy = await page.locator("main:has(#prompt)").getAttribute("data-session");
    await state(copy, "separate review");
    await state(active.id, "hold busy", "running");
    await page.locator('.layout-tab:has([aria-selected="true"]) [data-layout=close]').click();
    await session("index-refresh").click();
    await busy.waitFor();
    await busy.selectOption("interrupt");
    await rpc("session.control", { session: active.id, takeover: true });
    await page.locator("#take").waitFor();
    assert.ok(await busy.isHidden());
    await page.locator("#take").click();
    await busy.waitFor();
    assert.equal(await busy.inputValue(), "queue", "A takeover clears any destructive choice");
    await busy.selectOption("interrupt");
    await send("new request");
    await state(active.id, "hold busy", "cancelled");
    await state(active.id, "later");
    await state(active.id, "also");
    await state(active.id, "new request");
    console.log("Busy defaults, joining, waiting, branching, control loss and interrupting passed.");
    await session("migration-plan").click();
    await page.waitForFunction(() => document.querySelector("#title").textContent.includes("migration-plan"));
    // Create all five inactive sessions before the plan events refresh
    // history. A timer-driven refresh can otherwise see a partial set.
    for (let i = 1; i <= 5; i++) {
      await rpc("session.create", { name: "slot-" + i, cwd });
    }
    await send("plan");
    await decision.getByText("Read the manifest", { exact: false }).first().waitFor();
    assert.ok(await deny.isEnabled());
    await page.waitForFunction(() => !document.querySelector("#approve").disabled);
    await deny.click();
    await state(run("session", "list").find((s) => s.name === "migration-plan").id, "plan");
    console.log(
      "Offline controls, reconnect, decisions, hostile text, file diff, question, interruption and plan passed.",
    );

    // Exercise all slots with real attachments. A reconnect must never
    // multiply subscriptions or repeat a command or decision.
    await page.locator("#search").fill("");
    const baseline = await page.evaluate(() => [window.submits, window.decisions]);
    for (let i = 1; i <= 5; i++) {
      await session("slot-" + i).click();
      await ready();
    }
    assert.equal(await page.getByRole("tab").count(), 8);
    // A stationary pointer near the end scrolls overflowing tabs, but
    // cancelling the drag still leaves the original order intact.
    const strip = page.locator(".layout-tabs");
    const initialOrder = await page.locator(".layout-title").allTextContents();
    await page.setViewportSize({width:1024, height:768});
    const firstTab = page.getByRole("tab").first();
    await firstTab.scrollIntoViewIfNeeded();
    const left = await strip.evaluate(el => el.scrollLeft);
    await page.mouse.move(...await point(firstTab));
    await page.mouse.down();
    await page.mouse.move(...await point(strip, .98), {steps:8});
    await page.waitForFunction(n => document.querySelector(".layout-tabs").scrollLeft > n + 20, left);
    await page.keyboard.press("Escape");
    await page.mouse.up();
    assert.deepEqual(await page.locator(".layout-title").allTextContents(), initialOrder);
    await page.setViewportSize({width:1340, height:860});
    assert.equal(await layoutButton("grid").count(), 1);
    await layoutButton("grid").click();
    await until(async () => await visiblePanes.count() === 4, "four live feeds");
    const positionsOfPanes = () => visiblePanes.evaluateAll(panes => panes.map(pane => {
      const { x, y, width, height } = pane.getBoundingClientRect();
      return { id: pane.dataset.session, x, y, width, height };
    }));
    const geometry = await positionsOfPanes();
    for (const key of ["id", "x", "y"])
      assert.equal(new Set(geometry.map(p => p[key])).size, key === "id" ? 4 : 2);
    assert.ok(geometry.every(p => p.width >= 420 && p.height >= 320));
    assert.equal(await divider.count(), 3);
    for (const axis of ["horizontal", "vertical"]) {
      const handles = page.locator('.layout-divider[role=separator][aria-orientation=' + axis + ']:visible');
      assert.equal(await handles.count(), axis === "horizontal" ? 2 : 1);
      for (const handle of await handles.all()) {
        await handle.press(axis === "horizontal" ? "ArrowUp" : "ArrowLeft");
        assert.ok(Number(await handle.getAttribute("aria-valuenow")) < 50);
      }
    }
    await layoutButton("equal").click();
    await layoutButton("pin").click();
    const pinnedClose = page.locator(".layout-tab.layout-current [data-layout=close]");
    assert.ok(await pinnedClose.isHidden());
    await promptBox.fill("draft survives reconnect");
    assert.ok(await page.locator("#feed .empty").evaluate(el =>
      el.getBoundingClientRect().bottom <= document.getElementById("scroll").getBoundingClientRect().bottom
    ), "grid welcome text fits above the composer");
    if (captures) await page.screenshot({ path: join(captures, "grid.png") });
    await page.setViewportSize({ width: 360, height: 780 });
    await until(async () => await visiblePanes.count() === 1, "collapse grid");
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= 360));
    assert.equal(await promptBox.inputValue(), "draft survives reconnect");
    await page.setViewportSize({ width: 1340, height: 860 });
    await until(async () => await visiblePanes.count() === 4, "restore grid");
    // Compare retained memory after collection, outside rendering timings.
    // VM sizes differ across browsers and hosts. The transport invariants
    // below are hard assertions, the samples are diagnostic.
    const profiler = await context.newCDPSession(page);
    async function retained() {
      await profiler.send("HeapProfiler.collectGarbage");
      const { usedSize } = await profiler.send("Runtime.getHeapUsage");
      const { nodes, jsEventListeners } = await profiler.send("Memory.getDOMCounters");
      return { bytes: usedSize, nodes, jsEventListeners };
    }
    const beforeReconnects = await retained();
    for (let i = 0; i < 50; i++) {
      const before = await page.evaluate(() => {
        window.connection.close();
        return window.subscriptions;
      });
      if (i >= 20) {
        await page.waitForFunction(() => window.connection.readyState === WebSocket.CLOSED);
        await page.evaluate(() => document.querySelector("#reconnect").click());
      }
      await page.waitForFunction(n => window.subscriptions >= n + 8, before);
      await ready();
      assert.equal(await promptBox.inputValue(), "draft survives reconnect");
      assert.equal(await page.evaluate(() => window.connection.subscriptions.size), 8);
    }
    console.log({ beforeReconnects, afterFiftyReconnects: await retained() });
    await profiler.detach();
    assert.deepEqual(await page.evaluate(() => [window.submits, window.decisions]), baseline);
    await promptBox.fill("");
    assert.equal(await layoutButton("pin").getAttribute("aria-pressed"), "true");
    await layoutButton("pin").click();
    assert.ok(await pinnedClose.isVisible());
    const closingId = await page.locator("main:has(#prompt)").getAttribute("data-session");
    const originalPanes = await positionsOfPanes();
    const closing = originalPanes.find(p => p.id === closingId);
    await pinnedClose.click();
    await until(async () => await visiblePanes.count() === 3, "keep three sessions on closing one");
    assert.match(await page.locator(".layout-current .layout-title").innerText(), /slot-4/);
    // In a grid of two independent columns, the sibling occupies the
    // entire vacated column. Neither of the two opposite panes should move.
    const survivors = await positionsOfPanes();
    const top = Math.min(...originalPanes.map(p => p.y));
    const bottom = Math.max(...originalPanes.map(p => p.y + p.height));
    for (const pane of originalPanes.filter(p => p.id !== closingId)) {
      const expected = pane.x === closing.x ? {...pane, y:top, height:bottom-top} : pane;
      assert.deepEqual(survivors.find(p => p.id === pane.id), expected);
    }
    await layoutButton("single").click();
    for (let i = 4; i > 0; i--) {
      await page.locator(".layout-tab").filter({hasText:"slot-" + i}).locator("[data-layout=close]").click();
    }
    await page.waitForFunction(() => window.connection.subscriptions.size === 3);
    console.log("Eight tabs and fifty reconnects passed without duplicate requests or subscriptions.");

    const series = run("session", "list").find((s) => s.name === "retry-policy");
    await session("retry-policy").click();
    await page.waitForFunction(() => document.querySelector("#title").textContent.includes("retry-policy"));
    await ready();
    await measure(page, db, series.id);
    await promptBox.fill("unsent, after reconnect");
    await page.locator("#older").click();
    const reading = await page.evaluate(() => {
      const box = document.querySelector("#scroll");
      box.scrollTop = 1200;
      const row = Array.from(box.querySelectorAll("article")).find(el =>
        el.getBoundingClientRect().bottom > box.getBoundingClientRect().top);
      const result = { text: row.innerText, offset: row.getBoundingClientRect().top - box.getBoundingClientRect().top };
      window.oldConnection = window.connection;
      window.connection.close();
      return result;
    });
    await page.waitForFunction(() => window.connection !== window.oldConnection);
    await ready();
    await page.waitForFunction(({text, offset}) => {
      const box = document.querySelector("#scroll");
      const row = Array.from(box.querySelectorAll("article")).find(el => el.innerText === text);
      return row && Math.abs(row.getBoundingClientRect().top - box.getBoundingClientRect().top - offset) < 2;
    }, reading);
    assert.equal(await promptBox.inputValue(), "unsent, after reconnect");
    await page.locator("#older").click();
    await show("Batch event 9720");
    assert.ok(await page.locator("#feed .message").count() <= 140);
    await promptBox.fill("");
    await page.locator("#latest").click();
    await page.waitForFunction(() => document.querySelector("#feed").innerText.includes("Batch event 10000"));
    console.log("Older rows, reader position and unsent input survived reconnect.");
    await page.locator("#findToggle").click();
    await lookup.fill("Batch event 9750");
    await page.locator("#feed .find-match").filter({ hasText: "Batch event 9750" }).waitFor();
    assert.ok(await page.locator("#feed article").count() <= 140);
    await page.keyboard.press("Escape");
    await page.locator("#latest").click();
    await page.waitForFunction(() => document.querySelector("#feed").innerText.includes("Batch event 10000"));
    await layoutButton("right").click();
    await until(async () => await visiblePanes.count() === 2, "two live feeds");
    const second = page.locator('main[data-session="' + demo.id + '"]');
    assert.ok(await second.isVisible());
    await measure(page, db, series.id, demo.id);
    await layoutButton("grid").click();
    await until(async () => await visiblePanes.count() === 4, "four active feeds");
    const ids = await visiblePanes.evaluateAll(panes => panes.map(pane => pane.dataset.session));
    await measure(page, db, series.id, ...ids.filter(id => id !== series.id));
    await layoutButton("single").click();
    const opened = page.getByRole("tab");
    assert.equal(await opened.count(), 4);
    const durations = await page.evaluate(async () => {
      const tabs = document.querySelectorAll('[role="tab"]'), times = [];
      for (let i=0; i<20; i++) {
        const start = performance.now();
        tabs[i%2 ? 3 : 0].click();
        await new Promise(requestAnimationFrame);
        await new Promise(requestAnimationFrame);
        times.push(performance.now() - start);
      }
      return times.sort((a,b)=>a-b);
    });
    console.log({ tabSwitchP95Ms: Math.round(durations[18]) });
    await page.locator("#release").click();
    await page.locator("#take").waitFor();
    assert.ok(await promptBox.isDisabled());
    await page.locator(".layout-tab").filter({hasText:"retry-policy"}).locator("[data-layout=close]").click();
    assert.equal(await opened.count(), 3);
    assert.ok(run("session", "list").some(s => s.id === series.id));
    assert.deepEqual(unexpected, []);
    assert.deepEqual(await stored(), [0, ["healix.key"]]);
    // Layout memory is opt-in and restores only read-only attachments.
    await layoutButton("right").click();
    await layoutButton("pin").click();
    await page.locator("#workspaceOptions").click();
    await page.locator("#rememberTabs").check();
    const layoutJSON = await page.evaluate(() => sessionStorage.getItem("healix.layout"));
    assert.deepEqual(Object.keys(JSON.parse(layoutJSON)).sort(),
      ["active", "favorites", "ids", "pins", "rail", "server", "sidebar", "tree"]);
    assert.ok(layoutJSON && !/atlas|migration-plan|release-notes|Batch event|index-refresh/.test(layoutJSON));
    await page.reload();
    await until(async () => await visiblePanes.count() === 2, "restore split after reload");
    await page.waitForFunction(() => window.connection.subscriptions.size === 3);
    assert.equal(await layoutButton("pin").getAttribute("aria-pressed"), "true");
    assert.ok(await promptBox.isDisabled());
    assert.equal(await page.evaluate(() => window.submits + window.decisions), 0);
    assert.deepEqual(unexpected, []);
    const pinnedSession = await page.locator("#feed").evaluate(el => el.closest("main").dataset.session);
    await session("slot-1").click();
    await ready();
    await send("workspace close test");
    await page.waitForFunction(() => document.querySelector("#activity").textContent.includes("Completed"));
    await promptBox.fill("draft in a completed session");
    await page.locator("#workspaceOptions").click();
    await page.locator("#closeDone").click();
    await page.locator("#closeDone:enabled").waitFor();
    assert.equal(await promptBox.inputValue(), "draft in a completed session");
    await promptBox.fill("");
    await page.locator("#closeDone").click();
    await page.locator(".layout-tab").filter({hasText:"slot-1"}).waitFor({state:"detached"});
    assert.ok(await page.locator('main[data-session="' + pinnedSession + '"]').count());
    assert.ok(run("session", "list").some(s => s.name === "slot-1"));
    console.log("Layout restoration, pin protection and closing clean finished tabs passed.");
    // Ended from the terminal: the tab forgets the key and asks for a new code.
    run("web", "revoke");
    await page.locator("#login").waitFor();
    assert.match(await page.locator("#error").textContent(), /signed out/);
    assert.deepEqual(await stored(), [0, []]);
    await page.locator("#code").fill(run("web", "login").code);
    await page.locator("#code").press("Enter");
    await page.locator("#new").waitFor();
    const held = await page.evaluate(() => sessionStorage.getItem("healix.key"));
    const cookie = (await context.cookies()).map((c) => c.name + "=" + c.value).join();
    const both = { Cookie: cookie, "Sec-WebSocket-Protocol": "healix, healix.key." + held };
    assert.equal(await handshake(url, both), 101);
    await page.locator("#logout").click();
    await page.locator("#login").waitFor();
    await until(async () => (await stored())[1].length === 0, "the key to be forgotten");
    assert.equal(await handshake(url, both), 401);
    assert.equal((await page.context().cookies()).length, 0);
    console.log("Logout and storage checks passed.");

    // Verify an older hello still uses individual event frames.
    await page.evaluate(() => { window.legacyReplay = true; window.requestedBatch = false; });
    // Even a connection the gateway authenticates cannot restore tabs on a
    // different server. Simulate only the changed server hello.
    await page.locator("#code").fill(run("web", "login").code);
    await page.locator("#code").press("Enter");
    await page.locator("#new").waitFor();
    await session("migration-plan").click();
    await ready();
    assert.equal(await page.evaluate(() => window.requestedBatch), false);
    const subscriptions = await page.evaluate(() => {
      window.foreign = true;
      window.connection.close();
      return window.subscriptions;
    });
    await page.locator("#login").waitFor();
    assert.match(await page.locator("#error").innerText(), /server changed/);
    assert.deepEqual(await stored(), [0, []]);
    assert.equal(await page.evaluate(() => window.subscriptions), subscriptions);
    assert.deepEqual(unexpected, []);
    console.log("A changed server identity stopped reconnect before resubscription.");
    await exerciseSessions(browser, url);
    await exerciseReturn(browser, url, async () => {
      const file = join(home, "config", "settings.json");
      const config = JSON.parse(fs.readFileSync(file));
      config.healix.web.port = Number(new URL(url).port);
      fs.writeFileSync(file,JSON.stringify(config));
      const closed = once(daemon,"close");
      daemon.kill();
      await closed;
      daemon = spawn(executable, ["daemon", "run"], {...options,stdio:"ignore"});
      await until(() => {
        try { return run("web","status").state === "on"; } catch { return false; }
      }, "restarted web listener");
    });
  } finally {
    db?.close();
    follow?.kill();
    terminal?.kill();
    await browser?.close();
    if (daemon?.exitCode === null && !daemon.signalCode) {
      const closed = once(daemon, "close");
      daemon.kill();
      await closed;
    }
  }
}

exercise()
  .finally(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }))
  .catch((error) => {
    console.error(error.stack.replace(/[0-9a-f]{64}/gi, "[redacted]"));
    process.exitCode = 1;
  });
