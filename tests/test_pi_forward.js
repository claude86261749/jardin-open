// Run real Pi against a scripted model and an isolated broker fixture.
// node tests/test_pi_forward.js [path/to/pi]
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-fwd-"));
const sock = path.join(tmp, "broker");
const model = path.join(tmp, "faux.ts");
const extension = path.resolve(__dirname, "../agents/pi_forward.ts");
fs.writeFileSync(model, `
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
export default function (pi: any) {
  const f = fauxProvider({ provider: "faux", models: [{ id: "test" }] });
  f.setResponses([...[3000, 3003, 3001, 3002, 70000].map(port => fauxAssistantMessage([fauxToolCall("forward", { port })], { stopReason: "toolUse" })), fauxAssistantMessage("done")]);
  pi.registerProvider(f.provider);
}`);
const seen = [];
const broker = net.createServer((c) => {
  c.once("data", (b) => {
    const req = JSON.parse(b);
    seen.push(req);
    if (req.port === 3002) return c.end();
    const reply = req.port === 3000 ? { ok: true, url: "https://forward3.example.test/" }
      : req.port === 3003 ? { ok: true, url: "https://example.test/fwd/forward2/" }
      : { ok: false, why: "All forward addresses are in use" };
    c.end(JSON.stringify(reply) + "\n");
  });
});
(async () => {
  await new Promise((resolve) => broker.listen(sock, resolve));
  const pi = spawn(process.argv[2] || process.env.JARDIN_PI || "pi", ["--mode", "json", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
    "-e", model, "-e", extension, "--model", "faux/test", "go"], { cwd: tmp, timeout: 45000,
    env: { PATH: process.env.PATH, HOME: tmp, PI_OFFLINE: "1", PI_SKIP_VERSION_CHECK: "1", JARDIN_FORWARD_SOCK: sock },
    stdio: ["ignore", "pipe", "inherit"] });
  let out = "";
  pi.stdout.on("data", chunk => { out += chunk; });
  assert.equal(await new Promise(resolve => pi.on("close", resolve)), 0);
  const events = out.trim().split("\n").map(l => JSON.parse(l)).filter(e => e.type === "tool_execution_end");
  assert.deepEqual(seen, [3000, 3003, 3001, 3002].map(port => ({ port })));
  assert.deepEqual(events.map(e => e.isError), [false, false, true, true, true]);
  assert.match(events[0].result.content[0].text, /https:\/\/forward3\.example\.test\//);
  assert.match(events[1].result.content[0].text, /https:\/\/example\.test\/fwd\/forward2\//);
  assert.match(events[2].result.content[0].text, /in use/);
  assert.match(events[3].result.content[0].text, /not confirmed/);
  console.log("ok  Pi forward success (subdomain + same-origin), capacity, disconnect and validation");
})().finally(() => { broker.close(); fs.rmSync(tmp, { force: true, recursive: true }); });
