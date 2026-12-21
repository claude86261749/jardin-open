// Jardin's Exa Lite web search for pi code sessions (Exa Search API, `type: "lite"`).
//
// The key comes from the session's EXA_API_KEY (the server passes its own EXA_API_KEY into the
// sandbox). Without one, the extension adds nothing: pi has no search tool that would always fail.
// It sends no messages and types nothing into pi, so what the agent receives is still only yours.
//
// Requests go to api.exa.ai, except in Jardin's own tests (JARDIN_TEST_EXA_API, which the
// sandbox launcher never passes in).
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

const API = (process.env.JARDIN_TEST_EXA_API ?? "https://api.exa.ai").replace(/\/+$/, "");
const KEY = process.env.EXA_API_KEY?.trim() ?? "";

type ExaResult = {
  title?: string | null;
  url?: string;
  publishedDate?: string | null;
  highlights?: string[] | null;
  text?: string | null;
};

function describe(r: ExaResult, n: number): string {
  const lines = [`${n}. ${r.title?.trim() || "(untitled)"}`, `   ${r.url ?? ""}`];
  if (r.publishedDate) lines.push(`   Published: ${r.publishedDate}`);
  const excerpts = (r.highlights?.length ? r.highlights : r.text ? [r.text] : [])
    .map((x) => x.trim())
    .filter(Boolean);
  for (const x of excerpts) lines.push(`   ${x.replace(/\n{3,}/g, "\n\n")}`);
  return lines.join("\n");
}

export default function (pi: ExtensionAPI) {
  if (!KEY) return;

  pi.registerTool({
    name: "exa_search",
    label: "Exa search",
    description: "Search the web with Exa (Lite: fast, low-cost, cached page highlights). Use it for current information, news, facts, documentation and pages on any topic. Returns ranked results with titles, URLs, publication dates and query-relevant highlights.",
    promptSnippet: "Search the web with Exa",
    promptGuidelines: [
      "Use exa_search with a natural-language description of the page or answer you want, not just keywords.",
      "Search results include highlights; fetch a URL with bash/curl only when the highlights are not enough.",
    ],
    namespace: { name: "exa", description: "Exa web search" },
    annotations: { readOnlyHint: true, openWorldHint: true },
    parameters: Type.Object({
      query: Type.String({ description: "Natural-language search query (describe the page or facts you want)" }),
      numResults: Type.Optional(Type.Integer({ minimum: 1, maximum: 100, description: "How many results (default 5; results above 10 cost extra on Lite)" })),
      includeDomains: Type.Optional(Type.Array(Type.String(), { description: "Only results from these domains" })),
      excludeDomains: Type.Optional(Type.Array(Type.String(), { description: "Leave out results from these domains" })),
      startPublishedDate: Type.Optional(Type.String({ description: "Only pages published on or after this date (ISO 8601, e.g. 2026-01-01)" })),
      endPublishedDate: Type.Optional(Type.String({ description: "Only pages published on or before this date (ISO 8601)" })),
      maxCharacters: Type.Optional(Type.Integer({ minimum: 1, maximum: 1000000, description: "Maximum characters of highlights per result (Exa chooses the default)" })),
    }),
    async execute(_id, p, signal) {
      const query = p.query.trim();
      if (!query) throw new Error("The query needs some words");
      const body: Record<string, unknown> = {
        query,
        type: "lite",
        numResults: Math.min(Math.max(p.numResults ?? 5, 1), 100),
        contents: { highlights: p.maxCharacters ? { maxCharacters: p.maxCharacters } : true },
      };
      if (p.includeDomains?.length) body.includeDomains = p.includeDomains;
      if (p.excludeDomains?.length) body.excludeDomains = p.excludeDomains;
      if (p.startPublishedDate?.trim()) body.startPublishedDate = p.startPublishedDate.trim();
      if (p.endPublishedDate?.trim()) body.endPublishedDate = p.endPublishedDate.trim();

      let res: Response;
      try {
        res = await fetch(`${API}/search`, {
          method: "POST",
          headers: { "content-type": "application/json", "x-api-key": KEY },
          body: JSON.stringify(body),
          signal,
        });
      } catch (e) {
        if (signal?.aborted) throw e;
        throw new Error(`Exa search couldn't be reached: ${e instanceof Error ? e.message : String(e)}`);
      }
      let data: any = null;
      try { data = await res.json(); } catch { /* reported below */ }
      if (!res.ok) {
        const said = data?.error ?? data?.message ?? data?.detail;
        const detail = typeof said === "string" ? said : said ? JSON.stringify(said) : `HTTP ${res.status}`;
        if (res.status === 401) throw new Error(`Exa refused the API key (401): check EXA_API_KEY. ${detail}`);
        throw new Error(`Exa search failed (${res.status}): ${detail}`);
      }
      if (!data || !Array.isArray(data.results)) throw new Error("Exa returned an unexpected answer");
      const results: ExaResult[] = data.results;
      const text = results.length
        ? results.map((r, i) => describe(r, i + 1)).join("\n\n")
        : "No results.";
      return {
        content: [{ type: "text", text }],
        details: {
          count: results.length,
          requestId: data.requestId ?? null,
          cost: data.costDollars?.total ?? null,
        },
      };
    },
  });
}
