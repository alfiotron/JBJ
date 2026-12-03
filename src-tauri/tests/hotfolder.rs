//! Hot folders end to end, without Tauri: the engine watches real folders, processes one PDF
//! at a time in FIFO order and sorts the results into OUT / DONE / WARNING / ERROR.

use jbj_lib::hotfolder::{HotEngine, HotEvents, HotFolderSnapshot, HotOptions, PROCESSING_DIR};
use jbj_lib::settings::HotFolder;
use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-hot-e2e-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One page drawing one 1-bit image of `w` × `h` px over `pt_w` × `pt_h` points.
fn bitmap_pdf(path: &Path, w: usize, h: usize, pt_w: f64, pt_h: f64) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let row = w.div_ceil(8);
    let mut bits = vec![0xFFu8; row * h];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f64 - w as f64 / 2.0, y as f64 - h as f64 / 2.0);
            if dx * dx + dy * dy < (w as f64 / 3.0).powi(2) || (y > h * 3 / 4 && (x / 20) % 2 == 0) {
                bits[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        bits,
    ));
    let content = format!("q {pt_w} 0 0 {pt_h} 20 20 cm /Im0 Do Q");
    finish(&mut doc, pages, content.into_bytes(), dictionary! { "XObject" => dictionary! { "Im0" => im } });
    doc.save(path).unwrap();
}

/// A page whose only image is JBIG2 (unsupported 1-bit format: the page is left untouched).
fn jbig2_pdf(path: &Path) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 300, "Height" => 300, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Filter" => "JBIG2Decode" },
        vec![0u8; 16],
    ));
    finish(&mut doc, pages, b"q 36 0 0 36 10 10 cm /Jb Do Q".to_vec(), dictionary! { "XObject" => dictionary! { "Jb" => im } });
    doc.save(path).unwrap();
}

fn encrypted_pdf(path: &Path) {
    bitmap_pdf(path, 240, 240, 36.0, 36.0);
    let mut doc = Document::load(path).unwrap();
    let id = Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![id.clone(), id]));
    let version = lopdf::EncryptionVersion::V2 { document: &doc, owner_password: "owner", user_password: "", key_length: 128, permissions: lopdf::Permissions::all() };
    let state = lopdf::EncryptionState::try_from(version).unwrap();
    doc.encrypt(&state).unwrap();
    doc.save(path).unwrap();
}

fn finish(doc: &mut Document, pages: lopdf::ObjectId, content: Vec<u8>, resources: Dictionary) {
    let c = doc.add_object(Stream::new(Dictionary::new(), content));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => resources,
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
}

fn folder(id: &str, path: &Path, printer: &str, dpi: f64) -> HotFolder {
    HotFolder {
        id: id.into(),
        name: id.into(),
        enabled: true,
        path: path.display().to_string(),
        printer_name: printer.into(),
        printer_x: dpi,
        printer_y: dpi,
        ..HotFolder::default()
    }
}

/// Engine with short settling and polling; records the files seen in progress events (in
/// order, consecutive repeats merged) and every snapshot.
struct Harness {
    engine: HotEngine,
    progress_files: Arc<Mutex<Vec<String>>>,
    snapshots: Arc<Mutex<Vec<HotFolderSnapshot>>>,
}

fn harness(folders: &[HotFolder]) -> Harness {
    harness_settle(folders, Duration::from_millis(150))
}

fn harness_settle(folders: &[HotFolder], settle: Duration) -> Harness {
    harness_with(folders, settle, None)
}

fn harness_with(folders: &[HotFolder], settle: Duration, authorize: Option<jbj_lib::hotfolder::Authorizer>) -> Harness {
    let progress_files = Arc::new(Mutex::new(Vec::<String>::new()));
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let (pf, sn) = (progress_files.clone(), snapshots.clone());
    let engine = HotEngine::new(
        HotOptions {
            settle,
            poll: Duration::from_millis(40),
            log_dir: None,
            authorize: authorize.unwrap_or_else(jbj_lib::hotfolder::Authorizer::unchecked_for_tests),
        },
        HotEvents {
            on_state: Box::new(move |s| sn.lock().unwrap().push(s.clone())),
            on_progress: Box::new(move |p| {
                let mut v = pf.lock().unwrap();
                let key = format!("{}/{}", p.folder_id, p.file);
                if v.last() != Some(&key) {
                    v.push(key);
                }
            }),
        },
    );
    engine.configure(folders, "it");
    Harness { engine, progress_files, snapshots }
}

fn wait_for(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < timeout, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|it| it.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn set_mtime(path: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
}

fn image_width(pdf: &Path) -> i64 {
    let doc = Document::load(pdf).unwrap();
    doc.objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Image"))
        .map(|s| s.dict.get(b"Width").and_then(|v| v.as_i64()).unwrap())
        .next()
        .expect("an image")
}

const LONG: Duration = Duration::from_secs(120);

#[test]
fn two_folders_fifo_one_at_a_time_at_their_resolution() {
    let (ra, rb) = (root("fifo-a"), root("fifo-b"));
    let folders = [folder("A", &ra, "HP Indigo 7K/12K/15K/100K", 812.8), folder("B", &rb, "HP T390/T420, Océ Varioprint", 600.0)];
    jbj_lib::hotfolder::ensure_dirs(&ra).unwrap();
    jbj_lib::hotfolder::ensure_dirs(&rb).unwrap();
    // present at startup: taken by modification time, across both folders
    let files = [(&ra, "a1.pdf", 1_000), (&rb, "b1.pdf", 1_001), (&ra, "a2.pdf", 1_002), (&rb, "b2.pdf", 1_003)];
    for (r, name, t) in files {
        let p = r.join("IN").join(name);
        bitmap_pdf(&p, 600, 600, 36.0, 36.0); // 1200 dpi
        set_mtime(&p, t);
    }
    // not PDFs / partial copies: never touched
    std::fs::write(ra.join("IN/notes.txt"), b"x").unwrap();
    std::fs::write(ra.join("IN/copying.pdf.part"), b"x").unwrap();
    std::fs::write(ra.join("IN/.DS_Store"), b"x").unwrap();
    let h = harness(&folders);
    h.engine.start();
    wait_for("4 outcomes", LONG, || h.engine.snapshot().history.len() == 4);
    let snap = h.engine.snapshot();
    let order: Vec<String> = snap.history.iter().rev().map(|e| format!("{}/{}", e.folder_id, e.file)).collect();
    assert_eq!(order, ["A/a1.pdf", "B/b1.pdf", "A/a2.pdf", "B/b2.pdf"]);
    assert!(snap.history.iter().all(|e| e.outcome == "accepted" && e.message.is_empty() && e.log.is_none()), "{:?}", snap.history);
    // one at a time: the progress never goes back to an earlier file
    assert_eq!(*h.progress_files.lock().unwrap(), order);
    assert!(h.snapshots.lock().unwrap().iter().all(|s| s.queue.len() <= 4));
    assert_eq!(names(&ra.join("OUT")), ["a1.pdf", "a2.pdf"]);
    assert_eq!(names(&rb.join("OUT")), ["b1.pdf", "b2.pdf"]);
    assert_eq!(names(&ra.join("DONE")), ["a1.pdf", "a2.pdf"]);
    assert_eq!(names(&rb.join("DONE")), ["b1.pdf", "b2.pdf"]);
    assert_eq!(names(&ra.join("IN")), [".DS_Store", "copying.pdf.part", "notes.txt"]);
    assert!(names(&rb.join("IN")).is_empty());
    // 600 px over half an inch: 1200 dpi → 812.8 dpi (≈ 406 px) and 600 dpi (300 px)
    assert!((image_width(&ra.join("OUT/a1.pdf")) - 406).abs() <= 1);
    assert_eq!(image_width(&rb.join("OUT/b2.pdf")), 300);
    let a = snap.folders.iter().find(|f| f.id == "A").unwrap();
    assert_eq!((a.counts.in_, a.counts.out, a.counts.done, a.counts.warning, a.counts.error), (0, 2, 2, 0, 0));
    assert!(a.problem.is_none());
    assert!(snap.active.is_none() && snap.queue.is_empty());
    assert!(h.engine.shutdown(Duration::from_secs(10)));
}

#[test]
fn conforming_pdf_is_copied_byte_for_byte_and_same_names_are_numbered() {
    let r = root("same");
    let h = harness(&[folder("S", &r, "600", 600.0)]);
    h.engine.start();
    wait_for("subfolders", LONG, || r.join("IN").is_dir());
    // already at 600 dpi: nothing to change
    let conforming = r.join("conforming.pdf");
    bitmap_pdf(&conforming, 300, 300, 36.0, 36.0);
    let original = std::fs::read(&conforming).unwrap();
    for round in 1..=2 {
        std::fs::copy(&conforming, r.join("IN/Libro.pdf")).unwrap();
        wait_for("outcome", LONG, || h.engine.snapshot().history.len() == round);
    }
    assert_eq!(names(&r.join("OUT")), ["Libro (2).pdf", "Libro.pdf"]);
    assert_eq!(names(&r.join("DONE")), ["Libro (2).pdf", "Libro.pdf"]);
    for n in ["Libro.pdf", "Libro (2).pdf"] {
        assert_eq!(std::fs::read(r.join("OUT").join(n)).unwrap(), original, "OUT/{n} identical to the source");
        assert_eq!(std::fs::read(r.join("DONE").join(n)).unwrap(), original);
    }
    let snap = h.engine.snapshot();
    assert_eq!(snap.history[0].pdf.as_deref(), Some(r.join("OUT/Libro (2).pdf").display().to_string().as_str()));
    assert!(names(&r.join("IN")).is_empty(), "staging folder removed: {:?}", names(&r.join("IN")));
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn unsupported_jbig2_page_goes_to_warning_with_its_log() {
    let r = root("warn");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    jbig2_pdf(&r.join("IN/Libro.pdf"));
    let h = harness(&[folder("W", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("outcome", LONG, || h.engine.snapshot().history.len() == 1);
    let e = h.engine.snapshot().history[0].clone();
    assert_eq!(e.outcome, "warning", "{e:?}");
    assert_eq!(e.notes.untouched_pages, [1]);
    assert!(e.message.contains("untouched"), "{}", e.message);
    assert!(names(&r.join("OUT")).is_empty(), "nothing in OUT");
    assert_eq!(names(&r.join("WARNING")), ["Libro.log", "Libro.pdf"]);
    assert_eq!(names(&r.join("DONE")), ["Libro.pdf"]);
    let log = std::fs::read_to_string(r.join("WARNING/Libro.log")).unwrap();
    assert!(log.contains("Pagina 1:") && log.contains("JBIG2") && log.contains("JOB start"), "{log}");
    assert_eq!(e.log.as_deref(), Some(r.join("WARNING/Libro.log").display().to_string().as_str()));
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn encrypted_and_corrupt_pdfs_go_to_error_numbered_in_pairs() {
    let r = root("error");
    let h = harness(&[folder("E", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("subfolders", LONG, || r.join("IN").is_dir());
    let enc = r.join("enc.pdf");
    encrypted_pdf(&enc);
    std::fs::copy(&enc, r.join("IN/Libro.pdf")).unwrap();
    wait_for("1st", LONG, || h.engine.snapshot().history.len() == 1);
    std::fs::write(r.join("IN/Libro.pdf"), b"this is not a PDF at all").unwrap();
    wait_for("2nd", LONG, || h.engine.snapshot().history.len() == 2);
    let snap = h.engine.snapshot();
    assert!(snap.history.iter().all(|e| e.outcome == "error"), "{:?}", snap.history);
    assert!(snap.history[1].message.starts_with("encrypted"), "{}", snap.history[1].message);
    assert!(snap.history[0].message.starts_with("open"), "{}", snap.history[0].message);
    assert!(names(&r.join("OUT")).is_empty() && names(&r.join("DONE")).is_empty());
    assert_eq!(names(&r.join("ERROR")), ["Libro (2).log", "Libro (2).pdf", "Libro.log", "Libro.pdf"]);
    assert_eq!(std::fs::read(r.join("ERROR/Libro.pdf")).unwrap(), std::fs::read(&enc).unwrap(), "the source, unchanged");
    let log = std::fs::read_to_string(r.join("ERROR/Libro.log")).unwrap();
    assert!(log.contains("cifrato") && log.contains("encrypted"), "{log}");
    assert_eq!(snap.history[0].pdf.as_deref(), Some(r.join("ERROR/Libro (2).pdf").display().to_string().as_str()));
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn crash_leftovers_go_back_to_in_and_are_processed() {
    let r = root("crash");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    let staging = r.join("IN").join(PROCESSING_DIR);
    std::fs::create_dir_all(&staging).unwrap();
    bitmap_pdf(&staging.join("in_7_Rec.pdf"), 600, 600, 36.0, 36.0);
    std::fs::write(staging.join("out_7_Rec.pdf"), b"half written").unwrap();
    std::fs::write(staging.join("out_7_Rec.pdf.jbjtmp"), b"half written").unwrap();
    let h = harness(&[folder("C", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("outcome", LONG, || h.engine.snapshot().history.len() == 1);
    assert_eq!(h.engine.snapshot().history[0].outcome, "accepted");
    assert_eq!(names(&r.join("OUT")), ["Rec.pdf"]);
    assert_eq!(names(&r.join("DONE")), ["Rec.pdf"]);
    assert!(names(&r.join("IN")).is_empty());
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn manual_job_and_hot_folder_share_one_slot() {
    let r = root("slot");
    let h = harness(&[folder("M", &r, "Indigo", 812.8)]);
    h.engine.begin_manual().unwrap();
    h.engine.start();
    wait_for("subfolders", LONG, || r.join("IN").is_dir());
    bitmap_pdf(&r.join("IN/Wait.pdf"), 600, 600, 36.0, 36.0);
    wait_for("queued", LONG, || h.engine.snapshot().queue.len() == 1);
    std::thread::sleep(Duration::from_millis(600));
    let snap = h.engine.snapshot();
    assert!(snap.manual_running && snap.active.is_none() && snap.history.is_empty(), "waits for the manual job");
    assert_eq!(names(&r.join("IN")), ["Wait.pdf"]);
    h.engine.end_manual();
    wait_for("outcome", LONG, || h.engine.snapshot().history.len() == 1);
    assert_eq!(names(&r.join("OUT")), ["Wait.pdf"]);
    // paused: the queue waits
    h.engine.set_paused(true);
    bitmap_pdf(&r.join("IN/Later.pdf"), 600, 600, 36.0, 36.0);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(names(&r.join("IN")), ["Later.pdf"]);
    assert!(h.engine.snapshot().paused);
    h.engine.set_paused(false);
    wait_for("resumed", LONG, || h.engine.snapshot().history.len() == 2);
    assert_eq!(h.engine.clear_history().history.len(), 0);
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn manual_job_never_jumps_the_hot_folder_queue() {
    let r = root("turn");
    // long settling: the PDF stays queued (not yet taken) for the whole check
    let h = harness_settle(&[folder("T", &r, "Indigo", 812.8)], Duration::from_secs(30));
    h.engine.start();
    wait_for("subfolders", LONG, || r.join("IN").is_dir());
    assert!(!h.engine.snapshot().manual_blocked, "empty queue: manual may start");
    bitmap_pdf(&r.join("IN/First.pdf"), 600, 600, 36.0, 36.0);
    wait_for("queued", LONG, || h.engine.snapshot().queue.len() == 1);
    let snap = h.engine.snapshot();
    assert!(snap.active.is_none() && snap.manual_blocked);
    assert_eq!(h.engine.begin_manual(), Err("hotBusy"), "a PDF waits in the queue: manual waits its turn");
    // paused queue: the turn goes back to manual work
    assert!(!h.engine.set_paused(true).manual_blocked);
    h.engine.begin_manual().unwrap();
    assert!(h.engine.snapshot().manual_running);
    h.engine.end_manual();
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn manual_job_refused_while_a_hot_pdf_is_in_progress() {
    let r = root("turn-active");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    bitmap_pdf(&r.join("IN/Big.pdf"), 9600, 9600, 576.0, 576.0);
    let h = harness(&[folder("A", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("active", LONG, || h.engine.snapshot().active.is_some());
    // pausing does not free the turn: the PDF in progress still runs
    assert!(h.engine.set_paused(true).manual_blocked);
    assert_eq!(h.engine.begin_manual(), Err("hotBusy"));
    h.engine.stop_job();
    wait_for("stopped", LONG, || h.engine.snapshot().active.is_none());
    assert!(!h.engine.snapshot().manual_blocked, "stopped and paused: manual may start");
    h.engine.begin_manual().unwrap();
    h.engine.end_manual();
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn stop_puts_the_source_back_in_in_and_pauses() {
    let r = root("stop");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    // large enough to be stopped while it is processed
    bitmap_pdf(&r.join("IN/Big.pdf"), 9600, 9600, 576.0, 576.0);
    let h = harness(&[folder("X", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("active", LONG, || h.engine.snapshot().active.is_some() || !h.engine.snapshot().history.is_empty());
    let snap = h.engine.stop_job();
    assert!(snap.paused);
    wait_for("stopped", LONG, || h.engine.snapshot().active.is_none());
    assert!(h.engine.snapshot().history.is_empty(), "stopped before the end: no outcome");
    assert_eq!(names(&r.join("IN")), ["Big.pdf"], "back in IN under its own name, staging removed");
    assert!(names(&r.join("OUT")).is_empty() && names(&r.join("DONE")).is_empty());
    h.engine.shutdown(Duration::from_secs(10));
}

#[test]
fn quit_during_a_job_puts_the_source_back_in_in() {
    let r = root("quit");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    bitmap_pdf(&r.join("IN/Big.pdf"), 9600, 9600, 576.0, 576.0);
    let h = harness(&[folder("Q", &r, "Indigo", 812.8)]);
    h.engine.start();
    wait_for("active", LONG, || h.engine.snapshot().active.is_some());
    assert!(h.engine.shutdown(Duration::from_secs(30)), "the job stops in time");
    assert!(h.engine.snapshot().history.is_empty());
    assert_eq!(names(&r.join("IN")), ["Big.pdf"], "back in IN, staging and temporary files removed");
    assert!(names(&r.join("OUT")).is_empty() && names(&r.join("DONE")).is_empty());
}

#[test]
fn without_a_valid_licence_pdfs_wait_in_in_with_a_notice_and_resume_after_install() {
    use ed25519_dalek::SigningKey;
    use jbj_lib::hotfolder::{Authorizer, LICENCE_NOTICE};
    use jbj_lib::licence::LicenceStore;
    use jbj_licence::{Company, End, Kind, PublicKey};
    let r = root("licence");
    jbj_lib::hotfolder::ensure_dirs(&r).unwrap();
    let sk = SigningKey::from_bytes(&[5u8; 32]);
    let keys: &'static [PublicKey] = Box::leak(vec![PublicKey { kid: "t1", key: sk.verifying_key().to_bytes() }].into_boxed_slice());
    let lic_dir = r.join("licence-config");
    let store = Arc::new(LicenceStore::with(lic_dir.join("licences"), vec![], lic_dir.join("state.json"), keys));
    let gate_store = store.clone();
    let gate = Authorizer(Arc::new(move || gate_store.authorize()));
    let h = harness_with(&[folder("L", &r, "Indigo", 812.8)], Duration::from_millis(150), Some(gate));
    bitmap_pdf(&r.join("IN/Wait.pdf"), 600, 600, 36.0, 36.0);
    h.engine.start();
    wait_for("blocked", LONG, || h.engine.snapshot().licence_blocked.as_deref() == Some("licenceMissing"));
    wait_for("notice", LONG, || r.join("IN").join(LICENCE_NOTICE).is_file());
    std::thread::sleep(Duration::from_millis(500));
    assert!(h.engine.snapshot().history.is_empty() && h.engine.snapshot().active.is_none());
    assert_eq!(names(&r.join("IN")), [LICENCE_NOTICE, "Wait.pdf"], "the PDF waits, nothing goes to ERROR");
    assert!(names(&r.join("ERROR")).is_empty());
    // a licence valid today, issued now
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
    let today = |d: i64| {
        let days = (now / 86_400) + d;
        // civil date from days since the epoch
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!("{y:04}-{m:02}-{day:02}")
    };
    let lic = jbj_licence::new_licence("JBJ-T-9", Kind::Trial, Company { name: "Prova".into(), vat: "IT1".into() }, vec![], &today(-2), End::Until(today(30)), now).unwrap();
    store.install(&jbj_licence::sign(&lic, "t1", &sk).unwrap()).unwrap();
    h.engine.wake();
    wait_for("processed", LONG, || h.engine.snapshot().history.len() == 1);
    assert!(h.engine.snapshot().licence_blocked.is_none());
    assert!(!r.join("IN").join(LICENCE_NOTICE).exists(), "notice removed");
    assert_eq!(names(&r.join("OUT")), ["Wait.pdf"]);
    h.engine.shutdown(Duration::from_secs(10));
}
