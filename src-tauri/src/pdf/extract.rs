//! Reading image pixels out of the PDF (Java: `ProcessPDF.extractBitmapImage`,
//! `detectBitmapPolarity`, `getStencilEmptyBit`, `detectIndexedBitmapPolarity`).
//!
//! 1-bit images come back as a [`Bitmap`] holding the *decoded samples unchanged* and a
//! PhotometricInterpretation that says which sample value is ink, exactly like the TIFF work
//! files of the Java tool. Writing the resized samples back with the original /Decode and
//! /ColorSpace therefore keeps the image's look.

use super::colorspace::{self, ColorSpaceInfo};
use crate::imaging::tiff::Bitmap;
use lopdf::{Dictionary, Document, Object, Stream};
use std::sync::atomic::AtomicBool;

#[derive(Debug)]
pub enum ExtractError {
    /// Compression the app cannot decode yet (JBIG2, JPX, DCT for line art, CCITT K>0…).
    Unsupported(String),
    Damaged(String),
    /// Declared size beyond what JBJ accepts ([`crate::memory`]): stopped before allocating.
    TooLarge(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::Unsupported(s) => write!(f, "unsupported image data ({s})"),
            ExtractError::Damaged(s) => write!(f, "damaged image data ({s})"),
            ExtractError::TooLarge(s) => write!(f, "image too large ({s})"),
        }
    }
}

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

fn int_of(doc: &Document, d: &Dictionary, k: &[u8]) -> Option<i64> {
    d.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok())
}

/// Name given to a `/Filter` entry that is not a name: kept in its place (so every filter stays
/// paired with its `/DecodeParms`) and never a supported filter, so the image is left alone.
pub const UNREADABLE_FILTER: &str = "unreadable /Filter entry";

/// The image's filters in order. An entry that is not a name (or a `/Filter` that is neither a
/// name nor an array) becomes [`UNREADABLE_FILTER`] instead of disappearing: dropping it would
/// shift the `/DecodeParms` of the next filters or read compressed bytes as samples.
pub fn filters(doc: &Document, d: &Dictionary) -> Vec<String> {
    let name = |o: &Object| match o {
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        _ => UNREADABLE_FILTER.to_string(),
    };
    match d.get(b"Filter").ok().map(|o| deref(doc, o)) {
        None | Some(Object::Null) => vec![],
        Some(Object::Array(a)) => a.iter().map(|x| name(deref(doc, x))).collect(),
        Some(o) => vec![name(o)],
    }
}

fn is_supported_stream_filter(name: &str) -> bool {
    matches!(
        name,
        "FlateDecode" | "Fl" | "LZWDecode" | "LZW" | "ASCII85Decode" | "A85" | "ASCIIHexDecode" | "AHx" | "RunLengthDecode" | "RL"
    )
}

/// Returns a short reason when an image's pixels cannot be decoded or safely replaced yet
/// (used upfront by `scan` and aligned with `decoded_samples` / `gray8_with_cs`).
pub fn unsupported_pixel_format(
    doc: &Document,
    d: &Dictionary,
    bitmap: bool,
    is_stencil: bool,
    bits: u8,
    cs: Option<&ColorSpaceInfo>,
) -> Option<String> {
    unsupported_pixel_format_with_mask(doc, d, bitmap, is_stencil, bits, cs, false, false)
}

/// As [`unsupported_pixel_format`]; `mask_follows_ink` accepts a `/Mask` that [`mask_follows_ink`]
/// recognised (it is rebuilt from the new pixels); `jbig2` (the setting) accepts a 1-bit,
/// one-sample image whose only filter is `/JBIG2Decode` (its stream is checked further by
/// [`jbig2_unsupported`]).
#[allow(clippy::too_many_arguments)]
pub fn unsupported_pixel_format_with_mask(
    doc: &Document,
    d: &Dictionary,
    bitmap: bool,
    is_stencil: bool,
    bits: u8,
    cs: Option<&ColorSpaceInfo>,
    mask_follows_ink: bool,
    jbig2: bool,
) -> Option<String> {
    if d.get(b"SMask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null))
        || int_of(doc, d, b"SMaskInData").unwrap_or(0) != 0
    {
        return Some("SMask".into());
    }
    if !is_stencil && !mask_follows_ink && d.get(b"Mask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null)) {
        return Some("Mask".into());
    }
    if !bitmap {
        if !colorspace::safe_for_device_gray(cs, false) {
            return Some("color space".into());
        }
        if bits != 8 {
            return Some(format!("{bits}-bit"));
        }
    }
    // 1 bit per component in RGB / CMYK / DeviceN…: several bits per pixel, while the bitmap
    // code reads and writes one (its samples would be cut and misread)
    if bitmap && !is_stencil && cs.is_some_and(|c| c.indexed.is_none() && c.components > 1) {
        return Some("1-bit multi-channel".into());
    }
    let f = filters(doc, d);
    if jbig2 && bitmap && bits == 1 && f.len() == 1 && f[0] == "JBIG2Decode" {
        // one sample per pixel: a stencil, or a one-component / palette image (checked above)
        return None;
    }
    for x in &f {
        match x.as_str() {
            "JBIG2Decode" => return Some("JBIG2Decode".into()),
            "JPXDecode" => return Some("JPXDecode".into()),
            "DCTDecode" | "DCT" => return Some("DCTDecode".into()),
            "Crypt" => return Some("Crypt".into()),
            _ => {}
        }
    }
    if let Some(i) = f.iter().position(|x| x == "CCITTFaxDecode" || x == "CCF") {
        if !bitmap {
            return Some("CCITTFaxDecode".into());
        }
        if f.len() != 1 || i != 0 {
            let label = f
                .iter()
                .map(|s| match s.as_str() {
                    "CCITTFaxDecode" | "CCF" => "CCITT",
                    other => other.trim_end_matches("Decode"),
                })
                .collect::<Vec<_>>()
                .join("+");
            return Some(label);
        }
        let dp = decode_parms(doc, d, 0);
        let k = dp
            .as_ref()
            .and_then(|p| p.get(b"K").ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok()))
            .unwrap_or(0);
        if k > 0 {
            return Some("CCITT K>0".into());
        }
        let byte_align = dp
            .as_ref()
            .and_then(|p| p.get(b"EncodedByteAlign").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()))
            .unwrap_or(false);
        if k < 0 && byte_align {
            return Some("CCITT ByteAlign".into());
        }
        return None;
    }
    if let Some(unknown) = f.iter().find(|x| !is_supported_stream_filter(x)) {
        return Some(unknown.clone());
    }
    None
}

/// The stencil stream of a 1-bit image's explicit `/Mask`, when it can be rebuilt from the
/// image's own pixels: same size, readable, and opaque exactly where the image prints ink
/// (a "bitmap with transparent white", as exported by layout programs: black pixels opaque,
/// white ones show what is under). Resampling or lightening the image then only needs the
/// same pixels as the mask. Any other mask (another size, soft edges, other shapes) is not
/// (`Ok(None)`). An image or mask whose pixels cannot be read is an error, never taken for an
/// independent mask: damaged data stops the job like any damaged image.
pub fn mask_follows_ink(doc: &Document, image: &Stream, cs: Option<&ColorSpaceInfo>, jbig2: bool) -> Result<Option<Stream>, ExtractError> {
    let d = &image.dict;
    let int = |d: &Dictionary, k: &[u8]| d.get(k).ok().map(|o| deref(doc, o)).and_then(|o| o.as_i64().ok());
    if matches!(d.get(b"ImageMask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()), Some(true)) || int(d, b"BitsPerComponent") != Some(1) {
        return Ok(None);
    }
    // one sample per pixel (several channels at 1 bit are not bitmaps here)
    if cs.is_some_and(|c| c.indexed.is_none() && c.components > 1) {
        return Ok(None);
    }
    let Some(mask) = d.get(b"Mask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_stream().ok()) else {
        return Ok(None);
    };
    let md = &mask.dict;
    let is_mask = matches!(md.get(b"ImageMask").ok().map(|o| deref(doc, o)).and_then(|o| o.as_bool().ok()), Some(true));
    if !is_mask || int(md, b"Width") != int(d, b"Width") || int(md, b"Height") != int(d, b"Height") {
        return Ok(None);
    }
    if unsupported_pixel_format_with_mask(doc, md, true, true, 1, None, false, jbig2).is_some()
        || unsupported_pixel_format_with_mask(doc, d, true, false, 1, cs, false, jbig2).is_some_and(|u| u != "Mask")
        || jbig2_unsupported(doc, image).is_some()
        || jbig2_unsupported(doc, mask).is_some()
    {
        return Ok(None);
    }
    let img = match bitmap(doc, image, cs, false) {
        Err(ExtractError::Unsupported(_)) => return Ok(None),
        r => r?,
    };
    let msk = match bitmap(doc, mask, None, true) {
        Err(ExtractError::Unsupported(_)) => return Ok(None),
        Err(e) => return Err(ExtractError::Damaged(format!("its /Mask: {e}"))),
        Ok(m) => m,
    };
    if (img.width, img.height) != (msk.width, msk.height) || img.width == 0 {
        return Ok(None);
    }
    // `photometric` says which bit is ink (image) / painted (mask): same → equal bits, else complementary
    let flip = if img.photometric == msk.photometric { 0x00u8 } else { 0xFF };
    let bpr = Bitmap::bytes_per_row(img.width);
    let full = img.width as usize / 8;
    let tail = if img.width % 8 == 0 { 0u8 } else { 0xFFu8 << (8 - img.width % 8) };
    for y in 0..img.height as usize {
        let (a, b) = (&img.data[y * bpr..(y + 1) * bpr], &msk.data[y * bpr..(y + 1) * bpr]);
        if a[..full].iter().zip(&b[..full]).any(|(x, m)| x ^ flip != *m) {
            return Ok(None);
        }
        if tail != 0 && ((a[full] ^ flip) & tail) != (b[full] & tail) {
            return Ok(None);
        }
    }
    Ok(Some(mask.clone()))
}

/// The stencil `/Mask` for new pixels of an image whose mask follows its ink: the same
/// pixels, packed with the polarity of the original mask (its /Decode is kept).
pub fn mask_for_pixels(original_mask: &Dictionary, doc: &Document, pixels: &Bitmap) -> Bitmap {
    let painted = empty_bit(doc, original_mask, None, true);
    let data = if pixels.photometric == painted { pixels.data.clone() } else { pixels.data.iter().map(|b| !b).collect() };
    Bitmap { width: pixels.width, height: pixels.height, photometric: painted, data }
}

/// /DecodeParms for the filter at `index` (dictionary or array of dictionaries).
fn decode_parms(doc: &Document, d: &Dictionary, index: usize) -> Option<Dictionary> {
    let o = deref(doc, d.get(b"DecodeParms").or_else(|_| d.get(b"DP")).ok()?);
    match o {
        Object::Dictionary(p) => Some(p.clone()),
        Object::Array(a) => a.get(index).map(|x| deref(doc, x)).and_then(|x| x.as_dict().ok()).cloned(),
        _ => None,
    }
}

pub(crate) fn decode_array(doc: &Document, d: &Dictionary) -> Option<(f64, f64)> {
    let a = deref(doc, d.get(b"Decode").ok()?).as_array().ok()?;
    Some((num(deref(doc, a.first()?))?, num(deref(doc, a.get(1)?))?))
}

/// Decodes a CCITT Group 4 (K < 0) or Group 3 1-D (K = 0) stream into packed sample bits
/// as PDF readers see them (BlackIs1 false: black = 0).
fn ccitt_decode(doc: &Document, data: &[u8], parms: Option<&Dictionary>, width: u32, height: u32) -> Result<Vec<u8>, ExtractError> {
    let get = |k: &[u8]| parms.and_then(|p| p.get(k).ok()).map(|o| deref(doc, o));
    let k = get(b"K").and_then(|o| o.as_i64().ok()).unwrap_or(0);
    let columns = get(b"Columns").and_then(|o| o.as_i64().ok()).unwrap_or(1728).max(1) as u32;
    let black_is_1 = get(b"BlackIs1").and_then(|o| o.as_bool().ok()).unwrap_or(false);
    if columns != width {
        return Err(ExtractError::Damaged(format!("CCITT Columns {columns} ≠ Width {width}")));
    }
    let bpr = Bitmap::bytes_per_row(width);
    let total = sample_bytes(width, height, 1)?;
    // start all white
    let white_byte = if black_is_1 { 0x00 } else { 0xFF };
    let mut out = vec![white_byte; total];
    debug_assert_eq!(total, bpr * height as usize);
    let mut row = 0usize;
    {
        let mut line_cb = |changes: &[u32]| {
            if row >= height as usize {
                return;
            }
            let line = &mut out[row * bpr..(row + 1) * bpr];
            for (x, c) in fax::decoder::pels(changes, width).enumerate() {
                let black = c == fax::Color::Black;
                if black != black_is_1 {
                    // bit must be 0 for this pixel (black with BlackIs1 false, or white with BlackIs1 true)
                    line[x >> 3] &= !(0x80u8 >> (x & 7));
                } else {
                    line[x >> 3] |= 0x80u8 >> (x & 7);
                }
            }
            row += 1;
        };
        if k < 0 {
            let ok = fax::decoder::decode_g4(data.iter().copied(), width, Some(height), &mut line_cb);
            if ok.is_none() || row < height as usize {
                return Err(ExtractError::Damaged(format!("CCITT stream truncated at row {row} of {height}")));
            }
        } else if k == 0 {
            // Group 3 1-D, with or without end-of-line codes (PDF default: without)
            let byte_align = get(b"EncodedByteAlign").and_then(|o| o.as_bool().ok()).unwrap_or(false);
            let end_of_line = get(b"EndOfLine").and_then(|o| o.as_bool().ok()).unwrap_or(false);
            if let Err(e) = crate::imaging::g3::decode(data, width, height, byte_align, end_of_line, &mut line_cb) {
                return Err(ExtractError::Damaged(format!("CCITT Group 3: {e}")));
            }
        } else {
            return Err(ExtractError::Unsupported("CCITT K>0".into()));
        }
    }
    Ok(out)
}

/// Raw decoded samples of an image stream (filters applied).
/// Bytes of `width × height` samples of `bits` bits (rows padded to a byte), refused over
/// [`crate::memory::MAX_STREAM_BYTES`].
fn sample_bytes(width: u32, height: u32, bits: u32) -> Result<usize, ExtractError> {
    let row = (u64::from(width) * u64::from(bits)).div_ceil(8);
    let total = row.saturating_mul(u64::from(height));
    if total > crate::memory::MAX_STREAM_BYTES {
        return Err(ExtractError::TooLarge(format!("{width}×{height} px, {bits} bit")));
    }
    Ok(total as usize)
}

/// /Width or /Height as declared (absurd values are refused, not wrapped).
fn dimension(doc: &Document, d: &Dictionary, key: &[u8]) -> Result<u32, ExtractError> {
    let v = int_of(doc, d, key).unwrap_or(0);
    if v <= 0 {
        return Ok(0);
    }
    u32::try_from(v).map_err(|_| ExtractError::TooLarge(format!("/{} {v}", String::from_utf8_lossy(key))))
}

/// The image samples, decoded. Only the bytes of `width × height` samples of `bits` bits are
/// kept (what follows the last row is never read), so a Flate stream never expands further.
fn decoded_samples(doc: &Document, stream: &Stream, width: u32, height: u32, bits: u32, cancel: Option<&AtomicBool>) -> Result<Vec<u8>, ExtractError> {
    let need = sample_bytes(width, height, bits)?;
    let d = &stream.dict;
    let f = filters(doc, d);
    // reached only for images the scan accepted (setting on, see `unsupported_pixel_format_with_mask`)
    if bits == 1 && f.len() == 1 && f[0] == "JBIG2Decode" {
        return super::jbig2::decode(doc, stream, width, height, cancel);
    }
    if let Some(bad) = f.iter().find(|x| matches!(x.as_str(), "JBIG2Decode" | "JPXDecode" | "DCTDecode" | "DCT" | "Crypt")) {
        return Err(ExtractError::Unsupported(bad.clone()));
    }
    match f.iter().position(|x| x == "CCITTFaxDecode" || x == "CCF") {
        Some(i) if i == f.len() - 1 && i == 0 => ccitt_decode(doc, &stream.content, decode_parms(doc, d, 0).as_ref(), width, height),
        Some(_) => Err(ExtractError::Unsupported("CCITTFaxDecode chained with other filters".into())),
        None if f.is_empty() => Ok(stream.content.clone()),
        None => {
            if let Some(unknown) = f.iter().find(|x| !is_supported_stream_filter(x)) {
                return Err(ExtractError::Unsupported(unknown.clone()));
            }
            super::content::stream_bytes_capped(doc, stream, need as u64, super::content::Cap::Truncate).map_err(|e| {
                if e.starts_with(super::content::TOO_LARGE) {
                    ExtractError::TooLarge(e)
                } else {
                    ExtractError::Damaged(e)
                }
            })
        }
    }
}

/// Which sample value (0 or 1) leaves the paper empty (Java `detectBitmapPolarity`).
/// The Java fallback ignored /Decode on plain DeviceGray images; here `/Decode [1 0]` is honoured.
pub fn empty_bit(doc: &Document, d: &Dictionary, cs: Option<&ColorSpaceInfo>, is_stencil: bool) -> u8 {
    if is_stencil {
        // the sample decoding to 1.0 is transparent (default /Decode [0 1] → sample 1)
        return match decode_array(doc, d) {
            Some((d0, d1)) if d0 >= d1 => 0,
            _ => 1,
        };
    }
    if let Some(cs) = cs {
        if let Some((base, n, hival, lookup)) = &cs.indexed {
            let n = *n as usize;
            if *hival >= 1 && lookup.len() >= (*hival as usize + 1) * n {
                let index_for = |sample: u8| -> usize {
                    let v = match decode_array(doc, d) {
                        Some((d0, d1)) => if sample == 0 { d0 } else { d1 },
                        None => sample as f64,
                    };
                    ((v as f32 + 0.5).floor() as i64).clamp(0, *hival) as usize
                };
                let ink = |idx: usize| -> f32 {
                    let off = idx * n;
                    if off + n > lookup.len() {
                        return 1.0;
                    }
                    let v = &lookup[off..off + n];
                    match (base.as_str(), n) {
                        // tints are amounts of ink (one-colorant DeviceN too)
                        ("Separation" | "Separation:Black" | "DeviceN", 1) => v[0] as f32 / 255.0,
                        (_, 1) => 1.0 - v[0] as f32 / 255.0,
                        (_, 3) => 1.0 - (0.2126 * v[0] as f32 + 0.7152 * v[1] as f32 + 0.0722 * v[2] as f32) / 255.0,
                        (_, 4) => ((v[0] as u32 + v[1] as u32 + v[2] as u32 + v[3] as u32) as f32 / (4.0 * 255.0)).min(1.0),
                        _ => 1.0,
                    }
                };
                return if ink(index_for(0)) <= ink(index_for(1)) { 0 } else { 1 };
            }
        }
    }
    // the sample decoding to "no ink": 1.0 in gray (white), 0.0 in a Separation / DeviceN tint
    let subtractive = cs.is_some_and(is_tint_space);
    match decode_array(doc, d) {
        Some((d0, d1)) if d0 > d1 => u8::from(subtractive),
        _ => u8::from(!subtractive),
    }
}

/// A one-component space whose value is an amount of ink (ISO 32000-1 §8.6.6.4–5): sample 1
/// with the default /Decode is full tint, not paper.
fn is_tint_space(cs: &ColorSpaceInfo) -> bool {
    cs.indexed.is_none() && cs.components == 1 && (cs.name.starts_with("Separation") || cs.name == "DeviceN")
}

/// JBIG2 stream checks the scan makes before accepting a `/JBIG2Decode` image (setting on): the
/// segment headers ([`super::jbig2::precheck`]: page exactly `/Width × /Height`, one plain page)
/// and a readable `/JBIG2Globals`. `None` for any other image.
pub fn jbig2_unsupported(doc: &Document, stream: &Stream) -> Option<String> {
    let f = filters(doc, &stream.dict);
    if !(f.len() == 1 && f[0] == "JBIG2Decode") {
        return None;
    }
    let w = dimension(doc, &stream.dict, b"Width").unwrap_or(0);
    let h = dimension(doc, &stream.dict, b"Height").unwrap_or(0);
    super::jbig2::precheck(&stream.content, w, h).err().or_else(|| super::jbig2::globals_readable(doc, stream).err())
}

/// A 1-bit image ready for the resampler (photometric = which bit is ink).
pub fn bitmap(doc: &Document, stream: &Stream, cs: Option<&ColorSpaceInfo>, is_stencil: bool) -> Result<Bitmap, ExtractError> {
    bitmap_with(doc, stream, cs, is_stencil, None)
}

/// [`bitmap`] whose decoding stops when `cancel` is raised (JBIG2: the error is then
/// `Unsupported("cancelled")`, the caller checks its flag).
pub fn bitmap_with(doc: &Document, stream: &Stream, cs: Option<&ColorSpaceInfo>, is_stencil: bool, cancel: Option<&AtomicBool>) -> Result<Bitmap, ExtractError> {
    let d = &stream.dict;
    let width = dimension(doc, d, b"Width")?;
    let height = dimension(doc, d, b"Height")?;
    if width == 0 || height == 0 {
        return Err(ExtractError::Damaged("image without size".into()));
    }
    let mut data = decoded_samples(doc, stream, width, height, 1, cancel)?;
    let need = Bitmap::bytes_per_row(width)
        .checked_mul(height as usize)
        .ok_or_else(|| ExtractError::Damaged("image dimensions overflow".into()))?;
    if data.len() < need {
        return Err(ExtractError::Damaged(format!("truncated bitmap data ({} of {need} bytes)", data.len())));
    }
    data.truncate(need);
    // emptyBit 0 → bit 0 is paper → WhiteIsZero (0); emptyBit 1 → BlackIsZero (1)
    let photometric = empty_bit(doc, d, cs, is_stencil);
    Ok(Bitmap { width, height, photometric, data })
}

/// An 8-bit, 1-component image as gray levels (0 = black, 255 = white), /Decode applied.
pub fn gray8(doc: &Document, stream: &Stream) -> Result<(u32, u32, Vec<u8>), ExtractError> {
    gray8_with_cs(doc, stream, None, None)
}

/// As [`gray8`], using a pre-resolved color space or `/Resources` dictionary when available.
pub fn gray8_with_cs(
    doc: &Document,
    stream: &Stream,
    resolved_cs: Option<&ColorSpaceInfo>,
    resources: Option<&Dictionary>,
) -> Result<(u32, u32, Vec<u8>), ExtractError> {
    let d = &stream.dict;
    let width = dimension(doc, d, b"Width")?;
    let height = dimension(doc, d, b"Height")?;
    if width == 0 || height == 0 {
        return Err(ExtractError::Damaged("grayscale image without size".into()));
    }
    let bits = int_of(doc, d, b"BitsPerComponent").unwrap_or(8);
    if bits != 8 {
        return Err(ExtractError::Unsupported(format!("{bits}-bit grayscale")));
    }
    let cs = resolved_cs
        .cloned()
        .or_else(|| d.get(b"ColorSpace").ok().and_then(|o| colorspace::read(doc, o, resources, 0)));
    if !colorspace::safe_for_device_gray(cs.as_ref(), false) {
        return Err(ExtractError::Unsupported("grayscale in a non-gray color space".into()));
    }
    let mut px = decoded_samples(doc, stream, width, height, 8, None)?;
    let need = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ExtractError::Damaged("grayscale dimensions overflow".into()))?;
    if px.len() < need {
        return Err(ExtractError::Damaged(format!("truncated grayscale data ({} of {need} bytes)", px.len())));
    }
    px.truncate(need);
    if matches!(decode_array(doc, d), Some((d0, d1)) if d0 > d1) {
        px.iter_mut().for_each(|v| *v = 255 - *v);
    }
    Ok((width, height, px))
}

/// Decodes an image stream only to verify it is neither truncated nor corrupt.
pub fn verify_image_stream(
    doc: &Document,
    stream: &Stream,
    is_bitmap: bool,
    is_stencil: bool,
    resolved_cs: Option<&ColorSpaceInfo>,
    resources: Option<&Dictionary>,
    cancel: Option<&AtomicBool>,
) -> Result<(), ExtractError> {
    if is_bitmap {
        bitmap_with(doc, stream, resolved_cs, is_stencil, cancel).map(|_| ())
    } else {
        gray8_with_cs(doc, stream, resolved_cs, resources).map(|_| ())
    }
}

/// Heuristic for "Grigi che sono tratto" (`grayscale` mode): requires at least some near-black
/// ink (`0..=4`), rejects continuous-tone photographs whose histogram spreads smoothly across
/// midtones without dominant B/W paper/ink, and images where tones shade into the black
/// (see [`shading_contour`]). `px` is `width` samples per row.
pub fn is_grayscale_line_art_pixels(px: &[u8], width: usize) -> bool {
    if px.is_empty() || width == 0 {
        return false;
    }
    let mut hist = [0usize; 256];
    for &v in px {
        hist[v as usize] += 1;
    }
    let black_ink: usize = hist[0..=4].iter().sum();
    if black_ink == 0 {
        return false;
    }
    let total = px.len();
    let bw: usize = hist[0..=15].iter().sum::<usize>() + hist[240..=255].iter().sum::<usize>();
    let min_bin = (total / 2000).max(1);
    let distinct_midtones = hist[16..=239].iter().filter(|&&c| c >= min_bin).count();
    if distinct_midtones >= 64 && (bw as f64 / total as f64) < 0.75 {
        return false;
    }
    shading_contour(px, width) < SHADING_CONTOUR_MAX
}

/// A connected contour this long (pixels, see [`shading_contour`]) means a shading, not line art.
const SHADING_CONTOUR_MAX: usize = 48;

/// Longest connected contour (pixels, 8-connected) the split at 4 / 5 would draw inside a
/// shading: near-black pixels (0–4) next to a dark tone (5–24) that goes on, dark, for at least
/// one more pixel in the same direction. There an airbrushed shadow or a photo's dark part would
/// get a hard edge where its darkest pixels turn into a 1-bit mask. A line-art edge, crisp or
/// soft, leaves the dark band within one pixel (0 → 12 → 90 …), and scan noise touches it only
/// in scattered pixels; a manga screentone is far lighter than 24.
pub fn shading_contour(px: &[u8], width: usize) -> usize {
    let height = px.len() / width.max(1);
    let dark = |v: u8| (5..=24).contains(&v);
    let at = |x: isize, y: isize| -> Option<u8> { (x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height).then(|| px[y as usize * width + x as usize]) };
    let mut contour = vec![false; width * height];
    for y in 0..height as isize {
        for x in 0..width as isize {
            if px[y as usize * width + x as usize] > 4 {
                continue;
            }
            contour[y as usize * width + x as usize] = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dy)| at(x + dx, y + dy).is_some_and(dark) && at(x + 2 * dx, y + 2 * dy).is_some_and(dark));
        }
    }
    let mut longest = 0usize;
    let mut stack = Vec::new();
    for start in 0..contour.len() {
        if !contour[start] {
            continue;
        }
        contour[start] = false;
        stack.push(start);
        let mut size = 0usize;
        while let Some(i) = stack.pop() {
            size += 1;
            let (x, y) = ((i % width) as isize, (i / width) as isize);
            for dy in -1..=1isize {
                for dx in -1..=1isize {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx >= 0 && yy >= 0 && (xx as usize) < width && (yy as usize) < height {
                        let j = yy as usize * width + xx as usize;
                        if contour[j] {
                            contour[j] = false;
                            stack.push(j);
                        }
                    }
                }
            }
        }
        longest = longest.max(size);
    }
    longest
}

/// Reads an 8-bit grayscale stream and checks whether it contains extractable line art.
pub fn is_grayscale_line_art(
    doc: &Document,
    stream: &Stream,
    resolved_cs: Option<&ColorSpaceInfo>,
    resources: Option<&Dictionary>,
) -> Result<bool, ExtractError> {
    let (w, _, px) = gray8_with_cs(doc, stream, resolved_cs, resources)?;
    Ok(is_grayscale_line_art_pixels(&px, w as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn cs(name: &str) -> ColorSpaceInfo {
        ColorSpaceInfo { name: name.into(), components: 1, indexed: None }
    }

    #[test]
    fn polarity_rules() {
        let doc = Document::with_version("1.5");
        let plain = dictionary! {};
        let inverted = dictionary! { "Decode" => vec![1.into(), 0.into()] };
        assert_eq!(empty_bit(&doc, &plain, Some(&cs("DeviceGray")), false), 1);
        assert_eq!(empty_bit(&doc, &inverted, Some(&cs("DeviceGray")), false), 0);
        assert_eq!(empty_bit(&doc, &plain, None, true), 1);
        assert_eq!(empty_bit(&doc, &inverted, None, true), 0);
        // Indexed [white, black]: sample 0 = white → empty bit 0
        let idx = ColorSpaceInfo {
            name: "Indexed".into(),
            components: 1,
            indexed: Some(("DeviceRGB".into(), 3, 1, vec![255, 255, 255, 0, 0, 0])),
        };
        assert_eq!(empty_bit(&doc, &plain, Some(&idx), false), 0);
        let idx2 = ColorSpaceInfo {
            name: "Indexed".into(),
            components: 1,
            indexed: Some(("DeviceCMYK".into(), 4, 1, vec![0, 0, 0, 255, 0, 0, 0, 0])),
        };
        assert_eq!(empty_bit(&doc, &plain, Some(&idx2), false), 1);
        // Separation / one-colorant DeviceN: sample 1 is full tint, sample 0 is paper
        for name in ["Separation", "Separation:Black", "DeviceN"] {
            assert_eq!(empty_bit(&doc, &plain, Some(&cs(name)), false), 0, "{name}");
            assert_eq!(empty_bit(&doc, &inverted, Some(&cs(name)), false), 1, "{name}");
        }
        // Indexed over a one-colorant DeviceN [no ink, full ink]: sample 0 is paper
        let idx3 = ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some(("DeviceN".into(), 1, 1, vec![0, 255])) };
        assert_eq!(empty_bit(&doc, &plain, Some(&idx3), false), 0);
    }

    #[test]
    fn huge_declared_sizes_are_refused_before_allocating() {
        let doc = Document::with_version("1.5");
        // a few bytes of CCITT declaring 200000 × 200000 px (5 GB of samples)
        let ccitt = Stream::new(
            dictionary! { "Width" => 200_000, "Height" => 200_000, "BitsPerComponent" => 1, "Filter" => "CCITTFaxDecode",
                          "DecodeParms" => dictionary! { "K" => -1, "Columns" => 200_000 } },
            vec![0u8; 16],
        );
        assert!(matches!(bitmap(&doc, &ccitt, None, true), Err(ExtractError::TooLarge(_))));
        // a width that does not fit 32 bits is refused, not wrapped to a small one
        let wide = Stream::new(dictionary! { "Width" => (1i64 << 32) + 8, "Height" => 1, "BitsPerComponent" => 1 }, vec![0u8; 16]);
        assert!(matches!(bitmap(&doc, &wide, None, true), Err(ExtractError::TooLarge(_))));
        let gray = Stream::new(dictionary! { "Width" => 60_000, "Height" => 60_000, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" }, vec![0u8; 16]);
        assert!(matches!(gray8_with_cs(&doc, &gray, None, None), Err(ExtractError::TooLarge(_))));
    }

    #[test]
    fn flate_bomb_is_inflated_only_up_to_the_samples() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        // 64 MB of zeros compress to ~64 KB; the 100 × 100 image needs 1300 bytes
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        let chunk = vec![0u8; 1 << 20];
        for _ in 0..64 {
            enc.write_all(&chunk).unwrap();
        }
        let doc = Document::with_version("1.5");
        let st = Stream::new(dictionary! { "Width" => 100, "Height" => 100, "BitsPerComponent" => 1, "Filter" => "FlateDecode" }, enc.finish().unwrap());
        let bm = bitmap(&doc, &st, None, true).unwrap();
        assert_eq!(bm.data.len(), 13 * 100);
    }

    #[test]
    fn ccitt_g4_round_trip() {
        // encode a small pattern with the fax crate, decode it back through the PDF path
        let (w, h) = (37u32, 9u32);
        let black = |x: u32, y: u32| (x * 3 + y * 5) % 7 < 3;
        let mut enc = fax::encoder::Encoder::new(fax::VecWriter::new());
        for y in 0..h {
            enc.encode_line((0..w).map(|x| if black(x, y) { fax::Color::Black } else { fax::Color::White }), w).unwrap();
        }
        let data = enc.finish().unwrap().finish();
        let parms = dictionary! { "K" => -1, "Columns" => w as i64, "Rows" => h as i64 };
        let doc = Document::with_version("1.5");
        let bits = ccitt_decode(&doc, &data, Some(&parms), w, h).unwrap();
        let bm = Bitmap { width: w, height: h, photometric: 1, data: bits }; // BlackIs1 false → bit 0 = black
        for y in 0..h {
            for x in 0..w {
                assert_eq!(bm.is_black(x, y), black(x, y), "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn detects_unsupported_pixel_formats() {
        let mut doc = Document::with_version("1.5");
        let f_dct = doc.add_object(Object::Name(b"DCTDecode".to_vec()));
        let indirect_dct = dictionary! { "Filter" => vec![Object::Reference(f_dct)] };
        assert_eq!(unsupported_pixel_format(&doc, &indirect_dct, true, false, 1, None).as_deref(), Some("DCTDecode"));

        let k_one = doc.add_object(Object::Integer(1));
        let ccitt_k1 = dictionary! { "Filter" => "CCITTFaxDecode", "DecodeParms" => dictionary! { "K" => k_one } };
        assert_eq!(unsupported_pixel_format(&doc, &ccitt_k1, true, false, 1, None).as_deref(), Some("CCITT K>0"));

        let chained = dictionary! { "Filter" => vec![Object::Name(b"FlateDecode".to_vec()), Object::Name(b"CCITTFaxDecode".to_vec())] };
        assert_eq!(unsupported_pixel_format(&doc, &chained, true, false, 1, None).as_deref(), Some("Flate+CCITT"));

        let gray4 = dictionary! { "Filter" => "FlateDecode" };
        assert_eq!(unsupported_pixel_format(&doc, &gray4, false, false, 4, Some(&cs("DeviceGray"))).as_deref(), Some("4-bit"));

        let smask_id = doc.add_object(Stream::new(dictionary! { "Width" => 10, "Height" => 10 }, vec![0; 100]));
        let with_smask = dictionary! { "Filter" => "FlateDecode", "SMask" => smask_id };
        assert_eq!(unsupported_pixel_format(&doc, &with_smask, true, false, 1, None).as_deref(), Some("SMask"));

        let with_mask = dictionary! { "Filter" => "FlateDecode", "Mask" => vec![0.into(), 10.into()] };
        assert_eq!(unsupported_pixel_format(&doc, &with_mask, true, false, 1, None).as_deref(), Some("Mask"));
        // Stencil mask itself ignores /Mask check
        assert_eq!(unsupported_pixel_format(&doc, &with_mask, true, true, 1, None), None);
    }

    #[test]
    fn distinguishes_grayscale_line_art_from_continuous_photos() {
        let line_art: Vec<u8> = (0..10_000).map(|i| match i % 10 { 0 | 1 => 0, 2 | 3 => 140, _ => 255 }).collect();
        assert!(is_grayscale_line_art_pixels(&line_art, 100));
        assert!(is_grayscale_line_art_pixels(&[0u8; 64], 8));

        let no_black: Vec<u8> = (12..=240u8).cycle().take(4096).collect();
        assert!(!is_grayscale_line_art_pixels(&no_black, 64));

        // Continuous-tone gradient with tiny noise in darks (1% in 0..=4, 90% smooth midtones)
        let mut photo: Vec<u8> = Vec::with_capacity(10_000);
        for i in 0..10_000usize {
            let v = if i < 50 { (i % 5) as u8 } else { 20 + (i % 200) as u8 };
            photo.push(v);
        }
        assert!(!is_grayscale_line_art_pixels(&photo, 100));
    }

    #[test]
    fn shadows_shading_into_black_are_not_line_art() {
        // 400×400: the top half is crisp line art (mostly paper and black, so the midtone rule
        // lets it through), the bottom half paper
        let w = 400;
        let mut page = vec![255u8; w * 400];
        for y in 0..200 {
            for x in 0..w {
                if (x / 3 + y / 7) % 4 == 0 {
                    page[y * w + x] = 0;
                }
            }
        }
        // an airbrushed shadow 160×60 px fading from black to 30 over the paper
        let mut shadow = page.clone();
        for y in 220..280 {
            for x in 100..260 {
                shadow[y * w + x] = ((x - 100) * 30 / 160) as u8;
            }
        }
        assert!(!is_grayscale_line_art_pixels(&shadow, w), "a shadow fading into black is not line art");
        // soft (anti-aliased) line edges: a 3-px ramp 0 → 255 beside every black run
        let mut soft = page.clone();
        for y in 0..200 {
            for x in 1..w - 3 {
                if page[y * w + x - 1] == 0 && page[y * w + x] == 255 {
                    soft[y * w + x] = 12;
                    soft[y * w + x + 1] = 90;
                    soft[y * w + x + 2] = 190;
                }
            }
        }
        assert!(is_grayscale_line_art_pixels(&soft, w), "soft line edges stay line art");
        // flat manga gray tones beside black stay line art
        let mut flat = page;
        flat[250 * w..350 * w].iter_mut().for_each(|v| *v = 140);
        assert!(is_grayscale_line_art_pixels(&flat, w));
    }

    /// A /Filter entry that is not a name stays in its place (the next filters keep their
    /// /DecodeParms) and makes the image unsupported, never unfiltered.
    #[test]
    fn unreadable_filter_entry_is_kept_in_place() {
        let doc = Document::with_version("1.5");
        let d = dictionary! { "Filter" => vec![Object::Integer(7), Object::Name(b"FlateDecode".to_vec())] };
        assert_eq!(filters(&doc, &d), vec![UNREADABLE_FILTER.to_string(), "FlateDecode".to_string()]);
        let single = dictionary! { "Filter" => Object::Integer(7) };
        assert_eq!(filters(&doc, &single), vec![UNREADABLE_FILTER.to_string()]);
        assert!(filters(&doc, &dictionary! { "Filter" => Object::Null }).is_empty());
        let img = dictionary! { "Width" => 8, "Height" => 1, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "Filter" => vec![Object::Integer(7), Object::Name(b"FlateDecode".to_vec())] };
        assert!(unsupported_pixel_format(&doc, &img, true, false, 1, Some(&cs("DeviceGray"))).is_some());
    }

    /// A /Mask that follows the ink but whose data is damaged is an error, not an independent mask.
    #[test]
    fn damaged_mask_is_an_error() {
        let mut doc = Document::with_version("1.5");
        let mask = doc.add_object(Stream::new(
            dictionary! { "Width" => 8, "Height" => 2, "ImageMask" => true, "Filter" => "FlateDecode" },
            b"not zlib at all".to_vec(),
        ));
        let image = Stream::new(dictionary! { "Width" => 8, "Height" => 2, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Mask" => mask }, vec![0x0F, 0xF0]);
        assert!(matches!(mask_follows_ink(&doc, &image, Some(&cs("DeviceGray")), false), Err(ExtractError::Damaged(_))));
        // the same mask, readable and equal to the ink: follows it
        let good = doc.add_object(Stream::new(dictionary! { "Width" => 8, "Height" => 2, "ImageMask" => true }, vec![0x0F, 0xF0]));
        let image = Stream::new(dictionary! { "Width" => 8, "Height" => 2, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Mask" => good }, vec![0x0F, 0xF0]);
        assert!(matches!(mask_follows_ink(&doc, &image, Some(&cs("DeviceGray")), false), Ok(Some(_))));
    }
}
