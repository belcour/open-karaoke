use std::process::Command;

fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    // ONNX Runtime publishes no prebuilt binaries for Intel Macs, so AI
    // separation is compiled everywhere else (see Cargo.toml).
    println!("cargo::rustc-check-cfg=cfg(has_ort)");
    let has_ort = !(os == "macos" && arch == "x86_64");
    if has_ort {
        println!("cargo:rustc-cfg=has_ort");
    }

    // Windows: the runtime loads DirectML.dll (GPU separation) at startup.
    // Without our copy next to the exe, Windows' own older one in System32
    // is used, which ONNX Runtime's DirectML backend may not support. ort
    // puts the matching DLL next to the build output (its build script runs
    // before this one: it declares `links`); keep a copy where the installer
    // config (tauri.windows.conf.json) bundles it from.
    if os == "windows" && has_ort {
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        // OUT_DIR is <target>/<profile>/build/<package>[/<hash>]/out
        // depending on the Cargo version: look up a few levels.
        let dll = out.ancestors().skip(1).take(6).map(|d| d.join("DirectML.dll")).find(|p| p.is_file());
        let dll = dll.unwrap_or_else(|| panic!("DirectML.dll not found next to the build output (ort's copy-dylibs should put it there)"));
        let dest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("gen/redist/DirectML.dll");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let same = std::fs::metadata(&dest).ok().map(|m| m.len()) == std::fs::metadata(&dll).ok().map(|m| m.len());
        if !same {
            std::fs::copy(&dll, &dest).expect("copy DirectML.dll");
        }
        println!("cargo:rerun-if-changed={}", dll.display());
    }

    // On macOS the runtime includes the CoreML execution provider: it needs
    // Apple's frameworks, plus clang's runtime for `@available` checks
    // (`___isPlatformVersionAtLeast`), which rustc does not link on its own.
    if os == "macos" && has_ort {
        println!("cargo:rustc-link-lib=framework=CoreML");
        println!("cargo:rustc-link-lib=framework=Foundation");
        let runtime_dir = Command::new("clang")
            .arg("--print-runtime-dir")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        if let Some(dir) = runtime_dir {
            println!("cargo:rustc-link-search=native={dir}");
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
    }
    tauri_build::build()
}
