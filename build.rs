//! Compiles assets/stencil-music.ico into the executable as icon resource 1.
//! Explorer and the taskbar read that resource. The window class loads the same id.

use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets = manifest.join("assets");
    let ico = assets.join("stencil-music.ico");
    let script = assets.join("stencil-music.rc");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out_dir.join("stencil-music.res");

    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed={}", script.display());
    println!("cargo:rerun-if-changed=build.rs");

    let rc = find_rc();
    let status = std::process::Command::new(&rc)
        .current_dir(&assets)
        .arg("/nologo")
        .arg(format!("/fo{}", res.display()))
        .arg("stencil-music.rc")
        .status()
        .unwrap_or_else(|err| panic!("could not run {}: {err}", rc.display()));
    if !status.success() {
        panic!("rc.exe failed to compile {}", script.display());
    }

    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn find_rc() -> PathBuf {
    let mut found = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Ok(root) = std::env::var(key) else {
            continue;
        };
        let bin = Path::new(&root).join("Windows Kits").join("10").join("bin");
        let Ok(entries) = std::fs::read_dir(&bin) else {
            continue;
        };
        for entry in entries.flatten() {
            let rc = entry.path().join("x64").join("rc.exe");
            if rc.is_file() {
                found.push(rc);
            }
        }
    }
    found.sort();
    found.pop().unwrap_or_else(|| {
        panic!("rc.exe was not found. The Windows SDK is required to embed the icon.");
    })
}
