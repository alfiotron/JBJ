//! Bit-exact copies of `java.util.Random` and `java.util.SplittableRandom`, so the
//! dithering and the anti-moiré offsets draw exactly the same numbers as the Java tool.

/// `java.util.Random` (48-bit linear congruential generator).
pub struct JavaRandom {
    seed: u64,
}

const MULTIPLIER: u64 = 0x5DEE_CE66D;
const ADDEND: u64 = 0xB;
const MASK: u64 = (1 << 48) - 1;
const DOUBLE_UNIT: f64 = 1.0 / (1u64 << 53) as f64;

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self { seed: (seed as u64 ^ MULTIPLIER) & MASK }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        (self.seed >> (48 - bits)) as u32 as i32
    }

    pub fn next_int(&mut self, bound: i32) -> i32 {
        assert!(bound > 0);
        let mut r = self.next(31);
        let m = bound - 1;
        if bound & m == 0 {
            return ((bound as i64 * r as i64) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }

    pub fn next_double(&mut self) -> f64 {
        (((self.next(26) as i64) << 27) + self.next(27) as i64) as f64 * DOUBLE_UNIT
    }
}

/// `java.util.SplittableRandom` (SplitMix64).
pub struct SplittableRandom {
    seed: u64,
}

const GOLDEN_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

impl SplittableRandom {
    pub fn new(seed: i64) -> Self {
        Self { seed: seed as u64 }
    }

    fn next_seed(&mut self) -> u64 {
        self.seed = self.seed.wrapping_add(GOLDEN_GAMMA);
        self.seed
    }

    fn mix64(mut z: u64) -> u64 {
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn mix32(mut z: u64) -> i32 {
        z = (z ^ (z >> 33)).wrapping_mul(0x62a9_d9ed_7997_05f5);
        ((z ^ (z >> 28)).wrapping_mul(0xcb24_d0a5_c88c_35b3) >> 32) as u32 as i32
    }

    pub fn next_int_raw(&mut self) -> i32 {
        Self::mix32(self.next_seed())
    }

    pub fn next_int(&mut self, bound: i32) -> i32 {
        assert!(bound > 0);
        let mut r = self.next_int_raw();
        let m = bound - 1;
        if bound & m == 0 {
            return r & m;
        }
        let mut u = ((r as u32) >> 1) as i32;
        loop {
            r = u % bound;
            if u.wrapping_add(m).wrapping_sub(r) >= 0 {
                return r;
            }
            u = ((self.next_int_raw() as u32) >> 1) as i32;
        }
    }

    pub fn next_double(&mut self) -> f64 {
        (Self::mix64(self.next_seed()) >> 11) as f64 * DOUBLE_UNIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference values printed by Java 18 (new Random(42) / new SplittableRandom(42)).
    #[test]
    fn java_random_matches_jdk() {
        let mut r = JavaRandom::new(42);
        let v: Vec<i32> = vec![r.next_int(10), r.next_int(10), r.next_int(64), r.next_int(4096), r.next_int(7)];
        assert_eq!(v, vec![0, 3, 43, 196, 5]);
        let mut r = JavaRandom::new(42);
        assert_eq!(r.next_double(), 0.7275636800328681);
        assert_eq!(r.next_double(), 0.6832234717598454);
    }

    #[test]
    fn splittable_random_matches_jdk() {
        let mut r = SplittableRandom::new(42);
        let v: Vec<i32> = vec![r.next_int(64), r.next_int(64), r.next_int(3), r.next_int(4), r.next_int(1_000_000_007)];
        assert_eq!(v, vec![14, 41, 0, 0, 376986774]);
        let mut r = SplittableRandom::new(42);
        assert_eq!(r.next_double(), 0.7415648787718233);
        assert_eq!(r.next_double(), 0.1599103928769201);
    }
}
