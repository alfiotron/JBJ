//! A strict content-stream parser and byte-offset tokenizer so both scanning
//! and rewriting read the exact same operations, and rewrites change only the
//! `Do` operators they edit while copying every other byte of the stream as-is.

use super::colorspace;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use std::cell::Cell;
use std::io::Read;

/// Maximum nesting depth for inline array/dictionary operands in a content stream.
const MAX_NESTING: usize = 32;

/// An operand token in a PDF content stream.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Name(Vec<u8>),
    Bool(bool),
    Str(Vec<u8>),
    Array(Vec<Tok>),
    Dict(Vec<(Vec<u8>, Tok)>),
    Null,
}

impl Tok {
    pub fn as_num(&self) -> Option<f64> {
        match self {
            Tok::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Tok::Name(n) => Some(n.as_slice()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Tok::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(Vec<u8>, Tok)]> {
        match self {
            Tok::Dict(pairs) => Some(pairs.as_slice()),
            _ => None,
        }
    }
}

/// One operator with its operands and where they are in the stream.
#[derive(Clone, Debug)]
pub struct Op {
    pub operator: Vec<u8>,
    pub operands: Vec<Tok>,
    /// Byte offset where each top-level operand starts.
    pub operand_starts: Vec<usize>,
    /// Byte offset just after the operator (for `BI`, after `EI`).
    pub end: usize,
}

pub fn is_ws(c: u8) -> bool {
    matches!(c, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_regular(c: u8) -> bool {
    !is_ws(c) && !is_delim(c)
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
}

fn resolve_deep(doc: &Document, obj: &Object, depth: u8) -> Object {
    let o = deref(doc, obj);
    if depth >= 8 {
        return o.clone();
    }
    match o {
        Object::Array(a) => Object::Array(a.iter().map(|x| resolve_deep(doc, x, depth + 1)).collect()),
        Object::Dictionary(d) => {
            let mut out = Dictionary::new();
            for (k, v) in d.iter() {
                out.set(k.clone(), resolve_deep(doc, v, depth + 1));
            }
            Object::Dictionary(out)
        }
        other => other.clone(),
    }
}

/// Start of the error of a decoded stream over its size limit (see [`stream_bytes_capped`]).
pub const TOO_LARGE: &str = "decoded stream larger than";

/// How a stream over its size limit is handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// Fail with [`TOO_LARGE`] (page content, forms: every byte counts).
    Fail,
    /// Keep the first bytes only (image samples: what follows the last row is never read).
    Truncate,
}

/// Decodes `stream`, failing loudly on missing/corrupt compressed payloads instead of
/// falling back to raw compressed bytes or silent partial output. At most
/// [`crate::memory::MAX_STREAM_BYTES`] decoded bytes.
pub fn stream_bytes(doc: &Document, stream: &Stream) -> Result<Vec<u8>, String> {
    stream_bytes_capped(doc, stream, crate::memory::MAX_STREAM_BYTES, Cap::Fail)
}

/// Inflates zlib `data`, reading at most `limit` + 1 bytes (a decompression bomb never expands
/// beyond that).
fn inflate_capped(data: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("corrupt FlateDecode stream: {e}"))?;
    Ok(out)
}

fn too_large(limit: u64) -> String {
    format!("{TOO_LARGE} {} MB", limit.div_ceil(1 << 20))
}

/// Like [`stream_bytes`], with at most `limit` decoded bytes: over it, `cap` says whether the
/// stream fails or is cut. Plain Flate is inflated only up to the limit; other filters are
/// checked after lopdf decodes them (a Flate first stage is inflated up to the hard limit first).
pub fn stream_bytes_capped(doc: &Document, stream: &Stream, limit: u64, cap: Cap) -> Result<Vec<u8>, String> {
    let fit = |mut v: Vec<u8>| -> Result<Vec<u8>, String> {
        if v.len() as u64 > limit {
            match cap {
                Cap::Fail => return Err(too_large(limit)),
                Cap::Truncate => v.truncate(limit as usize),
            }
        }
        Ok(v)
    };
    let filter_obj = stream.dict.get(b"Filter").ok().map(|o| deref(doc, o));
    let filters: Vec<&[u8]> = match filter_obj {
        None | Some(Object::Null) => return Ok(stream.content.clone()),
        Some(Object::Name(n)) => vec![n.as_slice()],
        Some(Object::Array(a)) if a.is_empty() => return Ok(stream.content.clone()),
        Some(Object::Array(a)) => {
            let mut v = Vec::with_capacity(a.len());
            for item in a {
                let name = deref(doc, item)
                    .as_name()
                    .map_err(|_| "stream /Filter entry is not a name".to_string())?;
                v.push(name);
            }
            v
        }
        Some(_) => return Err("stream /Filter is not a name or array".into()),
    };

    let dp_resolved = stream
        .dict
        .get(b"DecodeParms")
        .or_else(|_| stream.dict.get(b"DP"))
        .ok()
        .map(|o| resolve_deep(doc, o, 0));
    let dp0 = match dp_resolved.as_ref() {
        Some(Object::Dictionary(d)) => Some(d),
        Some(Object::Array(a)) => a.first().and_then(|x| x.as_dict().ok()),
        _ => None,
    };

    // Check plain FlateDecode directly because lopdf::Stream::decompress_zlib swallows
    // zlib/Adler errors into log warnings and returns Ok with partial/empty bytes.
    if filters.len() == 1 && matches!(filters[0], b"FlateDecode" | b"Fl") {
        let predictor = dp0.and_then(|d| d.get(b"Predictor").ok()).and_then(|o| o.as_i64().ok()).unwrap_or(1);
        if predictor <= 1 {
            return fit(inflate_capped(&stream.content, limit)?);
        }
        // lopdf applies the predictor on its own full inflate: bound that first
        let hard = crate::memory::MAX_STREAM_BYTES.max(limit.saturating_add(limit / 8));
        if inflate_capped(&stream.content, hard)?.len() as u64 > hard {
            return Err(too_large(hard));
        }
        let mut cloned = stream.clone();
        cloned.dict.set("Filter", Object::Name(filters[0].to_vec()));
        cloned.dict.remove(b"DP");
        cloned.dict.set("DecodeParms", Object::Dictionary(dp0.expect("predictor > 1 requires dict").clone()));
        return fit(cloned.decompressed_content().map_err(|e| format!("corrupt stream: {e}"))?);
    }
    // a chain starting with Flate: its first stage is bounded before lopdf decodes it all
    if matches!(filters.first(), Some(&(b"FlateDecode" | b"Fl"))) {
        let hard = crate::memory::MAX_STREAM_BYTES.max(limit.saturating_add(limit / 8));
        if inflate_capped(&stream.content, hard)?.len() as u64 > hard {
            return Err(too_large(hard));
        }
    }

    let needs_norm = matches!(stream.dict.get(b"Filter"), Ok(Object::Reference(_)) | Ok(Object::Array(_)))
        || stream.dict.has(b"DP")
        || matches!(stream.dict.get(b"DecodeParms"), Ok(Object::Reference(_)) | Ok(Object::Array(_)));
    if needs_norm {
        let mut cloned = stream.clone();
        if let Some(f) = filter_obj {
            cloned.dict.set("Filter", resolve_deep(doc, f, 0));
        }
        cloned.dict.remove(b"DP");
        if let Some(dp) = dp_resolved {
            cloned.dict.set("DecodeParms", dp);
        }
        return fit(cloned.decompressed_content().map_err(|e| format!("corrupt stream: {e}"))?);
    }

    fit(stream.decompressed_content().map_err(|e| format!("corrupt stream: {e}"))?)
}

/// Reads and concatenates every content stream of `page_id`, failing if any entry is
/// missing, non-stream, or fails decompression.
pub fn page_bytes(doc: &Document, page_id: ObjectId) -> Result<Vec<u8>, String> {
    let page = doc.get_dictionary(page_id).map_err(|e| format!("page dictionary: {e}"))?;
    let Ok(contents) = page.get(b"Contents") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let append_ref = |out: &mut Vec<u8>, item: &Object| -> Result<(), String> {
        let id = item
            .as_reference()
            .map_err(|_| "/Contents array entry is not a stream reference".to_string())?;
        let obj = doc.get_object(id).map_err(|e| format!("missing /Contents {id:?}: {e}"))?;
        let st = obj.as_stream().map_err(|e| format!("/Contents {id:?} is not a stream: {e}"))?;
        let bytes = stream_bytes(doc, st)?;
        if !out.is_empty() && !out.last().is_some_and(|b| is_ws(*b)) {
            out.push(b'\n');
        }
        out.extend_from_slice(&bytes);
        Ok(())
    };
    match contents {
        Object::Null => {}
        Object::Reference(id) => match doc.get_object(*id).map_err(|e| format!("missing /Contents {id:?}: {e}"))? {
            Object::Stream(st) => return stream_bytes(doc, st),
            Object::Array(arr) => {
                for item in arr {
                    append_ref(&mut out, item)?;
                }
            }
            _ => return Err(format!("invalid /Contents target {id:?}")),
        },
        Object::Array(arr) => {
            for item in arr {
                append_ref(&mut out, item)?;
            }
        }
        Object::Stream(st) => return stream_bytes(doc, st),
        _ => return Err("invalid page /Contents entry".into()),
    }
    Ok(out)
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
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

/// A name's value with `#xx` escapes decoded (as lopdf reads it).
fn decode_name(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'#' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok());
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

/// Encodes a PDF name with `#XX` escapes where needed so written tokens re-parse identically.
pub fn encode_name(raw: &[u8]) -> String {
    let mut s = String::with_capacity(raw.len() + 1);
    s.push('/');
    for &b in raw {
        if b > 0x20 && b < 0x7f && !is_delim(b) && b != b'#' {
            s.push(b as char);
        } else {
            s.push_str(&format!("#{b:02X}"));
        }
    }
    s
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
    doc_res: Option<(&'a Document, Option<&'a Dictionary>)>,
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

    fn read_literal_string(&mut self) -> Result<Tok, String> {
        let s = self.s;
        self.i += 1; // opening '('
        let mut out = Vec::new();
        let mut depth = 1usize;
        while self.i < s.len() {
            let b = s[self.i];
            match b {
                b'\\' => {
                    self.i += 1;
                    let Some(&esc) = s.get(self.i) else {
                        return Err("unterminated string escape".into());
                    };
                    match esc {
                        b'n' => {
                            out.push(b'\n');
                            self.i += 1;
                        }
                        b'r' => {
                            out.push(b'\r');
                            self.i += 1;
                        }
                        b't' => {
                            out.push(b'\t');
                            self.i += 1;
                        }
                        b'b' => {
                            out.push(0x08);
                            self.i += 1;
                        }
                        b'f' => {
                            out.push(0x0C);
                            self.i += 1;
                        }
                        b'(' | b')' | b'\\' => {
                            out.push(esc);
                            self.i += 1;
                        }
                        b'\r' => {
                            self.i += 1;
                            if s.get(self.i) == Some(&b'\n') {
                                self.i += 1;
                            }
                        }
                        b'\n' => {
                            self.i += 1;
                        }
                        b'0'..=b'7' => {
                            let mut val = u16::from(esc - b'0');
                            self.i += 1;
                            for _ in 0..2 {
                                if let Some(&d) = s.get(self.i) {
                                    if (b'0'..=b'7').contains(&d) {
                                        val = val * 8 + u16::from(d - b'0');
                                        self.i += 1;
                                        continue;
                                    }
                                }
                                break;
                            }
                            out.push(val as u8);
                        }
                        other => {
                            out.push(other);
                            self.i += 1;
                        }
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(b);
                    self.i += 1;
                }
                b')' => {
                    depth -= 1;
                    self.i += 1;
                    if depth == 0 {
                        return Ok(Tok::Str(out));
                    }
                    out.push(b);
                }
                _ => {
                    out.push(b);
                    self.i += 1;
                }
            }
        }
        Err("unterminated string".into())
    }

    fn read_hex_string(&mut self) -> Result<Tok, String> {
        let s = self.s;
        self.i += 1; // opening '<'
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        while self.i < s.len() {
            let b = s[self.i];
            self.i += 1;
            if b == b'>' {
                if let Some(hi) = high {
                    out.push(hi << 4);
                }
                return Ok(Tok::Str(out));
            }
            if is_ws(b) {
                continue;
            }
            let nibble = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(format!("invalid hex byte 0x{b:02X} at byte {}", self.i - 1)),
            };
            match high.take() {
                None => high = Some(nibble),
                Some(hi) => out.push((hi << 4) | nibble),
            }
        }
        Err("unterminated hex string".into())
    }

    fn read_array(&mut self, depth: usize) -> Result<Tok, String> {
        if depth >= MAX_NESTING {
            return Err("array nesting too deep".into());
        }
        self.i += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_space();
            let Some(&b) = self.s.get(self.i) else {
                return Err("unterminated array".into());
            };
            if b == b']' {
                self.i += 1;
                return Ok(Tok::Array(items));
            }
            match self.next_inner(depth + 1)? {
                Some(Lex::Operand(t)) => items.push(t),
                Some(Lex::Keyword(k)) => {
                    return Err(format!("unexpected keyword '{}' inside array", String::from_utf8_lossy(&k)));
                }
                None => return Err("unterminated array".into()),
            }
        }
    }

    fn read_dict(&mut self, depth: usize) -> Result<Tok, String> {
        if depth >= MAX_NESTING {
            return Err("dictionary nesting too deep".into());
        }
        self.i += 2; // '<<'
        let mut pairs = Vec::new();
        loop {
            self.skip_space();
            let s = self.s;
            if self.i >= s.len() {
                return Err("unterminated dictionary".into());
            }
            if s.get(self.i..self.i + 2) == Some(b">>") {
                self.i += 2;
                return Ok(Tok::Dict(pairs));
            }
            let key = match self.next_inner(depth + 1)? {
                Some(Lex::Operand(Tok::Name(n))) => n,
                Some(Lex::Operand(_)) => return Err("dictionary key must be a name".into()),
                Some(Lex::Keyword(k)) => {
                    return Err(format!("unexpected keyword '{}' in dictionary", String::from_utf8_lossy(&k)));
                }
                None => return Err("unterminated dictionary".into()),
            };
            self.skip_space();
            if self.s.get(self.i..self.i + 2) == Some(b">>") {
                return Err("dictionary key without value".into());
            }
            let val = match self.next_inner(depth + 1)? {
                Some(Lex::Operand(t)) => t,
                Some(Lex::Keyword(k)) => {
                    return Err(format!("unexpected keyword '{}' as dictionary value", String::from_utf8_lossy(&k)));
                }
                None => return Err("unterminated dictionary".into()),
            };
            pairs.push((key, val));
        }
    }

    fn next_inner(&mut self, depth: usize) -> Result<Option<Lex>, String> {
        let s = self.s;
        let Some(&c) = s.get(self.i) else { return Ok(None) };
        match c {
            b'/' => {
                self.i += 1;
                let raw = self.regular_run();
                Ok(Some(Lex::Operand(Tok::Name(decode_name(raw)))))
            }
            b'(' => Ok(Some(Lex::Operand(self.read_literal_string()?))),
            b'<' if s.get(self.i + 1) == Some(&b'<') => Ok(Some(Lex::Operand(self.read_dict(depth)?))),
            b'<' => Ok(Some(Lex::Operand(self.read_hex_string()?))),
            b'[' => Ok(Some(Lex::Operand(self.read_array(depth)?))),
            b']' | b')' | b'>' | b'{' | b'}' => Err(format!("unexpected '{}' at byte {}", c as char, self.i)),
            _ => {
                let t = self.regular_run();
                if let Some(n) = parse_number(t) {
                    Ok(Some(Lex::Operand(Tok::Num(n))))
                } else if matches!(t, b"true" | b"false") {
                    Ok(Some(Lex::Operand(Tok::Bool(t == b"true"))))
                } else if t == b"null" {
                    Ok(Some(Lex::Operand(Tok::Null)))
                } else {
                    Ok(Some(Lex::Keyword(t.to_vec())))
                }
            }
        }
    }

    /// Next top-level token; `None` at the end. Assumes `skip_space` was called.
    fn next(&mut self) -> Result<Option<Lex>, String> {
        self.next_inner(0)
    }

    /// After `BI`: reads image dictionary pairs, `ID`, exact binary/encoded payload, and `EI`.
    fn inline_image(&mut self) -> Result<Vec<(Vec<u8>, Tok)>, String> {
        let mut entries: Vec<(Vec<u8>, Tok)> = Vec::new();
        loop {
            self.skip_space();
            let key = match self.next()? {
                None => return Err("inline image without ID".into()),
                Some(Lex::Keyword(k)) if k == b"ID" => break,
                Some(Lex::Operand(Tok::Name(n))) => n,
                Some(Lex::Operand(_)) => return Err("inline image key must be a name".into()),
                Some(Lex::Keyword(k)) => {
                    return Err(format!("unexpected keyword '{}' in inline image dictionary", String::from_utf8_lossy(&k)));
                }
            };
            self.skip_space();
            let val = match self.next()? {
                Some(Lex::Operand(t)) => t,
                Some(Lex::Keyword(k)) => {
                    return Err(format!("unexpected keyword '{}' in inline image value", String::from_utf8_lossy(&k)));
                }
                None => return Err("inline image without ID".into()),
            };
            entries.push((key, val));
        }

        // ISO 32000-1 §8.9.7: single white-space byte separates ID from data; some generators emit CRLF.
        let id_end = self.i;
        let Some(&sep0) = self.s.get(id_end) else {
            return Err("inline image truncated after ID".into());
        };
        if !is_ws(sep0) {
            return Err("inline image ID not followed by white space".into());
        }
        let mut candidates: Vec<usize> = Vec::with_capacity(2);
        if sep0 == b'\r' && self.s.get(id_end + 1) == Some(&b'\n') {
            candidates.push(id_end + 2);
        }
        candidates.push(id_end + 1);

        let mut last_err = String::from("inline image without EI");
        for start in candidates {
            match inline_end(self.s, start, &entries, self.doc_res) {
                Ok(after_ei) => {
                    self.i = after_ei;
                    return Ok(entries);
                }
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }
}

fn entry<'a>(entries: &'a [(Vec<u8>, Tok)], short: &[u8], long: &[u8]) -> Option<&'a Tok> {
    entries.iter().rev().find(|(k, _)| k == short || k == long).map(|(_, v)| v)
}

fn entry_usize(entries: &[(Vec<u8>, Tok)], short: &[u8], long: &[u8]) -> Option<usize> {
    match entry(entries, short, long) {
        Some(Tok::Num(n)) if *n >= 0.0 && n.fract() == 0.0 && *n <= usize::MAX as f64 => Some(*n as usize),
        _ => None,
    }
}

fn dict_entry<'a>(pairs: &'a [(Vec<u8>, Tok)], key: &[u8]) -> Option<&'a Tok> {
    pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn inline_cs_components(tok: &Tok, doc_res: Option<(&Document, Option<&Dictionary>)>, depth: usize) -> Option<usize> {
    if depth > MAX_NESTING {
        return None;
    }
    match tok {
        Tok::Name(n) => match n.as_slice() {
            b"G" | b"DeviceGray" | b"CalGray" => Some(1),
            b"RGB" | b"DeviceRGB" | b"CalRGB" => Some(3),
            b"CMYK" | b"DeviceCMYK" => Some(4),
            other => {
                let (doc, res) = doc_res?;
                colorspace::read(doc, &Object::Name(other.to_vec()), res, 0).map(|cs| usize::from(cs.components))
            }
        },
        Tok::Array(arr) => match arr.first()?.as_name()? {
            b"I" | b"Indexed" | b"Separation" | b"CalGray" | b"DeviceGray" | b"G" => Some(1),
            b"CalRGB" | b"Lab" | b"DeviceRGB" | b"RGB" => Some(3),
            b"DeviceCMYK" | b"CMYK" => Some(4),
            b"DeviceN" => match arr.get(1) {
                Some(Tok::Array(names)) => Some(names.len()),
                _ => None,
            },
            b"ICCBased" => None, // Content streams cannot carry indirect references; ICCBased uses named /CS resources
            _ => None,
        },
        _ => None,
    }
}

/// Uncompressed inline payload length in bytes, if determinable from the inline dictionary and page resources.
fn inline_uncompressed_len(entries: &[(Vec<u8>, Tok)], doc_res: Option<(&Document, Option<&Dictionary>)>) -> Option<usize> {
    let w = entry_usize(entries, b"W", b"Width")?;
    let h = entry_usize(entries, b"H", b"Height")?;
    let mask = entry(entries, b"IM", b"ImageMask") == Some(&Tok::Bool(true));
    let (bpc, comps) = if mask {
        (1usize, 1usize)
    } else {
        let bpc = entry_usize(entries, b"BPC", b"BitsPerComponent")?;
        if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
            return None;
        }
        let cs = entry(entries, b"CS", b"ColorSpace")?;
        let comps = inline_cs_components(cs, doc_res, 0)?;
        (bpc, comps)
    };
    w.checked_mul(bpc)?.checked_mul(comps)?.div_ceil(8).checked_mul(h)
}

/// Checks for `[optional ws] EI (<ws | delim | EOF>)` at `pos`, returning byte index just after `EI`.
fn check_ei_at(s: &[u8], mut pos: usize) -> Option<usize> {
    while pos < s.len() && is_ws(s[pos]) {
        pos += 1;
    }
    if s.get(pos..pos + 2) != Some(b"EI") {
        return None;
    }
    if s.get(pos + 2).is_some_and(|&c| is_regular(c)) {
        return None;
    }
    Some(pos + 2)
}

type InlineDictSlice<'a> = &'a [(Vec<u8>, Tok)];
type FirstFilter<'a> = (&'a [u8], Option<InlineDictSlice<'a>>);

fn first_filter<'a>(entries: &'a [(Vec<u8>, Tok)]) -> Result<Option<FirstFilter<'a>>, String> {
    let dp_tok = entry(entries, b"DP", b"DecodeParms");
    let dp_for = |idx: usize| -> Result<Option<InlineDictSlice<'a>>, String> {
        match dp_tok {
            None | Some(Tok::Null) => Ok(None),
            Some(Tok::Dict(d)) => Ok(Some(d.as_slice())),
            Some(Tok::Array(a)) => match a.get(idx) {
                None | Some(Tok::Null) => Ok(None),
                Some(Tok::Dict(d)) => Ok(Some(d.as_slice())),
                Some(_) => Err("inline image /DP array element is not a dictionary".into()),
            },
            Some(_) => Err("inline image /DP is not a dictionary or array".into()),
        }
    };
    match entry(entries, b"F", b"Filter") {
        None | Some(Tok::Null) => Ok(None),
        Some(Tok::Name(n)) => Ok(Some((n.as_slice(), dp_for(0)?))),
        Some(Tok::Array(a)) if a.is_empty() => Ok(None),
        Some(Tok::Array(a)) => {
            let name = a[0]
                .as_name()
                .ok_or_else(|| "inline image /Filter entry is not a name".to_string())?;
            Ok(Some((name, dp_for(0)?)))
        }
        Some(_) => Err("inline image /Filter must be a name or array".into()),
    }
}

fn flate_consumed(data: &[u8], zlib_header: bool) -> Result<usize, String> {
    let mut d = flate2::Decompress::new(zlib_header);
    let mut out = [0u8; 4096];
    let mut in_pos = 0usize;
    loop {
        let before = d.total_in();
        let status = d
            .decompress(&data[in_pos..], &mut out, flate2::FlushDecompress::None)
            .map_err(|e| format!("corrupt inline FlateDecode: {e}"))?;
        in_pos += (d.total_in() - before) as usize;
        match status {
            flate2::Status::StreamEnd => return Ok(d.total_in() as usize),
            flate2::Status::BufError if in_pos >= data.len() => return Err("truncated inline FlateDecode".into()),
            flate2::Status::Ok | flate2::Status::BufError => {}
        }
    }
}

fn jpeg_consumed(data: &[u8]) -> Result<usize, String> {
    if data.get(0..2) != Some(&[0xFF, 0xD8]) {
        return Err("inline DCTDecode missing SOI marker".into());
    }
    let mut i = 2usize;
    while i < data.len() {
        while i < data.len() && data[i] != 0xFF {
            i += 1;
        }
        while i + 1 < data.len() && data[i + 1] == 0xFF {
            i += 1;
        }
        if i + 1 >= data.len() {
            return Err("truncated inline DCTDecode marker".into());
        }
        let m = data[i + 1];
        i += 2;
        match m {
            0xD9 => return Ok(i), // EOI
            0x00 => return Err("unexpected stuffed 0xFF00 outside JPEG scan".into()),
            0x01 | 0xD0..=0xD8 => continue,
            _ => {
                if i + 2 > data.len() {
                    return Err("truncated inline DCTDecode segment length".into());
                }
                let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                if seg_len < 2 || i + seg_len > data.len() {
                    return Err("invalid inline DCTDecode segment length".into());
                }
                i += seg_len;
                if m == 0xDA {
                    // SOS: entropy-coded scan until next non-stuffed, non-RST marker.
                    while i < data.len() {
                        if data[i] != 0xFF {
                            i += 1;
                            continue;
                        }
                        while i + 1 < data.len() && data[i + 1] == 0xFF {
                            i += 1;
                        }
                        if i + 1 >= data.len() {
                            return Err("truncated inline DCTDecode entropy scan".into());
                        }
                        let next_m = data[i + 1];
                        if next_m == 0x00 || (0xD0..=0xD7).contains(&next_m) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                }
            }
        }
    }
    Err("inline DCTDecode without EOI".into())
}

fn lzw_consumed(data: &[u8], dp: Option<&[(Vec<u8>, Tok)]>) -> Result<usize, String> {
    let early = dp
        .and_then(|d| dict_entry(d, b"EarlyChange"))
        .and_then(Tok::as_num)
        .map(|v| (v as i64) != 0)
        .unwrap_or(true);
    let mut bit_pos = 0usize;
    let total_bits = data.len().saturating_mul(8);
    let read_code = |bit_pos: &mut usize, width: usize| -> Result<u32, String> {
        if *bit_pos + width > total_bits {
            return Err("truncated inline LZWDecode".into());
        }
        let mut val = 0u32;
        for k in 0..width {
            let bp = *bit_pos + k;
            let bit = (data[bp >> 3] >> (7 - (bp & 7))) & 1;
            val = (val << 1) | u32::from(bit);
        }
        *bit_pos += width;
        Ok(val)
    };
    let mut width = 9usize;
    let mut next_code = 258usize;
    let mut prev_clear = true;
    loop {
        let code = read_code(&mut bit_pos, width)?;
        if code == 257 {
            return Ok(bit_pos.div_ceil(8));
        }
        if code == 256 {
            width = 9;
            next_code = 258;
            prev_clear = true;
            continue;
        }
        if prev_clear {
            prev_clear = false;
        } else if next_code < 4096 {
            next_code += 1;
            let limit = (1usize << width) - usize::from(early);
            if next_code == limit && width < 12 {
                width += 1;
            }
        }
    }
}

struct CountingBytes<'a> {
    s: &'a [u8],
    i: usize,
    read: &'a Cell<usize>,
}

impl Iterator for CountingBytes<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        let b = *self.s.get(self.i)?;
        self.i += 1;
        self.read.set(self.i);
        Some(b)
    }
}

fn ccitt_end_and_ei(
    s: &[u8],
    data_start: usize,
    dp: Option<&[(Vec<u8>, Tok)]>,
    w: Option<usize>,
    h: Option<usize>,
) -> Result<usize, String> {
    let dp_int = |k: &[u8]| -> Option<i64> {
        dp.and_then(|d| dict_entry(d, k)).and_then(Tok::as_num).map(|v| v as i64)
    };
    let dp_bool = |k: &[u8]| -> Option<bool> { dp.and_then(|d| dict_entry(d, k)).and_then(Tok::as_bool) };

    let k = dp_int(b"K").unwrap_or(0);
    if k > 0 {
        return Err("inline CCITT K>0 not supported".into());
    }
    if dp_bool(b"EncodedByteAlign") == Some(true) {
        return Err("inline CCITT EncodedByteAlign not supported".into());
    }
    let cols = dp_int(b"Columns").or_else(|| w.map(|v| v as i64)).unwrap_or(1728);
    if cols <= 0 {
        return Err("invalid inline CCITT Columns".into());
    }
    let cols = cols as u32;
    let rows = dp_int(b"Rows").filter(|&r| r > 0).or_else(|| h.map(|v| v as i64)).unwrap_or(0).max(0) as u32;
    let end_of_block = dp_bool(b"EndOfBlock").unwrap_or(true);
    let data = &s[data_start..];
    let read = Cell::new(0usize);

    let (win_lo, win_hi) = if k < 0 {
        let iter = CountingBytes { s: data, i: 0, read: &read }.map(Ok::<u8, std::convert::Infallible>);
        let mut dec = fax::decoder::Group4Decoder::new(iter, cols).unwrap();
        let max_lines = if rows > 0 { rows } else { u32::MAX };
        let mut lines = 0u32;
        let mut got_eof = false;
        while lines < max_lines {
            match dec.advance() {
                Ok(fax::decoder::DecodeStatus::End) => {
                    got_eof = true;
                    break;
                }
                Ok(fax::decoder::DecodeStatus::Incomplete) => lines += 1,
                Err(_) => return Err("corrupt inline CCITT G4 image".into()),
            }
        }
        if !got_eof && end_of_block {
            let _ = dec.advance();
        }
        let r = read.get();
        (r.saturating_sub(8), (r + 4).min(data.len()))
    } else {
        let iter = CountingBytes { s: data, i: 0, read: &read }.map(Ok::<u8, std::convert::Infallible>);
        let mut dec = fax::decoder::Group3Decoder::new(iter).map_err(|_| "corrupt inline CCITT G3 image".to_string())?;
        let max_lines = if rows > 0 { rows } else { u32::MAX };
        let mut lines = 0u32;
        while lines < max_lines {
            match dec.advance() {
                Ok(status) => {
                    lines += 1;
                    if status == fax::decoder::DecodeStatus::End {
                        break;
                    }
                }
                Err(_) => return Err("corrupt inline CCITT G3 image".into()),
            }
        }
        let r = read.get();
        (r.saturating_sub(8), (r + 8).min(data.len()))
    };

    for end in win_lo..=win_hi {
        let Some(after_ei) = check_ei_at(s, data_start + end) else {
            continue;
        };
        let slice = &data[..end];
        let mut rows_back = 0u32;
        let valid = if k < 0 {
            fax::decoder::decode_g4(slice.iter().copied(), cols, (rows > 0).then_some(rows), |_| rows_back += 1).is_some()
                && (rows == 0 || rows_back == rows)
        } else {
            let iter = slice.iter().copied().map(Ok::<u8, std::convert::Infallible>);
            if let Ok(mut dec) = fax::decoder::Group3Decoder::new(iter) {
                while rows == 0 || rows_back < rows {
                    match dec.advance() {
                        Ok(st) => {
                            rows_back += 1;
                            if st == fax::decoder::DecodeStatus::End {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if rows > 0 { rows_back == rows } else { rows_back > 0 }
            } else {
                false
            }
        };
        if valid {
            return Ok(after_ei);
        }
    }
    Err("inline CCITT image without EI".into())
}

/// Finds exact byte offset right after `EI` when binary/encoded inline image data begins at `data_start`.
fn inline_end(
    s: &[u8],
    data_start: usize,
    entries: &[(Vec<u8>, Tok)],
    doc_res: Option<(&Document, Option<&Dictionary>)>,
) -> Result<usize, String> {
    // 1. Explicit /L or /Length (PDF 2.0 / some writers).
    if let Some(len) = entry_usize(entries, b"L", b"Length") {
        let end = data_start.checked_add(len).ok_or_else(|| "inline image /Length overflow".to_string())?;
        return check_ei_at(s, end).ok_or_else(|| "inline image missing EI at /Length".into());
    }

    // 2. Uncompressed inline image: exact sample byte size from /W, /H, /BPC, /CS or /IM.
    let filter = first_filter(entries)?;
    if filter.is_none() {
        let len = inline_uncompressed_len(entries, doc_res).ok_or_else(|| "inline image without verifiable length".to_string())?;
        let end = data_start.checked_add(len).ok_or_else(|| "inline image size overflow".to_string())?;
        return check_ei_at(s, end).ok_or_else(|| "inline image missing EI after uncompressed data".into());
    }

    // 3. Compressed/encoded inline image: framed deterministically by the first filter.
    let (fname, dp) = filter.expect("checked");
    let data = s.get(data_start..).ok_or_else(|| "inline image truncated".to_string())?;
    let w = entry_usize(entries, b"W", b"Width");
    let h = entry_usize(entries, b"H", b"Height");
    if matches!(fname, b"CCITTFaxDecode" | b"CCF") {
        return ccitt_end_and_ei(s, data_start, dp, w, h);
    }
    let consumed = match fname {
        b"ASCIIHexDecode" | b"AHx" => {
            let mut i = 0;
            while i < data.len() {
                let b = data[i];
                if b == b'>' {
                    break;
                }
                if !is_ws(b) && !b.is_ascii_hexdigit() {
                    return Err("invalid byte in inline AHx image".into());
                }
                i += 1;
            }
            if i >= data.len() {
                return Err("unterminated inline AHx image".into());
            }
            i + 1
        }
        b"ASCII85Decode" | b"A85" => {
            let mut i = 0;
            let mut group = 0usize;
            let mut found = None;
            while i < data.len() {
                let b = data[i];
                if b == b'~' {
                    if data.get(i + 1) == Some(&b'>') {
                        found = Some(i + 2);
                        break;
                    }
                    return Err("malformed EOD in inline A85 image".into());
                }
                if is_ws(b) {
                    i += 1;
                    continue;
                }
                if b == b'z' {
                    if group != 0 {
                        return Err("misplaced 'z' in inline A85 image".into());
                    }
                    i += 1;
                    continue;
                }
                if (b'!'..=b'u').contains(&b) {
                    group = (group + 1) % 5;
                    i += 1;
                    continue;
                }
                return Err("invalid byte in inline A85 image".into());
            }
            found.ok_or_else(|| "unterminated inline A85 image".to_string())?
        }
        b"RunLengthDecode" | b"RL" => {
            let mut i = 0usize;
            let mut end = None;
            while i < data.len() {
                let n = data[i];
                i += 1;
                if n == 128 {
                    end = Some(i);
                    break;
                } else if n < 128 {
                    i = i.checked_add(usize::from(n) + 1).ok_or_else(|| "inline RL overflow".to_string())?;
                    if i > data.len() {
                        return Err("truncated inline RL image".into());
                    }
                } else {
                    if i >= data.len() {
                        return Err("truncated inline RL image".into());
                    }
                    i += 1;
                }
            }
            end.ok_or_else(|| "unterminated inline RL image".to_string())?
        }
        b"FlateDecode" | b"Fl" => flate_consumed(data, true).or_else(|_| flate_consumed(data, false))?,
        b"DCTDecode" | b"DCT" => jpeg_consumed(data)?,
        b"LZWDecode" | b"LZW" => lzw_consumed(data, dp)?,
        other => return Err(format!("unsupported inline image filter '{}'", String::from_utf8_lossy(other))),
    };
    check_ei_at(s, data_start + consumed).ok_or_else(|| "inline image without EI after encoded data".into())
}

fn ops_inner(content: &[u8], doc_res: Option<(&Document, Option<&Dictionary>)>) -> Result<Vec<Op>, String> {
    let mut lx = Lexer { s: content, i: 0, doc_res };
    let mut out = Vec::new();
    let mut operands: Vec<Tok> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut q_depth = 0usize;
    let mut bx_depth = 0usize;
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
                match k.as_slice() {
                    b"BI" => {
                        if !operands.is_empty() {
                            return Err("dangling operands before BI".into());
                        }
                        operands.push(Tok::Dict(lx.inline_image()?));
                    }
                    b"BX" => bx_depth += 1,
                    b"EX" => {
                        if bx_depth == 0 {
                            return Err("unexpected EX without BX".into());
                        }
                        bx_depth -= 1;
                    }
                    b"q" => {
                        if bx_depth == 0 && !operands.is_empty() {
                            return Err("q with operands".into());
                        }
                        q_depth += 1;
                    }
                    b"Q" => {
                        if bx_depth == 0 && !operands.is_empty() {
                            return Err("Q with operands".into());
                        }
                        if q_depth == 0 {
                            return Err("Q underflow (no matching q)".into());
                        }
                        q_depth -= 1;
                    }
                    b"Do" if bx_depth == 0 => {
                        if operands.len() != 1 || !matches!(operands[0], Tok::Name(_)) {
                            return Err("Do must have one name operand".into());
                        }
                    }
                    b"cm" if bx_depth == 0 && (operands.len() != 6 || !operands.iter().all(|t| matches!(t, Tok::Num(_)))) => {
                        return Err("cm must have six numeric operands".into());
                    }
                    _ => {}
                }
                out.push(Op {
                    operator: k,
                    operands: std::mem::take(&mut operands),
                    operand_starts: std::mem::take(&mut starts),
                    end: lx.i,
                });
            }
        }
    }
    if !operands.is_empty() {
        return Err("dangling operands at end of content stream".into());
    }
    Ok(out)
}

/// Every operation of `content`, with byte offsets. Fails loudly on syntax errors or truncation.
pub fn ops(content: &[u8]) -> Result<Vec<Op>, String> {
    ops_inner(content, None)
}

/// Like [`ops`], resolving named `/ColorSpace` entries of uncompressed inline images in `resources`.
pub fn ops_with_resources(content: &[u8], doc: &Document, resources: Option<&Dictionary>) -> Result<Vec<Op>, String> {
    ops_inner(content, Some((doc, resources)))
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
            lopdf::Object::Name(n) => s.push_str(&encode_name(n)),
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
    use crate::imaging::tiff::Bitmap;
    use flate2::{write::ZlibEncoder, Compression};
    use lopdf::dictionary;
    use std::io::Write;

    #[test]
    fn decoded_stream_over_the_limit_fails_or_is_cut() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&vec![b' '; 4 << 20]).unwrap();
        let st = Stream::new(dictionary! { "Filter" => "FlateDecode" }, enc.finish().unwrap());
        let doc = Document::with_version("1.5");
        let e = stream_bytes_capped(&doc, &st, 1 << 20, Cap::Fail).unwrap_err();
        assert!(e.starts_with(TOO_LARGE), "{e}");
        assert_eq!(stream_bytes_capped(&doc, &st, 1 << 20, Cap::Truncate).unwrap().len(), 1 << 20);
        assert_eq!(stream_bytes(&doc, &st).unwrap().len(), 4 << 20);
    }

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
        assert_eq!(
            cm.operands,
            vec![
                Tok::Num(1.0),
                Tok::Num(0.0),
                Tok::Num(0.0),
                Tok::Num(1.0),
                Tok::Num(0.0),
                Tok::Num(0.0)
            ]
        );
    }

    #[test]
    fn skips_inline_images_with_binary_and_high_bytes_after_ei() {
        // 1. Uncompressed: exact length (9 bytes), containing " EI" and "/X Do" inside pixels.
        let mut c = b"BI /W 9 /H 1 /BPC 8 /CS /G ID ".to_vec();
        c.extend_from_slice(b" EI /X Do");
        c.extend_from_slice(b"\nEI/Im0 Do"); // delimiter immediately after EI
        assert_eq!(names(&c), vec![b"Im0".to_vec()]);

        // 2. Real CCITT G4 inline image followed by WinAnsi non-ASCII bytes (>= 0x80) and another Do.
        let mut bm = Bitmap::blank(17, 5, 1);
        bm.set_black(3, 2, true);
        bm.set_black(12, 4, true);
        let g4 = crate::imaging::g4::encode(&bm);
        let mut c2 = b"q BI /W 17 /H 5 /BPC 1 /IM true /F /CCF /DP <</K -1 /Columns 17 /Rows 5>> ID ".to_vec();
        c2.extend_from_slice(&g4);
        c2.extend_from_slice(b"\nEI\nBT (Caff\xe8 \xe0) Tj ET /ImG4 Do Q");
        assert_eq!(names(&c2), vec![b"ImG4".to_vec()]);

        // 3. FlateDecode inline image containing literal " EI " in the stream / followed by high bytes.
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&[0x00, 0xFF, b' ', b'E', b'I', b' ', 0xAA, 0xBB]).unwrap();
        let fl = enc.finish().unwrap();
        let mut c3 = b"BI /W 8 /H 1 /BPC 8 /CS /G /F /Fl ID\r\n".to_vec();
        c3.extend_from_slice(&fl);
        c3.extend_from_slice(b"EI%comment\n(\xff) Tj /ImFl Do");
        assert_eq!(names(&c3), vec![b"ImFl".to_vec()]);

        // 4. RunLengthDecode inline image with byte 128 inside a literal run before real EOD 128.
        let mut c4 = b"BI /W 3 /H 1 /BPC 8 /CS /G /F /RL ID ".to_vec();
        c4.extend_from_slice(&[2, 0x10, 128, 0x20, 128]);
        c4.extend_from_slice(b" EI /ImRl Do");
        assert_eq!(names(&c4), vec![b"ImRl".to_vec()]);

        // 5. Named /Indexed color space on an unfiltered inline image resolved from /Resources.
        let doc = Document::with_version("1.5");
        let res = dictionary! {
            "ColorSpace" => dictionary! {
                "Pal" => vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 1.into(), Object::String(vec![255; 6], lopdf::StringFormat::Hexadecimal)]
            }
        };
        let mut c5 = b"BI /W 8 /H 2 /BPC 1 /CS /Pal ID ".to_vec();
        c5.extend_from_slice(&[0x45, 0x49]); // "EI" as raw pixels!
        c5.extend_from_slice(b" EI /ImPal Do");
        let parsed = ops_with_resources(&c5, &doc, Some(&res)).unwrap();
        let do_op = parsed.iter().find(|o| o.operator == b"Do").unwrap();
        assert_eq!(do_op.operands[0].as_name(), Some(b"ImPal".as_slice()));
    }

    #[test]
    fn rejects_corrupt_or_truncated_streams() {
        assert!(ops(b"q (unterminated").is_err());
        assert!(ops(b"q <41G> Tj Q").is_err());
        assert!(ops(b"q [1 2 3").is_err());
        assert!(ops(b"q <</MCID 0> BDC Q").is_err());
        assert!(ops(b"q /Im0 Do Q Q").is_err());
        assert!(ops(b"10 20").is_err());
        assert!(ops(b"1 2 cm").is_err());
        assert!(ops(b"123 Do").is_err());
        assert!(ops(b"BI /W 8 /H 1 /BPC 1 /CS /G ID \x00\xFF EI").is_err());
        assert!(ops(b"BI /W 8 /H 3 /BPC 1 /CS /G ID \xFF EI").is_err());
        assert!(ops(b"q /Im0 Do Q }").is_err());

        let mut doc = Document::with_version("1.5");
        let bad_flate = Stream::new(dictionary! { "Filter" => "FlateDecode" }, b"not zlib".to_vec());
        assert!(stream_bytes(&doc, &bad_flate).is_err());
        let missing_id = doc.new_object_id();
        let page = doc.add_object(dictionary! { "Type" => "Page", "Contents" => missing_id });
        assert!(page_bytes(&doc, page).is_err());
    }

    #[test]
    fn formats_numbers_without_f32_loss() {
        assert_eq!(fmt_num(2.0), "2");
        assert_eq!(fmt_num(-0.0), "0");
        assert_eq!(fmt_num(12345.678901), "12345.678901");
        assert_eq!(fmt_num(0.000123456789), "0.000123456789");
        assert_eq!(fmt_num(1e-15), "0");
        assert_eq!(encode_name(b"A#B/1 C"), "/A#23B#2F1#20C");
    }

    #[test]
    fn stream_bytes_supports_dp_predictor_array_and_indirect_parms() {
        // 2 rows × 4 bytes raw -> PNG Up (filter byte 2): row 0 = [2, 10, 20, 30, 40], row 1 delta = [2, 1, 1, 1, 1] => row 1 = [11, 21, 31, 41]
        let predicted = [2u8, 10, 20, 30, 40, 2, 1, 1, 1, 1];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&predicted).unwrap();
        let compressed = enc.finish().unwrap();

        let mut doc = Document::with_version("1.5");
        let st_dp = Stream::new(
            dictionary! {
                "Filter" => "FlateDecode",
                "DP" => dictionary! { "Predictor" => 12, "Columns" => 4 },
            },
            compressed.clone(),
        );
        assert_eq!(stream_bytes(&doc, &st_dp).unwrap(), vec![10, 20, 30, 40, 11, 21, 31, 41]);

        let cols_id = doc.add_object(Object::Integer(4));
        let st_arr = Stream::new(
            dictionary! {
                "Filter" => vec![Object::Name(b"FlateDecode".to_vec())],
                "DecodeParms" => vec![Object::Dictionary(dictionary! { "Predictor" => 12, "Columns" => cols_id })],
            },
            compressed,
        );
        assert_eq!(stream_bytes(&doc, &st_arr).unwrap(), vec![10, 20, 30, 40, 11, 21, 31, 41]);

        let parsed = ops(b"BI /W 2 /H 1 /BPC 1 /IM true ID \x80 EI").unwrap();
        let bi = parsed.iter().find(|o| o.operator == b"BI").unwrap();
        assert!(bi.operands.first().and_then(Tok::as_dict).is_some());
    }
}
