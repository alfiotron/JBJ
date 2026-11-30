//! Prints the Form XObjects a page draws (content and resources) and its ExtGStates (debug tool).
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example dump_forms -- file.pdf PAGE
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let doc = lopdf::Document::load(&args[0]).unwrap();
    let id = *doc.get_pages().get(&args[1].parse::<u32>().unwrap()).unwrap();
    let (res, _) = doc.get_page_resources(id).unwrap();
    let Some(res) = res else { return };
    for key in [&b"ExtGState"[..], b"XObject"] {
        let Ok(d) = res.get(key).and_then(|o| doc.dereference(o).map(|x| x.1)).and_then(|o| o.as_dict()) else { continue };
        for (k, v) in d.iter() {
            let o = doc.dereference(v).map(|x| x.1.clone()).unwrap();
            match o {
                lopdf::Object::Stream(st) => {
                    let body = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
                    println!("{} = stream {:?}\n  content: {}", String::from_utf8_lossy(k), st.dict, String::from_utf8_lossy(&body[..body.len().min(400)]));
                }
                other => println!("{} = {:?}", String::from_utf8_lossy(k), other),
            }
        }
    }
}
