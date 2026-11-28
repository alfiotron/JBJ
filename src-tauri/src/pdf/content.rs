//! A minimal content-stream tokenizer that keeps byte offsets, so a rewrite can change only
//! the `Do` operators it edits and copy every other byte of the stream exactly as it was
//! (lopdf's decode + encode rewrote the whole page: numbers went through `f32`, and inline
//! images it cannot parse — filtered ones, named colour spaces — were dropped).
//!
//! Only what the rewrite needs is interpreted: numbers and names as operands, strings,
//! arrays, dictionaries and comments are skipped, inline images (`BI … ID … EI`) are one
//! opaque operation.

/// An operand, as far as the rewrite cares.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Name(Vec<u8>),
    Bool(bool),
    Other,
}

/// One operator with its operands and where they are in the stream.
#[derive(Clone, Debug)]
pub struct Op {
    pub operator: Vec<u8>,
    pub operands: Vec<Tok>,
    /// Byte offset where each operand starts.
    pub operand_starts: Vec<usize>,
    /// Byte offset just after the operator (for `BI`, after `EI`).
    pub end: usize,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_regular(c: u8) -> bool {
    !is_ws(c) && !is_delim(c)
}

fn parse_number(t: &[u8]) -> Option<f64> {
    let mut digits = 0;
    let mut dots = 0;
    for (i, &c) in t.iter().enumerate() {
        match c {
            b'+' | b'-' if i == 0 => {}
            b'.' => dots += 1,
            b'0'..=b'9' => digits += 1,
            _ => return None,
        }
    }
    if digits == 0 || dots > 1 {
        return None;
    }
    let s = std::str::from_utf8(t).ok()?;
    // "5." and ".5" are valid PDF numbers; Rust parses both
    s.parse::<f64>().ok()
}

/// A name's value with `#xx` escapes decoded (as lopdf reads it).
fn decode_name(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'#' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = hex {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

enum Lex {
    Operand(Tok),
    Keyword(Vec<u8>),
}

impl<'a> Lexer<'a> {
    fn skip_space(&mut self) {
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if is_ws(c) {
                self.i += 1;
            } else if c == b'%' {
                while self.i < self.s.len() && !matches!(self.s[self.i], b'\r' | b'\n') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
    }

    fn regular_run(&mut self) -> &'a [u8] {
        let start = self.i;
        while self.i < self.s.len() && is_regular(self.s[self.i]) {
            self.i += 1;
        }
        &self.s[start..self.i]
    }

    /// Next token; `None` at the end. Assumes `skip_space` was called.
    fn next(&mut self) -> Result<Option<Lex>, String> {
        let s = self.s;
        let Some(&c) = s.get(self.i) else { return Ok(None) };
        match c {
            b'/' => {
                self.i += 1;
                let raw = self.regular_run();
                Ok(Some(Lex::Operand(Tok::Name(decode_name(raw)))))
            }
            b'(' => {
                let mut depth = 0usize;
                while self.i < s.len() {
                    match s[self.i] {
                        b'\\' => self.i += 1,
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                self.i += 1;
                                return Ok(Some(Lex::Operand(Tok::Other)));
                            }
                        }
                        _ => {}
                    }
                    self.i += 1;
                }
                Err("unterminated string".into())
            }
            b'<' if s.get(self.i + 1) == Some(&b'<') => {
                self.i += 2;
                Ok(Some(Lex::Operand(Tok::Other)))
            }
            b'>' if s.get(self.i + 1) == Some(&b'>') => {
                self.i += 2;
                Ok(Some(Lex::Operand(Tok::Other)))
            }
            b'<' => match s[self.i..].iter().position(|&b| b == b'>') {
                Some(p) => {
                    self.i += p + 1;
                    Ok(Some(Lex::Operand(Tok::Other)))
                }
                None => Err("unterminated hex string".into()),
            },
            b'[' | b']' | b'{' | b'}' => {
                self.i += 1;
                Ok(Some(Lex::Operand(Tok::Other)))
            }
            b')' | b'>' => Err(format!("unexpected '{}' at byte {}", c as char, self.i)),
            _ => {
                let t = self.regular_run();
                if let Some(n) = parse_number(t) {
                    Ok(Some(Lex::Operand(Tok::Num(n))))
                } else if matches!(t, b"true" | b"false") {
                    Ok(Some(Lex::Operand(Tok::Bool(t == b"true"))))
                } else if t == b"null" {
                    Ok(Some(Lex::Operand(Tok::Other)))
                } else {
                    Ok(Some(Lex::Keyword(t.to_vec())))
                }
            }
        }
    }

    /// After `BI`: skips the image dictionary, `ID`, the data and `EI`.
    fn inline_image(&mut self) -> Result<(), String> {
        let mut entries: Vec<(Vec<u8>, Tok)> = Vec::new();
        let mut key: Option<Vec<u8>> = None;
        let mut depth = 0usize;
        loop {
            self.skip_space();
            let p = self.i;
            let lex = match self.next()? {
                None => return Err("inline image without ID".into()),
                Some(Lex::Keyword(k)) if depth == 0 && k == b"ID" => break,
                Some(lex) => lex,
            };
            let at = |o: usize| self.s.get(p + o).copied();
            let opens = at(0) == Some(b'[') || (at(0) == Some(b'<') && at(1) == Some(b'<'));
            let closes = at(0) == Some(b']') || (at(0) == Some(b'>') && at(1) == Some(b'>'));
            if depth == 0 {
                match key.take() {
                    None => {
                        if let Lex::Operand(Tok::Name(n)) = lex {
                            key = Some(n);
                        }
                    }
                    Some(k) => entries.push((k, if let Lex::Operand(t) = lex { t } else { Tok::Other })),
                }
            }
            if opens {
                depth += 1;
            } else if closes {
                depth = depth.saturating_sub(1);
            }
        }
        // one white-space byte (CR LF counts as one) separates ID from the data
        if self.s.get(self.i) == Some(&b'\r') && self.s.get(self.i + 1) == Some(&b'\n') {
            self.i += 2;
        } else if self.s.get(self.i).is_some_and(|&c| is_ws(c)) {
            self.i += 1;
        }
        let data_start = self.i;
        if let Some(len) = inline_data_length(&entries) {
            let mut j = data_start + len;
            while j < self.s.len() && is_ws(self.s[j]) {
                j += 1;
            }
            if self.s.get(j..j + 2) == Some(b"EI") && !self.s.get(j + 2).is_some_and(|&c| is_regular(c)) {
                self.i = j + 2;
                return Ok(());
            }
        }
        // filtered data or unknown size: the first EI between white space followed by plain text
        let s = self.s;
        let mut j = data_start;
        while j + 2 <= s.len() {
            if s[j] == b'E'
                && s[j + 1] == b'I'
                && j > data_start
                && is_ws(s[j - 1])
                && s.get(j + 2).map_or(true, |&c| is_ws(c))
                && s[j + 2..].iter().take(32).all(|&c| c == b'\0' || is_ws(c) || (0x20..0x7f).contains(&c))
            {
                self.i = j + 2;
                return Ok(());
            }
            j += 1;
        }
        Err("inline image without EI".into())
    }
}

/// Size of unfiltered inline image data, when the dictionary says it plainly.
fn inline_data_length(entries: &[(Vec<u8>, Tok)]) -> Option<usize> {
    let get = |a: &[u8], b: &[u8]| entries.iter().find(|(k, _)| k == a || k == b).map(|(_, v)| v);
    if get(b"F", b"Filter").is_some() {
        return None;
    }
    let num = |a: &[u8], b: &[u8]| match get(a, b) {
        Some(Tok::Num(n)) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
        _ => None,
    };
    let w = num(b"W", b"Width")?;
    let h = num(b"H", b"Height")?;
    let mask = get(b"IM", b"ImageMask") == Some(&Tok::Bool(true));
    let (bpc, comps) = if mask {
        (1, 1)
    } else {
        let bpc = num(b"BPC", b"BitsPerComponent")?;
        let comps = match get(b"CS", b"ColorSpace") {
            Some(Tok::Name(n)) => match n.as_slice() {
                b"G" | b"DeviceGray" | b"CalGray" => 1,
                b"RGB" | b"DeviceRGB" | b"CalRGB" => 3,
                b"CMYK" | b"DeviceCMYK" => 4,
                _ => return None,
            },
            _ => return None,
        };
        (bpc, comps)
    };
    (w.checked_mul(bpc)?.checked_mul(comps)?).div_ceil(8).checked_mul(h)
}

/// Every operation of `content`, with offsets. Fails on what it cannot read safely.
pub fn ops(content: &[u8]) -> Result<Vec<Op>, String> {
    let mut lx = Lexer { s: content, i: 0 };
    let mut out = Vec::new();
    let mut operands: Vec<Tok> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    loop {
        lx.skip_space();
        let start = lx.i;
        match lx.next()? {
            None => break,
            Some(Lex::Operand(t)) => {
                operands.push(t);
                starts.push(start);
            }
            Some(Lex::Keyword(k)) => {
                if k == b"BI" {
                    lx.inline_image()?;
                }
                out.push(Op { operator: k, operands: std::mem::take(&mut operands), operand_starts: std::mem::take(&mut starts), end: lx.i });
            }
        }
    }
    Ok(out)
}

/// A number as PDF text: no exponent, up to 12 significant digits, no trailing zeros.
pub fn fmt_num(v: f64) -> String {
    if !v.is_finite() || v.abs() < 1e-12 {
        return "0".into();
    }
    let mag = v.abs().log10().floor() as i32;
    let decimals = (11 - mag).clamp(0, 17) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

/// One lopdf operation (numbers and names only, as the rewrite builds them) as PDF text.
pub fn op_text(op: &lopdf::content::Operation) -> String {
    let mut s = String::new();
    for o in &op.operands {
        match o {
            lopdf::Object::Integer(i) => s.push_str(&i.to_string()),
            // the f32 value's own shortest form (0.3, not 0.300000011920929)
            lopdf::Object::Real(r) => s.push_str(&fmt_num(r.to_string().parse::<f64>().unwrap_or(*r as f64))),
            lopdf::Object::Name(n) => {
                s.push('/');
                s.push_str(&String::from_utf8_lossy(n));
            }
            _ => s.push('0'),
        }
        s.push(' ');
    }
    s.push_str(&op.operator);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(c: &[u8]) -> Vec<Vec<u8>> {
        ops(c)
            .unwrap()
            .into_iter()
            .filter(|o| o.operator == b"Do")
            .filter_map(|o| match o.operands.last() {
                Some(Tok::Name(n)) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reads_operators_strings_and_comments() {
        let c = b"% comment /Fake Do\nq 1 0 0 1 0 0 cm (a (nested) \\) /Str Do) Tj <</MCID 0>> BDC /Im#31 Do EMC Q";
        assert_eq!(names(c), vec![b"Im1".to_vec()]);
        let o = ops(c).unwrap();
        let cm = o.iter().find(|o| o.operator == b"cm").unwrap();
        assert_eq!(cm.operands, vec![Tok::Num(1.0), Tok::Num(0.0), Tok::Num(0.0), Tok::Num(1.0), Tok::Num(0.0), Tok::Num(0.0)]);
    }

    #[test]
    fn skips_inline_images_with_binary_data() {
        // unfiltered: exact length (9 bytes), even if the data contains " EI" and "/X Do"
        let mut c = b"BI /W 9 /H 1 /BPC 8 /CS /G ID ".to_vec();
        c.extend_from_slice(b" EI /X Do");
        c.extend_from_slice(b"\nEI /Im0 Do");
        assert_eq!(names(&c), vec![b"Im0".to_vec()]);
        // filtered: heuristic EI
        let mut c = b"q BI /W 4 /H 4 /BPC 1 /IM true /F /CCF /DP <</K -1 /Columns 4>> ID ".to_vec();
        c.extend_from_slice(&[0x00, 0xff, 0x45, 0x49, 0x80]);
        c.extend_from_slice(b"\nEI Q /Im2 Do");
        assert_eq!(names(&c), vec![b"Im2".to_vec()]);
    }

    #[test]
    fn formats_numbers_without_f32_loss() {
        assert_eq!(fmt_num(2.0), "2");
        assert_eq!(fmt_num(-0.0), "0");
        assert_eq!(fmt_num(12345.678901), "12345.678901");
        assert_eq!(fmt_num(0.000123456789), "0.000123456789");
        assert_eq!(fmt_num(1e-15), "0");
    }
}
