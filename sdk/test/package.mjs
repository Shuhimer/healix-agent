import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("a fresh offline project runs the packed ESM example", { timeout: 90000 }, (t) => {
  const project = mkdtempSync(join(tmpdir(), "healix-sdk-"));
  t.after(() => rmSync(project, { recursive: true, force: true, maxRetries: 5 }));
  const npm = (cwd, ...args) =>
    execFileSync(
      process.execPath,
      [process.env.npm_execpath, ...args, "--offline", "--ignore-scripts", "--no-fund", "--no-audit"],
      { cwd, encoding: "utf8" },
    );
  const [{ filename }] = JSON.parse(npm(process.cwd(), "pack", "--json", "--pack-destination", project));
  writeFileSync(join(project, "package.json"), JSON.stringify({ type: "module", private: true }));
  npm(project, "install", join(project, filename));
  const home = join(project, "home");
  mkdirSync(join(home, "config"), { recursive: true });
  const healix = {
    model: { provider: "mock", name: "mock" },
    providers: { mock: { kind: "mock", models: ["mock"] } },
  };
  writeFileSync(join(home, "config", "settings.json"), JSON.stringify({ healix }));
  copyFileSync("examples/cli.mjs", join(project, "demo.mjs"));
  const output = execFileSync(process.execPath, ["demo.mjs"], {
    cwd: project,
    encoding: "utf8",
    env: { ...process.env, HEALIX_HOME: home },
    timeout: 45000,
  });
  assert.match(output, /mock: Summarize the project/);
});
