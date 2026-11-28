// Guide window: shows GUIDA_UTENTE.md (the only copy of the text, bundled at build time)
// with a table of contents, search and links to single sections.
import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { marked } from "marked";
import source from "../GUIDA_UTENTE.md?raw";
import { applyI18n, lang, setLang, t } from "./i18n";
import { effectiveLanguage, inTauri, loadSettings, onSettingsChanged, type Settings } from "./settings-api";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const article = $("article");
const main = $("main");
const toc = $("toc");
const search = $<HTMLInputElement>("search");

/** Same anchors as GitHub, so the links written in the Markdown work in both places. */
function slug(text: string): string {
  return text.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").replace(/\s/g, "-");
}

/** Lower case without accents ("perche" finds "perché"). */
const plain = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

interface Section {
  heading: HTMLHeadingElement;
  level: number;
  text: string;
  link: HTMLAnchorElement;
  item: HTMLLIElement;
}
const sections: Section[] = [];

function render() {
  article.innerHTML = marked.parse(source, { async: false });
  article.querySelectorAll<HTMLAnchorElement>('a[href^="https://"]').forEach((link) => {
    link.target = "_blank";
    link.rel = "noopener noreferrer";
  });

  // the Markdown's own index is replaced by the sidebar
  const index = [...article.querySelectorAll("h2")].find((h) => h.textContent === "Indice");
  if (index) {
    while (index.nextElementSibling && index.nextElementSibling.tagName !== "H2") index.nextElementSibling.remove();
    index.remove();
  }
  article.querySelectorAll("hr").forEach((hr) => hr.remove());

  article.querySelectorAll("table").forEach((table) => {
    table.querySelectorAll("th").forEach((th) => th.setAttribute("scope", "col"));
    const box = document.createElement("div");
    box.className = "g-table";
    box.tabIndex = 0; // wide tables can be scrolled with the keyboard
    box.setAttribute("role", "group");
    table.before(box);
    box.append(table);
  });

  const used = new Map<string, number>();
  const lists: { level: number; list: HTMLOListElement }[] = [{ level: 1, list: document.createElement("ol") }];
  toc.append(lists[0].list);
  article.querySelectorAll<HTMLHeadingElement>("h2, h3, h4, h5").forEach((heading) => {
    const level = Number(heading.tagName[1]);
    const base = slug(heading.textContent ?? "");
    const seen = used.get(base) ?? 0;
    used.set(base, seen + 1);
    heading.id = seen ? `${base}-${seen}` : base;
    heading.tabIndex = -1;

    let text = heading.textContent ?? "";
    for (let el = heading.nextElementSibling; el && !/^H[2-5]$/.test(el.tagName); el = el.nextElementSibling) {
      text += ` ${el.textContent}`;
    }

    const item = document.createElement("li");
    const link = document.createElement("a");
    link.href = `#${heading.id}`;
    link.textContent = heading.textContent;
    link.className = `l${level}`;
    item.append(link);
    while (lists[lists.length - 1].level >= level) lists.pop();
    lists[lists.length - 1].list.append(item);
    const children = document.createElement("ol");
    item.append(children);
    lists.push({ level, list: children });

    sections.push({ heading, level, text: plain(text), link, item });
  });
}

function reduceMotion() {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function goTo(id: string, focus = true) {
  const target = document.getElementById(id);
  if (!target) return;
  const top = target.getBoundingClientRect().top - main.getBoundingClientRect().top + main.scrollTop - 12;
  main.scrollTo({ top, behavior: reduceMotion() || !focus ? "auto" : "smooth" });
  if (focus) target.focus({ preventScroll: true });
}

/** Marks in the index the section being read. */
function markCurrent() {
  const limit = main.getBoundingClientRect().top + 60;
  let current = sections[0];
  for (const s of sections) {
    if (s.heading.getBoundingClientRect().top <= limit) current = s;
    else break;
  }
  if (main.scrollTop + main.clientHeight >= main.scrollHeight - 2) current = sections[sections.length - 1];
  for (const s of sections) {
    if (s === current) {
      if (s.link.getAttribute("aria-current") !== "true") {
        s.link.setAttribute("aria-current", "true");
        s.link.scrollIntoView({ block: "nearest" });
      }
    } else s.link.removeAttribute("aria-current");
  }
}

// ── Search ──────────────────────────────────────────────────────────────
let matches: Section[] = [];

/** Highlights the words found (CSS Custom Highlight API, where the webview has it). */
function highlight(query: string) {
  if (!("highlights" in CSS)) return;
  CSS.highlights.delete("found");
  if (query.length < 2) return;
  const ranges: Range[] = [];
  const walker = document.createTreeWalker(article, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const original = (node.textContent ?? "").normalize("NFC");
    const text = plain(original);
    if (text.length !== original.length) continue;
    for (let i = text.indexOf(query); i >= 0; i = text.indexOf(query, i + query.length)) {
      const range = new Range();
      range.setStart(node, i);
      range.setEnd(node, i + query.length);
      ranges.push(range);
    }
  }
  CSS.highlights.set("found", new Highlight(...ranges));
}

function filter() {
  const query = plain(search.value.trim());
  matches = query ? sections.filter((s) => s.text.includes(query)) : [];
  for (const s of sections) s.link.classList.toggle("hit", matches.includes(s));
  // in the index keep the matches and the chapters that contain them
  for (const s of [...sections].reverse()) {
    const below = s.item.querySelector("li:not([hidden])") !== null;
    s.item.hidden = query !== "" && !matches.includes(s) && !below;
  }
  highlight(query);
  showCount();
}

function showCount() {
  const el = $("count");
  if (!search.value.trim()) el.textContent = "";
  else if (!matches.length) el.textContent = t("guide.none");
  else el.textContent = matches.length === 1 ? t("guide.one") : t("guide.found", { n: matches.length });
}

// ── Window ──────────────────────────────────────────────────────────────
let version = "";

function renderTexts() {
  applyI18n();
  search.placeholder = t("guide.search");
  $("version").textContent = version ? t("guide.version", { v: version }) : "";
  $("langNote").hidden = lang() === "it"; // the guide is written in Italian
  article.lang = "it";
  toc.lang = "it";
  document.title = t("guide.window");
  if (inTauri) void getCurrentWindow().setTitle(document.title);
  showCount();
}

async function apply(s: Settings) {
  const l = await effectiveLanguage(s);
  if (l !== lang()) setLang(l);
  renderTexts();
}

document.addEventListener("click", (e) => {
  const link = (e.target as Element).closest<HTMLAnchorElement>('a[href^="#"]');
  if (!link) return;
  e.preventDefault();
  goTo(decodeURIComponent(link.hash.slice(1)));
});

search.addEventListener("input", filter);
search.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && matches.length) goTo(matches[0].heading.id);
});

document.addEventListener("keydown", (e) => {
  const cmd = e.metaKey || e.ctrlKey;
  if (cmd && e.key.toLowerCase() === "f") {
    e.preventDefault();
    search.focus();
    search.select();
  } else if (e.key === "Escape" && search.value) {
    e.preventDefault();
    search.value = "";
    filter();
  } else if (inTauri && (e.key === "Escape" || (cmd && e.key === "w"))) {
    void getCurrentWindow().close();
  }
});

let frame = 0;
main.addEventListener("scroll", () => {
  if (!frame) frame = requestAnimationFrame(() => {
    frame = 0;
    markCurrent();
  });
}, { passive: true });

render();
renderTexts();
markCurrent();

const wanted = new URLSearchParams(location.search).get("section");
if (wanted) goTo(wanted, false);
main.focus({ preventScroll: true }); // arrows and Page Up/Down scroll at once

if (inTauri) {
  void listen<string>("guide-section", ({ payload }) => goTo(payload));
  void getVersion().then((v) => {
    version = v;
    renderTexts();
  });
}
onSettingsChanged((s) => void apply(s));
void loadSettings().then(apply);
