//! 2-D affine matrices with the same semantics as `java.awt.geom.AffineTransform`
//! (column vectors: x' = a·x + c·y + e, y' = b·x + d·y + f), so the matrix chain
//! computed here matches the Java tool's step for step.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }

    pub fn from_array(m: [f64; 6]) -> Self {
        Self::new(m[0], m[1], m[2], m[3], m[4], m[5])
    }

    pub fn to_array(self) -> [f64; 6] {
        [self.a, self.b, self.c, self.d, self.e, self.f]
    }

    /// `self ∘ other` (apply `other` first), like `AffineTransform.concatenate`.
    /// The PDF `cm` operator is `ctm = ctm.concat(m)`.
    pub fn concat(self, o: Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }

    pub fn inverse(self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        Some(Affine {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        })
    }

    /// Step that turns `parent` into `self` (Java `relativeToParent`); falls back to `self`
    /// when the parent cannot be inverted, as the Java tool does.
    pub fn relative_to(self, parent: Affine) -> Affine {
        match parent.inverse() {
            Some(inv) => inv.concat(self),
            None => self,
        }
    }

    /// PDFBox `Matrix.getScalingFactorX`: `a`, or `√(a²+b²)` when there is a shear/rotation term.
    pub fn scaling_x(self) -> f64 {
        if self.b != 0.0 { (self.a * self.a + self.b * self.b).sqrt() } else { self.a }
    }

    /// PDFBox `Matrix.getScalingFactorY`: `d`, or `√(c²+d²)`.
    pub fn scaling_y(self) -> f64 {
        if self.c != 0.0 { (self.c * self.c + self.d * self.d).sqrt() } else { self.d }
    }

    /// True when the linear part is skewed/sheared (non-orthogonal axes) or degenerate.
    pub fn has_shear(self) -> bool {
        let ux = (self.a * self.a + self.b * self.b).sqrt();
        let uy = (self.c * self.c + self.d * self.d).sqrt();
        if !ux.is_finite() || !uy.is_finite() || ux <= 1e-9 || uy <= 1e-9 {
            return true;
        }
        let cos_axes = (self.a * self.c + self.b * self.d).abs() / (ux * uy);
        let sin_axes = (self.a * self.d - self.b * self.c).abs() / (ux * uy);
        cos_axes > 0.002 || sin_axes < 1e-6
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Rect {
    /// From a PDF rectangle array (corners in any order).
    pub fn from_corners(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Rect { min_x: x0.min(x1), min_y: y0.min(y1), max_x: x0.max(x1), max_y: y0.max(y1) }
    }

    pub fn width(&self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    pub fn area(&self) -> f64 {
        self.width() * self.height()
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect {
            min_x: self.min_x.max(o.min_x),
            min_y: self.min_y.max(o.min_y),
            max_x: self.max_x.min(o.max_x).max(self.min_x.max(o.min_x)),
            max_y: self.max_y.min(o.max_y).max(self.min_y.max(o.min_y)),
        }
    }

    /// Where the unit square of an image lands on the page (Java `getPlacedBounds`).
    pub fn placed(m: Affine) -> Rect {
        let xs = [m.e, m.e + m.a, m.e + m.c, m.e + m.a + m.c];
        let ys = [m.f, m.f + m.b, m.f + m.d, m.f + m.b + m.d];
        Rect {
            min_x: xs.iter().cloned().fold(f64::INFINITY, f64::min),
            min_y: ys.iter().cloned().fold(f64::INFINITY, f64::min),
            max_x: xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
            max_y: ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Affine, b: Affine) -> bool {
        a.to_array().iter().zip(b.to_array()).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn concat_applies_right_first() {
        let scale = Affine::new(2.0, 0.0, 0.0, 3.0, 0.0, 0.0);
        let move_ = Affine::new(1.0, 0.0, 0.0, 1.0, 10.0, 20.0);
        // scale then move (PDF: "2 0 0 3 0 0 cm" after "1 0 0 1 10 20 cm")
        let m = move_.concat(scale);
        assert!(close(m, Affine::new(2.0, 0.0, 0.0, 3.0, 10.0, 20.0)));
    }

    #[test]
    fn inverse_and_relative() {
        let parent = Affine::new(0.5, 0.0, 0.0, 0.5, 100.0, 50.0);
        let child = parent.concat(Affine::new(72.0, 0.0, 0.0, 144.0, 10.0, 10.0));
        let step = child.relative_to(parent);
        assert!(close(step, Affine::new(72.0, 0.0, 0.0, 144.0, 10.0, 10.0)));
        assert!(close(parent.concat(parent.inverse().unwrap()), Affine::IDENTITY));
        assert!(Affine::new(0.0, 0.0, 0.0, 0.0, 1.0, 1.0).inverse().is_none());
    }

    #[test]
    fn scaling_factors_like_pdfbox() {
        let rotated = Affine::new(0.0, 100.0, -50.0, 0.0, 0.0, 0.0); // 90°
        assert_eq!(rotated.scaling_x(), 100.0);
        assert_eq!(rotated.scaling_y(), 50.0);
        assert_eq!(Affine::new(-30.0, 0.0, 0.0, 40.0, 0.0, 0.0).scaling_x(), -30.0);
    }

    #[test]
    fn placed_bounds() {
        let r = Rect::placed(Affine::new(100.0, 0.0, 0.0, -50.0, 10.0, 60.0));
        assert_eq!(r, Rect { min_x: 10.0, min_y: 10.0, max_x: 110.0, max_y: 60.0 });
    }

    #[test]
    fn detects_shear_and_allows_anisotropic_rotations() {
        assert!(!Affine::new(100.0, 0.0, 0.0, 100.0, 10.0, 20.0).has_shear());
        assert!(!Affine::new(0.0, 72.0, -144.0, 0.0, 0.0, 0.0).has_shear());
        assert!(!Affine::new(-72.0, 0.0, 0.0, -72.0, 0.0, 0.0).has_shear());
        let th = 37.0f64.to_radians();
        let (sx, sy) = (120.0, 60.0);
        let rot_aniso = Affine::new(sx * th.cos(), sx * th.sin(), -sy * th.sin(), sy * th.cos(), 50.0, 80.0);
        assert!(!rot_aniso.has_shear());

        assert!(Affine::new(115.2, 0.0, 70.0, 115.2, 50.0, 60.0).has_shear());
        assert!(Affine::new(100.0, 5.0, 0.0, 100.0, 0.0, 0.0).has_shear());
        assert!(Affine::new(0.0, 0.0, 0.0, 100.0, 0.0, 0.0).has_shear());
    }
}
