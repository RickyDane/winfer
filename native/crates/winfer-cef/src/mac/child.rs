//! The helper's main: sandboxes itself, loads the framework and runs the child process's work.

use std::path::{Path, PathBuf};

/// The framework folder, handed from the app to its child processes.
pub const FRAMEWORK_SWITCH: &str = "winfer-framework";

/// Whether this macOS can run it: Chromium needs a newer one than winfer does.
pub fn supported() -> bool {
    let least = objc2_foundation::NSOperatingSystemVersion { majorVersion: 13, minorVersion: 0, patchVersion: 0 };
    objc2_foundation::NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(least)
}

pub fn framework_binary(framework: &Path) -> PathBuf {
    framework.join("Chromium Embedded Framework")
}

/// Loads the framework for the rest of the process's life.
pub fn load_framework(framework: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = std::ffi::CString::new(framework_binary(framework).as_os_str().as_bytes()) else { return false };
    // SAFETY: a valid C string for the duration of the call.
    cef::load_library(Some(unsafe { &*path.as_ptr() })) == 1
}

pub fn run_child() -> i32 {
    let prefix = format!("--{FRAMEWORK_SWITCH}=");
    let Some(framework) = std::env::args().find_map(|a| a.strip_prefix(&prefix).map(PathBuf::from)) else {
        eprintln!("winfer's browser helper is started by winfer");
        return 2;
    };
    let args = cef::args::Args::new();
    // Before the framework: the sandbox must hold from the first line of Chromium's own code.
    let sandboxed = !std::env::args().any(|a| a == "--no-sandbox");
    if sandboxed && !enter_sandbox(&framework, args.as_main_args()) {
        return 3;
    }
    if !load_framework(&framework) {
        return 4;
    }
    cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    cef::execute_process(Some(args.as_main_args()), None::<&mut cef::App>, std::ptr::null_mut())
}

fn enter_sandbox(framework: &Path, args: &cef::MainArgs) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    type Init = unsafe extern "C" fn(std::ffi::c_int, *mut *mut std::ffi::c_char) -> *mut std::ffi::c_void;
    let Ok(path) = std::ffi::CString::new(framework.join("Libraries/libcef_sandbox.dylib").as_os_str().as_bytes()) else { return false };
    // SAFETY: plain dlopen/dlsym of CEF's own library; the context lives until the process ends.
    unsafe {
        let lib = dlopen(path.as_ptr(), 1);
        if lib.is_null() {
            return false;
        }
        let init = dlsym(lib, c"cef_sandbox_initialize".as_ptr());
        if init.is_null() {
            return false;
        }
        let init: Init = std::mem::transmute(init);
        !init(args.argc, args.argv).is_null()
    }
}

unsafe extern "C" {
    fn dlopen(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> *mut std::ffi::c_void;
    fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
}
