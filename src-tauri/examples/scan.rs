//! Prints the analysis of a PDF, to compare it with the Java tool's output.
//!
//!   cargo run --manifest-path src-tauri/Cargo.toml --example scan -- file.pdf [dpi_x] [dpi_y] [--gray]
//!
//! Default resolution: 812.8 dpi (HP Indigo). `--gray` also takes grayscale images.

use jbj_lib::pdf::scan::{load, scan, Action, ScanOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.iter().find(|a| !a.starts_with("--") && a.parse::<f64>().is_err()) else {
        eprintln!("usage: scan <file.pdf> [dpi_x] [dpi_y] [--gray]");
        std::process::exit(2);
    };
    let nums: Vec<f64> = args.iter().filter_map(|a| a.parse().ok()).collect();
    let res_x = nums.first().copied().unwrap_or(812.8);
    let res_y = nums.get(1).copied().unwrap_or(res_x);
    let opts = ScanOptions {
        res_x,
        res_y,
        enable_resize: true,
        remove_outside_trim: true,
        grayscale: args.iter().any(|a| a == "--gray"),
        lighten_solid_blacks: false,
        rewrite_black: false,
        device_gray: false,
        jbig2: args.iter().any(|a| a == "--jbig2"),
    };

    let t0 = std::time::Instant::now();
    let doc = match load(std::path::Path::new(path)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot open {path}: {e}");
            std::process::exit(1);
        }
    };
    let r = scan(&doc, &opts, |_, _| {}).expect("scan");
    println!("{path}: {} pages, {} image draws ({} 1-bit, {} grayscale), {:.2}s", r.pages, r.images_seen, r.bitmaps_seen, r.grayscale_seen, t0.elapsed().as_secs_f64());
    println!(
        "to resize {}  remove {}  lighten-only {}  devicegray-only {}  already ok {}  unsupported {}",
        r.counts.resize, r.counts.remove, r.counts.lighten_only, r.counts.device_gray_only, r.already_ok, r.unsupported
    );
    if !r.untouched_pages.is_empty() {
        println!(
            "untouched pages (unsupported 1-bit {}): {:?}",
            r.untouched_formats.join(", "),
            r.untouched_pages
        );
    }
    if r.overprint_skipped_dg > 0 {
        println!("overprint skipped DeviceGray: {}", r.overprint_skipped_dg);
    }
    if r.inline_images > 0 {
        println!("inline images (left untouched): {}", r.inline_images);
    }
    if r.special_bitmaps > 0 {
        println!("special-context bitmaps left untouched (Type 3 / SMask / Annots): {}", r.special_bitmaps);
    }
    if r.has_signature {
        println!("WARNING: PDF contains a digital signature (processed copy will be unsigned)");
    }
    println!("{:>5} {:<14} {:>11} {:>17} {:>11} {:>7} {:<16} {:<12} action", "page", "image", "pixels", "dpi", "target", "rot", "colorspace", "filter");
    for i in &r.images {
        let action = match i.action {
            Action::Remove => "remove",
            Action::Resize => "resize",
            Action::LightenOnly => "lighten",
            Action::DeviceGrayOnly => "devicegray",
        };
        println!(
            "{:>5} {:<14} {:>11} {:>17} {:>11} {:>7.2} {:<16} {:<12} {}{}  [{}]",
            i.page,
            i.object_name,
            format!("{}x{}", i.pixel_width, i.pixel_height),
            format!("{:.3}x{:.3}", i.res_x, i.res_y),
            format!("{}x{}", i.resize_w, i.resize_h),
            i.rotation,
            format!("{}{}", i.color_space, if i.is_stencil { "/mask" } else { "" }),
            i.filters.join("+"),
            action,
            i.unsupported.as_ref().map(|u| format!(" (unsupported {u})")).unwrap_or_default(),
            i.owner_key,
        );
    }
}
