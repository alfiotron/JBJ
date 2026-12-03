import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { applyI18n, fmtDpi, fmtEdit, lang, parseNum, setLang, t } from "./i18n";
import {
  getLicenceStatus,
  getMachineCode,
  licenceDate,
  onLicenceChanged,
  type LicenceStatus,
  bindFields,
  effectiveLanguage,
  fillField,
  fillFields,
  openGuide,
  inTauri,
  loadSettings,
  MAX_DPI,
  MIN_DPI,
  onSettingsChanged,
  isJobRunning,
  onJobRunning,
  resetSettings,
  saveSettings,
  type Printer,
  type Settings,
} from "./settings-api";

const PANES = ["general", "printers", "resample", "blacks", "advanced", "licence"] as const;
type Pane = (typeof PANES)[number];
const LAST_PANE_KEY = "jbj.settingsPane";

let settings: Settings;
let pane: Pane = "general";
/** Row selected in the printers table (for edit / remove / use). */
let selectedRow = 0;
/** Cell being edited, so a re-render does not throw away what the user is typing. */
let editing: { row: number; field: keyof Printer } | null = null;

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

function isPane(v: string | null): v is Pane {
  return !!v && (PANES as readonly string[]).includes(v);
}

/** Shows a pane, puts its name in the window title and remembers it (HIG). */
function showPane(name: Pane) {
  pane = name;
  localStorage.setItem(LAST_PANE_KEY, name);
  document.querySelectorAll<HTMLElement>(".pane").forEach((p) => p.classList.toggle("on", p.dataset.pane === name));
  document.querySelectorAll<HTMLElement>(".pane-btn").forEach((b) => b.setAttribute("aria-selected", String(b.dataset.pane === name)));
  document.title = t(`pane.${name}`);
  if (inTauri) void getCurrentWindow().setTitle(document.title);
}

function hint(key: string, vars: Record<string, string | number> = {}, error = false) {
  const el = $("prHint");
  el.textContent = t(key, vars);
  el.classList.toggle("error", error);
}

// ── Printers table ──────────────────────────────────────────────────────
function renderPrinters() {
  if (editing) return;
  selectedRow = Math.min(selectedRow, settings.printers.length - 1);
  const rows = $("printerRows");
  rows.innerHTML = "";
  settings.printers.forEach((p, i) => {
    const tr = document.createElement("tr");
    tr.dataset.row = String(i);
    tr.tabIndex = i === selectedRow ? 0 : -1;
    tr.setAttribute("aria-selected", String(i === selectedRow));
    if (i === selectedRow) tr.className = "sel";
    const mark = document.createElement("td");
    mark.className = "mark";
    if (i === settings.selectedPrinter) {
      mark.textContent = "✓";
      mark.title = t("pr.inUse");
    }
    tr.append(mark);
    for (const field of ["name", "x", "y"] as const) {
      const td = document.createElement("td");
      td.dataset.field = field;
      td.textContent = field === "name" ? p.name : fmtDpi(p[field]);
      if (field !== "name") td.className = "n";
      tr.append(td);
    }
    rows.append(tr);
  });
  $<HTMLButtonElement>("prRemove").disabled = settings.printers.length <= 1;
  $<HTMLButtonElement>("prUse").disabled = selectedRow === settings.selectedPrinter;
}

function selectRow(i: number, focus = false) {
  selectedRow = Math.max(0, Math.min(i, settings.printers.length - 1));
  // Keep the clicked cells in place so the browser can deliver a double-click.
  $("printerRows").querySelectorAll<HTMLElement>("tr[data-row]").forEach((row) => {
    const selected = Number(row.dataset.row) === selectedRow;
    row.classList.toggle("sel", selected);
    row.setAttribute("aria-selected", String(selected));
    row.tabIndex = selected ? 0 : -1;
  });
  $<HTMLButtonElement>("prUse").disabled = selectedRow === settings.selectedPrinter;
  if (focus) $("printerRows").querySelector<HTMLElement>(`tr[data-row="${selectedRow}"]`)?.focus();
}

function savePrinters(printers: Printer[], extra: Partial<Settings> = {}) {
  return saveSettings({ printers, ...extra }).catch(() => hint("err.save", {}, true));
}

/** Turns a cell into a text field; Enter or leaving it saves, Esc cancels. */
function editCell(row: number, field: keyof Printer) {
  const td = $("printerRows").querySelector<HTMLElement>(`tr[data-row="${row}"] td[data-field="${field}"]`);
  if (!td) return;
  editing = { row, field };
  const p = settings.printers[row];
  const input = document.createElement("input");
  input.className = "cell-edit" + (field === "name" ? "" : " n");
  input.value = field === "name" ? p.name : fmtEdit(p[field]);
  input.setAttribute("aria-label", t(field === "name" ? "pr.name" : field === "x" ? "pr.x" : "pr.y"));
  td.textContent = "";
  td.append(input);
  input.focus();
  input.select();

  let done = false;
  const finish = (commit: boolean) => {
    if (done) return;
    done = true;
    editing = null;
    if (!commit) return renderPrinters();
    const printers = settings.printers.map((x) => ({ ...x }));
    if (field === "name") {
      const name = input.value.trim();
      if (!name) {
        hint("pr.emptyName", {}, true);
        return renderPrinters();
      }
      printers[row].name = name;
    } else {
      const n = parseNum(input.value);
      if (!Number.isFinite(n) || n < MIN_DPI || n > MAX_DPI) {
        hint("pr.range", { min: MIN_DPI, max: fmtDpi(MAX_DPI) }, true);
        return renderPrinters();
      }
      printers[row][field] = Math.round(n * 10) / 10;
    }
    settings = { ...settings, printers };
    hint("pr.hint");
    renderPrinters();
    void savePrinters(printers);
  };
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") finish(true);
    else if (e.key === "Escape") {
      e.stopPropagation();
      finish(false);
    } else if (e.key === "Tab") {
      // Tab moves to the next value of the same row, like a spreadsheet.
      const order: (keyof Printer)[] = ["name", "x", "y"];
      const next = order[order.indexOf(field) + (e.shiftKey ? -1 : 1)];
      finish(true);
      if (next) {
        e.preventDefault();
        setTimeout(() => editCell(row, next));
      }
    }
  });
  input.addEventListener("blur", () => finish(true));
}

function addPrinter() {
  const printers = [...settings.printers, { name: t("pr.new"), x: 1200, y: 1200 }];
  selectedRow = printers.length - 1;
  settings = { ...settings, printers };
  renderPrinters();
  editCell(selectedRow, "name");
  void savePrinters(printers);
}

function removePrinter() {
  if (settings.printers.length <= 1) return hint("pr.lastOne", {}, true);
  const i = selectedRow;
  const printers = settings.printers.filter((_, k) => k !== i);
  let inUse = settings.selectedPrinter;
  if (i < inUse) inUse -= 1;
  else if (i === inUse) inUse = 0;
  selectedRow = Math.min(i, printers.length - 1);
  settings = { ...settings, printers, selectedPrinter: inUse };
  renderPrinters();
  void savePrinters(printers, { selectedPrinter: inUse });
}

function wirePrinters() {
  const rows = $("printerRows");
  rows.addEventListener("click", (e) => {
    const tr = (e.target as HTMLElement).closest<HTMLElement>("tr[data-row]");
    if (tr && !editing) selectRow(Number(tr.dataset.row));
  });
  rows.addEventListener("dblclick", (e) => {
    const td = (e.target as HTMLElement).closest<HTMLElement>("td[data-field]");
    const tr = td?.closest<HTMLElement>("tr[data-row]");
    if (td && tr && !editing) editCell(Number(tr.dataset.row), td.dataset.field as keyof Printer);
  });
  rows.addEventListener("keydown", (e) => {
    if (editing) return;
    if (e.key === "ArrowDown") selectRow(selectedRow + 1, true);
    else if (e.key === "ArrowUp") selectRow(selectedRow - 1, true);
    else if (e.key === "Enter") editCell(selectedRow, "name");
    else if (e.key === "Backspace" || e.key === "Delete") removePrinter();
    else return;
    e.preventDefault();
  });
  $("prAdd").addEventListener("click", addPrinter);
  $("prRemove").addEventListener("click", removePrinter);
  $("prUse").addEventListener("click", () =>
    void saveSettings({ selectedPrinter: selectedRow }).catch(() => hint("err.save", {}, true)),
  );
}

/** Save problems are shown in the window, under the panes. */
function showError(msg: string) {
  const el = $("saveError");
  el.textContent = msg;
  el.hidden = false;
  window.setTimeout(() => (el.hidden = true), 8000);
}

// ── Whole window ────────────────────────────────────────────────────────
async function apply(next: Settings) {
  settings = next;
  const l = await effectiveLanguage(next);
  if (l !== lang()) setLang(l);
  fillFields(document, settings);
  renderPrinters();
  showPane(pane);
  renderLicence();
}

async function confirmReset() {
  const ok = inTauri
    ? await ask(`${t("adv.reset.confirm")}\n\n${t("adv.reset.detail")}`, {
        title: t("set.window"),
        kind: "warning",
        okLabel: t("adv.reset.ok"),
        cancelLabel: t("adv.cancel"),
      })
    : window.confirm(t("adv.reset.confirm"));
  if (ok) {
    selectedRow = 0;
    await resetSettings().catch(() => showError(t("err.save")));
  }
}

document.querySelectorAll<HTMLElement>(".pane-btn").forEach((b) => b.addEventListener("click", () => showPane(b.dataset.pane as Pane)));

bindFields(document, (patch, el) => {
  if (!Object.keys(patch).length) return fillField(el, settings); // invalid number: show the saved one
  void saveSettings(patch).then((saved) => fillField(el, saved)).catch((e) => {
    fillFields(document, settings);
    showError(t(String(e) === "jobRunning" ? "err.jobRunning" : "err.save"));
  });
});
wirePrinters();
// "?" opens the guide at the chapter of the pane on screen
const GUIDE_SECTION: Record<Pane, string> = {
  general: "35-impostazioni-generali",
  printers: "31-stampante",
  resample: "32-ricampionamento",
  blacks: "33-neri-pieni-e-spazio-colore",
  advanced: "36-impostazioni-avanzate",
  licence: "38-licenza",
};
$("helpBtn").addEventListener("click", () => void openGuide(GUIDE_SECTION[pane]).catch(() => showError(t("err.guide"))));
$("resetBtn").addEventListener("click", () => void confirmReset().catch(() => showError(t("err.dialog"))));
$("showLog").addEventListener("click", () => {
  if (inTauri) void invoke("reveal_log").catch(() => showError(t("err.log")));
});

document.addEventListener("keydown", (e) => {
  if (!inTauri || editing) return;
  if (e.key === "Escape" || ((e.metaKey || e.ctrlKey) && e.key === "w")) void getCurrentWindow().close();
});

if (inTauri) {
  void listen<string>("settings-pane", ({ payload }) => {
    if (isPane(payload)) showPane(payload);
  });
}
onSettingsChanged((s) => void apply(s));

/** While a job runs its options are fixed: the panes are locked and say why. */
function setLocked(on: boolean) {
  document.body.classList.toggle("locked", on);
  $("lockedNote").hidden = !on;
  // the licence can always be installed, also while a job runs
  document.querySelectorAll<HTMLElement>("section.pane:not([data-pane=licence])").forEach((p) => (p.inert = on));
  $<HTMLButtonElement>("resetBtn").disabled = on;
}
onJobRunning(setLocked);
void isJobRunning().then(setLocked);

const fromUrl = new URLSearchParams(location.search).get("pane");
const remembered = localStorage.getItem(LAST_PANE_KEY);
pane = isPane(fromUrl) ? fromUrl : isPane(remembered) ? remembered : "general";
if (!document.documentElement.classList.contains("mac")) {
  $("showLog").dataset.i18n = "adv.log.showFolder";
}
applyI18n();
if (inTauri) void getVersion().then((v) => { $("appVersion").textContent = `JBJ ${v}`; }).catch(() => {});
$("btnEula").addEventListener("click", () => { if (inTauri) void invoke("open_eula").catch(() => {}); });
void loadSettings().then(apply);

// ── Licence pane ────────────────────────────────────────────────────────
let licence: LicenceStatus | null = null;

/** Days as words: "1 giorno" / "12 giorni". */
const days = (n: number) => t(n === 1 ? "lic.day" : "lic.days", { n: String(n) });

function licenceStateText(s: LicenceStatus): string {
  const l = s.licence;
  const until = l ? licenceDate(l.validUntil, lang()) : "";
  const updates = l ? licenceDate(l.updatesUntil, lang()) : "";
  switch (s.state) {
    case "valid":
      if (l?.kind === "master") return t("lic.state.master");
      if (l?.kind === "perpetual") return t(s.updatesEnded ? "lic.state.perpetualEnded" : "lic.state.perpetual", { date: updates });
      return t("lic.state.valid", { date: until });
    case "updatesEnded": return t("lic.state.updatesEnded", { date: updates });
    case "otherMachine": return t("lic.state.otherMachine");
    case "expiring": return (s.days ?? 0) <= 1 ? t("lic.state.today", { date: until }) : t("lic.state.expiring", { date: until, days: days(s.days ?? 0) });
    case "expired": return t("lic.state.expired", { date: until });
    case "notYet": return t("lic.state.notYet", { date: l ? licenceDate(l.validFrom, lang()) : "", days: days(s.days ?? 0) });
    default: return t("lic.state.missing");
  }
}

function renderLicence() {
  const s = licence;
  $<HTMLTextAreaElement>("licPasteText").placeholder = t("lic.paste.placeholder");
  if (!s) return;
  const l = s.licence;
  const state = $("licState");
  state.textContent = licenceStateText(s) + (s.clockBehind ? ` ${t("lic.clock")}` : "");
  state.classList.toggle("bad", !(s.state === "valid" || s.state === "expiring"));
  document.querySelectorAll<HTMLElement>("[data-lic-row]").forEach((el) => (el.hidden = !l));
  document.querySelectorAll<HTMLElement>("[data-lic-also]").forEach((el) => (el.hidden = !l || !l.alsoCovers.length));
  if (l) {
    $("licLicensee").textContent = l.licensee.name;
    $("licVat").textContent = l.licensee.vat;
    $("licAlso").textContent = l.alsoCovers.map((c) => `${c.name} (${c.vat})`).join(", ");
    const from = licenceDate(l.validFrom, lang());
    $("licValidity").textContent = l.validUntil ? t("lic.validity.value", { from, until: licenceDate(l.validUntil, lang()) }) : t("lic.validity.noEnd", { from });
    $("licId").textContent = `${l.id} · ${t(`lic.kind.${l.kind}`)}`;
  }
  showMachineCode();
  if (s.refused.length && $("licMessage").hidden) {
    showLicenceMessage(t("lic.refused", { files: s.refused.map(([f, why]) => `${f} (${t(`lic.err.${why}`)})`).join(", ") }), true);
  }
}

/** This computer's code (asked when a master licence is issued, and by support): read once,
 *  in the background, the first time the Licence pane is shown. */
let machineCode: string | null | undefined;
function showMachineCode() {
  if (machineCode === undefined) {
    machineCode = null;
    void getMachineCode().then((c) => {
      machineCode = c;
      showMachineCode();
    }).catch(() => undefined);
  }
  document.querySelectorAll<HTMLElement>("[data-lic-machine]").forEach((el) => (el.hidden = !machineCode));
  $("licMachine").textContent = machineCode ?? "";
}

function showLicenceMessage(text: string, error: boolean) {
  const el = $("licMessage");
  el.textContent = text;
  el.classList.toggle("error", error);
  el.hidden = false;
}

function licenceError(e: unknown): string {
  const code = String(e).split(":")[0];
  return t(["malformed", "signature", "newer", "inconsistent"].includes(code) ? `lic.err.${code}` : "lic.err.write");
}

async function installLicence(run: () => Promise<LicenceStatus>) {
  try {
    licence = await run();
    $("licMessage").hidden = true;
    showLicenceMessage(t("lic.installed", { name: licence.licence?.licensee.name ?? "" }), false);
    $("licPasteBox").hidden = true;
    $<HTMLTextAreaElement>("licPasteText").value = "";
  } catch (e) {
    showLicenceMessage(licenceError(e), true);
  }
  renderLicence();
}

$("licInstall").addEventListener("click", async () => {
  if (!inTauri) return;
  const path = await open({ multiple: false, directory: false, filters: [{ name: t("lic.file"), extensions: ["jbjlic"] }] }).catch(() => null);
  if (typeof path === "string") void installLicence(() => invoke<LicenceStatus>("install_licence_file", { path }));
});
$("licPasteBtn").addEventListener("click", () => {
  $("licPasteBox").hidden = false;
  $<HTMLTextAreaElement>("licPasteText").focus();
});
$("licPasteCancel").addEventListener("click", () => {
  $("licPasteBox").hidden = true;
  $<HTMLTextAreaElement>("licPasteText").value = "";
});
$("licPasteOk").addEventListener("click", () => {
  const text = $<HTMLTextAreaElement>("licPasteText").value.trim();
  if (!text) return;
  if (inTauri) void installLicence(() => invoke<LicenceStatus>("install_licence_text", { text }));
});

onLicenceChanged((s) => {
  licence = s;
  renderLicence();
});
void getLicenceStatus().then((s) => {
  licence = s;
  renderLicence();
});
