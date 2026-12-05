# JBJ user guide

JBJ is a desktop application for prepress and digital print shops that prepares print-ready PDFs by optimising line-art images (1-bit bitmaps and, optionally, 8-bit greyscale line art).

For each PDF you open, JBJ analyses pages, XObject forms and graphics transformations, finds the images that do not exactly match the dpi of the selected press, resamples them to the printer's native resolution with algorithms designed for line art and screens (manga/comics and line-art graphics), removes images outside the trim size, can lighten solid black areas and convert blacks to `DeviceGray`, then rewrites the PDF and saves a new file (`Processed_<original name>.pdf`) without ever overwriting the original.

---

## Contents

- [Getting started](#getting-started)
   - [What JBJ does and does not do](#what-jbj-does-and-does-not-do)
   - [Your first job in 6 steps](#your-first-job-in-6-steps)
1. [Interface overview and workflow](#1-interface-overview-and-workflow)
2. [Summary table of all settings](#2-summary-table-of-all-settings)
3. [Every setting in detail](#3-every-setting-in-detail)
   - [Printer](#31-printer)
   - [Resampling](#32-resampling)
   - [Solid blacks and colour space](#33-solid-blacks-and-colour-space)
   - [Page](#34-page)
   - [General settings](#35-general-settings)
   - [Advanced settings](#36-advanced-settings)
   - [Conformance](#37-conformance)
   - [Licence](#38-licence)
4. [Menu bar and keyboard shortcuts](#4-menu-bar-and-keyboard-shortcuts)
5. [Supported formats, known limits and configuration files](#5-supported-formats-known-limits-and-configuration-files)
6. [Error messages and troubleshooting](#6-error-messages-and-troubleshooting)
7. [Final tips](#7-final-tips)
8. [Hot Folders](#8-hot-folders)
   - [What Hot Folders are](#81-what-hot-folders-are)
   - [The IN, OUT, DONE, WARNING and ERROR folders](#82-the-in-out-done-warning-and-error-folders)
   - [One queue, one PDF at a time](#83-one-queue-one-pdf-at-a-time)
   - [The Hot Folder window](#84-the-hot-folder-window)
   - [Hot Folder options](#85-hot-folder-options)
   - [Closing the window and quitting JBJ](#86-closing-the-window-and-quitting-jbj)
   - [Network drives](#87-network-drives)
   - [Practical tips](#88-practical-tips)
9. [Third-party software licences](#9-third-party-software-licences)

---

## Getting started

### What JBJ does and does not do

JBJ does **one thing only**: it brings the PDF's line-art images to the exact resolution of your press and, if you ask it to, lightens solid blacks or converts them to `DeviceGray`. The rest of the PDF (text, vectors, colour images, layout) stays as it was.

> **JBJ is not a preflight tool.** JBJ **does not check that the incoming PDF is correct**: it does not check fonts, colours and profiles, bleed and trim size, the resolution of colour images, overprints, transparency, PDF/X conformance, or whether the content is what the customer wanted. JBJ assumes the PDF **has already been checked** with preflight software, or that **it will be checked right after** processing with dedicated software, before it goes to press. An error already present in the incoming PDF is still there in the processed PDF.

JBJ's own checks also concern **only its own work**, not the correctness of the PDF:

- the **Conformance check** and the presence check compare the processed pages with the original to make sure JBJ has not damaged anything: they do not judge the original;
- the warnings about pages left untouched (unsupported formats, unreadable content) tell you where JBJ did **not** intervene: those pages must be checked like any other.

The recommended workflow is therefore: **preflight → JBJ → proof → print run**. As the licence agreement also requires, always check the processed PDF before going to press (for example with a proof) and keep the original.

### Your first job in 6 steps

1. **Accept the agreement and install the licence.** On first start JBJ shows the licence agreement. Then install the `.jbjlic` file you received: drag it onto the JBJ window, or use **Settings › Licence › Install Licence…** (details in [Licence](#38-licence)).
2. **Choose the printer.** At the top of the sidebar, choose the press you will print on. Its resolution must be the press's **native** one: if yours is not listed, add it in **Settings › Printers** (see [Printer](#31-printer)).
3. **Leave the other settings as they are.** For your first job the defaults are fine: *JBJ area coverage* resampling, no changes to blacks.
4. **Open the PDF.** Drag it onto the window, or press **Open PDF** (`⌘O` / `Ctrl+O`). JBJ analyses it without changing it and shows in the **What JBJ will do** card how many images it will resample.
5. **Press Start** (`⌘R` / `Ctrl+R`). JBJ saves a new file `Processed_<name>.pdf` in the same folder as the original, which **is never modified**.
6. **Check the result.** Read the final summary: any pages shown in orange must be checked by eye. Then run preflight, if you did not do it before, and make a proof before the print run.

To learn more: [Workflow in 5 steps](#workflow-in-5-steps), [Hot Folders](#8-hot-folders) for PDFs that arrive continuously, [Error messages](#6-error-messages-and-troubleshooting) if something goes wrong.

---

## 1. Interface overview and workflow

### Startup, version and copyright

When it opens, JBJ shows for a couple of seconds a **splash screen** with the logo (the grid of red dots growing to solid, next to the JBJ wordmark: the same mark as the app icon in the Dock, in the taskbar and, with Hot Folders active, in the menu bar), the installed version, the text *Starting…* and the copyright (© 2026 Alberto Galloni). The splash screen closes by itself as soon as the main window is ready.

#### Licence agreement

JBJ is licensed for use. **On first start**, after the splash screen, the **Licence Agreement** window appears with the full text, in Italian or English (choose the language at the top right; in case of differences the Italian text prevails). To use JBJ:

1. read the agreement;
2. tick **I have read the licence agreement and I accept it**;
3. tick **I specifically approve clauses 3, 4, 5, 10, 11, 12 and 13** (this is the separate approval required by articles 1341 and 1342 of the Italian Civil Code for the clauses on duration, payment, limitations, warranty, liability, termination and jurisdiction);
4. click **I accept**: the main window opens.

With **I decline**, or by closing the window, JBJ quits. Until the agreement is accepted JBJ **processes nothing**: no manual jobs and no Hot Folders. The acceptance is remembered on that computer and the window does not appear again, unless a new version of JBJ brings an updated agreement: in that case JBJ asks you to accept the new text. Restoring the defaults does not clear the acceptance.

You can reread the agreement at any time from the **Help › Licence Agreement…** menu or from **Settings › General › About**; at the bottom of the window you will find the date it was accepted.

Once the agreement is accepted, processing PDFs also requires a **valid licence** in your company's name: see [Licence](#38-licence).

You can find the JBJ **version** at any time:

- in **Settings › General**, on the **About** row, together with the copyright;
- on macOS in the **JBJ › About JBJ** menu;
- at the top of the help window.

Always give the version when you ask for support.

### Main window

The JBJ window is divided into two areas:

- **Left sidebar (quick settings)**: keeps the most used options always in view (*Printer*, *Resampling*, *Solid blacks*, *Page and checks*). To take up less space, *Coverage* and *K value* sit on the same row as their switch, and the explanation of each option appears when you hover the pointer over the row. All changes in the sidebar and in the Settings window are saved to disk automatically as soon as they are made. At the bottom is the **Settings (`⌘,` on macOS / `Ctrl+,` on Windows and Linux)** link for the detailed parameters.
- **Right work area**:
  - **Toolbar at the top**: shows the name of the open file and the current status (*No PDF open*, *Analysing*, *Ready*, *Processing*, *Stopping…*, *Completed*, *Stopped*, *Failed*), together with the buttons:
    - **Open PDF** (folder icon): opens the file picker.
    - **Show the processed PDF in Finder** *(Show the processed PDF in folder on Windows and Linux)* (magnifier icon): becomes active at the end of the job to open the folder containing the saved PDF.
    - **JBJ Help** (question mark icon): opens this guide.
    - **Stop**: stops the processing in progress.
    - **Start**: runs the job on the analysed PDF.
  - **Document tile**: shows the halftone thumbnail, PDF name, number of pages, size on disk, count of total images and of line-art images, plus the destination path (**Save to …**) with the **Change…** button to choose a specific path or name for that file.
  - **Progress bar**: shows the active phase, the overall percentage, the `Image n of N` counter during resampling (or `Page n of N` during the conformance check, if enabled) and the estimated time left.
  - **Phases list** *(5 phases by default; 6 with Conformance check on)*:
    1. **Reading PDF** *(0–10 %)*
    2. **Finding images** *(10–20 %)*
    3. **Resampling images** *(20–82 %)*
    4. **Rewriting pages** *(82–90 %)*
    5. **Conformance check** *(optional, between Rewriting pages and Saving: it appears and runs only with “Conformance check” on, redistributing the final percentages)*
    6. **Saving** *(90–100 %; with “Conformance check” off it includes the presence check of the resampled images)*
  - **“What JBJ will do” card**: at the end of the analysis it previews the exact plan of operations without writing anything to disk:
    - *Images to resample to … dpi*
    - *Images outside the trim box to remove*
    - *Images with only a black change*
    - *Images with DeviceGray conversion only*
    - *Line-art images already fine*
    - Any warnings about pages left untouched byte-for-byte because of unsupported 1-bit formats, about unsupported greyscale formats and about overprinting images excluded from *Convert to DeviceGray*, plus the expandable **Image details** panel (table with the first 400 images: Page, Image, Pixels, Resolution, Becomes, Action).

**Unattended work:** for PDFs that arrive continuously, JBJ can watch one or more folders on its own (*Hot Folders*): you copy the PDF into `IN` and find the result in `OUT`, `WARNING` or `ERROR`. This is explained in [chapter 8](#8-hot-folders).

### Workflow in 5 steps

1. **Open the PDF**: click **Open PDF**, use `⌘O` / `Ctrl+O`, reopen one of the latest files from **File › Open Recent**, or drag and drop the PDF file straight onto the work area of the window.
2. **Wait for the automatic analysis**: JBJ examines all pages and fills in the *What JBJ will do* card. No file is written or modified in this phase. If you change the printer or options that affect the scan (e.g. *Remove images outside trim*, *Grayscale that is line art*, *Blue-noise screen*, *K ink*, *Convert to DeviceGray*, *Resize images*), JBJ automatically reruns the analysis on the open document.
3. **Check the destination**: check the path shown under *Save to*. Press **Change…** (or `⇧⌘S` / `Ctrl+Shift+S`) if you want to save to another folder or under another name.
4. **Press Start** (`⌘R` / `Ctrl+R`): JBJ processes the images in parallel, updates the pages, runs the *Conformance check* if enabled before saving, and saves the final PDF. If the folder already contains a file with the same name (for example a `Processed_…pdf` from an earlier job), JBJ shows a window with three choices: **Replace**, **Keep Both** (the new file gets a number, for example `Processed_book (2).pdf`) or **Cancel** (also with `Esc`, to stop before starting). If you chose the name with **Change…**, you already confirmed it in the save window.
   - **Settings are locked during processing**: the sidebar appears dimmed and the **Settings** window shows *Processing in progress: settings can be changed when it ends.* The job uses the options that were set when you pressed **Start**, and the final summary matches them.
5. **Check the result**: when the job is complete, JBJ shows how many images were resampled, removed, lightened, recoloured or converted to `DeviceGray`, any overprinting images left in their original colour space, the size of the output file and the time taken; with *Conformance check* on, the summary also shows **“N pages verified”** *(“1 page verified” for a single page)*, otherwise **“images of N pages checked”** (the presence check, see below). If some pages were left untouched (unsupported format or unreadable content) or contain an image that the presence check could not verify, the title of the progress bar becomes **“Completed, with pages to check”** and the list of those pages appears first, in orange: the PDF has been saved, but those pages must be checked by eye (untouched pages stayed at their original resolution). If a page contains a 1-bit image in an unsupported format (for example `JBIG2`), JBJ leaves **the whole page untouched byte-for-byte** and reports it (*Page X contains an unsupported 1-bit format: the whole page will stay untouched byte-for-byte*) both after the analysis and in the final summary; the rest of the document is processed normally. If the **content of a page cannot be read** (unusual syntax, unknown filter even in an inline image, broken compressed stream), JBJ also leaves that page **untouched byte-for-byte** and reports it (*The content of page X cannot be read…*); the rest of the book is processed. If, on the other hand, an image to be processed (or its transparency mask) turns out to be damaged or truncated, or if a page fails the *Conformance check* or the presence check, JBJ stops processing at once before saving, giving the page number (and, for conformance, the type of error), without writing any PDF. Click the magnifier icon to show the processed PDF in the file manager.

### Stopping, fail-fast and protection of the original

- **Stop (`⌘.` / `Ctrl+.`)**: halts the job before the output file is written, even if pressed an instant after *Start* and even during the analysis of a very complex page. When you stop, no partial PDF is saved.
- **Fail-fast rule**: in prepress a faulty PDF must never reach the press with pages silently skipped. If even a single image is corrupt or truncated (even if already at the printer's resolution), JBJ immediately stops the analysis or processing, giving the number of the affected page, and **writes no output PDF**. A page whose **content** cannot be read (unusual syntax, unknown filter, also in an inline image, or broken compressed stream) does not stop the book, however: JBJ leaves it **untouched byte-for-byte**, together with everything its resources can draw (including forms, patterns and images shared with other pages; the other pages use a processed copy of them), and lists it both in *What JBJ will do* and in the final summary. That page comes out identical to the original: if it was already faulty, it stays faulty, and must be checked separately. The final checks verify that it stays identical and that no other page becomes unreadable. In the same way, with **Conformance check** on, if even a single modified page fails the pre-save checks, JBJ stops before saving, giving the page and the type of error, without writing any output file. The technical details are recorded in the log (`jbj.log`).
- **Atomic writing and protection of the original**: JBJ always refuses to overwrite the source PDF. When saving, it first writes to a temporary file next to the output, with `.jbjtmp` added to the full name (for example `Processed_Book.pdf.jbjtmp`), makes sure it has really been written to disk and only then renames it to the final name: even a power cut does not leave an empty or half-written PDF. The temporary file is deleted in every case of error or stop; if JBJ is closed or crashes right during saving, it deletes it at the next launch.
- **Final check of the written file (always on)**: before giving the final name, JBJ rereads the file it has just written from disk and compares every image with the original one, regardless of *Conformance check*: same position and size on the page, images resampled exactly to the printer's dpi, no missing images (except the strips outside the trim with *Remove images outside trim*), same black polarity, mask colours unchanged (black changes only as *K ink* and *Convert to DeviceGray* ask, overprint stays as it was, spot colours never change). If something does not match, JBJ deletes the temporary file and stops, giving the page, without saving anything. The check is quick: it rereads the PDF structure, not the pixels.
- **Image presence check (always on when *Conformance check* is off)**: before saving, JBJ renders at 72 dpi every page that contains a resampled image, in the original and in the new PDF, and checks that every resampled image is really there: **in its place, readable and visible**. It stops, without saving, if an image is missing, has ended up under something opaque, is blank or all black, is inverted, is a different image or has moved, or if part of it has disappeared or is covered. It also detects a white mask (for example a balloon on a black background) that disappears, fine line art that loses an area, and an image overlapping another that disappears. If an image that was not visible at all in the original now prints something, JBJ cannot tell whether this is an error or whether the original simply cannot be rendered by the check: it saves the PDF and puts the page in the orange list **“resampled image not verifiable, check it by eye”**. It does not judge the quality of the resampling (that is the job of the *Conformance check*): the thresholds are far from what resampling, the *Blue-noise screen*, *K ink* and *Convert to DeviceGray* do. It costs a few tenths of a second per page (on the test books, from 0.1 s for a few resamplings up to about 11 s on 218 pages all resampled) and, while it runs, it uses extra memory like the conformance check (about 1 GB on a 218-page book). Limit: an image that at 72 dpi cannot be told apart from what lies beneath it (for example a light uniform screen on a grey background of the same tone) cannot be judged; if it is missing altogether, the final check of the written file stops it anyway.
- **Verified compression**: every 1-bit image compressed in CCITT G4 is immediately decompressed with an independent decoder and compared pixel by pixel with the original; if it does not match, JBJ saves it in Flate (lossless) and notes this in the log.
- **Disk space**: before starting, JBJ checks that the destination folder has at least the space taken up by the original PDF (plus a 10 % margin), and with *Debug* on also the space for the diagnostic files, before resampling any image; before saving it checks again the exact space that will be needed. If it is not there, it stops at once with a message saying how much space is needed and how much is free (in **MB** or **GB**), without writing anything.

---
## 2. Summary table of all settings

### In the sidebar

The everyday options, always visible on the left of the main window.

| Setting | Where to find it | Default | Values / Range | Main effect |
| :--- | :--- | :--- | :--- | :--- |
| **Printer** | Sidebar / Menu / Settings › Printers | `generale 1200 dpi` (`1200 × 1200 dpi`) | 50 – 5000 dpi (X and Y) | Target resolution for resampling and for solid blacks |
| **Resize images** | Sidebar › Resampling | On | On / Off | Resamples the images whose resolution differs from the printer's |
| **Algorithm** | Sidebar and Settings › Resampling | `JBJ area coverage` | JBJ area coverage, Mitchell, Lanczos, Bicubic, B-Spline | Resampling method |
| **Dithering** | Sidebar and Settings › Resampling | `Blue noise` | Blue noise, Decorr3 | Return to 1 bit after resampling (with JBJ area coverage: only for rotated images) |
| **Adaptive downscale** | Sidebar › Resampling | On | On / Off | More anti-aliasing and lightening when reducing by more than 2× (does not apply to JBJ area coverage) |
| **Blue-noise screen** | Sidebar and Settings › Solid blacks | Off | On / Off | Pierces solid black areas with a screen (toner presses) |
| **Coverage** | Sidebar › Solid blacks (next to *Blue-noise screen*) and Settings › Solid blacks | `85 %` | `1 %` – `100 %` | Black simulated by the screen (85% ≈ 85K) |
| **K ink** | Sidebar and Settings › Solid blacks | Off | On / Off | Rewrites the value of solid black, without holes |
| **K value** | Sidebar › Solid blacks (next to *K ink*) and Settings › Solid blacks | `100 %` | `10 %` – `100 %` (step `5 %`) | Value of black when *K ink* is on (100K → 85K) |
| **Convert to DeviceGray** | Sidebar › Solid blacks | Off | On / Off | Makes the RIP recognise line-art images as black only |
| **Remove images outside trim** | Sidebar › Page and checks | Off | On / Off | Removes images placed outside the trim size (*TrimBox*) |
| **Grayscale that is line art** | Sidebar › Page and checks | Off | On / Off | Extracts the black line art (0–4) from 8-bit greys and resamples it to 1 bit |
| **Conformance check** | Sidebar › Page and checks and Settings › Advanced | Off | On / Off | Checks text/balloons and image registration before saving |

### Advanced options (Settings window only)

They do not appear in the sidebar: open them with **Settings** (`⌘,` / `Ctrl+,`). Usually they should be left alone.

| Setting | Where to find it | Default | Values / Range | Main effect |
| :--- | :--- | :--- | :--- | :--- |
| **Minimum anti-aliasing** | Settings › Resampling | `1.0` | `1.0` – `3.0` (step `0.05`) | Above `1.0`, widens the resampling filter over the whole image (does not apply to JBJ area coverage) |
| **Maximum anti-aliasing** | Settings › Resampling | `1.1` | `1.0` – `3.0` (≥ minimum) | Sets the extra blur in areas at risk of moiré (does not apply to JBJ area coverage) |
| **Black lift** | Settings › Resampling | `0` | `0` – `1` (step `0.01`) | Lightens the resampled image starting from the edges of the black (does not apply to JBJ area coverage) |
| **Edge pixels to keep** | Settings › Solid blacks | `3` pixels | `0` – `100` pixels | Solid margin left by the blue-noise screen around outlines and text |
| **Minimum solid-black area** | Settings › Solid blacks | `1200` pixels | `0` – `10,000,000` pixels | Minimum size of a solid area to be pierced by the screen |
| **Solid-black threshold** | Settings › Solid blacks | `20` | `0` – `255` | Threshold for treating a black pixel as solid (leave at `20`) |
| **JBIG2** | Settings › Advanced | Off | On / Off | Also processes losslessly compressed `JBIG2` images (otherwise their page stays intact) |

### App preferences

| Setting | Where to find it | Default | Values / Range | Main effect |
| :--- | :--- | :--- | :--- | :--- |
| **Appearance** | Settings › General | Automatic (read-only) | Follows the system | Light or dark theme synchronised with the operating system |
| **Language** | Settings › General | `Same as system` | System, Italiano, English | Language of the interface, the Settings window and the menus |
| **Processed PDF folder** | Settings › General | `Same folder as the original` | Same folder / Ask every time | Where the output file is saved by default |
| **File name** | Settings › General | `Processed_` | Text (+ original name) | Prefix added to the name of the processed PDF |
| **Debug** | Settings › Advanced | Off | On / Off | Keeps temporary TIFFs, risk maps and a detailed log |

---

## 3. Every setting in detail

### 3.1 Printer

- **Where to find it**:
  - Pop-up menu at the top of the left sidebar: each printer is shown with its resolution (for example *HP Indigo 7K/12K/15K/100K · 812.8 dpi*, or *Xerox Nuvera · 1200 × 600 dpi* when the horizontal and vertical DPI differ). The last item in the menu, **Manage Printers…**, opens the printer table.
  - Native **Printer** menu in the menu bar.
  - Full table in **Settings › Printers** (from the **Manage Printers…** item in the pop-up menu or from **Printer › Manage Printers…**).
- **Default active printer**: **generale 1200 dpi** (`1200 × 1200 dpi`): the most useful choice for most digital and offset presses on the market.

#### Default printers

| Name | Horizontal (dpi) | Vertical (dpi) | Notes |
| :--- | :---: | :---: | :--- |
| `generale 1200 dpi` *(default)* | 1200 | 1200 | Generic 1,200 dpi profile: suits most digital and offset presses |
| `HP T390/T420, Océ Varioprint` | 600 | 600 | Web / continuous-feed presses at 600 dpi |
| `HP Indigo 7K/12K/15K/100K` | 812.8 | 812.8 | Standard Indigo 7K–100K series |
| `HP Indigo 12K HD/15K HD` | 1625.6 | 1625.6 | Indigo HD series |
| `Xerox Nuvera` | 1200 | 600 | Asymmetric resolution |
| `Kyocera 15000C` | 600 | 1200 | Asymmetric resolution |
| `Neos 1200x900 Vertical` | 1200 | 900 | Asymmetric resolution |
| `Neos 900x1200 Horizontal` | 900 | 1200 | Asymmetric resolution |

#### How it works

JBJ calculates the effective resolution of every image placed in the PDF (taking into account the `cm` transformation matrix and any nested Form XObjects / transparency groups). If the horizontal or vertical resolution differs from that of the chosen printer by more than `0.01 dpi`, the image is resampled to the exact pixel dimensions required for the selected printer.

For printers with **asymmetric DPI** (horizontal ≠ vertical), JBJ resamples the X and Y axes independently and adapts the geometry of the solid-black blue-noise mask by stretching the tile along the higher-resolution axis. If the PDF page is rotated by `90°` or `270°` (the `/Rotate` attribute, also when inherited from the pages node), JBJ automatically swaps the printer's horizontal and vertical axes relative to the page's user space, so the final DPI match the real print orientation.

#### Managing printers in *Settings › Printers*

- **Tick (`✓`)**: marks the printer currently active for jobs.
- **Use this one**: select a row in the table and press *Use this one* to make it the active printer.
- **Add (`+`)**: inserts a new row (`New printer`, `1200 × 1200 dpi`) and immediately starts editing the name.
- **Remove (`−` or `Backspace`/`Delete`)**: deletes the selected printer. At least one printer must stay in the list.
- **Inline editing**: **double-click** a cell (Name, Horizontal or Vertical) or press `Enter` on the selected row. Use `Tab` / `Shift+Tab` to move between the cells of the same row, `Enter` to confirm or `Esc` to cancel.
- **Valid range**: from **50 to 5000 dpi** (rounded to 1 decimal place); the name cannot be empty.

---

### 3.2 Resampling

#### Resize images
- **Where to find it**: Sidebar › Resampling.
- **Default value**: **On**.
- **How it works**: enables resampling of 1-bit bitmap images (and of 8-bit grayscale images when *Grayscale that is line art* is on) whose resolution differs from that of the chosen printer.
  - JBJ detects the rotation and any reflection (mirroring) applied in the page: the rotation is performed bicubically directly on the pixels, and the image is then repositioned centred and aligned with the axes, keeping any mirroring.
  - An image rotated by any angle (for example 7°) becomes a larger straight image that contains the rotated one: JBJ clips it exactly to the outline of the original image. The extra corners therefore cover nothing underneath (screens, text, coloured backgrounds, other panels), and the edges of the image stay solid right up to the outline.
  - The resolution is measured on the real dimensions of the page, also in large-format PDFs that use an enlarged unit of measure (`/UserUnit`).
  - The resulting file is compressed automatically, choosing the more compact format between **CCITT Group 4** and **Flate** (lossless compression: the pixels stay identical). Group 4 is written row by row with the shortest possible encoding, usually more compact than that of layout programs.
  - Replaced or removed images are deleted from the saved file, so the processed PDF does not grow for no reason. An original image stays only if something still draws it, for example the appearance of an annotation (stamp, form field) that uses the page's resources.
- **When to turn it off**: turn it off if you do not want to resample the pixels but only want to remove images outside trim, change the black or convert to `DeviceGray`.

#### Algorithm
- **Where to find it**: Sidebar › Resampling and Settings › Resampling.
- **Default value**: **JBJ area coverage** *(recommended)*.
- **Available values**: `JBJ area coverage`, `Mitchell`, `Lanczos`, `Bicubic`, `B-Spline`.

##### JBJ area coverage (recommended)

**JBJ area coverage** is JBJ's algorithm for resampling line-art bitmaps: it works by **area coverage** from 1 bit to 1 bit.

*A tribute to its origins.* This kind of algorithm goes back to **Creo Copydot Toolkit 4**, a prepress program by Creo, a Canadian company from Burnaby, in the Vancouver area, acquired by Eastman Kodak on 15 June 2005. The program worked on high-resolution scans of the **screened films** used to make plates. It could realign separations and recombine cyan, magenta, yellow and black (CMYK) into a composite image. To fit a scan to the resolution of the proofing or printing device, it also had 1-bit to 1-bit resampling, which then, purely by chance, became the feature that made it the most widely used program in Japan for resampling bitmaps, thanks to its effectiveness and resistance to moiré.

JBJ uses the same kind of algorithm, written from scratch, to fit line-art bitmaps to the resolution of the press.

- **The most effective and the fastest** of JBJ's algorithms: on a 192-page PDF it takes about half the time of the others.
- **How it works**: it works directly from 1 bit to 1 bit, with no intermediate grayscale image and no final dithering. For each output pixel it adds up the share of black of the original pixels that cover it, calculated on the exact ratio between the image resolution and the printer resolution, then decides white or black with a fixed-noise error diffusion that pushes the remainder to the left, below or to the right. Solid and empty areas stay clean.
- **Options that do not concern it**: *Adaptive downscale*, *Minimum anti-aliasing*, *Maximum anti-aliasing* and *Black lift* apply only to the other four algorithms; with JBJ area coverage they appear disabled.
- **Images rotated in the page**: first they are rotated on isotropic pixels at the original resolution and brought back to 1 bit with the chosen **Dithering**, then resampled by JBJ area coverage exactly to the printer's horizontal and vertical DPI (also with asymmetric resolutions, for example 1200×600 or 600×1200 dpi).
- **Right edge of the image**: with most scale ratios (for example from 1,177 to 1,200 dpi) the area-coverage filter reaches the right margin of the image a few pixels early and would leave a thin white strip, up to 3–4 printer pixels wide (about 0.07 mm at 1,200 dpi). JBJ fills those columns by repeating the last resampled column, so the ink reaches the edge, also in bleed images.
- **Extreme scale ratios**: if the ratio between the source resolution and the printer resolution falls outside the numeric range of the JBJ area coverage filter, JBJ automatically resamples that image with **Mitchell** and reports it in the log (`jbj.log`) and in the final summary.

##### Mitchell, Lanczos, Bicubic, B-Spline

These four algorithms resample the bitmap using a filter whose width is set by *Minimum anti-aliasing*. JBJ works on the 16-bit intermediate result, applies any selective blur and finally returns to 1 bit with **Dithering**:
  - **Mitchell** *(Mitchell-Netravali, B = 1/3, C = 1/3, support ±2)*: a good balance between sharpness of ink lines and moiré control on screens.
  - **Lanczos** *(Lanczos-3, support ±3)*: the sharpest, suited to very fine line work and thin hatching, but more prone to light halos (*ringing*) on sharp contrasts and to moiré on regular screens.
  - **Bicubic** *(Catmull-Rom, B = 0, C = 0.5, support ±2)*: crisper than Mitchell, with fewer halos than Lanczos; suited to pages with bold line work and few dense screens.
  - **B-Spline** *(cubic B-Spline, B = 1, C = 0, support ±2)*: the softest, with no halos; useful with very dense screens or screens that are hard to stabilise against moiré.

#### Dithering
- **Where to find it**: Sidebar › Resampling and Settings › Resampling.
- **Default value**: **Blue noise**.
- **Available values**: `Blue noise`, `Decorr3`.
- **With JBJ area coverage**: there is no final dithering; the method chosen here is used only for rotated images, after rotation and before resampling.
- **How it works** (with the other four algorithms): it turns the 16-bit buffer (after resampling, any rotation and post-processing) back into a pure 1-bit image:
  - **Blue noise** *(default)*: applies a periodic 64×64 threshold matrix generated with the *void-and-cluster* algorithm (deterministic seed). It produces an even stochastic grain, free of directional banding, and is very fast thanks to parallel computation. Near-white highlights (≥ 0.985) are left as pure paper with no stray dots.
  - **Decorr3**: serpentine error diffusion with decorrelated weights perturbed randomly (in a deterministic way), per-block and per-row bias, local threshold jitter in ambiguous areas, blue-noise modulation on edges and highlight protection (≥ 0.97). In addition, when `Decorr3` is selected, the post-processing phase turns on a **spatial micro-warp (*anti-moiré warp*)** only in the areas identified as at high risk of regular patterns. It is slower than *Blue noise* because it is sequential; try it if a particular screen still shows residual interference with *Blue noise*.

#### Adaptive downscale
- **Where to find it**: Sidebar › Resampling.
- **Default value**: **On**.
- **How it works**: when an image is reduced markedly, that is by more than a factor of **2×** (`max(orig_width / target_width, orig_height / target_height) > 2.0`), JBJ automatically applies a progressive increase (quadratic curve up to **4×**) to the resampling parameters:
  - it raises both *Minimum anti-aliasing* and *Maximum anti-aliasing* by up to **`+0.30`**;
  - it adds up to **`+0.12`** to *Black lift*: with strong reductions the screen tends to close up and the page looks darker;
  - with *Decorr3* dithering, it reduces the size of the bias blocks from `8` to `4` pixels when the strength of the adaptation exceeds `0.3`.
- **When it does not act**: for enlargements and for slight reductions up to 2× it does not change the parameters you set. It is best left on.
- **With JBJ area coverage**: it does not apply.

#### Advanced resampling options

The three options below are only in **Settings › Resampling**, not in the sidebar. **They do not apply to JBJ area coverage**: with that algorithm they appear dimmed.

##### Minimum anti-aliasing
- **Default value**: **`1.0`**.
- **Valid range**: **`1.0` – `3.0`** (step `0.05`).
- **What it does**: sets the width of the filter during resampling with Mitchell, Lanczos, Bicubic or B-Spline.
  - **`1.0`** uses the base width of the filter, which already takes the reduction ratio into account. *Adaptive downscale*, if on, can widen it further with strong reductions.
  - **Above `1.0`** the filter averages over a wider area and softens the whole page. To act on the critical areas, leave the minimum at `1.0` and adjust *Maximum anti-aliasing*.
- JBJ raises to `1.0` any lower values saved by earlier versions. Below `1.0` the filter narrowed, accentuating some edges even on 1-bit bitmaps and reducing moiré protection when reducing.

##### Maximum anti-aliasing
- **Default value**: **`1.1`**.
- **Valid range**: **`1.0` – `3.0`** (step `0.05`, always at least equal to *Minimum anti-aliasing*).
- **What it does**: after resampling and any rotation, JBJ applies an extra blur before dithering. The difference between maximum and minimum sets the blur radius. The risk map decides how much of it to apply in each area. With a difference of `0.01` or less, the selective blur is off.

##### Moiré risk maps

JBJ examines the intermediate image in overlapping blocks of **32 × 32 pixels**, with a new block every **16 pixels**. It estimates the black coverage, counts the transitions between light and dark in both directions and measures how often horizontal runs of light or dark pixels of the same length repeat. A dense, regular screen with coverage between 25% and 75% can score high. Uniform solid areas and isolated outlines tend to score low.

JBJ blends the scores between neighbouring blocks to avoid visible seams. Where the risk is higher, it mixes a larger share of the blurred image with the resampled one. With **Debug** on, `*.blur_risk.tif` shows this estimate in greyscale. Darker areas mean higher risk and white means no risk. With **Decorr3**, the file `*.pattern_risk.tif` shows the separate estimate used to dose small local shifts of the screen. The maps help you understand where JBJ can act. A print proof remains the way to check the actual moiré.

##### Black lift
- **Default value**: **`0`** (no lightening).
- **Valid range**: **`0` – `1`** (step `0.01`).
- **What it does**: **lightens** the resampled image. With a value above `0` the page prints lighter. The lightening starts from the **edges** of the black areas (the dark pixels next to lighter pixels, especially in the dense screens found by the analysis); the centre of a solid area is not touched.
- **When it is needed**:
  - with **inkjet** presses that on certain papers spread the drop too much and tend to fill in screens, printing darker than intended;
  - with faulty source images, for example **scans that are too dark**.
- **When it is not needed**: with offset, toner presses and HP Indigo it usually makes no sense, unless the problem is in the source image.
- **With strong reductions**: when the resolution is reduced a lot, the screen tends to close up and the page looks darker; *Adaptive downscale* already adds automatic lightening (up to `0.12`). *Black lift* is added to that value: it is the option to adjust if you want to lighten further.
- **Practical values**, if needed: **`0.05` – `0.15`**.

---
### 3.3 Solid blacks and colour space

There are two **separate** functions for black, each with its own switch and its own percentage. They can be used on their own or **together**. On top of these there is the conversion to DeviceGray.

| Function | Switch and value | What it does to black | When you need it |
| :--- | :--- | :--- | :--- |
| **Blue-noise screen** | *Blue-noise screen* + *Coverage* (85 %) | It **pierces** it with a screen: the 100K black prints as a simulated 85K | **Toner** digital presses that lay down too much toner on 100 black |
| **K ink** | *K ink* + *K value* (100 %) | It leaves it **solid** but **changes its value** (for example 100K → 85K) | Rarely: it has proved of little use |
| **Convert to DeviceGray** | *Convert to DeviceGray* | It does not change it: it declares it as **black only** | Presses whose RIP treats CMYK as four-colour process even when C, M and Y are 0 |

**Used together**, the two functions add up: the black is pierced by the screen *and* the ink that remains has the chosen K value.

#### Only for black printed as black
*Blue-noise screen*, *K ink* and *Convert to DeviceGray* act **only on black printed as black**. Every other bitmap and every other mask stays exactly as it is, even with all three options on: it is only resampled.

**Black printed as black** is:
- grey `0` (`0 g`, also in a calibrated grey `CalGray` or with a 1-channel ICC profile);
- RGB `0 0 0`;
- CMYK `0 0 0 100` (K only at 100 %, with no cyan, magenta or yellow);
- the separation called `Black` at 100 %;
- in an `Indexed` palette, the entry that equals exactly one of these blacks.

It is **not** black printed as black, and so it is never touched:
- a process colour (for example `0 1 1 0 k`, red);
- a **spot colour** (Pantone plate, `Separation` with a name other than `Black`) or a multichannel space (`DeviceN`);
- an `Indexed` palette without a pure black entry (for example white and blue);
- a **rich black** (for example `60 40 40 100`): it is printed with four inks;
- a **tint of black** (for example K 80 % or K 95 %) and a greyscale bitmap whose ink is a grey (for example `/Decode [0.45 1]`);
- **white** (`0 0 0 0 k`);
- a mask inside an uncoloured tiling pattern (*uncolored pattern*): its colour is decided by whoever paints the pattern, and JBJ does not take it as black.

Masks (*stencil*, `ImageMask`) have no colour of their own: they print in the fill colour active at the point where the page draws them. JBJ looks at that colour for **each single draw**: if the same mask, or the same reused object (Form XObject), is drawn once in black and once in Pantone, only the black draw changes. In manga it often happens, for example on the first page, that a figure is made of **two masks overlapping in the same place**: one painted in **white** that cuts out the shape over a solid black background, and on top one painted in **black** with the line work.

| Process | Black printed as black | Any other colour (white, process colour, Pantone, palette, rich black, tint of black) |
| :--- | :--- | :--- |
| Resampling to the printer resolution | Yes | **Yes**: the screens of white or coloured masks are also brought to the press DPI, so they do not cause moiré |
| *Remove images outside trim* | Yes | Yes |
| *Blue-noise screen* | Yes | **No**: in a white mask the holes would let the black underneath show through, in a coloured one they would print dots of another colour |
| *K ink* | Yes | **No** |
| *Convert to DeviceGray* | Yes | **No**: the colour would be lost |

The final check of the written file also verifies this rule: if the colour of a mask that was not solid black turned out to have changed, JBJ does not save the PDF.

**How the conversion to DeviceGray happens** depends on the type of image:
- **Masks**: the colour the mask is drawn with changes. For example `0 0 0 1 k` (CMYK, 100 K) becomes `0 g` (DeviceGray), or `0.15 g` with *K ink* at 85 % (the DeviceGray scale is inverted: 1 − 0.85).
- **1-bit bitmaps with their own colour space** (for example a black/white `Indexed` palette, also built on top of the `Black` separation): the colour space of the image changes to `DeviceGray`. Which of the two pixel values prints black, and the K value if any, is written in the `/Decode`. Bitmaps with transparent white stay transparent.
- In both cases the conversion is **skipped in overprint** (see *Convert to DeviceGray*).

#### Blue-noise screen
- **Where it is**: Sidebar › Solid blacks, and Settings › Solid blacks in the *Blue-noise screen (toner presses)* group.
- **Default value**: **Off**.
- **What it is for**: **toner** digital presses cannot modulate the amount of colour they lay down on the sheet, as inkjets do with drop size, and they do not have the double transfer of HP Indigo, whose liquid inks penetrate the paper. On 100 black there is often too much toner: solid areas become glossy, crack or flake. The screen removes part of the toner by piercing the black with micro-holes that cannot be seen with the naked eye.
- **When not to use it**: with inkjet and HP Indigo it is usually not needed.
- **How it works**: on 1-bit line-art images in **black printed as black** (including stencil masks drawn in solid black; see *Only for black printed as black*) JBJ opens white micro-holes distributed with a *void-and-cluster* blue-noise tile (128-pixel base, adapted to asymmetric DPI) inside the large solid black areas only. Outlines, text, thin lines and screen dots stay solid.
  - Masks and bitmaps of any other colour are never pierced. For example the white that cuts out a figure over a solid black background stays compact, otherwise the black underneath would show through the holes; the same applies to a mask in a tint of black (for example K 80 %), in a process colour or in Pantone.
  - An `Indexed` palette is pierced only if it is black on paper white: with black on a coloured background (for example black on yellow) the holes would print yellow dots. Its black can still take the *K value*.
  - It acts after resampling and also on images already at the printer resolution (in the plan they appear as *Change the black*).
  - When the switch is off, *Coverage* and the other values in the group appear dimmed.

#### Coverage
- **Where it is**: Sidebar › Solid blacks and Settings › Solid blacks.
- **Default value**: **`85 %`**: solid black prints as a simulated 85K black (85 % toner, 15 % micro-holes).
- **Valid range**: **`1 %` – `100 %`**. With **`100 %`** no hole is made.
- **Typical values** for toner presses: **`80 %` – `90 %`**.

#### Edge pixels to keep
- **Where it is**: Settings › Solid blacks.
- **Default value**: **`3` pixels**.
- **Valid range**: **`0` – `100` pixels** (whole number). It acts when *Blue-noise screen* is on and *Coverage* is below 100 %.
- **How it works**: before inserting the micro-holes, JBJ erodes the edges of each solid black area by this number of pixels (8-connected Chebyshev distance). In this way the outer outlines of panels, balloons, letters and strokes keep 100 % solid black with no jagged or lightened edges.
- **Note on DPI**: the value is expressed in **pixels at the printer resolution**. At 1,625.6 dpi, 3 pixels correspond to about 0.047 mm; at 600 dpi they correspond to about 0.127 mm.

#### Minimum solid-black area
- **Where it is**: Settings › Solid blacks.
- **Default value**: **`1200` pixels**.
- **Valid range**: **`0` – `10 000 000` pixels** (whole number, step `100` in the controls). It acts when *Blue-noise screen* is on and *Coverage* is below 100 %.
- **How it works**: only continuous black regions (4-connected) with at least this number of pixels are pierced. Text, thin lines, screen dots and small details below the threshold stay completely intact.
- **Note on DPI**: this value too is in **pixels at the printer resolution**. For example, at 1,200 dpi a 1×1 mm square contains about 2,230 pixels; at 600 dpi it contains about 558.

#### Solid-black threshold
- **Where it is**: Settings › Solid blacks.
- **Default value**: **`20`**.
- **Valid range**: **`0` – `255`** (whole number).
- **How it works**: a parameter kept from the original Java version (where it gave the maximum 0–255 greyscale value for a pixel to count as solid). In JBJ's 1-bit pipeline black is `0` and white is `255`: any value between **`0` and `254`** selects all the black pixels in the same way, while **`255`** would also include the white paper. **Always leave the default value `20`** (and do not set `255`).

#### K ink
- **Where it is**: Sidebar › Solid blacks (*K ink*, with *K value* on the same row), and Settings › Solid blacks in the *K ink* group.
- **Default value**: switch **Off**, *K value* **`100 %`** (solid black, 100K).
- **Valid range** of *K value*: **`10 %` – `100 %`** (the arrows go in steps of `5 %`, but you can type any whole value, for example `99 %`). Only **`100 %`** leaves the black as it is: even `99 %` is applied. When the switch is off the value appears dimmed.
- **What it does**: the black **is not pierced**, it stays solid, but the ink changes: in four-colour process a 100K black becomes, for example, 85K. In practice it has proved of little use; for problems with how the RIP interprets black, *Convert to DeviceGray* is the better choice.
- **With DeviceGray**: in `DeviceGray` the scale is inverted, solid black is `0` and white `1`. If *Convert to DeviceGray* is also on, JBJ does the conversion by itself: 100K becomes grey `0`, 85K becomes grey `0.15` (that is `1 − 0.85`).
- **How it works** (at PDF object level, without touching the pixels):
  - **Stencil masks (`ImageMask`)**: if the fill is black printed as black, the single mask is drawn with black at the chosen value (`q <colour> /Mask Do Q`), without altering the rest of the page or the coloured masks. The colour also counts when the mask sits in a reused object (Form XObject) that the page draws with a spot colour: at that point the mask stays in its colour, while the other black draws of the same object take the K value. White, process colours, spot colours, `DeviceN`, rich black and tints of black never change (see *Only for black printed as black*).
  - **Indexed images (`Indexed`)**: only the palette entries that are pure black take the chosen value (provided *Convert to DeviceGray* is not on); the other entries, colours included, stay as they were. Colour spaces declared by name in the resources (`/Resources /ColorSpace`) are recognised, and so are indexed palettes built on top of the `Black` separation (`/Separation /Black`), while spot colours always stay intact.
  - **"Threshold" `Black` separation**: some layout programs export bitmaps in the `Black` separation with a threshold alternate colour (below 50 % no ink, above it 100 %). In every workflow that uses the alternate (colour proofs, previews, RIPs that convert) a K value below 50 % would make the drawing **disappear** and one above would leave it **solid**. For this reason JBJ checks the separation before changing its tint: if it does not print tints as tints, that black stays as it is (resampled, possibly pierced by the screen or converted to DeviceGray) and the log records it (*K value not applied*). This applies both to masks and to palettes.
  - **Images converted to `DeviceGray`**: the value, already inverted, goes into the `/Decode` array, even when the same image has been pierced by the screen.

#### Convert to DeviceGray
- **Where it is**: Sidebar › Solid blacks (hovering the pointer over the row shows the explanation *The RIP treats it as black only (K)*).
- **Default value**: **Off**.
- **What it is for**: some RIPs treat CMYK images as four-colour process even when C, M and Y are 0. A further conversion or a new resampling in the RIP can create moiré. Declaring the image as `DeviceGray` helps the RIP treat it as black only. The result also depends on the press settings and on matching the print resolution.
- **How it works**: it sets the **`DeviceGray`** colour space on line-art images in **black printed as black** (saved for example as `ICCBased`, `CalGray` or black/white `Indexed`, also when referenced by name in `/Resources`), on the fills of stencil masks drawn in solid black and on 1-component greyscale residues. On any other colour it has **no effect** (see *Only for black printed as black*).
  - **Overprint protection (`/OP` / `/op`)**: if the image or mask is drawn with **fill overprint on** (`/op true`, or `/OP true` when `/op` is omitted in the `ExtGState` graphics state), *Convert to DeviceGray* **does not act even if the option is selected**: converting to `DeviceGray` would in fact knock out the C/M/Y plates underneath instead of overprinting them. In these cases the colour space stays intact, while resampling, *Blue-noise screen* and *K ink* (in the original colour space) go on being applied normally; JBJ reports the number of skipped items both in *What JBJ will do* and in the final summary.
  - **Indexed images (`Indexed`)**: they become `DeviceGray` only if their two colours are black and paper white. A palette with black on a coloured background (for example black on yellow) stays as it is, because in `DeviceGray` the background colour would become white paper. The final check of the written file also verifies this.
  - So it leaves intact process colours, spot colours (`Separation`), multichannel spaces (`DeviceN`), indexed images without pure black, rich black, tints of black and masks drawn with a colour other than solid black (also when the colour comes from the page that draws the object they are in).
  - **Calibrated greys (`CalGray`, 1-channel `ICCBased`)**: in 8-bit images and residues JBJ does not just change the colour label. First it applies to the pixels the tone curve of the source space (the `Gamma` of `CalGray`, the `kTRC` curve of the ICC profile, for example *Dot Gain 20%*), then it rewrites them in `DeviceGray`, so the greys stay as light or dark as before. If the curve is already close to that of `DeviceGray` (gamma 2.2), the pixels stay the original ones. If the ICC profile is not a valid grey profile or its curve cannot be read, *Convert to DeviceGray* **does not act** on that image: JBJ reports it in *What JBJ will do* and in the log (`jbj.log`). 1-bit images use only the white and black of the curve and are converted normally.
  - If an image is already at the printer resolution, JBJ changes only the image dictionary or the fill, without rewriting the pixels. If the same image XObject is also reused elsewhere without changes (for example on another colour page or in the appearance of an annotation), JBJ writes a single modified copy, shared by all the pages that need it, and leaves the other uses unchanged.

---

### 3.4 Page

#### Remove images outside trim
- **Where it is**: Sidebar › Page and checks.
- **UI subtitle**: *Outside the trim box (TrimBox)*.
- **Default value**: **Off**: images outside the trim box stay in the PDF until you turn the option on. Anyone who had already turned it on or off in earlier versions keeps their choice.
- **How it works**: it compares the bounding rectangle of each image with the page **TrimBox** (if missing, it uses the `CropBox`, otherwise the `MediaBox`, intersected with the `MediaBox`).
  - If the image falls **entirely** outside the trim (with a tolerance of `1.5 pt`, that is about `0.53 mm`), JBJ removes the drawing instruction (`Do`) from the page or form stream and cleans up the XObject resources no longer used.
  - An image that falls even only partly inside the trim box stays, however much of it is outside: the part inside may print (for example a large scan placed in a small frame, of which only the piece inside the trim is visible).
  - This rule takes precedence over all other actions (an image outside the trim is removed without being resampled).
  - Greyscale images (> 1 bit) are checked only if *Grayscale that is line art* is also on.

#### Grayscale that is line art
- **Where it is**: Sidebar › Page and checks.
- **UI subtitle**: *Check and resample as bitmap*.
- **Default value**: **Off**.
- **How it works**: among **8-bit, 1-component** greyscale images (`DeviceGray`, `CalGray`, 1-channel `ICCBased`, not JPEG/JPX compressed) it automatically finds those that contain line art or comics (with near-black pixels from `0` to `4`), automatically excluding continuous-tone photographs without altering them.
  - **Cautious detection**: an image is not treated as line art if a dark gradient goes all the way down to black, for example an airbrushed shadow or the dark part of a photo placed in the page. At that point the separation at `4`/`5` would draw a sharp step where the gradient becomes a 1-bit mask. JBJ looks for continuous outlines at least 48 pixels long where the black borders on a band of very dark greys (`5`–`24`) at least two pixels deep. The edges of line work, sharp or soft, and screens do not count. The image then stays intact, like photographs.
  - The near-black pixels (`0..4` out of `255`) are separated, resampled to 1 bit at the printer resolution (or kept at the current resolution if only the blacks need adjusting) and drawn as a stencil mask (`ImageMask`). *Blue-noise screen* and *K ink* are also applied normally to this mask; when overprint is on (`/op` / `/OP`), JBJ avoids `DeviceGray` and paints the mask as CMYK black only (`0 0 0 K k`), preserving the plates underneath.
  - **Calibrated greys in overprint**: if a grey image in `CalGray` or `ICCBased` is drawn in overprint, JBJ **does not separate it** and leaves it as it was. The line work would go into CMYK black, while the residue would stay in a calibrated space that the RIP converts on its own: the same image would be printed with two different treatments. JBJ reports it in *What JBJ will do* and in the log (`jbj.log`).
  - The remaining grey levels (from `5` to `255`, with the extracted pixels replaced by white `255`) stay as an 8-bit background image placed exactly under the mask (keeping the original orientation and matrix, also on rotated images).
  - Any greys compressed with JPEG (`DCTDecode`), JPX (`JPXDecode`), other than 8 bit or with multi-component colour spaces are reported as unsupported and left intact.

---
### 3.5 General settings

Open **Settings** (`⌘,` / `Ctrl+,`) and select the **General** pane:

- **Appearance** *(information only)*: JBJ automatically follows the light or dark theme set in the operating system (on macOS: *System Settings › Appearance*) and changes appearance live, with no internal options.
- **Language** (`language`):
  - **Same as system** *(default)*: uses English if the operating system language starts with `en`, otherwise Italian.
  - **Italiano** / **English**: immediately forces the chosen language in the windows, in the menu bar and in this guide, which exists in Italian and English.
  - The language preference is kept even when you restore the defaults.
- **Processed PDF folder** (`outputFolder`):
  - **Same folder as the original** *(default)*: saves automatically next to the open PDF.
  - **Ask every time**: shows the *Save As* dialog when you press **Start** (unless you have already chosen a path manually with *Change…*).
- **File name** (`outputPrefix`):
  - **Default value**: `Processed_` *(produces `<prefix><original name>.pdf`)*.
  - Characters that are not valid in file names (`/ \ : * ? " < > |`) are removed automatically; an empty prefix, or one made only of spaces, is not allowed (it goes back to `Processed_`) so that the original cannot be overwritten.
- **About**: shows the installed version of JBJ and the copyright, with the **Licence Agreement…** link to read the agreement again (see [Licence agreement](#licence-agreement)). It cannot be changed.
- **Last folder opened**: JBJ automatically remembers the last folder used in the file open dialog (`lastpath`) and keeps it even after a restore.
- **Recent files**: JBJ keeps the last 10 PDFs opened in the **File › Open Recent** menu, automatically showing the folder if two files have the same name; the **Clear Menu** item empties the list, which is in any case kept after restoring the defaults.

---

### 3.6 Advanced settings

Open **Settings** (`⌘,` / `Ctrl+,`) and select the **Advanced** pane:

- **Conformance check — Verify pages and images before saving** (`conformanceCheck`):
  - **Default value**: **Off**.
  - It is the same switch as the one in the *Conformance* section of the sidebar (the two controls stay in sync). For the full description of the two checks run before saving, see [Conformance](#37-conformance).
- **JBIG2 — Process losslessly compressed JBIG2 images** (`jbig2`):
  - **Default value**: **Off**. Pages that contain a `JBIG2` image are left **byte-for-byte untouched** and reported, as for the other unsupported formats.
  - **When it is on**: JBJ decodes **losslessly compressed** `JBIG2` images (coded pixel by pixel, in “generic regions”), resamples them and treats them like the other line-art images, then writes them back as `CCITT G4` or `Flate`, never as `JBIG2`. The processed file may be **larger** than the original.
  - **`JBIG2` images with symbol or halftone coding always stay untouched**, even with the option on, and are reported as *JBIG2 with symbol coding* or *JBIG2 with halftone coding, probably lossy* (and *JBIG2 with refinement*). These are the codings `JBIG2` uses to compress *with loss*: the encoder groups shapes that are “similar enough” (letters, but also the dots of a screentone) and redraws them all the same. The substituted dots lose the exact position their shape carried, and a screentone can come out with banding or a different tone already in the source image. No resampling can remove them, so matching the printer's resolution would be pointless.
  - JBJ also leaves the page untouched when the `JBIG2` image is not 1-bit with a single channel, has other filters besides `JBIG2Decode`, declares inside itself a size different from the PDF's, is striped with an unknown height or is truncated. If instead the data of an image to be processed turns out to be damaged, JBJ stops without saving, as for any damaged image: switch the option off to leave those pages untouched.
  - With **Conformance check** on, the original page is rendered by a different `JBIG2` decoder from the one used for processing: in rare cases the check may report a difference that comes from the decoder and not from JBJ.
- **Debug — Keep the work folder and the detailed log** (`debug`):
  - **Default value**: **Off**.
  - **When it is off**: JBJ works entirely in memory without creating temporary folders on disk, and writes to the log file only the short lines for the start and end of the job.
  - **When it is on**:
    - writes to the `jbj.log` log the details of every single image processed (size before/after, DPI, rotation, number of holes added, colour changes, times);
    - creates next to the output PDF a `<output_name>_jbj_debug/` folder containing the TIFF check files and any risk maps (any `.tif`/`.tiff` files left in the same folder by a previous run are removed at start):
      - `Page_<n>_<name>_input.tiff` (image extracted before resampling);
      - `Page_<n>_<name>.tiff` (final 1-bit result);
      - `Page_<n>_<name>_G.tiff` (8-bit grey remainder for images separated with *Grayscale that is line art*);
      - `Page_<n>_<name>.blur_risk.tif` (map of the areas at risk of moiré used by *Maximum anti-aliasing*; not created with JBJ area coverage);
      - `Page_<n>_<name>.pattern_risk.tif` (moiré risk map, generated when *Decorr3* dithering is on);
      - `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` and `Page_<n>_conformita_diff.tif` (renderings of the original page and of the processed page, and map of the differences, saved when **Conformance check** and **Debug** are both on and page `<n>` fails one of the checks on overlays, geometry or image).
- **Log — Show in Finder** *(Show in folder on Windows and Linux)*: opens the `jbj.log` file in the application's log folder in the system file manager (creating it if it does not exist yet), with the system's local time and time zone. When the file grows beyond about 2 MB, JBJ automatically archives it as `jbj.1.log`.
- **Defaults — Restore…**: after confirmation, puts all processing options and the printer list back to their initial values. **Language**, **last folder opened** and **recent files** are kept.

---

### 3.7 Conformance

#### Conformance check
- **Where it is**: Sidebar › Page and checks (explanation when you hover the pointer: *Check text, balloons and image registration*) and Settings › Advanced (*Verify pages and images before saving*). The two switches are in sync.
- **Default value**: **Off**.
- **Effect on times when it is off**: when the switch is off, the check phase is not run; in its place the lighter **image presence check** runs (see *Stopping, fail-fast and protection of the original*), which adds a few tenths of a second per page with resampled images. With the check on, the presence check is not needed: the conformance check checks the same things and many more.
- **How it works**: when it is on, before saving (between *Rewriting pages* and *Saving*) JBJ runs **independent checks** on every modified page, including those where only the colour of the black changed (*K ink*, *Convert to DeviceGray*) and those from which images outside the trim were removed, even when the removed image was in a form shared with other pages. Pages left untouched byte-for-byte (because they needed no changes or because they contain unsupported 1-bit formats) are already guaranteed identical to the original:
  1. **Check 1 — PDF and overlaid layers**: with the bitmaps removed from both pages, text, balloons, rules, clipping masks, fonts and colour images must be **identical down to the single pixel** to the original page. Then, with the bitmaps in place, a bitmap must never darken the white paper (for example inside a balloon or outside its clipping path) or cover text and rules; conversely, no area of solid black may become white paper (an image that disappeared, was cut or was covered). Suspicious points are examined again **at 1200 dpi without shading**, as the press would print them: an image edge moved by one or two machine dots is normal in resampling and does not block the job, while a real ink smear on the white paper (even a thin line) does. The holes of the *Blue-noise screen* are white by choice and do not count, within the amount set by *Coverage*.
  2. **Check 2 — Reinserted image**: first of all it checks that the position and size of the image match the original. Then it compares the **original page and the processed page reduced to about 72 dpi** (averaging the areas, so screen and resampling do not count), over the box of each image: the aim is not pixel identity, impossible after resampling, but to make sure that the image is **still legible and correctly integrated in the page**. It blocks the job if the image turns out inverted, mirrored, rotated, illegible, empty or all black, truncated, moved, hidden under a box, or if a coloured bitmap (mask with a fill colour) comes out black or in another colour. It also looks for **local missing pieces**: a contiguous area larger than about 2 mm² (a small square 1.4 mm wide) in which the ink of the processed page goes beyond what the black settings allow blocks the job, even on a light screen and even when the rest of the image matches perfectly. On real test books, correct resampling never produces areas like that. Known limit: on images drawn with very low opacity (for example a 15 % tint) the differences stay too faint to be seen. The ink changes expected from *Blue-noise screen*, *K ink*, *Convert to DeviceGray* and *Black lift* are tolerated. In the log (`jbj.log`) JBJ notes for each job the lowest match found and the most different area, with the percentage of difference.
  3. **Check 3 — Images removed outside the trim**: on pages from which *Remove images outside trim* removed something, the original page and the page without the removed images must be the same **inside the trim size** (with a 1.5 pt margin at the edge). JBJ removes only images that lie entirely outside the trim, so this check is a safety net: if a removed image still printed something inside the trim size, removing it would delete visible ink, and the job stops. To keep it, turn off *Remove images outside trim*.
- **Memory**: pages are checked **in blocks of 8**. For each block JBJ prepares only what those pages draw, compares them and frees the memory before the next block. The original PDF is not loaded a second time: JBJ reads from disk again only the data of the pages in the block. This way the memory used depends on the block and not on the length of the book.
- **Result and diagnostics**:
  - If all modified pages pass both checks, JBJ saves the PDF and reports **“N pages verified”** in the final summary *(“1 page verified” for a single page)*.
  - If even a single page fails the check, the **fail-fast** rule applies: JBJ stops before saving, showing the page and the type of error, without writing any PDF to disk. The technical details are recorded in `jbj.log`; if **Debug** is also on, `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` and `Page_<n>_conformita_diff.tif` are saved in the `<output_name>_jbj_debug/` folder.

### 3.8 Licence

JBJ processes PDFs only with a **valid licence**. The licence is issued to your company, identified by its **VAT number**, and is valid on **all the company's computers**, at all sites with the same VAT number. Other companies in the group are covered only if they are named in the order (in that case you see them listed in the licence). There are two ways to buy it:

- **annual licence**: it has an **expiry date** and there is no grace period: it is valid until the end of the last day shown, Italian time; it is renewed every year;
- **perpetual licence**: it **never expires** and includes **one year of updates** (or the period written in the licence). The JBJ versions released by the end of the updates work for good; versions released later do not process with that licence until you renew the updates. A version's release date is the date it was published, written inside JBJ: it does not change if the same version is reinstalled or built again.

The licence comes as a **`.jbjlic`** file (usually by email). JBJ checks it on the computer, **without connecting to the internet**, and writes nothing about the licence into the processed PDFs.

#### Installing the licence

You have three ways, all equivalent:

- **Settings › Licence › Install Licence…** and choose the `.jbjlic` file;
- **drag the `.jbjlic` file** onto the JBJ main window (the Licence pane opens with the result);
- **Settings › Licence › Paste Licence…**: paste the text of the file and press **Install**. This is useful when email blocks the attachment: ask to receive the text in the body of the message.

The pane also opens from the **JBJ › Licence…** menu. On a computer used by several people, the IT department can copy the `.jbjlic` file once for all users into `/Library/Application Support/JBJ` (macOS), `%ProgramData%\JBJ` (Windows) or `/etc/jbj` (Linux).

If the file is damaged, modified or not issued for JBJ, the pane says so in red and the licence installed before stays valid.

#### What the pane shows

- **Status**: *Valid until …*, *Valid until …: N days left* (in the last 30 days), *Expired on …*, *Valid from …* (a licence that starts later) or *No licence installed*. With a perpetual licence: *Perpetual licence: updates included until …* and, once the updates are over, *Perpetual licence: this version stays usable for good; updates ended on …*.
- **Licensee**, **VAT number**, **Other companies** covered, **Validity** (*from … to … inclusive*, or *from …, no end* for the perpetual licence) and **Licence code**, with the type: *annual licence*, *perpetual licence* or *trial licence*. Quote the code when you ask for support.
- **Computer code**: a code such as `4DC4-F2EA-71D7-F340` that identifies this computer without revealing anything about it. You only need it if support asks for it.

#### Renewal, trial licence and expiry

- **Renewal**: install the new file as soon as you receive it, even before expiry. JBJ keeps using the current licence and switches to the new one by itself from its first day of validity. There is no need to restart JBJ and no need to accept the agreement again.
- **Trial licence**: it is installed like the others, lasts a short time, and the main window reminds you until when it is valid.
- **Perpetual licence and new versions**: if you install a JBJ version released after the end of the updates, JBJ **opens but does not process**, and *This version of JBJ is not covered by the perpetual licence (updates until …)* appears at the top. You have two options: reinstall a version released by that date (it keeps working for good), or renew the updates and install the new licence file. Hot Folders behave as after expiry (see below).
- **Last 30 days**: at the top of the main window *The licence expires on … (in N days)* appears. Click the notice to open the Licence pane.
- **After expiry** (or without a licence) JBJ **opens but does not process**:
  - you can still open and analyse PDFs, change the settings and read the guide, but **Start** stays disabled and *Licence expired on …* appears at the top;
  - a PDF already being processed is completed;
  - **Hot Folders** suspend processing: PDFs stay in `IN` (they do not end up in `ERROR`), *Processing suspended: licence expired* appears in the Hot Folder view and in the status icon menu, and in every `IN` folder JBJ writes the file **`JBJ - LICENZA NON ATTIVA.txt`**, so that whoever drops PDFs from another computer sees it too. As soon as you install a valid licence the file disappears and the queue restarts by itself.
- **Computer date**: JBJ uses the computer's date and remembers the latest one it has seen, so moving the clock back does not extend the licence. If the computer's date is far behind, the pane points it out: correct it in the system settings.

---

## 4. Menu bar and keyboard shortcuts

The guide opens from the **Help › JBJ Help** menu or from the question-mark button in the toolbar. In the **Settings** window, the **?** button at the bottom right opens it at the chapter of the visible pane.

| Command | macOS | Windows / Linux | Action |
| :--- | :---: | :---: | :--- |
| **About JBJ** (**JBJ** menu) | — | — | Shows the name, version and copyright of JBJ |
| **Licence…** (**JBJ** menu) | — | — | Opens Settings › Licence: status, licensee, expiry and installation of the licence (see [Licence](#38-licence)) |
| **Settings…** | `⌘,` | `Ctrl+,` | Opens the Settings window or brings it to the front |
| **Open PDF…** | `⌘O` | `Ctrl+O` | Chooses a PDF to analyse |
| **Open Recent** | — | — | Reopens one of the last 10 PDFs opened (with *Clear Menu* to empty it) |
| **Save As…** | `⇧⌘S` | `Ctrl+Shift+S` | Chooses the path and name of the output PDF for the open file |
| **Start** | `⌘R` | `Ctrl+R` | Starts processing the analysed PDF |
| **Stop** | `⌘.` | `Ctrl+.` | Stops the current job before saving |
| **JBJ Help** | `⌘?` | `F1` | Opens this guide (also from the **Help** menu) |
| **Licence Agreement…** (**Help** menu) | — | — | Shows the licence agreement and the date on which it was accepted |
| **Search the guide** | `⌘F` | `Ctrl+F` | In the guide window, puts the cursor in the search field |
| **Close Settings** | `Esc` or `⌘W` | `Esc` or `Ctrl+W` | Closes the Settings window (when not in a cell being edited) |
| **Printer menu** | — | — | Quickly selects the active printer or opens *Manage Printers…* |
| **Hot Folder…** (**File** menu) | — | — | Opens the Hot Folder view of the main window (see [chapter 8](#8-hot-folders)) |
| **Show JBJ** (**Window** menu) | — | — | Brings back to the front the main window that is hidden or minimised while the Hot Folders are working (the same item is in the status icon menu, see [Closing the window and quitting JBJ](#86-closing-the-window-and-quitting-jbj)) |
| **Quit JBJ** (**JBJ** menu) | `⌘Q` | `Ctrl+Q` | Really closes JBJ. Closing only the window, with a Hot Folder on, leaves JBJ working; a PDF being processed goes back to `IN` |

The menu items that depend on the state (*Open Recent*, *Save As…*, *Start*, *Stop* and the printer change) are enabled and disabled automatically according to the open document and the state of processing.

In the **Printers** table (*Settings › Printers*):
- `↑` / `↓`: moves the selection between rows.
- `Enter`: starts editing the name on the selected row (or confirms the cell being edited).
- `Tab` / `Shift+Tab`: moves to the next/previous cell in the same row.
- `Esc`: cancels editing of the current cell.
- `Backspace` / `Delete`: removes the selected printer (if there is more than one).

---
## 5. Supported formats, known limits and configuration files

- **Line-art images in a spot colour (`Separation`, single-colorant `DeviceN`)**: the value 1 is the full tint and 0 is the paper, as the PDF standard requires; JBJ resamples them following this rule, so the edges and corners of rotated images stay paper and do not fill with ink.
- **Supported compressions for line-art (1-bit) images**: `FlateDecode` (ZIP), `LZWDecode`, uncompressed data, `CCITTFaxDecode` Group 4 (`K < 0`) and Group 3 1-D (`K = 0`), and lossless `JBIG2Decode` with the **JBIG2** option on (see [Advanced settings](#36-advanced-settings)). Group 3 is read with or without end-of-line codes (PDFs usually do not have them) and also with byte-aligned rows (`EncodedByteAlign`).
- **Unsupported compressions and formats**:
  - **Unsupported 1-bit formats or transformations with *shear* — page left byte-for-byte untouched**: `JBIG2Decode` (with the **JBIG2** option off, with symbol or halftone coding, or not processable), `JPXDecode`, `DCTDecode` on 1-bit images, CCITT streams with `K > 0`, Group 4 with `EncodedByteAlign true` or chained with other filters, 1-bit images with transparency masks (`/SMask`) or with explicit masks (`/Mask`) that differ from the image (see below), images with 1 bit per component in multi-channel colour spaces (`DeviceRGB`, `DeviceCMYK`, `DeviceN`…, that is, more bits per pixel: 1-bit images with an `Indexed` palette are still supported), as well as images transformed with **non-orthogonal skew/distortion (*shear*)**. When a page has at least one of these conditions on a 1-bit image, JBJ plays it safe and leaves **the whole page byte-for-byte untouched** (contents, resources, shared Forms and XObjects included, automatically cloning shared objects modified by other pages) and gives an explicit warning with the page number both in *What JBJ will do* and in the final summary.
  - **Bitmaps with transparent white — supported**: many layout programs export line-art bitmaps as a 1-bit image plus an explicit mask (`/Mask`) with the same pixels: black is opaque, white lets whatever is underneath show through. When the mask matches the image's ink pixel for pixel, JBJ processes the image like the others (resampling, *Blue-noise screen*, *K ink*, *Convert to DeviceGray*) and rebuilds the mask from the new pixels, so white stays transparent (in the screen holes too). A mask whose size or shape differs from the image is still unsupported and the page is left untouched.
  - **Inline images (`BI … EI`)**: any bitmaps embedded as inline images in the page stream are always preserved byte for byte; JBJ reports them in *What JBJ will do* and in the final summary so the operator knows they were not resampled.
  - **Tiling patterns (*TilingPattern*)**: JBJ also explores *TilingPattern* patterns (`PatternType 1`, both coloured and uncoloured *stencil* ones), resamples any line-art bitmaps in them (and greyscale line art, in coloured patterns) and automatically clones their stream when the pattern is shared with untouched pages or contexts; in uncoloured patterns (`PaintType 2`), to comply with the PDF standard, it inserts no colour operators but applies the resampling and any *Blue-noise screen* holes.
  - **Type 3 fonts, soft masks (`/SMask`) and annotations (`/AP`)**: any bitmap or greyscale images called by Type 3 font glyphs, `/SMask` soft masks or annotation appearances stay byte-for-byte untouched and are counted both in *What JBJ will do* and in the final summary.
  - **Digitally signed PDFs**: if the source PDF contains a digital signature or timestamp, JBJ warns in *What JBJ will do*, in the final summary and in `jbj.log` that the processed copy will not keep the signature valid (while the signed original stays untouched).
  - **Non-1-bit formats with *Grayscale that is line art* on**: colour or multi-channel/spot-colour images (`DeviceRGB`, `DeviceCMYK`, `Separation`, etc.) and continuous-tone photographs are ignored, while single-channel greyscale images compressed as JPEG (`DCTDecode`) or `JPXDecode`, with a depth other than 8 bits (e.g. 4 bits) or with *shear* are left byte-for-byte untouched and reported in the summary.
  - **Pages with a huge number of nested forms**: if a page calls more than 100,000 forms (Form XObjects) or patterns, which only happens with badly built files, it is left byte-for-byte untouched like unreadable pages, instead of blocking the analysis.
  - **Damaged or unreadable data**: corrupt/truncated page streams, Forms or images are never skipped silently — they stop the process at once, naming the page with the error, and no PDF is saved.
  - **Images too large for memory**: before processing an image, JBJ works out how much memory it will need, from the size declared in the PDF and the size it will have at the printer's resolution. If this exceeds half of the computer's RAM (for example a tiny image stretched over a huge area, or a badly built file), the job stops with a message naming the page, instead of JBJ closing abruptly. The same applies to an image or page content that, once decompressed, would exceed 1 GB. Images processed in parallel stay within the same limit together.
- **Size of the output PDF**: resampled images and rewritten page contents are compressed losslessly (CCITT Group 4 or Flate for 1-bit images, Flate for page contents). Replaced or removed images and old page contents are no longer saved in the file, unless another page still uses them. If the original PDF uses *object streams* (the object compression introduced with PDF 1.5), the processed file uses them too. Unmodified images and contents stay as they are. Nothing else is added to the PDF: the difference in size depends only on the pixels of the images. The processed file can be larger even when the images are slightly reduced: when a screen is resampled, the edges of the dots become less regular and compress less well (for example about +9 % on a comic book reduced from 1206 to 1200 dpi with JBJ area coverage). It grows more when the printer's resolution greatly increases the number of pixels.
- **Shared and nested Form XObjects**: if a Form XObject is drawn several times with compatible transformations, JBJ processes its pixels only once (reporting the count of shared instances in the log); if instead the different instances require incompatible resolutions or rotations, or removal outside the trim on one page and keeping it on another, JBJ automatically creates cloned variants for the affected uses only, leaving the other uses and the annotations untouched. It supports nesting up to 24 levels, protecting itself from circular references.
- **Encrypted PDFs**: JBJ does not process encrypted PDFs, not even those that open without a password (for example those with only an owner password, which restricts printing or editing). The file is refused as soon as it is opened and is never modified.
- **Settings file (`settings.json`)**: saved in JSON format in the operating system's app configuration folder using an atomic write. It also reads `settings.json` files from the old Java version, ignoring discontinued keys and automatically bringing any out-of-range values back within safe limits. Each setting is read on its own: if just one has an invalid value, only that one goes back to its default and the others (printers, K value…) stay as you had them. If the file cannot be read at all, JBJ starts again from the defaults. In both cases a red notice appears under the toolbar at startup (click to close it) and the original file is copied alongside as `settings-damaged-<number>.json` before being overwritten; the path of the copy appears when you hover the pointer over the notice.

---

## 6. Error messages and troubleshooting

| Message in the app | Likely cause | What to do |
| :--- | :--- | :--- |
| **This PDF is encrypted: JBJ does not process encrypted PDFs, even when they open without a password.** | The PDF has encryption turned on, even if only to restrict printing or editing. | Remove the protection/password from the PDF before opening it in JBJ. |
| **This PDF cannot be read: it may be damaged or not a PDF.** | Corrupt, truncated or invalid file. | Check that the file opens correctly in a PDF reader, or export it again. |
| **This PDF has no pages.** | Empty or invalid page structure. | Check the source document before prepress. |
| **The destination is the original file: choose another name with “Change…”.** | The chosen path is the same as the input PDF. | Press **Change…** and choose a different name or another folder. |
| **Error: page N cannot be read or contains an error. Processing blocked.** / **Error on page N: unreadable or corrupt content. No PDF was saved (see the log).** | Content stream of the page or of a Form XObject syntactically invalid, truncated, with a corrupt compressed stream or a missing resource. | Open the log (`jbj.log`) from **Settings › Advanced** and regenerate the page from the layout software. |
| **Page N has an image too large for this computer’s memory. No PDF saved (details in the log).** | The image, once resampled to the printer's DPI, would need more than half of the computer's RAM, or its decompressed data would exceed 1 GB. Usually it is a small image stretched over a huge area or a badly built PDF. | Check the image on the page indicated (size and scale in the layout) and export the PDF again; in `jbj.log` you will find the size in pixels and the estimated memory. |
| **Error on page N: an image is damaged or unreadable. No PDF was saved (see the log).** / **JBJ could not process an image…** | Image stream corrupt, truncated or with inconsistent CCITT parameters on the page indicated. | Check or re-export the image on the page indicated; the technical details are in `jbj.log` (**Settings › Advanced**). |
| **JBJ could not update a page. See the log for details.** | Structural or pre-save self-check error while rewriting a page or a Form. | Look at `jbj.log` in **Settings › Advanced** and regenerate the page from the layout software. |
| **Conformance check failed on page N: overlaid text, balloons or graphics were altered or shifted. No PDF was saved.** | Conformance Check 1 found differences in text, covering white balloons, rules, clipping masks, fonts or colour images, or bitmap ink on the white paper confirmed at 1200 dpi, on page N. | Look at `jbj.log` from **Settings › Advanced** or turn on **Debug** and run the job again to inspect `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` and `Page_<n>_conformita_diff.tif` in `<output_name>_jbj_debug/`. |
| **Conformance check failed on page N: the resampled image does not match the original placement or orientation. No PDF was saved.** | Conformance Check 2 found that the image put back on page N is shifted, inverted, mirrored, rotated, unreadable, empty, truncated, covered by a box or has lost its colour. | Look at `jbj.log` from **Settings › Advanced** or turn on **Debug** and run the job again to inspect `Page_<n>_conformita_*.tif` (`orig`, `out`, `diff`) in `<output_name>_jbj_debug/`. |
| **Final check failed on page N: the written PDF does not match the original (an image is moved, missing or has changed colour). No PDF was saved (details in the log).** | The final check of the written file (always on) found on page N an image that is moved, gone, at a resolution other than the printer's, inverted or with a colour changed without any setting asking for it. This is an internal JBJ error, not a fault in the source PDF. | Open `jbj.log` from **Settings › Advanced** (the *structural audit FAILED* line describes the image) and report the case, keeping the original PDF. |
| **Final check failed on page N: a resampled image is missing, covered or damaged in the new PDF. No PDF was saved (details in the log).** | The presence check (always on when *Conformance check* is off) found on page N a resampled image that is absent, hidden under an opaque object, empty, inverted, different from the original or with a part gone. This is an internal JBJ error, not a fault in the source PDF. | Open `jbj.log` from **Settings › Advanced** (the *presence check FAILED* line describes the image); with **Debug** on you will find `Page_<n>_presenza_orig.tif`, `_out.tif` and `_diff.tif` in `<output_name>_jbj_debug/`. Report the case, keeping the original PDF. |
| **The final check of the images could not run. No PDF was saved (details in the log).** | Internal error during the presence check (rereading the original or drawing the pages). | Look at `jbj.log` and check the integrity of the source PDF; report the case, keeping the original PDF. |
| **Final check failed: the written PDF cannot be read back correctly. No PDF was saved (details in the log).** | The file just written cannot be read back (invalid PDF structure or page content). | Look at `jbj.log` and report the case, keeping the original PDF. |
| **Conformance check failed on page N: an image to be removed as outside the trim box also prints inside it. No PDF was saved.** | Check 3 found that an image removed because it is outside the trim also prints something inside the trim (within the 1.5 pt tolerance), on page N. | Turn off **Remove images outside trim** and run the job again, or correct the layout. With **Debug** on, `Page_<n>_conformita_*.tif` show the page with and without the image. |
| **Could not run the conformance check. No PDF was saved (see the log).** | Internal serialisation or rasterisation error during the conformance check before saving. | Open the log (`jbj.log`) from **Settings › Advanced** to see the details of the error and check the integrity of the source PDF. |
| **Not enough disk space: about N MB/GB needed, M MB/GB free.** | The volume of the destination folder has no room for the processed PDF. | Free some space or use **Change…** to save to another disk. |
| **Could not save the PDF. Check the free disk space and choose a folder you can write to.** | No write permission on the destination folder, or the disk filled up while saving. | Use **Change…** to save to another folder, or free some space. |
| **The saved settings could not be read / Some saved settings were not valid…** *(notice at startup)* | The `settings.json` file is damaged or contains invalid values (for example edited by hand). | Check printers and options in Settings; the copy of the original file is shown when you hover the pointer over the notice. |
| **A job is already running.** | Another job has not finished yet or is stopping. | Wait for it to finish or for the stop to be confirmed before starting again. |
| **Could not save settings / show the log.** | Missing permissions on the user's configuration or log folder. | Check the permissions of the application folder in the operating system. |
| **A Hot Folder is processing “file.pdf”. Start will be available when it finishes.** / **PDFs waiting in the Hot Folder queue: N. Start will be available when the queue is empty.** | JBJ processes one PDF at a time and, while the Hot Folders are working or have PDFs queued, the manual job waits. | Wait for the queue to empty, or press **Pause queue**: the Hot Folder finishes the PDF in progress, takes no more and **Start** becomes available again. See [One queue, one PDF at a time](#83-one-queue-one-pdf-at-a-time). |
| **Folder not found** / **Cannot write to the folder** / **The folder is the same as or inside another Hot Folder** *(in the Hot Folder view, written in orange under the name)* | The Hot Folder's main folder is no longer there (for example a disconnected network drive), JBJ cannot write to it, or it is the same as another Hot Folder or contains one (in this case JBJ turns off the extra Hot Folder). | Reconnect the drive, fix the permissions or choose another folder with **Change Folder…**. If it was turned off, turn it back on. See [Hot Folder options](#85-hot-folder-options). |

---

## 7. Final tips

If the **moiré persists after resampling** and you have checked that the horizontal and vertical DPI chosen in JBJ match the native resolution of the press, run a test on the same page, changing one setting at a time.

1. **Turn on “Convert to DeviceGray” in JBJ and regenerate the PDF.** The RIP might treat a CMYK image as four-colour process even when cyan, magenta and yellow are all zero.
2. **Check the press filters.** Turn off, if present, automatic image enhancement, edge sharpening and fine-line enhancement. They can alter the bitmap that has already been resampled.
3. **Try another RIP engine.** If the queue uses APPE (Adobe PDF Print Engine) and the RIP offers the choice, print the same page with CPSI (Configurable PostScript Interpreter) and compare the result. [Fiery documentation on the two engines](https://help.fiery.com/cws/FieryXF/7.2_cws_6.7/en-us/GUID-9E9AF1D3-05C6-4DA2-8E09-35084584642C.html)

---
## 8. Hot Folders

### 8.1 What Hot Folders are

A **Hot Folder** is a folder watched by JBJ so that it can work **unattended**. You copy a PDF into its `IN` folder. JBJ processes it with the options of that Hot Folder and puts the result in the right folder. You do not have to open the PDF and you do not have to press **Start**.

You can have **one or more Hot Folders**. Each one has its own options, independent of the manual job settings and of the other Hot Folders:

- printer;
- resampling (algorithm, dithering, anti-aliasing, black lift);
- solid blacks (*Blue-noise screen*, *K ink*, *K value*) and *Convert to DeviceGray*;
- *Remove images outside trim* and *Grayscale that is line art*;
- *Conformance check* and *Debug*;
- an optional **prefix** for the file name. If you leave it empty, the processed PDF has the same name as the original.

### 8.2 The IN, OUT, DONE, WARNING and ERROR folders

When you choose the main folder of a Hot Folder, JBJ creates five subfolders inside it and keeps them in order. Do not rename them and do not delete them.

| Folder | What you find there |
| :--- | :--- |
| `IN` | This is where you **copy the PDFs to process**. JBJ waits until the copy has finished: the file must stay the same (size and date) for about 1.5 seconds. Then it takes it for processing. |
| `OUT` | Only PDFs **ready to print, with no anomalies**. These are the processed PDFs. If there was nothing to change, it is a copy of the original, identical to the byte. |
| `DONE` | The **originals** already processed, archived. |
| `WARNING` | The processed PDF **plus a `.log` file** listing what you need to check. Nothing goes to `OUT`. The original goes to `DONE`. |
| `ERROR` | The **original** PDF **plus a `.log` file** with the reason, in plain words, and the technical details. Nothing goes to `OUT`. |

#### When a PDF ends up in WARNING

The PDF has been processed, but it needs looking at before you print it. The `.log` file next to it lists what to check:

- pages left untouched because they contain an unsupported 1-bit format (for example `JBIG2` with the **JBIG2** option off);
- pages whose content cannot be read, left untouched;
- images left as they were;
- inline images;
- bitmaps in Type 3 fonts or in masks, which JBJ cannot change;
- pages where the presence check could not verify a resampled image.

These are the same notices that appear in the orange list in a manual job (see [Workflow in 5 steps](#workflow-in-5-steps), step 5). The `.log` file opens in any text editor.

#### When a PDF ends up in ERROR

JBJ could not process the PDF: for example, it is encrypted, damaged or has an unreadable image. The original PDF stays in `ERROR`, untouched, together with a `.log` giving the cause. Fix the file or export it again, then copy it into `IN` again.

#### The hidden work folder

Inside `IN` there is a hidden folder, `IN/.jbj_processing`. JBJ keeps the PDF there while it processes it. **Do not touch it.** If JBJ closes suddenly or the power goes off, on restart it puts the PDF back in `IN` and starts again from the beginning. No half-finished file ever ends up in `OUT`.

#### Never overwrite

JBJ never overwrites a file that already exists. If a folder already contains `Libro.pdf`, the new one becomes `Libro (2).pdf`, then `Libro (3).pdf` and so on. In `WARNING` and in `ERROR` the PDF and its `.log` always have the same number: `Libro (2).pdf` goes with `Libro (2).log`.

With **Debug** on, the job's `_jbj_debug` folder is put next to the PDF in `DONE`, `WARNING` or `ERROR`, never in `OUT`.

### 8.3 One queue, one PDF at a time

JBJ processes **only one PDF at a time**, even with several Hot Folders. PDFs are queued **in the order they arrive** (first in, first processed) and there is a single queue for all Hot Folders. This way a job never uses more of the computer's memory than is planned for a single PDF.

**While the Hot Folders are working, manual jobs are blocked.** The Hot Folders are working when they are processing a PDF and also when there are PDFs in the queue, including those still being copied into `IN`. A manual job never jumps ahead of the queued PDFs: **Start** (also from the menu and with `⌘R` / `Ctrl+R`) becomes available again only when the queue is empty.

What happens in practice:

- **A Hot Folder is processing**: **Start** is greyed out and below it appears “A Hot Folder is processing “file.pdf”. Start will be available when it finishes.”.
- **There are PDFs in the queue** (for example between one PDF and the next): **Start** stays greyed out and “PDFs waiting in the Hot Folder queue: 3. Start will be available when the queue is empty.” appears.
- **You need a manual job straight away**: choose **Pause queue** (in the message, in the Hot Folder view or in the status icon menu). The Hot Folder finishes the PDF in progress and takes no more; as soon as it has finished, **Start** becomes available again. The queued PDFs stay in `IN`, in their order. With **Resume queue** the Hot Folders start again.
- **You have a manual job in progress**: the Hot Folders wait. The PDFs stay in `IN` and are taken when the job ends.

### 8.4 The Hot Folder window

In the toolbar there is a two-position switch: **Manual** and **Hot Folder**.

#### Manual view

Manual jobs work as described in chapter 1. At the bottom of the work area the **Hot Folder** card appears, if you have at least one. For each Hot Folder it shows:

- the switch to turn it on or off;
- the chosen printer;
- the **n queued**, **n WARNING** and **n ERROR** counters. Clicking a counter opens the corresponding folder.

If a Hot Folder is working, the card also shows the **progress bar** of the PDF in progress, with the file name, phase and time left. This way you can follow the work without switching to the Hot Folder view.

#### Hot Folder view

- **Sidebar**: at the top **Activity**, then the list of your Hot Folders. Below each name a second line gives the status: the printer when it is on, *Off* when it is switched off, or the problem in orange (for example *Folder not found*). A red or orange number shows the files in `ERROR` or in `WARNING`; a red dot means that Hot Folder is processing a PDF.
  - **`+`** creates a new Hot Folder with the options you have at that moment and immediately asks you for the main folder.
  - **`−`** removes the selected Hot Folder from the list. The folders and files on disk stay where they are.
- **Activity** (choose *Activity* in the sidebar): what all the Hot Folders are doing.
  - **Processing**: the PDF in progress with a progress bar and the list of phases.
  - **Queue**: the waiting PDFs, in the order in which they will be processed.
  - **Recent activity**: the last 50 results since you opened JBJ (**Accepted → OUT**, **Warning → WARNING**, **Error → ERROR**), each with **Show PDF** and, for warnings and errors, **Open log**. **Clear** empties the list; the files on disk do not change.
- **A Hot Folder** (choose one in the sidebar):
  - at the top the **name**, the **path** (click it to open the folder) and the **On** switch;
  - the **Folders** panel shows the path of the PDFs from left to right: `IN` (how many PDFs are waiting), **Processing** (this Hot Folder's PDF in progress, with the bar) and the **result**: `OUT` ready to print, `WARNING` to review, `ERROR` unprocessed, and below, separate, `DONE`, the archive of the processed originals. Each item shows how many files it contains: click it to open that folder. `WARNING` turns orange and `ERROR` red when they contain files. In a narrow window the path is laid out from top to bottom;
  - below, all the **options** of that Hot Folder, divided into groups as in Settings (see the next section).

In the toolbar of this view there are two buttons:

- **Pause queue** / **Resume queue**: stops or restarts the Hot Folders. The PDF already in progress is finished. With no Hot Folder on, the button is greyed out.
- **Stop**: immediately stops the PDF in progress, puts it back in `IN` and pauses the queue. To start again press **Resume queue**.

The **?** button in the toolbar, in this view, opens this chapter directly.

### 8.5 Hot Folder options

The options of the selected Hot Folder are in the main area, below the **Folders** panel, divided into groups: **General**, **Resampling**, **Solid blacks**, **Page**, **Conformance** and **Advanced**. They have the same meaning as those described in chapter 3. In the **General** group you also find:

- **Name**: how it appears in the list;
- **Folder** and **Change Folder…**: the main folder that contains `IN`, `OUT`, `DONE`, `WARNING` and `ERROR`;
- **File prefix** (optional): if you type one, JBJ adds it in front of the name of the PDFs in `OUT` and in `WARNING`. Empty means the same name as the original;
- **Printer**.

In the **Advanced** group you find **JBIG2** and **Debug**, as in Settings › Advanced.

The **On** switch, at the top next to the name, stays off until you choose a folder.

Rules to remember:

- **Changes apply from the next PDF.** The PDF already being processed carries on with the options it started with.
- **You can edit a Hot Folder even during a manual job.** The manual job settings, on the other hand, stay locked while it is running.
- **Restore** (the manual job options) **does not delete the Hot Folders**.
- If the Hot Folder's printer is removed from the printer list, the Hot Folder keeps the name and resolutions it had.

#### When a folder has a problem

If there is a problem, a message with the action to fix it appears in the **Folders** panel, and in the sidebar the problem is written in orange below the name:

- **No folder chosen**: choose the main folder with **Choose folder…** or **Change Folder…**.
- **Folder not found**: for example a disconnected network drive or a folder that has been moved. Reconnect the drive or choose another folder.
- **Cannot write to the folder**: JBJ does not have permission to create files there. Choose another folder or fix the permissions.
- **The folder is the same as, or inside, another Hot Folder**: two Hot Folders cannot use the same main folder, nor one inside the other. JBJ **switches off** the extra one. Choose a different folder and switch it back on.

When the problem is solved, JBJ resumes watching the folder on its own.

### 8.6 Closing the window and quitting JBJ

**Closing the window does not switch off the Hot Folders.** As long as at least one Hot Folder is on, JBJ shows a small **status icon** and keeps working even with the window closed:

- **macOS**: the JBJ icon appears **at the top, in the menu bar**, next to the clock. When you close the window JBJ leaves the Dock and stays only there. Click the icon to open its menu.
- **Windows**: the icon appears **at the bottom right, in the notification area** next to the clock (if you cannot see it, open the `^` arrow of the hidden icons). When you close the window only the icon remains. **Double-click** the icon to reopen the window; **right-click** it for the menu.
- **Linux**: the icon appears in the panel when the desktop environment shows status icons (for example KDE, Xfce, Cinnamon; on GNOME you need the *AppIndicator* extension). Since not all desktops show these icons, on Linux closing the window **minimises** JBJ to the taskbar, so it can always be reached.

Hovering the pointer over the icon shows you briefly what JBJ is doing. The **status icon menu** lets you follow and control the Hot Folders without opening the window:

- **Status** (at the top, in grey): the PDF being processed with its percentage, for example *Processing: Libro.pdf · 42%*, which updates even while the menu is open. When nothing is in progress, *No PDF being processed*, *Queue paused* or *Waiting for the manual job* appears. Below, if there are PDFs waiting, *Queued: 3 PDF*.
- **Warnings**: one line with `⚠︎` for each Hot Folder that is on and has a problem, for example *⚠︎ Indigo: Folder not found* (a disconnected network drive). Click it to open the Hot Folder view and fix it (see [Hot Folder options](#85-hot-folder-options)).
- **Pause queue** / **Resume queue**: like the button in the Hot Folder view. While paused, the PDF in progress is finished, but the others stay in `IN`.
- **Stop “file”**: immediately stops the PDF in progress, puts it back in `IN` and pauses the queue. Use **Resume queue** to start again. If nothing is in progress, the item is disabled.
- **Open folder**: a submenu for each Hot Folder that is on, with its `IN`, `OUT`, `WARNING`, `ERROR` and `DONE` folders and, in brackets, how many PDFs they contain. Choosing one opens it in the Finder (in File Explorer on Windows). If the main folder cannot be reached, its items are disabled.
- **Show JBJ** reopens the window (on macOS JBJ also comes back to the Dock); **Quit JBJ** closes the program.

If no Hot Folder is on, there is no icon and closing the window closes JBJ as usual.

To **really quit** JBJ:

- from the status icon menu: **Quit JBJ**;
- macOS: **JBJ › Quit JBJ** (`⌘Q`);
- Windows and Linux: **JBJ › Quit JBJ** (`Ctrl+Q`).

If JBJ is processing a PDF at that moment, it stops it, puts it back in `IN` and picks it up again the next time it opens. You are never left with a half-finished file in `OUT`.

From the **File › Hot Folder…** menu you go straight to the Hot Folder view; **Window › Show JBJ** brings the window back to the front.

### 8.7 Network drives

Hot Folders also work on network folders (SMB, NAS). JBJ checks the folders about once a second. To avoid problems:

- wait until a PDF has finished copying before doing anything else: JBJ only takes it when it stops changing;
- do not open the files in `IN` with other programs;
- if the RIP reads from `OUT`, leave `OUT` to the RIP **only**: do not put other files there by hand.

### 8.8 Practical tips

- Create **one Hot Folder for each printer or machine configuration** (for example one for 1200 dpi and one for 812.8 dpi), named after the machine.
- **Check `WARNING` and `ERROR` every day.** The PDFs in there have not gone to `OUT`: someone needs to look at them.
- If a PDF is in `ERROR`, read the `.log`: the first line explains the reason. After fixing it, copy the PDF into `IN` again.
- Try out the options of a new Hot Folder with a test PDF, then check the result in `OUT` before sending it to the machine.
- Empty `DONE` from time to time: it contains the originals and can take up a lot of space.
