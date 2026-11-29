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

#[derive(Debug)]
pub enum ExtractError {
    /// Compression the app cannot decode yet (JBIG2, JPX, DCT for line art, CCITT K>0…).
    Unsupported(String),
    Damaged(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::Unsupported(s) => write!(f, "unsupported image data ({s})"),
            ExtractError::Damaged(s) => write!(f, "damaged image data ({s})"),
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

pub fn filters(doc: &Document, d: &Dictionary) -> Vec<String> {
    match d.get(b"Filter").ok().map(|o| deref(doc, o)) {
        Some(Object::Name(n)) => vec![String::from_utf8_lossy(n).into_owned()],
        Some(Object::Array(a)) => a
            .iter()
            .filter_map(|x| deref(doc, x).as_name().ok())
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .collect(),
        _ => vec![],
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
    if d.get(b"SMask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null))
        || int_of(doc, d, b"SMaskInData").unwrap_or(0) != 0
    {
        return Some("SMask".into());
    }
    if !is_stencil && d.get(b"Mask").ok().map(|o| deref(doc, o)).is_some_and(|o| !matches!(o, Object::Null)) {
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
    let f = filters(doc, d);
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

/// /DecodeParms for the filter at `index` (dictionary or array of dictionaries).
fn decode_parms(doc: &Document, d: &Dictionary, index: usize) -> Option<Dictionary> {
    let o = deref(doc, d.get(b"DecodeParms").or_else(|_| d.get(b"DP")).ok()?);
    match o {
        Object::Dictionary(p) => Some(p.clone()),
        Object::Array(a) => a.get(index).map(|x| deref(doc, x)).and_then(|x| x.as_dict().ok()).cloned(),
        _ => None,
    }
}

fn decode_array(doc: &Document, d: &Dictionary) -> Option<(f64, f64)> {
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
    // start all white
    let white_byte = if black_is_1 { 0x00 } else { 0xFF };
    let mut out = vec![white_byte; bpr * height as usize];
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
        let ok = if k < 0 {
            fax::decoder::decode_g4(data.iter().copied(), width, Some(height), &mut line_cb)
        } else if k == 0 {
            fax::decoder::decode_g3(data.iter().copied(), &mut line_cb)
        } else {
            return Err(ExtractError::Unsupported("CCITT K>0".into()));
        };
        if (k < 0 && ok.is_none()) || row < height as usize {
            return Err(ExtractError::Damaged(format!("CCITT stream truncated at row {row} of {height}")));
        }
    }
    Ok(out)
}

/// Raw decoded samples of an image stream (filters applied).
fn decoded_samples(doc: &Document, stream: &Stream, width: u32, height: u32) -> Result<Vec<u8>, ExtractError> {
    let d = &stream.dict;
    let f = filters(doc, d);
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
            super::content::stream_bytes(doc, stream).map_err(ExtractError::Damaged)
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
                        ("Separation" | "Separation:Black", 1) => v[0] as f32 / 255.0,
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
    match decode_array(doc, d) {
        Some((d0, d1)) if d0 > d1 => 0,
        _ => 1,
    }
}

/// A 1-bit image ready for the resampler (photometric = which bit is ink).
pub fn bitmap(doc: &Document, stream: &Stream, cs: Option<&ColorSpaceInfo>, is_stencil: bool) -> Result<Bitmap, ExtractError> {
    let d = &stream.dict;
    let width = int_of(doc, d, b"Width").unwrap_or(0).unsigned_abs() as u32;
    let height = int_of(doc, d, b"Height").unwrap_or(0).unsigned_abs() as u32;
    if width == 0 || height == 0 {
        return Err(ExtractError::Damaged("image without size".into()));
    }
    let mut data = decoded_samples(doc, stream, width, height)?;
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
    let width = int_of(doc, d, b"Width").unwrap_or(0).unsigned_abs() as u32;
    let height = int_of(doc, d, b"Height").unwrap_or(0).unsigned_abs() as u32;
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
    let mut px = decoded_samples(doc, stream, width, height)?;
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
) -> Result<(), ExtractError> {
    if is_bitmap {
        bitmap(doc, stream, resolved_cs, is_stencil).map(|_| ())
    } else {
        gray8_with_cs(doc, stream, resolved_cs, resources).map(|_| ())
    }
}

/// Heuristic for "Grigi che sono tratto" (`grayscale` mode): requires at least some near-black
/// ink (`0..=4`) and rejects continuous-tone photographs whose histogram spreads smoothly across
/// midtones without dominant B/W paper/ink.
pub fn is_grayscale_line_art_pixels(px: &[u8]) -> bool {
    if px.is_empty() {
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
    !(distinct_midtones >= 64 && (bw as f64 / total as f64) < 0.75)
}

/// Reads an 8-bit grayscale stream and checks whether it contains extractable line art.
pub fn is_grayscale_line_art(
    doc: &Document,
    stream: &Stream,
    resolved_cs: Option<&ColorSpaceInfo>,
    resources: Option<&Dictionary>,
) -> Result<bool, ExtractError> {
    let (_, _, px) = gray8_with_cs(doc, stream, resolved_cs, resources)?;
    Ok(is_grayscale_line_art_pixels(&px))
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
        assert!(is_grayscale_line_art_pixels(&line_art));
        assert!(is_grayscale_line_art_pixels(&[0u8; 64]));

        let no_black: Vec<u8> = (12..=240u8).cycle().take(4096).collect();
        assert!(!is_grayscale_line_art_pixels(&no_black));

        // Continuous-tone gradient with tiny noise in darks (1% in 0..=4, 90% smooth midtones)
        let mut photo: Vec<u8> = Vec::with_capacity(10_000);
        for i in 0..10_000usize {
            let v = if i < 50 { (i % 5) as u8 } else { 20 + (i % 200) as u8 };
            photo.push(v);
        }
        assert!(!is_grayscale_line_art_pixels(&photo));
    }
}
