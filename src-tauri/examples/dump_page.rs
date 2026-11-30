//! Prints a page's content stream and its ExtGStates (debug tool).
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example dump_page -- file.pdf PAGE
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let doc = lopdf::Document::load(&args[0]).unwrap();
    let page: u32 = args[1].parse().unwrap();
    let id = *doc.get_pages().get(&page).unwrap();
    let content = doc.get_page_content(id);
    println!("{}", String::from_utf8_lossy(&content));
    let (res, _) = doc.get_page_resources(id).unwrap();
    if let Some(r) = res {
        if let Ok(gs) = r.get(b"ExtGState").and_then(|o| doc.dereference(o).map(|x| x.1)) {
            for (k, v) in gs.as_dict().unwrap().iter() {
                println!("GS {} = {:?}", String::from_utf8_lossy(k), doc.dereference(v).map(|x| x.1.clone()));
            }
        }
    }
}
