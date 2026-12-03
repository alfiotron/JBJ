// Licence agreement window: before acceptance, the text with the two check boxes (agreement +
// specific approval of the clauses under articles 1341–1342 of the Italian Civil Code) and
// Decline / Accept; afterwards, the text with the date of acceptance.
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { marked } from "marked";
import textIt from "../legal/EULA.it.md?raw";
import textEn from "../legal/EULA.en.md?raw";
import { applyI18n, lang, setLang, t, type Lang } from "./i18n";
import { effectiveLanguage, inTauri, loadSettings } from "./settings-api";

interface Acceptance { version: string; acceptedAt: number; language: string; appVersion: string; clausesApproved: boolean }
interface EulaStatus { version: string; accepted: boolean; acceptance: Acceptance | null }

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const read = $<HTMLInputElement>("chkRead");
const clauses = $<HTMLInputElement>("chkClauses");
const accept = $<HTMLButtonElement>("btnAccept");
const textLang = $<HTMLSelectElement>("textLang");
let status: EulaStatus = { version: "", accepted: false, acceptance: null };
let busy = false;

function renderText(l: Lang) {
  $("article").innerHTML = marked.parse(l === "en" ? textEn : textIt, { async: false });
  textLang.value = l;
}

function renderFooter() {
  $("acceptBox").hidden = status.accepted;
  $("viewBox").hidden = !status.accepted;
  $("intro").hidden = status.accepted;
  accept.disabled = busy || !read.checked || !clauses.checked;
  if (status.accepted && status.acceptance) {
    const when = new Intl.DateTimeFormat(lang() === "en" ? "en-GB" : "it-IT", { dateStyle: "long" }).format(new Date(status.acceptance.acceptedAt * 1000));
    $("acceptedText").textContent = t("eula.acceptedOn", { date: when, v: status.acceptance.version });
  }
}

function render() {
  applyI18n();
  document.title = t("eula.window");
  if (inTauri) void getCurrentWindow().setTitle(document.title).catch(() => {});
  renderFooter();
}

async function init() {
  let l = lang();
  // the saved language (in a browser preview too: the guide's screenshots)
  try { l = await effectiveLanguage(await loadSettings()); } catch { /* system language */ }
  if (inTauri) {
    try { status = await invoke<EulaStatus>("get_eula_status"); } catch { /* ask */ }
  }
  setLang(l);
  renderText(l);
  render();
  (status.accepted ? $("btnClose") : read).focus();
}

read.addEventListener("change", renderFooter);
clauses.addEventListener("change", renderFooter);
textLang.addEventListener("change", () => renderText(textLang.value === "en" ? "en" : "it"));

accept.addEventListener("click", async () => {
  if (accept.disabled || !inTauri) return;
  busy = true;
  $("error").hidden = true;
  renderFooter();
  try {
    await invoke("accept_eula", { language: textLang.value, clausesApproved: clauses.checked });
  } catch {
    $("error").textContent = t("eula.error");
    $("error").hidden = false;
    busy = false;
    renderFooter();
  }
});
$("btnDecline").addEventListener("click", () => {
  if (inTauri) void invoke("decline_eula");
});
$("btnClose").addEventListener("click", () => {
  if (inTauri) void getCurrentWindow().close();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && status.accepted && inTauri) void getCurrentWindow().close();
});

void init();
