import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { message, open, save } from "@tauri-apps/plugin-dialog";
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

type Phase = "read" | "find" | "resample" | "rewrite" | "verify" | "save";
const BASE_PHASES: readonly Phase[] = ["read", "find", "resample", "rewrite", "save"];
const VERIFY_PHASES: readonly Phase[] = ["read", "find", "resample", "rewrite", "verify", "save"];
/** Share of the progress bar for the scan phase (read + find = 20 %). */
const SCAN_END = 20;
/** Rows shown in the image details table. */
const MAX_ROWS = 400;

function activePhases(): readonly Phase[] {
  return settings?.conformanceCheck ? VERIFY_PHASES : BASE_PHASES;
}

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
  if (code.startsWith("unreadablePage:")) {
    const pageRaw = code.slice("unreadablePage:".length).trim().split(":")[0].trim();
    const pageNum = Number(pageRaw);
    return t("err.unreadablePage", { page: Number.isFinite(pageNum) && pageNum > 0 ? fmt(pageNum) : pageRaw });
  }
  if (code.startsWith("tooLarge:")) return tooLargeText(code.slice("tooLarge:".length));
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
  summary = null;
  jobError = null;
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
  summary = null;
  jobError = null;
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
  phase: Phase;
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
  untouchedPages: number[];
  unreadablePages: number[];
  overprintSkippedDg: number;
  inlineImages: number;
  copydotFallbacks: number;
  specialBitmaps: number;
  blackLevelPercent: number;
  hasSignature: boolean;
  verifiedPages: number;
}
interface SettingsIssue {
  unreadable: boolean;
  fields: string[];
  backup: string | null;
}
let job: JobProgress = { phase: "read", done: 0, total: 0, percent: 0 };
let summary: JobSummary | null = null;
let jobError: string | null = null;
let stopping = false;

function phaseIndex(): number {
  return Math.max(0, activePhases().indexOf(job.phase));
}

function timeLeft(): string {
  const elapsed = (performance.now() - startedAt) / 1000;
  const run = progress - SCAN_END;
  if (run < 3 || elapsed < 2) return "";
  const left = Math.max(1, Math.round((elapsed / run) * (100 - progress)));
  const text = left < 60 ? t("time.sec", { s: left }) : t("time.min", { m: Math.floor(left / 60), s: left % 60 });
  return t("prog.left", { time: text });
}

function fmtSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return `0 ${"MB"}`;
  if (bytes >= 1_073_741_824) return `${fmt(bytes / 1_073_741_824, 1)} GB`;
  return `${fmt(Math.max(0.1, bytes / 1_048_576), 1)} MB`;
}

/** "page 3 image Im0: …" (job) or "3: …" (scan): the page, when there is one. */
function tooLargeText(detail: string): string {
  const m = detail.match(/\bpage\s+(\d+)\b/) ?? detail.trim().match(/^(\d+)\s*:/);
  return m ? t("err.job.tooLargePage", { page: fmt(Number(m[1])) }) : t("err.job.tooLarge");
}

function jobErrorText(e: string): string {
  const colon = e.indexOf(":");
  const code = colon >= 0 ? e.slice(0, colon) : e;
  const detail = colon >= 0 ? e.slice(colon + 1).trim() : "";
  if (code === "noSpace") {
    const [need, free] = detail.split(/\s+/).map(Number);
    return t("err.job.noSpace", { need: fmtSize(need || 0), free: fmtSize(free || 0) });
  }
  if (code === "unreadablePage") {
    const pageRaw = detail.split(":")[0].trim();
    const pageNum = Number(pageRaw);
    return t("err.job.unreadablePage", { page: Number.isFinite(pageNum) && pageNum > 0 ? fmt(pageNum) : pageRaw });
  }
  if (code === "tooLarge") return tooLargeText(detail);
  if (code === "image") {
    const m = detail.match(/\bpage\s+(\d+)\b/);
    if (m) return t("err.job.imagePage", { page: fmt(Number(m[1])) });
  }
  if (code === "structure") {
    const pageNum = Number(detail.split(":")[0].trim());
    return Number.isFinite(pageNum) && pageNum > 0 ? t("err.job.structure", { page: fmt(pageNum) }) : t("err.job.structureFile");
  }
  if (code === "conformanceOverlay" || code === "conformanceImage" || code === "conformanceRemoval") {
    const pageRaw = detail.split(":")[0].trim();
    const pageNum = Number(pageRaw);
    return t(`err.job.${code}`, { page: Number.isFinite(pageNum) && pageNum > 0 ? fmt(pageNum) : pageRaw });
  }
  const known = ["encrypted", "noPages", "open", "image", "rewrite", "write", "sameFile", "conformanceInternal", "busy"];
  return known.includes(code) ? t(`err.job.${code}`) : t("err.job.other");
}

function onJobProgress(p: JobProgress) {
  if (status !== "running") return;
  job = p;
  if (p.phase === "resample") resampleTotal = p.total;
  progress = p.percent;
  render();
}

/** The automatic output name already exists: replace it, keep both ("name (2).pdf"), or cancel. */
async function confirmOutput(d: Doc, out: string): Promise<string | null> {
  // a path picked with Save As… was already confirmed by the system dialog
  if (!inTauri || d.outOverride || !(await invoke<boolean>("output_exists", { path: out }).catch(() => false))) return out;
  const replaceLabel = t("out.exists.replace");
  const keepLabel = t("out.exists.keep");
  const cancelLabel = t("out.exists.cancel");
  const choice = await message(t("out.exists.text", { name: splitPath(out).name }), {
    title: t("out.exists.title"),
    kind: "warning",
    buttons: { yes: replaceLabel, no: keepLabel, cancel: cancelLabel },
  }).catch(() => cancelLabel);
  if (choice === replaceLabel) return out;
  if (choice === keepLabel) return invoke<string>("free_output_path", { path: out });
  return null;
}

let starting = false;

function untouchedNote(pages: number[] | undefined): string {
  if (!pages?.length) return "";
  const list = pages.slice(0, 8).map((p) => fmt(p)).join(", ") + (pages.length > 8 ? "…" : "");
  return t(pages.length === 1 ? "prog.note.untouched1" : "prog.note.untouched", { pages: list });
}

function unreadableNote(pages: number[] | undefined): string {
  if (!pages?.length) return "";
  const list = pages.slice(0, 8).map((p) => fmt(p)).join(", ") + (pages.length > 8 ? "…" : "");
  return t(pages.length === 1 ? "prog.note.unreadable1" : "prog.note.unreadable", { pages: list });
}

function overprintNote(n: number | undefined): string {
  if (!n) return "";
  return t(n === 1 ? "prog.note.overprint1" : "prog.note.overprint", { n: fmt(n) });
}

function inlineNote(n: number | undefined): string {
  if (!n) return "";
  return t(n === 1 ? "prog.note.inline1" : "prog.note.inline", { n: fmt(n) });
}

function specialNote(n: number | undefined): string {
  if (!n) return "";
  return t(n === 1 ? "prog.note.special1" : "prog.note.special", { n: fmt(n) });
}

function copydotFallbackNote(n: number | undefined): string {
  if (!n) return "";
  return t(n === 1 ? "prog.note.copydotFallback1" : "prog.note.copydotFallback", { n: fmt(n) });
}

function signatureNote(hasSig: boolean | undefined): string {
  return hasSig ? t("prog.note.signature") : "";
}

const SETTING_LABEL_KEYS: Record<string, string> = {
  language: "set.language",
  printers: "pane.printers",
  selectedPrinter: "pane.printers",
  outputFolder: "set.outFolder",
  outputPrefix: "set.prefix",
  enableResize: "opt.resize",
  enableRemoveStrips: "opt.trim",
  grayscale: "opt.gray",
  adaptiveDownscale: "opt.adaptive",
  blackLift: "rs.lift",
  algorithm: "opt.algorithm",
  ditherMode: "opt.dither",
  antiAlias: "rs.aaMin",
  antiAliasMax: "rs.aaMax",
  lightenSolidBlacks: "opt.lighten",
  blackCoverage: "opt.coverage",
  blackReliefEdgeKeepPixels: "bl.edge",
  blackReliefMinSolidAreaPixels: "bl.area",
  solidBlackThreshold: "bl.threshold",
  maskBlackLevel: "opt.kvalue",
  rewriteBlack: "opt.kink",
  deviceGray: "opt.devicegray",
  conformanceCheck: "opt.conformance",
  debug: "adv.debug",
};

/** The label the operator sees for a settings key, else the key itself. */
function settingLabel(key: string): string {
  const mapKey = SETTING_LABEL_KEYS[key];
  if (mapKey) return t(mapKey).replace(/:$/, "");
  const el = document.querySelector(`[data-key="${CSS.escape(key)}"]`);
  const id = el?.closest(".row")?.querySelector("[data-i18n]")?.getAttribute("data-i18n") ?? el?.getAttribute("data-i18n-aria");
  return id ? t(id).replace(/:$/, "") : key;
}

/** Id of the job being started or running: a Stop pressed before the core registers it still counts. */
let jobId = 0;
let jobSeq = Date.now();

async function start() {
  if (!doc?.analysis || status === "running" || status === "analyzing" || !hasWork() || starting) return;
  const startDoc = doc;
  starting = true;
  let out: string | null;
  try {
    if (!outPath(startDoc)) {
      // "Ask every time": choose where to save before starting.
      if (!(await saveAs(startDoc))) return;
    }
    if (doc !== startDoc) return;
    out = await confirmOutput(startDoc, outPath(startDoc)!);
  } catch {
    showBannerError("err.dialog");
    return;
  } finally {
    starting = false;
  }
  if (!out || doc !== startDoc) return;
  // the dialogs above are awaited: the state may have changed meanwhile
  if ((status as Status) === "running" || !startDoc.analysis) return;
  jobId = ++jobSeq;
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
    summary = await invoke<JobSummary>("start_job", { path: startDoc.path, output: out, jobId });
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
  const pages = doc!.analysis!.scan.pages;
  const withVerify = settings.conformanceCheck;
  timer = window.setInterval(() => {
    progress = Math.min(100, progress + 0.5);
    let i: number;
    let done = 0;
    let total = 1;
    if (withVerify) {
      i = progress < 10 ? 0 : progress < SCAN_END ? 1 : progress < 75 ? 2 : progress < 83 ? 3 : progress < 96 ? 4 : 5;
      if (i === 2) {
        done = Math.round(((progress - SCAN_END) / 55) * todo);
        total = todo;
      } else if (i === 4) {
        done = Math.round(((progress - 83) / 13) * pages);
        total = pages;
      }
    } else {
      i = progress < 10 ? 0 : progress < SCAN_END ? 1 : progress < 85 ? 2 : progress < 95 ? 3 : 4;
      if (i === 2) {
        done = Math.round(((progress - SCAN_END) / 65) * todo);
        total = todo;
      }
    }
    job = { phase: activePhases()[i], done, total, percent: progress };
    if (progress >= 100) {
      window.clearInterval(timer);
      status = "done";
      summary = {
        output: outPath(doc!) ?? "",
        outputSize: 0,
        pages,
        resampled: todo,
        removed: doc!.analysis!.scan.counts.remove,
        leftUnsupported: doc!.analysis!.scan.unsupported,
        shared: 0,
        lightened: 0,
        recolored: 0,
        deviceGray: 0,
        debugDir: null,
        seconds: 0,
        untouchedPages: doc!.analysis!.scan.untouchedPages,
        unreadablePages: doc!.analysis!.scan.unreadablePages,
        overprintSkippedDg: doc!.analysis!.scan.overprintSkippedDg,
        inlineImages: doc!.analysis!.scan.inlineImages,
        copydotFallbacks: 0,
        specialBitmaps: doc!.analysis!.scan.specialBitmaps,
        blackLevelPercent: Math.round(settings.maskBlackLevel * 100),
        hasSignature: doc!.analysis!.scan.hasSignature,
        verifiedPages: withVerify ? Math.max(0, pages - doc!.analysis!.scan.untouchedPages.length - doc!.analysis!.scan.unreadablePages.length) : 0,
      };
    }
    render();
  }, 40);
}

function stop() {
  if (status !== "running" || stopping) return;
  stopping = true;
  if (inTauri) {
    void invoke("cancel_job", { jobId }).catch(() => {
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
async function saveAs(targetDoc: Doc | null = doc): Promise<boolean> {
  if (!targetDoc || status === "running" || !inTauri) return false;
  const suggested = outPath(targetDoc) ?? `${targetDoc.folder}${sep}${settings.outputPrefix}${targetDoc.name}`;
  const picked = await save({ defaultPath: suggested, filters: [{ name: t("dialog.pdf"), extensions: ["pdf"] }] }).catch(() => {
    showBannerError("err.dialog");
    return null;
  });
  if (!picked || doc !== targetDoc) return false;
  targetDoc.outOverride = picked;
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

let startupIssue: { text: string; title: string } | null = null;
let transientBanner = false;

/** Shows a sticky startup warning (if any) when no transient save/dialog error is active. */
function renderBanner() {
  const banner = $("banner");
  if (transientBanner) return;
  if (startupIssue) {
    banner.hidden = false;
    banner.classList.add("error");
    banner.textContent = startupIssue.text;
    banner.title = startupIssue.title;
  } else {
    banner.classList.remove("error");
    banner.textContent = "";
    banner.title = "";
    banner.hidden = true;
  }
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
  if (img.unsupported) return t("act.unsupported", { f: img.unsupported.replace("Decode", "") });
  if (img.pageUntouched) return t("act.pageUntouched");
  const base = t(`act.${img.action}`);
  return img.overprintSkippedDg ? `${base} (${t("act.overprintKept")})` : base;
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
  if (s.untouchedPages.length) {
    const pagesList = s.untouchedPages.slice(0, 20).map((p) => fmt(p)).join(", ") + (s.untouchedPages.length > 20 ? "…" : "");
    const formats = s.untouchedFormats.map((f) => f.replace("Decode", "")).join(", ");
    warnings.push(t(s.untouchedPages.length === 1 ? "plan.untouched1" : "plan.untouched", { pages: pagesList, formats }));
  }
  if (s.unreadablePages.length) {
    const list = s.unreadablePages.slice(0, 12).map((p) => fmt(p)).join(", ") + (s.unreadablePages.length > 12 ? "…" : "");
    warnings.push(t(s.unreadablePages.length === 1 ? "plan.unreadable1" : "plan.unreadable", { pages: list }));
  }
  const extraUnsupported = s.images.filter((i) => !i.pageUntouched && i.unsupported);
  if (extraUnsupported.length > 0) {
    const formats = [...new Set(extraUnsupported.map((i) => i.unsupported!.replace("Decode", "")))].join(", ");
    warnings.push(t("plan.unsupported", { n: fmt(extraUnsupported.length), formats }));
  }
  if (s.overprintSkippedDg > 0) {
    warnings.push(t(s.overprintSkippedDg === 1 ? "plan.overprint1" : "plan.overprint", { n: fmt(s.overprintSkippedDg) }));
  }
  if (s.calibratedGrayOverprint > 0) {
    warnings.push(t(s.calibratedGrayOverprint === 1 ? "plan.calGrayOverprint1" : "plan.calGrayOverprint", { n: fmt(s.calibratedGrayOverprint) }));
  }
  if (s.iccCurveSkippedDg > 0) {
    warnings.push(t(s.iccCurveSkippedDg === 1 ? "plan.iccCurve1" : "plan.iccCurve", { n: fmt(s.iccCurveSkippedDg) }));
  }
  if (s.inlineImages > 0) {
    warnings.push(t(s.inlineImages === 1 ? "plan.inline1" : "plan.inline", { n: fmt(s.inlineImages) }));
  }
  if (s.specialBitmaps > 0) {
    warnings.push(t(s.specialBitmaps === 1 ? "plan.special1" : "plan.special", { n: fmt(s.specialBitmaps) }));
  }
  if (s.hasSignature) {
    warnings.push(t("plan.signature"));
  }
  if (workCount() === 0 && s.counts.remove === 0 && s.untouchedPages.length === 0 && s.unreadablePages.length === 0 && s.inlineImages === 0 && s.specialBitmaps === 0) warnings.push(t("plan.nothing"));
  $("planWarn").hidden = warnings.length === 0;
  $("planWarn").textContent = warnings.join(" ");

  const shown = s.images.slice(0, MAX_ROWS);
  $("planRows").innerHTML = shown
    .map((i) => {
      const resNow = i.resX === i.resY ? fmtDpi(Math.round(i.resX * 10) / 10) : `${fmtDpi(Math.round(i.resX))}×${fmtDpi(Math.round(i.resY))}`;
      const target = i.pageUntouched || i.unsupported || i.action === "remove" ? "—" : `${fmt(i.resizeW)}×${fmt(i.resizeH)}`;
      const cls = i.unsupported || i.pageUntouched || i.overprintSkippedDg ? "warn" : "";
      return `<tr><td class="n">${i.page}</td><td>${esc(i.objectName)}</td><td class="n">${fmt(i.pixelWidth)}×${fmt(i.pixelHeight)}</td>` +
        `<td class="n">${resNow}</td><td class="n">${target}</td><td class="${cls}">${esc(actionLabel(i))}</td></tr>`;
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
  // the options of a running job are fixed: the sidebar is locked until it ends
  const side = document.querySelector<HTMLElement>("aside .side")!;
  side.inert = running;
  side.classList.toggle("locked", running);
  side.title = running ? t("side.locked") : "";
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
    const out = status === "done" && summary?.output ? summary.output : outPath(doc);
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
    left =
      job.phase === "resample"
        ? t("prog.image", { n: fmt(job.done), total: fmt(job.total) })
        : (job.phase === "find" || job.phase === "verify") && job.total
          ? t("prog.analyzing", { n: fmt(job.done), total: fmt(job.total) })
          : "";
    right = timeLeft();
  } else if (status === "done" && summary) {
    title = t("status.done");
    left = t("prog.done.real", { images: fmt(summary.resampled), removed: fmt(summary.removed), size: fmt(summary.outputSize / 1_048_576, 1), s: fmt(summary.seconds, 1) });
    const notes: string[] = [];
    if (summary.verifiedPages > 0) {
      notes.push(t(summary.verifiedPages === 1 ? "prog.note.verified1" : "prog.note.verified", { n: fmt(summary.verifiedPages) }));
    }
    const untouched = untouchedNote(summary.untouchedPages);
    if (untouched) notes.push(untouched);
    const unreadable = unreadableNote(summary.unreadablePages);
    if (unreadable) notes.push(unreadable);
    const untouchedUnsupported = a ? a.scan.images.filter((i) => i.pageUntouched && i.unsupported).length : 0;
    const extraUnsupported = Math.max(0, summary.leftUnsupported - untouchedUnsupported);
    if (extraUnsupported > 0) notes.push(t("prog.note.unsupported", { n: fmt(extraUnsupported) }));
    const op = overprintNote(summary.overprintSkippedDg);
    if (op) notes.push(op);
    const inl = inlineNote(summary.inlineImages);
    if (inl) notes.push(inl);
    const sp = specialNote(summary.specialBitmaps);
    if (sp) notes.push(sp);
    const fb = copydotFallbackNote(summary.copydotFallbacks);
    if (fb) notes.push(fb);
    const sig = signatureNote(summary.hasSignature);
    if (sig) notes.push(sig);
    if (summary.lightened) notes.push(t("prog.note.lightened", { n: fmt(summary.lightened) }));
    if (summary.recolored) notes.push(t("prog.note.recolored", { n: fmt(summary.recolored), p: fmt(summary.blackLevelPercent) }));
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
    const notes = [untouchedNote(a.scan.untouchedPages), unreadableNote(a.scan.unreadablePages), overprintNote(a.scan.overprintSkippedDg), inlineNote(a.scan.inlineImages), specialNote(a.scan.specialBitmaps), signatureNote(a.scan.hasSignature)].filter(Boolean);
    right = notes.join(" · ");
  }
  $("progTitle").textContent = title;
  $("progPct").textContent = running || analyzing || status === "done" ? `${pct}%` : "";
  $("progLeft").classList.toggle("error", status === "failed" || !!doc?.error);
  $("progLeft").textContent = left;
  $("progRight").textContent = right;

  // phases
  const info: Partial<Record<Phase, string>> = a
    ? {
        read: t("phase.read.info", { pages: fmt(a.scan.pages) }),
        find: t("phase.find.real", { images: fmt(a.scan.imagesSeen), todo: fmt(todo) }),
        resample: t("phase.resample.info", { n: fmt(done), total: fmt(resampleTarget) }),
        verify: status === "done" && summary?.verifiedPages ? t("phase.read.info", { pages: fmt(summary.verifiedPages) }) : "",
      }
    : {};
  $("phases").innerHTML = activePhases()
    .map((ph, i) => {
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
        extra =
          ph === "resample"
            ? (info[ph] ?? "")
            : ph === "read" && scanTotal
              ? t("prog.analyzing", { n: fmt(scanPage), total: fmt(scanTotal) })
              : ph === "verify" && job.total
                ? t("prog.analyzing", { n: fmt(job.done), total: fmt(job.total) })
                : "";
      }
      return `<li class="${cls}">${icon}<span>${t(`phase.${ph}`)}</span><small>${extra}</small></li>`;
    })
    .join("");

  renderPlan();
  syncMenuState(canOpen, canSaveAs, canStart, canStop);
}

// ── Wiring ──────────────────────────────────────────────────────────────
function shortcutLabel() {
  $("settingsShortcut").textContent = document.documentElement.classList.contains("mac") ? "(⌘,)" : "(Ctrl+,)";
}

$("btnOpen").addEventListener("click", openPdf);
$("btnHelp").addEventListener("click", () => void openGuide().catch(() => showBannerError("err.guide")));
$("btnChange").addEventListener("click", () => void saveAs());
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
function showSaveError(e?: unknown) {
  renderSidebar();
  showBannerError(String(e) === "jobRunning" ? "err.jobRunning" : "err.save");
}

function showBannerError(key: string) {
  transientBanner = true;
  const banner = $("banner");
  banner.hidden = false;
  banner.textContent = t(key);
  banner.title = "";
  banner.classList.add("error");
  window.clearTimeout(bannerTimer);
  bannerTimer = window.setTimeout(() => {
    transientBanner = false;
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
void loadSettings()
  .then((s) => {
    lastSignature = scanSignature(s);
    return applySettings(s);
  })
  .then(() => (inTauri ? invoke<SettingsIssue | null>("take_settings_issue") : null))
  .then((issue) => {
    if (!issue) return;
    // stays until clicked: the operator must notice that settings went back to defaults
    startupIssue = {
      text: issue.unreadable ? t("warn.settings.unreadable") : t("warn.settings.fields", { fields: issue.fields.map(settingLabel).join(", ") }),
      title: issue.backup ? t("warn.settings.backup", { path: issue.backup }) : "",
    };
    renderBanner();
    $("banner").addEventListener("click", () => {
      startupIssue = null;
      transientBanner = false;
      renderBanner();
    }, { once: true });
  })
  .catch(() => {});
