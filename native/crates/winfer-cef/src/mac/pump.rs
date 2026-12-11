//! Runs Chromium's message loop inside the app's own (CEF's "external message pump").
//!
//! Chromium asks for work from any thread. It runs from a run loop source and timer rather than
//! the main dispatch queue: a menu or a drag spins a nested run loop inside Chromium's work, and
//! inside a dispatch block that would stop the queue GPUI draws from until the menu closes.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

type CFTypeRef = *const c_void;
type CFTimeInterval = f64;

#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
    schedule: *const c_void,
    cancel: *const c_void,
    perform: extern "C" fn(*mut c_void),
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFTypeRef;
    fn CFRunLoopGetMain() -> CFTypeRef;
    fn CFRunLoopWakeUp(rl: CFTypeRef);
    fn CFRunLoopAddSource(rl: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopAddTimer(rl: CFTypeRef, timer: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopSourceCreate(alloc: CFTypeRef, order: isize, context: *mut SourceContext) -> CFTypeRef;
    fn CFRunLoopSourceSignal(source: CFTypeRef);
    fn CFRunLoopTimerCreate(
        alloc: CFTypeRef,
        fire: CFTimeInterval,
        interval: CFTimeInterval,
        flags: u64,
        order: isize,
        callout: extern "C" fn(CFTypeRef, *mut c_void),
        context: *const c_void,
    ) -> CFTypeRef;
    fn CFRunLoopTimerSetNextFireDate(timer: CFTypeRef, at: CFTimeInterval);
    fn CFAbsoluteTimeGetCurrent() -> CFTimeInterval;
}

struct Loop {
    main: CFTypeRef,
    source: CFTypeRef,
    timer: CFTypeRef,
}
// SAFETY: CFRunLoop, its sources and timers may be signalled from any thread.
unsafe impl Send for Loop {}
unsafe impl Sync for Loop {}

static LOOP: OnceLock<Loop> = OnceLock::new();
/// When Chromium next wants to run, in ms after `epoch` (`IDLE`: not asked for).
static DUE: AtomicI64 = AtomicI64::new(IDLE);
static RUNNING: AtomicBool = AtomicBool::new(false);
type Job = Box<dyn FnOnce() + Send>;
static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

const IDLE: i64 = i64::MAX;
/// Chromium doesn't announce all of its work, so it runs at least this often (as cefclient does,
/// only slower: 30 times a second would keep an idle app awake).
const AT_LEAST_EVERY_MS: i64 = 100;

fn now_ms() -> i64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as i64
}

extern "C" fn on_source(_: *mut c_void) {
    run_due();
}

/// Work runs from the source only: a timer doesn't fire again inside its own callout, so a menu
/// opened by work that ran in here would leave Chromium without its timer.
extern "C" fn on_timer(_: CFTypeRef, _: *mut c_void) {
    wake();
}

/// Adds the pump to the main run loop. Main thread, before CEF starts.
pub fn install() {
    LOOP.get_or_init(|| {
        let mut context = SourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
            equal: std::ptr::null(),
            hash: std::ptr::null(),
            schedule: std::ptr::null(),
            cancel: std::ptr::null(),
            perform: on_source,
        };
        // SAFETY: CF objects created here and never released: they live as long as the process.
        unsafe {
            let main = CFRunLoopGetMain();
            let source = CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context);
            let far = CFAbsoluteTimeGetCurrent() + 1e9;
            let timer = CFRunLoopTimerCreate(std::ptr::null(), far, 1e9, 0, 0, on_timer, std::ptr::null());
            CFRunLoopAddSource(main, source, kCFRunLoopCommonModes);
            CFRunLoopAddTimer(main, timer, kCFRunLoopCommonModes);
            Loop { main, source, timer }
        }
    });
}

/// Lets Chromium's work run from now on (`true`) or no longer (before it shuts down).
pub fn set_running(on: bool) {
    RUNNING.store(on, Ordering::SeqCst);
    if on {
        schedule(0);
    }
}

fn wake() {
    if let Some(l) = LOOP.get() {
        // SAFETY: both may be called from any thread.
        unsafe {
            CFRunLoopSourceSignal(l.source);
            CFRunLoopWakeUp(l.main);
        }
    }
}

/// Chromium wants to run in `delay_ms` (any thread). The newest request replaces the one before.
pub fn schedule(delay_ms: i64) {
    let delay = delay_ms.clamp(0, AT_LEAST_EVERY_MS);
    DUE.store(now_ms() + delay, Ordering::SeqCst);
    if delay == 0 {
        wake();
    } else {
        arm(delay);
    }
}

fn arm(delay_ms: i64) {
    if let Some(l) = LOOP.get() {
        // SAFETY: may be called from any thread.
        unsafe { CFRunLoopTimerSetNextFireDate(l.timer, CFAbsoluteTimeGetCurrent() + delay_ms as f64 / 1000.0) };
    }
}

/// Runs `job` on the main thread from the run loop, never inside the caller: calls into Chromium
/// and AppKit come back into GPUI (focus, resize), which panics while it is in an update.
pub fn on_main(job: impl FnOnce() + Send + 'static) {
    JOBS.lock().unwrap().push_back(Box::new(job));
    wake();
}

/// Keeps Chromium and [`on_main`] going until `done`, for work elsewhere that needs them while the
/// main thread waits for it. Main thread.
pub fn run_until(done: impl Fn() -> bool) {
    while !done() {
        turn();
    }
}

/// One turn of a loop that stands in for the app's own. Like that one it lets go of what AppKit
/// released meanwhile: a tab only closes once its view is freed.
pub fn turn() {
    objc2::rc::autoreleasepool(|_| {
        run_jobs();
        if RUNNING.load(Ordering::SeqCst) {
            work();
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(2));
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// Runs what [`on_main`] was given. Main thread.
pub fn run_jobs() {
    loop {
        let job = JOBS.lock().unwrap().pop_front();
        let Some(job) = job else { break };
        job();
    }
}

fn run_due() {
    run_jobs();
    if !RUNNING.load(Ordering::SeqCst) {
        return;
    }
    let wait = DUE.load(Ordering::SeqCst).saturating_sub(now_ms());
    if wait > 0 {
        arm(wait.min(AT_LEAST_EVERY_MS));
        return;
    }
    work();
}

/// One round of Chromium's work. An open menu or `<select>` is a run loop inside Chromium's work,
/// and this runs in there too: pages and agents go on while the menu is open.
pub fn work() {
    DUE.store(IDLE, Ordering::SeqCst);
    cef::do_message_loop_work();
    // Nothing asked for meanwhile: look again in a while.
    if DUE.compare_exchange(IDLE, now_ms() + AT_LEAST_EVERY_MS, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        arm(AT_LEAST_EVERY_MS);
    } else {
        let wait = DUE.load(Ordering::SeqCst).saturating_sub(now_ms());
        if wait > 0 { arm(wait) } else { wake() }
    }
}
