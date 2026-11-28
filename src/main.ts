import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { analyze, scanSignature, toProcess, type Analysis, type PlacedImage } from "./analysis";
import { applyI18n, fmt, fmtDpi, lang, setLang, t } from "./i18n";
import {
  bindFields,
  effectiveLanguage,
  fillField,
  fillFields,
  openGuide,
  inTauri,
  loadSettings,
  onSettingsChanged,
  saveSettings,
  type Settings,
} from "./settings-api";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

// ── State ───────────────────────────────────────────────────────────────
interface Doc {
  path: string;
  name: string;
  folder: string;
  /** Chosen with "Change…" for this PDF; otherwise computed from the settings. */
  outOverride: string | null;
  analysis: Analysis | null;
  /** Error code from the analysis ("encrypted", "noPages", "open: …"). */
  error: string | null;
}
type Status = "empty" | "analyzing" | "ready" | "running" | "done" | "stopped" | "failed";

const PHASES = ["read", "find", "resample", "rewrite", "save"] as const;
/** Share of the progress bar for each phase, as in the Java tool (read + find = scan). */
const WEIGHTS = [10, 10, 65, 10, 5];
const SCAN_END = WEIGHTS[0] + WEIGHTS[1];
/** Rows shown in the image details table. */
const MAX_ROWS = 400;

let settings: Settings;
let doc: Doc | null = null;
let status: Status = "empty";
let progress = 0; // 0..100
let scanPage = 0;
let scanTotal = 0;
let timer: number | undefined;
let startedAt = 0;
let analysisToken = 0;
let lastSignature = "";
let resampleTotal = 0;
let lastMenuKey = "";

// ── Helpers ─────────────────────────────────────────────────────────────
const sep = navigator.userAgent.includes("Windows") ? "\\" : "/";
function splitPath(p: string) {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return { folder: p.slice(0, i), name: p.slice(i + 1) };
}

/** Output path from the settings (prefix + original name, next to the original), or null if asked at start. */
function outPath(d: Doc): string | null {
  if (d.outOverride) return d.outOverride;
  if (settings.outputFolder === "ask") return null;
  return `${d.folder}${sep}${settings.outputPrefix}${d.name}`;
}

function errorText(code: string): string {
  if (code === "encrypted") return t("err.encrypted");
  if (code === "no pages") return t("err.noPages");
  return t("err.open");
}

function workCount(): number {
  return doc?.analysis ? toProcess(doc.analysis) : 0;
}

/** Something to write: images to resample or images to remove. */
function hasWork(): boolean {
  return !!doc?.analysis && (workCount() > 0 || doc.analysis.scan.counts.remove > 0);
}

// ── Analysis (real, step 3) ─────────────────────────────────────────────
async function runAnalysis() {
  if (!doc) return;
  const token = ++analysisToken;
  const sig = scanSignature(settings);
  lastSignature = sig;
  const d = doc;
  status = "analyzing";
  d.analysis = null;
  d.error = null;
  scanPage = 0;
  scanTotal = 0;
  progress = 0;
  render();
  try {
    const result = await analyze(d.path, settings, (page, total) => {
      if (token !== analysisToken) return;
      scanPage = page;
      scanTotal = total;
      progress = (page / Math.max(1, total)) * SCAN_END;
      render();
    });
    if (token !== analysisToken) return; // a newer analysis started meanwhile
    d.analysis = result;
  } catch (e) {
    if (token !== analysisToken || String(e) === "cancelled") return;
    d.error = String(e);
    console.error("analysis failed", e);
  }
  status = "ready";
  progress = d.analysis ? SCAN_END : 0;
  render();
}

function setDoc(path: string) {
  if (status === "running") return;
  const { folder, name } = splitPath(path);
  doc = { path, name, folder, outOverride: null, analysis: null, error: null };
  resampleTotal = 0;
  void runAnalysis();
  const recentFiles = [path, ...settings.recentFiles.filter((p) => p !== path)].slice(0, 10);
  const patch: Partial<Settings> = { recentFiles };
  if (folder && folder !== settings.lastpath) patch.lastpath = folder;
  settings = { ...settings, ...patch };
  void saveSettings(patch).catch(showSaveError);
}

// ── The job (real in the app; simulated in a plain browser preview) ─────
interface JobProgress {
  phase: (typeof PHASES)[number];
  done: number;
  total: number;
  percent: number;
}
interface JobSummary {
  output: string;
  outputSize: number;
  pages: number;
  resampled: number;
  removed: number;
  leftUnsupported: number;
  shared: number;
  lightened: number;
  recolored: number;
  deviceGray: number;
  debugDir: string | null;
  seconds: number;
}
let job: JobProgress = { phase: "read", done: 0, total: 0, percent: 0 };
let summary: JobSummary | null = null;
let jobError: string | null = null;
let stopping = false;

function phaseIndex(): number {
  return Math.max(0, PHASES.indexOf(job.phase));
}

function timeLeft(): string {
  const elapsed = (performance.now() - startedAt) / 1000;
  const run = progress - SCAN_END;
  if (run < 3 || elapsed < 2) return "";
  const left = Math.max(1, Math.round((elapsed / run) * (100 - progress)));
  const text = left < 60 ? t("time.sec", { s: left }) : t("time.min", { m: Math.floor(left / 60), s: left % 60 });
  return t("prog.left", { time: text });
}

function jobErrorText(e: string): string {
  const code = e.split(":")[0];
  const known = ["encrypted", "noPages", "open", "image", "rewrite", "write", "sameFile", "busy"];
  return known.includes(code) ? t(`err.job.${code}`) : t("err.job.other");
}

function onJobProgress(p: JobProgress) {
  if (status !== "running") return;
  job = p;
  if (p.phase === "resample") resampleTotal = p.total;
  progress = p.percent;
  render();
}

async function start() {
  if (!doc?.analysis || status === "running" || status === "analyzing" || !hasWork()) return;
  if (!outPath(doc)) {
    // "Ask every time": choose where to save before starting.
    if (!(await saveAs())) return;
  }
  const out = outPath(doc)!;
  status = "running";
  stopping = false;
  summary = null;
  jobError = null;
  resampleTotal = workCount();
  job = { phase: "read", done: 0, total: 1, percent: 0 };
  progress = 0;
  startedAt = performance.now();
  render();
  if (!inTauri) return simulate();
  let unlisten: (() => void) | undefined;
  try {
    unlisten = await listen<JobProgress>("job-progress", ({ payload }) => onJobProgress(payload));
    summary = await invoke<JobSummary>("start_job", { path: doc.path, output: out });
    status = "done";
    progress = 100;
  } catch (e) {
    const msg = String(e);
    if (msg === "cancelled") {
      status = "stopped";
    } else {
      status = "failed";
      jobError = msg;
    }
  } finally {
    unlisten?.();
    stopping = false;
    render();
  }
}

/** Browser preview only: walks through the phases with the analysis numbers. */
function simulate() {
  const todo = workCount();
  timer = window.setInterval(() => {
    progress = Math.min(100, progress + 0.5);
    const i = progress < 10 ? 0 : progress < SCAN_END ? 1 : progress < 85 ? 2 : progress < 95 ? 3 : 4;
    const done = i === 2 ? Math.round(((progress - SCAN_END) / 65) * todo) : 0;
    job = { phase: PHASES[i], done, total: i === 2 ? todo : 1, percent: progress };
    if (progress >= 100) {
      window.clearInterval(timer);
      status = "done";
      summary = { output: outPath(doc!) ?? "", outputSize: 0, pages: doc!.analysis!.scan.pages, resampled: todo, removed: doc!.analysis!.scan.counts.remove, leftUnsupported: doc!.analysis!.scan.unsupported, shared: 0, lightened: 0, recolored: 0, deviceGray: 0, debugDir: null, seconds: 0 };
    }
    render();
  }, 40);
}

function stop() {
  if (status !== "running" || stopping) return;
  stopping = true;
  if (inTauri) {
    void invoke("cancel_job").catch(() => {
      stopping = false;
      render();
      showBannerError("err.stop");
    });
  } else {
    window.clearInterval(timer);
    status = "stopped";
    stopping = false;
  }
  render();
}

function reveal(path: string | null | undefined) {
  if (inTauri && path) void invoke("reveal", { path }).catch(() => showBannerError("err.reveal"));
}

async function openPdf() {
  if (status === "running") return;
  if (!inTauri) return setDoc("/Users/demo/Lavori/Manga_vol12_interno.pdf");
  const picked = await open({
    multiple: false,
    directory: false,
    defaultPath: settings.lastpath || undefined,
    filters: [{ name: t("dialog.pdf"), extensions: ["pdf"] }],
  }).catch(() => showBannerError("err.dialog"));
  if (typeof picked === "string") setDoc(picked);
}

/** Lets the user choose the output file for the current PDF; true if chosen. */
async function saveAs(): Promise<boolean> {
  if (!doc || status === "running" || !inTauri) return false;
  const suggested = outPath(doc) ?? `${doc.folder}${sep}${settings.outputPrefix}${doc.name}`;
  const picked = await save({ defaultPath: suggested, filters: [{ name: t("dialog.pdf"), extensions: ["pdf"] }] }).catch(() => {
    showBannerError("err.dialog");
    return null;
  });
  if (!picked) return false;
  doc.outOverride = picked;
  render();
  return true;
}

function openSettings(pane?: string) {
  if (!inTauri) return;
  void invoke("open_settings", { pane: pane ?? null }).catch(() => showBannerError("err.settings"));
}

// ── Rendering ───────────────────────────────────────────────────────────
const ICON_DONE = '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="7" fill="currentColor"/><path d="m5 8.2 2 2 4-4.4" stroke="#fff" stroke-width="1.6" fill="none" stroke-linecap="round" stroke-linejoin="round"/></svg>';
const ICON_NOW = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M8 1.5a6.5 6.5 0 1 1-6.5 6.5"/></svg>';
const ICON_TODO = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><circle cx="8" cy="8" r="6.5"/></svg>';

function esc(s: string): string {
  return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}

/** The banner is used only to report save problems. */
function renderBanner() {
  const banner = $("banner");
  if (!banner.classList.contains("error")) banner.hidden = true;
}

function renderSidebar() {
  const sel = $<HTMLSelectElement>("printer");
  sel.innerHTML = "";
  for (const p of settings.printers) sel.add(new Option(p.name));
  sel.selectedIndex = settings.selectedPrinter;
  const p = settings.printers[settings.selectedPrinter];
  $("printerDpi").textContent = p ? `${fmtDpi(p.x)} × ${fmtDpi(p.y)} dpi` : "";
  fillFields(document, settings);
  renderBanner();
}

function actionLabel(img: PlacedImage): string {
  return img.unsupported ? t("act.unsupported", { f: img.unsupported.replace("Decode", "") }) : t(`act.${img.action}`);
}

function renderPlan() {
  const a = doc?.analysis;
  $("planCard").hidden = !a;
  if (!a) return;
  const s = a.scan;
  const res = a.printer.x === a.printer.y ? fmtDpi(a.printer.x) : `${fmtDpi(a.printer.x)} × ${fmtDpi(a.printer.y)}`;
  const rows: [string, number][] = [
    [t("plan.resize", { res }), s.counts.resize],
    [t("plan.remove"), s.counts.remove],
    [t("plan.lighten"), s.counts.lightenOnly],
    [t("plan.devicegray"), s.counts.deviceGrayOnly],
    [t("plan.ok"), s.alreadyOk],
  ];
  $("planList").innerHTML = rows
    .map(([label, n]) => `<li class="${n ? "" : "zero"}"><span>${esc(label)}</span><b>${fmt(n)}</b></li>`)
    .join("");

  const warnings: string[] = [];
  if (s.unsupported > 0) {
    const formats = [...new Set(s.images.filter((i) => i.unsupported).map((i) => i.unsupported!.replace("Decode", "")))].join(", ");
    warnings.push(t("plan.unsupported", { n: fmt(s.unsupported), formats }));
  }
  if (s.unreadablePages.length) warnings.push(t("plan.unreadable", { pages: s.unreadablePages.slice(0, 20).join(", ") }));
  if (workCount() === 0 && s.counts.remove === 0) warnings.push(t("plan.nothing"));
  $("planWarn").hidden = warnings.length === 0;
  $("planWarn").textContent = warnings.join(" ");

  const shown = s.images.slice(0, MAX_ROWS);
  $("planRows").innerHTML = shown
    .map((i) => {
      const resNow = i.resX === i.resY ? fmtDpi(Math.round(i.resX * 10) / 10) : `${fmtDpi(Math.round(i.resX))}×${fmtDpi(Math.round(i.resY))}`;
      const target = i.action === "remove" ? "—" : `${fmt(i.resizeW)}×${fmt(i.resizeH)}`;
      return `<tr><td class="n">${i.page}</td><td>${esc(i.objectName)}</td><td class="n">${fmt(i.pixelWidth)}×${fmt(i.pixelHeight)}</td>` +
        `<td class="n">${resNow}</td><td class="n">${target}</td><td class="${i.unsupported ? "warn" : ""}">${esc(actionLabel(i))}</td></tr>`;
    })
    .join("");
  $("planMore").hidden = s.images.length <= MAX_ROWS;
  $("planMore").textContent = t("plan.more", { shown: fmt(MAX_ROWS), total: fmt(s.images.length) });
}

function syncMenuState(canOpen: boolean, canSaveAs: boolean, canStart: boolean, canStop: boolean) {
  if (!inTauri) return;
  const key = `${+canOpen}${+canSaveAs}${+canStart}${+canStop}`;
  if (key === lastMenuKey) return;
  lastMenuKey = key;
  void invoke("set_ui_state", { canOpen, canSaveAs, canStart, canStop }).catch(() => {});
}

function render() {
  const running = status === "running";
  const analyzing = status === "analyzing";
  const a = doc?.analysis ?? null;
  const cur = phaseIndex();
  const todo = workCount();
  // images resampled so far: live during the phase, all of them once it is over
  const runtimeUnsupported = summary && a ? Math.max(0, summary.leftUnsupported - a.scan.unsupported) : 0;
  const completedResample = summary ? Math.max(summary.resampled, resampleTotal - runtimeUnsupported) : resampleTotal;
  const done = job.phase === "resample" ? job.done : cur > 2 || status === "done" ? completedResample : 0;
  const resampleTarget = status === "done" ? completedResample : (running || status === "stopped" || status === "failed") && cur >= 2 ? resampleTotal : todo;
  const canStart = !!a && !running && !analyzing && hasWork();
  const canStop = running && !stopping;
  const canOpen = !running;
  const canSaveAs = !!doc && !running;

  // toolbar
  $("docTitle").textContent = doc?.name ?? "JBJ";
  $("docStatus").textContent = t(`status.${status}`);
  $<HTMLButtonElement>("btnStart").disabled = !canStart;
  $<HTMLButtonElement>("btnStop").disabled = !canStop;
  $<HTMLButtonElement>("btnReveal").disabled = !(status === "done" && summary?.output);
  $<HTMLButtonElement>("btnOpen").disabled = !canOpen;

  // document tile
  $("doc").classList.toggle("empty", !doc);
  $("docPath").hidden = !doc;
  $("btnChange").hidden = !doc;
  $<HTMLButtonElement>("btnChange").disabled = running;
  if (doc) {
    $("docName").removeAttribute("data-i18n");
    $("docMeta").removeAttribute("data-i18n");
    $("docName").textContent = doc.name;
    $("docMeta").textContent = a
      ? t("doc.meta.real", {
          pages: fmt(a.scan.pages),
          size: fmt(a.fileSize / 1_048_576, 1),
          images: fmt(a.scan.imagesSeen),
          bitmaps: fmt(a.scan.bitmapsSeen),
        })
      : doc.error
        ? errorText(doc.error)
        : "";
    $("docMeta").classList.toggle("error", !!doc.error);
    const out = outPath(doc);
    if (out) {
      const parts = splitPath(out);
      $("outFolder").textContent = splitPath(parts.folder).name || parts.folder;
      $("outName").textContent = parts.name;
    } else {
      $("outFolder").textContent = "";
      $("outName").textContent = t("doc.askOnStart");
    }
  } else {
    $("docName").dataset.i18n = "doc.empty.title";
    $("docMeta").dataset.i18n = "doc.empty.text";
    $("docName").textContent = t("doc.empty.title");
    $("docMeta").textContent = t("doc.empty.text");
    $("docMeta").classList.remove("error");
  }

  // progress card
  const pct = Math.floor(progress);
  ($("progBar").firstElementChild as HTMLElement).style.width = `${progress}%`;
  $("progBar").setAttribute("aria-valuenow", String(pct));
  let title = t("prog.idle");
  let left = "";
  let right = "";
  if (analyzing) {
    title = t(scanPage >= scanTotal && scanTotal > 0 ? "phase.find" : "phase.read");
    left = scanTotal ? t("prog.analyzing", { n: fmt(scanPage), total: fmt(scanTotal) }) : "";
  } else if (running) {
    title = stopping ? t("status.stopping") : t(`phase.${job.phase}`);
    left = job.phase === "resample" ? t("prog.image", { n: fmt(job.done), total: fmt(job.total) }) : job.phase === "find" && job.total ? t("prog.analyzing", { n: fmt(job.done), total: fmt(job.total) }) : "";
    right = timeLeft();
  } else if (status === "done" && summary) {
    title = t("status.done");
    left = t("prog.done.real", { images: fmt(summary.resampled), removed: fmt(summary.removed), size: fmt(summary.outputSize / 1_048_576, 1), s: fmt(summary.seconds, 1) });
    const notes: string[] = [];
    if (summary.leftUnsupported) notes.push(t("prog.note.unsupported", { n: fmt(summary.leftUnsupported) }));
    if (summary.lightened) notes.push(t("prog.note.lightened", { n: fmt(summary.lightened) }));
    if (summary.recolored) notes.push(t("prog.note.recolored", { n: fmt(summary.recolored), p: fmt(Math.round(settings.maskBlackLevel * 100)) }));
    if (summary.deviceGray) notes.push(t("prog.note.deviceGray", { n: fmt(summary.deviceGray) }));
    right = notes.join(" · ");
  } else if (status === "stopped") {
    title = t("status.stopped");
    left = t("prog.stopped");
  } else if (status === "failed" && jobError) {
    title = t("err.job.title");
    left = jobErrorText(jobError);
  } else if (doc?.error) {
    title = t("err.analysisTitle");
    left = errorText(doc.error);
  } else if (a) {
    left = t("prog.ready", { n: fmt(todo) });
  }
  $("progTitle").textContent = title;
  $("progPct").textContent = running || analyzing || status === "done" ? `${pct}%` : "";
  $("progLeft").classList.toggle("error", status === "failed");
  $("progLeft").textContent = left;
  $("progRight").textContent = right;

  // phases
  const info: Record<string, string> = a
    ? {
        read: t("phase.read.info", { pages: fmt(a.scan.pages) }),
        find: t("phase.find.real", { images: fmt(a.scan.imagesSeen), todo: fmt(todo) }),
        resample: t("phase.resample.info", { n: fmt(done), total: fmt(resampleTarget) }),
        rewrite: "",
        save: "",
      }
    : {};
  $("phases").innerHTML = PHASES.map((ph, i) => {
    let cls = "";
    let icon = ICON_TODO;
    let extra = "";
    const scanPhase = i < 2;
    if ((scanPhase && a && !running) || status === "done" || ((running || status === "stopped" || status === "failed") && i < cur)) {
      cls = "done";
      icon = ICON_DONE;
      extra = info[ph] ?? "";
    } else if ((analyzing && i === (scanPage >= scanTotal && scanTotal > 0 ? 1 : 0)) || (running && i === cur)) {
      cls = "now";
      icon = ICON_NOW;
      extra = ph === "resample" ? info[ph] : ph === "read" && scanTotal ? t("prog.analyzing", { n: fmt(scanPage), total: fmt(scanTotal) }) : "";
    }
    return `<li class="${cls}">${icon}<span>${t(`phase.${ph}`)}</span><small>${extra}</small></li>`;
  }).join("");

  renderPlan();
  syncMenuState(canOpen, canSaveAs, canStart, canStop);
}

// ── Wiring ──────────────────────────────────────────────────────────────
function shortcutLabel() {
  $("settingsShortcut").textContent = document.documentElement.classList.contains("mac") ? "(⌘,)" : "(Ctrl+,)";
}

$("btnOpen").addEventListener("click", openPdf);
$("btnHelp").addEventListener("click", () => void openGuide().catch(() => showBannerError("err.guide")));
$("btnChange").addEventListener("click", saveAs);
$("btnStart").addEventListener("click", () => void start());
$("btnStop").addEventListener("click", stop);
$("btnReveal").addEventListener("click", () => reveal(summary?.output));
$("managePrinters").addEventListener("click", () => openSettings("printers"));
$("openSettingsBlacks").addEventListener("click", () => openSettings("blacks"));
$("printer").addEventListener("change", () =>
  void saveSettings({ selectedPrinter: $<HTMLSelectElement>("printer").selectedIndex }).catch(showSaveError),
);
// Sidebar switches and menus save at once; the saved (validated) value comes back via onSettingsChanged.
bindFields(document.querySelector("aside")!, (patch, el) => {
  if (Object.keys(patch).length) void saveSettings(patch).then((saved) => fillField(el, saved)).catch(showSaveError);
  else fillField(el, settings);
});

let bannerTimer: number | undefined;
/** Shows a save problem in the window (not a blocking alert) and puts the saved values back. */
function showSaveError() {
  renderSidebar();
  showBannerError("err.save");
}

function showBannerError(key: string) {
  const banner = $("banner");
  banner.hidden = false;
  banner.textContent = t(key);
  banner.classList.add("error");
  window.clearTimeout(bannerTimer);
  bannerTimer = window.setTimeout(() => {
    banner.classList.remove("error");
    banner.textContent = "";
    renderBanner();
  }, 8000);
}

async function applySettings(next: Settings) {
  settings = next;
  const l = await effectiveLanguage(next);
  if (l !== lang()) setLang(l);
  renderSidebar();
  // Printer or processing options changed: the decisions must be made again.
  const changed = scanSignature(next) !== lastSignature;
  if (doc && changed && (status === "analyzing" || status === "ready" || status === "done" || status === "stopped" || status === "failed")) {
    void runAnalysis();
  } else {
    render();
  }
}
onSettingsChanged((s) => void applySettings(s));

if (inTauri) {
  // Native menu commands (ids defined in src-tauri/src/lib.rs)
  void listen<string>("menu", ({ payload }) => {
    if (payload === "open_pdf") void openPdf();
    else if (payload === "save_as") void saveAs();
    else if (payload === "start") void start();
    else if (payload === "stop") stop();
  });
  void listen<string>("open-recent", ({ payload }) => {
    if (payload) setDoc(payload);
  });

  // Drag and drop a PDF onto the window
  void getCurrentWebview().onDragDropEvent((event) => {
    const content = $("content");
    const p = event.payload;
    if (p.type === "enter" || p.type === "over") content.classList.toggle("dragging", status !== "running");
    else if (p.type === "leave") content.classList.remove("dragging");
    else if (p.type === "drop") {
      content.classList.remove("dragging");
      const pdf = p.paths.find((x) => x.toLowerCase().endsWith(".pdf"));
      if (pdf) setDoc(pdf);
    }
  });
}

if (!document.documentElement.classList.contains("mac")) {
  const reveal = $("btnReveal");
  reveal.dataset.i18nTitle = "tb.reveal.folder";
  reveal.dataset.i18nAria = "tb.reveal.folder";
}
applyI18n();
shortcutLabel();
void loadSettings().then((s) => {
  lastSignature = scanSignature(s);
  return applySettings(s);
});
