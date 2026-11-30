//! The original document for the conformance check without loading it a second time.
//!
//! When the job loads the input, the conformance check will later need the original as it
//! was (the job rewrites its own copy). Loading the file again costs about twice its size for a
//! moment (lopdf reads the whole file, then copies every stream out of it): 0.85 GB for a
//! 413 MB book. Instead, right after the first load, [`OriginalIndex::build`] keeps a
//! *skeleton*: every object, with streams emptied, plus where each stream's bytes are in the
//! file. Every span is checked byte for byte against what lopdf read, so the bytes read back
//! later are exactly those of the loaded original; anything that does not match (or an
//! encrypted file) refuses the index and the job reloads the file as before.
//!
//! The conformance check then builds each block of pages from the skeleton and reads from disk
//! only the streams that block draws ([`OriginalIndex::fill`]).

use lopdf::{Document, Object, ObjectId, Stream};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct OriginalIndex {
    skeleton: Document,
    path: PathBuf,
    /// The file as indexed, kept open: replaced on disk (saved under the same name, which writes a
    /// new file), it still reads the indexed bytes.
    file: std::sync::Mutex<File>,
    /// Length and modification time when indexed: an overwrite in place is caught by [`Self::fill`].
    stamp: (u64, Option<std::time::SystemTime>),
    /// Stream object → (offset, length) of its bytes in the file.
    spans: HashMap<ObjectId, (u64, usize)>,
}

impl OriginalIndex {
    /// Indexes `doc`, just loaded from `path` and not yet changed. Reads the file once to
    /// check every stream span (sequentially, one stream in memory at a time).
    pub fn build(doc: &Document, path: &Path) -> Result<Self, String> {
        if doc.is_encrypted() {
            return Err("encrypted document".into());
        }
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        let file_len = meta.len();
        let stamp = (file_len, meta.modified().ok());
        let mut skeleton = Document::with_version(doc.version.clone());
        skeleton.trailer = doc.trailer.clone();
        skeleton.max_id = doc.max_id;
        let mut streams: Vec<(u64, ObjectId, &Stream)> = Vec::new();
        for (id, obj) in &doc.objects {
            match obj {
                Object::Stream(st) => {
                    let pos = match st.start_position {
                        Some(p) => p as u64,
                        None => locate(&mut file, file_len, doc, *id, st)?,
                    };
                    if pos.checked_add(st.content.len() as u64).is_none_or(|end| end > file_len) {
                        return Err(format!("stream {id:?} beyond the end of the file"));
                    }
                    streams.push((pos, *id, st));
                    skeleton.objects.insert(
                        *id,
                        Object::Stream(Stream { dict: st.dict.clone(), content: Vec::new(), allows_compression: st.allows_compression, start_position: st.start_position }),
                    );
                }
                other => {
                    skeleton.objects.insert(*id, other.clone());
                }
            }
        }
        // in file order: the check reads the file front to back
        streams.sort_by_key(|s| s.0);
        let mut spans = HashMap::with_capacity(streams.len());
        let mut buf = Vec::new();
        for (pos, id, st) in streams {
            buf.resize(st.content.len(), 0);
            file.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
            file.read_exact(&mut buf).map_err(|e| e.to_string())?;
            if buf != st.content {
                return Err(format!("stream {id:?}: the bytes in the file differ from the loaded ones"));
            }
            spans.insert(id, (pos, st.content.len()));
        }
        Ok(Self { skeleton, path: path.to_owned(), file: std::sync::Mutex::new(file), stamp, spans })
    }

    /// The original without stream contents: page tree, dictionaries, everything but bytes.
    pub fn skeleton(&self) -> &Document {
        &self.skeleton
    }

    /// Reads from the file the contents of the (emptied) streams of `doc`, a subset built from
    /// [`Self::skeleton`]. The bytes come from the file kept open since [`Self::build`]; its
    /// length and modification time must still be those indexed, before and after reading, so
    /// a file overwritten in place fails (the check then stops the job, it never compares
    /// against other bytes). A file replaced under the same name is not read at all.
    pub fn fill(&self, doc: &mut Document) -> Result<(), String> {
        let mut guard = self.file.lock().map_err(|_| "original: file lock poisoned".to_string())?;
        let file: &mut File = &mut guard;
        let unchanged = |file: &File| -> Result<(), String> {
            let meta = file.metadata().map_err(|e| format!("original: {e}"))?;
            if (meta.len(), meta.modified().ok()) != self.stamp {
                return Err(format!("original changed on disk while processing: {}", self.path.display()));
            }
            Ok(())
        };
        unchanged(file)?;
        let mut wanted: Vec<(u64, usize, ObjectId)> = doc
            .objects
            .iter()
            .filter_map(|(id, o)| match o {
                Object::Stream(st) if st.content.is_empty() => self.spans.get(id).map(|&(p, l)| (p, l, *id)),
                _ => None,
            })
            .collect();
        wanted.sort_unstable();
        for (pos, len, id) in wanted {
            let mut content = vec![0u8; len];
            file.seek(SeekFrom::Start(pos)).map_err(|e| format!("original: {e}"))?;
            file.read_exact(&mut content).map_err(|e| format!("original changed while processing ({id:?}): {e}"))?;
            if let Some(Object::Stream(st)) = doc.objects.get_mut(&id) {
                st.content = content;
            }
        }
        unchanged(file)
    }
}

/// Where the bytes of stream `id` start in the file (lopdf keeps the position only for streams
/// with an indirect `/Length`): after the `stream` keyword and its end of line, following the
/// object's offset in the cross-reference table. The first candidate whose bytes begin like the
/// loaded content is taken; [`OriginalIndex::build`] then compares the whole span.
fn locate(file: &mut File, file_len: u64, doc: &Document, id: ObjectId, st: &Stream) -> Result<u64, String> {
    let offset = match doc.reference_table.get(id.0) {
        Some(lopdf::xref::XrefEntry::Normal { offset, generation }) if *generation == id.1 => u64::from(*offset),
        _ => return Err(format!("stream {id:?} not at a plain offset of the cross-reference table")),
    };
    const WINDOW: u64 = 1 << 16;
    let take = WINDOW.min(file_len.saturating_sub(offset)) as usize;
    let mut window = vec![0u8; take];
    file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    file.read_exact(&mut window).map_err(|e| e.to_string())?;
    let prefix = &st.content[..st.content.len().min(64)];
    let mut from = 0;
    while let Some(k) = window[from..].windows(6).position(|w| w == b"stream").map(|k| k + from) {
        from = k + 6;
        if k >= 3 && &window[k - 3..k] == b"end" {
            continue;
        }
        let start = match (window.get(k + 6), window.get(k + 7)) {
            (Some(b'\r'), Some(b'\n')) => k + 8,
            (Some(b'\n'), _) | (Some(b'\r'), _) => k + 7,
            _ => continue,
        };
        let pos = offset + start as u64;
        if pos + st.content.len() as u64 > file_len {
            continue;
        }
        let have = window.get(start..(start + prefix.len()).min(window.len())).unwrap_or(&[]);
        if have == &prefix[..have.len()] {
            return Ok(pos);
        }
    }
    Err(format!("stream {id:?}: its bytes were not found after the object's offset"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn sample(path: &Path) {
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let im = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 2, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }, vec![0xAA, 0x55]));
        let c = doc.add_object(Stream::new(dictionary! {}, b"q 10 0 0 10 0 0 cm /Im0 Do Q".to_vec()));
        let page = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 20.into(), 20.into()], "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } } });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(path).unwrap();
    }

    #[test]
    fn skeleton_and_fill_give_back_the_loaded_original() {
        let path = std::env::temp_dir().join(format!("jbj-original-{}.pdf", std::process::id()));
        sample(&path);
        let doc = Document::load(&path).unwrap();
        let idx = OriginalIndex::build(&doc, &path).unwrap();
        assert!(idx.skeleton().objects.values().all(|o| o.as_stream().map_or(true, |s| s.content.is_empty())), "no bytes kept");
        let mut copy = idx.skeleton().clone();
        idx.fill(&mut copy).unwrap();
        assert_eq!(copy.objects.len(), doc.objects.len());
        for (id, o) in &doc.objects {
            assert_eq!(copy.objects.get(id), Some(o), "{id:?}");
        }
        // a file that no longer matches what was loaded is refused at build time
        let mut changed = doc.clone();
        if let Some(Object::Stream(st)) = changed.objects.values_mut().find(|o| o.as_stream().is_ok_and(|s| s.content == vec![0xAA, 0x55])) {
            st.content = vec![0xFF, 0xFF];
        }
        assert!(OriginalIndex::build(&changed, &path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_file_changed_after_indexing_is_never_read_as_the_original() {
        let path = std::env::temp_dir().join(format!("jbj-original-changed-{}.pdf", std::process::id()));
        sample(&path);
        let doc = Document::load(&path).unwrap();
        let idx = OriginalIndex::build(&doc, &path).unwrap();
        // overwritten in place, same length, another modification time
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(2).position(|w| w == [0xAA, 0x55]).unwrap();
        bytes[at] = 0xFF;
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.write_all(&bytes).unwrap();
            f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        }
        let mut copy = idx.skeleton().clone();
        let e = idx.fill(&mut copy).unwrap_err();
        assert!(e.contains("changed on disk"), "{e}");
        let _ = std::fs::remove_file(&path);
    }
}
