import it from "./i18n/it.json";
import en from "./i18n/en.json";

export type Lang = "it" | "en";
type Dict = Record<string, string>;

const dicts: Record<Lang, Dict> = { it, en };

// The language is saved in the settings; until they load, follow the system.
let current: Lang = navigator.language.toLowerCase().startsWith("en") ? "en" : "it";

export function lang(): Lang {
  return current;
}

export function setLang(next: Lang): void {
  current = next;
  document.documentElement.lang = next;
  applyI18n();
}

export function t(key: string, vars: Record<string, string | number> = {}): string {
  const template = dicts[current][key] ?? dicts.it[key] ?? key;
  return template.replace(/\{(\w+)\}/g, (_, name: string) => String(vars[name] ?? `{${name}}`));
}

export function fmt(n: number, digits = 0): string {
  return new Intl.NumberFormat(current === "it" ? "it-IT" : "en-US", {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(n);
}

/** dpi with one decimal only when needed (812,8 / 1200). */
export function fmtDpi(n: number): string {
  return fmt(n, Number.isInteger(n) ? 0 : 1);
}

/** Number for an edit field: locale decimal separator, no thousands grouping (812,8 / 812.8). */
export function fmtEdit(n: number): string {
  return new Intl.NumberFormat(current === "it" ? "it-IT" : "en-US", { useGrouping: false, maximumFractionDigits: 2 }).format(n);
}

/** Reads a number typed with either "," or "." as decimal separator ("1.200,5", "1,200.5", "812,8"). */
export function parseNum(text: string): number {
  let s = text.replace(/[\s\u00a0']/g, "");
  const comma = s.lastIndexOf(","), dot = s.lastIndexOf(".");
  if (comma >= 0 && dot >= 0) {
    // both present: the last one is the decimal separator, the other is grouping
    s = comma > dot ? s.replace(/\./g, "").replace(",", ".") : s.replace(/,/g, "");
  } else {
    s = s.replace(",", ".");
  }
  return s === "" ? NaN : Number(s);
}

/** Fills elements marked with data-i18n (text), data-i18n-title, data-i18n-aria. */
export function applyI18n(root: ParentNode = document): void {
  root.querySelectorAll<HTMLElement>("[data-i18n]").forEach((el) => {
    el.textContent = t(el.dataset.i18n!);
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-title]").forEach((el) => {
    el.title = t(el.dataset.i18nTitle!);
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-aria]").forEach((el) => {
    el.setAttribute("aria-label", t(el.dataset.i18nAria!));
  });
}
