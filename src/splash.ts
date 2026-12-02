// Startup window: logo, version, copyright and the alpaca while the main window loads.
// The core closes it once the main window has drawn (at least a moment, so it can be read).
import { getVersion } from "@tauri-apps/api/app";
import { applyI18n, setLang, t } from "./i18n";
import { effectiveLanguage, inTauri, loadSettings } from "./settings-api";

async function init() {
  applyI18n();
  if (!inTauri) return;
  try {
    setLang(await effectiveLanguage(await loadSettings()));
  } catch { /* system language */ }
  try {
    document.getElementById("version")!.textContent = t("splash.version", { v: await getVersion() });
  } catch { /* no version line */ }
}

void init();
