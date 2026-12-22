//! Windows: embeds the app icon (resource 1, which GPUI also uses for its windows) and the
//! version info, so the .exe shows winfer's icon in Explorer, the taskbar and Alt+Tab.
//!
//! macOS: compiles `src/dictation/macos.swift` (the composer's dictation),
//! `src/wake/listener.swift` (the wake phrase listener), the microphone capture they share
//! (`src/dictation/audio_input.swift`) and the speech language and recognition both use
//! (`src/dictation/speech_lang.swift`), and the desktop companion's windows, menu bar item and
//! global shortcuts (`src/desktop/companion.swift`), and what proactive messages and continuous
//! listening ask the system (`src/proactive/quiet.swift`: busy detectors), into a static library
//! and links it with the Swift runtime. The privacy usage texts it needs are in the bundle's
//! Info.plist (`scripts/bundle-macos.sh`, or `scripts/dev-app-macos.sh` for debug builds).

use std::path::PathBuf;
use std::process::Command;

fn main() {
    embed_icon_sets();
    println!("cargo:rerun-if-changed=../../../src-tauri/icons/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../../src-tauri/icons/icon.ico")
            .set("ProductName", "winfer")
            .set("FileDescription", "winfer")
            .set("OriginalFilename", "winfer.exe");
        resource.compile().expect("couldn't embed the Windows icon");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_swift_dictation();
    }
}

/// The alternative icon sets (`assets/sets/<set>/<name>.svg`, written by `scripts/icon-sets.py`)
/// as a table of asset paths and bytes, for `src/icons.rs`.
fn embed_icon_sets() {
    println!("cargo:rerun-if-changed=assets/sets");
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("assets/sets");
    let mut files = Vec::new();
    for set in std::fs::read_dir(&root).expect("assets/sets").flatten() {
        for file in std::fs::read_dir(set.path()).expect("an icon set folder").flatten() {
            let path = format!("sets/{}/{}", set.file_name().to_string_lossy(), file.file_name().to_string_lossy());
            files.push((path, file.path()));
        }
    }
    files.sort();
    let rows: String = files.iter().map(|(path, file)| format!("    ({path:?}, include_bytes!({:?})),\n", file.display().to_string())).collect();
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("icon_sets.rs");
    std::fs::write(out, format!("static FILES: &[(&str, &[u8])] = &[\n{rows}];\n")).expect("write icon_sets.rs");
}

fn xcrun(args: &[&str]) -> String {
    let out = Command::new("xcrun").args(args).output().unwrap_or_else(|e| panic!("xcrun {args:?}: {e}"));
    assert!(out.status.success(), "xcrun {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("xcrun output").trim().to_string()
}

fn build_swift_dictation() {
    let srcs = ["src/dictation/audio_input.swift", "src/dictation/macos.swift", "src/dictation/speech_lang.swift", "src/wake/listener.swift", "src/desktop/companion.swift", "src/proactive/quiet.swift"];
    for src in srcs {
        println!("cargo:rerun-if-changed={src}");
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS architecture {other:?}"),
    };
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    let swiftc = xcrun(&["--sdk", "macosx", "--find", "swiftc"]);
    let lib = out_dir.join("libwinfer_dictation.a");
    let status = Command::new(&swiftc)
        .args(["-emit-library", "-static", "-parse-as-library", "-O", "-swift-version", "5", "-module-name", "WinferDictation"])
        .args(["-target", &format!("{arch}-apple-macos11.0"), "-sdk", &sdk, "-module-cache-path"])
        .arg(out_dir.join("swift-module-cache"))
        .arg("-o")
        .arg(&lib)
        // Development aids in the Swift code (`#if WINFER_DEBUG`) only in debug builds.
        .args(if std::env::var("PROFILE").as_deref() == Ok("debug") { &["-D", "WINFER_DEBUG"][..] } else { &[][..] })
        .args(srcs)
        .status()
        .expect("couldn't run swiftc");
    assert!(status.success(), "swiftc failed to build {srcs:?}");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=winfer_dictation");
    for framework in ["Foundation", "AVFoundation", "Speech", "AppKit", "CoreAudio", "AudioToolbox", "Carbon", "CoreMediaIO"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    // The Swift runtime: the OS's (macOS 11+ ships it) plus the toolchain's compatibility shims.
    let toolchain = PathBuf::from(&swiftc).parent().and_then(|bin| bin.parent()).map(|usr| usr.join("lib/swift/macosx")).expect("toolchain path");
    println!("cargo:rustc-link-search=native={}", toolchain.display());
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
