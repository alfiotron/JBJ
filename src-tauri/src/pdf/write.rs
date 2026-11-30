//! Writing back into the PDF: new image XObjects and rewritten content streams
//! (Java: `updateOwnerResources`, `replaceSingleImage`, `removeImageBlockByOccurrence`,
//! `computeReplacementLocalMatrixFromChain`, `ImageProperties.createImageXObjectFrom*`).
//!
//! Differences from the Java tool, all for robustness:
//! - a replaced image is drawn as `q <M> cm /New Do Q` in place of its `Do`, where `M` takes
//!   the CTM in force at the `Do` to the final placement. This gives the same placement as
//!   the Java "replace the nearest cm" approach, also when the block has several `cm`.
//! - a removed image loses only its `Do` (the Java removed the surrounding q…Q block).
//! - an old resource is removed only when nothing in the stream still draws it.
//! - inherited or shared /Resources are copied into the owner before changing them.

use super::color::{self, Fill, FillChange};
use super::content::{self, Op, Tok};
use super::geom::Affine;
use super::scan::inherit_subdict;
use crate::imaging::tiff::Bitmap;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
}

/// The name stored under `key`, also when it is an indirect object (`/Subtype 12 0 R`).
fn name_entry<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    d.get(key).ok().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok())
}

/// Lossless zlib at the default level: used for image samples, which can be tens of MB
/// at 1200–1625 dpi, where the highest level costs 2–4× the time for a few % less.
pub fn flate(data: &[u8]) -> Vec<u8> {
    flate_level(data, flate2::Compression::default())
}

fn flate_level(data: &[u8], level: flate2::Compression) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::with_capacity(data.len() / 4), level);
    e.write_all(data).expect("in-memory zlib");
    e.finish().expect("in-memory zlib")
}

/// The resized samples as a new image XObject that keeps the original's color space,
/// /Decode, /ImageMask, /Intent… Compression: the smaller of CCITT G4 and Flate
/// (the Java tool used G4, or Flate after blue-noise lightening).
pub fn bitmap_xobject(original: &Dictionary, bm: &Bitmap) -> Stream {
    bitmap_xobject_checked(original, bm, None).0
}

/// [`bitmap_xobject`] whose G4 attempt stops when `cancel` is set (Flate is kept; the job
/// notices the cancel right after). The flag is true when a G4 encoding failed its round trip
/// and Flate was used instead (worth a line in the log: it means an encoder bug).
pub fn bitmap_xobject_checked(original: &Dictionary, bm: &Bitmap, cancel: Option<&std::sync::atomic::AtomicBool>) -> (Stream, bool) {
    let mut d = Dictionary::new();
    for (k, v) in original.iter() {
        if !matches!(k.as_slice(), b"Length" | b"Filter" | b"DecodeParms" | b"DP" | b"F" | b"Width" | b"Height" | b"BitsPerComponent" | b"SMask" | b"Metadata") {
            d.set(k.clone(), v.clone());
        }
    }
    d.set("Type", "XObject");
    d.set("Subtype", "Image");
    d.set("Width", bm.width as i64);
    d.set("Height", bm.height as i64);
    if !matches!(original.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()), Some(true)) {
        d.set("BitsPerComponent", 1);
    }
    let fl = flate(&bm.data);
    // G4 only when smaller than Flate (it stops as soon as it is not) and only when an
    // independent decoder gives back exactly these pixels: an encoder slip falls back to
    // Flate instead of reaching the press
    let g4 = crate::imaging::g4::encode_within(bm, fl.len(), cancel);
    let g4_ok = g4.as_ref().map(|g| crate::imaging::g4::decodes_to(g, bm));
    let data = match (g4, g4_ok) {
        (Some(g4), Some(true)) => {
            d.set("Filter", "CCITTFaxDecode");
            d.set("DecodeParms", dictionary! { "K" => -1, "Columns" => bm.width as i64, "Rows" => bm.height as i64 });
            g4
        }
        _ => {
            d.set("Filter", "FlateDecode");
            fl
        }
    };
    (Stream::new(d, data).with_compression(false), g4_ok == Some(false))
}

/// A stencil mask (painted with the current fill) from a logical black/white image.
pub fn mask_xobject(black: &[bool], width: u32, height: u32) -> Stream {
    // ImageMask with default /Decode [0 1]: sample 0 paints → black must be bit 0 (BlackIsZero)
    let bm = Bitmap::from_bools(black, width, height, 1);
    let d = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => width as i64, "Height" => height as i64, "ImageMask" => true };
    bitmap_xobject(&d, &bm)
}

/// An 8-bit gray image XObject (Flate).
pub fn gray_xobject(width: u32, height: u32, pixels: &[u8], colorspace: Option<Object>) -> Stream {
    let d = dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => width as i64, "Height" => height as i64,
        "BitsPerComponent" => 8, "ColorSpace" => colorspace.unwrap_or_else(|| Object::Name(b"DeviceGray".to_vec())),
        "Filter" => "FlateDecode",
    };
    Stream::new(d, flate(pixels)).with_compression(false)
}

/// Final placement of a replaced image (Java `computeReplacementLocalMatrixFromChain`):
/// axis-aligned, centred on the old placement, sized from the new pixels at the printer
/// resolution, keeping mirroring. Rotation is already in the pixels.
pub fn canonical_placement(old_ctm: Affine, new_w: u32, new_h: u32, res_x: f64, res_y: f64, reflection_x: bool, reflection_y: bool) -> Affine {
    let b = super::geom::Rect::placed(old_ctm);
    let (cx, cy) = ((b.min_x + b.max_x) * 0.5, (b.min_y + b.max_y) * 0.5);
    let w = new_w as f64 / (res_x / 72.0);
    let h = new_h as f64 / (res_y / 72.0);
    let a = if reflection_y { -w.abs() } else { w.abs() };
    let d = if reflection_x { -h.abs() } else { h.abs() };
    let tx = if reflection_y { cx + w.abs() * 0.5 } else { cx - a * 0.5 };
    let ty = if reflection_x { cy + h.abs() * 0.5 } else { cy - d * 0.5 };
    Affine::new(a, 0.0, 0.0, d, tx, ty)
}

/// What to do with one `Do` of an owner stream.
#[derive(Clone, Debug)]
pub enum EditKind {
    Remove,
    Replace {
        new_name: String,
        /// Matrix applied after the CTM in force at the Do.
        local: Affine,
        /// Drawn first (grayscale residue), with the original CTM in force before `local`.
        under: Option<String>,
        /// Set mask fill operator before drawing (e.g. `"0 g"` or `"0 0 0 0.8 k"` for grayscale split masks).
        mask_fill: Option<String>,
        /// Black level / DeviceGray change of the fill (replaced stencil masks).
        fill: Option<FillChange>,
        /// Clip to the original image rectangle (the unit square under the CTM at the `Do`).
        /// Set for rotated draws: the new upright image covers the bounding box of the rotated
        /// one, and its corner padding must not paint (opaque white or spot ink) outside it.
        clip_to_source: bool,
    },
    /// Only the fill of a stencil mask changes; the image stays.
    Fill(FillChange),
    /// Replace only the XObject name of this draw (e.g. a colour-adjusted clone of a shared image).
    SwapName { new_name: String },
    /// Replace every `scn` / `SCN` use of a Pattern resource name with `new_name`.
    SwapPattern { new_name: String },
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub name: String,
    pub occurrence: u32,
    pub kind: EditKind,
}

/// Stencil fills actually rewritten in a content stream (`color::fill_ops` returned `Some`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RewriteStats {
    pub fill_recolored: usize,
    pub fill_device_gray: usize,
}

impl RewriteStats {
    fn count_fill(&mut self, change: FillChange) {
        match change {
            FillChange::Recolor(_) => self.fill_recolored += 1,
            FillChange::DeviceGray(_) => self.fill_device_gray += 1,
        }
    }
}

/// Applies the edits to a content stream; every edit must find its `Do` (else the PDF would
/// keep a reference to a removed resource), so a missing one is an error.
pub fn rewrite_content(content: &[u8], edits: &[Edit]) -> Result<Vec<u8>, String> {
    rewrite_content_counted(content, edits, &Fill::default(), &color::builtin_space).map(|(bytes, _)| bytes)
}

/// Like `rewrite_content`, also returning how many stencil fills were actually rewritten.
pub fn rewrite_content_counted(
    content: &[u8],
    edits: &[Edit],
    initial_fill: &Fill,
    space_of: &dyn Fn(&[u8]) -> color::Space,
) -> Result<(Vec<u8>, RewriteStats), String> {
    rewrite_content_counted_with_doc(content, edits, initial_fill, space_of, &|_| None, None)
}

/// Like `rewrite_content_counted`, tracking ExtGState overprint and resolving inline `/CS`
/// against `doc_res`. Only the edited `/Name Do` pairs change: every other byte is copied as-is.
pub fn rewrite_content_counted_with_doc(
    content: &[u8],
    edits: &[Edit],
    initial_fill: &Fill,
    space_of: &dyn Fn(&[u8]) -> color::Space,
    overprint_of: &dyn Fn(&[u8]) -> Option<bool>,
    doc_res: Option<(&Document, Option<&Dictionary>)>,
) -> Result<(Vec<u8>, RewriteStats), String> {
    let ops = match doc_res {
        Some((doc, res)) => content::ops_with_resources(content, doc, res),
        None => content::ops(content),
    }
    .map_err(|e| format!("content stream: {e}"))?;
    let do_name = |o: &Op| -> Option<Vec<u8>> {
        match o.operands.last() {
            Some(Tok::Name(n)) => Some(n.clone()),
            _ => None,
        }
    };

    let mut by_key: HashMap<(String, u32), &Edit> = HashMap::new();
    let mut pat_edits: HashMap<&str, &str> = HashMap::new();
    for e in edits {
        match &e.kind {
            EditKind::SwapPattern { new_name } => {
                // one owner stream picks one variant per pattern name (pattern space does not
                // depend on the CTM at `scn`); two different targets for one name cannot be written
                if let Some(prev) = pat_edits.insert(&e.name, new_name) {
                    if prev != new_name.as_str() {
                        return Err(format!("pattern /{} needs two different variants in one content stream", e.name));
                    }
                }
            }
            _ => {
                by_key.insert((e.name.clone(), e.occurrence), e);
            }
        }
    }
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut raw_of: HashMap<String, Vec<u8>> = HashMap::new();
    let mut applied = 0usize;
    let mut applied_pats: HashSet<String> = HashSet::new();
    let mut stats = RewriteStats::default();
    let mut out: Vec<u8> = Vec::with_capacity(content.len() + edits.len() * 64);
    let mut cursor = 0usize;
    // non-stroking fill + overprint state in force, with the q/Q stack
    let mut fill = initial_fill.clone();
    let mut fill_stack: Vec<Fill> = Vec::new();
    for op in &ops {
        match op.operator.as_slice() {
            b"q" => fill_stack.push(fill.clone()),
            b"Q" => fill = fill_stack.pop().unwrap_or_else(|| fill.clone()),
            b"g" | b"rg" | b"k" | b"cs" | b"sc" | b"gs" => {
                color::track_tok(&mut fill, &op.operator, &op.operands, space_of, overprint_of);
            }
            b"scn" | b"SCN" => {
                if op.operator == b"scn" {
                    color::track_tok(&mut fill, &op.operator, &op.operands, space_of, overprint_of);
                }
                if !pat_edits.is_empty() {
                    if let (Some(Tok::Name(raw_name)), Some(&name_start)) = (op.operands.last(), op.operand_starts.last()) {
                        let name = String::from_utf8_lossy(raw_name);
                        if let Some(&new_name) = pat_edits.get(name.as_ref()) {
                            applied_pats.insert(name.into_owned());
                            let op_txt = if op.operator == b"scn" { "scn" } else { "SCN" };
                            let text = format!("{} {op_txt}", content::encode_name(new_name.as_bytes()));
                            out.extend_from_slice(&content[cursor..name_start]);
                            out.push(b' ');
                            out.extend_from_slice(text.as_bytes());
                            out.push(b' ');
                            cursor = op.end;
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        if op.operator != b"Do" {
            continue;
        }
        let (Some(raw_name), Some(&name_start)) = (do_name(op), op.operand_starts.last()) else { continue };
        let name = String::from_utf8_lossy(&raw_name).into_owned();
        // names are matched as text: two non-UTF-8 names that read the same would be confused
        if std::str::from_utf8(&raw_name).is_err() {
            let first = raw_of.entry(name.clone()).or_insert_with(|| raw_name.clone());
            if *first != raw_name && edits.iter().any(|e| e.name == name) {
                return Err(format!("two different XObject names read as /{name}: not rewritten"));
            }
        }
        let occ = seen.entry(name.clone()).or_insert(0);
        let key = (name, *occ);
        *occ += 1;
        let Some(edit) = by_key.get(&key) else { continue };
        applied += 1;
        let original = &content[name_start..op.end];
        let replacement: Option<String> = match &edit.kind {
            EditKind::Remove => Some(String::new()),
            EditKind::Fill(change) => {
                if let Some(fill_ops) = color::fill_ops(&fill, *change) {
                    stats.count_fill(*change);
                    let set: Vec<String> = fill_ops.iter().map(content::op_text).collect();
                    // the original `/Name Do` bytes are kept verbatim (names need not be UTF-8)
                    out.extend_from_slice(&content[cursor..name_start]);
                    out.extend_from_slice(format!(" q {} ", set.join(" ")).as_bytes());
                    out.extend_from_slice(original);
                    out.extend_from_slice(b" Q ");
                    cursor = op.end;
                }
                None
            }
            EditKind::SwapName { new_name } => Some(format!("{} Do", content::encode_name(new_name.as_bytes()))),
            EditKind::SwapPattern { .. } => unreachable!(),
            EditKind::Replace { new_name, local, under, mask_fill, fill: fill_change, clip_to_source } => {
                let mut parts: Vec<String> = vec!["q".into()];
                if *clip_to_source {
                    parts.push("0 0 1 1 re W n".into());
                }
                if let Some(u) = under {
                    parts.push(format!("{} Do", content::encode_name(u.as_bytes())));
                }
                let m: Vec<String> = local.to_array().iter().map(|&v| content::fmt_num(v)).collect();
                parts.push(format!("{} cm", m.join(" ")));
                if let Some(mf) = mask_fill {
                    parts.push(mf.clone());
                }
                if let Some(ch) = fill_change {
                    if let Some(fill_ops) = color::fill_ops(&fill, *ch) {
                        stats.count_fill(*ch);
                        parts.extend(fill_ops.iter().map(content::op_text));
                    }
                }
                parts.push(format!("{} Do", content::encode_name(new_name.as_bytes())));
                parts.push("Q".into());
                Some(parts.join(" "))
            }
        };
        if let Some(text) = replacement {
            out.extend_from_slice(&content[cursor..name_start]);
            // white space on both sides: the neighbours may be operators or numbers
            out.push(b' ');
            out.extend_from_slice(text.as_bytes());
            out.push(b' ');
            cursor = op.end;
        }
    }
    if applied != by_key.len() || applied_pats.len() != pat_edits.len() {
        let missing = by_key.len() - applied + (pat_edits.len() - applied_pats.len());
        let expected = by_key.len() + pat_edits.len();
        return Err(format!("{missing} of {expected} image draws not found in the content stream"));
    }
    out.extend_from_slice(&content[cursor..]);
    Ok((out, stats))
}

/// Names still drawn by a content stream.
pub fn drawn_names(content: &[u8]) -> HashSet<String> {
    content::ops(content).map(|ops| do_names_ops(&ops)).unwrap_or_default()
}

/// Pattern names picked by `scn` / `SCN` operators in a content stream.
pub fn pattern_names(content: &[u8]) -> HashSet<String> {
    content::ops(content)
        .map(|ops| {
            uses_ops(&ops)
                .into_iter()
                .filter(|(u, _)| *u == Use::Pattern)
                .map(|(_, n)| String::from_utf8_lossy(&n).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Names drawn by the `Do` operators of parsed operations.
fn do_names_ops(ops: &[Op]) -> HashSet<String> {
    ops.iter()
        .filter(|o| o.operator == b"Do")
        .filter_map(|o| o.operands.last().and_then(|x| x.as_name()))
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect()
}

/// Where an owner's content and resources live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OwnerRef {
    Page(ObjectId),
    Form(ObjectId),
}

/// The owner's resources as an owned dictionary (inherited / referenced / missing ones are
/// resolved and copied; `fallback` is used for forms that have none or inherit entries).
fn resolved_resources(doc: &Document, owner: OwnerRef, fallback: Option<&Dictionary>) -> Dictionary {
    let mut res = match owner {
        OwnerRef::Page(id) => {
            let mut base = doc
                .get_page_resources(id)
                .ok()
                .and_then(|(d, ids)| {
                    let skip = usize::from(d.is_none());
                    let mut out = d.cloned().or_else(|| ids.first().and_then(|i| doc.get_dictionary(*i).ok()).cloned())?;
                    for anc_id in ids.iter().skip(skip) {
                        if let Ok(anc) = doc.get_dictionary(*anc_id) {
                            inherit_subdict(doc, anc, &mut out, b"ColorSpace");
                            inherit_subdict(doc, anc, &mut out, b"ExtGState");
                            inherit_subdict(doc, anc, &mut out, b"Pattern");
                            inherit_subdict(doc, anc, &mut out, b"Font");
                        }
                    }
                    Some(out)
                });
            if let Some(ref mut r) = base {
                let mut cur = doc.get_dictionary(id).ok().and_then(|d| d.get(b"Parent").ok()).and_then(|o| o.as_reference().ok());
                let mut guard = HashSet::new();
                for _ in 0..64 {
                    let Some(pid) = cur else { break };
                    if !guard.insert(pid) {
                        break;
                    }
                    let Ok(node) = doc.get_dictionary(pid) else { break };
                    if let Some(anc_res) = node.get(b"Resources").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()) {
                        inherit_subdict(doc, anc_res, r, b"ColorSpace");
                        inherit_subdict(doc, anc_res, r, b"ExtGState");
                        inherit_subdict(doc, anc_res, r, b"Pattern");
                        inherit_subdict(doc, anc_res, r, b"Font");
                    }
                    cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
                }
            }
            base
        }
        OwnerRef::Form(id) => {
            let mut own = doc
                .get_object(id)
                .ok()
                .and_then(|o| o.as_stream().ok())
                .and_then(|s| s.dict.get(b"Resources").ok())
                .map(|r| deref(doc, r))
                .and_then(|r| r.as_dict().ok())
                .cloned();
            if let (Some(ref mut r), Some(fb)) = (&mut own, fallback) {
                inherit_subdict(doc, fb, r, b"ColorSpace");
                inherit_subdict(doc, fb, r, b"ExtGState");
                inherit_subdict(doc, fb, r, b"Pattern");
                inherit_subdict(doc, fb, r, b"Font");
            }
            own
        }
    }
    .or_else(|| fallback.cloned())
    .unwrap_or_default();
    let xo = res.get(b"XObject").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    res.set("XObject", Object::Dictionary(xo));
    res
}

/// Current content of an owner (strictly decoded).
pub fn owner_content(doc: &Document, owner: OwnerRef) -> Result<Vec<u8>, String> {
    match owner {
        OwnerRef::Page(id) => content::page_bytes(doc, id),
        OwnerRef::Form(id) => {
            let s = doc.get_object(id).and_then(|o| o.as_stream()).map_err(|e| e.to_string())?;
            content::stream_bytes(doc, s)
        }
    }
}

/// Picks a resource name not used in `xobjects`.
pub fn free_name(xobjects: &Dictionary, base: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let mut n = 1;
    loop {
        let candidate = format!("JBJ_{clean}_{n}");
        if !xobjects.has(candidate.as_bytes()) && taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// New streams / pre-added XObject & Pattern refs to attach to an owner, keyed by the name
/// they will have in its resources.
pub struct OwnerChanges {
    pub owner: OwnerRef,
    pub new_xobjects: Vec<(String, Stream)>,
    pub new_xobject_refs: Vec<(String, ObjectId)>,
    pub new_pattern_refs: Vec<(String, ObjectId)>,
    pub edits: Vec<Edit>,
    /// Resources to use if the owner (a form) has none of its own.
    pub fallback_resources: Option<Dictionary>,
    /// Fill in force when the owner's stream starts (a form inherits its caller's).
    pub initial_fill: Fill,
}

/// A rewritten content stream, Flate-compressed (highest level: content streams are small
/// text) unless that would not make it smaller.
pub fn content_stream(content: Vec<u8>) -> Stream {
    let packed = flate_level(&content, flate2::Compression::best());
    if packed.len() + b"/Filter/FlateDecode".len() < content.len() {
        let mut d = Dictionary::new();
        d.set("Filter", "FlateDecode");
        Stream::new(d, packed).with_compression(false)
    } else {
        Stream::new(Dictionary::new(), content).with_compression(false)
    }
}

fn is_pattern_stream(doc: &Document, s: &Stream) -> bool {
    s.dict.get(b"PatternType").ok().map(|p| deref(doc, p)).and_then(|p| p.as_i64().ok()) == Some(1)
}

/// True when any page has annotations or the document defines a Type 3 font or ExtGState soft
/// mask that might paint an Image XObject outside the main page/form/pattern walk.
pub fn has_implicit_drawers(doc: &Document) -> bool {
    for page in doc.get_pages().into_values() {
        if let Ok(annots) = doc.get_dictionary(page).and_then(|d| d.get(b"Annots")) {
            match deref(doc, annots) {
                Object::Array(a) if a.is_empty() => {}
                _ => return true,
            }
        }
    }
    doc.objects.values().any(|o| match o {
        Object::Dictionary(d) => {
            name_entry(doc, d, b"Subtype") == Some(b"Type3")
                || d.get(b"SMask")
                    .ok()
                    .map(|m| deref(doc, m))
                    .and_then(|m| m.as_dict().ok())
                    .is_some_and(|m| m.has(b"G"))
        }
        _ => false,
    })
}

/// True when any implicit drawer (annotation `/AP`, `ExtGState` `/SMask /G`, or `Type3` font)
/// references `form_id` (directly or through nested Forms / Patterns).
pub fn form_has_implicit_referrers(doc: &Document, form_id: ObjectId) -> bool {
    if !has_implicit_drawers(doc) {
        return false;
    }
    fn dict_refs_id(doc: &Document, o: &Object, target: ObjectId, depth: u8, seen: &mut HashSet<ObjectId>) -> bool {
        if depth > MAX_NESTING as u8 {
            return false;
        }
        match o {
            Object::Reference(r) if *r == target => true,
            Object::Reference(r) if seen.insert(*r) => match doc.get_object(*r) {
                Ok(Object::Dictionary(d)) => d.iter().any(|(_, v)| dict_refs_id(doc, v, target, depth + 1, seen)),
                Ok(Object::Array(a)) => a.iter().any(|v| dict_refs_id(doc, v, target, depth + 1, seen)),
                Ok(Object::Stream(s)) if name_entry(doc, &s.dict, b"Subtype") == Some(b"Form") || is_pattern_stream(doc, s) => s
                    .dict
                    .get(b"Resources")
                    .ok()
                    .is_some_and(|res| dict_refs_id(doc, res, target, depth + 1, seen)),
                _ => false,
            },
            Object::Array(a) => a.iter().any(|v| dict_refs_id(doc, v, target, depth + 1, seen)),
            Object::Dictionary(d) => d.iter().any(|(_, v)| dict_refs_id(doc, v, target, depth + 1, seen)),
            _ => false,
        }
    }
    let refs_form = |o: &Object| dict_refs_id(doc, o, form_id, 0, &mut HashSet::new());
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let page_res_refs = |res_tuple: (Option<&Dictionary>, Vec<ObjectId>)| {
        let (d, ids) = res_tuple;
        d.is_some_and(|dict| dict.iter().any(|(_, v)| refs_form(v)))
            || ids.iter().any(|pid| doc.get_dictionary(*pid).ok().is_some_and(|dict| dict.iter().any(|(_, v)| refs_form(v))))
    };
    let any_page_res_refs = || page_ids.iter().any(|&p| doc.get_page_resources(p).ok().is_some_and(&page_res_refs));

    for &page in &page_ids {
        let Some(aps) = appearance_streams(doc, page) else {
            return true;
        };
        if aps.contains(&form_id) {
            return true;
        }
        for ap_id in aps {
            if let Ok(ap) = doc.get_object(ap_id).and_then(|o| o.as_stream()) {
                if let Ok(r) = ap.dict.get(b"Resources") {
                    if refs_form(r) {
                        return true;
                    }
                } else if doc.get_page_resources(page).ok().is_some_and(&page_res_refs) {
                    return true;
                }
            }
        }
    }

    for obj in doc.objects.values() {
        if let Object::Dictionary(d) = obj {
            if d.get(b"SMask")
                .ok()
                .map(|m| deref(doc, m))
                .and_then(|m| m.as_dict().ok())
                .and_then(|m| m.get(b"G").ok())
                .is_some_and(refs_form)
            {
                return true;
            }
            if name_entry(doc, d, b"Subtype") == Some(b"Type3") {
                if let Ok(r) = d.get(b"Resources") {
                    if refs_form(r) {
                        return true;
                    }
                } else if any_page_res_refs() {
                    return true;
                }
            }
        }
    }
    false
}

/// True when any non-Form, non-Pattern stream dictionary (e.g. another image's `/SMask`, `/Mask`,
/// or `/Alternates`) references `id`.
pub fn xobject_has_non_resource_referrers(doc: &Document, id: ObjectId) -> bool {
    fn has_ref(o: &Object, target: ObjectId, depth: u8) -> bool {
        if depth > 4 {
            return false;
        }
        match o {
            Object::Reference(r) if *r == target => true,
            Object::Array(a) => a.iter().any(|x| has_ref(x, target, depth + 1)),
            Object::Dictionary(d) => d.iter().any(|(_, x)| has_ref(x, target, depth + 1)),
            _ => false,
        }
    }
    for (&oid, obj) in &doc.objects {
        if oid == id {
            continue;
        }
        let Ok(s) = obj.as_stream() else { continue };
        if name_entry(doc, &s.dict, b"Subtype") == Some(b"Form")
            || s.dict.get(b"PatternType").ok().map(|p| deref(doc, p)).and_then(|p| p.as_i64().ok()) == Some(1)
        {
            continue;
        }
        for (k, v) in s.dict.iter() {
            let check = if matches!(k.as_slice(), b"SMask" | b"Mask" | b"Alternates") {
                if matches!(v, Object::Reference(r) if *r == id) {
                    return true;
                }
                deref(doc, v)
            } else {
                v
            };
            if has_ref(check, id, 0) {
                return true;
            }
        }
    }
    false
}

/// Drops every object nothing reachable from the trailer refers to any more: the images
/// that were replaced or removed, superseded content streams, stale object-stream copies.
/// Objects still used anywhere (shared images, untouched streams) are kept as they are.
///
/// Before that, shared page resources stop naming the replaced / removed images (`touched`)
/// that none of their pages draws any more, else the old samples would stay reachable:
/// - a `/Pages` node whose `/Resources` no page inherits any more (every page below it now
///   has its own, copied by `apply_owner`) loses that entry;
/// - inherited resources, and an indirect `/Resources` dictionary that only pages point to,
///   lose the touched images none of those pages draws.
///
/// Only touched images are ever dropped. Names drawn without a `Do` in the page content, by
/// the forms and Type 3 fonts (also selected with `gs`) the pages really invoke, count as
/// drawn (see `drawn_from`); a group of resources is left as it is when one of those streams
/// or a page content is unreadable or nested too deep, or when a referrer is not one of the
/// pages (forms, annotations…). Groups that name no touched image are not read at all.
/// Forms whose own resources name a touched image they do not draw lose that name too.
pub fn prune_unused(
    doc: &mut Document,
    touched: &HashSet<ObjectId>,
    untouched_pages: &HashSet<ObjectId>,
    untouched_forms: &HashSet<ObjectId>,
) -> usize {
    drop_dead_shared_resources(doc, touched, untouched_pages, untouched_forms);
    doc.prune_objects().len()
}

/// Where a page's resources come from, when other pages may share them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum ResHolder {
    /// `/Resources` inherited from this `/Pages` node.
    Node(ObjectId),
    /// `/Resources n 0 R` in the page dictionary itself.
    Indirect(ObjectId),
    /// `/Resources << … >>` written directly in this page dictionary.
    Direct(ObjectId),
}

/// Ids every object refers to (for "who else uses this dictionary").
fn referrers(doc: &Document) -> HashMap<ObjectId, HashSet<ObjectId>> {
    fn walk(o: &Object, from: ObjectId, out: &mut HashMap<ObjectId, HashSet<ObjectId>>) {
        match o {
            Object::Reference(id) => {
                out.entry(*id).or_default().insert(from);
            }
            Object::Array(a) => a.iter().for_each(|x| walk(x, from, out)),
            Object::Dictionary(d) => d.iter().for_each(|(_, x)| walk(x, from, out)),
            Object::Stream(s) => s.dict.iter().for_each(|(_, x)| walk(x, from, out)),
            _ => {}
        }
    }
    let mut out = HashMap::new();
    for (id, o) in &doc.objects {
        walk(o, *id, &mut out);
    }
    out
}

/// How a content stream picks a resource by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// `/Name Do` (XObject)
    Do,
    /// `/Name size Tf` (Font)
    Tf,
    /// `/Name gs` (ExtGState, which may select a font or a soft mask)
    Gs,
    /// `/Name scn` / `/Name SCN` (Pattern)
    Pattern,
}

type Uses = std::rc::Rc<[(Use, Vec<u8>)]>;

/// The resource names parsed operations pick (`Do`, `Tf`, `gs`, `scn`/`SCN`), in order.
fn uses_ops(ops: &[Op]) -> Vec<(Use, Vec<u8>)> {
    ops.iter()
        .filter_map(|o| {
            let u = match o.operator.as_slice() {
                b"Do" => Use::Do,
                b"Tf" => Use::Tf,
                b"gs" => Use::Gs,
                b"scn" | b"SCN" => {
                    return o.operands.last().and_then(|x| x.as_name()).map(|n| (Use::Pattern, n.to_vec()));
                }
                _ => return None,
            };
            o.operands.first().and_then(|x| x.as_name()).map(|n| (u, n.to_vec()))
        })
        .collect()
}

/// Deepest chain of forms / Type 3 glyphs followed (as in the scan); past it every name is kept.
const MAX_NESTING: usize = 24;

/// Content streams (forms, Type 3 glyphs) already decoded, by object id: shared forms and
/// fonts are read once per job, not once per page. `None` = unreadable.
#[derive(Default)]
pub struct DrawCache {
    uses: HashMap<ObjectId, Option<Uses>>,
}

impl DrawCache {
    fn get(&mut self, doc: &Document, id: ObjectId, fallback_res: Option<&Dictionary>) -> Option<Uses> {
        self.uses
            .entry(id)
            .or_insert_with(|| {
                let s = doc.get_object(id).ok()?.as_stream().ok()?;
                let data = content::stream_bytes(doc, s).ok()?;
                let own_res = s.dict.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok());
                content::ops_with_resources(&data, doc, own_res.or(fallback_res))
                    .ok()
                    .map(|ops| uses_ops(&ops).into())
            })
            .clone()
    }

    /// Forgets a stream whose content was rewritten.
    fn forget(&mut self, id: ObjectId) {
        self.uses.remove(&id);
    }
}

/// Names of `res`'s XObjects that are drawn, starting from the content that uses `res`
/// (`top`): its own `Do`s, plus what the streams it really invokes draw from `res` at any
/// depth: forms (`Do`), Type 3 glyphs (fonts selected with `Tf` or with the `/Font` of a
/// `gs`), soft-mask groups (`/SMask /G` of a `gs`) and tiling patterns (`scn` / `SCN`).
/// Streams without `/Resources` take every name from `res`, and a name missing from a
/// stream's own `/Resources` is also looked up in `res` (as viewers do). Resources merely
/// listed but never invoked do not count. Iterative: each stream is visited once per
/// resources dictionary it is read with (a glyph procedure shared by two fonts, one with its
/// own resources and one without, is visited for both), and each font's glyphs are queued
/// once. `None` (keep every name) when such a stream is unreadable or nested deeper than
/// `MAX_NESTING`.
///
/// `extra` are more form-like streams painted with `res` as fallback resources (the
/// appearance streams of a page's annotations, see `appearance_streams`).
fn drawn_from(doc: &Document, res: &Dictionary, top: Vec<(Use, Vec<u8>)>, extra: &[ObjectId], cache: &mut DrawCache) -> Option<HashSet<String>> {
    fn own_resources<'a>(doc: &'a Document, d: &'a Dictionary) -> Option<&'a Dictionary> {
        d.get(b"Resources").ok().map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok())
    }
    fn lookup<'a>(doc: &'a Document, res: &'a Dictionary, u: Use, name: &[u8]) -> Option<&'a Object> {
        let key: &[u8] = match u {
            Use::Do => b"XObject",
            Use::Tf => b"Font",
            Use::Gs => b"ExtGState",
            Use::Pattern => b"Pattern",
        };
        let sub = res.get(key).ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok())?;
        sub.get(name).ok()
    }
    /// A content stream to read, with the resources it is read with (`None` = only `res`).
    type Visit<'a> = (ObjectId, Option<&'a Dictionary>);
    /// Identity of a visit: the stream and the address of its resources dictionary (every
    /// dictionary is borrowed from `doc` or `res`, which do not change during the walk).
    fn key(v: &Visit) -> (ObjectId, usize) {
        (v.0, v.1.map_or(0, |d| d as *const Dictionary as usize))
    }
    /// A form-like stream (form XObject, soft-mask group, tiling pattern) to visit.
    fn stream<'a>(doc: &'a Document, o: &Object) -> Option<Visit<'a>> {
        let Object::Reference(id) = o else { return None };
        let s = doc.get_object(*id).and_then(|o| o.as_stream()).ok()?;
        Some((*id, own_resources(doc, &s.dict)))
    }
    let mut out = HashSet::new();
    let mut seen: HashSet<(ObjectId, usize)> = HashSet::new();
    // Type 3 fonts whose glyphs are already queued (by dictionary address)
    let mut fonts: HashSet<usize> = HashSet::new();
    // (names picked, the stream's own resources, nesting depth)
    let mut stack: Vec<(Uses, Option<&Dictionary>, usize)> = vec![(top.into(), None, 0)];
    for id in extra {
        let v = stream(doc, &Object::Reference(*id))?;
        if seen.insert(key(&v)) {
            stack.push((cache.get(doc, v.0, Some(res))?, v.1, 1));
        }
    }
    while let Some((ops, own, depth)) = stack.pop() {
        let mut next: Vec<Visit> = Vec::new();
        for (u, name) in ops.iter() {
            let target = match own.and_then(|r| lookup(doc, r, *u, name)) {
                Some(t) => t,
                None => {
                    if *u == Use::Do {
                        out.insert(String::from_utf8_lossy(name).into_owned());
                    }
                    match lookup(doc, res, *u, name) {
                        Some(t) => t,
                        None => continue,
                    }
                }
            };
            let font: Option<&Object> = match u {
                Use::Do => {
                    let Object::Reference(id) = target else { continue };
                    let Ok(s) = doc.get_object(*id).and_then(|o| o.as_stream()) else { continue };
                    if name_entry(doc, &s.dict, b"Subtype") == Some(b"Form") {
                        next.extend(stream(doc, target));
                    }
                    None
                }
                // only tiling patterns (streams) have content
                Use::Pattern => {
                    next.extend(stream(doc, target));
                    None
                }
                Use::Tf => Some(target),
                Use::Gs => {
                    let Ok(g) = deref(doc, target).as_dict() else { continue };
                    // `/SMask << /G form … >>`: the mask group is painted too
                    if let Some(gr) = g.get(b"SMask").ok().map(|m| deref(doc, m)).and_then(|m| m.as_dict().ok()).and_then(|m| m.get(b"G").ok()) {
                        next.extend(stream(doc, gr));
                    }
                    // `/Font [font size]`
                    g.get(b"Font").ok().map(|f| deref(doc, f)).and_then(|f| f.as_array().ok()).and_then(|a| a.first())
                }
            };
            let Some(font) = font else { continue };
            let Ok(f) = deref(doc, font).as_dict() else { continue };
            if name_entry(doc, f, b"Subtype") != Some(b"Type3") {
                continue;
            }
            if !fonts.insert(f as *const Dictionary as usize) {
                continue;
            }
            let font_res = own_resources(doc, f);
            // a Type 3 font without glyph procedures: cannot tell what it draws
            let procs = f.get(b"CharProcs").ok().map(|p| deref(doc, p)).and_then(|p| p.as_dict().ok())?;
            for (_, g) in procs.iter() {
                let Object::Reference(id) = g else { return None };
                next.push((*id, font_res));
            }
        }
        for v in next {
            if !seen.insert(key(&v)) {
                continue;
            }
            if depth + 1 > MAX_NESTING {
                return None;
            }
            stack.push((cache.get(doc, v.0, Some(res))?, v.1, depth + 1));
        }
    }
    Some(out)
}

/// The appearance streams (`/AP` `/N`, `/R`, `/D`, each a stream or a dictionary of
/// appearance states) of the page's annotations. One without `/Resources` of its own may
/// take names from the page's resources, as some viewers do, so the names it draws must
/// stay. `None` when an appearance is not an indirect stream (cannot tell what it draws).
fn appearance_streams(doc: &Document, page: ObjectId) -> Option<Vec<ObjectId>> {
    let mut out = Vec::new();
    let Ok(annots) = doc.get_dictionary(page).and_then(|p| p.get(b"Annots")) else { return Some(out) };
    let Ok(annots) = deref(doc, annots).as_array() else { return Some(out) };
    for a in annots {
        let Ok(a) = deref(doc, a).as_dict() else { continue };
        let Ok(ap) = a.get(b"AP").map(|o| deref(doc, o)) else { continue };
        let ap = ap.as_dict().ok()?;
        for (_, v) in ap.iter() {
            let Object::Reference(id) = v else {
                // a direct sub-dictionary of appearance states
                for (_, s) in v.as_dict().ok()?.iter() {
                    let Object::Reference(id) = s else { return None };
                    out.push(*id);
                }
                continue;
            };
            match doc.get_object(*id).ok()? {
                Object::Stream(_) => out.push(*id),
                Object::Dictionary(states) => {
                    for (_, s) in states.iter() {
                        let Object::Reference(id) = s else { return None };
                        out.push(*id);
                    }
                }
                _ => return None,
            }
        }
    }
    Some(out)
}

/// The resources dictionary held by `holder` (resolved, cloned).
fn holder_resources(doc: &Document, holder: ResHolder) -> Option<Dictionary> {
    match holder {
        ResHolder::Node(id) => doc.get_dictionary(id).ok()?.get(b"Resources").ok().map(|r| deref(doc, r))?.as_dict().ok().cloned(),
        ResHolder::Indirect(id) => doc.get_dictionary(id).ok().cloned(),
        ResHolder::Direct(id) => doc.get_dictionary(id).ok()?.get(b"Resources").ok()?.as_dict().ok().cloned(),
    }
}

/// True when these resources name one of the `touched` images.
fn names_touched(doc: &Document, res: &Dictionary, touched: &HashSet<ObjectId>) -> bool {
    res.get(b"XObject")
        .ok()
        .map(|o| deref(doc, o))
        .and_then(|o| o.as_dict().ok())
        .is_some_and(|xo| xo.iter().any(|(_, v)| matches!(v, Object::Reference(r) if touched.contains(r))))
}

fn drop_dead_shared_resources(
    doc: &mut Document,
    touched: &HashSet<ObjectId>,
    untouched_pages: &HashSet<ObjectId>,
    untouched_forms: &HashSet<ObjectId>,
) {
    // nothing replaced or removed (e.g. only K value changes): nothing to drop, no scan
    if touched.is_empty() {
        return;
    }
    // holder → the pages using it (page content is read later, only where needed)
    let mut users: BTreeMap<ResHolder, Vec<ObjectId>> = BTreeMap::new();
    let mut nodes_with_res: BTreeSet<ObjectId> = BTreeSet::new();
    for page in doc.get_pages().into_values() {
        let Ok(page_dict) = doc.get_dictionary(page) else { continue };
        let mut holder = match page_dict.get(b"Resources") {
            Ok(Object::Reference(r)) => Some(ResHolder::Indirect(*r)),
            Ok(Object::Dictionary(_)) => Some(ResHolder::Direct(page)),
            Ok(_) => None,
            Err(_) => None,
        };
        let mut found = page_dict.has(b"Resources");
        let mut cur = page_dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        let mut guard = HashSet::new();
        while let Some(id) = cur {
            if !guard.insert(id) {
                break;
            }
            let Ok(node) = doc.get_dictionary(id) else { break };
            if node.has(b"Resources") {
                nodes_with_res.insert(id);
                if !found {
                    holder = Some(ResHolder::Node(id));
                    found = true;
                }
            }
            cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        if let Some(holder) = holder {
            users.entry(holder).or_default().push(page);
        }
    }
    // inherited resources no page uses any more, only when they still name a replaced /
    // removed image (other nodes stay as they are)
    for id in &nodes_with_res {
        if users.contains_key(&ResHolder::Node(*id)) {
            continue;
        }
        if holder_resources(doc, ResHolder::Node(*id)).is_some_and(|r| names_touched(doc, &r, touched)) {
            if let Ok(node) = doc.get_dictionary_mut(*id) {
                node.remove(b"Resources");
            }
        }
    }
    let mut refs: Option<HashMap<ObjectId, HashSet<ObjectId>>> = None;
    let mut cache = DrawCache::default();
    // (original indirect /XObject dictionary, names kept) → the trimmed copy, shared by every
    // holder that starts from the same dictionary and keeps the same names
    let mut trimmed: HashMap<(ObjectId, Vec<Vec<u8>>), ObjectId> = HashMap::new();
    for (holder, pages) in users {
        if pages.iter().any(|p| untouched_pages.contains(p)) {
            continue;
        }
        let Some(mut res) = holder_resources(doc, holder) else { continue };
        // resources that name no replaced / removed image: no content read at all
        if !names_touched(doc, &res, touched) {
            continue;
        }
        if let ResHolder::Indirect(id) = holder {
            // also used by something that is not one of these pages: leave it alone
            let refs = refs.get_or_insert_with(|| referrers(doc));
            if refs.get(&id).is_some_and(|from| from.iter().any(|f| !pages.contains(f))) {
                continue;
            }
        }
        // names the pages draw: directly, or through the forms / Type 3 glyphs they invoke
        let mut top = Vec::new();
        let mut extra = Vec::new();
        let mut readable = true;
        for page in &pages {
            // annotation appearances that may draw from these resources too
            let Some(ap) = appearance_streams(doc, *page) else {
                readable = false;
                break;
            };
            extra.extend(ap);
            let Ok(bytes) = content::page_bytes(doc, *page) else {
                readable = false;
                break;
            };
            match content::ops_with_resources(&bytes, doc, Some(&res)) {
                Ok(parsed) => top.extend(uses_ops(&parsed)),
                // unreadable content: keep everything these resources offer
                Err(_) => {
                    readable = false;
                    break;
                }
            }
        }
        if !readable {
            continue;
        }
        let Some(names) = drawn_from(doc, &res, top, &extra, &mut cache) else { continue };
        let Some(keep) = trimmed_xobjects(doc, &res, touched, &names) else { continue };
        // the trimmed XObject dictionary is a new copy (the original may be shared): an
        // indirect original gives one indirect copy per set of kept names, reused by all
        // the holders that start from it, instead of a direct copy in each of them
        let value = match res.get(b"XObject") {
            Ok(Object::Reference(orig)) => {
                let key = (*orig, keep.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>());
                let id = *trimmed.entry(key).or_insert_with(|| doc.add_object(Object::Dictionary(keep)));
                Object::Reference(id)
            }
            _ => Object::Dictionary(keep),
        };
        res.set("XObject", value);
        match holder {
            ResHolder::Node(id) => {
                if let Ok(node) = doc.get_dictionary_mut(id) {
                    node.set("Resources", Object::Dictionary(res));
                }
            }
            ResHolder::Indirect(id) => {
                if let Ok(Object::Dictionary(d)) = doc.get_object_mut(id) {
                    *d = res;
                }
            }
            ResHolder::Direct(id) => {
                if let Ok(page) = doc.get_dictionary_mut(id) {
                    page.set("Resources", Object::Dictionary(res));
                }
            }
        }
    }
    // forms whose own resources name a replaced / removed image they do not draw (neither
    // directly nor through the streams they invoke, which may take names from them): that
    // name goes, else the old samples would stay reachable through the form. The form gets
    // trimmed copy of its resources (the original dictionary may be shared): forms that start
    // from the same indirect dictionary and keep the same names share one indirect copy.
    let mut form_res: HashMap<(ObjectId, Vec<Vec<u8>>), ObjectId> = HashMap::new();
    let forms: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| o.as_stream().is_ok_and(|s| name_entry(doc, &s.dict, b"Subtype") == Some(b"Form") || is_pattern_stream(doc, s)))
        .map(|(id, _)| *id)
        .collect();
    for id in forms {
        if untouched_forms.contains(&id) {
            continue;
        }
        let res_obj = doc.get_object(id).ok().and_then(|o| o.as_stream().ok()).and_then(|s| s.dict.get(b"Resources").ok());
        let res_ref = res_obj.and_then(|r| r.as_reference().ok());
        let Some(mut res) = res_obj.map(|r| deref(doc, r)).and_then(|r| r.as_dict().ok()).cloned() else { continue };
        if !names_touched(doc, &res, touched) {
            continue;
        }
        // unreadable form: keep everything
        let Some(top) = cache.get(doc, id, Some(&res)) else { continue };
        let Some(names) = drawn_from(doc, &res, top.to_vec(), &[], &mut cache) else { continue };
        let Some(keep) = trimmed_xobjects(doc, &res, touched, &names) else { continue };
        let kept: Vec<Vec<u8>> = keep.iter().map(|(k, _)| k.clone()).collect();
        let xo_value = match res.get(b"XObject") {
            Ok(Object::Reference(orig)) => Object::Reference(*trimmed.entry((*orig, kept.clone())).or_insert_with(|| doc.add_object(Object::Dictionary(keep)))),
            _ => Object::Dictionary(keep),
        };
        res.set("XObject", xo_value);
        let res_value = match res_ref {
            Some(rid) => Object::Reference(*form_res.entry((rid, kept)).or_insert_with(|| doc.add_object(Object::Dictionary(res)))),
            None => Object::Dictionary(res),
        };
        if let Ok(form) = doc.get_object_mut(id).and_then(|o| o.as_stream_mut()) {
            form.dict.set("Resources", res_value);
        }
    }
}

/// `res`'s XObject dictionary without the `touched` images that are not in `drawn`; `None`
/// when there is nothing to drop.
fn trimmed_xobjects(doc: &Document, res: &Dictionary, touched: &HashSet<ObjectId>, drawn: &HashSet<String>) -> Option<Dictionary> {
    let xo = res.get(b"XObject").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok())?;
    let mut keep = Dictionary::new();
    let mut changed = false;
    for (k, v) in xo.iter() {
        if matches!(v, Object::Reference(r) if touched.contains(r)) && !drawn.contains(String::from_utf8_lossy(k).as_ref()) {
            changed = true;
        } else {
            keep.set(k.clone(), v.clone());
        }
    }
    changed.then_some(keep)
}

/// Applies all changes of one owner: adds the new images, rewrites the content stream and
/// removes the resources nothing draws any more. Returns the ids of the images it replaced
/// or removed (for `prune_unused`).
pub fn apply_owner(doc: &mut Document, ch: OwnerChanges) -> Result<Vec<ObjectId>, String> {
    apply_owner_cached(doc, ch, &mut DrawCache::default())
}

/// `apply_owner`, reading each form / Type 3 glyph at most once across the owners of a job.
pub fn apply_owner_cached(doc: &mut Document, ch: OwnerChanges, cache: &mut DrawCache) -> Result<Vec<ObjectId>, String> {
    apply_owner_stats(doc, ch, cache).map(|(touched, _)| touched)
}

/// Like `apply_owner_cached`, also returning the actual stencil fill rewrite counts.
pub fn apply_owner_stats(doc: &mut Document, ch: OwnerChanges, cache: &mut DrawCache) -> Result<(Vec<ObjectId>, RewriteStats), String> {
    let content = owner_content(doc, ch.owner)?;
    let mut res = resolved_resources(doc, ch.owner, ch.fallback_resources.as_ref());
    let (new_content, stats) = {
        let (doc_ref, res_ref) = (&*doc, &res);
        rewrite_content_counted_with_doc(
            &content,
            &ch.edits,
            &ch.initial_fill,
            &|n| color::space_of(doc_ref, n, Some(res_ref)),
            &|n| color::extgstate_overprint(doc_ref, n, Some(res_ref)),
            Some((doc_ref, Some(res_ref))),
        )?
    };
    let parsed_new = content::ops_with_resources(&new_content, doc, Some(&res)).map_err(|e| format!("content stream: {e}"))?;
    let still_drawn = do_names_ops(&parsed_new);

    let mut xo = res.get(b"XObject").ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let touched: Vec<ObjectId> = ch
        .edits
        .iter()
        .filter(|e| !matches!(e.kind, EditKind::Fill(_) | EditKind::SwapPattern { .. }))
        .filter_map(|e| xo.get(e.name.as_bytes()).ok().and_then(|o| o.as_reference().ok()))
        .collect();
    for (name, stream) in ch.new_xobjects {
        let id = doc.add_object(stream);
        xo.set(name.into_bytes(), Object::Reference(id));
    }
    for (name, id) in ch.new_xobject_refs {
        xo.set(name.into_bytes(), Object::Reference(id));
    }
    res.set("XObject", Object::Dictionary(xo.clone()));
    // a name with no `Do` left here may still be drawn by a form / Type 3 glyph this content
    // invokes: keep the names they draw (every name if one of them is unreadable). Only
    // looked at when an edited name is no longer drawn directly.
    // the page's annotation appearances may draw from the page's resources as well
    let implicit = if ch
        .edits
        .iter()
        .any(|e| !matches!(e.kind, EditKind::Fill(_) | EditKind::SwapPattern { .. }) && !still_drawn.contains(&e.name))
    {
        let extra = match ch.owner {
            OwnerRef::Page(id) => appearance_streams(doc, id),
            OwnerRef::Form(_) => Some(Vec::new()),
        };
        extra.and_then(|extra| drawn_from(doc, &res, uses_ops(&parsed_new), &extra, cache))
    } else {
        None
    };
    for e in &ch.edits {
        if matches!(e.kind, EditKind::Fill(_) | EditKind::SwapPattern { .. }) {
            continue;
        }
        let unused = implicit.as_ref().is_some_and(|extra| !extra.contains(&e.name)) && !still_drawn.contains(&e.name);
        if unused {
            xo.remove(e.name.as_bytes());
        }
    }
    res.set("XObject", Object::Dictionary(xo));

    if !ch.new_pattern_refs.is_empty() {
        let mut pat_dict = res
            .get(b"Pattern")
            .ok()
            .map(|o| deref(doc, o))
            .and_then(|o| o.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        for (name, id) in ch.new_pattern_refs {
            pat_dict.set(name.into_bytes(), Object::Reference(id));
        }
        if !has_implicit_drawers(doc) {
            let still_pats: HashSet<String> = uses_ops(&parsed_new)
                .into_iter()
                .filter(|(u, _)| *u == Use::Pattern)
                .map(|(_, n)| String::from_utf8_lossy(&n).into_owned())
                .collect();
            for e in &ch.edits {
                if matches!(e.kind, EditKind::SwapPattern { .. }) && !still_pats.contains(&e.name) {
                    pat_dict.remove(e.name.as_bytes());
                }
            }
        }
        res.set("Pattern", Object::Dictionary(pat_dict));
    }

    let new_stream = content_stream(new_content);
    match ch.owner {
        OwnerRef::Page(id) => {
            let content_id = doc.add_object(new_stream);
            let page = doc.get_dictionary_mut(id).map_err(|e| e.to_string())?;
            page.set("Contents", Object::Reference(content_id));
            page.set("Resources", Object::Dictionary(res));
        }
        OwnerRef::Form(id) => {
            let form = doc.get_object_mut(id).and_then(|o| o.as_stream_mut()).map_err(|e| e.to_string())?;
            form.dict.remove(b"Filter");
            form.dict.remove(b"DecodeParms");
            form.dict.remove(b"DP");
            // lopdf compresses only when it helps: copy the filter it really used (if any)
            if let Ok(f) = new_stream.dict.get(b"Filter") {
                form.dict.set("Filter", f.clone());
            }
            form.set_content(new_stream.content);
            form.dict.set("Resources", Object::Dictionary(res));
            cache.forget(id);
        }
    }
    Ok((touched, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_replaces_and_removes_by_occurrence() {
        let content = b"q 10 0 0 10 0 0 cm /Im1 Do Q q /Im1 Do Q /Im2 Do".to_vec();
        let edits = vec![
            Edit {
                name: "Im1".into(),
                occurrence: 1,
                kind: EditKind::Replace { new_name: "JBJ_Im1_1".into(), local: Affine::new(2.0, 0.0, 0.0, 3.0, 4.0, 5.0), under: None, mask_fill: None, fill: None, clip_to_source: false },
            },
            Edit { name: "Im2".into(), occurrence: 0, kind: EditKind::Remove },
        ];
        let out = String::from_utf8(rewrite_content(&content, &edits).unwrap()).unwrap();
        assert!(out.contains("/Im1 Do"), "{out}"); // first occurrence untouched
        assert!(out.contains("/JBJ_Im1_1 Do"));
        assert!(!out.contains("/Im2 Do"));
        assert!(out.contains("2 0 0 3 4 5 cm"), "{out}");
        // everything else is byte-for-byte the original
        assert!(out.starts_with("q 10 0 0 10 0 0 cm /Im1 Do Q q "), "{out}");
        assert_eq!(drawn_names(out.as_bytes()), ["Im1".to_string(), "JBJ_Im1_1".to_string()].into_iter().collect());
    }

    #[test]
    fn stencil_fill_changes_only_that_draw() {
        let content = b"q 0 0 0 1 k /Mk Do 1 0 0 rg /Mk Do Q /Mk Do".to_vec();
        let edits = vec![
            Edit { name: "Mk".into(), occurrence: 0, kind: EditKind::Fill(FillChange::DeviceGray(1.0)) },
            Edit { name: "Mk".into(), occurrence: 1, kind: EditKind::Fill(FillChange::DeviceGray(1.0)) },
            Edit { name: "Mk".into(), occurrence: 2, kind: EditKind::Fill(FillChange::Recolor(0.7)) },
        ];
        let out = String::from_utf8(rewrite_content(&content, &edits).unwrap()).unwrap();
        let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
        // black CMYK → DeviceGray black, only around the first draw; the setter itself is untouched
        assert!(compact.contains("0 0 0 1 k q 0 g /Mk Do Q"), "{compact}");
        // red fill: left alone
        assert!(compact.contains("1 0 0 rg /Mk Do Q"), "{compact}");
        // after Q: default black → recolor keeps DeviceGray at 30 %
        assert!(compact.ends_with("q 0.3 g /Mk Do Q") || compact.contains("q 0.3 g /Mk Do Q"), "{compact}");
    }

    /// A Form XObject rewritten in place: /Filter follows the new bytes, old /DecodeParms go,
    /// both when the new content is worth compressing and when it is too short.
    #[test]
    fn rewritten_form_has_consistent_filter() {
        for long in [true, false] {
            let mut doc = Document::with_version("1.5");
            let im = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1, "BitsPerComponent" => 1 }, vec![0]));
            let mut body = String::new();
            if long {
                for i in 0..200 {
                    body.push_str(&format!("{i} {i} m {i} 0 l S\n"));
                }
            }
            body.push_str("/Im0 Do");
            let form = doc.add_object(
                Stream::new(
                    dictionary! { "Type" => "XObject", "Subtype" => "Form", "Filter" => "FlateDecode", "DecodeParms" => dictionary! { "Predictor" => 1 },
                                  "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } } },
                    flate(body.as_bytes()),
                )
                .with_compression(false),
            );
            let ch = OwnerChanges {
                owner: OwnerRef::Form(form),
                new_xobjects: vec![],
                new_xobject_refs: vec![],
                new_pattern_refs: vec![],
                edits: vec![Edit { name: "Im0".into(), occurrence: 0, kind: EditKind::Remove }],
                fallback_resources: None,
                initial_fill: Fill::default(),
            };
            apply_owner(&mut doc, ch).unwrap();
            let s = doc.get_object(form).unwrap().as_stream().unwrap();
            assert!(s.dict.get(b"DecodeParms").is_err(), "stale DecodeParms");
            assert_eq!(s.dict.get(b"Filter").is_ok(), long, "long={long}");
            let text = String::from_utf8(s.decompressed_content().unwrap_or_else(|_| s.content.clone())).unwrap();
            assert!(!text.contains("Im0"), "{text}");
            assert_eq!(text.contains("199 0 l"), long);
            assert_eq!(s.dict.get(b"Length").unwrap().as_i64().unwrap() as usize, s.content.len());
            let xo = s.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
            assert!(!xo.has(b"Im0"));
        }
    }

    #[test]
    fn missing_draw_is_an_error() {
        let edits = vec![Edit { name: "Nope".into(), occurrence: 0, kind: EditKind::Remove }];
        assert!(rewrite_content(b"/Im1 Do", &edits).is_err());
    }

    #[test]
    fn canonical_placement_keeps_centre_and_mirroring() {
        // 2×2 in at 600 dpi placed at (100,100); new pixels 1626² at 812.8 dpi → still 2×2 in
        let old = Affine::new(144.0, 0.0, 0.0, 144.0, 100.0, 100.0);
        let f = canonical_placement(old, 1626, 1626, 812.8, 812.8, false, false);
        assert!((f.a - 144.04).abs() < 0.01 && (f.d - 144.04).abs() < 0.01);
        assert!((f.e + f.a / 2.0 - 172.0).abs() < 1e-9 && (f.f + f.d / 2.0 - 172.0).abs() < 1e-9);
        let m = canonical_placement(Affine::new(144.0, 0.0, 0.0, -144.0, 100.0, 244.0), 1626, 1626, 812.8, 812.8, true, false);
        assert!(m.d < 0.0 && (m.f + m.d / 2.0 - 172.0).abs() < 1e-9);
    }

    #[test]
    fn xobject_round_trip_keeps_samples() {
        let mut bm = Bitmap::blank(50, 20, 1);
        for i in 0..50 {
            bm.set_black(i, i % 20, true);
        }
        let orig = dictionary! { "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceGray", "Decode" => vec![1.into(), 0.into()], "BitsPerComponent" => 1, "Width" => 9, "Height" => 9, "Filter" => "FlateDecode" };
        let s = bitmap_xobject(&orig, &bm);
        assert_eq!(s.dict.get(b"Width").unwrap().as_i64().unwrap(), 50);
        assert!(s.dict.get(b"Decode").is_ok(), "Decode kept");
        let doc = Document::with_version("1.5");
        let back = super::super::extract::bitmap(&doc, &s, None, false).unwrap();
        assert_eq!(back.data, bm.data);
    }

    #[test]
    fn pattern_swaps_every_pick_and_rejects_two_targets() {
        let content = b"/Pattern cs /P scn 0 0 9 9 re f /P scn 1 1 5 5 re f".to_vec();
        let swap = |to: &str| Edit { name: "P".into(), occurrence: 0, kind: EditKind::SwapPattern { new_name: to.into() } };
        let out = String::from_utf8(rewrite_content(&content, &[swap("JBJ_P1")]).unwrap()).unwrap();
        assert_eq!(out.matches("/JBJ_P1 scn").count(), 2, "{out}");
        assert!(rewrite_content(&content, &[swap("JBJ_P1"), swap("JBJ_P2")]).is_err());
    }

    #[test]
    fn stencil_fill_keeps_non_utf8_name_bytes() {
        let content = b"/Im#FE Do".to_vec();
        let name = String::from_utf8_lossy(&[b'I', b'm', 0xFE]).into_owned();
        let edits = vec![Edit { name: name.clone(), occurrence: 0, kind: EditKind::Fill(FillChange::Recolor(0.7)) }];
        let out = rewrite_content(&content, &edits).unwrap();
        assert!(out.windows(9).any(|w| w == b"/Im#FE Do"), "{}", String::from_utf8_lossy(&out));
        // two distinct names that read the same as text: refused, not guessed
        let two = b"/Im#FE Do /Im#FF Do".to_vec();
        assert!(rewrite_content(&two, &edits).is_err());
    }

    #[test]
    fn swap_name_rewrites_only_target_occurrence() {
        let content = b"q /Im0 Do Q q /Im0 Do Q".to_vec();
        let edits = vec![Edit { name: "Im0".into(), occurrence: 1, kind: EditKind::SwapName { new_name: "JBJ_Im0_1".into() } }];
        let out = String::from_utf8(rewrite_content(&content, &edits).unwrap()).unwrap();
        assert!(out.contains("/Im0 Do"), "{out}");
        assert!(out.contains("/JBJ_Im0_1 Do"), "{out}");
    }

    #[test]
    fn detects_implicit_drawers_and_non_resource_referrers() {
        let mut doc = Document::with_version("1.5");
        let im = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1 }, vec![0]));
        assert!(!has_implicit_drawers(&doc));
        assert!(!xobject_has_non_resource_referrers(&doc, im));
        let other = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1, "SMask" => im },
            vec![0],
        ));
        assert!(xobject_has_non_resource_referrers(&doc, im));
        assert!(!xobject_has_non_resource_referrers(&doc, other));
        // Standalone PatternType = 1 streams are walked by scan; Type 3 fonts stay implicit drawers.
        let pat = doc.add_object(Stream::new(dictionary! { "Type" => "Pattern", "PatternType" => 1 }, vec![]));
        assert!(!has_implicit_drawers(&doc));
        let t3 = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type3" });
        assert!(has_implicit_drawers(&doc));
        doc.objects.remove(&pat);
        doc.objects.remove(&t3);
        assert!(!has_implicit_drawers(&doc));
    }

    #[test]
    fn rotated_replace_is_clipped_to_the_original_rectangle() {
        let content = b"q 70 10 -10 70 100 100 cm /Im0 Do Q".to_vec();
        let edits = vec![Edit {
            name: "Im0".into(),
            occurrence: 0,
            kind: EditKind::Replace {
                new_name: "JBJ_Im0_1".into(),
                local: Affine::new(1.2, 0.0, 0.0, 1.2, -0.1, -0.1),
                under: None,
                mask_fill: None,
                fill: None,
                clip_to_source: true,
            },
        }];
        let out = String::from_utf8(rewrite_content(&content, &edits).unwrap()).unwrap();
        let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
        // the clip is set under the original CTM, before the new placement
        assert!(compact.contains("cm q 0 0 1 1 re W n 1.2 0 0 1.2 -0.1 -0.1 cm /JBJ_Im0_1 Do Q Q"), "{compact}");
    }

    #[test]
    fn replace_draws_grayscale_residue_before_local_matrix() {
        let content = b"q 0 72 -72 0 100 100 cm /Im0 Do Q".to_vec();
        let edits = vec![Edit {
            name: "Im0".into(),
            occurrence: 0,
            kind: EditKind::Replace {
                new_name: "JBJ_Im0_1".into(),
                local: Affine::new(0.0, -1.0, 1.0, 0.0, 0.0, 1.0),
                under: Some("JBJ_Im0_1_gray".into()),
                mask_fill: Some("0 g".into()),
                fill: None,
                clip_to_source: false,
            },
        }];
        let out = String::from_utf8(rewrite_content(&content, &edits).unwrap()).unwrap();
        let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(compact.contains("q 0 72 -72 0 100 100 cm q /JBJ_Im0_1_gray Do 0 -1 1 0 0 1 cm 0 g /JBJ_Im0_1 Do Q Q"), "{compact}");
    }

    #[test]
    fn detects_implicit_form_referrers() {
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let form = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 50.into(), 50.into()] }, vec![]));
        let c = doc.add_object(Stream::new(Dictionary::new(), b"/Fm Do".to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm" => form } },
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        assert!(!form_has_implicit_referrers(&doc, form));

        // ExtGState soft mask /SMask /G referencing the Form
        let gs = doc.add_object(dictionary! {
            "Type" => "ExtGState",
            "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => form },
        });
        assert!(form_has_implicit_referrers(&doc, form));
        doc.objects.remove(&gs);
        assert!(!form_has_implicit_referrers(&doc, form));

        // Annotation /AP /N referencing the Form
        let annot = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Stamp", "Rect" => vec![0.into(), 0.into(), 50.into(), 50.into()],
            "AP" => dictionary! { "N" => form },
        });
        doc.get_dictionary_mut(page).unwrap().set("Annots", vec![annot.into()]);
        assert!(form_has_implicit_referrers(&doc, form));
    }
}
