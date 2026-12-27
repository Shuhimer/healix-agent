import { createHealix } from "@shuhimer/healix-sdk";

const client = await createHealix({ executable: process.env.HEALIX_BIN, home: process.env.HEALIX_HOME });
try {
  const session = await client.sessions.create({ cwd: process.cwd(), permission: "read_only" });
  for await (const e of session.run("Summarize the project.")) {
    if (e.type === "text") process.stdout.write(e.text);
    if (e.type === "approval") await e.deny();
    if (e.type === "question") await e.answer("");
    if (e.type === "plan") await e.answer("no");
    if (e.type === "result" && e.task.state !== "completed") process.exitCode = 1;
  }
} finally {
  await client.close();
}
