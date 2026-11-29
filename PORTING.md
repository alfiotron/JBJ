# Porting checklist (Java → Rust)

Source: Legato source site `JBJ` (read-only). Excluded: `*_old.java`, `Imagemagick`, `AHPD`, `StocasticDithering`, `BMPNative` (except `saveTIFFImage`), `MangaScreenSeparator`, `TextAreaOutputStream`, `SplashScreen`, Hotfolders tab.

## Step 1 — Skeleton (UI only, no Java logic yet)
- [x] `Jbj.java` main window → `index.html` + `src/main.ts` (layout, open / save-as, printer menu, Start/Stop, progress, phases — simulated)
- [x] `SettingsDialog.java` → `settings.html` + `src/settings.ts` (panes; values not saved yet)
- [x] `Resolutions.java` default printer list (sample, replaced in step 2)

## Step 2 — Settings and printers
- [x] `SettingsManager.java` → `src-tauri/src/settings.rs` (kept keys + new ones including `recentFiles` capped at 10 deduplicated paths and preserved across `reset()` with `language` and `lastpath`, JSON in app config dir, reads old Java `settings.json`)
- [x] `Resolutions.java` → editable printers (Settings › Stampanti, menu Stampante)

## Step 3 — PDF analysis
- [x] `PrintImageLocations.java` → `src-tauri/src/pdf/scan.rs` (`q`/`Q`/`cm`/`Do` walk, forms + transparency groups, owner keys, matrix chain, trim box 80 % rule, ink-is-black, `csSafeForDG`, `scan_cancellable` with `AnalysisState` cancelling superseded scans, `O(2)` determinant + circular-mean `rotation_of`, quarter-turn target DPI swapping on asymmetric printers, strict skip of multi-channel/spot images with `grayscale` on, uniform non-fatal `unsupported` guards for `JBIG2Decode`/`JPXDecode`/`DCTDecode`/`/SMask`/`/Mask`/`CCITT K>0`/chained filters) + `pdf/colorspace.rs` (resolving named `/Resources /ColorSpace` entries including nested Form inheritance), `pdf/geom.rs`
- [x] `ImageProperties.java` (+ `MatrixStep`, `OwnerType`) → `PlacedImage` in `pdf/scan.rs`
- [x] `StreamContainerRef.java` → owner keys (resolved again when writing, step 5); `DoublePoint.java` not needed
- [x] `GrayscaleAnalysis.isBitmap` — not used by the active Java code: not ported
- [x] `ProcessPDF` phase 1 bucket split (remove / resize / lighten-only / DeviceGray-only)
- Tools: `cargo run --example scan -- file.pdf [dpi]` prints the analysis; `--example make_sample` writes a test PDF

## Step 4 — Resampling engine
- [x] `MangaResize.java` → `src-tauri/src/imaging/resize.rs` (4 algorithms, Decorr3, Blue noise + void-and-cluster tile, adaptive downscale, risk grid, selective blur, black lift, anti-moiré warp, bicubic rotation, `resize_cancellable`, independent X/Y target DPI handling on asymmetric printers, risk maps for Debug) — **pixel-identical to Java** (`tests/golden_resize.rs`, 13 reference cases made by the Java code; regenerate with `scripts/golden-java.sh`)
- [x] `java.util.Random` / `SplittableRandom` → `imaging/random.rs` (bit-exact)
- [x] TIFF raw read/write (PackBits, strips, both photometrics) → `src-tauri/src/imaging/tiff.rs`
- Tools: `cargo run --release --example golden -- input|run|compare` (Java vs Rust comparison)

## Step 5 — Writing the new PDF
- [x] `ProcessPDF.doInBackground` phases 1–4 → `src-tauri/src/job.rs` (scan, memory-bounded Rayon batches with cooperative cancellation across scan/resize/`BlueNoiseMask` and fail-fast, non-fatal `ProcessImageError::Unsupported`, sanitized filenames and stale `.tif`/`.tiff` cleanup in Debug folder, rewrite per owner, save via temp file + rename; progress, cancel, log)
- [x] `extractBitmapImage`, `detectBitmapPolarity`, `getStencilEmptyBit`, `detectIndexedBitmapPolarity` → `pdf/extract.rs` (Flate/LZW/raw + CCITT G3-1D/G4 decode, named `/Resources /ColorSpace` support for `Indexed` polarity and `gray8` extraction). Improvement: `/Decode [1 0]` honoured on plain DeviceGray (Java ignored it)
- [x] `updateOwnerResources`, `replaceSingleImage`, `removeImageBlockByOccurrence`, `computeReplacementLocalMatrixFromChain`, `createImageXObjectFrom*` → `pdf/write.rs`. Differences (robustness): replaced draw becomes `q M cm /New Do Q` with `M = CTM⁻¹·canonical` (exact even with several `cm`); removal drops only the `Do`; old resource removed only if no longer drawn; inherited/shared resources copied before changes; compatible shared Form XObject draws are rewritten once while diverging invocations (scales/rotations, bleed vs inside-trim, or implicit annotation referrers) are cloned bottom-up per variant (`resolve_form_variants`), and shared image XObjects receiving Step 3a in-place colour changes are cloned whenever another draw must stay unchanged; new images keep ColorSpace/Decode/ImageMask and use the smaller of CCITT G4 / Flate
- [x] `ImageElaborator` (resize path) → `job::process_image`; the moiré-only branch (no-op in Java too) and its `enableMoireBreak` setting were removed
- [x] Grayscale-as-line-art (`extractGrayscaleImage` + `GrayscaleAnalysis.separateGray`): the Java path was broken (fed the 8-bit image to the 1-bit resampler and covered the residue with an opaque bitmap). Rewritten: pixels 0–4 → resampled stencil mask painted black over the 8-bit residue (drawn *before* `<local> cm` so rotated images keep their original CTM; Flate/raw/LZW gray only; DCT/JPX gray reported unsupported)
- [x] `BMPNative.saveTIFFImage` → `imaging/tiff.rs` (`write_gray`) for Debug files
- Work files: none without Debug (all in memory); with Debug a `<output>_jbj_debug/` folder keeps input/output TIFFs, grayscale residues and risk maps
- Tools: `cargo run --release --example process -- in.pdf out.pdf [dpi] [--debug] [--gray]`; tests `tests/job_end_to_end.rs`

## Step 6 — Blacks and DeviceGray
- [x] `BlueNoiseMask.java` → `src-tauri/src/imaging/bluenoise.rs` (128-px void-and-cluster tile stretched for asymmetric dpi, 4-connected large solid areas, `u16` Chebyshev distance erosion, `apply_cancellable`, holes below 1 − coverage) — **pixel-identical to Java** (`tests/golden_mask.rs`, 4 reference cases made by the Java code). Applied after resampling, or on the extracted image when the resolution is already right (Java `toLightenOnly`)
- [x] `convertImageToDeviceGray` → `pdf/color.rs::to_device_gray` (1-bit: /Decode from polarity + black level; n-bit: colour space only)
- [x] `recolorIndexedBlack` → `pdf/color.rs::recolor_indexed_black_with_resources` (also resolving named `/Resources /ColorSpace` into a local `Indexed` array without mutating shared resources)
- [x] `findEffectiveFillAtDo`, `recolorMaskFill`, `convertMaskFillToDeviceGray`, `recolorStencilByOccurrence`, `convertStencilFillToDeviceGrayByOccurrence` → `pdf/color.rs` (fill tracking with the q/Q stack) + `pdf/write.rs` (`RewriteStats` counting stencil `FillChange`s only when `color::fill_ops` emits operators). Difference: the new fill is set only around the mask's own draw (`q <fill> /Mask Do Q`); the original setter is never edited, so no orphan `cs` can be left (the Java needed extra code for that, Konica Minolta 7136 issue)
- [x] Rules kept: holes only on black-ink bitmaps (stencils included); with holes, DeviceGray uses black level 1.0 (lightening already in the pixels); stencils get DeviceGray/recolour of the fill; non-black fills are left alone; Indexed recolour only when not converted to DeviceGray
- [x] `GrayscaleAnalysis.separateGray`, `SeparateImage.java` (step 5, rewritten)
- Dev builds (`npm start`) compile with optimisation (`[profile.dev]` in Cargo.toml): the engine is too slow unoptimised

## Step 7 — Desktop distribution
- [x] Operator-facing errors in Italian and English for analysis, processing, writing, settings and file dialogs. Job diagnostics stay in the log with local-time + UTC offset timestamps (`src-tauri/src/log.rs`).
- [x] Native menu bar with **Apri recenti / Open Recent** (parent-folder disambiguation + *Clear Menu*), live menu item state sync (`set_ui_state`), and platform-appropriate Finder/folder labels.
- [x] Ricciolo icons configured for native bundles. Secondary text and the white Start label checked against both system palettes.
- [x] Apple Silicon app and disk image built locally. The app has a local ad-hoc signature. Public distribution with Developer ID and notarization requires Apple credentials.
- [x] Continuous integration workflow (`.github/workflows/ci.yml`: `npm run check`, `npm run build`, `cargo clippy --all-targets -- -D warnings`, `cargo test` on push/PR) and installer workflow (**Installatori JBJ** in `.github/workflows/installers.yml`: macOS arm64 DMG, Windows x64 MSI/EXE, Linux x64 DEB/AppImage on tag or manual run). On a native development machine use `npm ci` and `npm run tauri build`.
- [ ] Verify the Windows and Linux artifacts on their respective systems after the first workflow run.

## Extra — Copydot Toolkit algorithm (not from the Java)
- [x] `copydot_resample.py` (`_resample_packed`: parameters, horizontal byte/phase LUT, vertical weights, quantizer with MS CRT noise and 2D residual transport) → `src-tauri/src/imaging/copydot.rs` — **bit-identical** to the 6 reference vectors (`tests/golden_copydot.rs`). Vertical weights in exact 2⁻⁸⁰ fixed point instead of 40-digit Decimal. TIFF I/O of the Python script not ported (JBJ works on PDF images).
- [x] Uses the exact ratio image dpi / printer dpi (`Params::scale`); output size stays JBJ's (rounded); rotated draws: bicubic rotation + chosen dithering at the source resolution, then Copydot
- [x] Setting value `copydot`; anti-alias / black lift / adaptive controls dimmed when selected (dithering stays: used for rotated draws)

## Change — blacks (user decision)
- [x] "Retino blue noise" (`lightenSolidBlacks` + `blackCoverage`) and "Inchiostro K" (`rewriteBlack` + `maskBlackLevel`) are two separate functions, each with its switch; both can apply (scan: `rewrite_black`, image flag `needs_black_change`). Difference from Java: with holes, DeviceGray still gets the K value in /Decode
- [x] Settings files without `rewriteBlack`: on if the level is below 100 % (Java files: only if lightening was on, as the Java tool did)

## Change — content-stream rewrite and inherited fill (robustness)
- [x] `pdf/content.rs`: own tokenizer with byte offsets (strings, comments, dictionaries, `#xx` names, inline images `BI … ID … EI` with exact length when unfiltered, `EI` heuristic otherwise). `write::rewrite_content_counted` now splices only the edited `/Name Do` pairs and copies every other byte unchanged: no more lopdf decode + encode (that rounded every page number to `f32` and dropped filtered inline images). The `Do` list must match lopdf's reading (the scan's occurrence counter), else the owner is not rewritten (fail-fast). New numbers: up to 12 significant digits, never exponent form.
- [x] Fill inherited by Form XObjects: the scan tracks the fill with the q/Q stack and records it at every form invocation (`FormInvocation::entry_fill`); a form whose stencil fill changes is split into variants by caller fill (`FormVariantSig::entry_fill`) and rewritten starting from that fill (`OwnerChanges::initial_fill`). A stencil in a form drawn with a spot colour keeps it. Java started every stream from black.
- [x] Colour-space-aware fill (`color::Space`): `cs` sets the initial colour of its space (PDF 32000 8.6: 0 per component, DeviceCMYK 0 0 0 1, Separation tint 1), resolving named spaces in `/Resources`. Black = gray/RGB/CMYK black (device or ICC/Cal), or a `Black` separation at full tint; spot, DeviceN, Indexed, Lab, Pattern are never black (the Java read `0 scn` in a spot colour as black). Recolour writes the operator of the space in force (`g` / `rg` / `k` / `scn`).
- Tools: `examples/process.rs` takes `--keep-strips`, `--algo=NAME`, `--dither=NAME`.

## Change — CCITT G4 encoder
- [x] `imaging/g4.rs`: own T.6 encoder replacing the `fax` crate's (still used to decode). Each row takes the cheapest valid mode sequence (shortest path over the changing elements: pass when b2 < a1, vertical when |a1 − b1| ≤ 3, horizontal always), not the textbook greedy order. On a real 204-page book (370 G4 masks): 3.75 % smaller than the stored streams (the `fax` encoder was 3.25 % larger), round trip identical on every image, about 0.07 s per 7000×10000 image. Copydot job at 1200 dpi: 552 → 521 MB.

## Change — production safety
- [x] Existing automatic output: the main window asks **Replace** / **Keep Both** (`output_exists`, `free_output_path` → `name (2).pdf`, `disk::free_output_path`); paths from Save As are already confirmed by the system dialog.
- [x] Settings read key by key (`Settings::load_checked`): a wrong-typed value drops only that key; unreadable file → defaults. The original is copied to `settings-damaged-<secs>.json` and the main window shows a persistent warning (`take_settings_issue`), with operator labels for the keys.
- [x] Unreadable content: the scan also reads every stream with `pdf/content.rs` and requires the same `Do` list as lopdf (`content::same_draws`; lopdf may stop early without an error). Otherwise the stream is not walked, the page is listed (`ScanResult::unreadable_pages`, `Summary::unreadable_pages`), shown after the analysis and in the summary, and the job goes on instead of failing at the rewrite.
- [x] Disk: free space checked before the job (≥ input size) and before saving (estimated output size) → `noSpace` error with GB needed / free (`disk::available_space`: `statvfs` / `GetDiskFreeSpaceExW`); the temporary file is `sync_all`-ed before the rename.

## Change — conformance check, page-level image check
- [x] 1B "white paper darkened": suspect pixels of the 144 dpi interpolated renders are grouped and rendered again at 1200 dpi without image interpolation (`render_crop`, `hayro::render_into`); the job fails only on ≥ 16 device pixels of ink on paper that is white in the expected original (paper shrunk by 2 device pixels for resampled edges). Real case: page 116 of a 160-page book, a DeviceGray image edge greyed 253 → 239 by hayro's interpolation, now passes; a 2-device-pixel hairline leaking into a balloon still fails.
- [x] 2B rewritten on the page renders (the user's choice: the bitmap is judged as integrated in its page, not alone), area-averaged to about 72 dpi over each bitmap (64–512 cells on the long side): correlation of the ink the bitmap adds over the page without bitmaps (inverted / mirrored / rotated / garbage), whole-cell shift search (a draw written elsewhere than declared), overall ink and 8×8 zones within the band of holes / K value / DeviceGray / black lift, cells whose ink vanished or appeared entirely (covered by a box, cut), colour of coloured masks over a neutral background (a coloured stencil printed black). Metrics of every image logged (`ImageMetrics`, lowest correlation and worst zone always in `jbj.log`). Thresholds calibrated on the real books with every algorithm and black setting.
- [x] Pattern swaps: two different variants for one pattern name in one content stream are refused (pattern space does not depend on the CTM at `scn`, so one owner picks one variant per name); a `Fill` edit keeps the original `/Name Do` bytes verbatim, two non-UTF-8 names that read the same as text are refused.
