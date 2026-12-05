//! Phase 1 of the job: walk every page (and the forms / transparency groups it draws),
//! find the images, measure them and decide what to do with each one.
//! Port of the Java `PrintImageLocations` + `ImageProperties` + the bucket split in
//! `ProcessPDF.doInBackground`. Nothing is written here.

use super::color::{self, Fill};
use super::colorspace::{self, ColorSpaceInfo};
use super::content::{self, Tok};
use super::geom::{Affine, Rect};
use crate::settings::Settings;
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Largest difference (dpi) between an image and the printer that needs no resample.
pub const RESOLUTION_EPS: f64 = 0.01;
const TRIMBOX_TOLERANCE_PT: f64 = 1.5;
/// Forms inside forms deeper than this are ignored (protects against loops).
const MAX_FORM_DEPTH: usize = 24;
/// Forms and patterns entered on one page (a form drawing a child 4 times, 12 levels deep,
/// would be 16 million walks): beyond it the page is left untouched as unreadable.
const MAX_FORM_VISITS: u32 = 100_000;

/// What the scan needs from the settings and the chosen printer.
#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub res_x: f64,
    pub res_y: f64,
    pub enable_resize: bool,
    pub remove_outside_trim: bool,
    /// Also take grayscale (bits > 1) images (Java GRAYTOBMP).
    pub grayscale: bool,
    /// Blue-noise holes in solid blacks (toner machines).
    pub lighten_solid_blacks: bool,
    /// "Inchiostro K": black of masks / indexed / DeviceGray rewritten below 100 %.
    pub rewrite_black: bool,
    pub device_gray: bool,
    /// Read JBIG2 images (setting "jbig2", off by default): otherwise their page is left intact.
    pub jbig2: bool,
}

impl ScanOptions {
    pub fn from_settings(s: &Settings) -> Self {
        let p = &s.printers[s.selected_printer.min(s.printers.len().saturating_sub(1))];
        Self {
            res_x: p.x,
            res_y: p.y,
            enable_resize: s.enable_resize,
            remove_outside_trim: s.enable_remove_strips,
            grayscale: s.grayscale,
            lighten_solid_blacks: s.lighten_solid_blacks && s.black_coverage < 1.0,
            rewrite_black: s.rewrites_black(),
            device_gray: s.device_gray,
            jbig2: s.jbig2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerType {
    Page,
    Form,
    TransparencyGroup,
    Pattern,
}

impl OwnerType {
    fn key_name(self) -> &'static str {
        match self {
            OwnerType::Page => "PAGE",
            OwnerType::Form => "FORM",
            OwnerType::TransparencyGroup => "TRANSPARENCY_GROUP",
            OwnerType::Pattern => "PATTERN",
        }
    }
}

/// One matrix of the chain outer owner → … → image (Java `ImageProperties.MatrixStep`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatrixStep {
    pub owner_type: OwnerType,
    pub owner_key: String,
    pub owner_name: String,
    pub m: [f64; 6],
}

/// The single bucket an image falls in (same priority as the Java tool).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Remove,
    Resize,
    /// Right resolution, only the black changes (holes and/or black level).
    LightenOnly,
    DeviceGrayOnly,
}

/// An image drawn on a page that needs at least one action.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedImage {
    pub page: u32,
    /// Unique on its page (Im1, Im1_1 … like the Java tool).
    pub object_name: String,
    pub name_in_owner: String,
    #[serde(skip)]
    pub xobject_id: Option<ObjectId>,
    /// The page this draw is on.
    #[serde(skip)]
    pub page_id: ObjectId,
    /// The form / transparency group whose stream draws the image (None: the page itself).
    #[serde(skip)]
    pub owner_id: Option<ObjectId>,
    pub owner_type: OwnerType,
    pub owner_key: String,
    pub owner_name: String,
    /// n-th `Do` of this name in this owner (0-based).
    pub occurrence: u32,
    pub nesting_level: usize,

    pub pixel_width: u32,
    pub pixel_height: u32,
    pub bits: u8,
    pub color_space: String,
    pub components: u8,
    pub is_stencil: bool,
    pub filters: Vec<String>,
    pub bitmap: bool,

    /// Full CTM at the `Do` (a b c d e f).
    pub matrix: [f64; 6],
    /// Placed size in points (PDFBox scaling factors, may be negative when mirrored).
    pub width_pt: f64,
    pub height_pt: f64,
    pub res_x: f64,
    pub res_y: f64,
    pub rotation: f64,
    pub reflection_x: bool,
    pub reflection_y: bool,
    /// Target size in pixels at the printer resolution.
    pub resize_w: u32,
    pub resize_h: u32,

    pub ink_is_black: bool,
    /// The blue-noise holes may go here: a stencil, or an image whose other colour is paper
    /// (not a black-on-yellow palette, whose holes would print yellow).
    #[serde(skip)]
    pub holes_ok: bool,
    pub cs_safe_for_dg: bool,
    pub needs_resize: bool,
    /// Black-ink bitmap whose black is changed (holes and/or black level).
    pub needs_black_change: bool,
    pub should_remove: bool,
    pub needs_device_gray: bool,
    pub action: Action,
    /// Effective printer DPI on this page's X/Y axes (swapped when `/Rotate` is 90 or 270).
    pub page_res_x: f64,
    pub page_res_y: f64,
    /// Why this image cannot be processed yet (e.g. JBIG2), if so.
    pub unsupported: Option<String>,
    /// True when the whole page stays untouched byte-for-byte (contains an unsupported 1-bit image).
    pub page_untouched: bool,
    /// True when `Converti in DeviceGray` was skipped to preserve active overprint.
    pub overprint_skipped_dg: bool,
    /// Non-stroking overprint active at this `Do` (used so grayscale separation keeps K in CMYK).
    #[serde(skip)]
    pub active_overprint: bool,
    /// True when this draw is inside a `TilingPattern` (`PatternType = 1`) stream.
    #[serde(skip)]
    pub in_pattern: bool,
    /// The image's stencil `/Mask` is its own ink (`extract::mask_follows_ink`): rebuilt from
    /// the new pixels when they change.
    #[serde(skip)]
    pub mask_follows_ink: bool,
    /// True when this draw is inside an uncolored `TilingPattern` (`PaintType = 2`), where
    /// color operators inside the pattern stream are forbidden by ISO 32000-1.
    #[serde(skip)]
    pub uncolored_pattern: bool,
    pub matrix_chain: Vec<MatrixStep>,
    /// ColorSpace resolved against the effective `/Resources` of this draw (including inherited).
    #[serde(skip)]
    pub resolved_cs: Option<ColorSpaceInfo>,
    /// Minimal `/Resources` containing the effective `/ColorSpace` dict for this draw, if any.
    #[serde(skip)]
    pub color_resources: Option<Dictionary>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub remove: u32,
    pub resize: u32,
    pub lighten_only: u32,
    pub device_gray_only: u32,
}

/// One walked invocation of an indirect Form XObject or TilingPattern (including invocations
/// whose images needed no action), used by `job` to detect shared conflicts and clone variants.
#[derive(Clone, Debug)]
pub struct FormInvocation {
    pub key: String,
    pub form_id: ObjectId,
    pub is_pattern: bool,
    pub page_id: ObjectId,
    pub parent_key: String,
    pub name_in_parent: String,
    pub occurrence_in_parent: u32,
    pub depth: usize,
    /// Effective parent `/Resources` when this Form has no `/Resources` of its own.
    pub inherited_resources: Option<Dictionary>,
    /// Non-stroking fill in force at the `Do` (inherited by the form's stream).
    pub entry_fill: Fill,
}

/// Every image `Do` met on a page, also those JBJ leaves alone, as written in the file: what
/// the structural audit compares between the original and the saved PDF (`pdf::audit`).
#[derive(Clone, Debug)]
pub struct DrawRecord {
    pub page: u32,
    /// Name of the XObject in its owner's resources.
    pub name: String,
    /// Full CTM at the `Do` (unit square → default user space of the page).
    pub ctm: [f64; 6],
    /// `/Width`, `/Height` (0 when missing or invalid).
    pub width: u32,
    pub height: u32,
    pub stencil: bool,
    pub bits: u8,
    /// Colour space as read from the file (None for stencils or when unreadable).
    pub cs: Option<ColorSpaceInfo>,
    /// `/Decode` when present.
    pub decode: Option<Vec<f64>>,
    /// Non-stroking fill in force at the `Do` (paints stencils) and overprint state.
    pub fill: Fill,
    pub in_pattern: bool,
    /// Hash of the stored samples (encoded bytes and filter): equal = the same pixels.
    pub samples: u64,
    /// Printer dpi on this page's axes and the trim box (for the removal rule).
    pub page_res: (f64, f64),
    pub trim: Option<Rect>,
    /// Explicit `/Mask`: size of a stencil-stream mask, or a colour-key array.
    pub mask: Option<(u32, u32)>,
    pub color_key: bool,
}

pub type VerifiedCandidate = (u32, String, ObjectId, bool, bool, Option<ColorSpaceInfo>, Option<Dictionary>);

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub pages: u32,
    /// Every image draw found (also those left alone).
    pub images_seen: u32,
    pub bitmaps_seen: u32,
    pub grayscale_seen: u32,
    /// Bitmaps already at the printer resolution with nothing else to do.
    pub already_ok: u32,
    /// Images that need an action.
    pub images: Vec<PlacedImage>,
    pub counts: Counts,
    pub unsupported: u32,
    /// Pages left byte-for-byte untouched because they contain an unsupported 1-bit format.
    pub untouched_pages: Vec<u32>,
    /// Unsupported 1-bit format names found on `untouched_pages`.
    pub untouched_formats: Vec<String>,
    /// Pages whose content (or a form / pattern it draws) cannot be read: a syntax anomaly or an
    /// unknown filter, also on an inline image. Left byte-for-byte untouched, with everything
    /// their resources reach, instead of stopping the whole book.
    pub unreadable_pages: Vec<u32>,
    /// What could not be read, one line per page of `unreadable_pages` (for the log).
    #[serde(skip)]
    pub unreadable_details: Vec<String>,
    /// Draws where `Converti in DeviceGray` was skipped because overprint (`/op` / `/OP`) is active.
    pub overprint_skipped_dg: u32,
    /// Gray line art in a calibrated space (CalGray / ICC) drawn in overprint, left untouched:
    /// the split would paint its line art in DeviceCMYK over a residue left in a CIE space.
    pub calibrated_gray_overprint: u32,
    /// Gray images where `Converti in DeviceGray` was skipped: the ICC profile's tone curve
    /// cannot be read, so the tones would change.
    pub icc_curve_skipped_dg: u32,
    /// 1-bit (or, with `grayscale`, 8-bit gray) inline images (`BI … EI`) left untouched.
    pub inline_images: u32,
    /// Bitmaps inside special contexts (Type 3 glyphs, `/SMask` soft-mask groups, `/AP` annotations) left untouched.
    pub special_bitmaps: u32,
    /// True when the PDF contains at least one digital signature or timestamp dictionary / signed signature field.
    pub has_signature: bool,
    #[serde(skip)]
    pub untouched_page_ids: HashSet<ObjectId>,
    /// Candidate supported image streams on non-Remove draws (verified before processing).
    #[serde(skip)]
    pub verified_candidates: Vec<VerifiedCandidate>,
    /// Indirect Image XObject ids that at least one draw left untouched (must not be mutated globally).
    #[serde(skip)]
    pub untouched_xobjects: HashSet<ObjectId>,
    /// All walked Form XObject invocations across the document, in encounter order.
    #[serde(skip)]
    pub form_invocations: Vec<FormInvocation>,
    /// Indirect Form XObject ids skipped due to recursion / max depth or shared with untouched pages.
    #[serde(skip)]
    pub untouched_forms: HashSet<ObjectId>,
    /// Every image draw in walk order, page by page (see [`DrawRecord`]).
    #[serde(skip)]
    pub draws: Vec<DrawRecord>,
}

#[derive(Debug)]
pub enum ScanError {
    Open(String),
    Encrypted,
    NoPages,
    Cancelled,
    UnreadablePage { page: u32, detail: String },
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Open(e) => write!(f, "open: {e}"),
            ScanError::Encrypted => write!(f, "encrypted"),
            ScanError::NoPages => write!(f, "no pages"),
            ScanError::Cancelled => write!(f, "cancelled"),
            ScanError::UnreadablePage { page, detail } if is_too_large(detail) => write!(f, "tooLarge: {page}: {detail}"),
            ScanError::UnreadablePage { page, detail } => write!(f, "unreadablePage: {page}: {detail}"),
        }
    }
}

/// The error is a size over JBJ's limits ([`crate::memory`]), not damaged data.
pub fn is_too_large(detail: &str) -> bool {
    detail.contains("image too large") || detail.contains(super::content::TOO_LARGE)
}

/// Loads a PDF from disk, refusing every encrypted file: JBJ does not process them. lopdf
/// decrypts a file whose user password is empty on its own and then drops `/Encrypt` from
/// the trailer (`is_encrypted()` is false): `was_encrypted()` still tells.
pub fn load(path: &std::path::Path) -> Result<Document, ScanError> {
    let doc = Document::load(path).map_err(|e| ScanError::Open(e.to_string()))?;
    if doc.is_encrypted() || doc.was_encrypted() {
        return Err(ScanError::Encrypted);
    }
    Ok(doc)
}

/// Scans every page. `progress(page, total)` is called after each page.
pub fn scan(doc: &Document, opts: &ScanOptions, progress: impl FnMut(u32, u32)) -> Result<ScanResult, ScanError> {
    scan_cancellable(doc, opts, &std::sync::atomic::AtomicBool::new(false), progress)
}

/// Like [`scan`], stopping early with [`ScanError::Cancelled`] when `cancel` is set, and
/// with [`ScanError::UnreadablePage`] if any page content stream, Form, or XObject is corrupt.
pub fn scan_cancellable(
    doc: &Document,
    opts: &ScanOptions,
    cancel: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(u32, u32),
) -> Result<ScanResult, ScanError> {
    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err(ScanError::NoPages);
    }
    let total = pages.len() as u32;
    let mut result = ScanResult { pages: total, ..Default::default() };

    for (&number, &page_id) in &pages {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }
        let mut w = PageWalker::new(doc, opts, number, page_id, &mut result);
        w.cancel = Some(cancel);
        if let Err(detail) = w.run() {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(ScanError::Cancelled);
            }
            return Err(ScanError::UnreadablePage { page: number, detail });
        }
        progress(number, total);
    }

    result.has_signature = has_digital_signature(doc);
    for img in &result.images {
        if !img.page_untouched && img.unsupported.is_none() {
            match img.action {
                Action::Remove => result.counts.remove += 1,
                Action::Resize => result.counts.resize += 1,
                Action::LightenOnly => result.counts.lighten_only += 1,
                Action::DeviceGrayOnly => result.counts.device_gray_only += 1,
            }
        }
        if img.unsupported.is_some() {
            result.unsupported += 1;
        }
    }
    Ok(result)
}

fn dict_is_signature(doc: &Document, d: &Dictionary) -> bool {
    let obj_type = d.get(b"Type").ok().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok());
    if matches!(obj_type, Some(b"Sig" | b"DocTimeStamp")) && (d.has(b"ByteRange") || d.has(b"Contents")) {
        return true;
    }
    if d.get(b"ByteRange")
        .ok()
        .map(|o| deref(doc, o))
        .and_then(|o| o.as_array().ok())
        .is_some_and(|a| a.len() >= 4)
        && d.has(b"Contents")
        && d.has(b"Filter")
    {
        return true;
    }
    if d.get(b"FT").ok().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok()) == Some(b"Sig") {
        if let Ok(v) = d.get(b"V") {
            if !matches!(deref(doc, v), Object::Null) {
                return true;
            }
        }
    }
    false
}

fn has_digital_signature(doc: &Document) -> bool {
    doc.objects.values().any(|o| match o {
        Object::Dictionary(d) => dict_is_signature(doc, d),
        Object::Stream(s) => dict_is_signature(doc, &s.dict),
        _ => false,
    })
}

// ── Page geometry ───────────────────────────────────────────────────────

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn rect_of(doc: &Document, o: &Object) -> Option<Rect> {
    let a = deref(doc, o).as_array().ok()?;
    if a.len() != 4 {
        return None;
    }
    let v: Vec<f64> = a.iter().filter_map(|x| num(deref(doc, x))).collect();
    (v.len() == 4).then(|| Rect::from_corners(v[0], v[1], v[2], v[3]))
}

/// A page attribute, looking up the page tree for inheritable ones (MediaBox, CropBox).
fn page_box(doc: &Document, page_id: ObjectId, key: &[u8], inherit: bool) -> Option<Rect> {
    let mut id = page_id;
    for _ in 0..64 {
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(o) = dict.get(key) {
            return rect_of(doc, o);
        }
        if !inherit {
            return None;
        }
        id = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// Inheritable page `/Rotate` (0, 90, 180, or 270). Errors if non-integer or not a multiple of 90.
pub fn page_rotation(doc: &Document, page_id: ObjectId) -> Result<u16, String> {
    let mut id = page_id;
    let mut seen = HashSet::new();
    for _ in 0..64 {
        if !seen.insert(id) {
            break;
        }
        let dict = doc.get_dictionary(id).map_err(|e| format!("page tree: {e}"))?;
        if let Ok(o) = dict.get(b"Rotate") {
            let deg = deref(doc, o)
                .as_i64()
                .map_err(|_| "invalid /Rotate value (not an integer)".to_string())?;
            if deg.rem_euclid(90) != 0 {
                return Err(format!("invalid /Rotate angle {deg} (must be a multiple of 90)"));
            }
            return Ok(deg.rem_euclid(360) as u16);
        }
        let Ok(parent) = dict.get(b"Parent").and_then(|o| o.as_reference()) else {
            break;
        };
        id = parent;
    }
    Ok(0)
}

/// The page's `/UserUnit` (not inherited), 1.0 when absent or invalid.
pub fn page_user_unit(doc: &Document, page_id: ObjectId) -> f64 {
    doc.get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"UserUnit").ok())
        .map(|o| doc.dereference(o).map(|(_, x)| x).unwrap_or(o))
        .and_then(|o| o.as_float().ok().map(f64::from).or_else(|| o.as_i64().ok().map(|v| v as f64)))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0)
}

/// PDFBox `getTrimBox`: TrimBox, else CropBox, else MediaBox — clipped to the MediaBox.
pub fn trim_box(doc: &Document, page_id: ObjectId) -> Option<Rect> {
    let media = page_box(doc, page_id, b"MediaBox", true);
    let crop = page_box(doc, page_id, b"CropBox", true);
    let trim = page_box(doc, page_id, b"TrimBox", false).or(crop).or(media)?;
    Some(match media {
        Some(m) => trim.intersect(&m),
        None => trim,
    })
}

fn outside_trim(trim: &Rect, b: &Rect) -> bool {
    b.max_x <= trim.min_x + TRIMBOX_TOLERANCE_PT
        || b.min_x >= trim.max_x - TRIMBOX_TOLERANCE_PT
        || b.max_y <= trim.min_y + TRIMBOX_TOLERANCE_PT
        || b.min_y >= trim.max_y - TRIMBOX_TOLERANCE_PT
}

/// An image that may be dropped as a strip outside the trim box: its whole placed rectangle is
/// outside (within the cutting tolerance). A partly inside image is always kept, whatever its
/// share outside: the part inside may print (a clip path can show just that part).
pub fn outside_trim_box(trim: Option<&Rect>, placed: &Rect) -> bool {
    trim.is_some_and(|trim| outside_trim(trim, placed))
}

/// Round half-even to 3 decimals (Java `BigDecimal.setScale(3, HALF_EVEN)`).
pub fn round3(v: f64) -> f64 {
    (v * 1000.0).round_ties_even() / 1000.0
}

/// Decomposes the linear part of `m` into `(rotation_degrees, reflection_x, reflection_y)`
/// such that `rotate_bicubic(rotation_degrees)` followed by `canonical_placement` (which applies
/// `reflection_x` as PDF Y-flip and `reflection_y` as PDF X-flip) reproduces `m`'s orientation.
pub fn rotation_of(m: Affine) -> (f64, bool, bool) {
    let det = m.a * m.d - m.b * m.c;
    let scale = m.scaling_x().abs().max(m.scaling_y().abs());
    let eps = 1e-6 * scale.max(1.0);
    let (sx, sy) = if det >= 0.0 {
        if m.b.abs() <= eps && m.c.abs() <= eps && m.a < 0.0 && m.d < 0.0 {
            // Pure 180° turn: handle via axis flips in the CTM with zero bicubic blur.
            (-1.0, -1.0)
        } else {
            (1.0, 1.0)
        }
    } else if m.a < 0.0 && m.d >= 0.0 {
        (-1.0, 1.0)
    } else {
        (1.0, -1.0)
    };
    let (a1, b1) = (sx * m.a, sy * m.b);
    let (c1, d1) = (sx * m.c, sy * m.d);
    let alpha1 = b1.atan2(a1);
    let alpha2 = (-c1).atan2(d1);
    let theta = (alpha1.sin() + alpha2.sin()).atan2(alpha1.cos() + alpha2.cos());
    let deg = if theta.abs() < 1e-12 { 0.0 } else { -theta.to_degrees() };
    (deg, sy < 0.0, sx < 0.0)
}

fn is_axis_aligned_deg(rot: f64) -> bool {
    rot.abs() <= 0.05 || (rot.abs() - 180.0).abs() <= 0.05
}

fn is_quarter_turn_deg(rot: f64) -> bool {
    (rot.abs() - 90.0).abs() <= 0.05
}

/// Target DPI along the source image's own (X, Y) axes before rotation, and whether the
/// placed image is already at the printer's resolution on both page axes.
fn target_image_dpi(res_x: f64, res_y: f64, rotation: f64, pr_x: f64, pr_y: f64) -> (bool, f64, f64) {
    let symmetric = (pr_x - pr_y).abs() <= 1e-6;
    if is_axis_aligned_deg(rotation) {
        let ok = (res_x - pr_x).abs() <= RESOLUTION_EPS && (res_y - pr_y).abs() <= RESOLUTION_EPS;
        (ok, pr_x, pr_y)
    } else if is_quarter_turn_deg(rotation) {
        // ±90° swaps image X/Y onto page Y/X.
        let ok = (res_x - pr_y).abs() <= RESOLUTION_EPS && (res_y - pr_x).abs() <= RESOLUTION_EPS;
        (ok, pr_y, pr_x)
    } else if symmetric {
        let ok = (res_x - pr_x).abs() <= RESOLUTION_EPS && (res_y - pr_y).abs() <= RESOLUTION_EPS;
        (ok, pr_x, pr_y)
    } else {
        // Oblique angle on an anisotropic printer: resize isotropically at max(pr_x, pr_y)
        // so bicubic rotation runs on square pixels, then rescale to (pr_x, pr_y).
        let iso = pr_x.max(pr_y);
        (false, iso, iso)
    }
}

// ── Content-stream walker ───────────────────────────────────────────────

struct Owner {
    id: Option<ObjectId>,
    kind: OwnerType,
    key: String,
    name: String,
    incremental: Affine,
    accumulated: Affine,
}

struct PageWalker<'a> {
    /// Checked while entering forms and patterns (a page can take long), not only between pages.
    cancel: Option<&'a std::sync::atomic::AtomicBool>,
    /// Forms and patterns entered on this page (see [`MAX_FORM_VISITS`]).
    form_visits: u32,
    /// Set when the walk stopped on content it cannot read (see [`ScanResult::unreadable_pages`]).
    syntax_error: Option<String>,
    doc: &'a Document,
    opts: &'a ScanOptions,
    page: u32,
    page_id: ObjectId,
    page_res_x: f64,
    page_res_y: f64,
    trim: Option<Rect>,
    names: HashSet<String>,
    /// Next suffix to try per base name (`unique_name` stays linear on pages with thousands of draws).
    name_next: HashMap<String, u32>,
    occurrences: HashMap<String, u32>,
    owner_seq: u32,
    owners: Vec<Owner>,
    form_ids: Vec<ObjectId>,
    pattern_depth: usize,
    uncolored_pattern_depth: usize,
    recorded_pattern_uses: HashSet<(String, String, ObjectId)>,
    visited_special_streams: HashSet<(ObjectId, usize)>,
    visited_type3_fonts: HashSet<(usize, usize)>,
    special_bitmap_keys: HashSet<(Option<ObjectId>, String)>,
    page_xobjects: Vec<ObjectId>,
    page_form_ids: Vec<ObjectId>,
    page_already_ok: u32,
    page_overprint_skipped_dg: u32,
    page_calibrated_gray_overprint: u32,
    page_icc_curve_skipped_dg: u32,
    page_inline_images: u32,
    page_special_bitmaps: u32,
    out: &'a mut ScanResult,
}

/// Merges missing sub-dictionary entries (such as `/ColorSpace`, `/ExtGState`, `/XObject`, `/Pattern`, or `/Font`)
/// from `parent` into `child` without overwriting entries defined on `child`.
pub(crate) fn inherit_subdict(doc: &Document, parent: &Dictionary, child: &mut Dictionary, key: &[u8]) {
    let Some(parent_sub) = parent.get(key).ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else {
        return;
    };
    let mut merged = child
        .get(key)
        .ok()
        .map(|o| deref(doc, o))
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for (k, v) in parent_sub.iter() {
        if !merged.has(k) {
            merged.set(k.clone(), v.clone());
            changed = true;
        }
    }
    if changed {
        child.set(key.to_vec(), Object::Dictionary(merged));
    }
}

fn inherit_parent_resources(doc: &Document, parent: &Dictionary, child: &mut Dictionary) {
    inherit_subdict(doc, parent, child, b"ColorSpace");
    inherit_subdict(doc, parent, child, b"ExtGState");
    inherit_subdict(doc, parent, child, b"XObject");
    inherit_subdict(doc, parent, child, b"Pattern");
    inherit_subdict(doc, parent, child, b"Font");
}

impl<'a> PageWalker<'a> {
    fn new(doc: &'a Document, opts: &'a ScanOptions, page: u32, page_id: ObjectId, out: &'a mut ScanResult) -> Self {
        Self {
            cancel: None,
            form_visits: 0,
            syntax_error: None,
            doc,
            opts,
            page,
            page_id,
            page_res_x: opts.res_x,
            page_res_y: opts.res_y,
            trim: trim_box(doc, page_id),
            names: HashSet::new(),
            name_next: HashMap::new(),
            occurrences: HashMap::new(),
            owner_seq: 0,
            owners: Vec::new(),
            form_ids: Vec::new(),
            pattern_depth: 0,
            uncolored_pattern_depth: 0,
            recorded_pattern_uses: HashSet::new(),
            visited_special_streams: HashSet::new(),
            visited_type3_fonts: HashSet::new(),
            special_bitmap_keys: HashSet::new(),
            page_xobjects: Vec::new(),
            page_form_ids: Vec::new(),
            page_already_ok: 0,
            page_overprint_skipped_dg: 0,
            page_calibrated_gray_overprint: 0,
            page_icc_curve_skipped_dg: 0,
            page_inline_images: 0,
            page_special_bitmaps: 0,
            out,
        }
    }

    /// One more form or pattern entered: fails on cancel, or (as unreadable content) past
    /// [`MAX_FORM_VISITS`].
    fn enter_form(&mut self) -> Result<(), String> {
        self.form_visits += 1;
        if self.form_visits % 64 == 0 && self.cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err("cancelled".into());
        }
        if self.form_visits > MAX_FORM_VISITS {
            return Err(self.syntax(format!("more than {MAX_FORM_VISITS} forms / patterns drawn on one page")));
        }
        Ok(())
    }

    /// Records content the walk cannot read; the page is then left untouched (see [`Self::run`]).
    fn syntax(&mut self, e: String) -> String {
        if self.syntax_error.is_none() {
            self.syntax_error = Some(e.clone());
        }
        e
    }

    /// Walks the page. Content it cannot read (syntax, an unknown filter, also inline) leaves
    /// the page byte-for-byte untouched with a note instead of failing the book; anything else
    /// (a damaged image, a broken page tree) still fails.
    fn run(&mut self) -> Result<(), String> {
        let marks = (self.out.images.len(), self.out.draws.len(), self.out.form_invocations.len(), self.out.verified_candidates.len());
        let seen = (self.out.images_seen, self.out.bitmaps_seen, self.out.grayscale_seen);
        let r = self.run_inner();
        let Err(detail) = r else { return Ok(()) };
        let Some(what) = self.syntax_error.take() else { return Err(detail) };
        // forget what the partial walk found on this page, protect everything it may draw
        self.out.images.truncate(marks.0);
        self.out.draws.truncate(marks.1);
        self.out.form_invocations.truncate(marks.2);
        self.out.verified_candidates.truncate(marks.3);
        (self.out.images_seen, self.out.bitmaps_seen, self.out.grayscale_seen) = seen;
        self.owners.clear();
        self.protect_page_resources();
        self.out.untouched_page_ids.insert(self.page_id);
        self.out.unreadable_pages.push(self.page);
        self.out.unreadable_details.push(format!("page {}: {what}", self.page));
        Ok(())
    }

    /// Every image and form the page's resources reach (through forms, patterns and their
    /// resources, inherited ones included) is left untouched: the part of the content that
    /// could not be read may draw any of them.
    fn protect_page_resources(&mut self) {
        let doc = self.doc;
        let mut stack: Vec<&Dictionary> = Vec::new();
        let mut seen: HashSet<ObjectId> = HashSet::new();
        let page_res = doc.get_page_resources(self.page_id).ok();
        if let Some((d, ids)) = &page_res {
            stack.extend(d.iter());
            stack.extend(ids.iter().filter_map(|id| doc.get_dictionary(*id).ok()));
        }
        let mut cur = doc.get_dictionary(self.page_id).ok().and_then(|d| d.get(b"Parent").ok()).and_then(|o| o.as_reference().ok());
        let mut guard = HashSet::new();
        while let Some(id) = cur {
            if !guard.insert(id) || guard.len() > 64 {
                break;
            }
            let Ok(node) = doc.get_dictionary(id) else { break };
            if let Some(r) = node.get(b"Resources").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) {
                stack.push(r);
            }
            cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        while let Some(res) = stack.pop() {
            for key in [&b"XObject"[..], b"Pattern"] {
                let Some(dict) = res.get(key).ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else { continue };
                for (_, v) in dict.iter() {
                    let Ok(id) = v.as_reference() else { continue };
                    if !seen.insert(id) {
                        continue;
                    }
                    let Ok(st) = doc.get_object(id).and_then(|o| o.as_stream()) else { continue };
                    match st.dict.get(b"Subtype").ok().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok()) {
                        Some(b"Image") => {
                            self.out.untouched_xobjects.insert(id);
                        }
                        _ => {
                            // a form, or a tiling pattern: its own resources may draw more
                            self.out.untouched_forms.insert(id);
                            if let Some(r) = st.dict.get(b"Resources").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) {
                                stack.push(r);
                            }
                        }
                    }
                }
            }
        }
    }

    fn run_inner(&mut self) -> Result<(), String> {
        let doc = self.doc;
        let rot = page_rotation(doc, self.page_id)?;
        if matches!(rot, 90 | 270) {
            self.page_res_x = self.opts.res_y;
            self.page_res_y = self.opts.res_x;
        }
        // `/UserUnit` (ISO 32000-1 §14.11.2, PDF 1.6): one user-space unit is UserUnit/72 inch.
        // The printer resolution is kept in pixels per 72 user units, so every measure made in
        // user space (DPI check, target size, new placement, audit tolerances) stays exact.
        let uu = page_user_unit(doc, self.page_id);
        self.page_res_x *= uu;
        self.page_res_y *= uu;
        let img_start = self.out.images.len();

        self.owners.push(Owner {
            id: None,
            kind: OwnerType::Page,
            key: format!("PAGE:{}", self.page),
            name: format!("PAGE_{}", self.page),
            incremental: Affine::IDENTITY,
            accumulated: Affine::IDENTITY,
        });
        let mut resources = doc.get_page_resources(self.page_id).ok().and_then(|(d, ids)| {
            let skip = usize::from(d.is_none());
            let mut base = d.cloned().or_else(|| ids.first().and_then(|id| doc.get_dictionary(*id).ok()).cloned())?;
            for id in ids.iter().skip(skip) {
                if let Ok(anc) = doc.get_dictionary(*id) {
                    inherit_parent_resources(doc, anc, &mut base);
                }
            }
            Some(base)
        });
        if let Some(ref mut res) = resources {
            let mut cur = doc.get_dictionary(self.page_id).ok().and_then(|d| d.get(b"Parent").ok()).and_then(|o| o.as_reference().ok());
            let mut guard = HashSet::new();
            for _ in 0..64 {
                let Some(id) = cur else { break };
                if !guard.insert(id) {
                    break;
                }
                let Ok(node) = doc.get_dictionary(id) else { break };
                if let Some(anc_res) = node.get(b"Resources").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) {
                    inherit_parent_resources(doc, anc_res, res);
                }
                cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
            }
        }
        let content = content::page_bytes(doc, self.page_id).map_err(|e| self.syntax(e))?;
        self.walk(&content, resources.as_ref(), 0, Affine::IDENTITY, Fill::default())?;
        self.inspect_annotations(resources.as_ref(), 0);
        self.owners.clear();

        let page_imgs = &mut self.out.images[img_start..];
        let mut bad_formats: Vec<String> = Vec::new();
        for img in page_imgs.iter() {
            if img.bitmap {
                if let Some(f) = &img.unsupported {
                    if !bad_formats.contains(f) {
                        bad_formats.push(f.clone());
                    }
                }
            }
        }
        if !bad_formats.is_empty() {
            for img in page_imgs.iter_mut() {
                img.page_untouched = true;
            }
            self.out.untouched_pages.push(self.page);
            self.out.untouched_page_ids.insert(self.page_id);
            for f in bad_formats {
                if !self.out.untouched_formats.contains(&f) {
                    self.out.untouched_formats.push(f);
                }
            }
            for &id in &self.page_xobjects {
                self.out.untouched_xobjects.insert(id);
            }
            for &fid in &self.page_form_ids {
                self.out.untouched_forms.insert(fid);
            }
        } else {
            self.out.already_ok += self.page_already_ok;
            self.out.overprint_skipped_dg += self.page_overprint_skipped_dg;
            self.out.calibrated_gray_overprint += self.page_calibrated_gray_overprint;
            self.out.icc_curve_skipped_dg += self.page_icc_curve_skipped_dg;
            self.out.inline_images += self.page_inline_images;
            self.out.special_bitmaps += self.page_special_bitmaps;
        }
        Ok(())
    }

    /// Interprets q / Q / cm / Do / scn / SCN / Tf / gs and fill + overprint state using JBJ's single strict parser.
    fn walk(&mut self, content: &[u8], resources: Option<&Dictionary>, scope_tag: usize, start: Affine, start_fill: Fill) -> Result<(), String> {
        let ops = content::ops_with_resources(content, self.doc, resources).map_err(|e| self.syntax(e))?;
        let mut ctm = start;
        let mut fill = start_fill;
        let mut saved: Vec<(Affine, Fill)> = Vec::new();
        for op in &ops {
            match op.operator.as_slice() {
                b"q" => saved.push((ctm, fill.clone())),
                b"Q" => {
                    let (c, f) = saved.pop().ok_or_else(|| "Q without matching q".to_string())?;
                    ctm = c;
                    fill = f;
                }
                b"cm" => {
                    let v: Vec<f64> = op.operands.iter().filter_map(Tok::as_num).collect();
                    if v.len() == 6 && v.iter().all(|x| x.is_finite()) {
                        ctm = ctm.concat(Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]));
                    }
                }
                b"Do" => {
                    let name = op
                        .operands
                        .first()
                        .and_then(Tok::as_name)
                        .ok_or_else(|| "Do without name".to_string())?;
                    self.draw(name, resources, scope_tag, ctm, &fill)?;
                }
                b"scn" => {
                    color::track_tok(
                        &mut fill,
                        b"scn",
                        &op.operands,
                        &|n| color::space_of(self.doc, n, resources),
                        &|n| color::extgstate_overprint(self.doc, n, resources),
                    );
                    if let Some(pat_name) = op.operands.last().and_then(Tok::as_name) {
                        self.draw_pattern(pat_name, resources, scope_tag, start)?;
                    }
                }
                b"SCN" => {
                    if let Some(pat_name) = op.operands.last().and_then(Tok::as_name) {
                        self.draw_pattern(pat_name, resources, scope_tag, start)?;
                    }
                }
                b"Tf" => {
                    if let Some(font_name) = op.operands.first().and_then(Tok::as_name) {
                        self.inspect_font_by_name(font_name, resources, scope_tag, 0);
                    }
                }
                b"gs" => {
                    color::track_tok(
                        &mut fill,
                        b"gs",
                        &op.operands,
                        &|n| color::space_of(self.doc, n, resources),
                        &|n| color::extgstate_overprint(self.doc, n, resources),
                    );
                    if let Some(gs_name) = op.operands.first().and_then(Tok::as_name) {
                        self.inspect_extgstate(gs_name, resources, scope_tag, 0);
                    }
                }
                b"BI" => {
                    if let Some(entries) = op.operands.first().and_then(Tok::as_dict) {
                        if is_reportable_inline_image(self.doc, entries, resources, self.opts.grayscale) {
                            self.page_inline_images += 1;
                        }
                    }
                }
                other => color::track_tok(
                    &mut fill,
                    other,
                    &op.operands,
                    &|n| color::space_of(self.doc, n, resources),
                    &|n| color::extgstate_overprint(self.doc, n, resources),
                ),
            }
        }
        Ok(())
    }

    fn draw(&mut self, name: &[u8], resources: Option<&Dictionary>, scope_tag: usize, ctm: Affine, fill: &Fill) -> Result<(), String> {
        let doc = self.doc;
        let label = String::from_utf8_lossy(name);
        let res = resources.ok_or_else(|| format!("missing /Resources for /{label} Do"))?;
        let xobjects = res
            .get(b"XObject")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_dict().ok())
            .ok_or_else(|| format!("missing /XObject resources for /{label} Do"))?;
        let entry = xobjects.get(name).map_err(|_| format!("unresolved /XObject /{label} Do"))?;
        let id = entry.as_reference().ok();
        if let Some(rid) = id {
            if !doc.objects.contains_key(&rid) {
                return Err(format!("missing XObject {rid:?} for /{label} Do"));
            }
        }
        let stream = deref(doc, entry)
            .as_stream()
            .map_err(|e| format!("XObject /{label} is not a stream: {e}"))?;
        let dict = &stream.dict;
        let subtype = dict.get(b"Subtype").ok().map(|s| deref(doc, s)).and_then(|s| s.as_name().ok()).unwrap_or(b"");
        let local = label.into_owned();
        let cur_owner_key = self.owners.last().map(|o| o.key.as_str()).unwrap_or("");
        let occ_key = format!("{cur_owner_key}||{local}");
        let occurrence = *self.occurrences.get(&occ_key).unwrap_or(&0);
        self.occurrences.insert(occ_key, occurrence + 1);

        if subtype == b"Image" {
            if let Some(oid) = id {
                self.page_xobjects.push(oid);
            }
            self.image((&local, occurrence), id, stream, res, ctm, fill)?;
        } else if subtype == b"Form" {
            if self.form_ids.len() >= MAX_FORM_DEPTH || id.is_some_and(|i| self.form_ids.contains(&i)) {
                if let Some(fid) = id {
                    self.out.untouched_forms.insert(fid);
                }
                return Ok(());
            }
            self.enter_form()?;
            if let Some(fid) = id {
                self.page_form_ids.push(fid);
            }
            let is_group = dict
                .get(b"Group")
                .ok()
                .map(|g| deref(doc, g))
                .and_then(|g| g.as_dict().ok())
                .and_then(|g| g.get(b"S").ok())
                .map(|s| deref(doc, s))
                .and_then(|s| s.as_name().ok())
                == Some(b"Transparency".as_slice());
            let kind = if is_group { OwnerType::TransparencyGroup } else { OwnerType::Form };

            // Java enterChildOwner: the step is measured at the Do, before the form /Matrix.
            let parent = self.owners.last().map(|o| (o.accumulated, o.key.clone()));
            let (parent_acc, parent_key) = parent.unwrap_or((Affine::IDENTITY, format!("PAGE:{}", self.page)));
            let incremental = ctm.relative_to(parent_acc);
            let accumulated = parent_acc.concat(incremental);
            self.owner_seq += 1;
            let key = format!("{parent_key}/{}:{local}#{}", kind.key_name(), self.owner_seq);
            let depth = self.owners.len();
            // A form without its own resources uses the ones of its parent; one with its own
            // inherits missing entries from its parent.
            let raw_own = dict.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok());
            let next_scope = raw_own.map_or(scope_tag, |r| r as *const Dictionary as usize);
            let own_res = raw_own.cloned().map(|mut own| {
                inherit_parent_resources(doc, res, &mut own);
                own
            });
            let inherited_resources = if own_res.is_none() { Some(res.clone()) } else { None };
            if let Some(fid) = id {
                self.out.form_invocations.push(FormInvocation {
                    key: key.clone(),
                    form_id: fid,
                    is_pattern: false,
                    page_id: self.page_id,
                    parent_key: parent_key.clone(),
                    name_in_parent: local.clone(),
                    occurrence_in_parent: occurrence,
                    depth,
                    inherited_resources,
                    entry_fill: fill.clone(),
                });
            }
            self.owners.push(Owner { id, kind, key, name: local.clone(), incremental, accumulated });

            let form_matrix = dict
                .get(b"Matrix")
                .ok()
                .and_then(|m| deref(doc, m).as_array().ok())
                .map(|a| a.iter().filter_map(|x| num(deref(doc, x))).collect::<Vec<_>>())
                .filter(|v| v.len() == 6)
                .map(|v| Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]))
                .unwrap_or(Affine::IDENTITY);
            let content = content::stream_bytes(doc, stream).map_err(|e| self.syntax(format!("form /{local}: {e}")))?;
            if let Some(i) = id {
                self.form_ids.push(i);
            }
            let walk_res = self.walk(&content, Some(own_res.as_ref().unwrap_or(res)), next_scope, ctm.concat(form_matrix), fill.clone());
            if id.is_some() {
                self.form_ids.pop();
            }
            self.owners.pop();
            walk_res?;
        }
        Ok(())
    }

    /// Walks an indirect `TilingPattern` (`PatternType = 1`). Pattern space is anchored to the
    /// enclosing context's initial user space (`owner_root`), independent of the current CTM at `scn`/`SCN`.
    fn draw_pattern(&mut self, name: &[u8], resources: Option<&Dictionary>, scope_tag: usize, owner_root: Affine) -> Result<(), String> {
        let doc = self.doc;
        let label = String::from_utf8_lossy(name);
        let res = resources.ok_or_else(|| format!("missing /Resources for /{label} scn"))?;
        let patterns = res
            .get(b"Pattern")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_dict().ok())
            .ok_or_else(|| format!("missing /Pattern resources for /{label} scn"))?;
        let entry = patterns.get(name).map_err(|_| format!("unresolved /Pattern /{label} scn"))?;
        let id = entry.as_reference().ok();
        if let Some(rid) = id {
            if !doc.objects.contains_key(&rid) {
                return Err(format!("missing Pattern {rid:?} for /{label} scn"));
            }
        }
        let stream = match deref(doc, entry) {
            Object::Dictionary(_) => return Ok(()), // Shading pattern (PatternType = 2): no content stream
            Object::Stream(s) => s,
            other => return Err(format!("Pattern /{label} is not a pattern: {}", other.enum_variant())),
        };
        let dict = &stream.dict;
        let pat_type = dict.get(b"PatternType").ok().map(|p| deref(doc, p)).and_then(|p| p.as_i64().ok());
        if pat_type != Some(1) {
            return Ok(());
        }
        let Some(pid) = id else {
            return Err(format!("tiling pattern /{label} must be an indirect stream"));
        };
        if self.form_ids.len() >= MAX_FORM_DEPTH || self.form_ids.contains(&pid) {
            self.out.untouched_forms.insert(pid);
            return Ok(());
        }
        self.enter_form()?;
        self.page_form_ids.push(pid);

        let local = label.into_owned();
        let parent = self.owners.last().map(|o| (o.accumulated, o.key.clone()));
        let (parent_acc, parent_key) = parent.unwrap_or((Affine::IDENTITY, format!("PAGE:{}", self.page)));
        // Deduplicate repeated `/Pat1 scn` fills inside the same owner: one Pattern stream
        // serves every fill in that owner.
        if !self.recorded_pattern_uses.insert((parent_key.clone(), local.clone(), pid)) {
            return Ok(());
        }

        let pat_matrix = dict
            .get(b"Matrix")
            .ok()
            .and_then(|m| deref(doc, m).as_array().ok())
            .map(|a| a.iter().filter_map(|x| num(deref(doc, x))).collect::<Vec<_>>())
            .filter(|v| v.len() == 6)
            .map(|v| Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]))
            .unwrap_or(Affine::IDENTITY);
        let start_ctm = owner_root.concat(pat_matrix);
        let incremental = owner_root.relative_to(parent_acc);
        let accumulated = parent_acc.concat(incremental);
        self.owner_seq += 1;
        let key = format!("{parent_key}/{}:{local}#{}", OwnerType::Pattern.key_name(), self.owner_seq);
        let depth = self.owners.len();
        let raw_own = dict.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok());
        let next_scope = raw_own.map_or(scope_tag, |r| r as *const Dictionary as usize);
        let own_res = raw_own.cloned().map(|mut own| {
            inherit_parent_resources(doc, res, &mut own);
            own
        });
        let inherited_resources = if own_res.is_none() { Some(res.clone()) } else { None };
        self.out.form_invocations.push(FormInvocation {
            key: key.clone(),
            form_id: pid,
            is_pattern: true,
            page_id: self.page_id,
            parent_key,
            name_in_parent: local.clone(),
            occurrence_in_parent: 0,
            depth,
            inherited_resources,
            entry_fill: Fill::default(),
        });

        let paint_type = dict.get(b"PaintType").ok().map(|p| deref(doc, p)).and_then(|p| p.as_i64().ok()).unwrap_or(1);
        self.owners.push(Owner { id: Some(pid), kind: OwnerType::Pattern, key, name: local.clone(), incremental, accumulated });
        self.pattern_depth += 1;
        if paint_type == 2 {
            self.uncolored_pattern_depth += 1;
        }
        self.form_ids.push(pid);
        let content = content::stream_bytes(doc, stream).map_err(|e| self.syntax(format!("pattern /{local}: {e}")));
        let walk_res = content.and_then(|bytes| {
            self.walk(&bytes, Some(own_res.as_ref().unwrap_or(res)), next_scope, start_ctm, Fill::default())
        });
        self.form_ids.pop();
        if paint_type == 2 {
            self.uncolored_pattern_depth -= 1;
        }
        self.pattern_depth -= 1;
        self.owners.pop();
        walk_res
    }

    fn inspect_annotations(&mut self, page_res: Option<&Dictionary>, scope_tag: usize) {
        let doc = self.doc;
        let Ok(annots) = doc.get_dictionary(self.page_id).and_then(|p| p.get(b"Annots")) else { return };
        let Ok(annots) = deref(doc, annots).as_array() else { return };
        for a in annots {
            let Ok(a) = deref(doc, a).as_dict() else { continue };
            let Ok(ap) = a.get(b"AP").map(|o| deref(doc, o)) else { continue };
            let Ok(ap) = ap.as_dict() else { continue };
            for (_, v) in ap.iter() {
                match v {
                    Object::Reference(id) => match doc.get_object(*id) {
                        Ok(Object::Stream(s)) => self.inspect_special_stream(Some(*id), s, page_res, scope_tag, 0),
                        Ok(Object::Dictionary(states)) => {
                            for (_, st) in states.iter() {
                                if let Object::Reference(sid) = st {
                                    if let Ok(s) = doc.get_object(*sid).and_then(|o| o.as_stream()) {
                                        self.inspect_special_stream(Some(*sid), s, page_res, scope_tag, 0);
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                    Object::Dictionary(states) => {
                        for (_, st) in states.iter() {
                            if let Object::Reference(sid) = st {
                                if let Ok(s) = doc.get_object(*sid).and_then(|o| o.as_stream()) {
                                    self.inspect_special_stream(Some(*sid), s, page_res, scope_tag, 0);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn inspect_font_by_name(&mut self, name: &[u8], resources: Option<&Dictionary>, scope_tag: usize, depth: usize) {
        let Some(res) = resources else { return };
        let Some(fonts) = res.get(b"Font").ok().map(|o| deref(self.doc, o)).and_then(|o| o.as_dict().ok()) else { return };
        let Ok(font_obj) = fonts.get(name) else { return };
        self.inspect_font_obj(font_obj, resources, scope_tag, depth);
    }

    fn inspect_font_obj(&mut self, font_obj: &Object, resources: Option<&Dictionary>, scope_tag: usize, depth: usize) {
        if depth >= MAX_FORM_DEPTH {
            return;
        }
        let doc = self.doc;
        let Ok(font) = deref(doc, font_obj).as_dict() else { return };
        if font.get(b"Subtype").ok().map(|s| deref(doc, s)).and_then(|s| s.as_name().ok()) != Some(b"Type3") {
            return;
        }
        let font_ptr = font as *const Dictionary as usize;
        if !self.visited_type3_fonts.insert((font_ptr, scope_tag)) {
            return;
        }
        let raw_own = font.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok());
        let next_scope = raw_own.map_or(scope_tag, |r| r as *const Dictionary as usize);
        let own_res = raw_own.cloned().map(|mut own| {
            if let Some(parent) = resources {
                inherit_parent_resources(doc, parent, &mut own);
            }
            own
        });
        let eff_res = own_res.as_ref().or(resources);
        let Ok(procs) = font.get(b"CharProcs").map(|p| deref(doc, p)).and_then(|p| p.as_dict()) else { return };
        for (_, g) in procs.iter() {
            let id = g.as_reference().ok();
            if let Ok(s) = deref(doc, g).as_stream() {
                self.inspect_special_stream(id, s, eff_res, next_scope, depth + 1);
            }
        }
    }

    fn inspect_extgstate(&mut self, name: &[u8], resources: Option<&Dictionary>, scope_tag: usize, depth: usize) {
        if depth >= MAX_FORM_DEPTH {
            return;
        }
        let Some(res) = resources else { return };
        let Some(gs_dict) = res.get(b"ExtGState").ok().map(|o| deref(self.doc, o)).and_then(|o| o.as_dict().ok()) else {
            return;
        };
        let Ok(entry) = gs_dict.get(name) else { return };
        let Ok(g) = deref(self.doc, entry).as_dict() else { return };
        if let Some(group_obj) = g.get(b"SMask").ok().map(|m| deref(self.doc, m)).and_then(|m| m.as_dict().ok()).and_then(|m| m.get(b"G").ok()) {
            let gid = group_obj.as_reference().ok();
            if let Ok(s) = deref(self.doc, group_obj).as_stream() {
                if let Some(fid) = gid {
                    self.out.untouched_forms.insert(fid);
                }
                self.inspect_special_stream(gid, s, resources, scope_tag, depth + 1);
            }
        }
        if let Some(font_obj) = g.get(b"Font").ok().map(|f| deref(self.doc, f)).and_then(|f| f.as_array().ok()).and_then(|a| a.first()) {
            self.inspect_font_obj(font_obj, resources, scope_tag, depth);
        }
    }

    /// Inspects non-resampled auxiliary streams (`Type 3` CharProcs, `ExtGState /SMask /G`, `Annots /AP`)
    /// so any 1-bit / grayscale bitmap they draw stays protected in `untouched_xobjects` and is
    /// counted in `special_bitmaps`.
    fn inspect_special_stream(
        &mut self,
        id: Option<ObjectId>,
        stream: &lopdf::Stream,
        inherited_res: Option<&Dictionary>,
        scope_tag: usize,
        depth: usize,
    ) {
        if depth >= MAX_FORM_DEPTH {
            return;
        }
        let doc = self.doc;
        let raw_own = stream.dict.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok());
        let next_scope = raw_own.map_or(scope_tag, |r| r as *const Dictionary as usize);
        if let Some(sid) = id {
            if !self.visited_special_streams.insert((sid, next_scope)) {
                return;
            }
        }
        let own_res = raw_own.cloned().map(|mut own| {
            if let Some(parent) = inherited_res {
                inherit_parent_resources(doc, parent, &mut own);
            }
            own
        });
        let eff_res = own_res.as_ref().or(inherited_res);
        let Ok(bytes) = content::stream_bytes(doc, stream) else { return };
        let Ok(ops) = content::ops_with_resources(&bytes, doc, eff_res) else { return };

        for op in &ops {
            match op.operator.as_slice() {
                b"Do" => {
                    let Some(name) = op.operands.last().and_then(Tok::as_name) else { continue };
                    let Some(res) = eff_res else { continue };
                    let Some(xobjects) = res.get(b"XObject").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else {
                        continue;
                    };
                    let Ok(entry) = xobjects.get(name) else { continue };
                    let xid = entry.as_reference().ok();
                    let Ok(st) = deref(doc, entry).as_stream() else { continue };
                    let subtype = st.dict.get(b"Subtype").ok().map(|s| deref(doc, s)).and_then(|s| s.as_name().ok());
                    if subtype == Some(b"Image") {
                        let is_stencil = st.dict.get(b"ImageMask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()).unwrap_or(false);
                        let bits = if is_stencil {
                            1
                        } else {
                            st.dict.get(b"BitsPerComponent").ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok()).unwrap_or(8) as u8
                        };
                        let reportable = if bits == 1 {
                            true
                        } else if self.opts.grayscale {
                            let cs = st.dict.get(b"ColorSpace").ok().and_then(|o| colorspace::read(doc, o, Some(res), 0));
                            colorspace::safe_for_device_gray(cs.as_ref(), false)
                        } else {
                            false
                        };
                        if reportable {
                            if let Some(oid) = xid {
                                self.out.untouched_xobjects.insert(oid);
                            }
                            let label = String::from_utf8_lossy(name).into_owned();
                            if self.special_bitmap_keys.insert((xid, label)) {
                                self.page_special_bitmaps += 1;
                            }
                        }
                    } else if subtype == Some(b"Form") {
                        if let Some(fid) = xid {
                            self.out.untouched_forms.insert(fid);
                        }
                        self.inspect_special_stream(xid, st, eff_res, next_scope, depth + 1);
                    }
                }
                b"BI" => {
                    if let Some(entries) = op.operands.first().and_then(Tok::as_dict) {
                        if is_reportable_inline_image(doc, entries, eff_res, self.opts.grayscale) {
                            self.page_special_bitmaps += 1;
                        }
                    }
                }
                b"Tf" => {
                    if let Some(font_name) = op.operands.first().and_then(Tok::as_name) {
                        self.inspect_font_by_name(font_name, eff_res, next_scope, depth + 1);
                    }
                }
                b"gs" => {
                    if let Some(gs_name) = op.operands.first().and_then(Tok::as_name) {
                        self.inspect_extgstate(gs_name, eff_res, next_scope, depth + 1);
                    }
                }
                b"scn" | b"SCN" => {
                    let Some(pat_name) = op.operands.last().and_then(Tok::as_name) else { continue };
                    let Some(res) = eff_res else { continue };
                    let Some(patterns) = res.get(b"Pattern").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else {
                        continue;
                    };
                    let Ok(entry) = patterns.get(pat_name) else { continue };
                    let pid = entry.as_reference().ok();
                    if let Ok(st) = deref(doc, entry).as_stream() {
                        if st.dict.get(b"PatternType").ok().map(|p| deref(doc, p)).and_then(|p| p.as_i64().ok()) == Some(1) {
                            if let Some(id) = pid {
                                self.out.untouched_forms.insert(id);
                            }
                            self.inspect_special_stream(pid, st, eff_res, next_scope, depth + 1);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn unique_name(&mut self, base: &str) -> String {
        if self.names.insert(base.to_string()) {
            return base.to_string();
        }
        // the suffixes below the counter are taken already: same names as trying from 1
        let a = self.name_next.entry(base.to_string()).or_insert(1);
        loop {
            let name = format!("{base}_{a}");
            *a += 1;
            if self.names.insert(name.clone()) {
                return name;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_draw(&mut self, name: &str, stream: &lopdf::Stream, cs: Option<ColorSpaceInfo>, stencil: bool, bits: u8, ctm: Affine, fill: &Fill) {
        use std::hash::{Hash, Hasher};
        let doc = self.doc;
        let dict = &stream.dict;
        let dim = |k: &[u8]| dict.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok()).filter(|&v| v > 0 && v <= u32::MAX as i64).unwrap_or(0) as u32;
        let decode = dict
            .get(b"Decode")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_array().ok())
            .map(|a| a.iter().filter_map(|x| num(deref(doc, x))).collect::<Vec<_>>());
        let mask_obj = dict.get(b"Mask").ok().map(|o| deref(doc, o));
        let color_key = matches!(mask_obj, Some(Object::Array(_)));
        let mask = mask_obj.and_then(|o| o.as_stream().ok()).map(|m| {
            let md = |k: &[u8]| m.dict.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok()).filter(|&v| v > 0 && v <= u32::MAX as i64).unwrap_or(0) as u32;
            (md(b"Width"), md(b"Height"))
        });
        let mut h = std::collections::hash_map::DefaultHasher::new();
        super::extract::filters(doc, dict).hash(&mut h);
        stream.content.hash(&mut h);
        self.out.draws.push(DrawRecord {
            page: self.page,
            name: name.to_string(),
            ctm: ctm.to_array(),
            width: dim(b"Width"),
            height: dim(b"Height"),
            stencil,
            bits,
            cs,
            decode,
            fill: fill.clone(),
            in_pattern: self.pattern_depth > 0,
            samples: h.finish(),
            page_res: (self.page_res_x, self.page_res_y),
            trim: self.trim,
            mask,
            color_key,
        });
    }

    fn image(&mut self, (local, occurrence): (&str, u32), id: Option<ObjectId>, stream: &lopdf::Stream, res: &Dictionary, ctm: Affine, fill: &Fill) -> Result<(), String> {
        let doc = self.doc;
        let opts = self.opts;
        let dict = &stream.dict;
        let int = |k: &[u8]| dict.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok());
        let is_stencil = dict.get(b"ImageMask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()).unwrap_or(false);
        let bits = if is_stencil { 1 } else { int(b"BitsPerComponent").unwrap_or(8) as u8 };
        let bitmap = bits == 1;
        let cs: Option<ColorSpaceInfo> = if is_stencil {
            Some(ColorSpaceInfo { name: "DeviceGray".into(), components: 1, indexed: None })
        } else {
            dict.get(b"ColorSpace").ok().and_then(|o| colorspace::read(doc, o, Some(res), 0))
        };

        self.record_draw(local, stream, if is_stencil { None } else { cs.clone() }, is_stencil, bits, ctm, fill);
        self.out.images_seen += 1;
        if bitmap {
            self.out.bitmaps_seen += 1;
        } else {
            // Color / multi-channel / spot / palette images (> 1 bit) are never touched, even with "grayscale" on.
            if !colorspace::safe_for_device_gray(cs.as_ref(), false) {
                if let Some(id) = id {
                    self.out.untouched_xobjects.insert(id);
                }
                return Ok(());
            }
            self.out.grayscale_seen += 1;
            // Java rule: images with more than 1 bit are skipped unless "grayscale" is on.
            if !opts.grayscale {
                if let Some(id) = id {
                    self.out.untouched_xobjects.insert(id);
                }
                return Ok(());
            }
        }
        let in_pattern = self.pattern_depth > 0;
        let uncolored_pattern = self.uncolored_pattern_depth > 0;
        // ISO 32000-1 §8.7.4.2: uncolored tiling patterns (PaintType = 2) can only paint ImageMask stencils.
        if uncolored_pattern && !is_stencil {
            if let Some(id) = id {
                self.out.untouched_xobjects.insert(id);
            }
            return Ok(());
        }

        let filters = super::extract::filters(doc, dict);

        let pixel_width = int(b"Width")
            .and_then(|v| (v > 0).then_some(v as u32))
            .ok_or_else(|| format!("image /{local} has invalid Width"))?;
        let pixel_height = int(b"Height")
            .and_then(|v| (v > 0).then_some(v as u32))
            .ok_or_else(|| format!("image /{local} has invalid Height"))?;
        let sx = ctm.scaling_x();
        let sy = ctm.scaling_y();
        let inch_x = sx.abs() / 72.0;
        let inch_y = sy.abs() / 72.0;
        let res_x = if inch_x > 0.0 { round3(pixel_width as f64 / inch_x).abs() } else { 0.0 };
        let res_y = if inch_y > 0.0 { round3(pixel_height as f64 / inch_y).abs() } else { 0.0 };
        let (rotation, reflection_x, reflection_y) = rotation_of(ctm);

        let owner = self.owners.last().expect("page owner");
        let (owner_type, owner_key, owner_name, owner_id) = (owner.kind, owner.key.clone(), owner.name.clone(), owner.id);
        let parent_acc = owner.accumulated;
        let nesting_level = self.owners.len().saturating_sub(1);
        let mut matrix_chain: Vec<MatrixStep> = self
            .owners
            .iter()
            .map(|o| MatrixStep { owner_type: o.kind, owner_key: o.key.clone(), owner_name: o.name.clone(), m: o.incremental.to_array() })
            .collect();
        matrix_chain.push(MatrixStep {
            owner_type,
            owner_key: owner_key.clone(),
            owner_name: local.to_string(),
            m: ctm.relative_to(parent_acc).to_array(),
        });

        let object_name = self.unique_name(local);

        // ── decisions (Java PrintImageLocations.processImage, plus page /Rotate & overprint rules) ──
        let (correct, target_res_x, target_res_y) =
            target_image_dpi(res_x, res_y, rotation, self.page_res_x, self.page_res_y);
        // Never drop pattern images as "outside TrimBox": tiling patterns repeat across their whole painted path.
        let should_remove = !in_pattern && opts.remove_outside_trim && outside_trim_box(self.trim.as_ref(), &Rect::placed(ctm));
        let needs_resize = opts.enable_resize && !should_remove && !correct;
        let any_mask = !is_stencil && dict.get(b"Mask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null));
        // a bitmap whose stencil /Mask is its own ink (white transparent): processed like any
        // bitmap, the mask rebuilt from the new pixels (real book: Giant Killing 60)
        // (pixels are read only when something may be done to the image: not for the
        // structural audit's walk of the saved file)
        let may_process = opts.enable_resize || opts.lighten_solid_blacks || opts.rewrite_black || opts.device_gray;
        let mask_follows_ink = if any_mask && bitmap && !should_remove && may_process {
            match super::extract::mask_follows_ink(doc, stream, cs.as_ref(), opts.jbig2) {
                Ok(m) => m.is_some(),
                Err(super::extract::ExtractError::Unsupported(_)) => false,
                Err(e) => return Err(format!("image /{local}: {e}")),
            }
        } else {
            false
        };
        let has_mask = any_mask && !mask_follows_ink;
        let has_smask_matte = dict
            .get(b"SMask")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_stream().ok())
            .is_some_and(|s| s.dict.has(b"Matte"));
        // a 1-bit palette becomes DeviceGray only when it is black on white (not black on yellow)
        let palette_ok = !bitmap || is_stencil || cs.as_ref().is_none_or(|c| c.indexed.is_none() || colorspace::indexed_is_black_on_white(c, super::extract::decode_array(doc, dict)));
        let cs_safe_for_dg = !has_mask && !has_smask_matte && palette_ok && colorspace::safe_for_device_gray(cs.as_ref(), bitmap);
        // Holes, K value and DeviceGray are only for black printed as black (`Fill::is_black`,
        // `colorspace::image_ink_is_black`): a mask or bitmap in any other colour (CMYK
        // process, spot plate, DeviceN, palette, tint or rich black) is left as it is.
        let decode = super::extract::decode_array(doc, dict);
        let ink_is_black = if is_stencil {
            // a stencil prints the fill in force at its `Do`. A white (paper) stencil over solid
            // black would show the black through its holes (real book: a white mask knocking out
            // a K 100 block). In an uncolored tiling pattern the colour comes from whoever paints
            // the pattern, unknown here: not black.
            !uncolored_pattern && fill.is_black()
        } else if bitmap {
            colorspace::image_ink_is_black(cs.as_ref(), decode)
        } else {
            cs_safe_for_dg && colorspace::image_ink_is_black(cs.as_ref(), decode)
        };
        // the holes show the other colour of a palette: only on black over paper white
        let holes_ok = is_stencil || cs.as_ref().is_none_or(|c| c.indexed.is_none() || colorspace::indexed_is_black_on_white(c, decode));
        let mut unsupported = if should_remove {
            None
        } else if ctm.has_shear() {
            Some("shear".into())
        } else {
            super::extract::unsupported_pixel_format_with_mask(doc, dict, bitmap, is_stencil, bits, cs.as_ref(), mask_follows_ink, opts.jbig2)
                .or_else(|| if opts.jbig2 { super::extract::jbig2_unsupported(doc, stream) } else { None })
        };
        if !bitmap && !should_remove && unsupported.is_none() {
            match super::extract::is_grayscale_line_art(doc, stream, cs.as_ref(), Some(res)) {
                Ok(true) if fill.overprint && cs.as_ref().is_some_and(|c| matches!(c.name.as_str(), "CalGray" | "ICCBased")) => {
                    // the split paints the line art in DeviceCMYK K (overprint keeps the plates
                    // under it) while the residue would stay in a CIE space the RIP converts
                    // on its own: two renderings of one image. Left as it is.
                    self.page_calibrated_gray_overprint += 1;
                    if let Some(oid) = id {
                        self.out.untouched_xobjects.insert(oid);
                    }
                    return Ok(());
                }
                Ok(true) => {}
                Ok(false) => {
                    if let Some(oid) = id {
                        self.out.untouched_xobjects.insert(oid);
                    }
                    return Ok(());
                }
                Err(super::extract::ExtractError::Unsupported(u)) => {
                    unsupported = Some(u);
                }
                Err(e @ (super::extract::ExtractError::Damaged(_) | super::extract::ExtractError::TooLarge(_))) => {
                    return Err(format!("image /{local}: {e}"));
                }
            }
        }
        // Color operators (K rewrite / DeviceGray) are illegal inside uncolored tiling patterns (PaintType = 2).
        let needs_black_change = !has_mask && ((opts.lighten_solid_blacks && holes_ok) || (!uncolored_pattern && opts.rewrite_black)) && !should_remove && (bitmap || opts.grayscale) && ink_is_black;
        let stencil_or_image_black = ink_is_black;
        let mut would_device_gray = !uncolored_pattern && opts.device_gray && !should_remove && cs_safe_for_dg && stencil_or_image_black;
        // a gray image keeps its tones only through the curve of its profile: without a
        // readable one, no DeviceGray (1-bit images only use the two ends of the curve)
        if would_device_gray && !bitmap && !is_stencil {
            if let Ok(cs_obj) = dict.get(b"ColorSpace") {
                if colorspace::gray_tone(doc, cs_obj, Some(res)) == colorspace::GrayTone::Unreadable {
                    would_device_gray = false;
                    self.page_icc_curve_skipped_dg += 1;
                }
            }
        }
        // Overprint safety: DeviceGray would knock out CMY underlays because /op /OPM only protect CMYK.
        let overprint_skipped_dg = would_device_gray && fill.overprint && unsupported.is_none();
        let needs_device_gray = would_device_gray && !fill.overprint;
        let color_resources = res
            .get(b"ColorSpace")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_dict().ok())
            .map(|cs_dict| {
                let mut d = Dictionary::new();
                d.set("ColorSpace", Object::Dictionary(cs_dict.clone()));
                d
            });

        if !should_remove && unsupported.is_none() {
            if let Some(oid) = id {
                self.out.verified_candidates.push((
                    self.page,
                    object_name.clone(),
                    oid,
                    bitmap,
                    is_stencil,
                    cs.clone(),
                    color_resources.clone(),
                ));
            }
        }

        let action = if should_remove {
            Some(Action::Remove)
        } else if needs_resize {
            Some(Action::Resize)
        } else if needs_black_change {
            Some(Action::LightenOnly)
        } else if needs_device_gray {
            Some(Action::DeviceGrayOnly)
        } else {
            None
        };
        if overprint_skipped_dg {
            self.page_overprint_skipped_dg += 1;
        }
        let Some(action) = action else {
            if bitmap {
                self.page_already_ok += 1;
            }
            if let Some(id) = id {
                self.out.untouched_xobjects.insert(id);
            }
            return Ok(());
        };

        self.out.images.push(PlacedImage {
            page: self.page,
            object_name,
            name_in_owner: local.to_string(),
            xobject_id: id,
            page_id: self.page_id,
            owner_id,
            owner_type,
            owner_key,
            owner_name,
            occurrence,
            nesting_level,
            pixel_width,
            pixel_height,
            bits,
            color_space: cs.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| "?".into()),
            components: cs.as_ref().map(|c| c.components).unwrap_or(0),
            is_stencil,
            filters,
            bitmap,
            matrix: ctm.to_array(),
            width_pt: sx,
            height_pt: sy,
            res_x,
            res_y,
            rotation,
            reflection_x,
            reflection_y,
            resize_w: (inch_x * target_res_x).round().max(1.0) as u32,
            resize_h: (inch_y * target_res_y).round().max(1.0) as u32,
            ink_is_black,
            holes_ok,
            cs_safe_for_dg,
            needs_resize,
            needs_black_change,
            should_remove,
            needs_device_gray,
            action,
            page_res_x: self.page_res_x,
            page_res_y: self.page_res_y,
            unsupported,
            page_untouched: false,
            overprint_skipped_dg,
            active_overprint: fill.overprint,
            in_pattern,
            mask_follows_ink,
            uncolored_pattern,
            matrix_chain,
            resolved_cs: cs,
            color_resources,
        });
        Ok(())
    }
}

fn inline_entry<'a>(entries: &'a [(Vec<u8>, Tok)], short: &[u8], long: &[u8]) -> Option<&'a Tok> {
    entries.iter().rev().find(|(k, _)| k == short || k == long).map(|(_, v)| v)
}

fn is_reportable_inline_image(
    doc: &Document,
    entries: &[(Vec<u8>, Tok)],
    resources: Option<&Dictionary>,
    check_grayscale: bool,
) -> bool {
    if inline_entry(entries, b"IM", b"ImageMask") == Some(&Tok::Bool(true)) {
        return true;
    }
    let bpc = inline_entry(entries, b"BPC", b"BitsPerComponent").and_then(Tok::as_num).map(|n| n.round() as i64);
    if bpc == Some(1) {
        return true;
    }
    if !check_grayscale {
        return false;
    }
    let Some(cs_tok) = inline_entry(entries, b"CS", b"ColorSpace") else {
        return false;
    };
    let obj = match cs_tok {
        Tok::Name(n) => Object::Name(n.clone()),
        Tok::Array(a) => match a.first().and_then(Tok::as_name) {
            Some(b"G" | b"DeviceGray" | b"CalGray") => return true,
            _ => return false,
        },
        _ => return false,
    };
    let info = colorspace::read(doc, &obj, resources, 0);
    colorspace::safe_for_device_gray(info.as_ref(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    fn opts(res: f64) -> ScanOptions {
        ScanOptions {
            res_x: res,
            res_y: res,
            enable_resize: true,
            remove_outside_trim: true,
            grayscale: false,
            lighten_solid_blacks: false,
            rewrite_black: false,
            device_gray: false,
            jbig2: false,
        }
    }

    fn image(doc: &mut Document, w: i64, h: i64, bits: i64, cs: &str, extra: Dictionary) -> ObjectId {
        let mut d = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h,
            "BitsPerComponent" => bits, "ColorSpace" => cs,
        };
        d.extend(&extra);
        doc.add_object(Stream::new(d, vec![0u8; ((w * bits + 7) / 8 * h) as usize]))
    }

    /// One A4-ish page (595×842 pt, trim 10 pt inside) with `content` and the given XObjects.
    fn page_doc(content: &str, xobjects: Vec<(&str, ObjectId)>, doc: &mut Document) -> ObjectId {
        let mut xo = Dictionary::new();
        for (n, id) in xobjects {
            xo.set(n, Object::Reference(id));
        }
        let content_id = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
            "Resources" => dictionary! { "XObject" => xo },
            "TrimBox" => vec![10.into(), 10.into(), 585.into(), 832.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        page_id
    }

    #[test]
    fn measures_resolution_and_target_size() {
        let mut doc = Document::with_version("1.5");
        // 1200×1200 px placed on 2×2 inches = 600 dpi
        let im = image(&mut doc, 1200, 1200, 1, "DeviceGray", Dictionary::new());
        page_doc("q 144 0 0 144 100 100 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(812.8), |_, _| {}).unwrap();
        assert_eq!((r.pages, r.images_seen, r.bitmaps_seen), (1, 1, 1));
        let img = &r.images[0];
        assert_eq!((img.res_x, img.res_y), (600.0, 600.0));
        assert_eq!(img.action, Action::Resize);
        assert_eq!((img.resize_w, img.resize_h), (1626, 1626)); // round(2 × 812.8)
        assert_eq!(img.page, 1);
        assert_eq!(img.owner_key, "PAGE:1");
        assert_eq!(r.counts.resize, 1);
    }

    #[test]
    fn right_resolution_needs_nothing() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 1200, 1200, 1, "DeviceGray", Dictionary::new());
        page_doc("q 144 0 0 144 100 100 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(600.0), |_, _| {}).unwrap();
        assert!(r.images.is_empty());
        assert_eq!(r.already_ok, 1);
    }

    #[test]
    fn outside_trim_is_removed() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 100, 100, 1, "DeviceGray", Dictionary::new());
        // entirely in the bleed on the left (x 0..9)
        page_doc("q 9 0 0 100 0 300 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.images[0].action, Action::Remove);
        assert_eq!(r.counts.remove, 1);
    }

    #[test]
    fn exploding_nested_forms_leave_the_page_untouched_and_honour_cancel() {
        // each form draws the next one 4 times, 12 levels: 4^12 ≈ 16 million walks
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 100, 100, 1, "DeviceGray", Dictionary::new());
        let mut child = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                          "Resources" => dictionary! { "XObject" => dictionary! { "Im1" => im } } },
            b"q 10 0 0 10 0 0 cm /Im1 Do Q".to_vec(),
        ));
        for _ in 0..12 {
            child = doc.add_object(Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                              "Resources" => dictionary! { "XObject" => dictionary! { "F" => child } } },
                b"/F Do /F Do /F Do /F Do".to_vec(),
            ));
        }
        page_doc("q 1 0 0 1 100 100 cm /Top Do Q", vec![("Top", child)], &mut doc);
        let t = std::time::Instant::now();
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.unreadable_pages, vec![1]);
        assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
        // a Stop while walking the page is honoured inside it (checked every 64 forms)
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r = std::thread::scope(|sc| {
            sc.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            scan_cancellable(&doc, &opts(1200.0), &cancel, |_, _| {})
        });
        // either stopped inside the page, or the page was over before the Stop
        assert!(matches!(r, Err(ScanError::Cancelled)) || r.is_ok_and(|r| r.unreadable_pages == vec![1]));
    }

    #[test]
    fn user_unit_scales_the_measured_resolution() {
        // 1200 px over 72 units: 1200 dpi with UserUnit 1, 600 dpi with UserUnit 2
        let mut doc = Document::with_version("1.6");
        let im = image(&mut doc, 1200, 1200, 1, "DeviceGray", Dictionary::new());
        let page = page_doc("q 72 0 0 72 100 100 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.already_ok, 1);
        doc.get_object_mut(page).unwrap().as_dict_mut().unwrap().set("UserUnit", 2);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.images.len(), 1);
        // 2 inches at 1200 dpi
        assert_eq!((r.images[0].resize_w, r.images[0].resize_h), (2400, 2400));
        assert_eq!((r.images[0].page_res_x, r.images[0].page_res_y), (2400.0, 2400.0));
    }

    #[test]
    fn clipped_image_mostly_in_the_bleed_is_kept() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 100, 100, 1, "DeviceGray", Dictionary::new());
        // x 0..100 with the trim from x 10: 90 % in the bleed, but the clip shows only x 10..20
        page_doc("q 10 300 10 100 re W n 100 0 0 100 0 300 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_ne!(r.images[0].action, Action::Remove);
        assert_eq!(r.counts.remove, 0);
    }

    #[test]
    fn grayscale_skipped_unless_enabled() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 100, 100, 8, "DeviceGray", Dictionary::new());
        page_doc("q 72 0 0 72 100 100 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!((r.images_seen, r.grayscale_seen, r.images.len()), (1, 1, 0));
        let mut o = opts(1200.0);
        o.grayscale = true;
        let r = scan(&doc, &o, |_, _| {}).unwrap();
        assert_eq!(r.images.len(), 1);
        assert!(!r.images[0].bitmap);
    }

    #[test]
    fn images_inside_forms_get_owner_chain() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 600, 600, 1, "DeviceGray", Dictionary::new());
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
                "Matrix" => vec![2.into(), 0.into(), 0.into(), 2.into(), 0.into(), 0.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "ImX" => im } },
            },
            b"q 36 0 0 36 10 10 cm /ImX Do Q /ImX Do".to_vec(),
        ));
        page_doc("q 1 0 0 1 50 60 cm /Fm1 Do Q", vec![("Fm1", form)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.images.len(), 2);
        let first = &r.images[0];
        assert_eq!(first.owner_type, OwnerType::Form);
        assert_eq!(first.owner_key, "PAGE:1/FORM:Fm1#1");
        assert_eq!(first.nesting_level, 1);
        // CTM = translate(50,60) ∘ form matrix ×2 ∘ 36-pt placement → 72 pt wide → 600 dpi
        assert_eq!(first.matrix, [72.0, 0.0, 0.0, 72.0, 70.0, 80.0]);
        assert_eq!(first.res_x, 600.0);
        assert_eq!(first.matrix_chain.len(), 3);
        assert_eq!(first.matrix_chain[1].m, [1.0, 0.0, 0.0, 1.0, 50.0, 60.0]);
        assert_eq!(first.matrix_chain[2].m, [72.0, 0.0, 0.0, 72.0, 20.0, 20.0]);
        // second draw of the same image in the same form
        assert_eq!(r.images[1].occurrence, 1);
        assert_eq!(r.images[1].object_name, "ImX_1");
    }

    #[test]
    fn self_referencing_form_does_not_loop() {
        let mut doc = Document::with_version("1.5");
        let form_id = doc.new_object_id();
        doc.objects.insert(
            form_id,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                    "Resources" => dictionary! { "XObject" => dictionary! { "Me" => form_id } },
                },
                b"/Me Do".to_vec(),
            )),
        );
        page_doc("/Me Do", vec![("Me", form_id)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.images_seen, 0);
    }

    #[test]
    fn stencil_and_jbig2() {
        let mut doc = Document::with_version("1.5");
        let stencil = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 100, "Height" => 100, "ImageMask" => true,
                          "Filter" => "JBIG2Decode" },
            vec![],
        ));
        page_doc("q 72 0 0 72 100 100 cm /Im1 Do Q", vec![("Im1", stencil)], &mut doc);
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        let img = &r.images[0];
        assert!(img.is_stencil && img.bitmap && img.ink_is_black);
        assert_eq!(img.unsupported.as_deref(), Some("JBIG2Decode"));
        assert_eq!(r.unsupported, 1);
    }

    #[test]
    fn loads_from_disk_and_reports_pages() {
        let mut doc = Document::with_version("1.5");
        let im = image(&mut doc, 1200, 1200, 1, "DeviceGray", Dictionary::new());
        page_doc("q 144 0 0 144 100 100 cm /Im1 Do Q", vec![("Im1", im)], &mut doc);
        let path = std::env::temp_dir().join(format!("jbj-scan-{}.pdf", std::process::id()));
        doc.save(&path).unwrap();
        let loaded = load(&path).unwrap();
        let mut calls = vec![];
        let r = scan(&loaded, &opts(1200.0), |p, t| calls.push((p, t))).unwrap();
        assert_eq!(calls, vec![(1, 1)]);
        assert_eq!(r.counts.resize, 1);
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(load(&path), Err(ScanError::Open(_))));
    }

    #[test]
    fn rotation_and_mirroring() {
        let (r, rx, ry) = rotation_of(Affine::new(0.0, 100.0, -100.0, 0.0, 0.0, 0.0));
        assert!((r + 90.0).abs() < 1e-9 && !rx && !ry);
        let (_, rx, _) = rotation_of(Affine::new(100.0, 0.0, 0.0, -100.0, 0.0, 0.0));
        assert!(rx);
    }

    #[test]
    fn rotation_of_handles_obtuse_angles_180_and_mirrors() {
        let rot = |deg: f64, sx: f64, sy: f64| {
            let rad = deg.to_radians();
            let (c, s) = (rad.cos(), rad.sin());
            Affine::new(c * sx, s * sx, -s * sy, c * sy, 0.0, 0.0)
        };
        let check_reconstruct = |m: Affine, deg: f64, rx: bool, ry: bool| {
            let sx_f = if ry { -1.0 } else { 1.0 };
            let sy_f = if rx { -1.0 } else { 1.0 };
            let t = (-deg).to_radians();
            let (c, s) = (t.cos(), t.sin());
            let lx = (m.a * m.a + m.b * m.b).sqrt();
            let ly = (m.c * m.c + m.d * m.d).sqrt();
            let got = [sx_f * c * lx, sy_f * s * lx, sx_f * (-s) * ly, sy_f * c * ly];
            let exp = [m.a, m.b, m.c, m.d];
            for (g, e) in got.iter().zip(exp) {
                assert!((g - e).abs() < 1e-6, "m={m:?} -> ({deg}, rx={rx}, ry={ry}): got {got:?}, exp {exp:?}");
            }
        };

        for angle in [0.0, 30.0, 90.0, 91.0, 135.0, 179.0, -90.0, -91.0, -135.0] {
            let m = rot(angle, 72.0, 36.0);
            let (deg, rx, ry) = rotation_of(m);
            assert!(!rx && !ry, "angle {angle} should not mirror: rx={rx}, ry={ry}");
            assert!((deg + angle).abs() < 1e-6, "angle {angle} -> deg {deg}");
            check_reconstruct(m, deg, rx, ry);
        }

        // Pure 180° stays exact via axis flips (zero bicubic blur).
        let m180 = Affine::new(-100.0, 0.0, 0.0, -100.0, 0.0, 0.0);
        let (deg, rx, ry) = rotation_of(m180);
        assert_eq!(deg, 0.0);
        assert!(rx && ry);
        check_reconstruct(m180, deg, rx, ry);

        // Mirrored + rotated matrices (including swapped scale axes).
        let mirrored = [
            Affine::new(100.0, 0.0, 0.0, -100.0, 0.0, 0.0),
            Affine::new(-100.0, 0.0, 0.0, 100.0, 0.0, 0.0),
            Affine::new(1.0, 0.0, 0.0, -1.0, 0.0, 0.0).concat(rot(45.0, 72.0, 36.0)),
            Affine::new(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0).concat(rot(90.0, 72.0, 36.0)),
            Affine::new(1.0, 0.0, 0.0, -1.0, 0.0, 0.0).concat(rot(135.0, 72.0, 36.0)),
            rot(90.0, 72.0, 36.0).concat(Affine::new(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0)),
        ];
        for m in mirrored {
            let (deg, rx, ry) = rotation_of(m);
            assert!(rx ^ ry, "det < 0 must set exactly one reflection: {m:?} -> ({deg}, {rx}, {ry})");
            check_reconstruct(m, deg, rx, ry);
        }
    }

    #[test]
    fn asymmetric_printer_swaps_target_dpi_on_quarter_turn() {
        let mut doc = Document::with_version("1.5");
        let a = image(&mut doc, 1200, 600, 1, "DeviceGray", Dictionary::new());
        let b = image(&mut doc, 600, 1200, 1, "DeviceGray", Dictionary::new());
        // 1×1 inch rotated 90° CCW (image X lies vertical, image Y lies horizontal)
        page_doc(
            "q 0 72 -72 0 150 100 cm /A Do Q q 0 72 -72 0 300 100 cm /B Do Q",
            vec![("A", a), ("B", b)],
            &mut doc,
        );
        let mut o = opts(1200.0);
        o.res_y = 600.0; // Xerox Nuvera 1200×600
        let r = scan(&doc, &o, |_, _| {}).unwrap();
        assert_eq!(r.counts.resize, 1);
        assert_eq!(r.already_ok, 1);
        assert_eq!(r.images.len(), 1);
        assert_eq!(r.images[0].object_name, "A");
        assert_eq!((r.images[0].resize_w, r.images[0].resize_h), (600, 1200));
    }

    #[test]
    fn only_wholly_outside_images_are_strips() {
        let trim = Rect::from_corners(0.0, 0.0, 100.0, 100.0);
        // wholly outside, also when touching the trim within the cutting tolerance
        assert!(outside_trim_box(Some(&trim), &Rect::from_corners(100.0, 0.0, 200.0, 100.0)));
        assert!(outside_trim_box(Some(&trim), &Rect::from_corners(-80.0, 0.0, 1.0, 100.0)));
        // 95 % outside: the 5 % inside may print (e.g. a big scan clipped to a small frame)
        assert!(!outside_trim_box(Some(&trim), &Rect::from_corners(95.0, 0.0, 195.0, 100.0)));
        assert!(!outside_trim_box(Some(&trim), &Rect::from_corners(50.0, 0.0, 150.0, 100.0)));
        assert!(!outside_trim_box(None, &Rect::from_corners(500.0, 0.0, 600.0, 100.0)));
    }

    #[test]
    fn trim_box_falls_back_and_clips() {
        let mut doc = Document::with_version("1.5");
        let page = page_doc("", vec![], &mut doc);
        assert_eq!(trim_box(&doc, page), Some(Rect::from_corners(10.0, 10.0, 585.0, 832.0)));
        doc.get_dictionary_mut(page).unwrap().remove(b"TrimBox");
        assert_eq!(trim_box(&doc, page), Some(Rect::from_corners(0.0, 0.0, 595.0, 842.0)));
    }

    #[test]
    fn grayscale_mode_ignores_color_and_marks_unsupported() {
        let mut doc = Document::with_version("1.5");
        let cmyk = image(&mut doc, 100, 100, 8, "DeviceCMYK", Dictionary::new());
        let rgb_bleed = image(&mut doc, 100, 100, 8, "DeviceRGB", Dictionary::new());
        let gray8 = image(&mut doc, 100, 100, 8, "DeviceGray", Dictionary::new());
        let gray4 = image(&mut doc, 100, 100, 4, "DeviceGray", Dictionary::new());
        page_doc(
            "q 72 0 0 72 100 100 cm /Cmyk Do Q q 8 0 0 80 0 100 cm /RgbBleed Do Q q 72 0 0 72 200 100 cm /G8 Do Q q 72 0 0 72 300 100 cm /G4 Do Q",
            vec![("Cmyk", cmyk), ("RgbBleed", rgb_bleed), ("G8", gray8), ("G4", gray4)],
            &mut doc,
        );
        let mut o = opts(1200.0);
        o.grayscale = true;
        let r = scan(&doc, &o, |_, _| {}).unwrap();
        assert_eq!(r.images_seen, 4);
        assert_eq!(r.grayscale_seen, 2);
        assert!(r.untouched_xobjects.contains(&cmyk) && r.untouched_xobjects.contains(&rgb_bleed));
        assert_eq!(r.images.len(), 2);
        assert_eq!(r.images[0].object_name, "G8");
        assert_eq!(r.images[0].unsupported, None);
        assert_eq!(r.images[1].object_name, "G4");
        assert_eq!(r.images[1].unsupported.as_deref(), Some("4-bit"));
    }

    #[test]
    fn flags_masks_and_ccitt_unsupported_on_resize_but_allows_remove() {
        let mut doc = Document::with_version("1.5");
        let sm = doc.add_object(Stream::new(dictionary! { "Width" => 100, "Height" => 100 }, vec![0; 10000]));
        let with_smask = image(&mut doc, 100, 100, 1, "DeviceGray", dictionary! { "SMask" => sm });
        let with_mask = image(&mut doc, 100, 100, 1, "DeviceGray", dictionary! { "Mask" => vec![0.into(), 0.into()] });
        let ccitt_k1 = image(&mut doc, 100, 100, 1, "DeviceGray", dictionary! { "Filter" => "CCITTFaxDecode", "DecodeParms" => dictionary! { "K" => 1, "Columns" => 100 } });
        let chained = image(&mut doc, 100, 100, 1, "DeviceGray", dictionary! { "Filter" => vec![Object::Name(b"FlateDecode".to_vec()), Object::Name(b"CCITTFaxDecode".to_vec())] });
        let outside_smask = image(&mut doc, 100, 100, 1, "DeviceGray", dictionary! { "SMask" => sm });
        page_doc(
            "q 72 0 0 72 100 100 cm /S Do Q q 72 0 0 72 200 100 cm /M Do Q q 72 0 0 72 300 100 cm /C Do Q q 72 0 0 72 400 100 cm /Ch Do Q q 8 0 0 80 0 100 cm /Out Do Q",
            vec![("S", with_smask), ("M", with_mask), ("C", ccitt_k1), ("Ch", chained), ("Out", outside_smask)],
            &mut doc,
        );
        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.images.len(), 5);
        assert_eq!(r.images[0].unsupported.as_deref(), Some("SMask"));
        assert_eq!(r.images[1].unsupported.as_deref(), Some("Mask"));
        assert_eq!(r.images[2].unsupported.as_deref(), Some("CCITT K>0"));
        assert_eq!(r.images[3].unsupported.as_deref(), Some("Flate+CCITT"));
        assert_eq!(r.images[4].action, Action::Remove);
        assert_eq!(r.images[4].unsupported, None);
    }

    #[test]
    fn records_form_invocations_and_occurrences_across_pages() {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let im = image(&mut doc, 600, 600, 1, "DeviceGray", Dictionary::new());
        let inner = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
            },
            b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
        ));
        let outer = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Fi" => inner } },
            },
            b"/Fi Do".to_vec(),
        ));
        let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 1 0 0 1 50 50 cm /Fo Do Q q 2 0 0 2 150 50 cm /Fo Do Q".to_vec()));
        let c2 = doc.add_object(Stream::new(Dictionary::new(), b"q 0.5 0 0 0.5 50 50 cm /Fo Do Q".to_vec()));
        let mk_p = |doc: &mut Document, cid: ObjectId| {
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
                "Resources" => dictionary! { "XObject" => dictionary! { "Fo" => outer } },
                "MediaBox" => vec![0.into(), 0.into(), 500.into(), 500.into()],
                "TrimBox" => vec![10.into(), 10.into(), 490.into(), 490.into()],
            })
        };
        let p1 = mk_p(&mut doc, c1);
        let p2 = mk_p(&mut doc, c2);
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);

        let r = scan(&doc, &opts(1200.0), |_, _| {}).unwrap();
        assert_eq!(r.form_invocations.len(), 6);
        let outers: Vec<_> = r.form_invocations.iter().filter(|f| f.form_id == outer).collect();
        let inners: Vec<_> = r.form_invocations.iter().filter(|f| f.form_id == inner).collect();
        assert_eq!(outers.iter().map(|f| (f.depth, f.occurrence_in_parent)).collect::<Vec<_>>(), vec![(1, 0), (1, 1), (1, 0)]);
        assert_eq!(inners.iter().map(|f| f.depth).collect::<Vec<_>>(), vec![2, 2, 2]);
        assert_eq!((r.counts.resize, r.already_ok), (2, 1));
    }

    #[test]
    fn scan_cancellable_stops_when_cancelled_and_coverage_100_skips_holes() {
        let mut s = Settings { lighten_solid_blacks: true, black_coverage: 1.0, ..Settings::default() };
        assert!(!ScanOptions::from_settings(&s).lighten_solid_blacks);
        s.black_coverage = 0.85;
        assert!(ScanOptions::from_settings(&s).lighten_solid_blacks);

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let im = image(&mut doc, 600, 600, 1, "DeviceGray", Dictionary::new());
        let mk_p = |doc: &mut Document| {
            let cid = doc.add_object(Stream::new(Dictionary::new(), b"q 72 0 0 72 100 100 cm /Im1 Do Q".to_vec()));
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im1" => im } },
                "MediaBox" => vec![0.into(), 0.into(), 500.into(), 500.into()],
            })
        };
        let p1 = mk_p(&mut doc);
        let p2 = mk_p(&mut doc);
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);

        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut seen = Vec::new();
        let err = scan_cancellable(&doc, &opts(1200.0), &cancel, |p, _| {
            seen.push(p);
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        })
        .unwrap_err();
        assert!(matches!(err, ScanError::Cancelled));
        assert_eq!(seen, vec![1]);
    }

    #[test]
    fn flags_shear_skips_continuous_photo_and_counts_inline_images() {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let im = image(&mut doc, 600, 600, 1, "DeviceGray", Dictionary::new());
        let photo_px: Vec<u8> = (0..100 * 100).map(|i| 20 + (i % 200) as u8).collect();
        let photo = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 100, "Height" => 100, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" },
            photo_px,
        ));
        let line8_px: Vec<u8> = (0..100 * 100).map(|i| if i % 4 == 0 { 0 } else { 255 }).collect();
        let line8 = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 100, "Height" => 100, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" },
            line8_px,
        ));

        let c1 = doc.add_object(Stream::new(
            Dictionary::new(),
            b"q 72 0 40 72 50 50 cm /Im1 Do Q q 8 0 0 8 10 10 cm BI /W 2 /H 1 /BPC 1 /IM true ID \x80 EI Q".to_vec(),
        ));
        let c2 = doc.add_object(Stream::new(
            Dictionary::new(),
            b"q 72 0 0 72 50 50 cm /Ph Do Q q 72 0 0 72 150 50 cm /Ln Do Q q 8 0 0 8 10 10 cm BI /W 2 /H 1 /BPC 1 /IM true ID \x80 EI Q q 8 0 0 8 20 10 cm BI /W 2 /H 1 /BPC 8 /CS /RGB ID 123456 EI Q".to_vec(),
        ));
        let mk = |doc: &mut Document, cid: ObjectId, xo: Dictionary| {
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
                "Resources" => dictionary! { "XObject" => xo },
                "MediaBox" => vec![0.into(), 0.into(), 500.into(), 500.into()],
            })
        };
        let p1 = mk(&mut doc, c1, dictionary! { "Im1" => im });
        let p2 = mk(&mut doc, c2, dictionary! { "Ph" => photo, "Ln" => line8 });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);

        let mut o = opts(1200.0);
        o.grayscale = true;
        let r = scan(&doc, &o, |_, _| {}).unwrap();
        assert_eq!(r.untouched_pages, vec![1]);
        assert_eq!(r.untouched_formats, vec!["shear".to_string()]);
        assert!(r.untouched_xobjects.contains(&photo));
        assert_eq!(r.inline_images, 1, "only page 2's 1-bit inline image counts; RGB inline ignored and page 1 untouched");
        assert!(r.images.iter().any(|i| i.page == 2 && i.object_name == "Ln" && i.unsupported.is_none()));
        assert!(!r.images.iter().any(|i| i.object_name == "Ph"));
    }
}
