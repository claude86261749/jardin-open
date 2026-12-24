// Connect from Pi itself: the broker binds the preview to the Unix peer's lifetime.
import { createConnection } from "node:net";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

function register(path: string, port: number, signal?: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    const socket = createConnection({ path, signal });
    let data = "";
    socket.setEncoding("utf8");
    socket.setTimeout(15000, () => socket.destroy(new Error("Forward not confirmed: broker timed out")));
    socket.once("error", reject);
    socket.once("connect", () => socket.write(JSON.stringify({ port }) + "\n"));
    socket.on("data", (chunk) => {
      data += chunk;
      if (data.length > 2048) return socket.destroy(new Error("Unexpected forward response"));
      if (!data.includes("\n")) return;
      socket.destroy();
      try {
        const r = JSON.parse(data);
        if (r.ok === false && typeof r.why === "string") return reject(new Error(`Forward failed: ${r.why}`));
        if (r.ok === true && typeof r.url === "string" && /^https:\/\/(forward[0-5]\.[a-z0-9.-]+|[a-z0-9.-]+\/fwd\/forward[0-5])\/$/i.test(r.url)) return resolve(r.url);
      } catch { /* not a broker reply */ }
      reject(new Error("Forward not confirmed: invalid broker response"));
    });
    socket.once("close", () => reject(new Error("Forward not confirmed: broker disconnected")));
  });
}

export default function (pi: ExtensionAPI) {
  const path = process.env.JARDIN_FORWARD_SOCK;
  if (!path) return;
  pi.registerTool({
    name: "forward", label: "Forward preview",
    description: "Register a gated HTTPS preview for a running HTTP server in this Pi session. Use only for a preview the user wants shared. Serve only intended files, never secrets or an entire workspace. Start the server on 127.0.0.1 first; keep it running. Returns the URL or an error.",
    parameters: Type.Object({ port: Type.Integer({ minimum: 1, maximum: 65535 }) }),
    async execute(_id, { port }, signal) {
      const url = await register(path, port, signal);
      return { content: [{ type: "text", text: `Forward registered: ${url} (browser gate sign-in required). Ends when Pi or the listener stops. Registration does not test the page.` }], details: { url, port } };
    },
  });
}
