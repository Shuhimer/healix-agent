#!/usr/bin/env node
// Runs the native program from the package for this system. Nothing is
// downloaded and no install script is needed.
"use strict";
const { spawn } = require("node:child_process");
const { constants } = require("node:os");

const name = `healix-agent-${process.platform}-${process.arch}`;
let exe;
try {
  exe = require.resolve(`${name}/bin/healix${process.platform === "win32" ? ".exe" : ""}`);
} catch {
  const { optionalDependencies } = require("../package.json");
  console.error(
    name in optionalDependencies
      ? `healix: the package ${name} is missing. Install again without --omit=optional:\n  npm install -g healix-agent`
      : `healix: there is no build for ${process.platform} on ${process.arch}. To build it from source, see\n  https://github.com/Shuhimer/healix-agent#install`,
  );
  process.exit(1);
}

const child = spawn(exe, process.argv.slice(2), { stdio: "inherit" });
child.on("error", (e) => {
  console.error(`healix: ${exe} does not start: ${e.message}`);
  process.exit(1);
});
// The terminal sends Ctrl+C to both; the program decides what it means.
process.on("SIGINT", () => {});
if (process.platform === "win32") process.on("SIGBREAK", () => {});
else for (const s of ["SIGTERM", "SIGHUP", "SIGQUIT"]) process.on(s, () => child.kill(s));
child.on("exit", (code, signal) => process.exit(signal ? 128 + constants.signals[signal] : code));
