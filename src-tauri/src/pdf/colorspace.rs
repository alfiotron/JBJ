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

/// Lookup entry perceived as black (Java `isLookupEntryBlack`), including `Indexed` over `/Separation /Black`.
fn lookup_entry_black(lookup: &[u8], off: usize, n: usize, base: &str) -> bool {
    if off + n > lookup.len() || base == "Separation" {
        return false;
    }
    let v = &lookup[off..off + n];
    if base == "Separation:Black" {
        return n == 1 && v[0] > 204;
    }
    match n {
        1 => v[0] < 32,
        3 => v.iter().all(|&x| x < 32),
        4 => {
            let cmy_low = v[0] < 32 && v[1] < 32 && v[2] < 32;
            cmy_low && v[3] > 204 // includes K = 255
        }
        _ => false,
    }
}

/// Non-stencil bitmap: is the ink (the "on" color) black? (Java `isBitmapInkBlack`)
pub fn bitmap_ink_is_black(cs: Option<&ColorSpaceInfo>) -> bool {
    let Some(cs) = cs else { return false };
    match cs.name.as_str() {
        "DeviceN" | "Separation" | "Separation:Black" => false,
        "Indexed" => {
            let Some((base, n, hival, lookup)) = &cs.indexed else { return false };
            if *hival < 1 || base == "DeviceN" {
                return false;
            }
            let n = *n as usize;
            let needed = (*hival as usize + 1) * n;
            if lookup.len() < needed {
                return false;
            }
            (0..=*hival as usize).any(|i| lookup_entry_black(lookup, i * n, n, base))
        }
        _ => true,
    }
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

/// Returns the `/Gamma` exponent (ISO 32000-1 Table 64, default `1.0`) if `obj` resolves to `/CalGray`.
pub fn calgray_gamma(doc: &Document, obj: &Object, resources: Option<&Dictionary>) -> Option<f64> {
    let resolved = resolve_object(doc, obj, resources);
    if resolved.as_name().ok() == Some(b"CalGray") {
        return Some(1.0);
    }
    let arr = resolved.as_array().ok()?;
    let family = arr.first().map(|o| deref(doc, o)).and_then(|o| o.as_name().ok())?;
    if family != b"CalGray" {
        return None;
    }
    let gamma = arr
        .get(1)
        .map(|o| deref(doc, o))
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Gamma").ok())
        .map(|o| deref(doc, o))
        .and_then(|o| match o {
            Object::Integer(i) => Some(*i as f64),
            Object::Real(r) => Some(*r as f64),
            _ => None,
        })
        .filter(|g| g.is_finite() && *g > 0.0)
        .unwrap_or(1.0);
    Some(gamma)
}

/// Remaps 8-bit grayscale samples encoded in `CalGray(gamma)` (`Y = A^gamma`) into sRGB `DeviceGray`.
pub fn remap_calgray_pixels_to_srgb(pixels: &mut [u8], gamma: f64) {
    if !gamma.is_finite() || gamma <= 0.0 {
        return;
    }
    let mut lut = [0u8; 256];
    lut[255] = 255;
    for (i, slot) in lut.iter_mut().enumerate().take(255).skip(1) {
        let y = (i as f64 / 255.0).powf(gamma);
        let s = if y <= 0.0031308 { 12.92 * y } else { 1.055 * y.powf(1.0 / 2.4) - 0.055 };
        *slot = (s * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8;
    }
    for p in pixels {
        *p = lut[*p as usize];
    }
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
        assert!(bitmap_ink_is_black(Some(&cs)));
    }

    #[test]
    fn ink_rules_match_java() {
        assert!(bitmap_ink_is_black(Some(&ColorSpaceInfo::simple("DeviceGray", 1))));
        assert!(bitmap_ink_is_black(Some(&ColorSpaceInfo::simple("ICCBased", 4))));
        assert!(!bitmap_ink_is_black(Some(&ColorSpaceInfo::simple("Separation", 1))));
        assert!(!bitmap_ink_is_black(Some(&ColorSpaceInfo::simple("DeviceN", 2))));
        assert!(!bitmap_ink_is_black(None));
        // white + red: not black
        assert!(!bitmap_ink_is_black(Some(&indexed("DeviceRGB", 3, &[255, 255, 255, 255, 0, 0]))));
        // CMYK rich black with low CMY
        assert!(bitmap_ink_is_black(Some(&indexed("DeviceCMYK", 4, &[0, 0, 0, 0, 10, 10, 10, 230]))));
        // CMYK with high cyan is not black
        assert!(!bitmap_ink_is_black(Some(&indexed("DeviceCMYK", 4, &[0, 0, 0, 0, 200, 10, 10, 255]))));
        // short lookup
        assert!(!bitmap_ink_is_black(Some(&indexed("DeviceGray", 1, &[255]))));
    }

    #[test]
    fn device_gray_safety() {
        let gray = ColorSpaceInfo::simple("DeviceGray", 1);
        let rgb = ColorSpaceInfo::simple("DeviceRGB", 3);
        assert!(safe_for_device_gray(Some(&gray), false));
        assert!(!safe_for_device_gray(Some(&rgb), false));
        assert!(safe_for_device_gray(Some(&rgb), true));
        assert!(!safe_for_device_gray(Some(&ColorSpaceInfo::simple("Separation", 1)), true));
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
        assert!(bitmap_ink_is_black(Some(&info)));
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
        assert!(bitmap_ink_is_black(Some(&black_cs)));
        assert!(safe_for_device_gray(Some(&black_cs), true));

        let spot_cs = read(&doc, &idx(b"PANTONE 185 C"), None, 0).unwrap();
        assert!(!bitmap_ink_is_black(Some(&spot_cs)));
        assert!(!safe_for_device_gray(Some(&spot_cs), true));
    }

    #[test]
    fn calgray_gamma_reads_and_remaps_to_srgb() {
        let doc = Document::with_version("1.5");
        let g_default = Object::Array(vec![
            Object::Name(b"CalGray".to_vec()),
            dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] }.into(),
        ]);
        let g_22 = Object::Array(vec![
            Object::Name(b"CalGray".to_vec()),
            dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()], "Gamma" => 2.2f32 }.into(),
        ]);
        assert_eq!(calgray_gamma(&doc, &g_default, None), Some(1.0));
        assert!((calgray_gamma(&doc, &g_22, None).unwrap() - 2.2).abs() < 1e-6);
        assert_eq!(calgray_gamma(&doc, &Object::Name(b"DeviceGray".to_vec()), None), None);

        let mut linear = vec![0u8, 160, 255];
        remap_calgray_pixels_to_srgb(&mut linear, 1.0);
        assert_eq!((linear[0], linear[2]), (0, 255));
        assert!((204..=212).contains(&linear[1]), "linear 160 -> sRGB ~208, got {}", linear[1]);

        let mut already_22 = vec![0u8, 160, 255];
        remap_calgray_pixels_to_srgb(&mut already_22, 2.2);
        assert_eq!((already_22[0], already_22[2]), (0, 255));
        assert!(already_22[1].abs_diff(160) <= 5, "gamma 2.2 stays ~160, got {}", already_22[1]);
    }
}
