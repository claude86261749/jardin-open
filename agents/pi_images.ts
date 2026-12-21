// Jardin's image conversion for pi code sessions: images returned by tools (the read tool,
// Drive's drive_read, extensions) are re-encoded as WebP at quality 80 before the result enters
// the conversation and goes to the model provider. If conversion fails the original image stays.
//
// The conversion runs before pi's own tool-result image normalization. This extension reaches no
// network and changes no tools, prompts or messages.
import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const CWEBP = process.env.JARDIN_TEST_CWEBP ?? "cwebp";
const GIF2WEBP = process.env.JARDIN_TEST_GIF2WEBP ?? "gif2webp";
const QUALITY = "80";
const MAX_BUFFER = 1024 * 1024;
const CONVERT_TIMEOUT_MS = 30_000;

function runTool(file: string, args: string[], signal?: AbortSignal): Promise<void> {
  return new Promise((done, fail) => {
    execFile(file, args, { signal, timeout: CONVERT_TIMEOUT_MS, maxBuffer: MAX_BUFFER }, (err) => {
      if (err) fail(err);
      else done();
    });
  });
}

function inputExtension(mimeType: string): string | null {
  switch (mimeType.toLowerCase()) {
    case "image/png":
      return "png";
    case "image/jpeg":
    case "image/jpg":
      return "jpg";
    case "image/webp":
      return "webp";
    case "image/gif":
      return "gif";
    default:
      return null;
  }
}

function isWebp(bytes: Buffer): boolean {
  return bytes.length >= 12
    && bytes.subarray(0, 4).toString("ascii") === "RIFF"
    && bytes.subarray(8, 12).toString("ascii") === "WEBP";
}

async function convertToWebp(data: string, mimeType: string, signal?: AbortSignal): Promise<{ data: string; mimeType: string } | null> {
  const ext = inputExtension(mimeType);
  if (!ext) return null;
  let dir: string | null = null;
  try {
    dir = await mkdtemp(join(tmpdir(), "jardin-pi-image-"));
    const input = join(dir, `in.${ext}`);
    const output = join(dir, "out.webp");
    await writeFile(input, Buffer.from(data, "base64"));
    if (signal?.aborted) return null;
    if (ext === "gif") {
      await runTool(GIF2WEBP, ["-quiet", "-lossy", "-q", QUALITY, input, "-o", output], signal);
    } else {
      await runTool(CWEBP, ["-quiet", "-q", QUALITY, input, "-o", output], signal);
    }
    const bytes = await readFile(output);
    if (!isWebp(bytes)) return null;
    return { data: bytes.toString("base64"), mimeType: "image/webp" };
  } catch {
    return null;
  } finally {
    if (dir) await rm(dir, { recursive: true, force: true }).catch(() => {});
  }
}

export default function (pi: ExtensionAPI) {
  pi.on("tool_result", async (event: any, ctx: any) => {
    const content = event?.content;
    if (!Array.isArray(content) || !content.some((b: any) => b?.type === "image")) return;
    let changed = false;
    let first: { data: string; mimeType: string } | null = null;
    const next = [];
    for (const block of content) {
      if (block?.type !== "image" || typeof block.data !== "string" || typeof block.mimeType !== "string") {
        next.push(block);
        continue;
      }
      const converted = await convertToWebp(block.data, block.mimeType, ctx?.signal);
      if (!converted) {
        next.push(block);
        continue;
      }
      changed = true;
      first ??= converted;
      next.push({ ...block, data: converted.data, mimeType: converted.mimeType });
    }
    if (!changed) return;
    const result: any = { content: next };
    // read's structured output carries the image too; keep it consistent with the content block.
    const structured = event.structuredContent;
    if (structured !== undefined) {
      result.structuredContent = structured && typeof structured === "object" && structured.type === "image" && first
        ? { ...structured, data: first.data, mimeType: first.mimeType }
        : structured;
    }
    return result;
  });
}
