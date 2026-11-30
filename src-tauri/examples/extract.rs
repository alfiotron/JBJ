//! Keeps only the given pages of a PDF (debug tool).
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example extract -- in.pdf out.pdf 223 [224 …]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let keep: Vec<u32> = args[2..].iter().map(|a| a.parse().unwrap()).collect();
    let mut doc = lopdf::Document::load(&args[0]).unwrap();
    let total = doc.get_pages().len() as u32;
    let drop: Vec<u32> = (1..=total).filter(|p| !keep.contains(p)).collect();
    doc.delete_pages(&drop);
    doc.prune_objects();
    doc.save(&args[1]).unwrap();
}
