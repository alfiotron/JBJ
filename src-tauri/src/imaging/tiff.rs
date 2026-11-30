//! 1-bit bitmaps and the minimal TIFF files the Java tool uses as work files
//! (PackBits compression, PhotometricInterpretation kept as read).
//! Port of `MangaResize.loadRawTiff / saveTiffPackBits / packBits*` and `saveRiskGridAsGrayTiff`.

use std::io;
use std::path::Path;

/// A packed 1-bit image: rows of `(width + 7) / 8` bytes, most significant bit first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// TIFF PhotometricInterpretation: 0 = WhiteIsZero (bit 1 = black), 1 = BlackIsZero (bit 0 = black).
    pub photometric: u8,
    pub data: Vec<u8>,
}

impl Bitmap {
    pub fn bytes_per_row(width: u32) -> usize {
        (width as usize).div_ceil(8)
    }

    /// All paper (white) bitmap.
    pub fn blank(width: u32, height: u32, photometric: u8) -> Self {
        let fill = if photometric == 0 { 0x00 } else { 0xFF };
        Self { width, height, photometric, data: vec![fill; Self::bytes_per_row(width) * height as usize] }
    }

    pub fn is_black(&self, x: u32, y: u32) -> bool {
        let bpr = Self::bytes_per_row(self.width);
        let bit = (self.data[y as usize * bpr + (x as usize >> 3)] >> (7 - (x & 7))) & 1;
        if self.photometric == 0 { bit == 1 } else { bit == 0 }
    }

    pub fn set_black(&mut self, x: u32, y: u32, black: bool) {
        let bpr = Self::bytes_per_row(self.width);
        let i = y as usize * bpr + (x as usize >> 3);
        let mask = 0x80u8 >> (x & 7);
        let bit = if self.photometric == 0 { black } else { !black };
        if bit { self.data[i] |= mask } else { self.data[i] &= !mask }
    }

    /// Logical image (true = black) → packed bits in the given photometric (Java `booleanToRaw`).
    pub fn from_bools(bm: &[bool], width: u32, height: u32, photometric: u8) -> Self {
        let pm = if photometric == 0 { 0 } else { 1 };
        let bpr = Self::bytes_per_row(width);
        let mut data = vec![0u8; bpr * height as usize];
        for y in 0..height as usize {
            let row = &bm[y * width as usize..(y + 1) * width as usize];
            let out = &mut data[y * bpr..(y + 1) * bpr];
            for (x, &black) in row.iter().enumerate() {
                if (pm == 0) == black {
                    out[x >> 3] |= 0x80 >> (x & 7);
                }
            }
        }
        Self { width, height, photometric: pm, data }
    }

    pub fn count_black(&self) -> u64 {
        let mut n = 0;
        for y in 0..self.height {
            for x in 0..self.width {
                n += self.is_black(x, y) as u64;
            }
        }
        n
    }
}

/// Java `packBitsCompress`, byte for byte.
pub fn packbits_compress(d: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(d.len() / 2 + 16);
    let mut i = 0;
    while i < d.len() {
        let v = d[i];
        let mut rl = 1;
        while i + rl < d.len() && rl < 128 && d[i + rl] == v {
            rl += 1;
        }
        if rl >= 3 {
            o.push((-(rl as i32 - 1)) as i8 as u8);
            o.push(v);
            i += rl;
        } else {
            let ls = i;
            let mut ll = 0;
            while i + ll < d.len() && ll < 128 {
                if i + ll + 2 < d.len() && d[i + ll] == d[i + ll + 1] && d[i + ll] == d[i + ll + 2] {
                    break;
                }
                ll += 1;
            }
            if ll == 0 {
                ll = 1;
            }
            o.push((ll - 1) as u8);
            o.extend_from_slice(&d[ls..ls + ll]);
            i += ll;
        }
    }
    o
}

pub fn packbits_decompress(c: &[u8], size: usize) -> Vec<u8> {
    let mut o = vec![0u8; size];
    let (mut si, mut di) = (0usize, 0usize);
    while si < c.len() && di < size {
        let n = c[si] as i8 as i32;
        si += 1;
        if n >= 0 {
            let cnt = (n + 1) as usize;
            let take = cnt.min(size - di).min(c.len().saturating_sub(si));
            o[di..di + take].copy_from_slice(&c[si..si + take]);
            si += cnt;
            di += cnt;
        } else if n != -128 {
            let cnt = (-n + 1) as usize;
            if si >= c.len() {
                break;
            }
            let v = c[si];
            si += 1;
            let end = (di + cnt).min(size);
            o[di..end].fill(v);
            di += cnt;
        }
    }
    o
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Reads a 1-bit TIFF (uncompressed or PackBits, one or more strips).
pub fn read(bytes: &[u8]) -> io::Result<Bitmap> {
    if bytes.len() < 8 {
        return Err(bad("TIFF too short"));
    }
    let le = match &bytes[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err(bad("not a TIFF file")),
    };
    let u16_at = |o: usize| -> io::Result<u32> {
        let b = bytes.get(o..o + 2).ok_or_else(|| bad("TIFF truncated"))?;
        Ok(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) } as u32)
    };
    let u32_at = |o: usize| -> io::Result<u32> {
        let b = bytes.get(o..o + 4).ok_or_else(|| bad("TIFF truncated"))?;
        let a = [b[0], b[1], b[2], b[3]];
        Ok(if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    };
    if u16_at(2)? != 42 {
        return Err(bad("wrong TIFF magic"));
    }
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    let (mut w, mut h, mut compression, mut pm, mut rps) = (0u32, 0u32, 1u32, 1u32, u32::MAX);
    let mut offsets: Vec<u32> = vec![];
    let mut counts: Vec<u32> = vec![];
    let read_array = |tp: u32, cnt: usize, val_off: usize| -> io::Result<Vec<u32>> {
        if cnt == 1 {
            return Ok(vec![if tp == 3 { u16_at(val_off)? } else { u32_at(val_off)? }]);
        }
        let off = u32_at(val_off)? as usize;
        (0..cnt).map(|i| if tp == 3 { u16_at(off + i * 2) } else { u32_at(off + i * 4) }).collect()
    };
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        let tag = u16_at(e)?;
        let tp = u16_at(e + 2)?;
        let cnt = u32_at(e + 4)? as usize;
        let val = if tp == 3 { u16_at(e + 8)? } else { u32_at(e + 8)? };
        match tag {
            256 => w = val,
            257 => h = val,
            258 if val != 1 => return Err(bad("only 1-bit TIFF work files are supported")),
            259 => compression = val,
            262 => pm = val,
            273 => offsets = read_array(tp, cnt, e + 8)?,
            278 => rps = if val == 0 { u32::MAX } else { val },
            279 => counts = read_array(tp, cnt, e + 8)?,
            _ => {}
        }
    }
    if w == 0 || h == 0 {
        return Err(bad("TIFF without size"));
    }
    let bpr = Bitmap::bytes_per_row(w);
    let mut data = vec![0u8; bpr * h as usize];
    let mut row = 0u32;
    for (s, &off) in offsets.iter().enumerate() {
        if row >= h {
            break;
        }
        let rows = if rps == u32::MAX { h - row } else { rps.min(h - row) };
        let off = off as usize;
        let len = counts.get(s).copied().unwrap_or(0) as usize;
        let strip = bytes.get(off..(off + len).min(bytes.len())).unwrap_or(&[]);
        let want = bpr * rows as usize;
        let dest = &mut data[row as usize * bpr..row as usize * bpr + want];
        if compression == 32773 {
            dest.copy_from_slice(&packbits_decompress(strip, want));
        } else if compression == 1 {
            let k = strip.len().min(want);
            dest[..k].copy_from_slice(&strip[..k]);
        } else {
            return Err(bad("unsupported TIFF compression"));
        }
        row += rows;
    }
    Ok(Bitmap { width: w, height: h, photometric: if pm == 0 { 0 } else { 1 }, data })
}

pub fn read_file(path: &Path) -> io::Result<Bitmap> {
    read(&std::fs::read(path)?)
}

fn put_short(b: &mut Vec<u8>, tag: u16, v: u32) {
    b.extend_from_slice(&tag.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&(v as u16).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
}

fn put_long(b: &mut Vec<u8>, tag: u16, v: u32) {
    b.extend_from_slice(&tag.to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&v.to_le_bytes());
}

/// PackBits 1-bit TIFF, same layout as the Java `saveTiffPackBits` (width/height as LONG
/// so images wider than 65535 px stay valid).
pub fn write(bm: &Bitmap) -> Vec<u8> {
    // TIFF 6.0: PackBits packs each row separately, never across row boundaries (libtiff
    // refuses scanlines whose runs spill into the next row)
    let rb = Bitmap::bytes_per_row(bm.width).max(1);
    let c: Vec<u8> = bm.data.chunks(rb).flat_map(packbits_compress).collect();
    let ifd_size = 2 + 12 * 7 + 4;
    let mut out = Vec::with_capacity(8 + ifd_size + c.len());
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&7u16.to_le_bytes());
    put_long(&mut out, 256, bm.width);
    put_long(&mut out, 257, bm.height);
    put_short(&mut out, 258, 1);
    put_short(&mut out, 259, 32773);
    put_short(&mut out, 262, bm.photometric as u32);
    put_long(&mut out, 273, (8 + ifd_size) as u32);
    put_long(&mut out, 279, c.len() as u32);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&c);
    out
}

/// Writes atomically (temporary file + rename), like the Java tool when input = output.
pub fn write_file(bm: &Bitmap, path: &Path) -> io::Result<()> {
    let tmp = path.with_extension("tmp_resize");
    std::fs::write(&tmp, write(bm))?;
    std::fs::rename(&tmp, path)
}

/// 8-bit grayscale TIFF (debug risk maps).
pub fn write_gray(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let n = 9u16;
    let ifd_size = 2 + 12 * n as usize + 4;
    let data_off = (8 + ifd_size) as u32;
    let mut out = Vec::with_capacity(8 + ifd_size + pixels.len());
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    put_long(&mut out, 256, width);
    put_long(&mut out, 257, height);
    put_short(&mut out, 258, 8);
    put_short(&mut out, 259, 1);
    put_short(&mut out, 262, 1);
    put_long(&mut out, 273, data_off);
    put_short(&mut out, 277, 1);
    put_long(&mut out, 278, height);
    put_long(&mut out, 279, pixels.len() as u32);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(pixels);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packbits_round_trip() {
        let mut d = vec![0u8; 300];
        d.extend([1, 2, 3, 4, 4, 4, 4, 5, 6]);
        d.extend(vec![0xFF; 200]);
        let c = packbits_compress(&d);
        assert!(c.len() < d.len() / 4);
        assert_eq!(packbits_decompress(&c, d.len()), d);
        assert_eq!(packbits_decompress(&packbits_compress(&[]), 0), Vec::<u8>::new());
    }

    #[test]
    fn packbits_runs_stop_at_row_ends() {
        // a solid image: one run would cover every row; each row must decode on its own
        let bm = Bitmap::from_bools(&vec![true; 400 * 9], 400, 9, 1);
        let t = write(&bm);
        let rb = Bitmap::bytes_per_row(400);
        let mut c = &t[8 + 2 + 12 * 7 + 4..];
        for _ in 0..9 {
            // decode exactly one row and count the bytes it took
            let (mut got, mut used) = (0usize, 0usize);
            while got < rb {
                let n = c[used] as i8;
                if n >= 0 {
                    got += n as usize + 1;
                    used += n as usize + 2;
                } else if n != -128 {
                    got += (1 - n as isize) as usize;
                    used += 2;
                } else {
                    used += 1;
                }
            }
            assert_eq!(got, rb, "a run crosses the row end");
            c = &c[used..];
        }
        assert!(c.is_empty());
        assert_eq!(read(&t).unwrap(), bm);
    }

    #[test]
    fn tiff_round_trip_both_photometrics() {
        for pm in [0u8, 1] {
            let mut bm = Bitmap::blank(13, 7, pm);
            bm.set_black(0, 0, true);
            bm.set_black(12, 6, true);
            bm.set_black(5, 3, true);
            let back = read(&write(&bm)).unwrap();
            assert_eq!(back, bm);
            assert!(back.is_black(12, 6) && !back.is_black(1, 0));
            assert_eq!(back.count_black(), 3);
        }
    }

    #[test]
    fn bools_follow_photometric() {
        let bools = [true, false, false, true, true, false, false, false, true];
        let w = Bitmap::from_bools(&bools, 9, 1, 0);
        assert_eq!(w.data, vec![0b1001_1000, 0b1000_0000]);
        let b = Bitmap::from_bools(&bools, 9, 1, 1);
        assert_eq!(b.data, vec![0b0110_0111, 0b0000_0000]); // padding bits stay 0, as in Java
    }

    #[test]
    fn rejects_non_tiff() {
        assert!(read(b"%PDF-1.7 not a tiff").is_err());
    }
}
