//! Check the saved file through the same job entry point as the desktop app.

use flate2::{write::ZlibEncoder, Compression};
use jbj_lib::job::{run, JobError, JobInput, Summary};
use jbj_lib::log::Log;
use jbj_lib::pdf::extract;
use jbj_lib::settings::{Printer, Settings};
use lopdf::{content::Content, dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn image(width: u32, height: u32) -> Dictionary {
    dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceGray",
        "BitsPerComponent" => 1, "Width" => i64::from(width), "Height" => i64::from(height),
    }
}

fn flate(mut dict: Dictionary, bytes: &[u8]) -> Stream {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    dict.set("Filter", "FlateDecode");
    Stream::new(dict, encoder.finish().unwrap())
}

// Every input sample expands to a 2 × 2 square of the same colour at exactly twice the DPI.
fn tiles(scale: usize) -> Vec<u8> {
    (0..600 * scale)
        .flat_map(|row| {
            (0..75 * scale).map(move |col| {
                if (row / (8 * scale) + col / scale) % 2 == 0 {
                    0x00
                } else {
                    0xff
                }
            })
        })
        .collect()
}

fn add_page(
    doc: &mut Document,
    pages: ObjectId,
    content: Stream,
    xobjects: Dictionary,
) -> ObjectId {
    let content = doc.add_object(content);
    doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
        "Resources" => dictionary! { "XObject" => xobjects },
    })
}

fn save(doc: &mut Document, pages: ObjectId, page_ids: &[ObjectId], path: &Path) {
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Count" => page_ids.len() as i64,
            "Kids" => page_ids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    doc.save(path).unwrap();
}

fn process(input: &Path, output: &Path) -> Result<Summary, JobError> {
    let settings = Settings {
        printers: vec![Printer {
            name: "Test".into(),
            x: 1200.0,
            y: 1200.0,
        }],
        selected_printer: 0,
        algorithm: "copydot".into(),
        enable_resize: true,
        enable_remove_strips: true,
        ..Settings::default()
    };
    run(
        JobInput {
            input: input.into(),
            output: output.into(),
            settings: &settings,
            copy_if_unchanged: false,
        },
        &AtomicBool::new(false),
        &Log::none(),
        &|_| {},
    )
}

fn paths(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("jbj-size-{}-{name}", std::process::id()));
    // a leftover from an earlier run with the same PID must not make the test panic
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    (dir.join("input.pdf"), dir.join("Processed_input.pdf"))
}

fn page_stream(doc: &Document, page: ObjectId) -> &Stream {
    let ids = doc.get_page_contents(page);
    assert_eq!(ids.len(), 1);
    doc.get_object(ids[0]).unwrap().as_stream().unwrap()
}

fn drawn_images(doc: &Document, page: ObjectId) -> Vec<&Stream> {
    let (resources, ids) = doc.get_page_resources(page).unwrap();
    let resources = resources.unwrap_or_else(|| doc.get_dictionary(ids[0]).unwrap());
    let (_, xobjects) = doc.dereference(resources.get(b"XObject").unwrap()).unwrap();
    let xobjects = xobjects.as_dict().unwrap();
    Content::decode(&doc.get_page_content(page))
        .unwrap()
        .operations
        .iter()
        .filter(|op| op.operator == "Do")
        .map(|op| {
            let name = op.operands[0].as_name().unwrap();
            doc.dereference(xobjects.get(name).unwrap())
                .unwrap()
                .1
                .as_stream()
                .unwrap()
        })
        .collect()
}

#[test]
fn processed_pdf_shrinks_when_only_the_bitmap_is_replaced() {
    let (input, output) = paths("resize");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let line_art = doc.add_object(Stream::new(image(600, 600), tiles(1)));
    let page = add_page(
        &mut doc,
        pages,
        Stream::new(
            Dictionary::new(),
            b"q 72 0 0 72 40 40 cm /Art Do Q".to_vec(),
        ),
        dictionary! { "Art" => line_art },
    );
    save(&mut doc, pages, &[page], &input);

    let summary = process(&input, &output).unwrap();
    assert_eq!((summary.resampled, summary.removed), (1, 0));
    let input_size = fs::metadata(&input).unwrap().len();
    let output_size = fs::metadata(&output).unwrap().len();
    assert!(
        output_size < input_size,
        "compressible bitmap replacement: output {output_size} bytes, input {input_size} bytes"
    );
}

#[test]
fn processed_pdf_shrinks_after_replacing_line_art_and_removing_bleed() {
    let (input, output) = paths("shrink");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let line_art = doc.add_object(flate(image(600, 600), &tiles(1)));
    // Deterministic, hard-to-compress bitmap. Removing this draw should free its payload.
    let mut state = 42_u32;
    let bleed: Vec<u8> = (0..128 * 1024 / 8)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    let strip = doc.add_object(flate(image(128, 1024), &bleed));
    let mut content = b"q 72 0 0 72 40 40 cm /Art Do Q\nq 8 0 0 120 0 40 cm /Bleed Do Q\n".to_vec();
    for _ in 0..2048 {
        content.extend_from_slice(b"130 130 2 2 re f\n");
    }
    let original_content = flate(Dictionary::new(), &content);
    let page = add_page(
        &mut doc,
        pages,
        original_content.clone(),
        dictionary! { "Art" => line_art, "Bleed" => strip },
    );
    save(&mut doc, pages, &[page], &input);
    let original = fs::read(&input).unwrap();

    let summary = process(&input, &output).unwrap();
    assert_eq!((summary.resampled, summary.removed), (1, 1));
    assert_eq!(fs::read(&input).unwrap(), original);
    assert!(summary.debug_dir.is_none());

    let result = Document::load(&output).unwrap();
    let page = result.get_pages()[&1];
    let images = drawn_images(&result, page);
    assert_eq!(images.len(), 1, "only the resampled bitmap should be drawn");
    let bitmap_stream = images[0];
    assert!(bitmap_stream.dict.has(b"Filter"));
    let bitmap = extract::bitmap(&result, bitmap_stream, None, false).unwrap();
    assert_eq!((bitmap.width, bitmap.height), (1200, 1200));
    assert!(
        bitmap.data == tiles(2),
        "integer-scale Copydot pixels changed"
    );
    assert!(bitmap_stream.content.len() < bitmap.data.len());

    let rewritten: Vec<_> = result
        .get_page_contents(page)
        .into_iter()
        .map(|id| result.get_object(id).unwrap().as_stream().unwrap())
        .collect();
    assert!(rewritten.iter().any(|stream| stream.dict.has(b"Filter")));
    let decoded = result.get_page_content(page);
    let encoded_size: usize = rewritten.iter().map(|stream| stream.content.len()).sum();
    assert!(encoded_size < decoded.len());
    let operations = Content::decode(&decoded).unwrap().operations;
    assert_eq!(
        operations.iter().filter(|op| op.operator == "re").count(),
        2048
    );
    assert_eq!(
        operations.iter().filter(|op| op.operator == "f").count(),
        2048
    );

    let output_size = fs::metadata(&output).unwrap().len();
    assert_eq!(summary.output_size, output_size);
    assert!(
        output_size < original.len() as u64,
        "removing the bleed must save space: output {output_size} bytes, input {} bytes",
        original.len()
    );
    let streams = result
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok());
    let mut image_count = 0;
    for stream in streams {
        if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image") {
            image_count += 1;
        }
        assert!(
            stream.content != original_content.content,
            "the superseded page stream is still serialized"
        );
    }
    assert_eq!(
        image_count, 1,
        "replaced and removed bitmap objects must be absent"
    );
}

#[test]
fn keeps_shared_bitmap_and_its_untouched_page_stream() {
    let (input, output) = paths("shared");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let original_image = flate(image(600, 600), &tiles(1));
    let image_id = doc.add_object(original_image.clone());
    let resized = add_page(
        &mut doc,
        pages,
        flate(Dictionary::new(), b"q 72 0 0 72 40 40 cm /Art Do Q"),
        dictionary! { "Art" => image_id },
    );
    // The same source object is already at 1200 dpi on the second page.
    let untouched =
        b"% keep this comment and the original spacing\nq  36 0 0 36 40 40 cm /Art Do Q\n";
    let kept = add_page(
        &mut doc,
        pages,
        Stream::new(Dictionary::new(), untouched.to_vec()),
        dictionary! { "Art" => image_id },
    );
    save(&mut doc, pages, &[resized, kept], &input);

    let summary = process(&input, &output).unwrap();
    assert_eq!((summary.resampled, summary.removed), (1, 0));
    let result = Document::load(&output).unwrap();
    let pages = result.get_pages();
    let stream = page_stream(&result, pages[&2]);
    assert!(!stream.dict.has(b"Filter"));
    assert_eq!(stream.content, untouched);
    let images = drawn_images(&result, pages[&2]);
    assert_eq!(images.len(), 1);
    assert_eq!(
        images[0].dict.get(b"Filter").unwrap(),
        original_image.dict.get(b"Filter").unwrap()
    );
    assert_eq!(images[0].content, original_image.content);
}

#[test]
fn invalid_bitmap_stream_leaves_no_output_pdf() {
    let (input, output) = paths("invalid");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let valid = doc.add_object(flate(image(600, 600), &tiles(1)));
    let mut invalid = image(600, 600);
    invalid.set("Filter", "CCITTFaxDecode");
    // An inconsistent fax width is a fatal decode error, even for tolerant readers.
    invalid.set(
        "DecodeParms",
        dictionary! { "K" => -1, "Columns" => 599, "Rows" => 600 },
    );
    let invalid = doc.add_object(Stream::new(invalid, vec![0; 16]));
    let page = add_page(
        &mut doc,
        pages,
        flate(
            Dictionary::new(),
            b"q 72 0 0 72 40 40 cm /Good Do Q q 72 0 0 72 140 40 cm /Bad Do Q",
        ),
        dictionary! { "Good" => valid, "Bad" => invalid },
    );
    save(&mut doc, pages, &[page], &input);

    let result = process(&input, &output);
    assert!(
        matches!(result, Err(JobError::Failed("image", _))),
        "{result:?}"
    );
    assert!(!output.exists());
}
