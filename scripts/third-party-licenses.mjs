#!/usr/bin/env node
// Writes LICENZE_TERZE_PARTI.md (Italian) and THIRD_PARTY_LICENSES.md (English): every third-party component shipped inside JBJ (Rust crates
// linked into the app on macOS, Windows and Linux, and the JavaScript bundled in the windows)
// with its licence and the full licence / copyright / notice texts found in its sources.
// Each file closes the user guide in its language (src/guide.ts), so the notices travel with the app.
//
//   npm run licenses
//
// Run it after any change to Cargo.lock or to the runtime npm dependencies. It vendors the
// crate sources into src-tauri/target/licence-vendor (not versioned) to read their files.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = new URL("..", import.meta.url).pathname;
const MANIFEST = join(ROOT, "src-tauri/Cargo.toml");
const VENDOR = join(ROOT, "src-tauri/target/licence-vendor");
const OUT = join(ROOT, "LICENZE_TERZE_PARTI.md");
const TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc", "x86_64-unknown-linux-gnu"];
const OWN = new Set(["jbj", "jbj-licence"]);
const LICENCE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense|authors)([-_.].*)?$/i;

const run = (cmd, args) => execFileSync(cmd, args, { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "ignore"] });

// --- Rust: crates reachable from jbj through normal (non-dev, non-build) dependencies ---------
const crates = new Map(); // id -> package
for (const target of TARGETS) {
  const meta = JSON.parse(run("cargo", ["metadata", "--locked", "--format-version", "1", "--manifest-path", MANIFEST, "--filter-platform", target]));
  const pkgs = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const root = meta.packages.find((p) => p.name === "jbj").id;
  const seen = new Set([root]);
  const stack = [root];
  while (stack.length) {
    for (const dep of nodes.get(stack.pop()).deps) {
      if (!dep.dep_kinds.some((k) => k.kind === null) || seen.has(dep.pkg)) continue;
      seen.add(dep.pkg);
      stack.push(dep.pkg);
    }
  }
  // proc-macro crates run only while compiling: none of their code ends up in the app
  const isMacro = (p) => p.targets.some((t) => t.kind.includes("proc-macro"));
  for (const id of seen) if (!OWN.has(pkgs.get(id).name) && !isMacro(pkgs.get(id))) crates.set(id, pkgs.get(id));
}

if (!existsSync(VENDOR)) run("cargo", ["vendor", "--locked", "--versioned-dirs", "--manifest-path", MANIFEST, VENDOR]);

/** Licence-like files at the top of a package, plus the ones next to bundled assets (fonts, data). */
function licenceFiles(dir) {
  const out = [];
  const walk = (d, depth) => {
    for (const name of readdirSync(d).sort()) {
      const p = join(d, name);
      const st = statSync(p);
      if (st.isDirectory()) {
        if (depth < 2 && !/^(src|tests?|benches|examples|target|node_modules|vendor|\.)/.test(name)) walk(p, depth + 1);
      } else if (LICENCE_FILE.test(name) && st.size < 200_000) {
        out.push(p);
      }
    }
  };
  walk(dir, 0);
  return out;
}

const components = []; // { name, version, licence, url, texts: [{file, text}] }
for (const p of [...crates.values()].sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version))) {
  const dir = join(VENDOR, `${p.name}-${p.version}`);
  if (!existsSync(dir)) throw new Error(`missing vendored sources for ${p.name} ${p.version}: delete ${VENDOR} and run again`);
  const texts = licenceFiles(dir).map((f) => ({ file: f.slice(dir.length + 1), text: readFileSync(f, "utf8") }));
  components.push({ kind: "Rust", name: p.name, version: p.version, licence: p.license ?? "vedi testo", url: p.repository ?? `https://crates.io/crates/${p.name}`, texts });
}

// --- JavaScript bundled into the windows: runtime dependencies and theirs ----------------------
const pkgJson = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8"));
const jsQueue = Object.keys(pkgJson.dependencies ?? {});
const jsSeen = new Set();
while (jsQueue.length) {
  const name = jsQueue.shift();
  if (jsSeen.has(name)) continue;
  jsSeen.add(name);
  const dir = join(ROOT, "node_modules", name);
  const pj = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  jsQueue.push(...Object.keys(pj.dependencies ?? {}));
  const texts = readdirSync(dir).filter((n) => LICENCE_FILE.test(n)).sort().map((n) => ({ file: n, text: readFileSync(join(dir, n), "utf8") }));
  const repo = typeof pj.repository === "string" ? pj.repository : pj.repository?.url;
  components.push({ kind: "JavaScript", name, version: pj.version, licence: pj.license ?? "vedi testo", url: (repo ?? `https://www.npmjs.com/package/${name}`).replace(/^git\+/, "").replace(/\.git$/, ""), texts });
}

// --- Output -------------------------------------------------------------------------------------
// MIT and Apache 2.0 texts are the same licence with a different copyright line: the licence is
// printed once and every component keeps its own copyright lines (what both licences require).
// Every other text (BSD, ISC, MPL, Zlib, Unicode, NOTICE files, fonts...) is printed in full,
// once, with the components that carry it.
const norm = (t) => t.replace(/\r\n?/g, "\n").replace(/[ \t]+$/gm, "").trim();
const flat = (t) => t.replace(/\s+/g, " ").trim();
const MIT_START = "Permission is hereby granted, free of charge";
const isApache = (t) => t.includes("TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION") && t.includes("END OF TERMS AND CONDITIONS");
const copyrightLines = (t) => t.split("\n").map((l) => l.trim()).filter((l) => /^(copyright|\(c\)|©)\s/i.test(l) && !l.includes("[yyyy]") && !l.includes("{yyyy}"));

const mit = { body: null, owners: [] };
const apache = { texts: new Map(), owners: [] };
const groups = new Map(); // flat text -> { text, owners: [] }
for (const c of components) {
  for (const { file, text } of c.texts) {
    const n = norm(text);
    const who = `${c.name} ${c.version}`;
    const at = n.indexOf(MIT_START);
    if (at >= 0) {
      const body = n.slice(at);
      mit.body ??= body;
      if (flat(body) === flat(mit.body)) {
        const head = n.slice(0, at).split("\n").map((l) => l.trim()).filter((l) => l && !/^(the )?mit licen[cs]e( \(mit\))?:?$/i.test(l));
        mit.owners.push({ who, lines: head });
        continue;
      }
    }
    if (isApache(n)) {
      const key = flat(n.replace(/^.*copyright.*$/gim, ""));
      apache.texts.set(key, { text: n, count: (apache.texts.get(key)?.count ?? 0) + 1 });
      apache.owners.push({ who, lines: copyrightLines(n) });
      continue;
    }
    const key = flat(n);
    if (!groups.has(key)) groups.set(key, { text: n, owners: [] });
    groups.get(key).owners.push(`${who} (${file})`);
  }
}
const cell = (s) => String(s).replace(/\|/g, "\\|");
const fence = (t) => "`".repeat(Math.max(3, ...[...t.matchAll(/`+/g)].map((m) => m[0].length + 1)));
const block = (t) => `${fence(t)}text\n${t}\n${fence(t)}\n`;
const missing = components.filter((c) => c.texts.length === 0);
const apacheText = [...apache.texts.values()].sort((a, b) => b.count - a.count)[0]?.text;
const n = components.length;
const missingList = missing.map((c) => `${c.name} ${c.version}`).join(", ");

// The same chapter in the two languages of the guide: chapter 9 of GUIDA_UTENTE.md and USER_GUIDE.md.
const TEXT = {
  it: {
    file: OUT,
    title: "## 9. Licenze del software di terze parti",
    intro: `JBJ è un software proprietario di Alberto Galloni. Al suo interno usa componenti open source di terze parti, ciascuno distribuito con la propria licenza. **Nessun componente è distribuito con licenza GPL o LGPL**: sono tutte licenze permissive (MIT, Apache 2.0, BSD, ISC, Zlib, Unicode, CC0, Unlicense) e, per pochi componenti, la Mozilla Public License 2.0 (MPL 2.0), che riguarda solo i file di quei componenti, usati senza modifiche; il loro codice sorgente è disponibile all’indirizzo indicato nella tabella.

La verifica di conformità usa i caratteri standard *Foxit* estratti da PDFium (Copyright 2014 PDFium Authors; original code copyright 2014 Foxit Software Inc.) e dati di mappatura dei caratteri di Adobe (Copyright 1990-2023 Adobe), entrambi con licenza BSD: i testi completi sono riportati più sotto.

La finestra di JBJ è disegnata dal motore web del sistema operativo (WebKit su macOS, WebView2 su Windows, WebKitGTK su Linux). Su Linux JBJ usa inoltre le librerie già installate nel sistema (GTK, WebKitGTK, D-Bus, libappindicator), collegate dinamicamente: fanno parte del sistema operativo, con le proprie licenze, e non sono distribuite con JBJ.

Elenco generato automaticamente da \`scripts/third-party-licenses.mjs\` (${n} componenti). Molti componenti sono distribuiti con una doppia licenza a scelta (per esempio «MIT OR Apache-2.0»): sono riportati entrambi i testi.`,
    included: "### Componenti inclusi",
    header: "| Componente | Versione | Tipo | Licenza | Sorgente |",
    texts: "### Testi delle licenze e avvisi di copyright",
    missing: `I componenti seguenti non includono un file di licenza nei loro sorgenti: valgono il testo standard della licenza indicata in tabella e le note di copyright del progetto all’indirizzo indicato (${missingList}).`,
    holders: "Componenti e titolari del copyright:",
    noLine: "nessuna riga di copyright nel file (titolari: gli autori del progetto)",
    mitText: "Testo della licenza (uguale per tutti i componenti elencati; «the above copyright notice» è la riga di copyright di ciascuno):",
    mitHolder: "Copyright (c) <titolari indicati sopra per ciascun componente>",
    apacheText: "Testo della licenza (uguale per tutti i componenti elencati):",
    other: "#### Altre licenze, avvisi NOTICE e caratteri",
    otherNote: "Ogni testo compare una volta sola, preceduto dai componenti che lo contengono.",
  },
  en: {
    file: join(ROOT, "THIRD_PARTY_LICENSES.md"),
    title: "## 9. Third-party software licences",
    intro: `JBJ is proprietary software by Alberto Galloni. It uses third-party open-source components, each distributed under its own licence. **No component is distributed under the GPL or LGPL**: they are all permissive licences (MIT, Apache 2.0, BSD, ISC, Zlib, Unicode, CC0, Unlicense) and, for a few components, the Mozilla Public License 2.0 (MPL 2.0), which covers only the files of those components, used unmodified; their source code is available at the address shown in the table.

The conformance check uses the standard *Foxit* fonts extracted from PDFium (Copyright 2014 PDFium Authors; original code copyright 2014 Foxit Software Inc.) and Adobe character-mapping data (Copyright 1990-2023 Adobe), both under a BSD licence: the full texts are below.

The JBJ window is drawn by the operating system's web engine (WebKit on macOS, WebView2 on Windows, WebKitGTK on Linux). On Linux JBJ also uses the libraries already installed in the system (GTK, WebKitGTK, D-Bus, libappindicator), linked dynamically: they are part of the operating system, under their own licences, and are not distributed with JBJ.

List generated automatically by \`scripts/third-party-licenses.mjs\` (${n} components). Many components are distributed under a choice of two licences (for example “MIT OR Apache-2.0”): both texts are included.`,
    included: "### Included components",
    header: "| Component | Version | Type | Licence | Source |",
    texts: "### Licence texts and copyright notices",
    missing: `The following components include no licence file in their sources: the standard text of the licence shown in the table applies, with the project's copyright notices at the address shown (${missingList}).`,
    holders: "Components and copyright holders:",
    noLine: "no copyright line in the file (holders: the project authors)",
    mitText: "Licence text (the same for every component listed; “the above copyright notice” is each one's copyright line):",
    mitHolder: "Copyright (c) <holders listed above for each component>",
    apacheText: "Licence text (the same for every component listed):",
    other: "#### Other licences, NOTICE files and fonts",
    otherNote: "Each text appears once, after the components that carry it.",
  },
};

/** One line per component: its copyright lines, or a note when the file has none. */
function holders(list, noLine) {
  const by = new Map();
  for (const { who, lines } of list) by.set(who, [...new Set([...(by.get(who) ?? []), ...lines])]);
  return [...by].map(([who, lines]) => `- ${who}: ${lines.length ? lines.join("; ") : noLine}`).join("\n");
}

for (const T of Object.values(TEXT)) {
  let md = `${T.title}

${T.intro}

${T.included}

${T.header}
|---|---|---|---|---|
${components.map((c) => `| ${cell(c.name)} | ${cell(c.version)} | ${c.kind} | ${cell(c.licence)} | ${cell(c.url)} |`).join("\n")}

${T.texts}
${missing.length ? `\n${T.missing}\n` : ""}
#### MIT License

${T.holders}

${holders(mit.owners, T.noLine)}

${T.mitText}

${block(`${T.mitHolder}\n\n${mit.body}`)}
#### Apache License 2.0

${T.holders}

${holders(apache.owners, T.noLine)}

${T.apacheText}

${block(apacheText)}
${T.other}

${T.otherNote}
`;
  for (const { text, owners } of [...groups.values()].sort((a, b) => a.owners[0].localeCompare(b.owners[0]))) {
    md += `\n**${owners.map(cell).join(", ")}**\n\n${block(text)}`;
  }
  writeFileSync(T.file, md);
}
console.log(`${n} components; MIT ${mit.owners.length}, Apache ${apache.owners.length} (${apache.texts.size} variants), ${groups.size} other texts; ${missing.length} without a licence file`);
