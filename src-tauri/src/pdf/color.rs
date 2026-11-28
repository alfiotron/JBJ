//! Black level and DeviceGray changes on image XObjects and stencil fills
//! (Java: `convertImageToDeviceGray`, `recolorIndexedBlack`, `findEffectiveFillAtDo`,
//! `recolorMaskFill`, `convertMaskFillToDeviceGray`).

use super::colorspace;
use lopdf::{Dictionary, Document, Object, StringFormat};

/// Change of the fill color used by a stencil mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FillChange {
    /// Keep the color space, black becomes `level` (1.0 = full black).
    Recolor(f32),
    /// Fill becomes DeviceGray `1 − level`.
    DeviceGray(f32),
}

/// Java `convertImageToDeviceGray` on a non-stencil image: /ColorSpace DeviceGray; for 1-bit
/// images /Decode encodes the polarity (`empty_bit`) and the black level.
pub fn to_device_gray(dict: &mut Dictionary, empty_bit: u8, black_level: f32) {
    if matches!(dict.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()), Some(true)) {
        return;
    }
    let bits = dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()).unwrap_or(1);
    dict.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
    if bits == 1 {
        dict.set("BitsPerComponent", 1);
        let gray_of_black = 1.0 - black_level.clamp(0.0, 1.0);
        let decode = if empty_bit == 0 { vec![Object::Real(1.0), Object::Real(gray_of_black)] } else { vec![Object::Real(gray_of_black), Object::Real(1.0)] };
        dict.set("Decode", Object::Array(decode));
    }
}

/// Java `recolorIndexedBlack`: pure-black lookup entries take the black level.
/// Returns true when the color space was changed.
pub fn recolor_indexed_black(doc: &Document, dict: &mut Dictionary, level: f32) -> bool {
    recolor_indexed_black_with_resources(doc, dict, None, level)
}

/// As [`recolor_indexed_black`], resolving named `/ColorSpace` entries against `resources`.
pub fn recolor_indexed_black_with_resources(
    doc: &Document,
    dict: &mut Dictionary,
    resources: Option<&Dictionary>,
    level: f32,
) -> bool {
    let Some(cs_obj) = dict.get(b"ColorSpace").ok().cloned() else { return false };
    let Some(cs) = colorspace::read(doc, &cs_obj, resources, 0) else { return false };
    let Some((base, n, hival, lookup)) = cs.indexed else { return false };
    let n = n as usize;
    if hival < 0 || lookup.len() < (hival as usize + 1) * n {
        return false;
    }
    let to255 = |v: f32| (255.0 * v + 0.5).floor().clamp(0.0, 255.0) as u8;
    let mut new = lookup.clone();
    let mut changed = false;
    for i in 0..=hival as usize {
        let e = &mut new[i * n..i * n + n];
        match (base.as_str(), n) {
            ("Separation", 1) => {
                if e[0] == 255 {
                    e[0] = to255(level);
                    changed = true;
                }
            }
            (_, 1) => {
                if e[0] == 0 {
                    e[0] = to255(1.0 - level);
                    changed = true;
                }
            }
            (_, 3) => {
                if e == [0, 0, 0] {
                    let v = to255(1.0 - level);
                    e.copy_from_slice(&[v, v, v]);
                    changed = true;
                }
            }
            (_, 4) => {
                if e == [0, 0, 0, 255] {
                    e[3] = to255(level);
                    changed = true;
                }
            }
            _ => return false,
        }
    }
    if !changed {
        return false;
    }
    // same array, new lookup string (the base and hival objects are kept as they were)
    let resolved = colorspace::resolve_object(doc, &cs_obj, resources);
    let Ok(mut items) = resolved.as_array().cloned() else { return false };
    if items.len() < 4 {
        return false;
    }
    if let Some(base_obj) = items.get(1) {
        if let Some(resolved_base) = colorspace::lookup_named(doc, base_obj, resources) {
            items[1] = resolved_base.clone();
        }
    }
    items[3] = Object::String(new, StringFormat::Hexadecimal);
    dict.set("ColorSpace", Object::Array(items));
    true
}

/// The non-stroking fill in force (Java `FillState`): operator and its numeric operands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fill {
    /// None: no setter seen in this stream (PDF default: DeviceGray black).
    pub op: Option<String>,
    pub values: Vec<f64>,
}

impl Fill {
    pub fn is_black(&self) -> bool {
        let v = &self.values;
        match (self.op.as_deref(), v.len()) {
            (None, _) => true,
            (Some("g"), 1) => v[0] <= 0.05,
            (Some("rg"), 3) => v.iter().all(|&x| x <= 0.05),
            (Some("k"), 4) => v[0] <= 0.05 && v[1] <= 0.05 && v[2] <= 0.05 && v[3] >= 0.95,
            (Some("sc" | "scn"), 1) => v[0] <= 0.05,
            (Some("sc" | "scn"), 3) => v.iter().all(|&x| x <= 0.05),
            (Some("sc" | "scn"), 4) => v[0] <= 0.05 && v[1] <= 0.05 && v[2] <= 0.05 && v[3] >= 0.95,
            _ => false,
        }
    }
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

/// Updates `fill` for a fill operator (g / rg / k / sc / scn); other operators are ignored.
pub fn track(fill: &mut Fill, op: &str, operands: &[Object]) {
    match op {
        "g" | "rg" | "k" => {
            let need = match op { "g" => 1, "rg" => 3, _ => 4 };
            let v: Vec<f64> = operands.iter().filter_map(num).collect();
            if v.len() == need {
                *fill = Fill { op: Some(op.to_string()), values: v };
            }
        }
        "sc" | "scn" => {
            // a trailing name (pattern) means no plain color: counted as 0 operands, like Java
            let v: Vec<f64> = if operands.last().is_some_and(|o| matches!(o, Object::Name(_))) { vec![] } else { operands.iter().filter_map(num).collect() };
            *fill = Fill { op: Some(op.to_string()), values: v };
        }
        _ => {}
    }
}

fn real(v: f64) -> Object {
    Object::Real(v as f32)
}

/// Operators to set before drawing a stencil, or None if the fill stays as it is
/// (not black — an intentional color — or nothing to change).
pub fn fill_ops(current: &Fill, change: FillChange) -> Option<Vec<lopdf::content::Operation>> {
    use lopdf::content::Operation as Op;
    if !current.is_black() {
        return None;
    }
    match change {
        FillChange::DeviceGray(level) => {
            let level = level.clamp(0.0, 1.0) as f64;
            if current.op.is_none() && level >= 0.99 {
                return None; // default DeviceGray black is already right
            }
            Some(vec![Op::new("g", vec![real(1.0 - level)])])
        }
        FillChange::Recolor(level) => {
            let l = level as f64;
            if l >= 0.99 {
                return None;
            }
            let v = 1.0 - l;
            let vals = &current.values;
            Some(match (current.op.as_deref(), vals.len()) {
                (None, _) | (Some("g"), _) => vec![Op::new("g", vec![real(v)])],
                (Some("rg"), _) => vec![Op::new("rg", vec![real(v), real(v), real(v)])],
                (Some("k"), _) => vec![Op::new("k", vec![real(0.0), real(0.0), real(0.0), real(l)])],
                (Some(op @ ("sc" | "scn")), 1) => vec![Op::new(op, vec![real(v)])],
                (Some(op @ ("sc" | "scn")), 3) => vec![Op::new(op, vec![real(v), real(v), real(v)])],
                (Some(op @ ("sc" | "scn")), 4) => vec![Op::new(op, vec![real(vals[0]), real(vals[1]), real(vals[2]), real(l)])],
                _ => return None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn device_gray_decode_follows_polarity_and_level() {
        let mut d = dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceRGB" };
        to_device_gray(&mut d, 1, 0.7);
        assert_eq!(d.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
        let dec: Vec<f32> = d.get(b"Decode").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
        assert!((dec[0] - 0.3).abs() < 1e-6 && dec[1] == 1.0);
        let mut d = dictionary! { "BitsPerComponent" => 1 };
        to_device_gray(&mut d, 0, 1.0);
        let dec: Vec<f32> = d.get(b"Decode").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
        assert_eq!(dec, vec![1.0, 0.0]);
        let mut m = dictionary! { "ImageMask" => true };
        to_device_gray(&mut m, 1, 1.0);
        assert!(m.get(b"ColorSpace").is_err(), "stencils are left alone");
    }

    #[test]
    fn indexed_black_is_lightened() {
        let doc = Document::with_version("1.5");
        let mut d = dictionary! { "ColorSpace" => vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), 1.into(),
            Object::String(vec![0, 0, 0, 0, 0, 0, 0, 255], StringFormat::Hexadecimal)] };
        assert!(recolor_indexed_black(&doc, &mut d, 0.7));
        let arr = d.get(b"ColorSpace").unwrap().as_array().unwrap();
        assert_eq!(arr[3].as_str().unwrap(), &[0, 0, 0, 0, 0, 0, 0, 179]); // round(255×0.7)
        assert!(!recolor_indexed_black(&doc, &mut d, 0.7), "no pure black left");
    }

    #[test]
    fn named_indexed_colorspace_is_recolored_with_resolved_base() {
        let mut doc = Document::with_version("1.5");
        let icc = doc.add_object(lopdf::Stream::new(dictionary! { "N" => 3 }, vec![]));
        let icc_cs = doc.add_object(Object::Array(vec![Object::Name(b"ICCBased".to_vec()), Object::Reference(icc)]));
        let resources = dictionary! {
            "ColorSpace" => dictionary! {
                "CSBase" => icc_cs,
                "CS0" => vec![
                    Object::Name(b"Indexed".to_vec()),
                    Object::Name(b"CSBase".to_vec()),
                    1.into(),
                    Object::String(vec![255, 255, 255, 0, 0, 0], StringFormat::Hexadecimal),
                ],
            }
        };
        let mut d = dictionary! { "ColorSpace" => Object::Name(b"CS0".to_vec()) };
        assert!(recolor_indexed_black_with_resources(&doc, &mut d, Some(&resources), 0.7));
        let arr = d.get(b"ColorSpace").unwrap().as_array().unwrap();
        assert_eq!(arr[1], Object::Reference(icc_cs));
        assert_eq!(arr[3].as_str().unwrap(), &[255, 255, 255, 77, 77, 77]);
        // original resource in /Resources /ColorSpace must stay untouched
        let cs0 = resources.get(b"ColorSpace").unwrap().as_dict().unwrap().get(b"CS0").unwrap().as_array().unwrap();
        assert_eq!(cs0[3].as_str().unwrap(), &[255, 255, 255, 0, 0, 0]);
    }

    #[test]
    fn fill_rules_match_java() {
        let mut f = Fill::default();
        assert!(fill_ops(&f, FillChange::DeviceGray(1.0)).is_none());
        assert!(fill_ops(&f, FillChange::DeviceGray(0.8)).is_some());
        track(&mut f, "k", &[0.into(), 0.into(), 0.into(), 1.into()]);
        let ops = fill_ops(&f, FillChange::Recolor(0.7)).unwrap();
        assert_eq!(ops[0].operator, "k");
        assert!((ops[0].operands[3].as_float().unwrap() - 0.7).abs() < 1e-6);
        let ops = fill_ops(&f, FillChange::DeviceGray(1.0)).unwrap();
        assert_eq!(ops[0].operator, "g");
        track(&mut f, "rg", &[1.into(), 0.into(), 0.into()]);
        assert!(fill_ops(&f, FillChange::DeviceGray(1.0)).is_none(), "red stays red");
        track(&mut f, "scn", &[Object::Name(b"P0".to_vec())]);
        assert!(!f.is_black());
    }
}
