import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { applyI18n, fmt, fmtDpi, lang, t } from "./i18n";
import {
  bindFields, fillField, fillFields, inTauri, newHotFolderFromSettings,
  saveSettings, type HotFolder, type HotSubfolder, type Settings,
} from "./settings-api";

export interface HotFolderSnapshot {
  paused: boolean;
  manualRunning: boolean;
  /** The hot folders hold the turn (a PDF in progress, or PDFs queued and not paused): Avvia waits. */
  manualBlocked: boolean;
  /** The licence stops the queue: "licenceExpired" | "licenceMissing" | "licenceNotYet" |
   *  "licenceUpdatesEnded" | "licenceOtherMachine". */
  licenceBlocked: string | null;
  active: ActiveHotJob | null;
  queue: QueuedHotFile[];
  folders: HotFolderStatus[];
  history: HotHistoryEntry[];
}

export interface ActiveHotJob {
  folderId: string;
  folderName: string;
  file: string;
  startedAt: number;
  phase: string;
  done: number;
  total: number;
  percent: number;
  conformance: boolean;
}

export interface QueuedHotFile {
  seq: number;
  folderId: string;
  folderName: string;
  file: string;
  since: number;
}

export interface HotFolderStatus {
  id: string;
  name: string;
  enabled: boolean;
  path: string;
  counts: Record<Lowercase<HotSubfolder>, number>;
  problem: null | "noPath" | "missing" | "notWritable" | "overlap";
}

export interface HotHistoryEntry {
  at: number;
  folderId: string;
  folderName: string;
  file: string;
  outcome: "accepted" | "warning" | "error";
  seconds: number;
  message: string;
  notes: {
    untouchedPages: number[];
    unreadablePages: number[];
    unverifiedPages: number[];
    leftUnsupported: number;
    inlineImages: number;
    specialBitmaps: number;
  };
  pdf: string | null;
  log: string | null;
}

type HotProgress = Pick<ActiveHotJob, "folderId" | "file" | "done" | "total" | "percent"> & {
  phase: "read" | "find" | "resample" | "rewrite" | "verify" | "save";
};

interface ViewHooks {
  onStateChange: () => void;
  showError: (key: string) => void;
  jobErrorText: (error: string) => string;
  historyNotes: (notes: HotHistoryEntry["notes"]) => string[];
  phases: (conformance: boolean) => readonly string[];
  phaseRow: (phase: string, state: "" | "done" | "now", extra: string) => string;
  estimateTime: (elapsed: number, percent: number) => string;
  reveal: (path: string) => void;
  esc: (value: string) => string;
}

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (id: string) => $<HTMLButtonElement>(id);
const sep = navigator.userAgent.includes("Windows") ? "\\" : "/";
const VIEW_KEY = "jbj.mainView";
const EMPTY_COUNTS = { in: 0, out: 0, done: 0, warning: 0, error: 0 };
const svg = (body: string) => `<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${body}</svg>`;
// one line weight, 20-unit grid, like SF Symbols at body size
const ICON = {
  activity: svg('<path d="M3 10h3l2-5 4 10 2-5h3"/>'),
  in: svg('<path d="M3 11.5V15a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-3.5"/><path d="M10 3.5v8m-3-3 3 3 3-3"/>'),
  out: svg('<circle cx="10" cy="10" r="7"/><path d="m6.8 10.2 2.2 2.2 4.2-4.6"/>'),
  warning: svg('<path d="M10 3.2 17.2 16H2.8z"/><path d="M10 8.2v3.6"/><circle cx="10" cy="13.9" r=".35" fill="currentColor"/>'),
  error: svg('<circle cx="10" cy="10" r="7"/><path d="m7.5 7.5 5 5m0-5-5 5"/>'),
  done: svg('<rect x="3" y="4" width="14" height="3.5" rx="1"/><path d="M4.5 7.5V15a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V7.5M8 10.5h4"/>'),
  chevron: svg('<path d="m8 5 5 5-5 5"/>'),
};
const FOLDER_ICON = '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 5.5a1.5 1.5 0 0 1 1.5-1.5h3.6l1.6 1.8H16a1.5 1.5 0 0 1 1.5 1.5v7.2A1.5 1.5 0 0 1 16 16H4a1.5 1.5 0 0 1-1.5-1.5z"/></svg>';

/** Browser preview only, with `?demo` in the address: sample folders and activity to design
 * the view. Never active in the app (`inTauri`). */
const DEMO = !inTauri && new URLSearchParams(location.search).has("demo");

function demoSnapshot(base: HotFolderSnapshot, list: HotFolder[]): HotFolderSnapshot {
  const now = Date.now();
  const counts = [
    { in: 3, out: 128, done: 131, warning: 2, error: 1 },
    { in: 0, out: 46, done: 46, warning: 0, error: 0 },
  ];
  const folders = base.folders.map((f, i) => ({ ...f, counts: f.path ? counts[i % 2] : EMPTY_COUNTS }));
  const first = list.find((f) => f.enabled && f.path);
  return {
    ...base,
    manualBlocked: !!first,
    folders,
    active: first ? { folderId: first.id, folderName: first.name, file: "Fumetto_vol12_interni.pdf", startedAt: now - 42_000, phase: "resample", done: 61, total: 184, percent: 46, conformance: false } : null,
    queue: first ? [
      { seq: 8, folderId: first.id, folderName: first.name, file: "Romanzo_grafico_08.pdf", since: now - 95_000 },
      { seq: 9, folderId: first.id, folderName: first.name, file: "Antologia_03.pdf", since: now - 31_000 },
    ] : [],
    history: first ? [
      { at: now - 300_000, folderId: first.id, folderName: first.name, file: "Catalogo_interni.pdf", outcome: "warning", seconds: 74, message: "", notes: { untouchedPages: [12, 13], unreadablePages: [], unverifiedPages: [], leftUnsupported: 0, inlineImages: 0, specialBitmaps: 0 }, pdf: "/demo/WARNING/Catalogo_interni.pdf", log: "/demo/WARNING/Catalogo_interni.log" },
      { at: now - 900_000, folderId: first.id, folderName: first.name, file: "Copertina.pdf", outcome: "error", seconds: 2, message: "encrypted: ", notes: { untouchedPages: [], unreadablePages: [], unverifiedPages: [], leftUnsupported: 0, inlineImages: 0, specialBitmaps: 0 }, pdf: "/demo/ERROR/Copertina.pdf", log: "/demo/ERROR/Copertina.log" },
      { at: now - 1_500_000, folderId: first.id, folderName: first.name, file: "Fumetto_vol10.pdf", outcome: "accepted", seconds: 31, message: "", notes: { untouchedPages: [], unreadablePages: [], unverifiedPages: [], leftUnsupported: 0, inlineImages: 0, specialBitmaps: 0 }, pdf: "/demo/OUT/Fumetto_vol10.pdf", log: null },
    ] : [],
  };
}

export function initHotFolders(hooks: ViewHooks) {
  const { esc } = hooks;
  let settings: Settings | undefined;
  let snapshot: HotFolderSnapshot = {
    paused: false, manualRunning: false, manualBlocked: false, licenceBlocked: null, active: null, queue: [], folders: [], history: [],
  };
  let hotView = false;
  let selectedId = "";
  let fieldsFolderId = "";
  let stateRevision = 0;
  let progressRevision = 0;
  let stateRequests = 0;
  let queueActionPending = false;
  let folderDialogPending = false;
  let busyFromStart = false;
  let demoSeeded = false;
  let pendingSave = Promise.resolve();
  let timeTimer: number | undefined;
  const markupCache = new WeakMap<HTMLElement, string>();

  const folders = () => settings?.hotFolders ?? [];
  const selectedFolder = () => folders().find((folder) => folder.id === selectedId);
  const isManualBlocked = () => snapshot.manualBlocked || !!snapshot.active || busyFromStart;
  const folderName = (folder: HotFolder) => folder.name || t("hot.untitled");
  const printerText = (folder: HotFolder) => `${folder.printerName} · ${fmtDpi(folder.printerX)} × ${fmtDpi(folder.printerY)} dpi`;

  function updateMarkup(id: string, markup: string) {
    const target = $(id);
    if (markupCache.get(target) === markup) return;
    const action = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>("[data-hot-action]");
    const oldAction = action && target.contains(action) ? action.dataset : null;
    target.innerHTML = markup;
    markupCache.set(target, markup);
    if (oldAction) {
      Array.from(target.querySelectorAll<HTMLElement>("[data-hot-action]")).find(({ dataset }) =>
        dataset.hotAction === oldAction.hotAction && dataset.id === oldAction.id && dataset.path === oldAction.path
      )?.focus({ preventScroll: true });
    }
  }

  function folderStatus(folder: HotFolder): HotFolderStatus {
    const live = snapshot.folders.find((status) => status.id === folder.id && status.path === folder.path);
    return {
      ...folder,
      counts: live?.counts ?? EMPTY_COUNTS,
      problem: folder.path ? live?.problem ?? null : "noPath",
    };
  }

  function previewSnapshot(): HotFolderSnapshot {
    const base = { ...snapshot, folders: folders().map((folder) => ({
      ...folder, counts: EMPTY_COUNTS, problem: folder.path ? null : "noPath" as const,
    })) };
    return DEMO ? demoSnapshot(base, folders()) : base;
  }

  function acceptSnapshot(next: HotFolderSnapshot) {
    snapshot = next;
    busyFromStart = false;
    render();
    hooks.onStateChange();
  }

  async function fetchSnapshot(command = "get_hotfolder_snapshot", args?: Record<string, unknown>) {
    const revision = stateRevision;
    const progressAtRequest = progressRevision;
    const request = ++stateRequests;
    const next = await invoke<HotFolderSnapshot>(command, args);
    if (revision !== stateRevision || request !== stateRequests) return;
    // Keep progress events received while the response was in flight for this same run.
    if (progressAtRequest !== progressRevision && next.active && snapshot.active
      && next.active.startedAt === snapshot.active.startedAt && next.active.file === snapshot.active.file
      && next.active.folderId === snapshot.active.folderId && next.active.percent <= snapshot.active.percent) {
      next.active = snapshot.active;
    }
    acceptSnapshot(next);
  }

  function setView(showHot: boolean, focusTab = false) {
    hotView = showHot;
    try { localStorage.setItem(VIEW_KEY, hotView ? "hot" : "manual"); } catch { /* view still switches */ }
    $("content").dataset.view = hotView ? "hot" : "manual";
    $("content").classList.remove("dragging");
    for (const id of ["manualSide", "manualMain", "btnOpen", "btnReveal", "btnStop", "btnStart"]) $(id).hidden = hotView;
    for (const id of ["hotSide", "hotMain", "hotStop", "hotPause"]) $(id).hidden = !hotView;
    for (const [id, active] of [["tabManual", !hotView], ["tabHot", hotView]] as const) {
      $(id).setAttribute("aria-selected", String(active));
      $(id).tabIndex = active ? 0 : -1;
      if (active && focusTab) $(id).focus();
    }
    render();
    hooks.onStateChange();
  }

  function subfolderPath(path: string, name: HotSubfolder): string {
    return path.replace(/[\\/]+$/, "") + sep + name;
  }

  function hotAction(action: string, value: string, attr: "path" | "id" = "path") {
    return `data-hot-action="${action}" data-${attr}="${esc(value)}"`;
  }

  function renderToolbar() {
    const totals = folders().reduce((sum, folder) => {
      const counts = folderStatus(folder).counts;
      return { warning: sum.warning + counts.warning, error: sum.error + counts.error };
    }, { warning: 0, error: 0 });
    const indicator = $("hotIndicator");
    const count = totals.warning + totals.error;
    indicator.hidden = !snapshot.active && count === 0;
    indicator.className = `hot-indicator ${snapshot.active ? "running" : totals.error ? "error" : "warning"}`;
    indicator.textContent = snapshot.active ? "" : fmt(count);
    $("hotIndicatorLabel").textContent = snapshot.active ? t("hot.processing")
      : count ? t("hot.indicator", { warnings: fmt(totals.warning), errors: fmt(totals.error) }) : "";
    button("hotStop").disabled = !snapshot.active || queueActionPending;
    // nothing to pause without an active folder (resuming is always possible)
    button("hotPause").disabled = !settings || queueActionPending || (!snapshot.paused && !folders().some((f) => f.enabled && f.path));
    button("hotPause").textContent = t(snapshot.paused ? "hot.resume" : "hot.pause");
    button("hotManualPause").hidden = snapshot.paused;
    button("hotManualPause").disabled = queueActionPending;
    $("hotBlocked").hidden = !isManualBlocked();
    const text = snapshot.active
      ? t("hot.blocked", { file: snapshot.active.file })
      : snapshot.queue.length && !snapshot.paused
        ? t("hot.blocked.queue", { n: fmt(snapshot.queue.length) })
        : t("hot.blocked.generic");
    if ($("hotBlockedText").textContent !== text) $("hotBlockedText").textContent = text;
  }

  function statusLabel(status: HotFolderStatus) {
    return t(status.problem ? `hot.problem.${status.problem}` : status.enabled ? "hot.enabled" : "hot.disabled");
  }

  function activitySubtitle() {
    if (snapshot.active) return t("hot.processingFile", { file: snapshot.active.file });
    if (snapshot.licenceBlocked) return t(`hot.${snapshot.licenceBlocked}`);
    if (snapshot.paused) return t("hot.paused");
    if (snapshot.queue.length) return t("hot.chip.in", { n: fmt(snapshot.queue.length) });
    return t("hot.idle");
  }

  function folderSubtitle(folder: HotFolder, status: HotFolderStatus) {
    if (status.problem) return t(`hot.problem.short.${status.problem}`);
    return folder.enabled ? printerText(folder) : t("hot.disabled");
  }

  function renderSource() {
    const folder = selectedFolder();
    button("hotAdd").disabled = !settings || folderDialogPending;
    button("hotRemove").disabled = !folder || folderDialogPending;
    button("hotChange").disabled = folderDialogPending;
    const row = (id: string, icon: string, title: string, subtitle: string, trailing: string, tone = "") =>
      `<button class="hot-source-row ${tone}" role="listitem" aria-current="${id === selectedId ? "page" : "false"}" ${hotAction("select", id, "id")}>
        <span class="hot-source-icon">${icon}</span>
        <span class="hot-source-text"><b class="hot-truncate" title="${esc(title)}">${esc(title)}</b><small class="hot-truncate">${esc(subtitle)}</small></span>
        ${trailing}</button>`;
    const running = '<span class="hot-running" aria-hidden="true"></span>';
    const activity = row("", ICON.activity, t("hot.activity"), activitySubtitle(), snapshot.active ? running : "");
    const list = folders().map((entry) => {
      const status = folderStatus(entry);
      const attention = status.counts.error ? "error" : status.counts.warning ? "warning" : "";
      const count = status.counts.error || status.counts.warning;
      const badge = attention
        ? `<span class="hot-badge ${attention}" title="${esc(t("hot.indicator", { warnings: fmt(status.counts.warning), errors: fmt(status.counts.error) }))}">${fmt(count)}</span>`
        : snapshot.active?.folderId === entry.id ? running : "";
      const tone = status.problem ? "problem" : entry.enabled ? "" : "off";
      return row(entry.id, FOLDER_ICON, folderName(entry), folderSubtitle(entry, status), badge, tone);
    }).join("");
    updateMarkup("hotSource", activity + (list ? `<h2 class="sec hot-source-head">${esc(t("hot.title"))}</h2>${list}` : ""));
    $("hotActivityPane").hidden = !!folder;
    $("hotFolderPane").hidden = !folder;
    if (!folder || !settings) return;
    $("hotFolderTitle").textContent = folderName(folder);
    const path = $("hotFolderPath");
    path.textContent = folder.path || t("hot.noFolder");
    path.title = folder.path ? t("hot.openFolder") : t("hot.choose");
    path.classList.toggle("empty", !folder.path);
    // without a folder there is nothing to switch on (the backend would switch it off again)
    $("hotOptions").querySelector<HTMLInputElement>('.hot-head [data-key="enabled"]')!.disabled = !folder.path;
    $<HTMLInputElement>("hotPrefix").placeholder = t("hot.noPrefix");
    const printer = $<HTMLSelectElement>("hotPrinter");
    const printers = settings.printers;
    const printerIndex = printers.findIndex((p) => p.name === folder.printerName && p.x === folder.printerX && p.y === folder.printerY);
    const options = printers.map((p, i) => `<option value="${i}">${esc(p.name)} · ${fmtDpi(p.x)} × ${fmtDpi(p.y)} dpi</option>`);
    if (printerIndex < 0) options.unshift(`<option value="-1" disabled>${esc(printerText(folder))}</option>`);
    updateMarkup("hotPrinter", options.join(""));
    printer.value = String(printerIndex);
    fillFields($("hotOptions"), folder);
    tidyLabels(); // the language may have been applied again since
    if (fieldsFolderId !== folder.id) {
      // A focused text field can still have belonged to the previous folder.
      const focused = document.activeElement as HTMLInputElement | null;
      if (focused?.dataset.key && $("hotOptions").contains(focused)) fillField(focused, folder);
      fieldsFolderId = folder.id;
    }
  }

  function renderManualFolders() {
    $("hotManualCard").hidden = !folders().length && !snapshot.active;
    $("hotManualEmpty").hidden = !$("hotManualCard").hidden;
    updateMarkup("hotManualFolders", folders().map((folder) => {
      const status = folderStatus(folder);
      const chips = (["IN", "WARNING", "ERROR"] as const).map((name) => {
        const key = name.toLowerCase() as Lowercase<typeof name>;
        const count = status.counts[key];
        return count ? `<button class="hot-chip ${key}" ${hotAction("open", subfolderPath(status.path, name))}>${esc(t(`hot.chip.${key}`, { n: fmt(count) }))}</button>` : "";
      }).join("");
      const label = esc(folderName(folder));
      return `<li class="hot-manual-row">
        <input type="checkbox" class="switch" role="switch" aria-label="${esc(t("hot.toggle", { name: folderName(folder) }))}" title="${esc(statusLabel(status))}" ${hotAction("toggle", folder.id, "id")} ${folder.enabled ? "checked" : ""}>
        <div><b>${label}</b><span class="hot-meta">${esc(folder.printerName)} · ${fmtDpi(folder.printerX)} × ${fmtDpi(folder.printerY)} dpi</span></div>
        <div class="hot-chips">${chips}</div></li>`;
    }).join(""));
  }

  function renderRoute() {
    const folder = selectedFolder();
    if (!folder) return;
    const status = folderStatus(folder);
    const title = `<h3 id="hotRouteTitle">${t("hot.folders")}</h3>`;
    if (status.problem) {
      const retry = status.problem === "missing" || status.problem === "notWritable";
      updateMarkup("hotRoute", `${title}<div class="hot-problem" role="status">
        <span class="hot-problem-icon">${ICON.warning}</span>
        <p>${esc(statusLabel(status))}</p>
        <div class="hot-row-actions">
          ${retry ? `<button class="btn" data-hot-action="retry" ${folderDialogPending ? "disabled" : ""}>${t("hot.retry")}</button>` : ""}
          <button class="btn" data-hot-action="choose" ${folderDialogPending ? "disabled" : ""}>${t("hot.choose")}</button>
        </div></div>`);
      return;
    }
    const count = (name: HotSubfolder) => status.counts[name.toLowerCase() as Lowercase<HotSubfolder>];
    const open = (name: HotSubfolder) => hotAction("open", subfolderPath(folder.path, name));
    const label = (name: HotSubfolder) => esc(t("hot.openNamed", { name, n: fmt(count(name)), meaning: t(`hot.meaning.${name.toLowerCase()}`) }));
    // a result row: what happened, the folder it lands in, how many files are there
    const result = (name: HotSubfolder, tone: string) => {
      const key = name.toLowerCase();
      const n = count(name);
      return `<button class="hot-result ${tone}${n ? " filled" : ""}" ${open(name)} aria-label="${label(name)}">
        <span class="hot-result-icon">${ICON[key as keyof typeof ICON]}</span>
        <span class="hot-result-text"><b>${name}</b><small>${t(`hot.meaning.${key}`)}</small></span>
        <strong>${fmt(n)}</strong></button>`;
    };
    updateMarkup("hotRoute", `${title}<div class="hot-flow" id="hotFlow">
      <button class="hot-stage hot-in" ${open("IN")} aria-label="${label("IN")}">
        <span class="hot-stage-label">${ICON.in}<b>IN</b></span>
        <strong>${fmt(count("IN"))}</strong>
        <small>${t("hot.meaning.in")}</small>
      </button>
      <span class="hot-arrow" aria-hidden="true">${ICON.chevron}</span>
      <div class="hot-stage hot-node">
        <span class="hot-stage-label"><b>${t("hot.processing")}</b></span>
        <span class="hot-node-file" id="hotNodeFile"></span>
        <div class="bar" id="hotNodeBar" aria-hidden="true" hidden><i></i></div>
      </div>
      <span class="hot-arrow" aria-hidden="true">${ICON.chevron}</span>
      <div class="hot-results" role="group" aria-label="${esc(t("hot.result"))}">
        ${result("OUT", "ok")}${result("WARNING", "warning")}${result("ERROR", "error")}
        ${result("DONE", "archive")}
      </div>
    </div>`);
  }

  function duration(seconds: number) {
    const n = Math.max(0, Math.floor(seconds));
    return n < 60 ? t("time.sec", { s: fmt(n) }) : t("time.min", { m: fmt(Math.floor(n / 60)), s: fmt(n % 60) });
  }

  function renderQueue() {
    const now = Date.now();
    const queue = [...snapshot.queue].sort((a, b) => a.seq - b.seq);
    $("hotQueueEmpty").hidden = !!queue.length;
    updateMarkup("hotQueue", queue.map((item) => `<li class="hot-queue-row">
      <div class="hot-queue-line">
        <div><b>${esc(item.file)}</b><span class="hot-meta">${esc(item.folderName)}</span></div>
        <span class="hot-meta">${t("hot.wait", { time: duration((now - item.since) / 1000) })}</span>
      </div>
    </li>`).join(""));
  }

  function renderHistory() {
    const clock = new Intl.DateTimeFormat(lang(), { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
    $("hotHistoryEmpty").hidden = !!snapshot.history.length;
    button("hotClear").disabled = !snapshot.history.length || queueActionPending;
    updateMarkup("hotHistory", snapshot.history.map((item) => {
      const glyph = item.outcome === "accepted" ? "✓" : item.outcome === "warning" ? "!" : "×";
      const detail = item.outcome === "error" ? hooks.jobErrorText(item.message)
        : item.outcome === "warning" ? hooks.historyNotes(item.notes).filter(Boolean).join(" · ") : "";
      return `<li class="hot-history-row">
        <div class="hot-history-top"><div><span class="hot-outcome ${item.outcome}"><span aria-hidden="true">${glyph}</span> ${t(`hot.outcome.${item.outcome}`)}</span>
          <b>${esc(item.file)}</b><span class="hot-meta">${esc(item.folderName)}</span></div>
          <span class="hot-meta">${clock.format(item.at)} · ${duration(item.seconds)}</span></div>
        ${detail ? `<p class="hot-meta">${esc(detail)}</p>` : ""}
        <div class="hot-row-actions">
          ${item.pdf ? `<button class="link hot-link" ${hotAction("reveal", item.pdf)}>${t("hot.showPdf")}</button>` : ""}
          ${item.log ? `<button class="link hot-link" ${hotAction("open", item.log)}>${t("hot.openLog")}</button>` : ""}
        </div>
      </li>`;
    }).join(""));
  }

  function showActiveProgress(id: string, active: ActiveHotJob, compact = false) {
    const target = $(id);
    if (!target.querySelector(".bar")) {
      markupCache.delete(target);
      target.replaceChildren($<HTMLTemplateElement>("hotProgressTemplate").content.cloneNode(true));
    }
    const percent = Math.floor(active.percent);
    const title = `${active.folderName} › ${active.file}`;
    const phase = active.phase === "resample"
      ? t("prog.image", { n: fmt(active.done), total: fmt(active.total) }) : t(`phase.${active.phase}`);
    const info = !compact && (active.phase === "find" || active.phase === "verify") && active.total
      ? t("prog.analyzing", { n: fmt(active.done), total: fmt(active.total) }) : "";
    const left = hooks.estimateTime((Date.now() - active.startedAt) / 1000, active.percent);
    const text = (selector: string, value: string) => {
      const field = target.querySelector(selector)!;
      if (field.textContent !== value) field.textContent = value;
    };
    text(".prog-head b", title);
    text(".prog-head span", `${fmt(percent)}%`);
    text(".prog-foot span:first-child", info ? `${phase} · ${info}` : phase);
    text(".prog-foot span:last-child", left);
    const bar = target.querySelector(".bar")!;
    bar.setAttribute("aria-label", title);
    bar.setAttribute("aria-valuenow", String(percent));
    (bar.firstElementChild as HTMLElement).style.width = `${active.percent}%`;
  }

  function renderProgress() {
    const active = snapshot.active;
    $("hotManualProgress").hidden = !active;
    if (active) showActiveProgress("hotManualProgress", active, true);
    else updateMarkup("hotManualProgress", "");
    $("hotPhases").hidden = !active;
    if (active) {
      showActiveProgress("hotProgress", active);
      const phases = hooks.phases(active.conformance || active.phase === "verify");
      const current = phases.indexOf(active.phase);
      updateMarkup("hotPhases", phases.map((phase, i) => hooks.phaseRow(phase, i === current ? "now" : i < current ? "done" : "", "")).join(""));
    } else {
      const key = snapshot.paused ? "hot.paused" : snapshot.manualRunning ? "hot.manualRunning" : "hot.idle";
      updateMarkup("hotProgress", `<p class="hot-empty">${t(key)}</p>`);
    }
    const flow = document.getElementById("hotFlow");
    if (!flow) return;
    const processing = active && active.folderId === selectedId ? active : null;
    flow.classList.toggle("processing", !!processing);
    const file = $("hotNodeFile");
    const label = processing?.file ?? t("hot.waiting");
    if (file.textContent !== label) file.textContent = label;
    file.title = processing?.file ?? "";
    const bar = $("hotNodeBar");
    bar.hidden = !processing;
    (bar.firstElementChild as HTMLElement).style.width = `${processing?.percent ?? 0}%`;
  }

  function render() {
    renderToolbar();
    renderManualFolders();
    renderSource();
    renderRoute();
    renderProgress();
    renderQueue();
    renderHistory();
    $("hotFooter").textContent = t("hot.background", {
      shortcut: document.documentElement.classList.contains("mac") ? "⌘Q" : "Ctrl+Q",
    });
    if (hotView && snapshot.queue.length) {
      timeTimer ??= window.setInterval(renderQueue, 5000);
    } else if (timeTimer !== undefined) {
      window.clearInterval(timeTimer);
      timeTimer = undefined;
    }
  }

  function updateSettings(next: Settings) {
    settings = next;
    if (DEMO && !demoSeeded && !folders().length) {
      demoSeeded = true;
      const make = (name: string, path: string, printer: number, enabled: boolean) => ({
        ...newHotFolderFromSettings({ ...next, selectedPrinter: printer }), name, path, enabled,
      });
      void saveFolders(() => [make("Manga 1200 dpi", "/Users/demo/Hot Folder/Manga 1200 dpi", 0, true), make("Indigo 812,8", "/Users/demo/Hot Folder/Indigo", 2, true), make("Prove", "", 0, false)]);
    }
    if (selectedId && !selectedFolder()) selectedId = "";
    if (!inTauri) snapshot = previewSnapshot();
    render();
  }

  function saveFolders(edit: (current: HotFolder[]) => HotFolder[], afterSave?: (saved: Settings) => void) {
    pendingSave = pendingSave.then(async () => {
      const current = folders();
      const hotFolders = edit(current);
      if (hotFolders === current) return;
      const saved = await saveSettings({ hotFolders });
      afterSave?.(saved);
      updateSettings(saved);
    }).catch((error) => {
      hooks.showError(String(error) === "jobRunning" ? "err.jobRunning" : "err.save");
      render();
    });
    return pendingSave;
  }

  function updateFolder(id: string, patch: Partial<HotFolder>, field?: HTMLInputElement | HTMLSelectElement) {
    const draft = field?.value;
    return saveFolders((current) => current.some((folder) => folder.id === id)
      ? current.map((folder) => folder.id === id ? { ...folder, ...patch } : folder) : current).then(() => {
        const saved = selectedFolder();
        if (field && saved?.id === id && (field.type === "checkbox" || field.tagName === "SELECT" || field !== document.activeElement || field.value === draft)) {
          fillField(field, saved);
        }
      });
  }

  async function pickDirectory(defaultPath = "") {
    if (!inTauri) return window.prompt(t("hot.choose"), defaultPath)?.trim() || null;
    const result = await open({ directory: true, multiple: false, defaultPath: defaultPath || undefined });
    return typeof result === "string" ? result : null;
  }

  async function ensureDirectories(path: string) {
    if (!inTauri) return true;
    try {
      await invoke("ensure_hotfolder_dirs", { path });
      return true;
    } catch (error) {
      const code = String(error).split(":")[0];
      hooks.showError(code === "missing" || code === "notWritable" ? `hot.problem.${code}` : "hot.error.dirs");
      return false;
    }
  }

  function withFolderDialog(action: () => Promise<void>) {
    if (!settings || folderDialogPending) return;
    folderDialogPending = true;
    render();
    void action().catch(() => hooks.showError("err.dialog")).finally(() => {
      folderDialogPending = false;
      render();
    });
  }

  function addFolder() {
    if (!settings) return;
    const folder = newHotFolderFromSettings(settings);
    withFolderDialog(async () => {
      const path = await pickDirectory().catch(() => {
        hooks.showError("err.dialog");
        return null;
      });
      if (path && await ensureDirectories(path)) {
        folder.path = path;
      }
      await saveFolders((current) => [...current, folder], (saved) => {
        selectedId = saved.hotFolders.at(-1)?.id ?? "";
      });
      if (hotView) $("hotSource").querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus();
    });
  }

  function chooseFolder() {
    const folder = selectedFolder();
    if (!folder) return;
    withFolderDialog(async () => {
      const path = await pickDirectory(folder.path);
      if (path && await ensureDirectories(path)) {
        await updateFolder(folder.id, { path });
        if (inTauri) await fetchSnapshot().catch(() => hooks.showError("hot.error.state"));
      }
    });
  }

  function retryFolder() {
    const folder = selectedFolder();
    if (!folder?.path) return;
    withFolderDialog(async () => {
      await ensureDirectories(folder.path);
      if (inTauri) await fetchSnapshot().catch(() => hooks.showError("hot.error.state"));
    });
  }

  function removeFolder() {
    const folder = selectedFolder();
    if (!folder) return;
    withFolderDialog(async () => {
      const question = t("hot.remove.confirm", { name: folderName(folder) });
      const confirmed = inTauri
        ? await ask(question, { title: t("hot.remove"), kind: "warning", okLabel: t("hot.remove.ok"), cancelLabel: t("adv.cancel") })
        : window.confirm(question);
      if (!confirmed) return;
      await saveFolders((current) => current.filter((entry) => entry.id !== folder.id));
      if (hotView) ($("hotSource").querySelector<HTMLButtonElement>('[aria-pressed="true"]') ?? button("hotAdd")).focus();
    });
  }

  async function runQueueAction(command: string, error: string, args?: Record<string, unknown>) {
    if (queueActionPending || !settings) return;
    queueActionPending = true;
    renderToolbar();
    renderHistory();
    try {
      if (inTauri) await fetchSnapshot(command, args);
      else {
        const paused = command === "set_hotfolders_paused" ? Boolean(args?.paused) : snapshot.paused;
        acceptSnapshot({
          ...snapshot,
          paused,
          manualBlocked: !!snapshot.active || (!paused && snapshot.queue.length > 0),
          history: command === "clear_hotfolder_history" ? [] : snapshot.history,
        });
      }
    } catch {
      hooks.showError(error);
    } finally {
      queueActionPending = false;
      renderToolbar();
      renderHistory();
    }
  }

  function openPath(path: string) {
    if (path && inTauri) void invoke("open_path", { path }).catch(() => hooks.showError("hot.error.openPath"));
  }

  function addOptionGroups() {
    // Share labels and controls with the manual sidebar, with the additional saved fields below.
    const options = $("hotForm");
    const append = (key: string, extra = "") => {
      const heading = $("manualSide").querySelector(`h2[data-i18n="${key}"]`)!;
      const group = heading.nextElementSibling!.cloneNode(true) as HTMLElement;
      group.insertAdjacentHTML("beforeend", extra);
      const title = document.createElement("h3");
      title.className = "sec";
      title.dataset.i18n = key;
      options.append(title, group);
    };
    const number = (key: keyof HotFolder, label: string, range: string, attrs: string, unit = "") =>
      `<label class="row"><span data-i18n="${label}"></span><span><input class="num" type="number" data-key="${key}" ${range} ${attrs}>${unit}</span></label>`;
    append("side.resampling",
      number("antiAlias", "rs.aaMin", 'min="1" max="3" step="0.05"', 'data-kind="num" data-off-copydot') +
      number("antiAliasMax", "rs.aaMax", 'min="1" max="3" step="0.05"', 'data-kind="num" data-off-copydot') +
      number("blackLift", "rs.lift", 'min="0" max="1" step="0.01"', 'data-kind="num" data-off-copydot'));
    append("side.blacks");
    const coverage = options.querySelector('[data-key="blackCoverage"]')!.closest(".row")!;
    coverage.insertAdjacentHTML("afterend",
      number("blackReliefEdgeKeepPixels", "bl.edge", 'min="0" max="100" step="1"', 'data-kind="int" data-needs="lightenSolidBlacks"') +
      number("blackReliefMinSolidAreaPixels", "bl.area", 'min="0" step="100"', 'data-kind="int" data-needs="lightenSolidBlacks"', '<span class="unit" data-i18n="unit.px"></span>') +
      number("solidBlackThreshold", "bl.threshold", 'min="0" max="255" step="1"', 'data-kind="int" data-needs="lightenSolidBlacks"'));
    append("side.pageCheck");
    options.insertAdjacentHTML("beforeend", `<h3 class="sec" data-i18n="pane.advanced"></h3>
      <div class="group"><label class="row"><span><span data-i18n="adv.jbig2"></span><span class="sub" data-i18n="hot.jbig2.sub"></span></span>
      <input class="switch" type="checkbox" data-key="jbig2" data-kind="bool"></label>
      <label class="row"><span><span data-i18n="adv.debug"></span><span class="sub" data-i18n="hot.debug.sub"></span></span>
      <input class="switch" type="checkbox" data-key="debug" data-kind="bool"></label></div>`);
    applyI18n(options);
    tidyLabels();
    bindFields<HotFolder>($("hotOptions"), (patch, field) => {
      const folder = selectedFolder();
      if (!folder) return;
      if (!Object.keys(patch).length) return fillField(field, folder);
      void updateFolder(folder.id, patch, field);
    });
  }

  /** Settings-window labels end with a colon; rows in a grouped form do not. */
  function tidyLabels() {
    for (const el of $("hotForm").querySelectorAll<HTMLElement>(".row > span:first-child, .row > span:first-child > span:first-child")) {
      if (el.children.length === 0 && el.textContent?.trimEnd().endsWith(":")) el.textContent = el.textContent.trimEnd().slice(0, -1);
    }
  }

  async function connect() {
    if (!inTauri) return;
    await Promise.all([
      listen<HotFolderSnapshot>("hotfolder-state", ({ payload }) => {
        stateRevision++;
        acceptSnapshot(payload);
      }),
      listen<HotProgress>("hotfolder-progress", ({ payload }) => {
        const active = snapshot.active;
        if (active?.folderId !== payload.folderId || active.file !== payload.file) return;
        progressRevision++;
        snapshot.active = { ...active, ...payload };
        renderProgress();
      }),
    ]);
    await fetchSnapshot();
  }

  addOptionGroups();
  button("tabManual").addEventListener("click", () => setView(false));
  button("tabHot").addEventListener("click", () => setView(true));
  button("tabHot").parentElement!.addEventListener("keydown", (event) => {
    const key = event.key;
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(key)) return;
    event.preventDefault();
    setView(key === "Home" ? false : key === "End" ? true : !hotView, true);
  });
  button("hotConfigure").addEventListener("click", () => setView(true, true));
  button("hotAdd").addEventListener("click", addFolder);
  button("hotRemove").addEventListener("click", removeFolder);
  button("hotChange").addEventListener("click", chooseFolder);
  button("hotFolderPath").addEventListener("click", () => {
    const folder = selectedFolder();
    if (folder?.path) openPath(folder.path);
    else chooseFolder();
  });
  button("hotPause").addEventListener("click", () => void runQueueAction("set_hotfolders_paused", "hot.error.pause", { paused: !snapshot.paused }));
  button("hotManualPause").addEventListener("click", () => void runQueueAction("set_hotfolders_paused", "hot.error.pause", { paused: true }));
  button("hotStop").addEventListener("click", () => {
    if (snapshot.active) void runQueueAction("stop_hotfolder_job", "err.stop");
  });
  button("hotClear").addEventListener("click", () => void runQueueAction("clear_hotfolder_history", "hot.error.clear"));
  $("hotPrinter").addEventListener("change", (event) => {
    const printer = settings?.printers[Number((event.target as HTMLSelectElement).value)];
    const folder = selectedFolder();
    if (printer && folder) void updateFolder(folder.id, { printerName: printer.name, printerX: printer.x, printerY: printer.y });
  });

  for (const id of ["hotSource", "hotMain", "hotManualFolders"]) {
    $(id).addEventListener("click", (event) => {
      const target = (event.target as Element).closest<HTMLElement>("button[data-hot-action]");
      if (!target) return;
      const { hotAction, id, path } = target.dataset;
      if (hotAction === "select" && id !== undefined) {
        selectedId = id;
        renderSource();
        renderRoute();
        renderProgress();
        $("hotMain").scrollTop = 0;
      } else if (hotAction === "open" && path) openPath(path);
      else if (hotAction === "reveal" && path) hooks.reveal(path);
      else if (hotAction === "add") addFolder();
      else if (hotAction === "choose") chooseFolder();
      else if (hotAction === "retry") retryFolder();
    });
  }
  $("hotManualFolders").addEventListener("change", (event) => {
    const field = event.target as HTMLInputElement;
    if (field.dataset.id) void updateFolder(field.dataset.id, { enabled: field.checked }).then(() => {
      const saved = folders().find((folder) => folder.id === field.dataset.id);
      if (saved) field.checked = saved.enabled;
    });
  });

  return {
    start() {
      try { hotView = localStorage.getItem(VIEW_KEY) === "hot"; } catch { /* manual by default */ }
      setView(hotView);
      void connect().catch(() => hooks.showError("hot.error.state"));
    },
    updateSettings,
    show: () => setView(true, true),
    isOpen: () => hotView,
    isManualBlocked,
    onManualBusy() {
      busyFromStart = true;
      renderToolbar();
      void fetchSnapshot().catch(() => hooks.showError("hot.error.state"));
    },
  };
}
