// Jardin's Google tools for pi's code sessions: Google Drive (tools of its own) and Colab (Google's
// MCP server), for the sessions you switched them on for (JARDIN_GOOGLE: "drive,colab").
//
// Jardin keeps the Google sign-ins. This extension only ever has short-lived access tokens, which
// it asks Jardin for over the session's own socket ($JARDIN_GOOGLE_SOCK, mounted read-only in this
// sandbox alone) when a call needs one, and keeps in memory: never in a file, never in a message.
// It sends no messages and types nothing into pi, so what the agent receives is still only yours.
//
// - Colab: Google's MCP server (https://colaboratory.googleapis.com/mcp), registered with
//   pi.registerMcpServer and `auth: { provider }`: pi asks the provider for the token on every
//   call, so a renewed token applies without reconnecting. The provider has no models and no
//   login; its credential is whatever Jardin hands out.
// - Drive: tools registered with pi.registerTool, in the `drive` namespace. With a read-only
//   sign-in, only the tools that read.
import { createReadStream, createWriteStream } from "node:fs";
import { lstat, mkdir, mkdtemp, rename, rm, stat, writeFile } from "node:fs/promises";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { basename, dirname, extname, join, resolve } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { StringEnum } from "@earendil-works/pi-ai";
import { createProvider, openAICompletionsApi } from "@earendil-works/pi-ai/compat";
import {
  DEFAULT_MAX_BYTES,
  DEFAULT_MAX_LINES,
  type ExtensionAPI,
  formatSize,
  truncateHead,
  withFileMutationQueue,
} from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

const SOCK = process.env.JARDIN_GOOGLE_SOCK ?? "";
const ON = new Set((process.env.JARDIN_GOOGLE ?? "").split(",").map((s) => s.trim()).filter(Boolean));
// What the Drive sign-in allows: full, app-files (drive.file), read-only, metadata.
const DRIVE_ACCESS = process.env.JARDIN_GOOGLE_DRIVE_ACCESS ?? "";
// Where requests go: Google, except in Jardin's own tests. A session's environment is set by
// Jardin's sandbox launcher alone (it starts from an empty one), which never sets these.
const API = (process.env.JARDIN_TEST_GOOGLE_API ?? "https://www.googleapis.com").replace(/\/+$/, "");
const COLAB_MCP = process.env.JARDIN_TEST_COLAB_MCP ?? "https://colaboratory.googleapis.com/mcp";
const COLAB_PROVIDER = "jardin-colab";

type Service = "drive" | "colab";

// ------------------------------------------------------------ access tokens from Jardin

/** Tokens in memory, renewed two minutes before they expire. */
const tokens = new Map<Service, { token: string; until: number }>();
const asking = new Map<Service, Promise<string>>();

/** One GET to Jardin over the session's socket; its JSON, or an error with what Jardin said. */
function askJardin(path: string): Promise<any> {
  return new Promise((done, fail) => {
    if (!SOCK) return fail(new Error("This session has no Google access from Jardin"));
    const req = request({ socketPath: SOCK, path, method: "GET", headers: { host: "jardin" }, timeout: 60_000 }, (res) => {
      const parts: Buffer[] = [];
      let size = 0;
      res.on("data", (c: Buffer) => {
        size += c.length;
        if (size > 64 * 1024) req.destroy(new Error("Jardin's answer was too long"));
        else parts.push(c);
      });
      res.on("end", () => {
        let body: any = null;
        try { body = JSON.parse(Buffer.concat(parts).toString("utf8")); } catch { /* reported below */ }
        if (res.statusCode === 200 && body) done(body);
        else fail(new Error(typeof body?.detail === "string" ? body.detail : `Jardin answered ${res.statusCode}`));
      });
      res.on("error", fail);
    });
    req.on("timeout", () => req.destroy(new Error("Jardin didn't answer in time")));
    req.on("error", fail);
    req.end();
  });
}

/** An access token for a service this session has; `renew` after Google refused the last one.
 *  Callers asking at once share one request to Jardin; `signal` only stops this caller waiting. */
async function accessToken(service: Service, signal?: AbortSignal, renew = false): Promise<string> {
  const t = tokens.get(service);
  if (t && !renew && t.until - Date.now() > 120_000) return t.token;
  let p = asking.get(service);
  if (!p) {
    p = askJardin(`/v1/token/${service}`).then((body) => {
      if (typeof body.access_token !== "string" || typeof body.expires_at !== "number") {
        throw new Error("Jardin's answer had no access token");
      }
      tokens.set(service, { token: body.access_token, until: body.expires_at * 1000 });
      return body.access_token as string;
    }).finally(() => asking.delete(service));
    asking.set(service, p);
  }
  if (!signal) return p;
  signal.throwIfAborted();
  return new Promise<string>((done, fail) => {
    const stop = () => fail(signal.reason);
    signal.addEventListener("abort", stop, { once: true });
    p.then(done, fail).finally(() => signal.removeEventListener("abort", stop));
  });
}

// ------------------------------------------------------------ Drive's API

const FOLDER = "application/vnd.google-apps.folder";
const FIELDS = "id,name,mimeType,size,modifiedTime,parents,webViewLink,shortcutDetails";

type DriveFile = {
  id: string; name: string; mimeType: string; size?: string; modifiedTime?: string;
  parents?: string[]; webViewLink?: string; shortcutDetails?: { targetId?: string; targetMimeType?: string };
};

/** A request to Drive with this session's token; once more with a renewed token after a 401. */
async function drive(path: string, init: RequestInit & { headers?: Record<string, string> }, signal?: AbortSignal): Promise<Response> {
  for (let attempt = 0; ; attempt++) {
    const token = await accessToken("drive", signal, attempt > 0);
    const res = await fetch(`${API}${path}`, { ...init, headers: { ...init.headers, authorization: `Bearer ${token}` }, signal });
    if (res.status === 401 && attempt === 0) {
      await res.body?.cancel();
      continue;
    }
    return res;
  }
}

async function driveError(res: Response): Promise<Error> {
  let said = "";
  try { said = (await res.json())?.error?.message ?? ""; } catch { /* not JSON */ }
  const hint = res.status === 403 && /insufficient|scope/i.test(said)
    ? " The Google sign-in Jardin has for Drive doesn't allow this." : "";
  return new Error(`Google Drive: ${said || res.statusText} (${res.status}).${hint}`);
}

async function driveJson(path: string, init: RequestInit & { headers?: Record<string, string> }, signal?: AbortSignal): Promise<any> {
  const res = await drive(path, init, signal);
  if (!res.ok) throw await driveError(res);
  return res.json();
}

const ALL_DRIVES = "supportsAllDrives=true";

/** A file id from an id or a Drive/Docs link. */
function fileId(s: string): string {
  const t = s.trim();
  if (t === "root") return t;
  const m = t.match(/\/(?:d|folders)\/([A-Za-z0-9_-]{10,})/) ?? t.match(/[?&]id=([A-Za-z0-9_-]{10,})/);
  const id = m ? m[1] : t;
  if (!/^[A-Za-z0-9_-]{10,200}$/.test(id)) throw new Error(`Not a Drive file id or link: ${s}`);
  return id;
}

/** A value inside a Drive query's quotes. */
const q = (s: string) => s.replace(/\\/g, "\\\\").replace(/'/g, "\\'");

async function metadata(id: string, signal?: AbortSignal): Promise<DriveFile> {
  const f: DriveFile = await driveJson(`/drive/v3/files/${encodeURIComponent(id)}?fields=${FIELDS}&${ALL_DRIVES}`, {}, signal);
  // A shortcut stands for its target.
  if (f.mimeType === "application/vnd.google-apps.shortcut" && f.shortcutDetails?.targetId) {
    return metadata(f.shortcutDetails.targetId, signal);
  }
  return f;
}

const KIND: Record<string, string> = {
  [FOLDER]: "folder",
  "application/vnd.google-apps.document": "Google Doc",
  "application/vnd.google-apps.spreadsheet": "Google Sheet",
  "application/vnd.google-apps.presentation": "Google Slides",
  "application/vnd.google-apps.drawing": "Google Drawing",
  "application/vnd.google-apps.form": "Google Form",
  "application/vnd.google-apps.shortcut": "shortcut",
  "application/pdf": "PDF",
};

function line(f: DriveFile): string {
  const kind = KIND[f.mimeType] ?? f.mimeType;
  const size = f.size ? `, ${formatSize(Number(f.size))}` : "";
  const when = f.modifiedTime ? `, modified ${f.modifiedTime.slice(0, 10)}` : "";
  return `- ${f.name}${f.mimeType === FOLDER ? "/" : ""}  (${kind}${size}${when})  id: ${f.id}`;
}

async function list(query: string, opts: { limit?: number; page?: string; orderBy?: string }, signal?: AbortSignal) {
  const p = new URLSearchParams({
    q: query,
    fields: `nextPageToken,files(${FIELDS})`,
    pageSize: String(Math.min(Math.max(opts.limit ?? 25, 1), 100)),
    supportsAllDrives: "true",
    includeItemsFromAllDrives: "true",
  });
  if (opts.page) p.set("pageToken", opts.page);
  if (opts.orderBy) p.set("orderBy", opts.orderBy);
  const r = await driveJson(`/drive/v3/files?${p}`, {}, signal);
  const files: DriveFile[] = r.files ?? [];
  const text = files.length
    ? files.map(line).join("\n") + (r.nextPageToken ? `\n\nMore: call again with page "${r.nextPageToken}".` : "")
    : "Nothing found.";
  return { text, files, next: r.nextPageToken as string | undefined };
}

// How a Google Docs/Sheets/Slides/Drawing file is exported, by format.
const EXPORTS: Record<string, Record<string, string>> = {
  "application/vnd.google-apps.document": {
    md: "text/markdown", txt: "text/plain", html: "text/html", pdf: "application/pdf",
    docx: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    odt: "application/vnd.oasis.opendocument.text", rtf: "application/rtf", epub: "application/epub+zip",
  },
  "application/vnd.google-apps.spreadsheet": {
    csv: "text/csv", tsv: "text/tab-separated-values", pdf: "application/pdf",
    xlsx: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ods: "application/x-vnd.oasis.opendocument.spreadsheet",
  },
  "application/vnd.google-apps.presentation": {
    txt: "text/plain", pdf: "application/pdf",
    pptx: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    odp: "application/vnd.oasis.opendocument.presentation",
  },
  "application/vnd.google-apps.drawing": { png: "image/png", jpg: "image/jpeg", svg: "image/svg+xml", pdf: "application/pdf" },
};
const DEFAULT_EXPORT: Record<string, string> = {
  "application/vnd.google-apps.document": "docx",
  "application/vnd.google-apps.spreadsheet": "xlsx",
  "application/vnd.google-apps.presentation": "pptx",
  "application/vnd.google-apps.drawing": "png",
};
// What drive_read reads a Google file as, by default.
const READ_AS: Record<string, string> = {
  "application/vnd.google-apps.document": "md",
  "application/vnd.google-apps.spreadsheet": "csv",
  "application/vnd.google-apps.presentation": "txt",
};

/** The file's contents as Drive serves them: exported (Google files) or as stored. */
async function contents(f: DriveFile, format: string | undefined, signal?: AbortSignal): Promise<{ res: Response; format?: string }> {
  if (f.mimeType === FOLDER) throw new Error(`${f.name} is a folder: list it with drive_list`);
  const exports = EXPORTS[f.mimeType];
  if (f.mimeType.startsWith("application/vnd.google-apps.") && !exports) {
    throw new Error(`${f.name} is a ${KIND[f.mimeType] ?? f.mimeType}, which Drive can't export`);
  }
  let res: Response;
  if (exports) {
    if (!format || !exports[format]) {
      throw new Error(`${f.name} can be exported as ${Object.keys(exports).join(", ")}${format ? `, not ${format}` : ""}`);
    }
    res = await drive(`/drive/v3/files/${encodeURIComponent(f.id)}/export?mimeType=${encodeURIComponent(exports[format])}`, {}, signal);
  } else {
    res = await drive(`/drive/v3/files/${encodeURIComponent(f.id)}?alt=media&${ALL_DRIVES}`, {}, signal);
  }
  if (!res.ok) throw await driveError(res);
  return { res, format };
}

const TEXT_TYPES = /^(text\/|application\/(json|xml|javascript|x-javascript|x-sh|x-python|x-yaml|yaml|toml|x-tex|sql|ld\+json|x-ndjson))/;
const IMAGE_TYPES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const MAX_READ = 20 * 1024 * 1024;
const MAX_IMAGE = 5 * 1024 * 1024;

/** A path as the agent gave it, in the session's working folder unless absolute. */
function local(cwd: string, p: string): string {
  return resolve(cwd, p.replace(/^@/, ""));
}

const MIME_BY_EXT: Record<string, string> = {
  ".txt": "text/plain", ".md": "text/markdown", ".csv": "text/csv", ".tsv": "text/tab-separated-values",
  ".html": "text/html", ".json": "application/json", ".pdf": "application/pdf", ".png": "image/png",
  ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".gif": "image/gif", ".webp": "image/webp", ".svg": "image/svg+xml",
  ".zip": "application/zip", ".ipynb": "application/x-ipynb+json", ".py": "text/x-python",
  ".docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  ".xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  ".pptx": "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  ".odt": "application/vnd.oasis.opendocument.text", ".ods": "application/vnd.oasis.opendocument.spreadsheet",
  ".odp": "application/vnd.oasis.opendocument.presentation", ".rtf": "application/rtf",
};
const CONVERT_TO: Record<string, string> = {
  ".docx": "document", ".doc": "document", ".odt": "document", ".rtf": "document", ".txt": "document", ".md": "document", ".html": "document",
  ".xlsx": "spreadsheet", ".xls": "spreadsheet", ".ods": "spreadsheet", ".csv": "spreadsheet", ".tsv": "spreadsheet",
  ".pptx": "presentation", ".ppt": "presentation", ".odp": "presentation",
};

// ------------------------------------------------------------ the extension

export default function (pi: ExtensionAPI) {
  if (!SOCK || ON.size === 0) return;
  pi.on("session_shutdown", async () => tokens.clear());

  if (ON.has("colab")) {
    // A provider whose only credential is Colab's access token from Jardin, for the MCP server's
    // `auth`. No models, no login: nothing else uses it.
    pi.registerProvider(createProvider({
      id: COLAB_PROVIDER,
      name: "Colab (access from Jardin)",
      auth: {
        apiKey: {
          name: "Colab access token from Jardin",
          async resolve({ signal }) {
            return { auth: { apiKey: await accessToken("colab", signal) }, source: "Jardin" };
          },
        },
      },
      models: [],
      api: openAICompletionsApi(),
    }));
    pi.registerMcpServer("colab", {
      url: COLAB_MCP,
      auth: { provider: COLAB_PROVIDER },
      exposure: "direct",
      timeout: 600,
      description: "Google Colab (Google's official MCP server): Colab runtimes, sessions on them, and running code there",
    });
  }

  if (!ON.has("drive")) return;
  const writes = DRIVE_ACCESS === "full" || DRIVE_ACCESS === "app-files";
  const namespace = {
    name: "drive",
    description: "Google Drive: your files, with access Jardin gives this session",
  };
  const readOnly = { readOnlyHint: true, openWorldHint: true };

  pi.registerTool({
    name: "drive_search",
    label: "Drive search",
    description: "Search Google Drive for files and folders by words in their name or contents, optionally in one folder or of one type. Returns names, types, sizes, dates and ids.",
    promptSnippet: "Search the user's Google Drive",
    promptGuidelines: [
      "Use drive_search to find files in the user's Google Drive, and drive_list to see a folder's contents; use the ids they return with drive_read and drive_download.",
    ],
    namespace,
    annotations: readOnly,
    parameters: Type.Object({
      text: Type.Optional(Type.String({ description: "Words to find in names or contents" })),
      folder: Type.Optional(Type.String({ description: "Only in this folder: its id or link" })),
      type: Type.Optional(StringEnum(["folder", "document", "spreadsheet", "presentation", "pdf", "image"] as const, { description: "Only files of this type" })),
      query: Type.Optional(Type.String({ description: "Advanced: a Drive query (Drive API `q` syntax), combined with the others" })),
      limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100, description: "At most this many (default 25)" })),
      page: Type.Optional(Type.String({ description: "The page token from an earlier search, for more results" })),
    }),
    async execute(_id, p, signal) {
      const parts = ["trashed = false"];
      if (p.text?.trim()) parts.push(`(name contains '${q(p.text.trim())}' or fullText contains '${q(p.text.trim())}')`);
      if (p.folder) parts.push(`'${fileId(p.folder)}' in parents`);
      const types: Record<string, string> = {
        folder: `mimeType = '${FOLDER}'`,
        document: "mimeType = 'application/vnd.google-apps.document'",
        spreadsheet: "mimeType = 'application/vnd.google-apps.spreadsheet'",
        presentation: "mimeType = 'application/vnd.google-apps.presentation'",
        pdf: "mimeType = 'application/pdf'",
        image: "mimeType contains 'image/'",
      };
      if (p.type) parts.push(types[p.type]);
      if (p.query?.trim()) parts.push(`(${p.query.trim()})`);
      // Drive can't sort a search of contents.
      const fullText = parts.some((x) => x.includes("fullText"));
      const r = await list(parts.join(" and "), { limit: p.limit, page: p.page, orderBy: fullText ? undefined : "modifiedTime desc" }, signal);
      return { content: [{ type: "text", text: r.text }], details: { count: r.files.length, next: r.next ?? null } };
    },
  });

  pi.registerTool({
    name: "drive_list",
    label: "Drive list",
    description: "List a Google Drive folder's files and folders (My Drive's top level when no folder is given), folders first.",
    promptSnippet: "List a folder in the user's Google Drive",
    namespace,
    annotations: readOnly,
    parameters: Type.Object({
      folder: Type.Optional(Type.String({ description: "The folder's id or link; My Drive when left out" })),
      limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100, description: "At most this many (default 50)" })),
      page: Type.Optional(Type.String({ description: "The page token from an earlier call, for more" })),
    }),
    async execute(_id, p, signal) {
      const folder = p.folder ? fileId(p.folder) : "root";
      const r = await list(`'${folder}' in parents and trashed = false`, { limit: p.limit ?? 50, page: p.page, orderBy: "folder,name" }, signal);
      return { content: [{ type: "text", text: r.text }], details: { count: r.files.length, next: r.next ?? null } };
    },
  });

  pi.registerTool({
    name: "drive_read",
    label: "Drive read",
    description: `Read a Google Drive file into the conversation: Google Docs as Markdown, Sheets as CSV (the first sheet), Slides as text, text files as they are, and PNG/JPEG/GIF/WebP images as images. Output is cut at ${DEFAULT_MAX_LINES} lines or ${formatSize(DEFAULT_MAX_BYTES)}; the whole text is then saved to a file named in the result. Other files (PDF, Office, archives): use drive_download.`,
    promptSnippet: "Read a Google Drive file (Docs, Sheets, Slides, text, images)",
    promptGuidelines: ["Use drive_download rather than drive_read for PDFs, Office files and other binary files, then work with the local copy."],
    namespace,
    annotations: readOnly,
    parameters: Type.Object({
      file: Type.String({ description: "The file's id or link" }),
      format: Type.Optional(StringEnum(["md", "txt", "html", "csv", "tsv"] as const, { description: "For Google files: what to read them as (Docs: md, txt, html; Sheets: csv, tsv; Slides: txt)" })),
    }),
    async execute(_id, p, signal) {
      const f = await metadata(fileId(p.file), signal);
      const google = f.mimeType.startsWith("application/vnd.google-apps.");
      if (!google && Number(f.size ?? 0) > MAX_READ) {
        throw new Error(`${f.name} is ${formatSize(Number(f.size))}: too big to read here, use drive_download`);
      }
      const head = `${f.name} (${KIND[f.mimeType] ?? f.mimeType}${f.size ? `, ${formatSize(Number(f.size))}` : ""}), id ${f.id}`;
      if (IMAGE_TYPES.has(f.mimeType)) {
        if (Number(f.size ?? 0) > MAX_IMAGE) throw new Error(`${f.name} is a large image: use drive_download`);
        const { res } = await contents(f, undefined, signal);
        const data = Buffer.from(await res.arrayBuffer()).toString("base64");
        return { content: [{ type: "text", text: head }, { type: "image", data, mimeType: f.mimeType }], details: { id: f.id, truncated: false, saved: null } };
      }
      if (!google && !TEXT_TYPES.test(f.mimeType)) {
        throw new Error(`${head} isn't text: use drive_download and work with the local copy`);
      }
      const { res } = await contents(f, google ? (p.format ?? READ_AS[f.mimeType]) : undefined, signal);
      const text = await res.text();
      const t = truncateHead(text, { maxLines: DEFAULT_MAX_LINES, maxBytes: DEFAULT_MAX_BYTES });
      let out = `${head}\n\n${t.content}`;
      let saved: string | null = null;
      if (t.truncated) {
        const dir = await mkdtemp(join(tmpdir(), "drive-"));
        saved = join(dir, `${f.id}.txt`);
        await writeFile(saved, text, { mode: 0o600 });
        out += `\n\n[Cut at ${t.outputLines} of ${t.totalLines} lines (${formatSize(t.outputBytes)} of ${formatSize(t.totalBytes)}). The whole text: ${saved}]`;
      }
      return { content: [{ type: "text", text: out }], details: { id: f.id, truncated: t.truncated, saved } };
    },
  });

  pi.registerTool({
    name: "drive_download",
    label: "Drive download",
    description: "Download a Google Drive file to a local path (relative to the working folder). Google Docs, Sheets, Slides and Drawings are exported: as `format`, else by the path's extension, else as docx, xlsx, pptx or png. An existing local file is replaced only with overwrite.",
    promptSnippet: "Download a Google Drive file to a local path",
    namespace,
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: true },
    parameters: Type.Object({
      file: Type.String({ description: "The file's id or link" }),
      path: Type.String({ description: "Where to save it" }),
      format: Type.Optional(Type.String({ description: "For Google files: pdf, docx, odt, rtf, txt, md, html, epub (Docs); xlsx, ods, csv, tsv, pdf (Sheets); pptx, odp, pdf, txt (Slides); png, jpg, svg, pdf (Drawings)" })),
      overwrite: Type.Optional(Type.Boolean({ description: "Replace a file already at path" })),
    }),
    async execute(_id, p, signal, _update, ctx) {
      const target = local(ctx.cwd, p.path);
      const f = await metadata(fileId(p.file), signal);
      const exports = EXPORTS[f.mimeType];
      const byExt = extname(target).slice(1).toLowerCase();
      const format = exports ? (p.format?.toLowerCase() ?? (exports[byExt] ? byExt : DEFAULT_EXPORT[f.mimeType])) : undefined;
      return withFileMutationQueue(target, async () => {
        const there = await lstat(target).catch(() => null);
        if (there?.isDirectory()) throw new Error(`${p.path} is a folder: give a file path`);
        if (there && !p.overwrite) throw new Error(`${p.path} exists: pass overwrite to replace it`);
        const { res } = await contents(f, format, signal);
        if (!res.body) throw new Error("Google Drive sent nothing");
        await mkdir(dirname(target), { recursive: true });
        const part = `${target}.part-${process.pid}-${Date.now()}`;
        try {
          await pipeline(Readable.fromWeb(res.body as any), createWriteStream(part, { mode: 0o644 }), { signal });
          await rename(part, target);
        } catch (e) {
          await rm(part, { force: true });
          throw e;
        }
        const size = (await stat(target)).size;
        return {
          content: [{ type: "text", text: `Saved ${f.name}${format ? ` as ${format}` : ""} to ${p.path} (${formatSize(size)})` }],
          details: { id: f.id, path: target, bytes: size },
        };
      });
    },
  });

  if (!writes) return;

  pi.registerTool({
    name: "drive_upload",
    label: "Drive upload",
    description: "Upload a local file to Google Drive: as a new file (in a folder, or My Drive), or as new contents of an existing Drive file (`replace`, which keeps its id, link and sharing). With convert, Office/text/CSV files become Google Docs, Sheets or Slides.",
    promptSnippet: "Upload a local file to the user's Google Drive",
    promptGuidelines: ["Use drive_upload with replace only when the user asked to update that Drive file; otherwise upload a new file."],
    namespace,
    annotations: { readOnlyHint: false, destructiveHint: true, openWorldHint: true },
    parameters: Type.Object({
      path: Type.String({ description: "The local file to upload" }),
      folder: Type.Optional(Type.String({ description: "For a new file: the folder's id or link (My Drive when left out)" })),
      name: Type.Optional(Type.String({ description: "Its name in Drive (the local name when left out)" })),
      replace: Type.Optional(Type.String({ description: "The id or link of a Drive file whose contents this replaces" })),
      convert: Type.Optional(Type.Boolean({ description: "For a new file: make it a Google Doc, Sheet or Slides" })),
    }),
    async execute(_id, p, signal, _update, ctx) {
      const source = local(ctx.cwd, p.path);
      const st = await stat(source).catch(() => null);
      if (!st?.isFile()) throw new Error(`${p.path} isn't a file`);
      const ext = extname(source).toLowerCase();
      const mime = MIME_BY_EXT[ext] ?? "application/octet-stream";
      const meta: Record<string, unknown> = {};
      if (p.name?.trim()) meta.name = p.name.trim();
      let path: string;
      let method: string;
      if (p.replace) {
        path = `/upload/drive/v3/files/${encodeURIComponent(fileId(p.replace))}`;
        method = "PATCH";
      } else {
        meta.name ??= basename(source);
        if (p.folder) meta.parents = [fileId(p.folder)];
        if (p.convert) {
          const kind = CONVERT_TO[ext];
          if (!kind) throw new Error(`A ${ext || "file without an extension"} can't be converted to a Google file`);
          meta.mimeType = `application/vnd.google-apps.${kind}`;
        }
        path = "/upload/drive/v3/files";
        method = "POST";
      }
      // A resumable upload: the session first (with the token), then the bytes to the session's
      // own address, which needs no token (so none goes anywhere but Google's API).
      const start = await drive(`${path}?uploadType=resumable&${ALL_DRIVES}&fields=${FIELDS}`, {
        method,
        headers: { "content-type": "application/json; charset=UTF-8", "x-upload-content-type": mime, "x-upload-content-length": String(st.size) },
        body: JSON.stringify(meta),
      }, signal);
      if (!start.ok) throw await driveError(start);
      await start.body?.cancel();
      const session = start.headers.get("location");
      if (!session || new URL(session).origin !== new URL(API).origin) throw new Error("Google Drive didn't start the upload");
      const put = await fetch(session, {
        method: "PUT",
        headers: { "content-type": mime, "content-length": String(st.size) },
        body: Readable.toWeb(createReadStream(source)) as any,
        duplex: "half",
        signal,
      } as RequestInit);
      if (!put.ok) throw await driveError(put);
      const f: DriveFile = await put.json();
      return {
        content: [{ type: "text", text: `${p.replace ? "Replaced the contents of" : "Uploaded"} ${f.name} (${formatSize(st.size)}): id ${f.id}${f.webViewLink ? `, ${f.webViewLink}` : ""}` }],
        details: { id: f.id, link: f.webViewLink ?? null, replaced: Boolean(p.replace) },
      };
    },
  });

  pi.registerTool({
    name: "drive_create_folder",
    label: "Drive new folder",
    description: "Make a folder in Google Drive (in a folder, or My Drive).",
    promptSnippet: "Make a folder in the user's Google Drive",
    namespace,
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: true },
    parameters: Type.Object({
      name: Type.String({ description: "The folder's name" }),
      parent: Type.Optional(Type.String({ description: "The folder to make it in: its id or link (My Drive when left out)" })),
    }),
    async execute(_id, p, signal) {
      const meta: Record<string, unknown> = { name: p.name.trim(), mimeType: FOLDER };
      if (!meta.name) throw new Error("The folder needs a name");
      if (p.parent) meta.parents = [fileId(p.parent)];
      const f: DriveFile = await driveJson(`/drive/v3/files?${ALL_DRIVES}&fields=${FIELDS}`, {
        method: "POST",
        headers: { "content-type": "application/json; charset=UTF-8" },
        body: JSON.stringify(meta),
      }, signal);
      return { content: [{ type: "text", text: `Made the folder ${f.name}: id ${f.id}` }], details: { id: f.id } };
    },
  });
}
