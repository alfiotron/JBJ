#!/usr/bin/env node
// Builds the printable user guides, A4: GUIDA_UTENTE.md → docs/Guida_utente_JBJ.pdf and
// USER_GUIDE.md → docs/JBJ_User_Guide.pdf. Markdown → HTML (cover, index, chapters,
// screenshots from docs/guida/img/<lang>) → PDF with WebKit (render.swift), page numbers in the
// footer and in the index, PDF bookmarks.
//
//   npm run guide:pdf               both languages (macOS: needs Swift / Xcode tools)
//   node scripts/guide-pdf/build.mjs --lang=en
//
// Print layout rules (WebKit ignores break-inside on table rows and break-after on headings):
// - tables become grids of block cells, so a row never splits across pages;
// - every heading keeps room for the text that follows it (a reserved block below it), so a
//   title never stays alone at the bottom of a page.
// Chapter 9 (third-party licences) stays in the app's guide only: the PDF says where it is.
// The screenshots are taken from the app's browser preview (see docs/guida/README.md).
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { marked } from "marked";

const ROOT = new URL("../..", import.meta.url).pathname;
const OUT_DIR = join(ROOT, "src-tauri/target/guide-pdf");
const version = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")).version;

const LANGS = {
  it: {
    source: "GUIDA_UTENTE.md", pdf: "docs/Guida_utente_JBJ.pdf", indexTitle: "Indice",
    title: "Guida utente", subtitle: "Ricampionamento delle immagini al tratto per la stampa",
    meta: (date) => `Versione ${version} · ${date}<br>© 2026 Alberto Galloni. Tutti i diritti riservati.<br>La guida è anche dentro JBJ: menu Aiuto › Guida di JBJ.`,
    figure: "Figura", footer: "JBJ · Guida utente", docTitle: "JBJ · Guida utente", dateLocale: "it-IT",
    end: "Le licenze del software di terze parti usato da JBJ sono riportate per intero nella guida dentro l’app (menu Aiuto › Guida di JBJ, capitolo 9 «Licenze del software di terze parti»).",
  },
  en: {
    source: "USER_GUIDE.md", pdf: "docs/JBJ_User_Guide.pdf", indexTitle: "Contents",
    title: "User guide", subtitle: "Line-art image resampling for print",
    meta: (date) => `Version ${version} · ${date}<br>© 2026 Alberto Galloni. All rights reserved.<br>The guide is also inside JBJ: Help › JBJ Help.`,
    figure: "Figure", footer: "JBJ · User guide", docTitle: "JBJ · User guide", dateLocale: "en-GB",
    end: "The licences of the third-party software used by JBJ are given in full in the guide inside the app (Help › JBJ Help, chapter 9 “Third-party software licences”).",
  },
};

/** Screenshots, placed after a heading (given by its Italian title: the English guide has the
 *  same headings in the same order) or after the paragraph that starts with `para`. */
const FIGURES = [
  { heading: "Avvio, versione e copyright", img: "avvio.png", width: 62, it: "La maschera di avvio, con la versione installata.", en: "The splash screen, with the installed version." },
  { heading: "Contratto di licenza", img: "contratto.png", width: 72, it: "Il contratto di licenza al primo avvio: le due caselle abilitano Accetto.", en: "The licence agreement on first start: the two check boxes enable I accept." },
  { heading: "Finestra principale", img: "finestra-vuota.png", it: "La finestra principale, prima di aprire un PDF.", en: "The main window, before opening a PDF." },
  { heading: "Finestra principale", img: "analisi.png", it: "Dopo l’apertura di un PDF: riquadro del documento, fasi e scheda «Cosa farà JBJ».", en: "After opening a PDF: document tile, phases and the “What JBJ will do” card." },
  { heading: "Flusso di lavoro in 5 passi", img: "elaborazione.png", it: "Elaborazione in corso: barra di avanzamento, immagine corrente e tempo residuo.", en: "Processing: progress bar, current image and time left." },
  { heading: "Flusso di lavoro in 5 passi", img: "completato.png", it: "Lavoro completato: le pagine da controllare a vista sono segnalate in arancione.", en: "Job completed: the pages to check by eye are shown in orange." },
  { heading: "Gestire le stampanti in Impostazioni › Stampanti", img: "impostazioni-stampanti.png", width: 72, it: "Impostazioni › Stampanti.", en: "Settings › Printers." },
  { heading: "Opzioni avanzate di ricampionamento", img: "impostazioni-ricampionamento.png", width: 72, it: "Impostazioni › Ricampionamento.", en: "Settings › Resampling." },
  { heading: "3.3 Neri pieni e spazio colore", img: "impostazioni-neri.png", width: 72, it: "Impostazioni › Neri pieni.", en: "Settings › Solid blacks." },
  { heading: "3.5 Impostazioni Generali", img: "impostazioni-generali.png", width: 72, it: "Impostazioni › Generali.", en: "Settings › General." },
  { heading: "3.6 Impostazioni Avanzate", img: "impostazioni-avanzate.png", width: 72, it: "Impostazioni › Avanzate.", en: "Settings › Advanced." },
  { heading: "Cosa mostra il pannello", img: "impostazioni-licenza.png", width: 72, it: "Impostazioni › Licenza.", en: "Settings › Licence." },
  { para: { it: "La guida si apre dal menu", en: "The guide opens from the" }, img: "guida.png", it: "La finestra della guida, con indice e ricerca.", en: "The guide window, with index and search." },
  { heading: "Vista Hot Folder", img: "hotfolder-attivita.png", it: "Vista Hot Folder › Attività: lavoro in corso, coda e attività recente.", en: "Hot Folder view › Activity: job in progress, queue and recent activity." },
  { heading: "8.5 Le opzioni di un Hot Folder", img: "hotfolder-opzioni.png", it: "Le opzioni di un Hot Folder, con i contatori delle cartelle.", en: "The options of a Hot Folder, with the folder counters." },
];

const slug = (t) => t.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").replace(/\s/g, "-");
const ENT = { amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" };
const plain = (inline) => marked.parseInline(inline, { async: false }).replace(/<[^>]+>/g, "").replace(/&(amp|lt|gt|quot|#39);/g, (_, e) => ENT[e]);
const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;");

/** The guide's tokens without its own index, separators and title. */
function guideTokens(lang) {
  const L = LANGS[lang];
  const tokens = marked.lexer(readFileSync(join(ROOT, L.source), "utf8"));
  const body = [];
  let skip = false;
  for (const t of tokens) {
    if (t.type === "heading" && t.depth === 2 && plain(t.text) === L.indexTitle) { skip = true; continue; }
    if (skip && t.type === "heading") skip = false;
    if (skip || t.type === "hr" || (t.type === "heading" && t.depth === 1)) continue;
    body.push(t);
  }
  body.links = tokens.links;
  return body;
}

/** A Markdown table as a grid of block cells: a row is never split across pages. */
function tableHtml(t) {
  const n = t.header.length;
  const cols = n === 2 ? "30% minmax(0, 1fr)" : `18% repeat(${n - 1}, minmax(0, 1fr))`;
  const cell = (c) => `<div class="td">${marked.parseInline(c.text, { async: false })}</div>`;
  const head = `<div class="tr th">${t.header.map(cell).join("")}</div>`;
  const rows = t.rows.map((r) => `<div class="tr">${r.map(cell).join("")}</div>`).join("");
  return `<div class="tbl" style="--cols:${cols}">${head}${rows}</div>`;
}

function build(lang, pages) {
  const L = LANGS[lang];
  const body = guideTokens(lang);
  // figure targets by position: the n-th heading of the Italian guide is the n-th of this one
  const itTitles = guideTokens("it").filter((t) => t.type === "heading").map((t) => plain(t.text));
  const used = new Map();
  const headings = []; // levels 1–2 (H2–H3): index and bookmarks
  const out = [];
  const placed = new Set();
  let figureNo = 0;
  let headingNo = -1;
  const html = (raw) => out.push({ type: "html", raw, text: raw, block: true });
  const figureHtml = (f) => {
    placed.add(f);
    figureNo += 1;
    return `<figure${f.width ? ` style="width:${f.width}%"` : ""}><img src="../../../docs/guida/img/${lang}/${f.img}" alt=""><figcaption><b>${L.figure} ${figureNo}.</b> ${esc(f[lang])}</figcaption></figure>`;
  };
  const figure = (f) => html(figureHtml(f));
  // the last output item, when it is a heading with nothing after it yet (to stack headings)
  let lastHeading = null;
  for (const t of body) {
    if (t.type === "space") continue;
    if (t.type === "heading") {
      headingNo += 1;
      const text = plain(t.text);
      const base = slug(text);
      const seen = used.get(base) ?? 0;
      used.set(base, seen + 1);
      const id = seen ? `${base}-${seen}` : base;
      if (t.depth <= 3) headings.push({ level: t.depth - 1, title: text, id });
      const h = `<h${t.depth} id="${id}">${marked.parseInline(t.text, { async: false })}</h${t.depth}>`;
      const figs = FIGURES.filter((f) => f.heading && f.heading === itTitles[headingNo] && !placed.has(f));
      // headings in a row (3.7 then its first subsection) never part: the earlier ones join this one
      let before = "";
      if (lastHeading && out[out.length - 1] === lastHeading) {
        before = lastHeading.heads;
        out.pop();
      }
      // a heading followed by a screenshot moves with its first figure (a figure never splits)
      if (figs.length) {
        html(`<div class="keep">${before}${h}${figureHtml(figs[0])}</div>${figs.slice(1).map(figureHtml).join("")}`);
        lastHeading = null;
      } else {
        const heads = before + h;
        html(before ? `<div class="stack">${heads}</div>` : h);
        lastHeading = Object.assign(out[out.length - 1], { heads });
      }
      continue;
    }
    lastHeading = null;
    if (t.type === "table") { html(tableHtml(t)); continue; }
    out.push(t);
    if (t.type === "paragraph") FIGURES.filter((f) => f.para && t.text.startsWith(f.para[lang]) && !placed.has(f)).forEach(figure);
  }
  const missing = FIGURES.filter((f) => !placed.has(f));
  if (missing.length) throw new Error(`${lang}: figures not placed (heading renamed?): ${missing.map((f) => f.img).join(", ")}`);
  out.links = body.links;
  let content = marked.parser(out);
  // internal links point to sections: plain text in print
  content = content.replace(/<a href="#([^"]+)">([\s\S]*?)<\/a>/g, '<span class="xref">$2</span>');
  // invisible marker where the body starts (render.swift looks for headings after it)
  content = content.replace("<p>", '<p><span class="mark">JBJBODYSTART</span>');

  const splash = readFileSync(join(ROOT, "splash.html"), "utf8");
  const logo = splash.match(/<svg class="wordmark"[\s\S]*?<\/svg>/)[0]
    .replace('class="wordmark"', 'class="logo"').replace(/var\(--mark\)/g, "#ff383c").replace(/currentColor/g, "#1d1d1f");
  const toc = headings.map((h, i) => `<li class="l${h.level}"><span class="t">${esc(h.title)}</span><span class="dots"></span><span class="p">${pages ? pages[i] ?? "" : "000"}</span></li>`).join("\n");
  const date = new Intl.DateTimeFormat(L.dateLocale, { day: "numeric", month: "long", year: "numeric" }).format(new Date());

  const page = `<!doctype html>
<html lang="${lang}"><head><meta charset="utf-8"><title>${L.docTitle}</title>
<style>
  @page { size: A4; margin: 52pt 58pt 64pt 58pt; }
  * { box-sizing: border-box; }
  html { -webkit-print-color-adjust: exact; print-color-adjust: exact; }
  body { margin: 0; font: 10pt/1.5 -apple-system, "SF Pro Text", "Helvetica Neue", sans-serif; color: #1d1d1f; hyphens: auto; -webkit-hyphens: auto; }
  .cover { height: 640pt; display: flex; flex-direction: column; break-after: page; padding-top: 150pt; }
  .cover .logo { width: 300pt; height: auto; }
  .cover h1 { font-size: 30pt; line-height: 1.1; margin: 48pt 0 6pt; letter-spacing: -0.02em; }
  .cover .sub { font-size: 13pt; color: #6e6e73; margin: 0; }
  .cover .meta { margin-top: auto; font-size: 9pt; color: #6e6e73; line-height: 1.6; }
  .cover .bar { height: 6pt; width: 80pt; background: #ff383c; border-radius: 3pt; margin: 22pt 0 0; }
  .toc { break-after: page; }
  .toc h2 { break-before: auto; }
  .toc ol { list-style: none; padding: 0; margin: 0; }
  .toc li { display: flex; align-items: baseline; gap: 4pt; break-inside: avoid; }
  .toc li.l1 { font-weight: 600; margin-top: 7pt; }
  .toc li.l2 { padding-left: 14pt; color: #3a3a3c; font-size: 9.5pt; }
  .toc .dots { flex: 1; border-bottom: 0.6pt dotted #aeaeb2; transform: translateY(-3pt); }
  .toc .p { font-variant-numeric: tabular-nums; min-width: 16pt; text-align: right; }
  h2, h3, h4, h5 { hyphens: manual; -webkit-hyphens: manual; }
  h2 { break-before: page; font-size: 19pt; line-height: 1.2; margin: 0 0 14pt; padding-bottom: 8pt; border-bottom: 2pt solid #ff383c; letter-spacing: -0.01em; }
  main > h2:first-of-type { break-before: avoid; margin-top: 18pt; } /* right after the introduction */
  /* keep with next: a heading carries an invisible block of room below it and cannot be split,
     so when that room is not left on the page the heading moves to the next one */
  h3, h4, h5 { break-inside: avoid; }
  h3::after, h4::after, h5::after { content: ""; display: block; height: 90pt; margin-bottom: -90pt; }
  h3 { font-size: 13pt; margin: 20pt 0 6pt; }
  h4 { font-size: 11pt; margin: 14pt 0 4pt; color: #c8102e; }
  h5 { font-size: 10pt; margin: 12pt 0 4pt; }
  p { margin: 0 0 7pt; orphans: 3; widows: 3; }
  ul, ol { margin: 0 0 7pt; padding-left: 16pt; }
  li { margin: 1.5pt 0; }
  code { font: 8.6pt ui-monospace, "SF Mono", Menlo, monospace; background: #f2f2f4; padding: 0.5pt 3pt; border-radius: 3pt; }
  pre { background: #f2f2f4; padding: 8pt; border-radius: 6pt; white-space: pre-wrap; font-size: 8.6pt; break-inside: avoid; }
  pre code { background: none; padding: 0; }
  blockquote { margin: 10pt 0; padding: 9pt 12pt; border-left: 3pt solid #ff383c; background: #fff2f2; border-radius: 0 6pt 6pt 0; break-inside: avoid; }
  blockquote p:last-child { margin-bottom: 0; }
  /* tables as rows of block grids: a row is never split across two pages */
  .tbl { margin: 8pt 0 10pt; font-size: 8.4pt; line-height: 1.4; border-bottom: 0.6pt solid #d2d2d7; }
  .tbl .tr { display: grid; grid-template-columns: var(--cols); break-inside: avoid; border-left: 0.6pt solid #d2d2d7; }
  /* top border on every row: a table continued on the next page starts with a closed row */
  .tbl .td { padding: 3.5pt 5pt; border-right: 0.6pt solid #d2d2d7; border-top: 0.6pt solid #d2d2d7; min-width: 0; overflow-wrap: anywhere; }
  .tbl .td:first-child { hyphens: manual; -webkit-hyphens: manual; overflow-wrap: normal; }
  .tbl .th { background: #f2f2f4; font-weight: 600; break-after: avoid; }
  .tbl code { white-space: normal; overflow-wrap: anywhere; }
  figure { margin: 12pt auto 14pt; break-inside: avoid; text-align: center; }
  .keep { break-inside: avoid; }
  .stack { break-inside: avoid; }
  .stack > :not(:last-child)::after { display: none; }
  .keep h3::after, .keep h4::after, .keep h5::after { display: none; }
  figure img { width: 100%; border-radius: 7pt; border: 0.6pt solid #d2d2d7; box-shadow: 0 2pt 8pt rgba(0,0,0,.10); }
  figcaption { font-size: 8.4pt; color: #6e6e73; margin-top: 6pt; text-align: center; }
  .xref { color: #c8102e; }
  a { color: #c8102e; text-decoration: none; }
  .mark { font-size: 1pt; line-height: 0; color: #fff; letter-spacing: -1pt; }
  .end { margin-top: 18pt; padding-top: 8pt; border-top: 0.6pt solid #d2d2d7; font-size: 8.6pt; color: #6e6e73; }
</style></head>
<body>
<section class="cover">
  ${logo}
  <div class="bar"></div>
  <h1>${L.title}</h1>
  <p class="sub">${L.subtitle}</p>
  <p class="meta">${L.meta(date)}</p>
</section>
<section class="toc"><h2>${L.indexTitle}</h2><ol>
${toc}
</ol></section>
<main>
${content}
<p class="end">${L.end}</p>
</main>
</body></html>
`;
  mkdirSync(OUT_DIR, { recursive: true });
  const htmlPath = join(OUT_DIR, `guide-${lang}.html`);
  const headingsPath = join(OUT_DIR, `headings-${lang}.json`);
  writeFileSync(htmlPath, page);
  writeFileSync(headingsPath, JSON.stringify(headings, null, 1));
  return { htmlPath, headingsPath, figures: figureNo, headings: headings.length };
}

const langArg = process.argv.find((a) => a.startsWith("--lang="));
const only = langArg ? [langArg.slice("--lang=".length)] : Object.keys(LANGS);
for (const lang of only) {
  if (!LANGS[lang]) throw new Error(`unknown language ${lang}`);
  const L = LANGS[lang];
  const pagesPath = join(OUT_DIR, `pages-${lang}.json`);
  const swift = (html, pdf, headings, extra) =>
    execFileSync("swift", [join(ROOT, "scripts/guide-pdf/render.swift"), html, pdf, headings, pagesPath, ROOT, ...extra], {
      stdio: ["ignore", "inherit", "inherit"],
      env: { ...process.env, JBJ_PDF_FOOTER: L.footer, JBJ_PDF_TITLE: L.docTitle },
    });
  // pass 1: where each heading lands; pass 2: the same layout with the page numbers in the index
  const first = build(lang, null);
  swift(first.htmlPath, join(OUT_DIR, `pass1-${lang}.pdf`), first.headingsPath, []);
  const pages = JSON.parse(readFileSync(pagesPath, "utf8"));
  const second = build(lang, pages);
  swift(second.htmlPath, join(ROOT, L.pdf), second.headingsPath, ["--final"]);
  console.log(`${L.pdf}: ${second.headings} sections, ${second.figures} figures`);
}
