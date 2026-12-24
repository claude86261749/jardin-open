// Jardin's background tool runner, 300-second non-blocking guard, and one-shot agent timers for pi.
//
// - Any tool (bash, Google Drive, Exa, Colab MCP, built-ins, extensions) can be run asynchronously
//   in the background via `bg_run`, returning a job id immediately and triggering a message to pi
//   when it finishes (waking pi if idle, steering at the next step if working).
// - Every tool call is guarded by a hard 300-second blocking limit: short jobs finish normally and
//   block, while any tool still running after 300 seconds is automatically moved to the background
//   and the agent is notified immediately with its job id (nothing blocks for more than 300s).
// - The agent can schedule non-blocking, one-shot (non-repeating) self-timers via `timer_set`
//   (minimum 1 minute, maximum 2 hours). When a timer fires, it delivers a clearly labelled custom
//   message (`jardin-agent-timer`, never posing as user input) and wakes pi if idle.
// - State (jobs, timers, output files, deferred messages) is persisted atomically on disk
//   ($JARDIN_PI_BG_STATE) so active timers, job history, outputs, and interruption notices survive
//   Pi and server restarts.
// - Wakeups are deferred while context compaction is running so they never race with compaction.
// - Images returned by background jobs are re-encoded as WebP at quality 80 (matching pi_images.ts)
//   before entering the conversation so no image bypasses the WebP 80 requirement.
//
// Background job completions and agent timers are sent as extension custom messages (never user
// messages), so Jardin's human-input provenance check never mistakes them for user typing.
import { execFile } from "node:child_process";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { validateToolArguments, type ImageContent, type TextContent } from "@earendil-works/pi-ai";
import {
  DEFAULT_MAX_BYTES,
  DEFAULT_MAX_LINES,
  type AgentToolResult,
  type ExtensionAPI,
  type ExtensionContext,
  formatSize,
  truncateTail,
} from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { Type } from "typebox";

const BG_MESSAGE = "jardin-bg-job";
const TIMER_MESSAGE = "jardin-agent-timer";
const STATE_EVENT = "jardin:background_state";

// Test-only overrides (the sandbox launcher starts from an empty env and never sets these).
function envSeconds(name: string, fallback: number): number {
  const raw = process.env[name];
  if (!raw) return fallback;
  const n = Number(raw);
  return Number.isFinite(n) && n > 0 ? n : fallback;
}

const MAX_BLOCKING_SEC = envSeconds("JARDIN_TEST_BG_TIMEOUT_SEC", 300);
const MAX_BLOCKING_MS = Math.round(MAX_BLOCKING_SEC * 1000);
const TIMER_MIN_SEC = envSeconds("JARDIN_TEST_TIMER_MIN_SEC", 60);
const TIMER_MAX_SEC = envSeconds("JARDIN_TEST_TIMER_MAX_SEC", 7200);

const CWEBP = process.env.JARDIN_TEST_CWEBP ?? "cwebp";
const GIF2WEBP = process.env.JARDIN_TEST_GIF2WEBP ?? "gif2webp";
const WEBP_QUALITY = "80";
const WEBP_MAX_BUFFER = 1024 * 1024;
const WEBP_TIMEOUT_MS = 30_000;

const MAX_TIMER_MESSAGE = 10_000;
const KEEP_LIVE_OUTPUT = 20_000;
const LIVE_UPDATE_THROTTLE_MS = 250;

const CONTROL_TOOLS = new Set([
  "bg_run",
  "bg_list",
  "bg_status",
  "bg_cancel",
  "timer_set",
  "timer_list",
  "timer_cancel",
]);

const WRAPPED = Symbol("jardin-bg-wrapped");

type AnyTool = {
  name: string;
  label?: string;
  description?: string;
  parameters: any;
  prepareArguments?: (args: unknown) => any;
  execute: (
    toolCallId: string,
    params: any,
    signal?: AbortSignal,
    onUpdate?: (partialResult: AgentToolResult<any>) => void,
    ctx?: any,
  ) => Promise<AgentToolResult<any>>;
};

type JobStatus = "running" | "completed" | "failed" | "cancelled" | "interrupted";

type BgJob = {
  id: string;
  tool: string;
  label: string | null;
  argsSummary: string;
  status: JobStatus;
  promoted: boolean;
  startedAt: number;
  backgroundedAt: number;
  finishedAt: number | null;
  controller: AbortController | null;
  output: string;
  finalText: string | null;
  outputFile: string | null;
  error: string | null;
  interruptedNotified?: boolean;
};

type TimerStatus = "active" | "fired" | "cancelled";

type AgentTimer = {
  id: string;
  label: string | null;
  message: string;
  delaySec: number;
  createdAt: number;
  fireAt: number;
  firedAt: number | null;
  status: TimerStatus;
  handle: ReturnType<typeof setTimeout> | null;
};

type CustomMsg = {
  customType: string;
  content: string | (TextContent | ImageContent)[];
  display: boolean;
  details: Record<string, unknown>;
};

type PersistedState = {
  v: 1;
  nextJobId: number;
  nextTimerId: number;
  jobs: Array<Omit<BgJob, "controller">>;
  timers: Array<Omit<AgentTimer, "handle">>;
  pendingMessages: CustomMsg[];
};

function resolveStatePath(): string | null {
  if (process.env.JARDIN_PI_BG_STATE?.trim()) return process.env.JARDIN_PI_BG_STATE.trim();
  if (process.env.JARDIN_PI_LIVE?.trim()) return join(dirname(process.env.JARDIN_PI_LIVE.trim()), "background.json");
  if (process.env.PI_CODING_AGENT_SESSION_DIR?.trim()) {
    return join(process.env.PI_CODING_AGENT_SESSION_DIR.trim(), "jardin-background.json");
  }
  return null;
}

function formatDuration(ms: number): string {
  const secs = Math.max(0, ms / 1000);
  if (secs < 60) return `${secs < 10 ? secs.toFixed(1) : Math.round(secs)}s`;
  const mins = Math.floor(secs / 60);
  const rem = Math.round(secs % 60);
  if (mins < 60) return rem ? `${mins}m ${rem}s` : `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins ? `${hrs}h ${remMins}m` : `${hrs}h`;
}

function formatDelayLabel(secs: number): string {
  const mins = secs / 60;
  if (Math.abs(mins - Math.round(mins)) < 1e-6 && mins >= 1) {
    const m = Math.round(mins);
    if (m >= 60 && m % 60 === 0) {
      const h = m / 60;
      return `${h} hour${h === 1 ? "" : "s"}`;
    }
    return `${m} minute${m === 1 ? "" : "s"}`;
  }
  if (secs < 60) return `${secs < 10 ? secs.toFixed(1) : Math.round(secs)} seconds`;
  return `${mins.toFixed(1)} minutes`;
}

function utcStamp(ms: number): string {
  return new Date(ms).toISOString().replace("T", " ").slice(0, 16) + " UTC";
}

function summarizeArgs(tool: string, args: unknown): string {
  if (!args || typeof args !== "object") return "";
  const a = args as Record<string, unknown>;
  if (tool === "bash" && typeof a.command === "string") {
    const line = a.command.trim().replace(/\s+/g, " ");
    return line.length > 100 ? line.slice(0, 97) + "..." : line;
  }
  const s = JSON.stringify(a);
  if (!s || s === "{}") return "";
  return s.length > 100 ? s.slice(0, 97) + "..." : s;
}

function extractText(result: AgentToolResult<any> | undefined): string {
  if (!result || !Array.isArray(result.content)) return "";
  return result.content
    .filter((b): b is TextContent => b?.type === "text" && typeof b.text === "string")
    .map((b) => b.text)
    .join("\n");
}

function extractImages(result: AgentToolResult<any> | undefined): ImageContent[] {
  if (!result || !Array.isArray(result.content)) return [];
  return result.content.filter(
    (b): b is ImageContent => b?.type === "image" && typeof b.data === "string" && typeof b.mimeType === "string",
  );
}

function clipTail(s: string, max: number): string {
  return s.length > max ? s.slice(-max) : s;
}

// ------------------------------------------------------------ WebP quality 80 conversion (matches pi_images.ts)

function runExecFile(file: string, args: string[]): Promise<void> {
  return new Promise((done, fail) => {
    execFile(file, args, { timeout: WEBP_TIMEOUT_MS, maxBuffer: WEBP_MAX_BUFFER }, (err) => {
      if (err) fail(err);
      else done();
    });
  });
}

function imageExt(mimeType: string): string | null {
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
    case "image/tiff":
    case "image/tif":
      return "tiff";
    default:
      return null;
  }
}

function isWebpBytes(bytes: Buffer): boolean {
  return bytes.length >= 12
    && bytes.subarray(0, 4).toString("ascii") === "RIFF"
    && bytes.subarray(8, 12).toString("ascii") === "WEBP";
}

/** Re-encodes any image to WebP quality 80; returns null so non-WebP images never bypass conversion. */
async function convertImageToWebp80(img: ImageContent): Promise<ImageContent | null> {
  const ext = imageExt(img.mimeType);
  if (!ext) return null;
  let dir: string | null = null;
  try {
    dir = await mkdtemp(join(tmpdir(), "jardin-pi-bg-image-"));
    const input = join(dir, `in.${ext}`);
    const output = join(dir, "out.webp");
    await writeFile(input, Buffer.from(img.data, "base64"));
    if (ext === "gif") {
      await runExecFile(GIF2WEBP, ["-quiet", "-lossy", "-q", WEBP_QUALITY, input, "-o", output]);
    } else {
      await runExecFile(CWEBP, ["-quiet", "-q", WEBP_QUALITY, input, "-o", output]);
    }
    const bytes = await readFile(output);
    if (!isWebpBytes(bytes)) return null;
    return { ...img, data: bytes.toString("base64"), mimeType: "image/webp" };
  } catch {
    return null;
  } finally {
    if (dir) await rm(dir, { recursive: true, force: true }).catch(() => {});
  }
}

// ------------------------------------------------------------ extension

export default function (pi: ExtensionAPI) {
  const statePath = resolveStatePath();
  const outputDir = statePath ? join(dirname(statePath), "bg-output") : null;

  const registry = new Map<string, AnyTool>();
  const rawExecutors = new WeakMap<AnyTool, AnyTool["execute"]>();

  const jobs = new Map<string, BgJob>();
  const timers = new Map<string, AgentTimer>();
  const pendingMessages: CustomMsg[] = [];
  let nextJobId = 1;
  let nextTimerId = 1;
  let shuttingDown = false;
  let compacting = false;
  let restored = false;
  let lastCtx: ExtensionContext | null = null;
  let liveTimer: ReturnType<typeof setTimeout> | null = null;
  let flushHandle: ReturnType<typeof setTimeout> | null = null;

  const activeJobs = () => [...jobs.values()].filter((j) => j.status === "running");
  const activeTimers = () => [...timers.values()].filter((t) => t.status === "active");

  // ------------------------------------------------------------ disk persistence

  function saveState() {
    if (!statePath) return;
    try {
      mkdirSync(dirname(statePath), { recursive: true });
      const data: PersistedState = {
        v: 1,
        nextJobId,
        nextTimerId,
        jobs: [...jobs.values()].map(({ controller: _c, ...rest }) => rest),
        timers: [...timers.values()].map(({ handle: _h, ...rest }) => rest),
        pendingMessages: [...pendingMessages],
      };
      const tmpPath = `${statePath}.tmp-${process.pid}`;
      writeFileSync(tmpPath, JSON.stringify(data), { mode: 0o600 });
      renameSync(tmpPath, statePath);
    } catch {
      // keep running even if persistence directory is temporarily unavailable
    }
  }

  function loadPersistedState(): PersistedState | null {
    if (!statePath) return null;
    try {
      const raw = readFileSync(statePath, "utf8");
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object" && parsed.v === 1) {
        return parsed as PersistedState;
      }
    } catch {
      // missing or unreadable state file: start clean
    }
    return null;
  }

  // ------------------------------------------------------------ UI & live sync

  const updateUiAndLive = (now = true, persist = true) => {
    const emit = () => {
      liveTimer = null;
      if (persist) saveState();
      const allJobs = [...jobs.values()];
      const allTimers = [...timers.values()];
      const running = allJobs.filter((j) => j.status === "running");
      const pending = allTimers.filter((t) => t.status === "active");
      if (lastCtx?.hasUI) {
        const parts: string[] = [];
        if (running.length) parts.push(`${running.length} bg job${running.length === 1 ? "" : "s"}`);
        if (pending.length) parts.push(`${pending.length} timer${pending.length === 1 ? "" : "s"}`);
        lastCtx.ui.setStatus("jardin-bg", parts.length ? parts.join(" · ") : undefined);
      }
      pi.events.emit(STATE_EVENT, {
        jobs: allJobs.map((j) => ({
          id: j.id,
          tool: j.tool,
          label: j.label,
          args: j.argsSummary,
          status: j.status,
          promoted: j.promoted,
          startedAt: j.startedAt,
          finishedAt: j.finishedAt,
          output: clipTail(j.output, 2000),
          error: j.error,
          outputFile: j.outputFile,
        })),
        timers: allTimers.map((t) => ({
          id: t.id,
          label: t.label,
          message: t.message.length > 200 ? t.message.slice(0, 197) + "..." : t.message,
          delaySec: t.delaySec,
          createdAt: t.createdAt,
          fireAt: t.fireAt,
          firedAt: t.firedAt,
          status: t.status,
        })),
      });
    };
    if (now) {
      if (liveTimer) clearTimeout(liveTimer);
      emit();
    } else if (!liveTimer) {
      liveTimer = setTimeout(emit, LIVE_UPDATE_THROTTLE_MS);
    }
  };

  // ------------------------------------------------------------ safe delivery (compaction-aware + persisted)

  function flushPendingMessages() {
    flushHandle = null;
    if (shuttingDown || compacting || pendingMessages.length === 0) return;
    while (!shuttingDown && !compacting && pendingMessages.length > 0) {
      const msg = pendingMessages.shift()!;
      saveState();
      pi.sendMessage(msg, { deliverAs: "steer", triggerTurn: true });
    }
  }

  function deliverCustomMessage(msg: CustomMsg) {
    if (shuttingDown || compacting) {
      pendingMessages.push(msg);
      saveState();
      return;
    }
    pi.sendMessage(msg, { deliverAs: "steer", triggerTurn: true });
  }

  // ------------------------------------------------------------ timer scheduling

  function fireTimer(timer: AgentTimer, overdueOnResume: boolean) {
    timer.handle = null;
    if (timer.status !== "active") return;
    const now = Date.now();
    timer.status = "fired";
    timer.firedAt = now;

    const timing = overdueOnResume
      ? `was due at ${utcStamp(timer.fireAt)} while session was stopped; delivered on resume`
      : `one-shot after ${formatDelayLabel(timer.delaySec)}`;
    const preamble = `[Automatic timer set by the agent on ${utcStamp(timer.createdAt)}; ${timing}; not from the user]`;
    const tag = timer.label ? ` (${timer.label})` : "";
    const msg: CustomMsg = {
      customType: TIMER_MESSAGE,
      content: `${preamble}${tag}\n\n${timer.message}`,
      display: true,
      details: {
        timerId: timer.id,
        label: timer.label,
        createdAt: timer.createdAt,
        fireAt: timer.fireAt,
        firedAt: timer.firedAt,
        delaySec: timer.delaySec,
        overdueOnResume,
      },
    };
    if (overdueOnResume) {
      pendingMessages.push(msg);
      updateUiAndLive(true);
    } else {
      updateUiAndLive(true);
      deliverCustomMessage(msg);
    }
  }

  function scheduleTimer(timer: AgentTimer) {
    if (timer.handle) {
      clearTimeout(timer.handle);
      timer.handle = null;
    }
    if (timer.status !== "active") return;
    const remainingMs = Math.max(0, timer.fireAt - Date.now());
    timer.handle = setTimeout(() => {
      if (shuttingDown) return;
      fireTimer(timer, false);
    }, remainingMs);
  }

  // ------------------------------------------------------------ job finalization

  async function saveFullOutput(jobId: string, fullText: string): Promise<string | null> {
    try {
      const dir = outputDir ?? tmpdir();
      if (outputDir) await mkdir(outputDir, { recursive: true });
      const outPath = join(dir, `jardin-bg-${jobId}-${Date.now()}.txt`);
      await writeFile(outPath, fullText, { mode: 0o600 });
      return outPath;
    } catch {
      return null;
    }
  }

  async function finalizeJob(
    job: BgJob,
    outcome: { ok: true; result: AgentToolResult<any> } | { ok: false; error: unknown },
  ) {
    // Explicit cancellation or shutdown: do not overwrite status or emit a completion turn.
    if (job.status === "cancelled" || job.status === "interrupted" || shuttingDown) {
      job.finishedAt ??= Date.now();
      job.controller = null;
      updateUiAndLive(true);
      return;
    }

    job.finishedAt = Date.now();
    job.controller = null;
    const elapsedMs = job.finishedAt - job.startedAt;
    const elapsed = formatDuration(elapsedMs);
    const titleTag = job.label ? `${job.tool} — ${job.label}` : job.tool;

    let messageText: string;
    let images: ImageContent[] = [];
    const omittedImages: string[] = [];

    if (outcome.ok) {
      const isErr = (outcome.result as any)?.isError === true;
      job.status = isErr ? "failed" : "completed";
      const fullText = extractText(outcome.result);
      const rawImages = extractImages(outcome.result);
      // Enforce WebP quality 80 strictly: never let an unconverted image enter the conversation.
      if (rawImages.length) {
        const converted = await Promise.all(rawImages.map(convertImageToWebp80));
        converted.forEach((c, i) => {
          if (c) images.push(c);
          else omittedImages.push(rawImages[i].mimeType);
        });
      }
      const t = truncateTail(fullText, { maxLines: DEFAULT_MAX_LINES, maxBytes: DEFAULT_MAX_BYTES });
      let body = t.content;
      if (t.truncated) {
        const outPath = await saveFullOutput(job.id, fullText);
        if (outPath) {
          job.outputFile = outPath;
          body += `\n\n[Output truncated to last ${t.outputLines} of ${t.totalLines} lines (${formatSize(t.outputBytes)} of ${formatSize(t.totalBytes)}). Full output saved to: ${outPath}]`;
        } else {
          body += `\n\n[Output truncated to last ${t.outputLines} of ${t.totalLines} lines]`;
        }
      }
      if (omittedImages.length) {
        const note = `[${omittedImages.length} image${omittedImages.length === 1 ? "" : "s"} omitted: failed WebP quality 80 conversion (${omittedImages.join(", ")})]`;
        body = body.trim() ? `${body}\n\n${note}` : note;
      }
      job.finalText = body;
      if (isErr) job.error = body.split("\n").find((l) => l.trim()) ?? "Tool returned an error";
      const verb = isErr ? "failed" : "finished";
      const head = `[Background job ${job.id} (${titleTag}) ${verb} after ${elapsed}${job.promoted ? "; auto-backgrounded after exceeding blocking limit" : ""}]`;
      messageText = body.trim() ? `${head}\n\n${body}` : `${head}\n\n(no text output)`;
    } else {
      job.status = "failed";
      const errMsg = outcome.error instanceof Error ? outcome.error.message : String(outcome.error);
      job.error = errMsg;
      const tail = job.output.trim();
      const head = `[Background job ${job.id} (${titleTag}) failed after ${elapsed}]`;
      messageText = tail
        ? `${head}\n\nError: ${errMsg}\n\nPartial output:\n${clipTail(tail, 4000)}`
        : `${head}\n\nError: ${errMsg}`;
    }

    updateUiAndLive(true);

    if (shuttingDown) return;

    const content: string | (TextContent | ImageContent)[] = images.length
      ? [{ type: "text", text: messageText }, ...images]
      : messageText;

    deliverCustomMessage({
      customType: BG_MESSAGE,
      content,
      display: true,
      details: {
        jobId: job.id,
        tool: job.tool,
        label: job.label,
        status: job.status,
        promoted: job.promoted,
        durationMs: elapsedMs,
        outputFile: job.outputFile,
      },
    });
  }

  // ------------------------------------------------------------ 300s blocking guard wrapper

  /** Wraps a registered tool's execute() with the 300-second non-blocking guard. */
  function wrapTool(tool: AnyTool) {
    registry.set(tool.name, tool);
    if (CONTROL_TOOLS.has(tool.name)) return;
    if ((tool.execute as any)?.[WRAPPED]) return;

    const rawExecute = tool.execute;
    rawExecutors.set(tool, rawExecute);

    const guardedExecute: AnyTool["execute"] = async (toolCallId, params, signal, onUpdate, ctx) => {
      const startedAt = Date.now();
      const bgController = new AbortController();

      const onForegroundAbort = () => {
        if (!inBackground && !settled) bgController.abort(signal?.reason);
      };
      if (signal) {
        if (signal.aborted) bgController.abort(signal.reason);
        else signal.addEventListener("abort", onForegroundAbort, { once: true });
      }

      let inBackground = false;
      let settled = false;
      let latestOutput = "";
      let promotedJob: BgJob | null = null;

      const wrappedOnUpdate = (partialResult: AgentToolResult<any>) => {
        const txt = extractText(partialResult);
        if (txt) latestOutput = clipTail(txt, KEEP_LIVE_OUTPUT);
        if (!inBackground) {
          onUpdate?.(partialResult);
        } else if (promotedJob) {
          promotedJob.output = latestOutput;
          updateUiAndLive(false);
        }
      };

      const rawPromise = Promise.resolve().then(() =>
        rawExecute(toolCallId, params, bgController.signal, wrappedOnUpdate, ctx),
      );
      // Prevent unhandled rejection if promoted before settling.
      rawPromise.catch(() => {});

      return new Promise<AgentToolResult<any>>((resolve, reject) => {
        const timeoutHandle = setTimeout(() => {
          if (settled) return;
          inBackground = true;
          signal?.removeEventListener("abort", onForegroundAbort);

          const id = `bg-${nextJobId++}`;
          const job: BgJob = {
            id,
            tool: tool.name,
            label: null,
            argsSummary: summarizeArgs(tool.name, params),
            status: "running",
            promoted: true,
            startedAt,
            backgroundedAt: Date.now(),
            finishedAt: null,
            controller: bgController,
            output: latestOutput,
            finalText: null,
            outputFile: null,
            error: null,
          };
          promotedJob = job;
          jobs.set(id, job);
          updateUiAndLive(true);

          rawPromise.then(
            (result) => void finalizeJob(job, { ok: true, result }),
            (error) => void finalizeJob(job, { ok: false, error }),
          );

          const limitLabel = formatDelayLabel(MAX_BLOCKING_SEC);
          const preview = latestOutput.trim()
            ? `\n\nOutput so far (tail):\n${clipTail(latestOutput.trim(), 2000)}`
            : "";
          resolve({
            content: [{
              type: "text",
              text:
                `Tool "${tool.name}" ran for more than ${limitLabel} and was automatically moved to the background as job ${id} (nothing can block for more than ${limitLabel}). `
                + `It is still running — you will automatically receive a message when it finishes. `
                + `Use bg_status with id "${id}" to inspect progress or bg_cancel with id "${id}" to stop it.${preview}`,
            }],
            details: {
              backgrounded: true,
              jobId: id,
              tool: tool.name,
              promotedAfterSeconds: MAX_BLOCKING_SEC,
            },
          });
        }, MAX_BLOCKING_MS);

        rawPromise.then(
          (result) => {
            if (inBackground) return;
            settled = true;
            clearTimeout(timeoutHandle);
            signal?.removeEventListener("abort", onForegroundAbort);
            resolve(result);
          },
          (error) => {
            if (inBackground) return;
            settled = true;
            clearTimeout(timeoutHandle);
            signal?.removeEventListener("abort", onForegroundAbort);
            reject(error);
          },
        );
      });
    };

    (guardedExecute as any)[WRAPPED] = true;
    tool.execute = guardedExecute;
  }

  // ------------------------------------------------------------ lifecycle & restart recovery

  function recoverFromDisk() {
    if (restored) return;
    restored = true;
    const saved = loadPersistedState();
    if (!saved) return;

    if (typeof saved.nextJobId === "number" && saved.nextJobId > nextJobId) nextJobId = saved.nextJobId;
    if (typeof saved.nextTimerId === "number" && saved.nextTimerId > nextTimerId) nextTimerId = saved.nextTimerId;

    if (Array.isArray(saved.pendingMessages)) {
      for (const m of saved.pendingMessages) {
        if (m && typeof m.customType === "string") pendingMessages.push(m);
      }
    }

    const now = Date.now();
    if (Array.isArray(saved.jobs)) {
      for (const j of saved.jobs) {
        if (!j || typeof j.id !== "string") continue;
        const job: BgJob = { ...j, controller: null };
        const needsNotice = job.status === "running" || (job.status === "interrupted" && !job.interruptedNotified);
        if (needsNotice) {
          job.status = "interrupted";
          job.finishedAt ??= now;
          job.error ??= "Interrupted by session/server restart";
          job.interruptedNotified = true;
          const elapsed = formatDuration(job.finishedAt - job.startedAt);
          const titleTag = job.label ? `${job.tool} — ${job.label}` : job.tool;
          const parts = [
            `[Background job ${job.id} (${titleTag}) was interrupted by a session/server restart after ${elapsed}]`,
          ];
          if (job.argsSummary) parts.push(`Args: ${job.argsSummary}`);
          if (job.outputFile) parts.push(`Output file: ${job.outputFile}`);
          if (job.output?.trim()) parts.push(`Last captured output:\n${clipTail(job.output.trim(), 4000)}`);
          pendingMessages.push({
            customType: BG_MESSAGE,
            content: parts.join("\n\n"),
            display: true,
            details: {
              jobId: job.id,
              tool: job.tool,
              label: job.label,
              status: "interrupted",
              promoted: job.promoted,
              durationMs: job.finishedAt - job.startedAt,
              outputFile: job.outputFile,
            },
          });
        }
        jobs.set(job.id, job);
      }
    }

    if (Array.isArray(saved.timers)) {
      for (const t of saved.timers) {
        if (!t || typeof t.id !== "string") continue;
        const timer: AgentTimer = { ...t, handle: null };
        timers.set(timer.id, timer);
        if (timer.status === "active") {
          if (timer.fireAt <= now) {
            fireTimer(timer, true);
          } else {
            scheduleTimer(timer);
          }
        }
      }
    }
  }

  pi.on("session_start", async (_e, ctx) => {
    shuttingDown = false;
    compacting = false;
    lastCtx = ctx;
    recoverFromDisk();
    updateUiAndLive(true);
    if (pendingMessages.length > 0 && !flushHandle) {
      flushHandle = setTimeout(() => flushPendingMessages(), 50);
    }
  });

  // Never race pi.sendMessage with context compaction.
  pi.on("session_before_compact", async () => {
    compacting = true;
  });

  pi.on("session_compact", async () => {
    compacting = false;
    if (pendingMessages.length > 0 && !flushHandle) {
      flushHandle = setTimeout(() => flushPendingMessages(), 0);
    }
  });

  pi.on("session_compact_failed", async () => {
    compacting = false;
    if (pendingMessages.length > 0 && !flushHandle) {
      flushHandle = setTimeout(() => flushPendingMessages(), 0);
    }
  });

  pi.on("session_shutdown", async () => {
    shuttingDown = true;
    if (liveTimer) {
      clearTimeout(liveTimer);
      liveTimer = null;
    }
    if (flushHandle) {
      clearTimeout(flushHandle);
      flushHandle = null;
    }
    // Keep active timers as "active" on disk so they resume (or fire if overdue) after restart.
    for (const t of timers.values()) {
      if (t.handle) {
        clearTimeout(t.handle);
        t.handle = null;
      }
    }
    // Mark in-flight jobs as interrupted (not cancelled) so the next start notifies the agent.
    for (const j of jobs.values()) {
      if (j.status === "running") {
        j.status = "interrupted";
        j.finishedAt = Date.now();
        j.error = "Interrupted by session/server restart";
        j.interruptedNotified = false;
        j.controller?.abort(new Error("Session stopped"));
        j.controller = null;
      }
    }
    saveState();
  });

  pi.on("before_agent_start", async (event, ctx) => {
    lastCtx = ctx;
    const running = activeJobs();
    const pending = activeTimers();
    const sections = event.systemPromptOptions.sections;
    if (running.length || pending.length) {
      const lines: string[] = [];
      if (running.length) {
        lines.push("Running background jobs (you will automatically receive a message when each finishes):");
        for (const j of running) {
          const desc = j.label ? `${j.tool} (${j.label})` : j.argsSummary ? `${j.tool}: ${j.argsSummary}` : j.tool;
          lines.push(`- ${j.id}: ${desc} — running for ${formatDuration(Date.now() - j.startedAt)}`);
        }
      }
      if (pending.length) {
        lines.push("Active one-shot timers you set (non-blocking hooks, persisted across restarts):");
        for (const t of pending) {
          const left = formatDuration(Math.max(0, t.fireAt - Date.now()));
          const preview = t.message.length > 80 ? t.message.slice(0, 77) + "..." : t.message;
          lines.push(`- ${t.id}${t.label ? ` (${t.label})` : ""}: fires in ~${left} (at ${utcStamp(t.fireAt)}) — "${preview}"`);
        }
      }
      sections.background_tasks = lines.join("\n");
    } else {
      delete sections.background_tasks;
    }
  });

  // ------------------------------------------------------------ TUI message renderers

  pi.registerMessageRenderer(BG_MESSAGE, (message, options, theme) => {
    const d = (message.details ?? {}) as { jobId?: string; tool?: string; label?: string; status?: string; durationMs?: number };
    const text = typeof message.content === "string"
      ? message.content
      : Array.isArray(message.content)
        ? message.content.filter((b: any) => b?.type === "text").map((b: any) => b.text || "").join("\n")
        : "";
    const body = text.includes("\n\n") ? text.split("\n\n").slice(1).join("\n\n") : text;
    const isBad = d.status === "failed" || d.status === "interrupted";
    const iconChar = d.status === "failed" ? "✗" : d.status === "interrupted" ? "!" : "✓";
    const head = `${iconChar} Background job ${d.jobId ?? "?"} (${d.tool ?? "tool"}${d.label ? ` — ${d.label}` : ""})`;
    const dur = typeof d.durationMs === "number" ? ` ${theme.fg("dim", `(${formatDuration(d.durationMs)})`)}` : "";
    return new Text(`${theme.fg(isBad ? "error" : "accent", head)}${dur}\n${body}`, options.outputPad, 0);
  });

  pi.registerMessageRenderer(TIMER_MESSAGE, (message, options, theme) => {
    const d = (message.details ?? {}) as { timerId?: string; label?: string; delaySec?: number };
    const text = typeof message.content === "string" ? message.content : "";
    const body = text.includes("\n\n") ? text.split("\n\n").slice(1).join("\n\n") : text;
    const head = `⏱ Agent timer ${d.timerId ?? "?"}${d.label ? ` (${d.label})` : ""}`;
    const info = typeof d.delaySec === "number" ? ` ${theme.fg("dim", `(after ${formatDelayLabel(d.delaySec)})`)}` : "";
    return new Text(`${theme.fg("accent", head)}${info}\n${body}`, options.outputPad, 0);
  });

  // ------------------------------------------------------------ background job tools

  const bgNamespace = {
    name: "background",
    description: "Run any tool in the background and inspect or cancel background jobs",
  };

  pi.registerTool({
    name: "bg_run",
    label: "Run tool in background",
    description:
      "Start any tool (bash, drive_download, drive_upload, exa_search, Colab MCP tools, etc.) in the background as a non-blocking hook. "
      + "Returns a job id immediately; when the tool finishes (or fails), its output is automatically delivered to you as a message (waking you if idle). "
      + `Use bg_run for long jobs instead of blocking. Note: any tool call that runs longer than ${Math.round(MAX_BLOCKING_SEC)} seconds is also automatically moved to the background.`,
    promptSnippet: "Run any tool in the background (non-blocking; notifies you on completion)",
    promptGuidelines: [
      "Keep short tool calls blocking, and run long jobs (builds, tests, training, large Drive downloads/uploads, slow Colab runs, etc.) as non-blocking hooks with bg_run — it works with any tool.",
      `Nothing can block for more than ${Math.round(MAX_BLOCKING_SEC)} seconds: any foreground tool still running after ${Math.round(MAX_BLOCKING_SEC)} seconds is automatically moved to the background and notifies you when it finishes.`,
    ],
    namespace: bgNamespace,
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: true },
    reachesTools: (input) => (typeof input?.tool === "string" ? [input.tool] : "all"),
    prepareLoadout(loadout) {
      for (const tool of loadout.registered as unknown as AnyTool[]) {
        wrapTool(tool);
      }
      return undefined;
    },
    parameters: Type.Object({
      tool: Type.String({ description: "Exact name of the tool to run in the background (e.g. bash, drive_download, drive_upload, exa_search, or an MCP tool)" }),
      args: Type.Optional(Type.Record(Type.String(), Type.Unknown(), { description: "Arguments object for the target tool, matching its normal parameter schema" })),
      label: Type.Optional(Type.String({ description: "Optional short label to recognize this job" })),
    }),
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      lastCtx = ctx;
      const toolName = params.tool.trim();
      if (!toolName) throw new Error("Give the name of the tool to run in the background");
      if (CONTROL_TOOLS.has(toolName)) {
        throw new Error(`"${toolName}" is already non-blocking; call it directly instead of via bg_run`);
      }

      const target = registry.get(toolName) ?? (ctx.tools.find((t) => t.name === toolName) as unknown as AnyTool | undefined);
      if (!target) {
        const available = [...registry.keys()].filter((n) => !CONTROL_TOOLS.has(n)).sort();
        throw new Error(`No tool named "${toolName}" is available. Available tools: ${available.join(", ")}`);
      }
      const info = pi.getAllTools().find((t) => t.name === toolName);
      if (info?.exposure === "hidden") {
        throw new Error(`Tool "${toolName}" is hidden and cannot be run`);
      }

      const rawArgs = params.args ?? {};
      const prepared = target.prepareArguments ? target.prepareArguments(rawArgs) : rawArgs;
      const validated = validateToolArguments(target as any, {
        type: "toolCall",
        id: "bgcall:validate",
        name: target.name,
        arguments: prepared,
      });

      const id = `bg-${nextJobId++}`;
      const bgCallId = `bgcall:${id}`;

      const rawExecute = rawExecutors.get(target) ?? target.execute;
      const bgController = new AbortController();
      const now = Date.now();
      const label = params.label?.trim() || null;

      const job: BgJob = {
        id,
        tool: target.name,
        label,
        argsSummary: summarizeArgs(target.name, validated),
        status: "running",
        promoted: false,
        startedAt: now,
        backgroundedAt: now,
        finishedAt: null,
        controller: bgController,
        output: "",
        finalText: null,
        outputFile: null,
        error: null,
      };
      jobs.set(id, job);
      updateUiAndLive(true);

      const onBgUpdate = (partialResult: AgentToolResult<any>) => {
        const txt = extractText(partialResult);
        if (txt) {
          job.output = clipTail(txt, KEEP_LIVE_OUTPUT);
          updateUiAndLive(false);
        }
      };

      // Pass undefined for ctx so wrapToolDefinition creates a fresh ExtensionToolContext bound to bgController.signal.
      Promise.resolve()
        .then(() => rawExecute(bgCallId, validated, bgController.signal, onBgUpdate, undefined))
        .then(
          (result) => void finalizeJob(job, { ok: true, result }),
          (error) => void finalizeJob(job, { ok: false, error }),
        );

      return {
        content: [{
          type: "text",
          text:
            `Started background job ${id} (${target.name}${label ? ` — ${label}` : ""}). `
            + `You will automatically receive a message when it finishes. `
            + `Use bg_status (id: "${id}") to check progress or bg_cancel (id: "${id}") to stop it.`,
        }],
        details: { jobId: id, tool: target.name, label },
      };
    },
  });

  pi.registerTool({
    name: "bg_list",
    label: "List background jobs",
    description: "List running and past background jobs in this session.",
    promptSnippet: "List running and past background jobs",
    namespace: bgNamespace,
    annotations: { readOnlyHint: true, openWorldHint: false },
    parameters: Type.Object({}),
    async execute(_id, _p, _signal, _update, ctx) {
      lastCtx = ctx;
      const all = [...jobs.values()];
      if (!all.length) {
        return { content: [{ type: "text", text: "No background jobs in this session." }], details: { count: 0 } };
      }
      const lines = all.map((j) => {
        const elapsed = formatDuration((j.finishedAt ?? Date.now()) - j.startedAt);
        const desc = j.label ? `${j.tool} — ${j.label}` : j.argsSummary ? `${j.tool}: ${j.argsSummary}` : j.tool;
        const extra = [
          j.status,
          elapsed,
          j.promoted ? "auto-backgrounded" : null,
          j.outputFile ? `full output: ${j.outputFile}` : null,
        ].filter(Boolean).join(", ");
        return `- ${j.id}: ${desc} (${extra})`;
      });
      return {
        content: [{ type: "text", text: lines.join("\n") }],
        details: { count: all.length, running: activeJobs().length },
      };
    },
  });

  pi.registerTool({
    name: "bg_status",
    label: "Background job status",
    description: "Check the status and latest/final output of a background job by its id.",
    promptSnippet: "Check status and output of a background job",
    namespace: bgNamespace,
    annotations: { readOnlyHint: true, openWorldHint: false },
    parameters: Type.Object({
      id: Type.String({ description: "Background job id (e.g. bg-1)" }),
    }),
    async execute(_id, p, _signal, _update, ctx) {
      lastCtx = ctx;
      const job = jobs.get(p.id.trim());
      if (!job) throw new Error(`No background job "${p.id}"`);
      const elapsed = formatDuration((job.finishedAt ?? Date.now()) - job.startedAt);
      const lines = [
        `Job: ${job.id}`,
        `Tool: ${job.tool}${job.label ? ` (${job.label})` : ""}`,
        `Status: ${job.status}${job.promoted ? " (auto-backgrounded after blocking limit)" : ""}`,
        `Elapsed: ${elapsed} (started ${utcStamp(job.startedAt)})`,
      ];
      if (job.argsSummary) lines.push(`Args: ${job.argsSummary}`);
      if (job.outputFile) lines.push(`Full output file: ${job.outputFile}`);
      if (job.error) lines.push(`Error: ${job.error}`);
      const out = job.finalText ?? job.output;
      if (out.trim()) lines.push("", "Output:", clipTail(out.trim(), 8000));
      return {
        content: [{ type: "text", text: lines.join("\n") }],
        details: { jobId: job.id, status: job.status, outputFile: job.outputFile },
      };
    },
  });

  pi.registerTool({
    name: "bg_cancel",
    label: "Cancel background job",
    description: "Cancel a running background job by its id (aborts the tool and terminates any subprocess tree).",
    promptSnippet: "Cancel a running background job",
    namespace: bgNamespace,
    annotations: { readOnlyHint: false, destructiveHint: true, openWorldHint: false },
    parameters: Type.Object({
      id: Type.String({ description: "Background job id (e.g. bg-1)" }),
    }),
    async execute(_id, p, _signal, _update, ctx) {
      lastCtx = ctx;
      const job = jobs.get(p.id.trim());
      if (!job) throw new Error(`No background job "${p.id}"`);
      if (job.status !== "running") {
        return {
          content: [{ type: "text", text: `Background job ${job.id} is already ${job.status}.` }],
          details: { jobId: job.id, status: job.status },
        };
      }
      job.status = "cancelled";
      job.finishedAt = Date.now();
      job.controller?.abort(new Error(`Cancelled background job ${job.id}`));
      job.controller = null;
      updateUiAndLive(true);
      return {
        content: [{ type: "text", text: `Cancelled background job ${job.id} (${job.tool}).` }],
        details: { jobId: job.id, status: job.status },
      };
    },
  });

  // ------------------------------------------------------------ one-shot agent timers

  const timerNamespace = {
    name: "timers",
    description: "One-shot non-blocking self-timers (hooks) that wake you after a delay",
  };

  pi.registerTool({
    name: "timer_set",
    label: "Set one-shot timer",
    description:
      "Schedule a one-shot, non-blocking timer hook that delivers a reminder message to you after the given delay (waking you if idle, or steering at your next step if working). "
      + "Timers never repeat, persist across session/server restarts, and must be between 1 minute and 2 hours (120 minutes). Use this instead of sleeping when waiting to check back later.",
    promptSnippet: "Set a non-blocking one-shot timer (1 min to 2 h) to wake yourself later",
    promptGuidelines: [
      "Never block with long `sleep` commands. When you need to wait and check back later (1 minute to 2 hours), set a non-blocking one-shot hook with `timer_set` and end your turn.",
    ],
    namespace: timerNamespace,
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: false },
    parameters: Type.Object({
      minutes: Type.Number({ description: "Delay in minutes before firing (minimum 1 minute, maximum 120 minutes / 2 hours)" }),
      message: Type.String({ description: "The reminder or instructions to deliver when the timer fires" }),
      label: Type.Optional(Type.String({ description: "Optional short label for this timer" })),
    }),
    async execute(_id, p, _signal, _update, ctx) {
      lastCtx = ctx;
      const message = p.message.trim();
      if (!message) throw new Error("A timer needs a non-empty message");
      if (message.length > MAX_TIMER_MESSAGE) {
        throw new Error(`Timer message can be at most ${MAX_TIMER_MESSAGE} characters`);
      }
      const delaySec = p.minutes * 60;
      if (!Number.isFinite(delaySec) || delaySec < TIMER_MIN_SEC || delaySec > TIMER_MAX_SEC) {
        throw new Error(
          `Timer delay must be between ${formatDelayLabel(TIMER_MIN_SEC)} and ${formatDelayLabel(TIMER_MAX_SEC)}`,
        );
      }

      const id = `timer-${nextTimerId++}`;
      const now = Date.now();
      const delayMs = Math.round(delaySec * 1000);
      const fireAt = now + delayMs;
      const label = p.label?.trim() || null;

      const timer: AgentTimer = {
        id,
        label,
        message,
        delaySec,
        createdAt: now,
        fireAt,
        firedAt: null,
        status: "active",
        handle: null,
      };

      timers.set(id, timer);
      scheduleTimer(timer);
      updateUiAndLive(true);

      return {
        content: [{
          type: "text",
          text:
            `Timer ${id}${label ? ` (${label})` : ""} set: will fire once in ${formatDelayLabel(delaySec)} (at ${utcStamp(fireAt)}). `
            + `This is a non-blocking one-shot hook (persisted across restarts); you can finish your turn or continue working, and cancel it anytime with timer_cancel (id: "${id}").`,
        }],
        details: { timerId: id, label, delaySec, fireAt },
      };
    },
  });

  pi.registerTool({
    name: "timer_list",
    label: "List agent timers",
    description: "List active and past agent timers in this session.",
    promptSnippet: "List active and past agent timers",
    namespace: timerNamespace,
    annotations: { readOnlyHint: true, openWorldHint: false },
    parameters: Type.Object({}),
    async execute(_id, _p, _signal, _update, ctx) {
      lastCtx = ctx;
      const all = [...timers.values()];
      if (!all.length) {
        return { content: [{ type: "text", text: "No timers set in this session." }], details: { count: 0 } };
      }
      const lines = all.map((t) => {
        const preview = t.message.length > 100 ? t.message.slice(0, 97) + "..." : t.message;
        const when = t.status === "active"
          ? `fires in ${formatDuration(Math.max(0, t.fireAt - Date.now()))} (at ${utcStamp(t.fireAt)})`
          : t.status === "fired" && t.firedAt
            ? `fired at ${utcStamp(t.firedAt)}`
            : t.status;
        return `- ${t.id}${t.label ? ` (${t.label})` : ""}: ${when} — "${preview}"`;
      });
      return {
        content: [{ type: "text", text: lines.join("\n") }],
        details: { count: all.length, active: activeTimers().length },
      };
    },
  });

  pi.registerTool({
    name: "timer_cancel",
    label: "Cancel agent timer",
    description: "Cancel an active agent timer by its id before it fires.",
    promptSnippet: "Cancel an active agent timer",
    namespace: timerNamespace,
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: false },
    parameters: Type.Object({
      id: Type.String({ description: "Timer id (e.g. timer-1)" }),
    }),
    async execute(_id, p, _signal, _update, ctx) {
      lastCtx = ctx;
      const timer = timers.get(p.id.trim());
      if (!timer) throw new Error(`No timer "${p.id}"`);
      if (timer.status !== "active") {
        return {
          content: [{ type: "text", text: `Timer ${timer.id} is already ${timer.status}.` }],
          details: { timerId: timer.id, status: timer.status },
        };
      }
      if (timer.handle) {
        clearTimeout(timer.handle);
        timer.handle = null;
      }
      timer.status = "cancelled";
      updateUiAndLive(true);
      return {
        content: [{ type: "text", text: `Cancelled timer ${timer.id}.` }],
        details: { timerId: timer.id, status: timer.status },
      };
    },
  });
}
