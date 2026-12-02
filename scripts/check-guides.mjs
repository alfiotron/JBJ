#!/usr/bin/env node
// Checks the two user guides, run by `npm run check`:
// - GUIDA_UTENTE.md (Italian) and USER_GUIDE.md (English), each followed by its licence chapter,
//   have the same headings (H2–H5) at the same levels in the same order: the guide window maps a
//   section between languages by its position (src/guide.ts);
// - every internal link (#anchor) points to a heading of the same guide;
// - the Italian anchors the app opens (src/settings.ts GUIDE_SECTION, openGuide("…") calls) exist.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { marked } from "marked";

const ROOT = new URL("..", import.meta.url).pathname;
const read = (f) => readFileSync(join(ROOT, f), "utf8");
const GUIDES = {
  it: `${read("GUIDA_UTENTE.md").trimEnd()}\n\n---\n\n${read("LICENZE_TERZE_PARTI.md")}`,
  en: `${read("USER_GUIDE.md").trimEnd()}\n\n---\n\n${read("THIRD_PARTY_LICENSES.md")}`,
};
const INDEX_TITLES = ["Indice", "Contents"];
const slug = (t) => t.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").replace(/\s/g, "-");
const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" };
const textOf = (inline) => marked.parseInline(inline, { async: false }).replace(/<[^>]+>/g, "").replace(/&(amp|lt|gt|quot|#39);/g, (_, e) => ENTITIES[e]);

/** Headings as the guide window numbers them (same slug and de-duplication as src/guide.ts). */
function headings(md) {
  const used = new Map();
  const out = [];
  for (const t of marked.lexer(md)) {
    if (t.type !== "heading" || t.depth < 2 || t.depth > 5) continue;
    const text = textOf(t.text);
    if (t.depth === 2 && INDEX_TITLES.includes(text)) continue;
    const base = slug(text);
    const seen = used.get(base) ?? 0;
    used.set(base, seen + 1);
    out.push({ level: t.depth, text, id: seen ? `${base}-${seen}` : base });
  }
  return out;
}

const errors = [];
const h = { it: headings(GUIDES.it), en: headings(GUIDES.en) };
if (h.it.length !== h.en.length) errors.push(`different number of headings: Italian ${h.it.length}, English ${h.en.length}`);
for (let i = 0; i < Math.min(h.it.length, h.en.length); i++) {
  if (h.it[i].level !== h.en[i].level) {
    errors.push(`heading ${i + 1}: level ${h.it[i].level} "${h.it[i].text}" vs level ${h.en[i].level} "${h.en[i].text}"`);
    break; // the rest would only repeat the shift
  }
}

for (const [l, md] of Object.entries(GUIDES)) {
  const ids = new Set(h[l].map((x) => x.id));
  // links of the guide text (code spans and fenced blocks excluded)
  const prose = md.replace(/```[\s\S]*?```/g, "").replace(/`[^`\n]*`/g, "");
  for (const m of prose.matchAll(/\]\(#([^)\s]+)\)/g)) {
    const id = decodeURIComponent(m[1]);
    if (!ids.has(id)) errors.push(`${l === "it" ? "GUIDA_UTENTE.md" : "USER_GUIDE.md"}: link to a missing section #${id}`);
  }
}

const itIds = new Set(h.it.map((x) => x.id));
const code = read("src/settings.ts") + read("src/main.ts");
const block = code.match(/GUIDE_SECTION[^{]*\{([^}]*)\}/)?.[1] ?? "";
const asked = [...block.matchAll(/"([^"]+)"/g), ...code.matchAll(/openGuide\([^)]*?"([^"]+)"/g)].map((m) => m[1]);
for (const id of asked) if (!itIds.has(id)) errors.push(`the app opens the guide at #${id}, which is not a heading of GUIDA_UTENTE.md`);

if (errors.length) {
  console.error(`User guides: ${errors.length} problem(s)\n- ${errors.join("\n- ")}`);
  process.exit(1);
}
console.log(`User guides: ${h.it.length} sections in both languages, links and app anchors OK`);
