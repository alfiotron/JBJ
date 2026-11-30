//! Image color-space facts needed by the scan (Java: `PrintImageLocations.isBitmapInkBlack`,
//! `indexedLookupContainsBlack`, the `csSafeForDG` rule).

use lopdf::{Dictionary, Document, Object};

#[derive(Clone, Debug, PartialEq)]
pub struct ColorSpaceInfo {
    /// PDFBox-style family name: DeviceGray, DeviceRGB, DeviceCMYK, ICCBased, Indexed, Separation, DeviceN, CalGray…
    pub name: String,
    pub components: u8,
    /// For Indexed: (base family name, base components, hival, lookup bytes)
    pub indexed: Option<(String, u8, i64, Vec<u8>)>,
}

impl ColorSpaceInfo {
    fn simple(name: &str, components: u8) -> Self {
        Self { name: name.into(), components, indexed: None }
    }
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
}

fn name_of(o: &Object) -> Option<String> {
    o.as_name().ok().map(|n| String::from_utf8_lossy(n).into_owned())
}

/// Built-in PDF color space family names that never refer to `/Resources /ColorSpace`.
pub fn is_builtin_name(name: &[u8]) -> bool {
    matches!(
        name,
        b"DeviceGray" | b"G" | b"CalGray" | b"DeviceRGB" | b"RGB" | b"DeviceCMYK" | b"CMYK" | b"Pattern"
    )
}

/// Resolves a named color space (not built-in) to the object stored in `resources`'s
/// `/ColorSpace` dictionary, following chained names while preserving `Object::Reference`.
pub fn lookup_named<'a>(doc: &'a Document, mut obj: &'a Object, resources: Option<&'a Dictionary>) -> Option<&'a Object> {
    let cs_dict = resources
        .and_then(|r| r.get(b"ColorSpace").ok())
        .map(|d| deref(doc, d))
        .and_then(|d| d.as_dict().ok())?;
    for _ in 0..5 {
        let d = deref(doc, obj);
        let Ok(name) = d.as_name() else {
            return Some(obj);
        };
        if is_builtin_name(name) {
            return Some(obj);
        }
        obj = cs_dict.get(name).ok()?;
    }
    None
}

/// Resolves a color space object (dereferencing indirect objects and looking up non-built-in
/// names in `resources`'s `/ColorSpace` dictionary).
pub fn resolve_object<'a>(doc: &'a Document, mut obj: &'a Object, resources: Option<&'a Dictionary>) -> &'a Object {
    for _ in 0..5 {
        obj = deref(doc, obj);
        if let Ok(name) = obj.as_name() {
            if !is_builtin_name(name) {
                if let Some(target) = resources
                    .and_then(|r| r.get(b"ColorSpace").ok())
                    .map(|d| deref(doc, d))
                    .and_then(|d| d.as_dict().ok())
                    .and_then(|d| d.get(name).ok())
                {
                    obj = target;
                    continue;
                }
            }
        }
        break;
    }
    deref(doc, obj)
}

/// Reads a color space object (name or array). `resources` resolves named spaces.
pub fn read(doc: &Document, obj: &Object, resources: Option<&Dictionary>, depth: u8) -> Option<ColorSpaceInfo> {
    if depth > 4 {
        return None;
    }
    let obj = deref(doc, obj);
    if let Some(n) = name_of(obj) {
        return match n.as_str() {
            "DeviceGray" | "G" | "CalGray" => Some(ColorSpaceInfo::simple(if n == "CalGray" { "CalGray" } else { "DeviceGray" }, 1)),
            "DeviceRGB" | "RGB" => Some(ColorSpaceInfo::simple("DeviceRGB", 3)),
            "DeviceCMYK" | "CMYK" => Some(ColorSpaceInfo::simple("DeviceCMYK", 4)),
            other => {
                // a name defined in the resources' /ColorSpace dictionary
                let res = resources?;
                let dict = deref(doc, res.get(b"ColorSpace").ok()?).as_dict().ok()?;
                let target = dict.get(other.as_bytes()).ok()?;
                read(doc, target, resources, depth + 1)
            }
        };
    }
    let arr = obj.as_array().ok()?;
    let family = name_of(deref(doc, arr.first()?))?;
    match family.as_str() {
        "CalGray" => Some(ColorSpaceInfo::simple("CalGray", 1)),
        "CalRGB" => Some(ColorSpaceInfo::simple("CalRGB", 3)),
        "Lab" => Some(ColorSpaceInfo::simple("Lab", 3)),
        "ICCBased" => {
            let n = arr
                .get(1)
                .and_then(|s| deref(doc, s).as_stream().ok())
                .and_then(|s| s.dict.get(b"N").ok())
                .and_then(|n| n.as_i64().ok())
                .unwrap_or(1);
            Some(ColorSpaceInfo::simple("ICCBased", n.clamp(1, 4) as u8))
        }
        "Separation" => {
            let colorant = arr.get(1).map(|o| deref(doc, o)).and_then(|o| o.as_name().ok());
            if colorant == Some(b"Black") {
                Some(ColorSpaceInfo::simple("Separation:Black", 1))
            } else {
                Some(ColorSpaceInfo::simple("Separation", 1))
            }
        }
        "DeviceN" => {
            let n = arr.get(1).and_then(|a| deref(doc, a).as_array().ok()).map(|a| a.len()).unwrap_or(1);
            Some(ColorSpaceInfo::simple("DeviceN", n.clamp(1, 32) as u8))
        }
        "Indexed" | "I" => {
            let base = read(doc, arr.get(1)?, resources, depth + 1)?;
            let hival = deref(doc, arr.get(2)?).as_i64().ok()?;
            let lookup_obj = deref(doc, arr.get(3)?);
            let lookup = match lookup_obj {
                Object::String(bytes, _) => bytes.clone(),
                Object::Stream(s) => s.decompressed_content().unwrap_or_else(|_| s.content.clone()),
                _ => Vec::new(),
            };
            Some(ColorSpaceInfo {
                name: "Indexed".into(),
                components: 1,
                indexed: Some((base.name, base.components, hival, lookup)),
            })
        }
        "Pattern" => Some(ColorSpaceInfo::simple("Pattern", 1)),
        _ => None,
    }
}

/// Palette entry that is black printed as black: gray 0, RGB 0 0 0, CMYK 0 0 0 100, or 100 %
/// of `/Separation /Black` (one step of tolerance for 8-bit rounding). Tints of black, rich
/// blacks and colours are not.
fn lookup_entry_black(lookup: &[u8], off: usize, n: usize, base: &str) -> bool {
    if off + n > lookup.len() || base == "Separation" || base == "DeviceN" {
        return false;
    }
    let v = &lookup[off..off + n];
    if base == "Separation:Black" {
        return n == 1 && v[0] >= 254;
    }
    match n {
        1 | 3 => v.iter().all(|&x| x <= 1),
        4 => v[0] <= 1 && v[1] <= 1 && v[2] <= 1 && v[3] >= 254,
        _ => false,
    }
}

/// The two palette entries a 1-bit `Indexed` image uses (sample 0, sample 1), through /Decode.
fn indexed_entries(hival: i64, n: usize, decode: Option<(f64, f64)>) -> (usize, usize) {
    let entry = |sample: u8| -> usize {
        let v = match decode {
            Some((d0, d1)) => if sample == 0 { d0 } else { d1 },
            None => f64::from(sample),
        };
        ((v + 0.5).floor() as i64).clamp(0, hival) as usize * n
    };
    (entry(0), entry(1))
}

/// Non-stencil image: does its ink print black as black? A 1-component gray whose darker
/// sample (through `decode`, the image's /Decode pair) is gray 0; a 1-bit `Indexed` whose two
/// entries are one pure black and one other colour. Spot colours, DeviceN, multi-channel and
/// tinted inks are not black.
pub fn image_ink_is_black(cs: Option<&ColorSpaceInfo>, decode: Option<(f64, f64)>) -> bool {
    let Some(cs) = cs else { return false };
    if let Some((base, n, hival, lookup)) = &cs.indexed {
        let n = usize::from(*n);
        if *hival < 1 || n == 0 || lookup.len() < (*hival as usize + 1) * n {
            return false;
        }
        let (e0, e1) = indexed_entries(*hival, n, decode);
        return lookup_entry_black(lookup, e0, n, base) != lookup_entry_black(lookup, e1, n, base);
    }
    let gray = cs.components == 1 && matches!(cs.name.as_str(), "DeviceGray" | "CalGray" | "ICCBased");
    gray && decode.map_or(0.0, |(d0, d1)| d0.min(d1)) <= 0.002
}

/// Lookup entry that is paper: white in gray / RGB, no ink in CMYK or `/Separation /Black`
/// (within 2 %).
fn lookup_entry_white(lookup: &[u8], off: usize, n: usize, base: &str) -> bool {
    if off + n > lookup.len() {
        return false;
    }
    let v = &lookup[off..off + n];
    match (base, n) {
        ("Separation:Black", 1) => v[0] <= 5,
        ("Separation" | "DeviceN", _) => false,
        (_, 1) | (_, 3) => v.iter().all(|&x| x >= 250),
        (_, 4) => v.iter().all(|&x| x <= 5),
        _ => false,
    }
}

/// A 1-bit `Indexed` image whose two sample values (through `decode`, the image's /Decode
/// pair) print black and paper white. Only such a palette may become DeviceGray: a coloured
/// entry (a yellow background behind black line art) would turn into paper.
pub fn indexed_is_black_on_white(cs: &ColorSpaceInfo, decode: Option<(f64, f64)>) -> bool {
    let Some((base, n, hival, lookup)) = &cs.indexed else { return false };
    let n = usize::from(*n);
    if *hival < 1 || n == 0 {
        return false;
    }
    let (e0, e1) = indexed_entries(*hival, n, decode);
    let black = |off| lookup_entry_black(lookup, off, n, base);
    let white = |off| lookup_entry_white(lookup, off, n, base);
    (black(e0) && white(e1)) || (white(e0) && black(e1))
}

/// Color spaces that can safely be remapped to DeviceGray (Java `csSafeForDG`).
pub fn safe_for_device_gray(cs: Option<&ColorSpaceInfo>, bitmap: bool) -> bool {
    let Some(cs) = cs else { return false };
    if bitmap {
        if cs.name == "DeviceN" || cs.name.starts_with("Separation") {
            return false;
        }
        if let Some((base, _, _, _)) = &cs.indexed {
            if matches!(base.as_str(), "Separation" | "DeviceN") {
                return false;
            }
        }
        true
    } else {
        cs.components == 1 && matches!(cs.name.as_str(), "DeviceGray" | "CalGray" | "ICCBased")
    }
}

/// How the samples of a 1-component gray colour space become `DeviceGray`.
#[derive(Clone, Debug, PartialEq)]
pub enum GrayTone {
    /// Already `DeviceGray`, or close enough to it (CalGray / ICC curve within the distance of
    /// gamma 2.2 from sRGB): relabelling keeps the tones.
    Device,
    /// A calibrated gray (CalGray `/Gamma`, ICC gray `kTRC`): sample → `DeviceGray` sample.
    Curve(Box<[u8; 256]>),
    /// An ICC gray profile whose tone curve cannot be read: converting it would change the tones.
    Unreadable,
}

/// The tone curve of a 1-component gray space as `DeviceGray` samples. `DeviceGray` is taken as
/// sRGB-encoded gray (as for CalGray since the first version): luminance Y of the source sample
/// (CalGray `Y = A^Gamma`, ISO 32000-1 8.6.5.2; ICC gray `Y = kTRC(A)`, ICC.1 F.2) encoded with
/// the sRGB curve.
pub fn gray_tone(doc: &Document, obj: &Object, resources: Option<&Dictionary>) -> GrayTone {
    let resolved = resolve_object(doc, obj, resources);
    if resolved.as_name().ok() == Some(b"CalGray") {
        return curve_or_device(|y| y);
    }
    let Ok(arr) = resolved.as_array() else { return GrayTone::Device };
    match arr.first().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok()) {
        Some(b"CalGray") => {
            let gamma = arr
                .get(1)
                .map(|o| deref(doc, o))
                .and_then(|o| o.as_dict().ok())
                .and_then(|d| d.get(b"Gamma").ok())
                .map(|o| deref(doc, o))
                .and_then(|o| match o {
                    Object::Integer(i) => Some(*i as f64),
                    Object::Real(r) => Some(f64::from(*r)),
                    _ => None,
                })
                .filter(|g| g.is_finite() && *g > 0.0)
                .unwrap_or(1.0);
            curve_or_device(|x| x.powf(gamma))
        }
        Some(b"ICCBased") => {
            let Some(st) = arr.get(1).map(|o| deref(doc, o)).and_then(|o| o.as_stream().ok()) else { return GrayTone::Unreadable };
            if st.dict.get(b"N").ok().and_then(|n| n.as_i64().ok()) != Some(1) {
                return GrayTone::Unreadable;
            }
            let bytes = if st.dict.has(b"Filter") { st.decompressed_content().ok() } else { Some(st.content.clone()) };
            match bytes.as_deref().and_then(icc_gray_trc) {
                Some(trc) => curve_or_device(|x| trc.eval(x)),
                None => GrayTone::Unreadable,
            }
        }
        _ => GrayTone::Device,
    }
}

fn srgb_encode(y: f64) -> f64 {
    if y <= 0.0031308 { 12.92 * y } else { 1.055 * y.powf(1.0 / 2.4) - 0.055 }
}

fn srgb_lut(y_of: impl Fn(f64) -> f64) -> [u8; 256] {
    let mut lut = [0u8; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let y = y_of(i as f64 / 255.0).clamp(0.0, 1.0);
        *slot = (srgb_encode(y) * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8;
    }
    lut
}

fn lut_distance(lut: &[u8; 256]) -> u8 {
    lut.iter().enumerate().map(|(i, &v)| v.abs_diff(i as u8)).max().unwrap_or(0)
}

/// A curve no farther from `DeviceGray` than gamma 2.2 is (relabelled since the first version)
/// keeps the original samples.
fn curve_or_device(y_of: impl Fn(f64) -> f64) -> GrayTone {
    let lut = srgb_lut(y_of);
    if lut_distance(&lut) <= lut_distance(&srgb_lut(|x| x.powf(2.2))) {
        GrayTone::Device
    } else {
        GrayTone::Curve(Box::new(lut))
    }
}

/// Applies a [`GrayTone::Curve`] to 8-bit gray samples.
pub fn remap_gray(pixels: &mut [u8], lut: &[u8; 256]) {
    for p in pixels {
        *p = lut[*p as usize];
    }
}

/// The gray tone reproduction curve of an ICC profile (`kTRC`, type `curv` or `para`).
enum Trc {
    Table(Vec<f64>),
    Gamma(f64),
    Para(u16, [f64; 7]),
}

impl Trc {
    fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Trc::Gamma(g) => x.powf(*g),
            Trc::Table(t) => {
                let pos = x * (t.len() - 1) as f64;
                let i = (pos.floor() as usize).min(t.len() - 2);
                t[i] + (t[i + 1] - t[i]) * (pos - i as f64)
            }
            Trc::Para(kind, p) => {
                let [g, a, b, c, d, e, f] = *p;
                let pow = |v: f64| if v > 0.0 { v.powf(g) } else { 0.0 };
                match kind {
                    0 => x.powf(g),
                    1 => if x >= -b / a { pow(a * x + b) } else { 0.0 },
                    2 => if x >= -b / a { pow(a * x + b) + c } else { c },
                    3 => if x >= d { pow(a * x + b) } else { c * x },
                    _ => if x >= d { pow(a * x + b) + e } else { c * x + f },
                }
            }
        }
    }
}

/// Reads the `kTRC` tag of an ICC gray profile (ICC.1:2010 §9.2.30, `curv` §10.6, `para` §10.18).
/// None when the profile is not a valid gray profile (signature `acsp`, version 2–4), the tag
/// is missing or damaged, or the curve is not an increasing map of 0…1 into 0…1: a colour
/// engine would not use it either, and the RIP would fall back to another gray.
fn icc_gray_trc(p: &[u8]) -> Option<Trc> {
    let u16_at = |o: usize| p.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let u32_at = |o: usize| p.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let s15_at = |o: usize| u32_at(o).map(|v| f64::from(v as i32) / 65536.0);
    // a profile a colour engine accepts: signature, major version 2–4, gray data
    if p.len() < 132 || p.get(36..40)? != b"acsp" || !(2..=4).contains(&p[8]) || p.get(16..20)? != b"GRAY" {
        return None;
    }
    let count = u32_at(128)? as usize;
    let tag = (0..count.min(1024)).find_map(|i| {
        let e = 132 + 12 * i;
        (p.get(e..e + 4)? == b"kTRC").then(|| Some((u32_at(e + 4)? as usize, u32_at(e + 8)? as usize)))?
    })?;
    let (off, size) = tag;
    let end = off.checked_add(size)?;
    if end > p.len() || size < 12 {
        return None;
    }
    let trc = match p.get(off..off + 4)? {
        b"curv" => {
            let n = u32_at(off + 8)? as usize;
            if n > 65_536 || off + 12 + 2 * n > end {
                return None;
            }
            match n {
                0 => Trc::Gamma(1.0),
                1 => Trc::Gamma(f64::from(u16_at(off + 12)?) / 256.0),
                _ => Trc::Table((0..n).map(|i| u16_at(off + 12 + 2 * i).map(|v| f64::from(v) / 65535.0)).collect::<Option<Vec<_>>>()?),
            }
        }
        b"para" => {
            let kind = u16_at(off + 8)?;
            let needed = match kind {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => return None,
            };
            if off + 12 + 4 * needed > end {
                return None;
            }
            let mut v = [0.0; 7];
            for (i, slot) in v.iter_mut().enumerate().take(needed) {
                *slot = s15_at(off + 12 + 4 * i)?;
            }
            if kind >= 1 && v[1] == 0.0 {
                return None;
            }
            Trc::Para(kind, v)
        }
        _ => return None,
    };
    // a usable gray curve: finite, inside 0…1, never decreasing, black darker than white
    let ys: Vec<f64> = (0..=255).map(|i| trc.eval(f64::from(i) / 255.0)).collect();
    let sane = ys.iter().all(|y| y.is_finite() && (-1e-6..=1.0 + 1e-6).contains(y))
        && ys.windows(2).all(|w| w[1] >= w[0] - 1e-9)
        && ys[255] - ys[0] > 0.5;
    sane.then_some(trc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object, StringFormat};

    fn indexed(base: &str, n: u8, lookup: &[u8]) -> ColorSpaceInfo {
        ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some((base.into(), n, 1, lookup.to_vec())) }
    }

    #[test]
    fn reads_device_and_array_spaces() {
        let doc = Document::with_version("1.5");
        assert_eq!(read(&doc, &Object::Name(b"DeviceCMYK".to_vec()), None, 0).unwrap().components, 4);
        let idx = Object::Array(vec![
            Object::Name(b"Indexed".to_vec()),
            Object::Name(b"DeviceRGB".to_vec()),
            Object::Integer(1),
            Object::String(vec![255, 255, 255, 0, 0, 0], StringFormat::Hexadecimal),
        ]);
        let cs = read(&doc, &idx, None, 0).unwrap();
        assert_eq!(cs.name, "Indexed");
        assert!(image_ink_is_black(Some(&cs), None));
    }

    #[test]
    fn only_black_printed_as_black_is_black_ink() {
        let gray = ColorSpaceInfo::simple("DeviceGray", 1);
        assert!(image_ink_is_black(Some(&gray), None));
        assert!(image_ink_is_black(Some(&gray), Some((1.0, 0.0))));
        // /Decode [0.3 1]: the ink is gray 0.3, a tint
        assert!(!image_ink_is_black(Some(&gray), Some((0.3, 1.0))));
        assert!(image_ink_is_black(Some(&ColorSpaceInfo::simple("ICCBased", 1)), None));
        // multi-channel, spot, DeviceN: never black ink
        assert!(!image_ink_is_black(Some(&ColorSpaceInfo::simple("ICCBased", 4)), None));
        assert!(!image_ink_is_black(Some(&ColorSpaceInfo::simple("DeviceCMYK", 4)), None));
        assert!(!image_ink_is_black(Some(&ColorSpaceInfo::simple("Separation", 1)), None));
        assert!(!image_ink_is_black(Some(&ColorSpaceInfo::simple("DeviceN", 2)), None));
        assert!(!image_ink_is_black(None, None));
        // palettes: one pure black entry and one other colour
        assert!(image_ink_is_black(Some(&indexed("DeviceRGB", 3, &[255, 255, 255, 0, 0, 0])), None));
        assert!(image_ink_is_black(Some(&indexed("DeviceCMYK", 4, &[0, 0, 0, 0, 0, 0, 0, 255])), None));
        assert!(image_ink_is_black(Some(&indexed("DeviceRGB", 3, &[255, 230, 0, 0, 0, 0])), None), "black on yellow: the black is black");
        // white + red, a tint of black (K 90 %), a rich black: not black
        assert!(!image_ink_is_black(Some(&indexed("DeviceRGB", 3, &[255, 255, 255, 255, 0, 0])), None));
        assert!(!image_ink_is_black(Some(&indexed("DeviceCMYK", 4, &[0, 0, 0, 0, 0, 0, 0, 230])), None));
        assert!(!image_ink_is_black(Some(&indexed("DeviceCMYK", 4, &[0, 0, 0, 0, 60, 40, 40, 255])), None));
        assert!(!image_ink_is_black(Some(&indexed("DeviceGray", 1, &[30, 255])), None));
        // short lookup
        assert!(!image_ink_is_black(Some(&indexed("DeviceGray", 1, &[255])), None));
    }

    #[test]
    fn device_gray_safety() {
        let gray = ColorSpaceInfo::simple("DeviceGray", 1);
        let rgb = ColorSpaceInfo::simple("DeviceRGB", 3);
        assert!(safe_for_device_gray(Some(&gray), false));
        assert!(!safe_for_device_gray(Some(&rgb), false));
        assert!(safe_for_device_gray(Some(&rgb), true));
        assert!(!safe_for_device_gray(Some(&ColorSpaceInfo::simple("Separation", 1)), true));
        let idx = |base: &str, n: u8, lookup: Vec<u8>| ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some((base.into(), n, 1, lookup)) };
        // [white, black] and [black, white] (also through /Decode [1 0]) may become DeviceGray
        assert!(indexed_is_black_on_white(&idx("DeviceRGB", 3, vec![255, 255, 255, 0, 0, 0]), None));
        assert!(indexed_is_black_on_white(&idx("DeviceCMYK", 4, vec![0, 0, 0, 255, 0, 0, 0, 0]), None));
        assert!(indexed_is_black_on_white(&idx("DeviceGray", 1, vec![0, 255]), Some((1.0, 0.0))));
        // [yellow, black]: the yellow would become paper
        assert!(!indexed_is_black_on_white(&idx("DeviceRGB", 3, vec![255, 230, 0, 0, 0, 0]), None));
        assert!(!indexed_is_black_on_white(&idx("DeviceCMYK", 4, vec![0, 0, 255, 0, 0, 0, 0, 255]), None));
        // [black, black] or [white, white]: nothing to map
        assert!(!indexed_is_black_on_white(&idx("DeviceGray", 1, vec![0, 0]), None));
    }

    #[test]
    fn resolves_named_and_nested_indexed_spaces() {
        let mut doc = Document::with_version("1.5");
        let base_arr = Object::Array(vec![
            Object::Name(b"CalGray".to_vec()),
            dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] }.into(),
        ]);
        let base_id = doc.add_object(base_arr);
        let idx_arr = Object::Array(vec![
            Object::Name(b"Indexed".to_vec()),
            Object::Name(b"CSBase".to_vec()),
            Object::Integer(1),
            Object::String(vec![255, 0], StringFormat::Hexadecimal),
        ]);
        let idx_id = doc.add_object(idx_arr);
        let res = dictionary! {
            "ColorSpace" => dictionary! {
                "CSBase" => base_id,
                "CS0" => idx_id,
                "CSDirect" => vec![Object::Name(b"CalGray".to_vec()), dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] }.into()],
            }
        };
        let cs0 = Object::Name(b"CS0".to_vec());
        assert!(resolve_object(&doc, &cs0, Some(&res)).as_array().is_ok());
        assert_eq!(lookup_named(&doc, &Object::Name(b"CSBase".to_vec()), Some(&res)), Some(&Object::Reference(base_id)));
        let direct = Object::Name(b"CSDirect".to_vec());
        assert!(resolve_object(&doc, &direct, Some(&res)).as_array().is_ok());
        let info = read(&doc, &cs0, Some(&res), 0).unwrap();
        assert_eq!(info.name, "Indexed");
        let (_, n, hival, lookup) = info.indexed.as_ref().unwrap();
        assert_eq!((*n, *hival, lookup.as_slice()), (1, 1, &[255, 0][..]));
        assert!(image_ink_is_black(Some(&info), None));
    }

    #[test]
    fn indexed_separation_black_is_recognized_unlike_spot_separation() {
        let mut doc = Document::with_version("1.5");
        let tint = doc.add_object(dictionary! { "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1 });
        let idx = |name: &[u8]| {
            let sep = Object::Array(vec![
                Object::Name(b"Separation".to_vec()),
                Object::Name(name.to_vec()),
                Object::Name(b"DeviceCMYK".to_vec()),
                tint.into(),
            ]);
            Object::Array(vec![
                Object::Name(b"Indexed".to_vec()),
                sep,
                Object::Integer(1),
                Object::String(vec![0, 255], StringFormat::Hexadecimal),
            ])
        };
        let black_cs = read(&doc, &idx(b"Black"), None, 0).unwrap();
        assert!(image_ink_is_black(Some(&black_cs), None));
        assert!(safe_for_device_gray(Some(&black_cs), true));

        let spot_cs = read(&doc, &idx(b"PANTONE 185 C"), None, 0).unwrap();
        assert!(!image_ink_is_black(Some(&spot_cs), None));
        assert!(!safe_for_device_gray(Some(&spot_cs), true));
    }

    fn lut(t: &GrayTone) -> &[u8; 256] {
        match t {
            GrayTone::Curve(l) => l,
            other => panic!("expected a curve, got {other:?}"),
        }
    }

    #[test]
    fn calgray_tone_curves() {
        let doc = Document::with_version("1.5");
        let cal = |gamma: Option<f32>| {
            let mut d = dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] };
            if let Some(g) = gamma {
                d.set("Gamma", g);
            }
            Object::Array(vec![Object::Name(b"CalGray".to_vec()), d.into()])
        };
        // linear (default gamma 1): 160 → about 208 in sRGB
        let l = lut(&gray_tone(&doc, &cal(None), None)).to_owned();
        assert_eq!((l[0], l[255]), (0, 255));
        assert!((204..=212).contains(&l[160]), "linear 160 -> sRGB ~208, got {}", l[160]);
        // gamma 2.2 is relabelled, as DeviceGray is
        assert_eq!(gray_tone(&doc, &cal(Some(2.2)), None), GrayTone::Device);
        assert_eq!(gray_tone(&doc, &Object::Name(b"DeviceGray".to_vec()), None), GrayTone::Device);
        let mut px = vec![0u8, 160, 255];
        remap_gray(&mut px, &l);
        assert_eq!((px[0], px[2]), (0, 255));
    }

    /// A minimal ICC gray profile: header, one `kTRC` tag.
    pub(crate) fn icc_gray(trc: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 132];
        p[8..12].copy_from_slice(&0x0420_0000u32.to_be_bytes());
        p[12..16].copy_from_slice(b"mntr");
        p[16..20].copy_from_slice(b"GRAY");
        p[20..24].copy_from_slice(b"XYZ ");
        p[36..40].copy_from_slice(b"acsp");
        p[128..132].copy_from_slice(&1u32.to_be_bytes());
        let off = 132 + 12;
        p.extend_from_slice(b"kTRC");
        p.extend_from_slice(&(off as u32).to_be_bytes());
        p.extend_from_slice(&(trc.len() as u32).to_be_bytes());
        p.extend_from_slice(trc);
        let n = p.len() as u32;
        p[0..4].copy_from_slice(&n.to_be_bytes());
        p
    }

    pub(crate) fn curv(values: &[u16]) -> Vec<u8> {
        let mut t = b"curv\0\0\0\0".to_vec();
        t.extend_from_slice(&(values.len() as u32).to_be_bytes());
        for v in values {
            t.extend_from_slice(&v.to_be_bytes());
        }
        t
    }

    fn icc_space(doc: &mut Document, profile: Vec<u8>, n: i64) -> Object {
        let id = doc.add_object(lopdf::Stream::new(dictionary! { "N" => n }, profile));
        Object::Array(vec![Object::Name(b"ICCBased".to_vec()), id.into()])
    }

    #[test]
    fn icc_gray_tone_curves() {
        let mut doc = Document::with_version("1.5");
        // "dot gain": a table that darkens the midtones (sample 128 → Y ≈ 0.10)
        let table: Vec<u16> = (0..=255u32).map(|i| ((f64::from(i) / 255.0).powf(3.3) * 65535.0).round() as u16).collect();
        let dot_gain = icc_space(&mut doc, icc_gray(&curv(&table)), 1);
        let l = lut(&gray_tone(&doc, &dot_gain, None)).to_owned();
        assert_eq!((l[0], l[255]), (0, 255));
        assert!(l[128] < 100, "a darker curve must darken the DeviceGray midtones, got {}", l[128]);
        // gamma as one entry (u8Fixed8): 2.2 relabelled, 1.0 remapped
        let g22 = icc_space(&mut doc, icc_gray(&curv(&[(2.2f64 * 256.0).round() as u16])), 1);
        assert_eq!(gray_tone(&doc, &g22, None), GrayTone::Device);
        let g10 = icc_space(&mut doc, icc_gray(&curv(&[256])), 1);
        assert!(matches!(gray_tone(&doc, &g10, None), GrayTone::Curve(_)));
        // parametric type 0, gamma 1.8 (s15Fixed16)
        let mut para = b"para\0\0\0\0\0\0\0\0".to_vec();
        para.extend_from_slice(&((1.8f64 * 65536.0) as i32).to_be_bytes());
        let p18 = icc_space(&mut doc, icc_gray(&para), 1);
        assert!(matches!(gray_tone(&doc, &p18, None), GrayTone::Curve(_)));
        // unreadable: no kTRC, an RGB profile, damaged, decreasing curve, N ≠ 1
        let mut no_trc = icc_gray(&curv(&[256]));
        no_trc[132..136].copy_from_slice(b"wtpt");
        let bad = [
            icc_space(&mut doc, no_trc, 1),
            icc_space(&mut doc, { let mut p = icc_gray(&curv(&[256])); p[16..20].copy_from_slice(b"RGB "); p }, 1),
            icc_space(&mut doc, icc_gray(&curv(&[256]))[..140].to_vec(), 1),
            icc_space(&mut doc, icc_gray(&curv(&[65535, 0])), 1),
            icc_space(&mut doc, icc_gray(&curv(&[256])), 3),
            icc_space(&mut doc, { let mut p = icc_gray(&curv(&[256])); p[8] = 0; p }, 1),
            icc_space(&mut doc, { let mut p = icc_gray(&curv(&[256])); p[36..40].copy_from_slice(b"xxxx"); p }, 1),
        ];
        for b in &bad {
            assert_eq!(gray_tone(&doc, b, None), GrayTone::Unreadable, "{b:?}");
        }
    }
}
