// Settings shared by both windows. In the app they live in Rust (settings.json in the
// app config folder); in a plain browser preview they are kept in localStorage.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { parseNum, type Lang } from "./i18n";

export const inTauri = "__TAURI_INTERNALS__" in window;

export interface Printer {
  name: string;
  x: number;
  y: number;
}

export interface Settings {
  language: "" | Lang;
  printers: Printer[];
  selectedPrinter: number;
  outputFolder: "same" | "ask";
  outputPrefix: string;
  lastpath: string;
  recentFiles: string[];
  enableResize: boolean;
  enableRemoveStrips: boolean;
  grayscale: boolean;
  adaptiveDownscale: boolean;
  blackLift: number;
  algorithm: "copydot" | "mitchell" | "lanczos" | "bicubic" | "bspline";
  ditherMode: "bluenoise" | "decorr3";
  antiAlias: number;
  antiAliasMax: number;
  lightenSolidBlacks: boolean;
  blackCoverage: number;
  blackReliefEdgeKeepPixels: number;
  blackReliefMinSolidAreaPixels: number;
  solidBlackThreshold: number;
  maskBlackLevel: number;
  rewriteBlack: boolean;
  deviceGray: boolean;
  conformanceCheck: boolean;
  /** Read JBIG2 images (off by default): otherwise their pages are left intact. */
  jbig2: boolean;
  debug: boolean;
  hotFolders: HotFolder[];
}

/** A watched folder (same fields as `HotFolder` in src-tauri/src/settings.rs). */
export interface HotFolder {
  id: string;
  name: string;
  enabled: boolean;
  /** Root folder holding IN, OUT, DONE, WARNING, ERROR. */
  path: string;
  /** "" = the original file name. */
  outputPrefix: string;
  printerName: string;
  printerX: number;
  printerY: number;
  enableResize: boolean;
  enableRemoveStrips: boolean;
  grayscale: boolean;
  adaptiveDownscale: boolean;
  blackLift: number;
  algorithm: Settings["algorithm"];
  ditherMode: Settings["ditherMode"];
  antiAlias: number;
  antiAliasMax: number;
  lightenSolidBlacks: boolean;
  blackCoverage: number;
  blackReliefEdgeKeepPixels: number;
  blackReliefMinSolidAreaPixels: number;
  solidBlackThreshold: number;
  maskBlackLevel: number;
  rewriteBlack: boolean;
  deviceGray: boolean;
  conformanceCheck: boolean;
  jbig2: boolean;
  debug: boolean;
}

/** Subfolders JBJ keeps inside a hot folder root. */
export const HOT_SUBFOLDERS = ["IN", "OUT", "DONE", "WARNING", "ERROR"] as const;
export type HotSubfolder = (typeof HOT_SUBFOLDERS)[number];

/** A new hot folder with the current options and printer, switched off, no folder yet
 * (the backend gives it its id on save). */
export function newHotFolderFromSettings(s: Settings): HotFolder {
  const p = s.printers[s.selectedPrinter] ?? s.printers[0];
  return {
    id: "",
    name: "",
    enabled: false,
    path: "",
    outputPrefix: "",
    printerName: p?.name ?? "",
    printerX: p?.x ?? 1200,
    printerY: p?.y ?? 1200,
    enableResize: s.enableResize,
    enableRemoveStrips: s.enableRemoveStrips,
    grayscale: s.grayscale,
    adaptiveDownscale: s.adaptiveDownscale,
    blackLift: s.blackLift,
    algorithm: s.algorithm,
    ditherMode: s.ditherMode,
    antiAlias: s.antiAlias,
    antiAliasMax: s.antiAliasMax,
    lightenSolidBlacks: s.lightenSolidBlacks,
    blackCoverage: s.blackCoverage,
    blackReliefEdgeKeepPixels: s.blackReliefEdgeKeepPixels,
    blackReliefMinSolidAreaPixels: s.blackReliefMinSolidAreaPixels,
    solidBlackThreshold: s.solidBlackThreshold,
    maskBlackLevel: s.maskBlackLevel,
    rewriteBlack: s.rewriteBlack,
    deviceGray: s.deviceGray,
    conformanceCheck: s.conformanceCheck,
    jbig2: s.jbig2,
    debug: s.debug,
  };
}

export const MIN_DPI = 50;
export const MAX_DPI = 5000;

// ── Browser preview fallback (same defaults as src-tauri/src/settings.rs) ──
const PREVIEW_KEY = "jbj.previewSettings";
const DEFAULTS: Settings = {
  language: "",
  printers: [
    { name: "generale 1200 dpi", x: 1200, y: 1200 },
    { name: "HP T390/T420, Océ Varioprint", x: 600, y: 600 },
    { name: "HP Indigo 7K/12K/15K/100K", x: 812.8, y: 812.8 },
    { name: "HP Indigo 12K HD/15K HD", x: 1625.6, y: 1625.6 },
    { name: "Xerox Nuvera", x: 1200, y: 600 },
    { name: "Kyocera 15000C", x: 600, y: 1200 },
    { name: "Neos 1200x900 Vertical", x: 1200, y: 900 },
    { name: "Neos 900x1200 Horizontal", x: 900, y: 1200 },
  ],
  selectedPrinter: 0,
  outputFolder: "same",
  outputPrefix: "Processed_",
  lastpath: "",
  recentFiles: [],
  enableResize: true,
  enableRemoveStrips: false,
  grayscale: false,
  adaptiveDownscale: true,
  blackLift: 0,
  algorithm: "copydot",
  ditherMode: "bluenoise",
  antiAlias: 1,
  antiAliasMax: 1.1,
  lightenSolidBlacks: false,
  blackCoverage: 0.85,
  blackReliefEdgeKeepPixels: 3,
  blackReliefMinSolidAreaPixels: 1200,
  solidBlackThreshold: 20,
  maskBlackLevel: 1,
  rewriteBlack: false,
  deviceGray: false,
  conformanceCheck: false,
  jbig2: false,
  debug: false,
  hotFolders: [],
};
const previewListeners = new Set<(s: Settings) => void>();
function clampPreviewAntiAlias(s: Settings): Settings {
  const antiAlias = Number.isFinite(s.antiAlias) ? Math.min(3, Math.max(1, s.antiAlias)) : DEFAULTS.antiAlias;
  const max = Number.isFinite(s.antiAliasMax) ? s.antiAliasMax : DEFAULTS.antiAliasMax;
  return { ...s, antiAlias, antiAliasMax: Math.min(3, Math.max(antiAlias, max)) };
}

function previewLoad(): Settings {
  try {
    return clampPreviewAntiAlias({ ...DEFAULTS, ...JSON.parse(localStorage.getItem(PREVIEW_KEY) ?? "{}") });
  } catch {
    return { ...DEFAULTS };
  }
}
function previewStore(s: Settings): Settings {
  s = clampPreviewAntiAlias(s);
  if (!s.outputPrefix.trim()) s.outputPrefix = DEFAULTS.outputPrefix;
  if (!s.printers.length) s.printers = DEFAULTS.printers;
  s.selectedPrinter = Math.min(Math.max(0, s.selectedPrinter), s.printers.length - 1);
  s.hotFolders = (s.hotFolders ?? []).map((folder, i) => {
    const path = folder.path.trim();
    const name = folder.name.trim() || path.split(/[\\/]/).filter(Boolean).at(-1) || "";
    return {
      ...folder, path, name, enabled: !!path && folder.enabled,
      id: folder.id || `hf-preview-${Date.now().toString(16)}-${i}`,
    };
  });
  localStorage.setItem(PREVIEW_KEY, JSON.stringify(s));
  previewListeners.forEach((cb) => cb(s));
  return s;
}

// ── API ─────────────────────────────────────────────────────────────────
export async function loadSettings(): Promise<Settings> {
  return inTauri ? invoke<Settings>("get_settings") : previewLoad();
}

/** Saves only the given keys; resolves with the validated settings actually saved. */
export async function saveSettings(patch: Partial<Settings>): Promise<Settings> {
  return inTauri ? invoke<Settings>("save_settings", { patch }) : previewStore({ ...previewLoad(), ...patch });
}

export async function resetSettings(): Promise<Settings> {
  return inTauri
    ? invoke<Settings>("reset_settings")
    : previewStore({
        ...DEFAULTS,
        language: previewLoad().language,
        lastpath: previewLoad().lastpath,
        recentFiles: previewLoad().recentFiles,
      });
}

/** "it" | "en" for the saved choice, resolving "follow the system". */
export async function effectiveLanguage(s: Settings): Promise<Lang> {
  if (s.language) return s.language;
  if (inTauri) return invoke<Lang>("effective_language");
  return navigator.language.toLowerCase().startsWith("en") ? "en" : "it";
}

/** Called whenever any window saves settings (also the menu's printer choice). */
/** Whether a job is running: while it runs, the processing options cannot change. */
export async function isJobRunning(): Promise<boolean> {
  return inTauri ? invoke<boolean>("is_job_running") : false;
}

/** Follows the start and end of jobs (any window). */
export function onJobRunning(cb: (running: boolean) => void): void {
  if (inTauri) void listen<boolean>("job-running", ({ payload }) => cb(payload));
}

export function onSettingsChanged(cb: (s: Settings) => void): void {
  if (inTauri) void listen<Settings>("settings-changed", ({ payload }) => cb(payload));
  else previewListeners.add(cb);
}

// ── Form binding ────────────────────────────────────────────────────────
// Elements with data-key="<setting>" and data-kind="bool|num|int|str|pct".
// pct shows a 0.1–1.0 value as 10–100 %.

type Kind = "bool" | "num" | "int" | "str" | "pct";

/** Shows the saved value in one field. */
export function fillField<S extends Settings | HotFolder>(el: HTMLInputElement | HTMLSelectElement, s: S): void {
  const key = el.dataset.key as keyof S;
  const kind = (el.dataset.kind ?? "str") as Kind;
  const v = s[key];
  if (kind === "bool") (el as HTMLInputElement).checked = Boolean(v);
  else if (kind === "pct") el.value = String(Math.round(Number(v) * 100));
  else if (kind === "num") el.value = String(Math.round(Number(v) * 100) / 100);
  else el.value = String(v);
}

export function fillFields<S extends Settings | HotFolder>(root: ParentNode, s: S): void {
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-key]").forEach((el) => {
    if (el === document.activeElement && el.type !== "checkbox" && el.tagName !== "SELECT") return; // don't overwrite while typing
    fillField(el, s);
  });
  // Copydot has its own dithering: the other engine's options are shown but dimmed
  const copydot = s.algorithm === "copydot";
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-off-copydot]").forEach((el) => (el.disabled = copydot));
  root.querySelectorAll<HTMLElement>("[data-copydot-only]").forEach((el) => (el.hidden = !copydot));
  // a value is dimmed while the switch that uses it is off (data-needs="<bool setting>")
  root.querySelectorAll<HTMLInputElement>("[data-needs]").forEach((el) => (el.disabled = !s[el.dataset.needs as keyof S]));
}

export function bindFields<S extends Settings | HotFolder = Settings>(
  root: ParentNode,
  onPatch: (patch: Partial<S>, el: HTMLInputElement | HTMLSelectElement) => void,
): void {
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-key]").forEach((el) => {
    el.addEventListener("change", () => {
      const key = el.dataset.key as keyof S;
      const kind = (el.dataset.kind ?? "str") as Kind;
      let value: unknown;
      if (kind === "bool") value = (el as HTMLInputElement).checked;
      else if (kind === "str") value = el.value;
      else {
        const n = parseNum(el.value);
        if (!Number.isFinite(n)) return onPatch({}, el); // invalid: caller re-renders the saved value
        value = kind === "pct" ? n / 100 : kind === "int" ? Math.max(0, Math.round(n)) : n;
      }
      onPatch({ [key]: value } as Partial<S>, el);
    });
  });
}

/** Opens the guide window at a section (heading anchor of GUIDA_UTENTE.md). */
export function openGuide(section?: string): Promise<unknown> {
  if (inTauri) return invoke("open_guide", { section: section ?? null });
  window.open(section ? `guide.html?section=${section}` : "guide.html", "jbj-guide");
  return Promise.resolve();
}

// ── Licence ─────────────────────────────────────────────────────────────
export interface LicenceCompany { name: string; vat: string }
export interface LicenceInfo {
  id: string;
  kind: "full" | "trial" | "perpetual" | "master";
  licensee: LicenceCompany;
  alsoCovers: LicenceCompany[];
  /** YYYY-MM-DD, Italian time, both included; no validUntil = no end (perpetual, master). */
  validFrom: string;
  validUntil: string | null;
  /** Perpetual licence: last day of the updates covered. */
  updatesUntil: string | null;
}
export interface LicenceStatus {
  /** updatesEnded: perpetual licence, this version is newer than its updates;
   *  otherMachine: master licence of another computer. */
  state: "valid" | "expiring" | "expired" | "notYet" | "updatesEnded" | "otherMachine" | "missing";
  licence: LicenceInfo | null;
  /** Days left (valid / expiring, licences with an end) or days to the start (notYet). */
  days: number | null;
  /** Perpetual licence whose year of updates is over (this version stays covered). */
  updatesEnded: boolean;
  clockBehind: boolean;
  /** Licence files refused: [file name, reason code]. */
  refused: [string, string][];
}

/** In a browser preview there is no licence store: shown as valid so the UI can be tried. */
const PREVIEW_LICENCE: LicenceStatus = {
  state: "valid",
  licence: { id: "JBJ-DEMO-0001", kind: "full", licensee: { name: "Tipografia Demo S.r.l.", vat: "IT01234567890" }, alsoCovers: [], validFrom: "2026-12-01", validUntil: "2027-11-30", updatesUntil: null },
  days: 364,
  updatesEnded: false,
  clockBehind: false,
  refused: [],
};

export const canProcess = (s: LicenceStatus) => s.state === "valid" || s.state === "expiring";

export async function getLicenceStatus(): Promise<LicenceStatus> {
  return inTauri ? invoke<LicenceStatus>("get_licence_status") : PREVIEW_LICENCE;
}

/** This computer's code, for master licences (null if the system does not tell it). */
export async function getMachineCode(): Promise<string | null> {
  return inTauri ? invoke<string | null>("get_machine_code") : null;
}

export function onLicenceChanged(cb: (s: LicenceStatus) => void): void {
  if (inTauri) void listen<LicenceStatus>("licence-changed", ({ payload }) => cb(payload));
}

/** A YYYY-MM-DD licence date in the UI language ("30 novembre 2027"). */
export function licenceDate(d: string | null, lang: Lang): string {
  if (!d) return "";
  const [y, m, day] = d.split("-").map(Number);
  if (!y || !m || !day) return d;
  return new Intl.DateTimeFormat(lang === "en" ? "en-GB" : "it-IT", { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }).format(new Date(Date.UTC(y, m - 1, day)));
}
