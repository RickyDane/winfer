//! The main thread's jobs. WebView2 calls back on the thread that made it, from the window
//! messages GPUI's own loop dispatches, so nothing here runs a loop of its own unless asked to
//! ([`run_until`]): a hidden window takes the jobs [`on_main`] is given. It is also the parent of
//! the tabs no window shows.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

type Job = Box<dyn FnOnce() + Send>;

static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
/// The hidden window, once [`install`] made it.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The app is quitting: see [`ending`].
static ENDING: AtomicBool = AtomicBool::new(false);
/// The app was asked to quit while a loop here stood in for its own.
static QUIT: AtomicBool = AtomicBool::new(false);

const WM_JOBS: u32 = WM_APP + 0x3c1;

/// Left of and above every screen. WebView2 gives each tab a top-level window of its own, unseen but
/// there for the mouse, where the tab's bounds are in its parent window, even a hidden one: on a
/// screen it takes the clicks meant for the desktop's icons. Not -32000, where Windows puts minimized
/// windows.
pub(crate) const AWAY: i32 = -20_000;

/// Makes the window jobs go through. Main thread, before anything else here.
pub fn install() {
    if WINDOW.load(Ordering::SeqCst) != 0 {
        return;
    }
    // SAFETY: plain Win32 calls with valid arguments; the class lives as long as the process.
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: w!("WinferBrowserJobs"),
            ..Default::default()
        };
        RegisterClassW(&class);
        match CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("WinferBrowserJobs"),
            None,
            WS_POPUP,
            AWAY,
            AWAY,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        ) {
            Ok(hwnd) => WINDOW.store(hwnd.0 as isize, Ordering::SeqCst),
            Err(e) => return log::error!("no window for the browser's jobs: {e}"),
        }
    }
    POSTED.store(false, Ordering::SeqCst);
    if !JOBS.lock().unwrap().is_empty() {
        wake();
    }
}

/// The hidden window, as a parent for the tabs no window shows: off every screen ([`AWAY`]).
pub fn window() -> HWND {
    HWND(WINDOW.load(Ordering::SeqCst) as *mut _)
}

fn wake() {
    let hwnd = WINDOW.load(Ordering::SeqCst);
    if hwnd != 0 && !POSTED.swap(true, Ordering::SeqCst) {
        // SAFETY: the window is the process's for good.
        if unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_JOBS, WPARAM(0), LPARAM(0)) }
            .is_err()
        {
            POSTED.store(false, Ordering::SeqCst);
        }
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_JOBS {
        POSTED.store(false, Ordering::SeqCst);
        run_jobs();
        return LRESULT(0);
    }
    // SAFETY: the default for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Runs `job` on the main thread from its message loop, never inside the caller: calls into
/// WebView2 come back into GPUI (focus, input), which panics while it is in an update.
pub fn on_main(job: impl FnOnce() + Send + 'static) {
    JOBS.lock().unwrap().push_back(Box::new(job));
    wake();
}

/// Runs what [`on_main`] was given. Main thread.
pub fn run_jobs() {
    loop {
        let Some(job) = JOBS.lock().unwrap().pop_front() else {
            break;
        };
        job();
    }
}

/// Keeps WebView2 and [`on_main`] going until `done`, for work elsewhere that needs them while
/// the main thread waits for it. Gives up when the app is to quit, which its own loop has to hear
/// of. Main thread.
pub fn run_until(done: impl Fn() -> bool) {
    while !done() && (ENDING.load(Ordering::SeqCst) || !QUIT.load(Ordering::SeqCst)) {
        turn();
    }
}

/// From now on [`turn`] leaves out the app's own tasks. GPUI runs its quit handlers while the app is
/// borrowed: a task of its own that a loop in one of them runs (a timer's, say) borrows it again and
/// panics inside the window procedure, which ends the process with the shutdown half done.
pub fn ending() {
    ENDING.store(true, Ordering::SeqCst);
}

/// Whether `hwnd` is the hidden window GPUI gets its main thread's tasks through.
fn runs_app_tasks(hwnd: HWND) -> bool {
    let mut name = [0u16; 64];
    // SAFETY: the buffer is ours; a window that is gone has no name.
    let len = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    String::from_utf16_lossy(&name[..len]).ends_with("::PlatformWindow")
}

/// One turn of a loop that stands in for the app's own.
pub fn turn() {
    let mut msg = MSG::default();
    // SAFETY: the thread's own queue.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let ending = ENDING.load(Ordering::SeqCst);
            if msg.message == WM_QUIT && !ending {
                // The app's own loop ends with it: taken here, the app would run on without a window.
                QUIT.store(true, Ordering::SeqCst);
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if ending && runs_app_tasks(msg.hwnd) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    run_jobs();
    std::thread::sleep(std::time::Duration::from_millis(2));
}

pub fn set_running(on: bool) {
    RUNNING.store(on, Ordering::SeqCst);
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}
