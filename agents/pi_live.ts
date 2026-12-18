// A pi extension for AI Studio Local's code sessions: what pi is doing right now, in a file the
// server reads (crates/agents piconv, LIVE). pi writes a message to its session file only once it's complete,
// so this is how the chat view shows a reply (and its reasoning) as it comes in, and a command's
// output while it runs. It only writes this one file ($JARDIN_PI_LIVE), never anything else,
// and changes nothing in pi: no tools, no prompts, no messages.
//
// The file: {"v": 1, "sessionFile", "sessionId", "state": "working" | "idle", "model",
//            "message": the reply so far (pi's AssistantMessage) | null,
//            "tools": [{"id", "name", "arguments", "output", "started"}], "at"}
import { renameSync, writeFileSync } from "node:fs";

const OUT = process.env.JARDIN_PI_LIVE;
const KEEP = 20000; // the end of a running command's output that's kept

export default function (pi: any) {
  if (!OUT) return;
  const out: string = OUT;
  const s: any = { v: 1, sessionFile: null, sessionId: null, state: "idle", model: null, message: null, tools: [], at: 0 };
  let timer: ReturnType<typeof setTimeout> | null = null;
  let last = 0;

  const flush = () => {
    timer = null;
    last = Date.now();
    s.at = last;
    try {
      writeFileSync(out + ".tmp", JSON.stringify(s));
      renameSync(out + ".tmp", out);
    } catch {
      // the chat view goes without it; pi carries on
    }
  };
  // At most every 150 ms while things stream; at once when the state changes.
  const write = (now = false) => {
    if (now) {
      if (timer) clearTimeout(timer);
      flush();
    } else if (!timer) {
      timer = setTimeout(flush, Math.max(0, 150 - (Date.now() - last)));
    }
  };
  const where = (ctx: any) => {
    try {
      s.sessionFile = ctx.sessionManager?.getSessionFile?.() ?? null;
      s.sessionId = ctx.sessionManager?.getSessionId?.() ?? null;
      s.model = ctx.model ? `${ctx.model.provider}/${ctx.model.id}` : null;
    } catch {
      // keep what was known
    }
  };
  const text = (r: any) =>
    Array.isArray(r?.content) ? r.content.filter((b: any) => b?.type === "text").map((b: any) => b.text || "").join("\n") : "";

  pi.on("session_start", async (_e: any, ctx: any) => { where(ctx); s.state = "idle"; s.message = null; s.tools = []; write(true); });
  pi.on("model_select", async (_e: any, ctx: any) => { where(ctx); write(true); });
  pi.on("agent_start", async (_e: any, ctx: any) => { where(ctx); s.state = "working"; write(true); });
  pi.on("agent_settled", async (_e: any, ctx: any) => { where(ctx); s.state = "idle"; s.message = null; s.tools = []; write(true); });
  pi.on("message_update", async (e: any) => {
    if (e?.message?.role !== "assistant") return;
    s.message = e.message;
    write();
  });
  pi.on("message_end", async (e: any) => {
    if (e?.message?.role === "assistant") { s.message = null; write(true); }
  });
  pi.on("tool_execution_start", async (e: any) => {
    s.tools = s.tools.filter((t: any) => t.id !== e.toolCallId);
    s.tools.push({ id: e.toolCallId, name: e.toolName, arguments: e.args, output: "", started: Date.now() });
    write(true);
  });
  pi.on("tool_execution_update", async (e: any) => {
    const t = s.tools.find((x: any) => x.id === e.toolCallId);
    if (!t) return;
    const o = text(e.partialResult);
    t.output = o.length > KEEP ? o.slice(-KEEP) : o;
    write();
  });
  pi.on("tool_execution_end", async (e: any) => {
    s.tools = s.tools.filter((t: any) => t.id !== e.toolCallId);
    write(true);
  });
  pi.on("session_shutdown", async () => { s.state = "idle"; s.message = null; s.tools = []; write(true); });
}
