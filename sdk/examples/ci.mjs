// Never write model output to a CI log, where it could be interpreted as a command.
import { createHealix } from "@shuhimer/healix-sdk";

process.exitCode = 1;
const client = await createHealix();
try {
  const session = await client.sessions.create({ cwd: process.cwd(), permission: "read_only" });
  for await (const e of session.run("Review the latest change.", { max_steps: 6, timeout_secs: 90 })) {
    if (e.type === "approval") await e.deny();
    if (e.type === "question") await e.answer("");
    if (e.type === "plan") await e.answer("no");
    if (e.type === "result" && e.task.state === "completed") process.exitCode = 0;
  }
} finally {
  await client.close();
}
