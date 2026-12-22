// Images returned by pi's read tool are converted to WebP at quality 80 before the model
// provider receives them (agents/pi_images.ts). Uses real pi, a scripted model and cwebp.
//
//   nix develop -c node tests/test_pi_images.js [path/to/pi]
"use strict";
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { execFileSync, spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const EXT = path.join(__dirname, "..", "agents", "pi_images.ts");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-images-"));

// A small valid PNG (gradient), made here so the test needs no image fixture.
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) {
    c ^= b;
    for (let i = 0; i < 8; i++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
  }
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
}
function png(width, height) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
  const raw = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    const row = y * (1 + width * 3);
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      raw[row + 1 + x * 3] = (x * 255 / width) | 0;
      raw[row + 2 + x * 3] = (y * 255 / height) | 0;
      raw[row + 3 + x * 3] = 128;
    }
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", zlib.deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

(async () => {
  const image = path.join(tmp, "gradient.png");
  const original = png(32, 24);
  fs.writeFileSync(image, original);

  // Wrap cwebp so the test sees the exact quality argument it was called with.
  const realCwebp = execFileSync("sh", ["-c", "command -v cwebp"]).toString().trim();
  const argsLog = path.join(tmp, "cwebp-args.txt");
  const cwebp = path.join(tmp, "cwebp-wrapper");
  fs.writeFileSync(cwebp, `#!/bin/sh\nprintf '%s\\n' "$@" > ${JSON.stringify(argsLog)}\nexec ${JSON.stringify(realCwebp)} "$@"\n`, { mode: 0o755 });

  const seenLog = path.join(tmp, "seen.jsonl");
  const faux = path.join(tmp, "faux.ts");
  fs.writeFileSync(faux, `
import { appendFileSync } from "node:fs";
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
const images = (context: any) => {
  const out: any[] = [];
  for (const m of context.messages) {
    if (!Array.isArray(m.content)) continue;
    for (const b of m.content) {
      if (b?.type === "image") out.push({ role: m.role, mimeType: b.mimeType, data: b.data });
    }
  }
  return out;
};
export default function (pi: any) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    (context: any) => {
      appendFileSync(${JSON.stringify(seenLog)}, JSON.stringify({ turn: 0, images: images(context) }) + "\\n");
      return fauxAssistantMessage([fauxToolCall("read", { path: ${JSON.stringify(image)} })], { stopReason: "toolUse" });
    },
    (context: any) => {
      appendFileSync(${JSON.stringify(seenLog)}, JSON.stringify({ turn: 1, images: images(context) }) + "\\n");
      return fauxAssistantMessage("read it");
    },
  ]);
  pi.registerProvider(faux.provider);
}
`);

  const env = {
    PATH: `${tmp}:${process.env.PATH}`,
    HOME: tmp,
    PI_CODING_AGENT_DIR: path.join(tmp, "agent"),
    PI_OFFLINE: "1",
    PI_SKIP_VERSION_CHECK: "1",
    JARDIN_TEST_CWEBP: cwebp,
  };
  fs.mkdirSync(env.PI_CODING_AGENT_DIR, { recursive: true });
  const run = spawn(PI, ["--mode", "json", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
    "-e", faux, "-e", EXT, "--model", "faux/faux-1", "read the image"], { cwd: tmp, env, stdio: ["ignore", "pipe", "pipe"] });
  let out = "", err = "";
  run.stdout.on("data", (c) => { out += c; });
  run.stderr.on("data", (c) => { err += c; });
  const code = await new Promise((done) => run.on("close", done));
  try {
    assert.strictEqual(code, 0, `pi exit ${code}\n${err}\n${out}`);
    const turns = fs.readFileSync(seenLog, "utf8").trim().split("\n").map((l) => JSON.parse(l));
    assert.strictEqual(turns.length, 2, out);
    assert.deepStrictEqual(turns[0].images, [], "no image before the tool ran");
    assert.strictEqual(turns[1].images.length, 1, `the model got one image: ${JSON.stringify(turns[1].images.map((i) => i.mimeType))}`);
    const got = turns[1].images[0];
    assert.strictEqual(got.mimeType, "image/webp");
    const bytes = Buffer.from(got.data, "base64");
    assert.strictEqual(bytes.subarray(0, 4).toString("ascii"), "RIFF");
    assert.strictEqual(bytes.subarray(8, 12).toString("ascii"), "WEBP");
    const args = fs.readFileSync(argsLog, "utf8").trim().split("\n");
    const q = args.indexOf("-q");
    assert.ok(q >= 0 && args[q + 1] === "80", `cwebp quality args: ${args.join(" ")}`);
    assert.deepStrictEqual(fs.readFileSync(image), original, "the original image is unchanged");
    console.log("ok   pi read images are converted to WebP quality 80 before the model gets them");
  } catch (e) {
    console.error(`FAIL ${e.stack || e.message}`);
    process.exitCode = 1;
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
})();
