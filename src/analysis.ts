// PDF analysis (step 3): the Rust scan, or sample data in a plain browser preview.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { inTauri, type Printer, type Settings } from "./settings-api";

export type Action = "remove" | "resize" | "lightenOnly" | "deviceGrayOnly";

export interface PlacedImage {
  page: number;
  objectName: string;
  ownerType: "page" | "form" | "transparencyGroup" | "pattern";
  pixelWidth: number;
  pixelHeight: number;
  bits: number;
  colorSpace: string;
  isStencil: boolean;
  filters: string[];
  bitmap: boolean;
  resX: number;
  resY: number;
  rotation: number;
  resizeW: number;
  resizeH: number;
  action: Action;
  unsupported: string | null;
  pageUntouched: boolean;
  overprintSkippedDg: boolean;
}

export interface ScanResult {
  pages: number;
  imagesSeen: number;
  bitmapsSeen: number;
  grayscaleSeen: number;
  alreadyOk: number;
  images: PlacedImage[];
  counts: { remove: number; resize: number; lightenOnly: number; deviceGrayOnly: number };
  unsupported: number;
  untouchedPages: number[];
  untouchedFormats: string[];
  unreadablePages: number[];
  overprintSkippedDg: number;
  calibratedGrayOverprint: number;
  iccCurveSkippedDg: number;
  inlineImages: number;
  specialBitmaps: number;
  hasSignature: boolean;
}

export interface Analysis {
  path: string;
  fileSize: number;
  printer: Printer;
  scan: ScanResult;
}

/** Settings that change the scan result: when one changes, the open PDF is analysed again. */
export function scanSignature(s: Settings): string {
  const p = s.printers[s.selectedPrinter];
  return JSON.stringify([p?.x, p?.y, s.enableResize, s.enableRemoveStrips, s.grayscale, s.lightenSolidBlacks && s.blackCoverage < 1.0, s.rewriteBlack && s.maskBlackLevel < 0.995, s.deviceGray]);
}

/** Images that will really be processed (not removed, not unsupported, not on an untouched page). */
export function toProcess(a: Analysis): number {
  return a.scan.images.filter((i) => !i.pageUntouched && i.action !== "remove" && !i.unsupported).length;
}

export async function analyze(path: string, settings: Settings, onPage: (page: number, total: number) => void): Promise<Analysis> {
  if (!inTauri) return previewAnalysis(path, settings, onPage);
  let unlisten: UnlistenFn | undefined;
  try {
    unlisten = await listen<{ page: number; total: number }>("scan-progress", ({ payload }) => onPage(payload.page, payload.total));
    return await invoke<Analysis>("analyze_pdf", { path });
  } finally {
    unlisten?.();
  }
}

// ── Browser preview: plausible data from the file name ──
async function previewAnalysis(path: string, s: Settings, onPage: (p: number, t: number) => void): Promise<Analysis> {
  let h = 0;
  for (const c of path) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  const pages = 64 + (h % 120);
  for (let p = 1; p <= pages; p += 8) {
    onPage(p, pages);
    await new Promise((r) => setTimeout(r, 15));
  }
  onPage(pages, pages);
  const printer = s.printers[s.selectedPrinter];
  const images: PlacedImage[] = [];
  for (let i = 0; i < pages; i++) {
    const outside = i % 37 === 5;
    const w = 2400, hh = 3410;
    images.push({
      page: i + 1, objectName: `Im${(i % 3) + 1}`, ownerType: i % 5 === 0 ? "form" : "page",
      pixelWidth: w, pixelHeight: hh, bits: 1, colorSpace: "DeviceGray", isStencil: false,
      filters: [i % 29 === 3 ? "JBIG2Decode" : "CCITTFaxDecode"], bitmap: true, resX: 1200, resY: 1200, rotation: 0,
      resizeW: Math.round((w / 1200) * printer.x), resizeH: Math.round((hh / 1200) * printer.y),
      action: outside ? "remove" : "resize", unsupported: i % 29 === 3 && !outside ? "JBIG2Decode" : null,
      pageUntouched: i % 29 === 3 && !outside, overprintSkippedDg: false,
    });
  }
  const remove = images.filter((i) => i.action === "remove").length;
  const untouchedPages = images.filter((i) => i.pageUntouched).map((i) => i.page);
  return {
    path,
    fileSize: pages * 260_000,
    printer,
    scan: {
      pages, imagesSeen: pages + 12, bitmapsSeen: pages + 4, grayscaleSeen: 8, alreadyOk: 4, images,
      counts: { remove, resize: images.filter((i) => !i.pageUntouched && i.action === "resize").length, lightenOnly: 0, deviceGrayOnly: 0 },
      unsupported: untouchedPages.length, untouchedPages, untouchedFormats: untouchedPages.length ? ["JBIG2Decode"] : [], unreadablePages: [], overprintSkippedDg: 0, calibratedGrayOverprint: 0, iccCurveSkippedDg: 0, inlineImages: 0, specialBitmaps: 0, hasSignature: false,
    },
  };
}
