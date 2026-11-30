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
  debug: boolean;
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
  debug: false,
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
export function fillField(el: HTMLInputElement | HTMLSelectElement, s: Settings): void {
  const key = el.dataset.key as keyof Settings;
  const kind = (el.dataset.kind ?? "str") as Kind;
  const v = s[key];
  if (kind === "bool") (el as HTMLInputElement).checked = Boolean(v);
  else if (kind === "pct") el.value = String(Math.round(Number(v) * 100));
  else if (kind === "num") el.value = String(Math.round(Number(v) * 100) / 100);
  else el.value = String(v);
}

export function fillFields(root: ParentNode, s: Settings): void {
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-key]").forEach((el) => {
    if (el === document.activeElement && el.type !== "checkbox" && el.tagName !== "SELECT") return; // don't overwrite while typing
    fillField(el, s);
  });
  // Copydot has its own dithering: the other engine's options are shown but dimmed
  const copydot = s.algorithm === "copydot";
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-off-copydot]").forEach((el) => (el.disabled = copydot));
  root.querySelectorAll<HTMLElement>("[data-copydot-only]").forEach((el) => (el.hidden = !copydot));
  // a value is dimmed while the switch that uses it is off (data-needs="<bool setting>")
  root.querySelectorAll<HTMLInputElement>("[data-needs]").forEach((el) => (el.disabled = !s[el.dataset.needs as keyof Settings]));
}

export function bindFields(
  root: ParentNode,
  onPatch: (patch: Partial<Settings>, el: HTMLInputElement | HTMLSelectElement) => void,
): void {
  root.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[data-key]").forEach((el) => {
    el.addEventListener("change", () => {
      const key = el.dataset.key as keyof Settings;
      const kind = (el.dataset.kind ?? "str") as Kind;
      let value: unknown;
      if (kind === "bool") value = (el as HTMLInputElement).checked;
      else if (kind === "str") value = el.value;
      else {
        const n = parseNum(el.value);
        if (!Number.isFinite(n)) return onPatch({}, el); // invalid: caller re-renders the saved value
        value = kind === "pct" ? n / 100 : kind === "int" ? Math.max(0, Math.round(n)) : n;
      }
      onPatch({ [key]: value } as Partial<Settings>, el);
    });
  });
}

/** Opens the guide window at a section (heading anchor of GUIDA_UTENTE.md). */
export function openGuide(section?: string): Promise<unknown> {
  if (inTauri) return invoke("open_guide", { section: section ?? null });
  window.open(section ? `guide.html?section=${section}` : "guide.html", "jbj-guide");
  return Promise.resolve();
}
