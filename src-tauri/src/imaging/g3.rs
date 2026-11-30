//! CCITT Group 3 one-dimensional decoder (ITU-T T.4 Modified Huffman, PDF `CCITTFaxDecode`
//! with `K = 0`).
//!
//! PDF writers usually leave out the end-of-line codes (`EndOfLine false` is the default),
//! which the `fax` crate's G3 decoder needs. Here each row is read as alternating white and
//! black runs (starting with white) until it reaches the width; end-of-line codes, the fill
//! bits before them and the return-to-control sequence are skipped wherever a row may start,
//! and with `EncodedByteAlign` every row starts on a byte boundary. The code words are the
//! T.4 tables shared with the G4 encoder ([`super::g4`]).

use super::g4::tables;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Code word → run length, per colour (terminating 0–63, make-up 64–1728, extended 1792–2560).
struct Decode {
    white: HashMap<(u32, u32), u32>,
    black: HashMap<(u32, u32), u32>,
}

fn decode_tables() -> &'static Decode {
    static D: OnceLock<Decode> = OnceLock::new();
    D.get_or_init(|| {
        let t = tables();
        let build = |table: &[super::g4::Code]| -> HashMap<(u32, u32), u32> {
            let mut m = HashMap::new();
            for (i, c) in table.iter().enumerate() {
                let run = if i < 64 { i as u32 } else { (i as u32 - 63) * 64 };
                m.insert((c.len, c.bits), run);
            }
            for (i, c) in t.extended.iter().enumerate() {
                m.insert((c.len, c.bits), 1792 + i as u32 * 64);
            }
            m
        };
        Decode { white: build(&t.white), black: build(&t.black) }
    })
}

/// The longest T.4 run code word (bits).
const MAX_CODE: u32 = 13;
/// No run code word starts with more than 7 zeros: 8 or more at a row start are fill bits / EOL.
const FILL_ZEROS: u32 = 8;

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&self, at: usize) -> Option<u32> {
        let byte = *self.data.get(at / 8)?;
        Some(u32::from((byte >> (7 - at % 8)) & 1))
    }

    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    /// Skips end-of-line codes (≥ 11 zeros then a 1) and trailing fill zeros. Returns false
    /// when only zeros are left.
    fn skip_eols(&mut self) -> bool {
        loop {
            let mut zeros = 0usize;
            while self.bit(self.pos + zeros) == Some(0) {
                zeros += 1;
            }
            if self.bit(self.pos + zeros).is_none() {
                self.pos += zeros;
                return false;
            }
            if zeros < FILL_ZEROS as usize {
                return true;
            }
            // fill + EOL: consume the zeros and the 1
            self.pos += zeros + 1;
        }
    }

    /// One run code word of the given colour.
    fn code(&mut self, map: &HashMap<(u32, u32), u32>) -> Option<u32> {
        let mut bits = 0u32;
        for len in 1..=MAX_CODE {
            bits = (bits << 1) | self.bit(self.pos + len as usize - 1)?;
            if let Some(&run) = map.get(&(len, bits)) {
                self.pos += len as usize;
                return Some(run);
            }
        }
        None
    }
}

/// Decodes `height` rows of `width` pixels. Returns the changing elements of each row through
/// `line` (positions where the colour changes, starting from white, as `fax` does), only once
/// the whole image decoded.
///
/// `end_of_line` (PDF `/EndOfLine`) says whether rows are preceded by end-of-line codes. With
/// `byte_align` the fill bits go before the EOL (the row then starts on a byte boundary), or
/// before the row itself when there is no EOL: the two readings differ, so the other one is
/// tried when the declared one does not decode (a writer may add EOLs it did not declare).
pub fn decode(data: &[u8], width: u32, height: u32, byte_align: bool, end_of_line: bool, mut line: impl FnMut(&[u32])) -> Result<(), String> {
    let rows = match decode_rows(data, width, height, byte_align, end_of_line) {
        Ok(rows) => rows,
        Err(first) => decode_rows(data, width, height, byte_align, !end_of_line).map_err(|_| first)?,
    };
    for r in &rows {
        line(r);
    }
    Ok(())
}

fn decode_rows(data: &[u8], width: u32, height: u32, byte_align: bool, eol_first: bool) -> Result<Vec<Vec<u32>>, String> {
    let d = decode_tables();
    let mut r = Bits { data, pos: 0 };
    let mut rows: Vec<Vec<u32>> = Vec::new();
    for row in 0..height {
        if byte_align && !eol_first {
            r.align();
        }
        if !r.skip_eols() {
            return Err(format!("G3 data ends at row {row} of {height}"));
        }
        if byte_align && eol_first {
            r.align();
        }
        let mut changes: Vec<u32> = Vec::new();
        let (mut x, mut black) = (0u32, false);
        while x < width {
            // make-up codes (≥ 64) add up until a terminating code (< 64)
            let mut run = 0u32;
            loop {
                let map = if black { &d.black } else { &d.white };
                let part = r.code(map).ok_or_else(|| format!("invalid G3 code at row {row}, column {x} (bit {})", r.pos))?;
                run += part;
                if part < 64 {
                    break;
                }
            }
            x = x.checked_add(run).filter(|&v| v <= width).ok_or_else(|| format!("G3 row {row} longer than {width} px"))?;
            black = !black;
            // the colour changes at x (a zero white run at the row start: the row starts black);
            // a change at the right edge carries no pixel
            if x < width {
                changes.push(x);
            }
        }
        rows.push(changes);
    }
    Ok(rows)
}

#[doc(hidden)]
/// Test support: writes `runs` (alternating white/black, starting white) of each row as MH code words.
pub fn encode_rows(rows: &[Vec<u32>], eol: bool, align: bool) -> Vec<u8> {
    encode_rows_rtc(rows, eol, align, true)
}

#[doc(hidden)]
pub fn encode_rows_rtc(rows: &[Vec<u32>], eol: bool, align: bool, rtc: bool) -> Vec<u8> {
    let t = tables();
    let mut bits: Vec<u8> = Vec::new();
    let put = |c: &super::g4::Code, bits: &mut Vec<u8>| {
        for i in (0..c.len).rev() {
            bits.push(((c.bits >> i) & 1) as u8);
        }
    };
    for runs in rows {
        if align {
            while bits.len() % 8 != (if eol { 4 } else { 0 }) {
                bits.push(0);
            }
        }
        if eol {
            put(&super::g4::Code { bits: 1, len: 12 }, &mut bits);
        }
        for (i, &n) in runs.iter().enumerate() {
            let table = if i % 2 == 1 { &t.black } else { &t.white };
            let mut n = n;
            while n >= 2560 {
                put(&t.extended[12], &mut bits);
                n -= 2560;
            }
            if n >= 64 {
                let m = n / 64;
                put(if m <= 27 { &table[63 + m as usize] } else { &t.extended[m as usize - 28] }, &mut bits);
                n -= m * 64;
            }
            put(&table[n as usize], &mut bits);
        }
    }
    // RTC
    for _ in 0..if rtc { 6 } else { 0 } {
        put(&super::g4::Code { bits: 1, len: 12 }, &mut bits);
    }
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | (b << (7 - i)))).collect()
}


#[doc(hidden)]
/// Test support: a packed 1-bit bitmap (bit 0 = black) as Group 3 1-D, without EOL.
pub fn encode_bitmap(bm: &super::tiff::Bitmap) -> Vec<u8> {
    let rows: Vec<Vec<u32>> = (0..bm.height)
        .map(|y| {
            let mut runs = Vec::new();
            let (mut black, mut n) = (false, 0u32);
            for x in 0..bm.width {
                if bm.is_black(x, y) != black {
                    runs.push(n);
                    black = !black;
                    n = 0;
                }
                n += 1;
            }
            runs.push(n);
            runs
        })
        .collect();
    // no RTC either (EndOfBlock is optional in a PDF)
    encode_rows_rtc(&rows, false, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(data: &[u8], width: u32, height: u32, align: bool, eol: bool) -> Vec<Vec<u32>> {
        let mut rows = Vec::new();
        decode(data, width, height, align, eol, |c| rows.push(c.to_vec())).unwrap();
        rows
    }

    #[test]
    fn rows_without_eol_with_eol_and_byte_aligned() {
        // width 3000: long runs use make-up and extended codes; a row may start black (white 0)
        let rows = vec![vec![3000], vec![0, 10, 2990], vec![100, 1900, 1000], vec![2600, 400], vec![1, 1, 1, 2997]];
        let expected: Vec<Vec<u32>> = vec![vec![], vec![0, 10], vec![100, 2000], vec![2600], vec![1, 2, 3]];
        for (eol, align) in [(false, false), (true, false), (false, true), (true, true)] {
            let data = encode_rows(&rows, eol, align);
            assert_eq!(decode_all(&data, 3000, 5, align, eol), expected, "eol {eol} align {align}");
            // EOLs present but not declared (and the reverse): the other reading is tried
            assert_eq!(decode_all(&data, 3000, 5, align, !eol), expected, "eol {eol} align {align}, flag swapped");
        }
    }

    #[test]
    fn matches_the_fax_crate_on_streams_with_eol() {
        // the `fax` decoder needs EOLs: an independent check of the test encoder and the decoder
        let rows = vec![vec![1000], vec![3, 997], vec![0, 64, 936], vec![500, 1, 499]];
        let data = encode_rows(&rows, true, false);
        let mut theirs: Vec<Vec<u32>> = Vec::new();
        fax::decoder::decode_g3(data.iter().copied(), |c| theirs.push(c.to_vec()));
        theirs.truncate(rows.len());
        // `fax` reports a change at the right edge after a black run: drop it to compare
        for r in &mut theirs {
            r.retain(|&x| x < 1000);
        }
        assert_eq!(decode_all(&data, 1000, 4, false, true), theirs);
    }

    #[test]
    fn truncated_or_invalid_data_is_an_error() {
        let data = encode_rows(&[vec![50, 50], vec![100]], false, false);
        assert!(decode(&data[..1], 100, 2, false, false, |_| {}).is_err());
        assert!(decode(&data, 100, 3, false, false, |_| {}).is_err(), "only 2 rows in the data");
        // a row longer than the width
        assert!(decode(&encode_rows(&[vec![80, 80]], false, false), 100, 1, false, false, |_| {}).is_err());
    }
}
