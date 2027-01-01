// Developer E2E. Node 24+, Playwright and Chromium. Use a temporary daemon
// with a mock provider; no credentials or existing HEALIX home are used.
// node scripts/recovery-soak.cjs PATH_TO_HEALIX [minimum-seconds]
const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const fs = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const { createInterface } = require("node:readline");
const { DatabaseSync } = require("node:sqlite");
const { setTimeout: sleep } = require("node:timers/promises");
const { chromium } = require("playwright");
const exe = resolve(process.argv[2]);
const seconds = Number(process.argv[3] ?? 7200);
assert(Number.isFinite(seconds) && seconds >= 0);
const root = fs.mkdtempSync(join(tmpdir(), "healix-soak-"));
const home = join(root, "home");
const env = { HOME: root, USERPROFILE: root, HEALIX_HOME: home, PATH: process.env.PATH, LANG: "C.UTF-8" };
const options = { cwd: root, env, timeout: 15000, stdio: ["ignore", "pipe", "ignore"] };
const run = (...args) => JSON.parse(execFileSync(exe, ["--json", ...args], options));
let daemon, bridge, browser, db, rpc;
async function until(check, label) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    assert.equal(daemon.exitCode, null, "daemon exited during " + label);
    if (await check()) return;
    await sleep(100);
  }
  throw Error("Timeout: " + label);
}
async function start() {
  daemon = spawn(exe, ["daemon", "run"], { cwd: root, env, stdio: "ignore" });
  await until(() => {
    try { return run("web", "status").state === "on"; } catch { return false; }
  }, "startup");
  bridge = spawn(exe, ["bridge", "--stdio"], { cwd: root, env, stdio: ["pipe", "pipe", "ignore"] });
  const lines = createInterface({ input: bridge.stdout })[Symbol.asyncIterator]();
  assert.ok(!JSON.parse((await lines.next()).value).error);
  let id = 0;
  rpc = async (method, params = {}) => {
    bridge.stdin.write(JSON.stringify({jsonrpc:"2.0", method, id: ++id, params:{...params,request_id:randomUUID()}}) + "\n");
    const next = await lines.next();
    assert.ok(!next.done, "Daemon connection closed during " + method);
    const reply = JSON.parse(next.value);
    assert.equal(reply.id, id);
    assert.ok(!reply.error, method + " failed: " + reply.error?.message);
    return reply.result;
  };
  await rpc("hello", { protocol: 1, protocol_min: 1, role: "operator", client: { name: "Soak" } });
}
async function stop(signal) {
  bridge?.kill();
  if (daemon && daemon.exitCode === null && !daemon.signalCode) {
    const closed = once(daemon, "close");
    daemon.kill(signal);
    await closed;
  }
}
async function exercise() {
  fs.mkdirSync(join(home, "config"), { recursive: true });
  const script = join(root, "mock.json");
  fs.writeFileSync(script, JSON.stringify([
    { when:"change", step:0, tool_calls:[{name:"write",arguments:{path:"forbidden.txt",content:"unexpected"}}] },
    { text:"done" }
  ]));
  fs.writeFileSync(join(home,"config","settings.json"),JSON.stringify({healix:{
    web:{enabled:true,port:0}, agent:{auto_title:false}, model:{provider:"mock",name:"mock"},
    providers:{mock:{kind:"mock",models:["mock"],script}}
  }}));
  await start();
  const sessions = [];
  for (let i = 0; i < 20; i++) {
    sessions.push(await rpc("session.create",{name:"soak-"+String(i).padStart(2,"0"),cwd:root}));
  }
  db = new DatabaseSync(join(home,"data","healix.db"),{timeout:5000});
  const session = sessions[0].id;
  await rpc("session.attach",{session,mode:"interactive"});
  await rpc("task.submit",{session,prompt:"change"});
  const state = () => db.prepare("SELECT state,attempt FROM agent_tasks WHERE session_id=?").get(session);
  await until(()=>state().state==="waiting_for_approval","approval");
  const dir = join(home,"data","sessions");
  const files = fs.readdirSync(dir).filter(x=>x.endsWith(".jsonl"));
  assert.equal(files.length,1);
  const file = join(dir,files[0]);
  const original = fs.readFileSync(file);
  const restarts = seconds ? 20 : 2;
  for(let i=0;i<restarts;i++){
    await stop("SIGKILL");
    if(i===0) fs.renameSync(file,file+".saved");
    await start();
    assert.equal((await rpc("session.list")).length,20);
    assert.equal((await rpc("daemon.info")).storage.recovery_required,1);
    assert.equal(state().state,"interrupted");
    assert.equal(state().attempt,1);
    assert.ok(!fs.existsSync(join(root,"forbidden.txt")));
  }
  if (restarts >= 4) {
    assert.equal((await rpc("daemon.info")).safe_mode, true);
    await stop("SIGTERM");
    await start();
    assert.equal((await rpc("daemon.info")).safe_mode, false);
  }
  fs.renameSync(file+".saved",file);
  assert.deepEqual(fs.readFileSync(file),original);
  console.log({restarts,sessions:sessions.length,interrupted:state().state});
  for(const entry of sessions.slice(9)){
    await rpc("session.attach",{session:entry.id,mode:"interactive"});
    await rpc("task.submit",{session:entry.id,prompt:"healthy"});
  }
  await until(()=>db.prepare("SELECT count(*) n FROM agent_tasks WHERE state='completed'").get().n===11,"healthy tasks");
  browser=await chromium.launch(process.env.CHROMIUM?{executablePath:process.env.CHROMIUM}:{});
  const page=await browser.newPage({viewport:{width:1360,height:900}});
  await page.addInitScript(()=>{
    window.subs=0;
    window.actions=0;
    window.WebSocket=class extends WebSocket {
      constructor(...args){super(...args);window.ws=this;}
      send(data){
        const {method}=JSON.parse(data);
        if(method==="event.subscribe")window.subs++;
        if(["approval.resolve","task.submit"].includes(method))window.actions++;
        super.send(data);
      }
    };
  });
  const ready=()=>page.waitForFunction(()=>!document.querySelector("#prompt").disabled);
  let renew;
  async function login() {
    const {url,code}=run("web","login");
    renew=Date.now()+45*60*1000;
    await page.goto(url);
    await page.waitForFunction(()=>document.querySelector("#login h1").textContent);
    await page.locator("#code").fill(code);
    await page.locator("#code").press("Enter");
    for(let i=1;i<=8;i++){
      await page.locator(".session").filter({hasText:"soak-0"+i}).first().click();
      await ready();
    }
    await page.locator("#prompt").fill("unsent draft");
  }
  // The gateway has a one-hour login limit. Exercise explicit sign-out and
  // a fresh code from the test operator without extending the server TTL.
  async function rotate() {
    assert.equal(await page.evaluate(()=>window.actions),0);
    assert.equal(await page.locator("#prompt").inputValue(),"unsent draft");
    await page.locator("#logout").click();
    await page.locator("#discardLogout").click();
    await page.locator("#login").waitFor();
    await login();
    console.log("Signed in again with a new code");
  }
  await login();
  const begin=Date.now();
  for(const duration of seconds?[30,120]:[2]){
    db.exec("BEGIN IMMEDIATE");
    try{
      const deadline=Date.now()+duration*1000;
      let peak=0;
      do{
        const start=Date.now();
        assert.equal((await rpc("session.list")).length,20);
        assert.equal((await rpc("daemon.info")).storage.pending_outcomes,0);
        peak=Math.max(peak,Date.now()-start);
        await sleep(1000);
      }while(Date.now()<deadline);
      console.log({writerLockSeconds:duration,peakQueryPairMs:peak});
      assert.ok(peak<2000);
    }finally{db.exec("ROLLBACK");}
  }
  const insert=db.prepare("INSERT INTO session_events(at,session_id,kind,payload) VALUES(?,?,'message.assistant',?)");
  const rounds=seconds?50:2;
  for(let round=1;round<=rounds;round++){
    if (!seconds && round===2) await rotate();
    const before=await page.evaluate(()=>{window.ws.close();return window.subs;});
    await page.waitForFunction(n=>window.subs>=n+8,before);
    await ready();
    assert.equal(await page.locator("#prompt").inputValue(),"unsent draft");
    const at=new Date().toISOString();
    db.exec("BEGIN IMMEDIATE");
    for(let i=0;i<2000;i++) insert.run(at,sessions[1+i%8].id,JSON.stringify({text:"Burst "+round+"."+i}));
    db.exec("COMMIT");
    await page.waitForFunction(r=>document.querySelector("#feed").textContent.includes("Burst "+r+".1999"),round);
    assert.equal(await page.evaluate(()=>window.actions),0);
    assert.equal((await rpc("session.list")).length,20);
    assert.equal(db.prepare("SELECT count(*) n FROM agent_tasks").get().n,12);
    assert.ok(!fs.existsSync(join(root,"forbidden.txt")));
    console.log({round,events:round*2000,elapsed:Math.round((Date.now()-begin)/1000)});
    const untilNext=begin+seconds*1000*round/rounds;
    while(Date.now()<untilNext){
      await sleep(Math.min(15000,untilNext-Date.now()));
      assert.equal((await rpc("daemon.info")).storage.pending_outcomes,0);
      await ready();
      if(Date.now()>=renew) await rotate();
    }
  }
  console.log("Soak passed", (Date.now()-begin)/1000);
}
exercise().finally(async()=>{
  await browser?.close();
  db?.close();
  await stop("SIGTERM");
  fs.rmSync(root,{recursive:true,force:true,maxRetries:3});
}).catch(e=>{console.error(e.message);process.exitCode=1;});
