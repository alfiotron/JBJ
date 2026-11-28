//! Phase 1 of the job: walk every page (and the forms / transparency groups it draws),
//! find the images, measure them and decide what to do with each one.
//! Port of the Java `PrintImageLocations` + `ImageProperties` + the bucket split in
//! `ProcessPDF.doInBackground`. Nothing is written here.

use super::color::{self, Fill};
use super::colorspace::{self, ColorSpaceInfo};
use super::geom::{Affine, Rect};
use crate::settings::Settings;
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

const RESOLUTION_EPS: f64 = 0.01;
const TRIMBOX_TOLERANCE_PT: f64 = 1.5;
const MOSTLY_OUTSIDE_THRESHOLD: f64 = 0.80;
/// Forms inside forms deeper than this are ignored (protects against loops).
const MAX_FORM_DEPTH: usize = 24;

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
            rewrite_black: s.rewrite_black && s.mask_black_level < 0.99,
            device_gray: s.device_gray,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerType {
    Page,
    Form,
    TransparencyGroup,
}

impl OwnerType {
    fn key_name(self) -> &'static str {
        match self {
            OwnerType::Page => "PAGE",
            OwnerType::Form => "FORM",
            OwnerType::TransparencyGroup => "TRANSPARENCY_GROUP",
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
    pub cs_safe_for_dg: bool,
    pub needs_resize: bool,
    /// Black-ink bitmap whose black is changed (holes and/or black level).
    pub needs_black_change: bool,
    pub should_remove: bool,
    pub needs_device_gray: bool,
    pub action: Action,
    /// Why this image cannot be processed yet (e.g. JBIG2), if so.
    pub unsupported: Option<String>,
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

/// One walked invocation of an indirect Form XObject (including invocations whose images
/// needed no action), used by `job` to detect shared-form conflicts and clone variants.
#[derive(Clone, Debug)]
pub struct FormInvocation {
    pub key: String,
    pub form_id: ObjectId,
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
    /// Pages whose content could not be read (damaged streams); the scan goes on.
    pub unreadable_pages: Vec<u32>,
    /// Indirect Image XObject ids that at least one draw left untouched (must not be mutated globally).
    #[serde(skip)]
    pub untouched_xobjects: HashSet<ObjectId>,
    /// All walked Form XObject invocations across the document, in encounter order.
    #[serde(skip)]
    pub form_invocations: Vec<FormInvocation>,
    /// Indirect Form XObject ids skipped due to recursion / max depth (must not be mutated in place).
    #[serde(skip)]
    pub untouched_forms: HashSet<ObjectId>,
}

#[derive(Debug)]
pub enum ScanError {
    Open(String),
    Encrypted,
    NoPages,
    Cancelled,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Open(e) => write!(f, "open: {e}"),
            ScanError::Encrypted => write!(f, "encrypted"),
            ScanError::NoPages => write!(f, "no pages"),
            ScanError::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// Loads a PDF from disk (refusing password-protected files).
pub fn load(path: &std::path::Path) -> Result<Document, ScanError> {
    let doc = Document::load(path).map_err(|e| ScanError::Open(e.to_string()))?;
    if doc.is_encrypted() {
        return Err(ScanError::Encrypted);
    }
    Ok(doc)
}

/// Scans every page. `progress(page, total)` is called after each page.
pub fn scan(doc: &Document, opts: &ScanOptions, progress: impl FnMut(u32, u32)) -> Result<ScanResult, ScanError> {
    scan_cancellable(doc, opts, &std::sync::atomic::AtomicBool::new(false), progress)
}

/// Like [`scan`], stopping early with [`ScanError::Cancelled`] when `cancel` is set.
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
        w.run();
        progress(number, total);
    }

    for img in &result.images {
        match img.action {
            Action::Remove => result.counts.remove += 1,
            Action::Resize => result.counts.resize += 1,
            Action::LightenOnly => result.counts.lighten_only += 1,
            Action::DeviceGrayOnly => result.counts.device_gray_only += 1,
        }
        if img.unsupported.is_some() {
            result.unsupported += 1;
        }
    }
    Ok(result)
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

/// Java `isImageMostlyOutsideTrimBox` (≥ 80 % of the placed area outside the trim box).
pub fn mostly_outside_trim(trim: Option<&Rect>, placed: &Rect) -> bool {
    let Some(trim) = trim else { return false };
    if outside_trim(trim, placed) {
        return true;
    }
    let total = placed.area();
    if total <= 0.0 {
        return false;
    }
    let inside = placed.intersect(trim).area();
    (total - inside) / total >= MOSTLY_OUTSIDE_THRESHOLD
}

/// Round half-even to 3 decimals (Java `BigDecimal.setScale(3, HALF_EVEN)`).
fn round3(v: f64) -> f64 {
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
    doc: &'a Document,
    opts: &'a ScanOptions,
    page: u32,
    page_id: ObjectId,
    trim: Option<Rect>,
    names: HashSet<String>,
    occurrences: HashMap<String, u32>,
    owner_seq: u32,
    owners: Vec<Owner>,
    form_ids: Vec<ObjectId>,
    out: &'a mut ScanResult,
}

/// Merges missing `/ColorSpace` entries from `parent` into `child` without touching `/XObject`.
fn inherit_color_spaces(doc: &Document, parent: &Dictionary, child: &mut Dictionary) {
    let Some(parent_cs) = parent.get(b"ColorSpace").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else {
        return;
    };
    let mut merged = child
        .get(b"ColorSpace")
        .ok()
        .map(|o| deref(doc, o))
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for (k, v) in parent_cs.iter() {
        if !merged.has(k) {
            merged.set(k.clone(), v.clone());
            changed = true;
        }
    }
    if changed {
        child.set("ColorSpace", Object::Dictionary(merged));
    }
}

impl<'a> PageWalker<'a> {
    fn new(doc: &'a Document, opts: &'a ScanOptions, page: u32, page_id: ObjectId, out: &'a mut ScanResult) -> Self {
        Self {
            doc,
            opts,
            page,
            page_id,
            trim: trim_box(doc, page_id),
            names: HashSet::new(),
            occurrences: HashMap::new(),
            owner_seq: 0,
            owners: Vec::new(),
            form_ids: Vec::new(),
            out,
        }
    }

    fn run(&mut self) {
        let doc = self.doc;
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
                    inherit_color_spaces(doc, anc, &mut base);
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
                    inherit_color_spaces(doc, anc_res, res);
                }
                cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
            }
        }
        let content = doc.get_page_content(self.page_id);
        if !self.walk(&content, resources.as_ref(), Affine::IDENTITY, Fill::default()) {
            self.out.unreadable_pages.push(self.page);
        }
        self.owners.clear();
    }

    /// Interprets q / Q / cm / Do and the fill colour; returns false if the stream could not
    /// be decoded.
    fn walk(&mut self, content: &[u8], resources: Option<&Dictionary>, start: Affine, start_fill: Fill) -> bool {
        let Ok(ops) = Content::decode(content) else { return false };
        let mut ctm = start;
        let mut fill = start_fill;
        let mut saved: Vec<(Affine, Fill)> = Vec::new();
        for op in &ops.operations {
            match op.operator.as_str() {
                "q" => saved.push((ctm, fill.clone())),
                "Q" => {
                    if let Some((c, f)) = saved.pop() {
                        ctm = c;
                        fill = f;
                    }
                }
                "cm" => {
                    let v: Vec<f64> = op.operands.iter().filter_map(num).collect();
                    if v.len() == 6 {
                        ctm = ctm.concat(Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]));
                    }
                }
                "Do" => {
                    if let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                        self.draw(name, resources, ctm, &fill);
                    }
                }
                o => color::track(&mut fill, o, &op.operands, &|n| color::space_of(self.doc, n, resources)),
            }
        }
        true
    }

    fn draw(&mut self, name: &[u8], resources: Option<&Dictionary>, ctm: Affine, fill: &Fill) {
        let doc = self.doc;
        let Some(res) = resources else { return };
        let Some(xobjects) = res.get(b"XObject").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) else {
            return;
        };
        let Ok(entry) = xobjects.get(name) else { return };
        let id = entry.as_reference().ok();
        let Ok(stream) = deref(doc, entry).as_stream() else { return };
        let dict = &stream.dict;
        let subtype = dict.get(b"Subtype").ok().map(|s| deref(doc, s)).and_then(|s| s.as_name().ok()).unwrap_or(b"");
        let local = String::from_utf8_lossy(name).into_owned();
        let cur_owner_key = self.owners.last().map(|o| o.key.as_str()).unwrap_or("");
        let occ_key = format!("{cur_owner_key}||{local}");
        let occurrence = *self.occurrences.get(&occ_key).unwrap_or(&0);
        self.occurrences.insert(occ_key, occurrence + 1);

        if subtype == b"Image" {
            self.image(&local, occurrence, id, dict, res, ctm);
        } else if subtype == b"Form" {
            if self.form_ids.len() >= MAX_FORM_DEPTH || id.is_some_and(|i| self.form_ids.contains(&i)) {
                if let Some(fid) = id {
                    self.out.untouched_forms.insert(fid);
                }
                return;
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
            // inherits missing `/ColorSpace` entries from its parent.
            let own_res = dict.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok()).cloned().map(|mut own| {
                inherit_color_spaces(doc, res, &mut own);
                own
            });
            let inherited_resources = if own_res.is_none() { Some(res.clone()) } else { None };
            if let Some(fid) = id {
                self.out.form_invocations.push(FormInvocation {
                    key: key.clone(),
                    form_id: fid,
                    page_id: self.page_id,
                    parent_key: parent_key.clone(),
                    name_in_parent: local.clone(),
                    occurrence_in_parent: occurrence,
                    depth,
                    inherited_resources,
                    entry_fill: fill.clone(),
                });
            }
            self.owners.push(Owner { id, kind, key, name: local, incremental, accumulated });

            let form_matrix = dict
                .get(b"Matrix")
                .ok()
                .and_then(|m| deref(doc, m).as_array().ok())
                .map(|a| a.iter().filter_map(|x| num(deref(doc, x))).collect::<Vec<_>>())
                .filter(|v| v.len() == 6)
                .map(|v| Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]))
                .unwrap_or(Affine::IDENTITY);
            let content = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            if let Some(i) = id {
                self.form_ids.push(i);
            }
            self.walk(&content, Some(own_res.as_ref().unwrap_or(res)), ctm.concat(form_matrix), fill.clone());
            if id.is_some() {
                self.form_ids.pop();
            }
            self.owners.pop();
        }
    }

    fn unique_name(&mut self, base: &str) -> String {
        if self.names.insert(base.to_string()) {
            return base.to_string();
        }
        let mut a = 1;
        while !self.names.insert(format!("{base}_{a}")) {
            a += 1;
        }
        format!("{base}_{a}")
    }

    fn image(&mut self, local: &str, occurrence: u32, id: Option<ObjectId>, dict: &Dictionary, res: &Dictionary, ctm: Affine) {
        let doc = self.doc;
        let opts = self.opts;
        let int = |k: &[u8]| dict.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok());
        let is_stencil = dict.get(b"ImageMask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()).unwrap_or(false);
        let bits = if is_stencil { 1 } else { int(b"BitsPerComponent").unwrap_or(8) as u8 };
        let bitmap = bits == 1;
        let cs: Option<ColorSpaceInfo> = if is_stencil {
            Some(ColorSpaceInfo { name: "DeviceGray".into(), components: 1, indexed: None })
        } else {
            dict.get(b"ColorSpace").ok().and_then(|o| colorspace::read(doc, o, Some(res), 0))
        };

        self.out.images_seen += 1;
        if bitmap {
            self.out.bitmaps_seen += 1;
        } else {
            // Color / multi-channel / spot / palette images (> 1 bit) are never touched, even with "grayscale" on.
            if !colorspace::safe_for_device_gray(cs.as_ref(), false) {
                if let Some(id) = id {
                    self.out.untouched_xobjects.insert(id);
                }
                return;
            }
            self.out.grayscale_seen += 1;
            // Java rule: images with more than 1 bit are skipped unless "grayscale" is on.
            if !opts.grayscale {
                if let Some(id) = id {
                    self.out.untouched_xobjects.insert(id);
                }
                return;
            }
        }

        let filters = super::extract::filters(doc, dict);

        let pixel_width = int(b"Width").unwrap_or(0).unsigned_abs() as u32;
        let pixel_height = int(b"Height").unwrap_or(0).unsigned_abs() as u32;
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

        // ── decisions (Java PrintImageLocations.processImage) ──
        let (correct, target_res_x, target_res_y) =
            target_image_dpi(res_x, res_y, rotation, opts.res_x, opts.res_y);
        let should_remove = opts.remove_outside_trim && mostly_outside_trim(self.trim.as_ref(), &Rect::placed(ctm));
        let needs_resize = opts.enable_resize && !should_remove && !correct;
        let has_mask = !is_stencil && dict.get(b"Mask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null));
        let has_smask_matte = dict
            .get(b"SMask")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_stream().ok())
            .is_some_and(|s| s.dict.has(b"Matte"));
        let cs_safe_for_dg = !has_mask && !has_smask_matte && colorspace::safe_for_device_gray(cs.as_ref(), bitmap);
        let ink_is_black = if is_stencil {
            true // the real fill is in the content stream; checked when writing (step 6)
        } else if bitmap {
            colorspace::bitmap_ink_is_black(cs.as_ref())
        } else {
            cs_safe_for_dg
        };
        let needs_black_change = !has_mask && (opts.lighten_solid_blacks || opts.rewrite_black) && !should_remove && bitmap && ink_is_black;
        let needs_device_gray = opts.device_gray && !should_remove && cs_safe_for_dg && ink_is_black;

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
        let Some(action) = action else {
            if bitmap {
                self.out.already_ok += 1;
            }
            if let Some(id) = id {
                self.out.untouched_xobjects.insert(id);
            }
            return;
        };

        // Image data the pipeline cannot decode yet (only matters if pixels must be read).
        let needs_pixels = matches!(action, Action::Resize | Action::LightenOnly);
        let unsupported = if needs_pixels {
            super::extract::unsupported_pixel_format(doc, dict, bitmap, is_stencil, bits, cs.as_ref())
        } else {
            None
        };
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
            cs_safe_for_dg,
            needs_resize,
            needs_black_change,
            should_remove,
            needs_device_gray,
            action,
            unsupported,
            matrix_chain,
            resolved_cs: cs,
            color_resources,
        });
    }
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
    fn mostly_outside_threshold() {
        let trim = Rect::from_corners(0.0, 0.0, 100.0, 100.0);
        // 85 % outside
        assert!(mostly_outside_trim(Some(&trim), &Rect::from_corners(85.0, 0.0, 185.0, 100.0)));
        // 50 % outside
        assert!(!mostly_outside_trim(Some(&trim), &Rect::from_corners(50.0, 0.0, 150.0, 100.0)));
        assert!(!mostly_outside_trim(None, &Rect::from_corners(500.0, 0.0, 600.0, 100.0)));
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
}
