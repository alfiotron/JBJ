//! JBIG2 images (`/JBIG2Decode`, ISO 32000-1 §7.4.7), read only when the "jbig2" setting is on,
//! and only when coded **losslessly** (decision of 2026-12-05): generic regions only.
//!
//! JBIG2 turns lossy through its symbol and halftone codings: an encoder groups shapes that look
//! "similar enough" (letters, but also screentone dots) and paints one representative for all of
//! them. The substituted dots lose the sub-pixel position their own shapes carried, so a
//! screentone can come out with banding or a shifted tone already in the source, which no
//! resampling can remove (simulation in `.legato/lab/jbig2-lossy/`: after JBJ the low-frequency
//! banding is the source's, original or lossy; substitution made it worse in 11 of 48 patches,
//! better in 8, and moved tones by up to 1.3 points, unpredictably). Matching the printer grid
//! makes sense only for pixels that are the original ones, so streams with symbol dictionaries,
//! text regions, pattern dictionaries, halftone regions or refinement leave the page intact (they
//! are where substitution can happen; refinement can make them exact, but JBJ cannot tell).
//! Generic regions code every pixel as it is (arithmetic or MMR).
//!
//! Decoder: `hayro-jbig2` (pure Rust), upstream main pinned in Cargo.toml: the 0.4.0 release
//! hangs on some malformed streams and has no memory limit (spike of 2026-12-03,
//! `.legato/lab/jbig2-spike/`). Before decoding, [`precheck`] reads the segment headers: the page
//! must be declared exactly `/Width × /Height` (a 30-byte stream can otherwise ask for a
//! 65535 × 65535 page, 512 MB) and the stream must be a plain embedded page. The decoder then runs
//! with a memory limit, the job's cancel flag and a panic guard.
//!
//! JBIG2 counts black as 1; PDF filter output counts black as 0 (like CCITT with BlackIs1
//! false), so the samples are inverted once here and `/Decode`, `/ImageMask`, palettes work as
//! for any other 1-bit image. Resampled images are written back as CCITT G4 or Flate
//! (`write::bitmap_xobject`), never as JBIG2.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use lopdf::{Document, Object, Stream};

use super::extract::ExtractError;

/// Memory the decoder may hold at once: the page bitmap (at most
/// [`crate::memory::MAX_STREAM_BYTES`], checked before) plus its dictionaries and regions.
const MEMORY_LIMIT: usize = (crate::memory::MAX_STREAM_BYTES + (512 << 20)) as usize;
/// Segments in one image stream: real files have a handful to a few thousand.
const MAX_SEGMENTS: usize = 100_000;

const PAGE_INFORMATION: u8 = 48;
const END_OF_FILE: u8 = 51;

/// Label (shown as the "format" of the untouched page) of a stream JBJ does not take.
pub const LOSSY_SYMBOLS: &str = "JBIG2 symbol coding (possibly lossy)";
pub const LOSSY_HALFTONE: &str = "JBIG2 halftone coding (possibly lossy)";
pub const REFINEMENT: &str = "JBIG2 refinement";

/// Whether a segment type (T.88 §7.3) may appear in a stream JBJ decodes.
fn segment_allowed(kind: u8) -> Result<(), String> {
    match kind {
        // generic regions (intermediate, immediate, immediate lossless): every pixel coded
        36 | 38 | 39 => Ok(()),
        // page information, end of page / stripe / file, profiles, tables, extension
        48..=53 | 62 => Ok(()),
        // symbol dictionary, text regions: where shapes are substituted
        0 | 4 | 6 | 7 => Err(LOSSY_SYMBOLS.into()),
        // pattern dictionary, halftone regions
        16 | 20 | 22 | 23 => Err(LOSSY_HALFTONE.into()),
        40 | 42 | 43 => Err(REFINEMENT.into()),
        other => Err(format!("JBIG2 segment type {other}")),
    }
}

/// The global segments of `/JBIG2Globals`: only types JBJ accepts (a symbol dictionary there is
/// lossy coding as anywhere else).
pub fn precheck_globals(data: &[u8]) -> Result<(), String> {
    let mut i = 0usize;
    let mut n = 0usize;
    while i < data.len() {
        let h = header(data, i).ok_or("JBIG2 globals unreadable")?;
        n += 1;
        if n > MAX_SEGMENTS {
            return Err("JBIG2 too many segments".into());
        }
        segment_allowed(h.kind)?;
        if h.data_len == u32::MAX {
            return Err("JBIG2 segment of unknown length".into());
        }
        i = (i + h.len).checked_add(h.data_len as usize).ok_or("JBIG2 segment length")?;
        if i > data.len() {
            return Err("JBIG2 globals truncated".into());
        }
    }
    Ok(())
}

struct Header {
    kind: u8,
    page: u32,
    data_len: u32,
    len: usize,
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

/// One segment header (T.88 §7.2) starting at `i`.
fn header(b: &[u8], i: usize) -> Option<Header> {
    let number = be32(b, i)?;
    let flags = *b.get(i + 4)?;
    let mut p = i + 5;
    let first = *b.get(p)?;
    let referred = if first >> 5 == 7 {
        let n = be32(b, p)? & 0x1fff_ffff;
        p = p.checked_add(4 + (n as usize + 1).div_ceil(8))?;
        n as usize
    } else {
        p += 1;
        (first >> 5) as usize
    };
    let size: usize = if number <= 256 { 1 } else if number <= 65536 { 2 } else { 4 };
    p = p.checked_add(size.checked_mul(referred)?)?;
    let page = if flags & 0x40 != 0 {
        let v = be32(b, p)?;
        p += 4;
        v
    } else {
        p += 1;
        u32::from(*b.get(p - 1)?)
    };
    let data_len = be32(b, p)?;
    p += 4;
    Some(Header { kind: flags & 0x3f, page, data_len, len: p - i })
}

/// Reads the segment headers of an embedded page stream without decoding anything: `Err` with
/// a short reason when JBJ leaves the image alone (the page stays byte-intact, as for any
/// unsupported format).
pub fn precheck(data: &[u8], width: u32, height: u32) -> Result<(), String> {
    let mut i = 0usize;
    let mut segments = 0usize;
    let mut page_size = None;
    let mut pages = std::collections::BTreeSet::new();
    while i < data.len() {
        let h = header(data, i).ok_or("JBIG2 segment header unreadable")?;
        segments += 1;
        if segments > MAX_SEGMENTS {
            return Err("JBIG2 too many segments".into());
        }
        if h.kind == END_OF_FILE {
            break;
        }
        segment_allowed(h.kind)?;
        if h.page != 0 {
            pages.insert(h.page);
        }
        if h.data_len == u32::MAX {
            // allowed by T.88 only for an immediate generic region whose end is found by
            // scanning: rare in PDF, and nothing after it can be checked here
            return Err("JBIG2 segment of unknown length".into());
        }
        let start = i + h.len;
        let end = start.checked_add(h.data_len as usize).ok_or("JBIG2 segment length")?;
        if end > data.len() {
            return Err("JBIG2 stream truncated".into());
        }
        if h.kind == PAGE_INFORMATION {
            if page_size.is_some() {
                return Err("JBIG2 several page information segments".into());
            }
            let w = be32(data, start).ok_or("JBIG2 page information")?;
            let hh = be32(data, start + 4).ok_or("JBIG2 page information")?;
            page_size = Some((w, hh));
        }
        i = end;
    }
    if pages.len() > 1 {
        return Err("JBIG2 several pages in one image".into());
    }
    match page_size {
        None => Err("JBIG2 without page information".into()),
        Some((_, u32::MAX)) => Err("JBIG2 striped page of unknown height".into()),
        Some((w, h)) if (w, h) != (width, height) => Err(format!("JBIG2 page {w}×{h} ≠ image {width}×{height}")),
        Some(_) => Ok(()),
    }
}

/// The `/JBIG2Globals` stream of the image (filter index 0), decoded with its own filters.
fn globals_bytes(doc: &Document, stream: &Stream) -> Result<Option<Vec<u8>>, ExtractError> {
    let deref = |o: &'_ Object| -> Object { doc.dereference(o).map(|(_, x)| x.clone()).unwrap_or_else(|_| o.clone()) };
    let parms = match stream.dict.get(b"DecodeParms").or_else(|_| stream.dict.get(b"DP")).ok().map(deref) {
        Some(Object::Dictionary(d)) => Some(d),
        Some(Object::Array(a)) => a.first().map(deref).and_then(|o| o.as_dict().ok().cloned()),
        _ => None,
    };
    let Some(g) = parms.as_ref().and_then(|p| p.get(b"JBIG2Globals").ok()) else {
        return Ok(None);
    };
    let g = match g {
        Object::Reference(id) => doc.get_object(*id).map_err(|e| ExtractError::Damaged(format!("/JBIG2Globals: {e}")))?,
        o => o,
    };
    let Ok(gs) = g.as_stream() else {
        return Err(ExtractError::Damaged("/JBIG2Globals is not a stream".into()));
    };
    super::content::stream_bytes_capped(doc, gs, crate::memory::MAX_STREAM_BYTES, super::content::Cap::Fail).map(Some).map_err(|e| {
        if e.starts_with(super::content::TOO_LARGE) {
            ExtractError::TooLarge(format!("/JBIG2Globals: {e}"))
        } else {
            ExtractError::Damaged(format!("/JBIG2Globals: {e}"))
        }
    })
}

/// Whether the image's `/JBIG2Globals` (if any) can be read: checked by the scan, so a broken
/// reference leaves the page intact instead of stopping the job.
pub fn globals_readable(doc: &Document, stream: &Stream) -> Result<(), String> {
    match globals_bytes(doc, stream).map_err(|e| e.to_string())? {
        Some(g) => precheck_globals(&g),
        None => Ok(()),
    }
}

fn map_err(e: hayro_jbig2::DecodeError) -> ExtractError {
    match e {
        hayro_jbig2::DecodeError::MemoryLimitExceeded => ExtractError::TooLarge("JBIG2 decoder memory limit".into()),
        hayro_jbig2::DecodeError::Cancelled => ExtractError::Unsupported("cancelled".into()),
        other => ExtractError::Damaged(format!("JBIG2: {other}")),
    }
}

/// Decodes a `/JBIG2Decode` image (sole filter) into packed PDF samples: rows of ⌈width/8⌉
/// bytes, MSB first, black = 0. A cancel turns into `Unsupported("cancelled")`: the caller
/// checks its flag right after.
pub fn decode(doc: &Document, stream: &Stream, width: u32, height: u32, cancel: Option<&AtomicBool>) -> Result<Vec<u8>, ExtractError> {
    precheck(&stream.content, width, height).map_err(ExtractError::Unsupported)?;
    let globals = globals_bytes(doc, stream)?;
    if let Some(g) = &globals {
        precheck_globals(g).map_err(ExtractError::Unsupported)?;
    }
    // the decoder wants a 'static cancel check: a flag of its own, raised by a watcher thread
    // while the job's flag is up (the watcher ends with the decode)
    let flag = Arc::new(AtomicBool::new(false));
    let done = AtomicBool::new(false);
    let settings = hayro_jbig2::DecodeSettings {
        strict: false,
        memory_limit: Some(MEMORY_LIMIT),
        cancel: Some(hayro_jbig2::CancelHandle::new({
            let flag = flag.clone();
            move || flag.load(Ordering::Relaxed)
        })),
    };
    let run = || -> Result<Vec<u8>, ExtractError> {
        let globals = match &globals {
            Some(g) if !g.is_empty() => Some(hayro_jbig2::Globals::new(g, &settings).map_err(map_err)?),
            _ => None,
        };
        let page = hayro_jbig2::Page::new_embedded(&stream.content, globals.as_ref(), &settings).map_err(map_err)?;
        let bm = page.decode().map_err(map_err)?;
        if (bm.width(), bm.height()) != (width, height) {
            return Err(ExtractError::Damaged(format!("JBIG2 decoded {}×{} ≠ image {width}×{height}", bm.width(), bm.height())));
        }
        let bpr = (width as usize).div_ceil(8);
        let mut out = Vec::with_capacity(bpr * height as usize);
        for row in bm.rows() {
            if flag.load(Ordering::Relaxed) {
                return Err(ExtractError::Unsupported("cancelled".into()));
            }
            out.extend(row.iter().flat_map(|w| w.to_be_bytes()).take(bpr).map(|b| !b));
        }
        Ok(out)
    };
    std::thread::scope(|scope| {
        if let Some(job) = cancel {
            let (flag, done) = (&flag, &done);
            scope.spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    if job.load(Ordering::Relaxed) {
                        flag.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
            .unwrap_or_else(|_| Err(ExtractError::Damaged("JBIG2 decoder failure (internal error)".into())));
        done.store(true, Ordering::Relaxed);
        r
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::imaging::tiff::Bitmap;
    use lopdf::dictionary;

    /// Segment header with a one-byte page association and no referred segments.
    fn seg(number: u32, kind: u8, page: u8, data: &[u8]) -> Vec<u8> {
        let mut h = number.to_be_bytes().to_vec();
        h.extend_from_slice(&[kind, 0, page]);
        h.extend_from_slice(&(data.len() as u32).to_be_bytes());
        h.extend_from_slice(data);
        h
    }

    fn page_info(width: u32, height: u32) -> Vec<u8> {
        let mut d = width.to_be_bytes().to_vec();
        d.extend_from_slice(&height.to_be_bytes());
        d.extend_from_slice(&[0; 11]); // resolution, flags, striping
        seg(0, PAGE_INFORMATION, 1, &d)
    }

    /// An embedded JBIG2 page stream holding `bm` (bit 0 = black, as CCITT) as one MMR generic
    /// region: the region data of an MMR generic region is CCITT G4 (T.88 §6.2.6).
    pub(crate) fn mmr_page(bm: &Bitmap) -> Vec<u8> {
        assert_eq!(bm.photometric, 1);
        let mut out = page_info(bm.width, bm.height);
        let mut d = bm.width.to_be_bytes().to_vec();
        d.extend_from_slice(&bm.height.to_be_bytes());
        d.extend_from_slice(&[0; 9]); // x, y, combination operator OR
        d.push(1); // MMR
        d.extend(crate::imaging::g4::encode(bm));
        out.extend(seg(1, 38, 1, &d)); // immediate generic region
        out.extend(seg(2, 49, 1, &[])); // end of page
        out
    }

    fn pattern(w: u32, h: u32) -> Bitmap {
        let black: Vec<bool> = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            (x * 7 + y * 3) % 11 < 4 || x == 0 || y == h - 1
        }).collect();
        Bitmap::from_bools(&black, w, h, 1)
    }

    #[test]
    fn mmr_page_decodes_to_the_same_pdf_samples() {
        // widths around a byte boundary catch bit-order and padding slips
        for w in [1u32, 7, 8, 9, 37] {
            let bm = pattern(w, 13);
            let doc = Document::with_version("1.5");
            let st = Stream::new(dictionary! { "Width" => w as i64, "Height" => 13, "BitsPerComponent" => 1, "Filter" => "JBIG2Decode" }, mmr_page(&bm));
            let got = decode(&doc, &st, w, 13, None).unwrap();
            let out = Bitmap { width: w, height: 13, photometric: 1, data: got };
            for y in 0..13 {
                for x in 0..w {
                    assert_eq!(out.is_black(x, y), bm.is_black(x, y), "w {w} pixel {x},{y}");
                }
            }
        }
    }

    #[test]
    fn precheck_refuses_what_it_cannot_vouch_for() {
        let bm = pattern(16, 4);
        let good = mmr_page(&bm);
        assert_eq!(precheck(&good, 16, 4), Ok(()));
        // size declared in the stream different from /Width × /Height (a tiny stream asking for a huge page)
        assert!(precheck(&good, 16, 5).unwrap_err().contains("≠"));
        let mut huge = page_info(65535, 65535);
        huge.extend(seg(1, 49, 1, &[]));
        assert!(precheck(&huge, 100, 100).is_err());
        // striped page of unknown height
        let mut striped = page_info(16, u32::MAX);
        striped.extend(seg(1, 50, 1, &3u32.to_be_bytes()));
        assert!(precheck(&striped, 16, 4).unwrap_err().contains("unknown height"));
        // truncated, empty, no page information
        assert!(precheck(&good[..good.len() - 5], 16, 4).is_err());
        assert!(precheck(&[], 16, 4).is_err());
        assert!(precheck(&seg(1, 49, 1, &[]), 16, 4).is_err());
        // the codings where shapes can be substituted, in the page stream or in the globals
        for (kind, label) in [(0u8, LOSSY_SYMBOLS), (6, LOSSY_SYMBOLS), (16, LOSSY_HALFTONE), (22, LOSSY_HALFTONE), (42, REFINEMENT)] {
            let mut page = page_info(16, 4);
            page.extend(seg(1, kind, 1, &[0; 4]));
            assert_eq!(precheck(&page, 16, 4).unwrap_err(), label, "type {kind}");
            assert_eq!(precheck_globals(&seg(0, kind, 0, &[0; 4])).unwrap_err(), label, "globals type {kind}");
        }
        assert_eq!(precheck_globals(&seg(0, 62, 0, &[0; 4])), Ok(()));
    }

    #[test]
    fn damaged_and_cancelled_streams() {
        let bm = pattern(64, 32);
        let doc = Document::with_version("1.5");
        let mut data = mmr_page(&bm);
        // corrupt the MMR data inside the region (keep the headers valid)
        let n = data.len();
        for b in &mut data[n - 30..n - 12] {
            *b = 0xFF;
        }
        let st = Stream::new(dictionary! { "Width" => 64, "Height" => 32, "Filter" => "JBIG2Decode" }, data);
        // the decoder may decode garbage leniently or fail; it must not hang or panic
        let _ = decode(&doc, &st, 64, 32, None);
        // a cancel already raised stops the decode
        let st = Stream::new(dictionary! { "Width" => 64, "Height" => 32, "Filter" => "JBIG2Decode" }, mmr_page(&bm));
        let cancel = AtomicBool::new(true);
        match decode(&doc, &st, 64, 32, Some(&cancel)) {
            Err(ExtractError::Unsupported(u)) => assert_eq!(u, "cancelled"),
            Ok(_) => {} // finished before the watcher saw the flag: allowed
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn broken_globals_reference_is_damaged() {
        let bm = pattern(8, 8);
        let mut doc = Document::with_version("1.5");
        let not_stream = doc.add_object(Object::Integer(3));
        let st = Stream::new(
            dictionary! { "Width" => 8, "Height" => 8, "Filter" => "JBIG2Decode", "DecodeParms" => dictionary! { "JBIG2Globals" => not_stream } },
            mmr_page(&bm),
        );
        assert!(matches!(decode(&doc, &st, 8, 8, None), Err(ExtractError::Damaged(_))));
        assert!(globals_readable(&doc, &st).is_err());
    }
}
