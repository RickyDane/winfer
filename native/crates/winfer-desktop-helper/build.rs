//! macOS: compiles the helper's Swift (`src/calendar.swift`: the calendar through EventKit; `src/computer.swift`: pictures, the
//! accessibility tree, input and text recognition) into
//! a static library and links it with the Swift runtime, as winfer-app's build.rs does. The
//! usage texts it needs are in the helper bundle's Info.plist (`scripts/bundle-macos.sh`).

use std::path::PathBuf;
use std::process::Command;

fn xcrun(args: &[&str]) -> String {
    let out = Command::new("xcrun").args(args).output().unwrap_or_else(|e| panic!("xcrun {args:?}: {e}"));
    assert!(out.status.success(), "xcrun {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("xcrun output").trim().to_string()
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let srcs = ["src/calendar.swift", "src/computer.swift"];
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
    let lib = out_dir.join("libwinfer_helper_swift.a");
    let status = Command::new(&swiftc)
        .args(["-emit-library", "-static", "-parse-as-library", "-O", "-swift-version", "5", "-module-name", "WinferDesktopHelper"])
        .args(["-target", &format!("{arch}-apple-macos11.0"), "-sdk", &sdk, "-module-cache-path"])
        .arg(out_dir.join("swift-module-cache"))
        .arg("-o")
        .arg(&lib)
        .args(srcs)
        .status()
        .expect("couldn't run swiftc");
    assert!(status.success(), "swiftc failed to build {srcs:?}");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=winfer_helper_swift");
    for framework in ["Foundation", "EventKit", "AppKit", "ApplicationServices", "Carbon", "CoreGraphics", "ImageIO", "Vision"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    // macOS 12.3+; the helper runs from 11.0 (pictures then come from the window server).
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    let toolchain = PathBuf::from(&swiftc).parent().and_then(|bin| bin.parent()).map(|usr| usr.join("lib/swift/macosx")).expect("toolchain path");
    println!("cargo:rustc-link-search=native={}", toolchain.display());
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
