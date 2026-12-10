//! Package a prebound guest system image in place:
//! `prebind_image <image-dir>` writes `prebound/<label>`
//! patched dylibs and `prebind-manifest.txt` into the image
//! directory. Run after the guest dylibs are assembled and
//! before the image is packed (EROFS) or shipped.

fn main() {
    let root = std::env::args()
        .nth(1)
        .expect("usage: prebind_image <image-dir>");
    let report = android_bridge::hle_dispatch::build_prebind_image(std::path::Path::new(&root))
        .expect("prebind packaging");
    println!(
        "prebind: images={} prebound_slots={} remaining_binds={} rebase_slots={}",
        report.images, report.prebound_slots, report.remaining_binds, report.rebase_slots
    );
}
