//! macOS: who is on the other end of the socket (user, pid, and whether its code signature
//! satisfies the winfer app's designated requirement), and the permission queries
//! (`AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess`, EventKit's authorization status).
//! Raw FFI to CoreFoundation, Security, ApplicationServices, CoreGraphics and EventKit.

#![allow(non_upper_case_globals, non_camel_case_types, clippy::upper_case_acronyms)]

use std::ffi::{c_char, c_void};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::peer::{PeerFacts, Signature};
use crate::proto::{Access, Permission};
use crate::service::Capabilities;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFDataRef = *const c_void;
type CFURLRef = *const c_void;
type CFAllocatorRef = *const c_void;
type OSStatus = i32;
type SecCodeRef = *const c_void;
type SecStaticCodeRef = *const c_void;
type SecRequirementRef = *const c_void;

#[repr(C)]
struct CFDictionaryCallBacks([usize; 6]);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryCallBacks;
    static kCFBooleanTrue: CFTypeRef;
    fn CFDataCreate(alloc: CFAllocatorRef, bytes: *const u8, len: isize) -> CFDataRef;
    fn CFDictionaryCreate(alloc: CFAllocatorRef, keys: *const *const c_void, values: *const *const c_void, n: isize, kcb: *const CFDictionaryCallBacks, vcb: *const CFDictionaryCallBacks) -> CFDictionaryRef;
    fn CFURLCreateFromFileSystemRepresentation(alloc: CFAllocatorRef, buf: *const u8, len: isize, is_dir: u8) -> CFURLRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithBytes(alloc: CFAllocatorRef, bytes: *const u8, len: isize, encoding: u32, external: u8) -> CFStringRef;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    fn CFDataGetLength(data: CFDataRef) -> isize;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: CFStringRef;
    fn SecCodeCopyGuestWithAttributes(host: SecCodeRef, attrs: CFDictionaryRef, flags: u32, guest: *mut SecCodeRef) -> OSStatus;
    fn SecCodeCheckValidity(code: SecCodeRef, flags: u32, req: SecRequirementRef) -> OSStatus;
    fn SecStaticCodeCreateWithPath(path: CFURLRef, flags: u32, out: *mut SecStaticCodeRef) -> OSStatus;
    fn SecCodeCopyDesignatedRequirement(code: SecStaticCodeRef, flags: u32, req: *mut SecRequirementRef) -> OSStatus;
    fn SecStaticCodeCheckValidity(code: SecStaticCodeRef, flags: u32, req: SecRequirementRef) -> OSStatus;
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrLabel: CFStringRef;
    static kSecReturnData: CFStringRef;
    static kSecValueData: CFStringRef;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemAdd(attrs: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// An owned CoreFoundation object.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

/// The winfer app's designated requirement: what its code signature promises (its identifier
/// and team, or for ad-hoc builds its exact code hash).
pub struct AppRequirement(Cf);

// Security's requirement objects are immutable and may be used from any thread.
unsafe impl Send for AppRequirement {}
unsafe impl Sync for AppRequirement {}

impl AppRequirement {
    /// The designated requirement of the app bundle at `app`.
    pub fn of_app(app: &Path) -> Result<Self, String> {
        let code = static_code(app)?;
        let mut req: SecRequirementRef = std::ptr::null();
        match unsafe { SecCodeCopyDesignatedRequirement(code.0, 0, &mut req) } {
            0 => Ok(Self(Cf(req))),
            status => Err(format!("no designated requirement ({status})")),
        }
    }
}

/// The static code at `path` (a bundle or an executable).
fn static_code(path: &Path) -> Result<Cf, String> {
    let bytes = path.as_os_str().as_bytes();
    unsafe {
        let url = Cf(CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault, bytes.as_ptr(), bytes.len() as isize, 1));
        if url.0.is_null() {
            return Err("bad path".into());
        }
        let mut code: SecStaticCodeRef = std::ptr::null();
        match SecStaticCodeCreateWithPath(url.0, 0, &mut code) {
            0 => Ok(Cf(code)),
            status => Err(format!("no code at {} ({status})", path.display())),
        }
    }
}

/// That `app` ships the helper bundle `me` runs from: `me`'s signature (valid, all of it)
/// satisfies the designated requirement of `app`'s own `Contents/Helpers/WinferDesktopHelper.app`.
/// For the copy outside the app, which is told the app by `--app`.
pub fn check_ships(app: &Path, me: &Path) -> Result<(), String> {
    let shipped = app.join("Contents/Helpers").join(crate::HELPER_APP);
    let req = AppRequirement::of_app(&shipped).map_err(|e| format!("{} doesn't ship a desktop helper: {e}", app.display()))?;
    let code = static_code(me)?;
    // kSecCSCheckAllArchitectures | kSecCSStrictValidate | kSecCSCheckNestedCode
    match unsafe { SecStaticCodeCheckValidity(code.0, 1 | 16 | 8, (req.0).0) } {
        0 => Ok(()),
        status => Err(format!("this desktop helper isn't the one {} ships (signature check {status})", app.display())),
    }
}

/// The connecting process: its user, pid, and its code signature against `requirement`.
pub fn peer_facts(fd: RawFd, requirement: Option<&AppRequirement>) -> PeerFacts {
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
    let mut pid: libc::c_int = -1;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    unsafe { libc::getsockopt(fd, 0 /* SOL_LOCAL */, libc::LOCAL_PEERPID, (&mut pid as *mut libc::c_int).cast(), &mut len) };
    let signature = match requirement {
        None => Signature::Unchecked("the helper isn't inside an app bundle".into()),
        Some(req) => check_peer(fd, req),
    };
    PeerFacts { uid, pid, signature }
}

fn check_peer(fd: RawFd, req: &AppRequirement) -> Signature {
    // The audit token names exactly the process that connected (a pid could be reused).
    let mut token = [0u8; 32];
    let mut len = token.len() as libc::socklen_t;
    if unsafe { libc::getsockopt(fd, 0, libc::LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut len) } != 0 || len as usize != token.len() {
        return Signature::Unchecked("no audit token".into());
    }
    unsafe {
        let data = Cf(CFDataCreate(kCFAllocatorDefault, token.as_ptr(), token.len() as isize));
        let keys = [kSecGuestAttributeAudit];
        let values = [data.0];
        let attrs = Cf(CFDictionaryCreate(kCFAllocatorDefault, keys.as_ptr(), values.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks));
        let mut code: SecCodeRef = std::ptr::null();
        let status = SecCodeCopyGuestWithAttributes(std::ptr::null(), attrs.0, 0, &mut code);
        if status != 0 {
            return Signature::Unchecked(format!("no code object for the caller ({status})"));
        }
        let code = Cf(code);
        match SecCodeCheckValidity(code.0, 0, (req.0).0) {
            0 => Signature::Matches,
            status => Signature::Mismatch(format!("signature check {status}")),
        }
    }
}

/// Whether the helper may use Accessibility (read other apps' elements, send input).
pub fn ax_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// The permissions as macOS reports them for this process.
pub struct MacCaps {
    /// Runs from inside the app bundle (`WinferDesktopHelper.app`). Only then does it ask macOS
    /// for permissions: a bare executable (a dev build, a test) that asks gets a System Settings
    /// entry for its path that stays behind, named after the file, long after the build is gone.
    pub bundled: bool,
}

impl MacCaps {
    /// For the executable running now.
    pub fn for_this_process() -> Self {
        Self { bundled: std::env::current_exe().ok().and_then(|e| crate::helper_bundle(&e)).is_some() }
    }
}

/// Why a bare helper doesn't ask.
pub const BARE_NO_REQUEST: &str = "this desktop helper isn't inside winfer's app bundle, so it doesn't ask macOS for permissions (each bare build would leave an entry in System Settings); run the bundled app (scripts/dev-app-macos.sh)";

unsafe extern "C" {
    // src/calendar.swift
    fn wf_cal_status() -> i32;
    fn wf_cal_request(ctx: *mut c_void, cb: extern "C" fn(*mut c_void, bool));
    fn wf_cal_events(from: i64, to: i64, ctx: *mut c_void, cb: extern "C" fn(*mut c_void, *const c_char));
}

fn calendar_access() -> Access {
    match unsafe { wf_cal_status() } {
        0 => Access::NotDetermined,
        1 => Access::Granted,
        2 => Access::Denied,
        // No usage text in this helper's Info.plist (not bundled): asking would end it.
        _ => Access::Unavailable,
    }
}

extern "C" fn on_calendar_answer(_: *mut c_void, _granted: bool) {
    // The answer shows in the next status (the app polls it).
}

extern "C" fn on_events(ctx: *mut c_void, json: *const c_char) {
    // Called back before `wf_cal_events` returns, with the string it was given.
    let out = unsafe { &mut *(ctx as *mut String) };
    *out = unsafe { std::ffi::CStr::from_ptr(json) }.to_string_lossy().into_owned();
}

impl Capabilities for MacCaps {
    fn permissions(&self) -> Vec<(Permission, Access)> {
        let yes = |b: bool| if b { Access::Granted } else { Access::Denied };
        vec![
            (Permission::Accessibility, yes(unsafe { AXIsProcessTrusted() })),
            (Permission::ScreenRecording, yes(unsafe { CGPreflightScreenCaptureAccess() })),
            (Permission::Calendar, calendar_access()),
            // Asked per target app on the first Apple Event; nothing to read up front.
            (Permission::Automation, Access::Unknown),
        ]
    }

    fn request_permission(&self, permission: Permission) -> Result<(), String> {
        if !self.bundled && permission != Permission::Automation {
            return Err(BARE_NO_REQUEST.into());
        }
        match permission {
            Permission::Accessibility => unsafe {
                let keys = [kAXTrustedCheckOptionPrompt];
                let values = [kCFBooleanTrue];
                let opts = Cf(CFDictionaryCreate(kCFAllocatorDefault, keys.as_ptr(), values.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks));
                AXIsProcessTrustedWithOptions(opts.0);
                Ok(())
            },
            Permission::ScreenRecording => {
                unsafe { CGRequestScreenCaptureAccess() };
                Ok(())
            }
            Permission::Calendar => match calendar_access() {
                Access::Unavailable => Err("this helper build has no calendar usage text (it isn't bundled); run the bundled app".into()),
                _ => {
                    unsafe { wf_cal_request(std::ptr::null_mut(), on_calendar_answer) };
                    Ok(())
                }
            },
            Permission::Automation => Err(format!("{} is asked for when first used; open System Settings to allow it", permission.label())),
        }
    }

    fn calendar_events(&self, from: i64, to: i64) -> Result<Vec<winfer_core::proactive::calendar::CalEvent>, String> {
        match calendar_access() {
            Access::Granted => {}
            Access::Unavailable => return Err("The calendar isn't available in this build of the desktop helper (it isn't bundled).".into()),
            _ => return Err("The desktop helper may not read the calendar.".into()),
        }
        let mut json = String::new();
        unsafe { wf_cal_events(from, to, (&raw mut json).cast(), on_events) };
        serde_json::from_str(&json).map_err(|e| format!("Couldn't read the calendar: {e}"))
    }

    fn resolve(&self, action: &mut winfer_core::jarvis_policy::ComputerAction) {
        crate::macos_computer::resolve(action, unsafe { AXIsProcessTrusted() });
    }

    fn perform(&mut self, action: &winfer_core::jarvis_policy::ComputerAction, list: &winfer_core::jarvis_policy::NeverTouchList) -> Result<serde_json::Value, crate::service::CapError> {
        crate::macos_computer::perform(action, list)
    }

    fn observe(&mut self, list: &winfer_core::jarvis_policy::NeverTouchList, text: bool) -> Result<winfer_core::observe::Outcome, crate::service::CapError> {
        crate::macos_computer::observe(list, text)
    }

    fn locate(&self, action: &winfer_core::jarvis_policy::ComputerAction) -> Option<crate::computer::Frame> {
        crate::macos_computer::locate(action, unsafe { AXIsProcessTrusted() })
    }
}

fn cf_string(s: &str) -> Cf {
    Cf(unsafe { CFStringCreateWithBytes(kCFAllocatorDefault, s.as_ptr(), s.len() as isize, 0x0800_0100 /* UTF-8 */, 0) })
}

fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    Cf(unsafe { CFDictionaryCreate(kCFAllocatorDefault, keys.as_ptr(), values.as_ptr(), pairs.len() as isize, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) })
}

/// The never-touch list's seal key in the login keychain, in an item the helper creates: its
/// access list trusts only the helper's own code signature, so another process (a shell, an
/// agent) reading it gets a macOS prompt instead of the key.
pub struct KeychainKey {
    pub service: String,
    pub account: String,
    cached: std::sync::Mutex<Option<[u8; 32]>>,
}

impl KeychainKey {
    pub fn new(service: &str, account: &str) -> Self {
        Self { service: service.into(), account: account.into(), cached: std::sync::Mutex::new(None) }
    }

    fn read(&self) -> Result<Option<[u8; 32]>, String> {
        let (service, account) = (cf_string(&self.service), cf_string(&self.account));
        unsafe {
            let q = dict(&[(kSecClass, kSecClassGenericPassword), (kSecAttrService, service.0), (kSecAttrAccount, account.0), (kSecReturnData, kCFBooleanTrue)]);
            let mut out: CFTypeRef = std::ptr::null();
            match SecItemCopyMatching(q.0, &mut out) {
                0 => {
                    let data = Cf(out);
                    let (p, n) = (CFDataGetBytePtr(data.0), CFDataGetLength(data.0));
                    if n != 32 || p.is_null() {
                        return Err("the key in the keychain has the wrong size".into());
                    }
                    let mut k = [0u8; 32];
                    k.copy_from_slice(std::slice::from_raw_parts(p, 32));
                    Ok(Some(k))
                }
                -25300 /* errSecItemNotFound */ => Ok(None),
                s => Err(format!("keychain error {s}")),
            }
        }
    }

    fn create(&self) -> Result<[u8; 32], String> {
        let mut k = [0u8; 32];
        k[..16].copy_from_slice(&rand::random::<u128>().to_le_bytes());
        k[16..].copy_from_slice(&rand::random::<u128>().to_le_bytes());
        let (service, account, label) = (cf_string(&self.service), cf_string(&self.account), cf_string("winfer Desktop Helper never-touch list key"));
        unsafe {
            let data = Cf(CFDataCreate(kCFAllocatorDefault, k.as_ptr(), 32));
            let attrs = dict(&[(kSecClass, kSecClassGenericPassword), (kSecAttrService, service.0), (kSecAttrAccount, account.0), (kSecAttrLabel, label.0), (kSecValueData, data.0)]);
            match SecItemAdd(attrs.0, std::ptr::null_mut()) {
                0 => Ok(k),
                s => Err(format!("keychain error {s}")),
            }
        }
    }
}

impl crate::sealed::KeySource for KeychainKey {
    fn key(&self) -> Result<[u8; 32], String> {
        let mut cached = self.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(k) = *cached {
            return Ok(k);
        }
        let k = match self.read()? {
            Some(k) => k,
            None => self.create()?,
        };
        *cached = Some(k);
        Ok(k)
    }
}
