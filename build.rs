use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/RustBrowser.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
        let out_obj = out_dir.join("app_icon.o");
        let status = std::process::Command::new("windres")
            .args(["assets/app.rc", "-O", "coff", "-o"])
            .arg(&out_obj)
            .status()
            .expect("failed to invoke windres to compile assets/app.rc");
        if !status.success() {
            panic!("windres failed with status {status}");
        }
        println!("cargo:rustc-link-arg={}", out_obj.display());
    }
}
