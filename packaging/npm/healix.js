#!/usr/bin/env node
// Runs the native program from the package for this system. Nothing is
// downloaded to start it and no install script is needed.
//
// It also updates the packages when the program asks for it, because the
// program itself cannot be replaced while it runs on Windows.
"use strict";
const { spawn, spawnSync } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const fs = require("node:fs");
const { constants, tmpdir } = require("node:os");
const path = require("node:path");

const PACKAGE = "@shuhimer/healix-agent";
const windows = process.platform === "win32";
const VERSION = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;

// Where npm's global installation is, if this is one that we may change.
function globalPrefix() {
  const modules = path.resolve(__dirname, "..", "..", "..");
  if (path.basename(modules) !== "node_modules" || path.dirname(__dirname) !== path.join(modules, PACKAGE)) return;
  const parent = path.dirname(modules);
  const prefix = windows ? parent : path.dirname(parent);
  const there = windows ? fs.existsSync(path.join(prefix, "healix.cmd")) : path.basename(parent) === "lib";
  if (!there) return;
  try {
    fs.accessSync(modules, fs.constants.W_OK);
    if (!windows) fs.accessSync(path.join(prefix, "bin"), fs.constants.W_OK);
    return prefix;
  } catch {}
}

// npm that came with this Node.js, or the one on the PATH.
function npm(args) {
  const dir = path.dirname(process.execPath);
  for (const lib of [path.join(dir, "node_modules"), path.join(dir, "..", "lib", "node_modules")]) {
    const cli = path.join(lib, "npm", "bin", "npm-cli.js");
    if (fs.existsSync(cli)) return [process.execPath, [cli, ...args], {}];
  }
  // Arguments are ours, a checked version and a directory.
  if (windows) return ["npm.cmd", args.map((a) => `"${a}"`), { shell: true }];
  return ["npm", args, {}];
}

const quiet = ["--no-audit", "--no-fund", "--no-update-notifier"];

// The program asks for the newest version through a second, short run.
if (process.env.HEALIX_NPM_TASK === "view") {
  const [p, a, o] = npm(["view", `${PACKAGE}@latest`, "version", ...quiet]);
  const r = spawnSync(p, a, { ...o, encoding: "utf8", timeout: 60000, windowsHide: true });
  const v = (r.stdout || "").trim();
  if (!VERSION.test(v)) {
    console.error((r.stderr || (r.error && r.error.message) || "npm gave no answer").trim());
    process.exit(1);
  }
  console.log(v);
  process.exit(0);
}

function find() {
  const name = `${PACKAGE}-${process.platform}-${process.arch}`;
  try {
    return require.resolve(`${name}/bin/healix${windows ? ".exe" : ""}`);
  } catch {
    const { optionalDependencies } = require("../package.json");
    console.error(
      name in optionalDependencies
        ? `healix: the package ${name} is missing. Install again without --omit=optional:\n  npm install -g ${PACKAGE}`
        : `healix: there is no build for ${process.platform} on ${process.arch}. To build it from source, see\n  https://github.com/Shuhimer/healix-agent#install`,
    );
    process.exit(1);
  }
}

const exe = find();
const prefix = globalPrefix();
// Written by the program at its end if there is something to do; the name
// cannot be guessed.
const request = path.join(tmpdir(), `healix-${process.pid}-${randomBytes(12).toString("hex")}.json`);
const env = {
  ...process.env,
  HEALIX_NPM_NODE: process.execPath,
  HEALIX_NPM_PID: String(process.pid),
  HEALIX_NPM_LAUNCHER: __filename,
  HEALIX_NPM_REQUEST: request,
  HEALIX_NPM_GLOBAL: prefix ? "1" : "0",
};

// Whether version `a` comes after `b`, as npm orders them.
function newer(a, b) {
  const parts = (v) => {
    const [, numbers, pre] = /^([^-]+)-?(.*)$/.exec(v);
    return [numbers.split("."), pre ? pre.split(".") : []];
  };
  const order = (x, y) => {
    const [n, m] = [x, y].map((v) => /^\d+$/.test(v));
    if (n && m) return Number(x) - Number(y);
    return n !== m ? (n ? -1 : 1) : x < y ? -1 : x > y ? 1 : 0;
  };
  const [[an, ap], [bn, bp]] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i++) if (order(an[i], bn[i])) return order(an[i], bn[i]) > 0;
  // A finished version comes after its candidates.
  if (!ap.length || !bp.length) return !ap.length && bp.length > 0;
  for (let i = 0; i < Math.min(ap.length, bp.length); i++) if (order(ap[i], bp[i])) return order(ap[i], bp[i]) > 0;
  return ap.length > bp.length;
}

const START = /^(daemon start|service start( --system)?)$/;

// What the program may ask to go on with: what was started here, a
// conversation, or its daemon. Anything else did not come from it.
function known(then) {
  if (!Array.isArray(then) || !then.every((a) => typeof a === "string")) return false;
  const own = process.argv.slice(2);
  if (then.length === own.length && then.every((a, i) => a === own[i])) return true;
  const rest = [...then];
  const value = (v) => v !== undefined && /^[^-]/.test(v);
  if (rest[0] === "--home" && value(rest[1])) rest.splice(0, 2);
  if (START.test(rest.join(" ")) || /^(--json )?daemon replace$/.test(rest.join(" ")) || (rest.length === 1 && rest[0] === "version")) return true;
  if (rest[0] === "--remote" && value(rest[1])) rest.splice(0, 2);
  else if (rest[0] === "--standalone") rest.shift();
  return rest.length === 2 && rest[0] === "resume" && value(rest[1]);
}

// Install the version that the program chose and go on as it asked. Returns
// the exit status. The program may have stopped its daemon for this, so what
// follows is done with the old version too if there is no new one.
function update(code, ended) {
  let wanted;
  try {
    wanted = JSON.parse(fs.readFileSync(request, "utf8"));
    fs.unlinkSync(request);
  } catch {
    return code;
  }
  const { version, wait, then } = wanted || {};
  if (then !== undefined && !known(then)) {
    console.error("healix: the request to update is not one of this program; nothing was done");
    return code;
  }
  // Somebody ended it while it worked; its daemon belongs back all the same.
  const go = then && (!ended || START.test(then.slice(then[0] === "--home" ? 2 : 0).join(" ")));
  if (!ended) code = install(String(version), wait, code);
  if (go) {
    const again = spawnSync(find(), then, { stdio: "inherit" });
    if (again.status) code = again.status;
  }
  return code;
}

function install(version, wait, code) {
  if (!prefix || !VERSION.test(version) || !newer(version, require("../package.json").version)) return code;
  if (windows) {
    try {
      fs.closeSync(fs.openSync(exe, "r+"));
    } catch {
      // Another one still runs, such as the daemon; npm would stop half way.
      if (!wait) return code;
      console.error("healix: the program is still in use; end the other sessions and the daemon first");
      return 1;
    }
  }
  const args = ["install", "--global", "--prefix", prefix, "--ignore-scripts", ...quiet, `${PACKAGE}@${version}`];
  const [p, a, o] = npm(args);
  if (!wait) {
    spawn(p, a, { ...o, detached: true, stdio: "ignore", windowsHide: true, cwd: prefix })
      .on("error", () => {})
      .unref();
    return code;
  }
  return spawnSync(p, a, { ...o, stdio: "inherit", cwd: prefix }).status === 0 ? code : 1;
}

const child = spawn(exe, process.argv.slice(2), { stdio: "inherit", env });
child.on("error", (e) => {
  console.error(`healix: ${exe} does not start: ${e.message}`);
  process.exit(1);
});
// The terminal sends Ctrl+C to both; the program decides what it means.
process.on("SIGINT", () => {});
if (windows) process.on("SIGBREAK", () => {});
else for (const s of ["SIGTERM", "SIGHUP", "SIGQUIT"]) process.on(s, () => child.kill(s));
child.on("exit", (code, signal) => process.exit(signal ? update(128 + constants.signals[signal], true) : update(code)));
