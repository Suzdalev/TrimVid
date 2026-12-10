use embed_manifest::{embed_manifest, manifest::DpiAwareness, new_manifest};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("TrimVid").dpi_awareness(DpiAwareness::PerMonitorV2))
            .expect("embed the Windows application manifest");
    }
}
