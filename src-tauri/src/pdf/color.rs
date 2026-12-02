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
    // a Separation Black base whose alternate is a threshold: its tints are not safe to change
    if base == "Separation:Black" {
        let resolved = colorspace::resolve_object(doc, &cs_obj, resources);
        let base_obj = resolved.as_array().ok().and_then(|a| a.get(1)).map(|b| colorspace::lookup_named(doc, b, resources).unwrap_or(b));
        if !base_obj.is_some_and(|b| crate::pdf::conform::separation_black_follows_tint(doc, b)) {
            return false;
        }
    }
    let mut new = lookup.clone();
    let mut changed = false;
    for i in 0..=hival as usize {
        let e = &mut new[i * n..i * n + n];
        match (base.as_str(), n) {
            ("Separation:Black", 1) => {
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

/// Colour space of the non-stroking fill, as far as "is it black?" needs to know.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Space {
    /// PDF default, `g`, or `/DeviceGray cs`.
    #[default]
    DeviceGray,
    DeviceRGB,
    DeviceCMYK,
    /// ICCBased with 1 component, CalGray.
    Gray,
    /// ICCBased with 3 components, CalRGB.
    Rgb,
    /// ICCBased with 4 components.
    Cmyk,
    /// Separation whose colorant is `Black`.
    SepBlack,
    /// Separation `Black` whose alternate does not print tints as tints (a threshold, as some
    /// layout programs export 1-bit art): black for the screen and DeviceGray, but its tint
    /// is never changed (see [`crate::pdf::conform::separation_black_follows_tint`]).
    SepBlackStep,
    /// Separation (spot), DeviceN, Indexed, Lab, Pattern, unknown: never treated as black.
    Other,
}

/// The non-stroking fill in force: colour space, last operator, its numeric operands, and overprint state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fill {
    pub space: Space,
    /// None: nothing set yet (PDF default: DeviceGray black).
    pub op: Option<String>,
    pub values: Vec<f64>,
    /// Effective non-stroking overprint (`/op`, else `/OP` per ISO 32000-1 Table 58).
    pub overprint: bool,
}

/// Tolerance of "pure black" on fill values (rounding of the numbers written in the PDF).
const BLACK_EPS: f64 = 0.002;

impl Fill {
    /// Black printed as black: gray 0, RGB 0 0 0, CMYK 0 0 0 100 or the `Black` separation at
    /// 100 %. Not a tint of black (K 95 %), not a rich black (C, M or Y under the K), not a spot
    /// colour, DeviceN, pattern or anything else: the blue-noise holes, the K value and
    /// DeviceGray are only for this black.
    pub fn is_black(&self) -> bool {
        let v = &self.values;
        if self.op.is_none() && self.space == Space::DeviceGray {
            return true;
        }
        let zero = |x: f64| x <= BLACK_EPS;
        let full = |x: f64| x >= 1.0 - BLACK_EPS;
        match (self.space, v.len()) {
            (Space::DeviceGray | Space::Gray, 1) => zero(v[0]),
            (Space::DeviceRGB | Space::Rgb, 3) => v.iter().all(|&x| zero(x)),
            (Space::DeviceCMYK | Space::Cmyk, 4) => zero(v[0]) && zero(v[1]) && zero(v[2]) && full(v[3]),
            (Space::SepBlack | Space::SepBlackStep, 1) => full(v[0]),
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

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
}

/// Non-stroking overprint specified by ExtGState `gs_name`: `/op`, else `/OP` if `/op` is omitted.
pub fn extgstate_overprint(doc: &Document, gs_name: &[u8], resources: Option<&Dictionary>) -> Option<bool> {
    let res = resources?;
    let gs_dict = deref(doc, res.get(b"ExtGState").ok()?).as_dict().ok()?;
    let entry = deref(doc, gs_dict.get(gs_name).ok()?).as_dict().ok()?;
    if let Ok(op) = entry.get(b"op") {
        if let Ok(b) = deref(doc, op).as_bool() {
            return Some(b);
        }
    }
    if let Ok(op_stroke) = entry.get(b"OP") {
        if let Ok(b) = deref(doc, op_stroke).as_bool() {
            return Some(b);
        }
    }
    None
}

/// Space of a built-in colour space name (anything else: `Other`).
pub fn builtin_space(name: &[u8]) -> Space {
    match name {
        b"DeviceGray" | b"G" => Space::DeviceGray,
        b"DeviceRGB" | b"RGB" => Space::DeviceRGB,
        b"DeviceCMYK" | b"CMYK" => Space::DeviceCMYK,
        b"CalGray" => Space::Gray,
        _ => Space::Other,
    }
}

/// Space of the operand of `cs`, resolving names in the `/ColorSpace` resources.
pub fn space_of(doc: &Document, name: &[u8], resources: Option<&Dictionary>) -> Space {
    if colorspace::is_builtin_name(name) {
        return builtin_space(name);
    }
    let obj = Object::Name(name.to_vec());
    if let Ok(arr) = colorspace::resolve_object(doc, &obj, resources).as_array() {
        let item = |i: usize| arr.get(i).map(|o| doc.dereference(o).map(|(_, x)| x).unwrap_or(o)).and_then(|o| o.as_name().ok());
        if item(0) == Some(b"Separation".as_slice()) {
            if item(1) != Some(b"Black".as_slice()) {
                return Space::Other;
            }
            let sep = colorspace::resolve_object(doc, &obj, resources);
            return if crate::pdf::conform::separation_black_follows_tint(doc, sep) { Space::SepBlack } else { Space::SepBlackStep };
        }
    }
    match colorspace::read(doc, &obj, resources, 0) {
        Some(cs) => match (cs.name.as_str(), cs.components) {
            ("DeviceGray", _) => Space::DeviceGray,
            ("DeviceRGB", _) => Space::DeviceRGB,
            ("DeviceCMYK", _) => Space::DeviceCMYK,
            ("CalGray", _) | ("ICCBased", 1) => Space::Gray,
            ("CalRGB", _) | ("ICCBased", 3) => Space::Rgb,
            ("ICCBased", 4) => Space::Cmyk,
            _ => Space::Other,
        },
        None => Space::Other,
    }
}

/// Initial colour a `cs` sets (PDF 32000 8.6): 0 for every component, except DeviceCMYK
/// (0 0 0 1) and Separation (tint 1).
fn initial_values(space: Space) -> Vec<f64> {
    match space {
        Space::DeviceGray | Space::Gray => vec![0.0],
        Space::DeviceRGB | Space::Rgb => vec![0.0; 3],
        Space::DeviceCMYK => vec![0.0, 0.0, 0.0, 1.0],
        Space::Cmyk => vec![0.0; 4],
        Space::SepBlack | Space::SepBlackStep => vec![1.0],
        Space::Other => vec![],
    }
}

/// Updates `fill` from content-stream tokens (`g`/`rg`/`k`/`cs`/`sc`/`scn`/`gs`).
pub fn track_tok(
    fill: &mut Fill,
    op: &[u8],
    operands: &[super::content::Tok],
    space_of: &dyn Fn(&[u8]) -> Space,
    overprint_of: &dyn Fn(&[u8]) -> Option<bool>,
) {
    let overprint = fill.overprint;
    match op {
        b"g" | b"rg" | b"k" => {
            let (need, space) = match op {
                b"g" => (1, Space::DeviceGray),
                b"rg" => (3, Space::DeviceRGB),
                _ => (4, Space::DeviceCMYK),
            };
            let v: Vec<f64> = operands.iter().filter_map(super::content::Tok::as_num).collect();
            if v.len() == need {
                *fill = Fill { space, op: Some(String::from_utf8_lossy(op).into_owned()), values: v, overprint };
            }
        }
        b"cs" => {
            if let Some(name) = operands.last().and_then(super::content::Tok::as_name) {
                let space = space_of(name);
                *fill = Fill { space, op: Some("cs".into()), values: initial_values(space), overprint };
            }
        }
        b"sc" | b"scn" => {
            let v: Vec<f64> = if operands.last().is_some_and(|t| t.as_name().is_some()) {
                vec![]
            } else {
                operands.iter().filter_map(super::content::Tok::as_num).collect()
            };
            fill.op = Some(String::from_utf8_lossy(op).into_owned());
            fill.values = v;
        }
        b"gs" => {
            if let Some(name) = operands.last().and_then(super::content::Tok::as_name) {
                if let Some(flag) = overprint_of(name) {
                    fill.overprint = flag;
                }
            }
        }
        _ => {}
    }
}

/// Updates `fill` for a fill operator (g / rg / k / cs / sc / scn); other operators are
/// ignored. `space_of` resolves the colour space named by `cs`.
pub fn track(fill: &mut Fill, op: &str, operands: &[Object], space_of: &dyn Fn(&[u8]) -> Space) {
    let overprint = fill.overprint;
    match op {
        "g" | "rg" | "k" => {
            let (need, space) = match op {
                "g" => (1, Space::DeviceGray),
                "rg" => (3, Space::DeviceRGB),
                _ => (4, Space::DeviceCMYK),
            };
            let v: Vec<f64> = operands.iter().filter_map(num).collect();
            if v.len() == need {
                *fill = Fill { space, op: Some(op.to_string()), values: v, overprint };
            }
        }
        "cs" => {
            if let Some(name) = operands.last().and_then(|o| o.as_name().ok()) {
                let space = space_of(name);
                *fill = Fill { space, op: Some("cs".into()), values: initial_values(space), overprint };
            }
        }
        "sc" | "scn" => {
            // a trailing name (pattern) means no plain colour
            let v: Vec<f64> = if operands.last().is_some_and(|o| matches!(o, Object::Name(_))) { vec![] } else { operands.iter().filter_map(num).collect() };
            fill.op = Some(op.to_string());
            fill.values = v;
        }
        _ => {}
    }
}

fn real(v: f64) -> Object {
    Object::Real(v as f32)
}

/// Operators to set before drawing a stencil, or None if the fill stays as it is
/// (not black — an intentional colour — or nothing to change).
pub fn fill_ops(current: &Fill, change: FillChange) -> Option<Vec<lopdf::content::Operation>> {
    use lopdf::content::Operation as Op;
    if !current.is_black() {
        return None;
    }
    match change {
        FillChange::DeviceGray(level) => {
            let level = level.clamp(0.0, 1.0) as f64;
            if current.op.is_none() && level >= crate::settings::K_SOLID as f64 {
                return None; // default DeviceGray black is already right
            }
            Some(vec![Op::new("g", vec![real(1.0 - level)])])
        }
        FillChange::Recolor(level) => {
            let l = level as f64;
            if l >= crate::settings::K_SOLID as f64 || current.space == Space::SepBlackStep {
                return None;
            }
            let v = 1.0 - l;
            let vals = &current.values;
            Some(match current.space {
                Space::DeviceGray => vec![Op::new("g", vec![real(v)])],
                Space::DeviceRGB => vec![Op::new("rg", vec![real(v), real(v), real(v)])],
                Space::DeviceCMYK => vec![Op::new("k", vec![real(0.0), real(0.0), real(0.0), real(l)])],
                Space::Gray => vec![Op::new("scn", vec![real(v)])],
                Space::Rgb => vec![Op::new("scn", vec![real(v), real(v), real(v)])],
                Space::Cmyk => vec![Op::new("scn", vec![real(vals[0]), real(vals[1]), real(vals[2]), real(l)])],
                Space::SepBlack => vec![Op::new("scn", vec![real(l)])],
                Space::SepBlackStep | Space::Other => return None,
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
    fn fill_rules() {
        let b = &builtin_space;
        let mut f = Fill::default();
        assert!(fill_ops(&f, FillChange::DeviceGray(1.0)).is_none());
        assert!(fill_ops(&f, FillChange::DeviceGray(0.8)).is_some());
        track(&mut f, "k", &[0.into(), 0.into(), 0.into(), 1.into()], b);
        let ops = fill_ops(&f, FillChange::Recolor(0.7)).unwrap();
        assert_eq!(ops[0].operator, "k");
        assert!((ops[0].operands[3].as_float().unwrap() - 0.7).abs() < 1e-6);
        let ops = fill_ops(&f, FillChange::DeviceGray(1.0)).unwrap();
        assert_eq!(ops[0].operator, "g");
        track(&mut f, "rg", &[1.into(), 0.into(), 0.into()], b);
        assert!(fill_ops(&f, FillChange::DeviceGray(1.0)).is_none(), "red stays red");
        track(&mut f, "scn", &[Object::Name(b"P0".to_vec())], b);
        assert!(!f.is_black());
    }

    /// `cs` sets the initial colour of the space (PDF 32000 8.6), resolved by name.
    #[test]
    fn cs_sets_the_initial_colour_of_its_space() {
        let mut doc = Document::with_version("1.5");
        let tint = doc.add_object(dictionary! { "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1,
            "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 0.into(), 0.into(), 1.into()] });
        let icc4 = doc.add_object(lopdf::Stream::new(dictionary! { "N" => 4 }, vec![]));
        let icc1 = doc.add_object(lopdf::Stream::new(dictionary! { "N" => 1 }, vec![]));
        let sep = |colorant: &[u8]| Object::Array(vec![Object::Name(b"Separation".to_vec()), Object::Name(colorant.to_vec()), Object::Name(b"DeviceCMYK".to_vec()), tint.into()]);
        let res = dictionary! { "ColorSpace" => dictionary! {
            "Spot" => sep(b"PANTONE 185 C"),
            "Blk" => sep(b"Black"),
            "Icc4" => vec![Object::Name(b"ICCBased".to_vec()), icc4.into()],
            "Icc1" => vec![Object::Name(b"ICCBased".to_vec()), icc1.into()],
            "Gray" => "DeviceGray",
        } };
        let resolve = |n: &[u8]| space_of(&doc, n, Some(&res));
        let after = |ops: &[(&str, Vec<Object>)]| {
            let mut f = Fill::default();
            for (op, operands) in ops {
                track(&mut f, op, operands, &resolve);
            }
            f
        };
        let name = |n: &[u8]| vec![Object::Name(n.to_vec())];
        // spot colour: full tint after cs, no ink at 0: never black
        assert!(!after(&[("cs", name(b"Spot"))]).is_black());
        assert!(!after(&[("cs", name(b"Spot")), ("scn", vec![0.into()])]).is_black());
        // a Black separation is black at full tint, and is recoloured with its own operator
        let f = after(&[("cs", name(b"Blk"))]);
        assert!(f.is_black());
        let ops = fill_ops(&f, FillChange::Recolor(0.7)).unwrap();
        assert_eq!((ops[0].operator.as_str(), ops[0].operands.len()), ("scn", 1));
        assert!(!after(&[("cs", name(b"Blk")), ("scn", vec![Object::Real(0.2)])]).is_black());
        // ICC CMYK starts at 0 0 0 0 (no ink); 0 0 0 1 is black
        assert!(!after(&[("cs", name(b"Icc4"))]).is_black());
        assert!(after(&[("cs", name(b"Icc4")), ("scn", vec![0.into(), 0.into(), 0.into(), 1.into()])]).is_black());
        // ICC gray and named DeviceGray start black
        assert!(after(&[("cs", name(b"Icc1"))]).is_black());
        assert!(after(&[("cs", name(b"Gray"))]).is_black());
        // DeviceCMYK via cs starts at 0 0 0 1; Pattern never black
        assert!(after(&[("cs", name(b"DeviceCMYK"))]).is_black());
        assert!(!after(&[("cs", name(b"Pattern"))]).is_black());
        // 4 operands in a gray space are not CMYK black
        assert!(!after(&[("sc", vec![0.into(), 0.into(), 0.into(), 1.into()])]).is_black());
    }

    /// "Valore K" moves in whole percent: 99 % is a change, only 100 % leaves black alone.
    #[test]
    fn k_99_percent_is_applied() {
        let k100 = Fill { space: Space::DeviceCMYK, op: Some("k".into()), values: vec![0.0, 0.0, 0.0, 1.0], overprint: false };
        let ops = fill_ops(&k100, FillChange::Recolor(0.99)).expect("K 99 % rewrites the black");
        assert_eq!(ops[0].operator, "k");
        assert!((ops[0].operands[3].as_float().unwrap() - 0.99).abs() < 1e-6);
        assert!(fill_ops(&k100, FillChange::Recolor(1.0)).is_none());
        let gray = fill_ops(&Fill::default(), FillChange::DeviceGray(0.99)).expect("DeviceGray at K 99 %");
        assert!((gray[0].operands[0].as_float().unwrap() - 0.01).abs() < 1e-6);
        assert!(fill_ops(&Fill::default(), FillChange::DeviceGray(1.0)).is_none());
    }

    /// A Black separation whose alternate is a threshold (`t ≤ 0.5 → no ink`, as some layout
    /// programs export 1-bit art) keeps its tint: K 10 % would vanish and K 50 % stay solid in
    /// any flow using the alternate. A linear one takes the K value.
    #[test]
    fn threshold_black_separation_keeps_its_tint() {
        let mut doc = Document::with_version("1.5");
        let step = doc.add_object(lopdf::Stream::new(
            dictionary! { "FunctionType" => 4, "Domain" => vec![0.into(), 1.into()], "Range" => vec![0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into()] },
            b"{ 0.5 le { 0 0 0 0 } { 0 0 0 1 } ifelse }".to_vec(),
        ));
        let linear = dictionary! { "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 0.into(), 0.into(), 1.into()], "N" => 1 };
        let sep = |f: Object| Object::Array(vec![Object::Name(b"Separation".to_vec()), Object::Name(b"Black".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), f]);
        assert!(!crate::pdf::conform::separation_black_follows_tint(&doc, &sep(Object::Reference(step))));
        assert!(crate::pdf::conform::separation_black_follows_tint(&doc, &sep(Object::Dictionary(linear.clone()))));
        // stencil fills
        let res = dictionary! { "ColorSpace" => dictionary! { "Step" => sep(Object::Reference(step)), "Lin" => sep(Object::Dictionary(linear.clone())) } };
        assert_eq!(space_of(&doc, b"Step", Some(&res)), Space::SepBlackStep);
        assert_eq!(space_of(&doc, b"Lin", Some(&res)), Space::SepBlack);
        let full = |space| Fill { space, op: Some("scn".into()), values: vec![1.0], overprint: false };
        assert!(full(Space::SepBlackStep).is_black(), "still black for the screen and DeviceGray");
        assert!(fill_ops(&full(Space::SepBlackStep), FillChange::Recolor(0.1)).is_none());
        assert!(fill_ops(&full(Space::SepBlack), FillChange::Recolor(0.1)).is_some());
        assert!(fill_ops(&full(Space::SepBlackStep), FillChange::DeviceGray(1.0)).is_some());
        // palettes over it
        let pal = |f: Object| dictionary! { "ColorSpace" => vec![Object::Name(b"Indexed".to_vec()), sep(f), 1.into(), Object::String(vec![255, 0], StringFormat::Hexadecimal)] };
        let mut d = pal(Object::Reference(step));
        assert!(!recolor_indexed_black(&doc, &mut d, 0.1));
        let mut d = pal(Object::Dictionary(linear));
        assert!(recolor_indexed_black(&doc, &mut d, 0.1));
    }
}
