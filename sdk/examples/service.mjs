// Supply this handler to an existing authenticated, rate-limited HTTP service.
// Authorize the caller for this fixed workspace before invoking it.
import { createHealix } from "@shuhimer/healix-sdk";

export async function report() {
  const client = await createHealix({ mode: "daemon" });
  try {
    const session = await client.sessions.create({ cwd: process.cwd(), permission: "read_only" });
    for await (const event of session.run("Summarize the open tasks.")) {
      if (event.type === "approval") await event.deny();
      if (event.type === "question") await event.answer("");
      if (event.type === "plan") await event.answer("no");
      if (event.type === "result" && event.task.state === "completed")
        return new Response(event.task.result, {
          headers: { "Content-Type": "text/plain; charset=utf-8", "Cache-Control": "no-store" },
        });
    }
    return new Response(null, { status: 503 });
  } finally {
    await client.close();
  }
}
