//! Adds the app icon and version resource with windres (GNU toolchain). The GNU preprocessor breaks on paths with
//! spaces, so the inputs are staged in a space-free temp folder first.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/sub.ico");
    println!("cargo:rerun-if-changed=assets/music.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RVP_BUILD");
    println!("cargo:rerun-if-env-changed=RVP_ENGINE_DLL_SHA256");
    println!("cargo:rerun-if-env-changed=RVP_ENGINE_PKG_SHA256");
    println!("cargo:rerun-if-env-changed=RVP_ENGINE_PKG_SIZE");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu") {
        return;
    }
    let stage = PathBuf::from(std::env::var("TEMP").unwrap_or_else(|_| ".".into())).join("rvp-res");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::copy("assets/app.ico", stage.join("app.ico")).unwrap();
    std::fs::copy("assets/sub.ico", stage.join("sub.ico")).unwrap();
    std::fs::copy("assets/music.ico", stage.join("music.ico")).unwrap();
    let v = std::env::var("CARGO_PKG_VERSION").unwrap();
    let n: Vec<&str> = v.split('.').collect();
    let rc = format!(
        "1 ICON \"app.ico\"\n2 ICON \"sub.ico\"\n3 ICON \"music.ico\"\n1 VERSIONINFO\nFILEVERSION {0},{1},{2},0\nPRODUCTVERSION {0},{1},{2},0\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"CompanyName\", \"Sajjad Majdi\"\n   VALUE \"FileDescription\", \"RPlayer\"\n   VALUE \"FileVersion\", \"{3}\"\n   VALUE \"ProductName\", \"RPlayer\"\n   VALUE \"ProductVersion\", \"{3}\"\n   VALUE \"LegalCopyright\", \"Copyright (c) 2026 Sajjad Majdi\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
        n[0], n[1], n[2], v
    );
    std::fs::write(stage.join("app.rc"), rc).unwrap();
    let ok = Command::new("windres")
        .current_dir(&stage)
        .args(["-O", "coff", "-i", "app.rc", "-o", "app_res.o"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        println!("cargo:warning=windres failed: exe built without icon/version resource");
        return;
    }
    println!("cargo:rustc-link-arg-bin=RustVideoPlayer={}", stage.join("app_res.o").display());
}
