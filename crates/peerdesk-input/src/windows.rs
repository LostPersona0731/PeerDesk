use std::{
    collections::HashSet,
    sync::{
        Mutex, OnceLock, RwLock,
        atomic::{AtomicIsize, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use peerdesk_proto::{BlockedBy, CursorShape, InputEvent, MouseButton};
use windows::Win32::{
    Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
    Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    },
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
        },
    },
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
            KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
            MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
            MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
            MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_LBUTTON,
            VK_RBUTTON,
        },
        WindowsAndMessaging::{
            CURSORINFO, CallNextHookEx, GA_ROOT, GetAncestor, GetClipCursor, GetCursorInfo,
            GetCursorPos, GetForegroundWindow, GetMessageW, GetShellWindow, GetSystemMetrics,
            GetWindowRect, GetWindowThreadProcessId, HC_ACTION, IDC_APPSTARTING, IDC_CROSS,
            IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
            IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT, IsIconic, IsWindowVisible, KBDLLHOOKSTRUCT,
            KillTimer, LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, LLMHF_INJECTED,
            LoadCursorW, MONITORINFOF_PRIMARY, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
            SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            SetForegroundWindow, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
            WH_MOUSE_LL, WM_MOUSEMOVE, WM_QUIT, WM_TIMER, WindowFromPoint,
        },
    },
};

use crate::to_pixels;

const XBUTTON1: u32 = 1;
const XBUTTON2: u32 = 2;

/// Make Win32 report real pixels instead of DPI-scaled ones. Without this,
/// monitor rectangles and absolute mouse positions are wrong at 125%/150% scaling.
/// Call once at startup, before any window is created.
#[allow(unsafe_code)]
pub fn enable_dpi_awareness() {
    // SAFETY: plain Win32 call; failure just means awareness was already set.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// A monitor's position on the virtual desktop, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Rectangle of monitor `index` (1-based, same order as screen capture; 0 = primary).
pub fn monitor_rect(index: usize) -> Result<MonitorRect> {
    let list = monitors();
    let found = if index == 0 {
        list.iter().find(|(_, primary)| *primary)
    } else {
        list.get(index - 1)
    };
    match found {
        Some((rect, _)) => Ok(*rect),
        None => bail!("monitor {index} not found"),
    }
}

/// Every monitor in the order of screen capture, and whether it is the primary.
#[allow(unsafe_code)]
pub fn monitors() -> Vec<(MonitorRect, bool)> {
    struct Found {
        list: Vec<(RECT, bool)>,
    }
    unsafe extern "system" fn collect(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: `data` is the `&mut Found` passed below and outlives the enumeration.
        let found = unsafe { &mut *(data.0 as *mut Found) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: valid monitor handle from the enumeration, properly sized struct.
        if unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
            found
                .list
                .push((info.rcMonitor, info.dwFlags & MONITORINFOF_PRIMARY != 0));
        }
        true.into()
    }

    let mut found = Found { list: Vec::new() };
    // SAFETY: the callback only touches `found` through the pointer we pass.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut found as *mut Found as isize),
        );
    }
    found
        .list
        .into_iter()
        .map(|(r, primary)| {
            let rect = MonitorRect {
                x: r.left,
                y: r.top,
                width: (r.right - r.left).max(1) as u32,
                height: (r.bottom - r.top).max(1) as u32,
            };
            (rect, primary)
        })
        .collect()
}

/// What this computer's mouse pointer looks like now. A program's own pointer
/// counts as the arrow, and so does a hidden one: Windows hides it on a
/// computer without a mouse, and the viewer must still see where it points.
#[allow(unsafe_code)]
pub fn cursor_shape() -> CursorShape {
    /// The handles of the standard pointers: the same in every process, for
    /// as long as Windows runs.
    static SHAPES: OnceLock<Vec<(isize, CursorShape)>> = OnceLock::new();
    let shapes = SHAPES.get_or_init(|| {
        [
            (IDC_IBEAM, CursorShape::Text),
            (IDC_HAND, CursorShape::Hand),
            (IDC_WAIT, CursorShape::Wait),
            (IDC_APPSTARTING, CursorShape::Progress),
            (IDC_CROSS, CursorShape::Cross),
            (IDC_NO, CursorShape::NotAllowed),
            (IDC_HELP, CursorShape::Help),
            (IDC_SIZEALL, CursorShape::Move),
            (IDC_SIZENS, CursorShape::ResizeNs),
            (IDC_SIZEWE, CursorShape::ResizeWe),
            (IDC_SIZENWSE, CursorShape::ResizeNwse),
            (IDC_SIZENESW, CursorShape::ResizeNesw),
        ]
        .into_iter()
        // SAFETY: loads a system pointer by its predefined name; shared, so
        // there is nothing to free.
        .filter_map(|(name, shape)| {
            Some((unsafe { LoadCursorW(None, name) }.ok()?.0 as isize, shape))
        })
        .collect()
    });
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a properly sized local struct.
    if unsafe { GetCursorInfo(&mut info) }.is_err() {
        return CursorShape::Arrow; // the lock screen, say
    }
    let now = info.hCursor.0 as isize;
    shapes
        .iter()
        .find(|(handle, _)| *handle == now)
        .map_or(CursorShape::Arrow, |(_, shape)| *shape)
}

/// Tag on every event this crate injects (`dwExtraInfo`), so our own hooks
/// can tell it apart from keys injected by other software. Keys can arrive
/// marked as injected even when a person types them: through another remote
/// desktop tool, an on-screen keyboard or key remapping software.
const OUR_INPUT: usize = 0x5044_4B31; // "PDK1"

/// How long the local mouse and keyboard must be idle before the viewer's
/// mouse moves count again. Long enough to stop and read for a moment without
/// the pointer being pulled away by a viewer that keeps moving.
pub const LOCAL_PRIORITY: Duration = Duration::from_millis(4000);

/// A click or a fresh key press of the viewer is meant: it takes the control
/// back after this shorter pause. Not much shorter: a viewer who is busy
/// clicking or typing would otherwise win every time the person here lets go
/// of the mouse for a moment (0.8 s did just that).
pub const TAKE_BACK: Duration = Duration::from_millis(2000);

/// How often the local input hooks are put in again: Windows quietly drops a
/// low-level hook that once answered too late (a busy or just woken computer),
/// and another program's newer hook may swallow events before ours.
const REHOOK_MS: u32 = 1000;

/// Milliseconds since [`epoch`] of the last mouse or keyboard event made by a
/// person at this computer (not injected); 0 = none yet.
static LAST_LOCAL_INPUT: AtomicU64 = AtomicU64::new(0);

/// When the person here last used the mouse or keyboard, as a mark that
/// changes with every use.
pub fn local_input_mark() -> u64 {
    LAST_LOCAL_INPUT.load(Ordering::Relaxed)
}

/// The person at this computer used the mouse or keyboard just now. Called
/// by the hooks here, and for what only the administrator helper can see:
/// Windows tells our hooks nothing while an administrator's window is in front.
pub fn note_local_input() {
    let now = epoch().elapsed().as_millis() as u64;
    LAST_LOCAL_INPUT.store(now.max(1), Ordering::Relaxed);
}

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Has the person at this computer used the mouse or keyboard within
/// [`LOCAL_PRIORITY`]? Only meaningful while a [`LocalInputWatch`] runs.
pub fn local_input_active() -> bool {
    local_idle(LAST_LOCAL_INPUT.load(Ordering::Relaxed)).is_some_and(|i| i < LOCAL_PRIORITY)
}

/// How long ago `last` (a value of [`LAST_LOCAL_INPUT`]) was.
fn local_idle(last: u64) -> Option<Duration> {
    let now = epoch().elapsed().as_millis() as u64;
    (last != 0).then(|| Duration::from_millis(now.saturating_sub(last)))
}

/// The window of another program that was last in front when the person here
/// clicked or turned the wheel; 0 = none yet.
static LAST_FRONT: AtomicIsize = AtomicIsize::new(0);

/// Called before Windows acts on a click, so a click on one of our own windows
/// still finds the one the person was in.
#[allow(unsafe_code)]
fn note_front() {
    // SAFETY: plain window query.
    let front = unsafe { GetForegroundWindow() };
    if !front.is_invalid() && !is_ours(front) {
        LAST_FRONT.store(front.0 as isize, Ordering::Relaxed);
    }
}

/// Our window `window` (the bar) is done with: the window the person here was
/// in before gets the keyboard back, or the desktop if that one is gone.
/// Otherwise the viewer's keys would go on being dropped (see [`Injector`]).
/// Does nothing when `window` is not in front.
#[allow(unsafe_code)]
pub fn give_focus_back(window: isize) {
    // SAFETY: window queries and a request to change the front window; a stale
    // handle makes them fail, nothing more.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() || GetAncestor(front, GA_ROOT).0 as isize != window {
            return;
        }
        let last = HWND(LAST_FRONT.load(Ordering::Relaxed) as *mut _);
        let usable = !last.is_invalid()
            && IsWindowVisible(last).as_bool()
            && !IsIconic(last).as_bool()
            && !is_ours(last);
        if !(usable && SetForegroundWindow(last).as_bool()) {
            let _ = SetForegroundWindow(GetShellWindow());
        }
    }
}

/// Is a mouse button held right now?
#[allow(unsafe_code)]
pub fn mouse_button_down() -> bool {
    // SAFETY: plain key state queries.
    unsafe {
        GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0
            || GetAsyncKeyState(i32::from(VK_RBUTTON.0)) < 0
    }
}

/// Why the viewer's keys do nothing here right now, if so. `reach_own`: this
/// viewer may use PeerDesk's own windows ([`Injector::set_reach_own_windows`]).
#[allow(unsafe_code)]
pub fn input_blocked(reach_own: bool) -> Option<BlockedBy> {
    // SAFETY: plain window queries.
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return None;
    }
    if is_ours(front) {
        return (!reach_own).then_some(BlockedBy::PeerDesk);
    }
    if RELAY.read().unwrap().is_some() {
        return None; // the administrator helper reaches every window
    }
    let mut pid = 0;
    // SAFETY: writes into a local.
    unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
    outranks_us(pid).then_some(BlockedBy::Elevated)
}

/// Does process `pid` run with more rights than we do (as administrator)?
/// Windows then ignores what we inject into it, without an error.
#[allow(unsafe_code)]
fn outranks_us(pid: u32) -> bool {
    /// What programs started as administrator run at.
    const HIGH: u32 = 0x3000;
    static OURS: OnceLock<u32> = OnceLock::new();
    let ours = *OURS.get_or_init(|| {
        // SAFETY: a pseudo handle, always valid and never closed.
        integrity(unsafe { GetCurrentProcess() })
            .ok()
            .flatten()
            .unwrap_or(HIGH)
    });
    // SAFETY: opens a process for a query; closed below.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false; // gone, or hides itself: unknown
    };
    let theirs = integrity(process);
    // SAFETY: opened above.
    let _ = unsafe { CloseHandle(process) };
    match theirs {
        Ok(level) => level.is_some_and(|l| l > ours),
        // Only administrators may look into an administrator's token.
        Err(e) => e.code() == E_ACCESSDENIED && ours < HIGH,
    }
}

/// The integrity level of a process.
#[allow(unsafe_code)]
fn integrity(process: HANDLE) -> windows::core::Result<Option<u32>> {
    let mut token = HANDLE::default();
    // SAFETY: writes the handle into a local; closed below.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }?;
    // Room for the label and its SID, aligned for the pointer in it.
    let mut buf = [0u64; 16];
    let mut len = 0;
    // SAFETY: the buffer is as long as stated. The SID the label points to
    // lies in that same buffer, alive until the end of this function.
    let level = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        )
        .ok()
        .and_then(|()| {
            let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
            Some(*GetSidSubAuthority(sid, u32::from(last)))
        })
    };
    // SAFETY: opened above.
    let _ = unsafe { CloseHandle(token) };
    Ok(level)
}

/// Does this process run as administrator? Then it needs no helper to reach
/// administrators' windows.
#[allow(unsafe_code)]
pub fn runs_as_admin() -> bool {
    // SAFETY: a pseudo handle, always valid and never closed.
    integrity(unsafe { GetCurrentProcess() })
        .ok()
        .flatten()
        .is_some_and(|l| l >= 0x3000)
}

/// Viewer side: do the mouse and keyboard belong to our window `window` right
/// now? Being in front is not enough. A game can come up over the viewer (or
/// next to it) and take the mouse while Windows leaves the keyboard with us;
/// what is typed is then meant for the game, not for the other computer.
#[allow(unsafe_code)]
pub fn window_takes_input(window: isize) -> bool {
    // SAFETY: plain window queries; a stale handle makes them fail.
    unsafe {
        let front = GetForegroundWindow();
        !front.is_invalid()
            && GetAncestor(front, GA_ROOT).0 as isize == window
            && !IsIconic(HWND(window as *mut _)).as_bool()
            && !mouse_held_elsewhere(window)
            && !is_covered(window)
    }
}

/// Our window `window` has the keyboard although it is not in use (see
/// [`window_takes_input`]): hand it to the program that is.
#[allow(unsafe_code)]
pub fn hand_keyboard_over(window: isize) {
    // SAFETY: window queries and a request to change the front window; a stale
    // handle makes them fail, nothing more.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() || GetAncestor(front, GA_ROOT).0 as isize != window {
            return; // it is not ours to give
        }
        let at = if let Some(clip) = mouse_clip().filter(|_| mouse_held_elsewhere(window)) {
            center(&clip)
        } else if is_covered(window) {
            let Some(rect) = window_rect(window) else {
                return;
            };
            center(&rect)
        } else {
            return;
        };
        let to = GetAncestor(WindowFromPoint(at), GA_ROOT);
        if !to.is_invalid() && to.0 as isize != window && !is_ours(to) && to != GetShellWindow() {
            let _ = SetForegroundWindow(to);
        }
    }
}

fn center(r: &RECT) -> POINT {
    POINT {
        x: r.left + (r.right - r.left) / 2,
        y: r.top + (r.bottom - r.top) / 2,
    }
}

#[allow(unsafe_code)]
fn window_rect(window: isize) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: writes into a local; a stale handle makes it fail.
    unsafe { GetWindowRect(HWND(window as *mut _), &mut rect) }.ok()?;
    Some(rect)
}

/// The part of the screen a program keeps the mouse in, if one does.
#[allow(unsafe_code)]
fn mouse_clip() -> Option<RECT> {
    let mut clip = RECT::default();
    // SAFETY: writes into a local; plain metric queries.
    let (x, y, w, h) = unsafe {
        GetClipCursor(&mut clip).ok()?;
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let whole = clip.left <= x && clip.top <= y && clip.right >= x + w && clip.bottom >= y + h;
    (!whole).then_some(clip)
}

/// Does a program keep the mouse in a place away from `window`, the way a
/// game does?
fn mouse_held_elsewhere(window: isize) -> bool {
    match (mouse_clip(), window_rect(window)) {
        (Some(clip), Some(rect)) => apart(&clip, &rect),
        _ => false,
    }
}

fn apart(a: &RECT, b: &RECT) -> bool {
    a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top
}

/// Do other programs' windows hide all of `window`, as a full-screen game
/// does? Windows that let clicks through (overlays) do not count.
#[allow(unsafe_code)]
fn is_covered(window: isize) -> bool {
    let Some(r) = window_rect(window) else {
        return false;
    };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    [(50, 50), (10, 10), (90, 10), (10, 90), (90, 90)]
        .into_iter()
        .all(|(x, y)| {
            let at = POINT {
                x: r.left + w * x / 100,
                y: r.top + h * y / 100,
            };
            // SAFETY: plain window queries.
            let hit = unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) };
            // Nothing there (off the screen): says nothing.
            !hit.is_invalid() && hit.0 as isize != window
        })
}

/// Who a remote event finds in control of this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// The person here: the event is dropped.
    Local,
    /// The viewer, as before.
    Remote,
    /// The viewer again, from this event on.
    TakeBack,
}

/// Whose turn it is for `ev`, the person here having been idle for `idle`
/// (`None`: not active since the viewer last had control). `repeat`: a key the
/// viewer was already holding, which says nothing new.
fn turn(idle: Option<Duration>, ev: &InputEvent, repeat: bool) -> Turn {
    let meant = !repeat
        && matches!(
            ev,
            InputEvent::MouseButton { down: true, .. } | InputEvent::Key { down: true, .. }
        );
    match idle {
        None => Turn::Remote,
        Some(i) if i >= LOCAL_PRIORITY || (meant && i >= TAKE_BACK) => Turn::TakeBack,
        Some(_) => Turn::Local,
    }
}

/// Notices mouse and keyboard use by the person at this computer, told apart
/// from our own injected input by Windows' `LLMHF_INJECTED` / `LLKHF_INJECTED`
/// flags. Stops when dropped.
pub struct LocalInputWatch {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl LocalInputWatch {
    #[allow(unsafe_code)]
    pub fn start() -> Result<Self> {
        unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code == HC_ACTION as i32 {
                // SAFETY: for HC_ACTION, lparam points to a MSLLHOOKSTRUCT.
                let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                if info.flags & LLMHF_INJECTED == 0 {
                    note_local_input();
                    if wparam.0 as u32 != WM_MOUSEMOVE {
                        note_front();
                    }
                }
            }
            // SAFETY: passing the event on, as every hook must.
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }
        unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code == HC_ACTION as i32 {
                // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
                let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                if info.flags.0 & LLKHF_INJECTED.0 == 0 {
                    note_local_input();
                }
            }
            // SAFETY: passing the event on, as every hook must.
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }

        epoch();
        LAST_LOCAL_INPUT.store(0, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("local-input".into())
            .spawn(move || {
                // SAFETY: the hook lives on this thread, which pumps messages
                // (required for low-level hooks) until WM_QUIT, then unhooks.
                unsafe {
                    // Ahead of the picture being encoded: on a busy computer
                    // Windows drops a hook that answers late, and the person
                    // here could not take the mouse back until the next one.
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                    let module = GetModuleHandleW(None).ok();
                    let hinstance = module.map(Into::into);
                    let hook_mouse = || SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), hinstance, 0);
                    let hook_keys =
                        || SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), hinstance, 0);
                    let mouse_hook = hook_mouse();
                    // The keyboard is a bonus: without it, the mouse still counts.
                    let mut key_hook = hook_keys().ok();
                    let _ = tx.send(mouse_hook.is_ok().then(|| GetCurrentThreadId()));
                    let Ok(mut mouse_hook) = mouse_hook else {
                        if let Some(k) = key_hook {
                            let _ = UnhookWindowsHookEx(k);
                        }
                        return;
                    };
                    let timer = SetTimer(None, 0, REHOOK_MS, None);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        if msg.message != WM_TIMER {
                            continue;
                        }
                        // The new one first, so nothing slips through between.
                        if let Ok(h) = hook_mouse() {
                            let _ = UnhookWindowsHookEx(std::mem::replace(&mut mouse_hook, h));
                        }
                        if let Ok(h) = hook_keys()
                            && let Some(old) = key_hook.replace(h)
                        {
                            let _ = UnhookWindowsHookEx(old);
                        }
                    }
                    let _ = KillTimer(None, timer);
                    let _ = UnhookWindowsHookEx(mouse_hook);
                    if let Some(k) = key_hook {
                        let _ = UnhookWindowsHookEx(k);
                    }
                }
            })?;
        match rx.recv() {
            Ok(Some(thread_id)) => Ok(Self {
                thread_id,
                thread: Some(thread),
            }),
            _ => {
                let _ = thread.join();
                bail!("could not watch local input")
            }
        }
    }
}

impl Drop for LocalInputWatch {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: posting to the hook thread we started; it exits on WM_QUIT.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        LAST_LOCAL_INPUT.store(0, Ordering::Relaxed);
    }
}

/// The window whose keys a [`KeyGrab`] takes; 0 = none.
static GRAB_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Where a [`KeyGrab`] sends the keys it takes.
type Forward = Box<dyn Fn(InputEvent) + Send>;
static GRAB_FORWARD: Mutex<Option<Forward>> = Mutex::new(None);

const VK_TAB: u32 = 0x09;
const VK_ESCAPE: u32 = 0x1B;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_CONTROL: i32 = 0x11;

/// Should the viewer take this key away from Windows? These are the keys
/// Windows acts on before any app sees them: the Windows key and everything
/// pressed while it is held (Win+arrows, Win+D, Win+Shift+arrows ...),
/// Alt+Tab, Alt+Esc and Ctrl+Esc. Everything else reaches the viewer window
/// and goes out the normal way. When the user keeps these keys on their own
/// computer, the viewer page holds back the same ones (`systemShortcut` in
/// app/src/viewer.ts); change both together.
fn grab_key(vk: u32, alt: bool, ctrl: bool, win_held: bool) -> bool {
    matches!(vk, VK_LWIN | VK_RWIN)
        || win_held
        || (vk == VK_TAB && alt)
        || (vk == VK_ESCAPE && (alt || ctrl))
}

/// Keys the grab took, so their release is taken too (and sent on), even if
/// the window lost focus in between; and which Windows keys are held.
#[derive(Default)]
struct GrabState {
    taken: HashSet<u32>,
    wins: HashSet<u32>,
}

impl GrabState {
    /// Take the key (`true`) or let Windows have it.
    fn on_key(&mut self, vk: u32, up: bool, active: bool, alt: bool, ctrl: bool) -> bool {
        let take = if up {
            self.taken.remove(&vk)
        } else if active && grab_key(vk, alt, ctrl, !self.wins.is_empty()) {
            self.taken.insert(vk);
            true
        } else {
            false
        };
        if matches!(vk, VK_LWIN | VK_RWIN) {
            if up {
                self.wins.remove(&vk);
            } else if take {
                self.wins.insert(vk);
            }
        }
        take
    }
}

/// Viewer side: while the viewer window is in front, the system shortcuts
/// [`grab_key`] names go to the other computer instead of this one, the way
/// a remote desktop is expected to behave. Keys injected by PeerDesk itself
/// never count; keys injected by other software do, since that is how keys
/// arrive when this computer is itself used remotely. Stops when dropped;
/// one at a time.
///
/// Run it in a process that owns no window: Windows hands a low-level hook
/// no keys at all while a window of the hook's own process is in front,
/// which is exactly when the viewer needs them.
pub struct KeyGrab {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl KeyGrab {
    /// `window`: the viewer's top-level window handle. `forward` gets the
    /// keys taken, already as scancodes; it runs on the hook thread and must
    /// return at once.
    #[allow(unsafe_code)]
    pub fn start(window: isize, forward: impl Fn(InputEvent) + Send + 'static) -> Result<Self> {
        thread_local! {
            static STATE: std::cell::RefCell<GrabState> = std::cell::RefCell::default();
        }
        unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code == HC_ACTION as i32 {
                // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
                let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                if info.dwExtraInfo != OUR_INPUT {
                    let target = GRAB_WINDOW.load(Ordering::Relaxed);
                    let active = target != 0 && window_takes_input(target);
                    let up = info.flags.0 & LLKHF_UP.0 != 0;
                    let alt = info.flags.0 & LLKHF_ALTDOWN.0 != 0;
                    // SAFETY: plain key state query.
                    let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL) } < 0;
                    let take =
                        STATE.with(|s| s.borrow_mut().on_key(info.vkCode, up, active, alt, ctrl));
                    if take {
                        if let Some(f) = GRAB_FORWARD.lock().unwrap().as_ref() {
                            f(InputEvent::Key {
                                scancode: info.scanCode as u16,
                                extended: info.flags.0 & LLKHF_EXTENDED.0 != 0,
                                down: !up,
                            });
                        }
                        return LRESULT(1);
                    }
                }
            }
            // SAFETY: passing the event on, as every hook must.
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }

        {
            let mut slot = GRAB_FORWARD.lock().unwrap();
            if slot.is_some() {
                bail!("keys are already grabbed");
            }
            *slot = Some(Box::new(forward));
        }
        GRAB_WINDOW.store(window, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("key-grab".into())
            .spawn(move || {
                // SAFETY: the hook lives on this thread, which pumps messages
                // (required for low-level hooks) until WM_QUIT, then unhooks.
                unsafe {
                    let module = GetModuleHandleW(None).ok();
                    let hinstance = module.map(Into::into);
                    let put_in = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), hinstance, 0);
                    let hook = put_in();
                    let _ = tx.send(hook.is_ok().then(|| GetCurrentThreadId()));
                    let Ok(mut hook) = hook else { return };
                    // Again and again, as in LocalInputWatch: a hook Windows
                    // dropped would leave the Windows key here for good.
                    let timer = SetTimer(None, 0, REHOOK_MS, None);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        // The new one first, so nothing slips through between.
                        if msg.message == WM_TIMER
                            && let Ok(h) = put_in()
                        {
                            let _ = UnhookWindowsHookEx(std::mem::replace(&mut hook, h));
                        }
                    }
                    let _ = KillTimer(None, timer);
                    let _ = UnhookWindowsHookEx(hook);
                }
            });
        let started = match thread {
            Ok(thread) => match rx.recv() {
                Ok(Some(thread_id)) => Ok(Self {
                    thread_id,
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    Err(anyhow::anyhow!("could not grab system keys"))
                }
            },
            Err(e) => Err(e.into()),
        };
        if started.is_err() {
            GRAB_WINDOW.store(0, Ordering::Relaxed);
            GRAB_FORWARD.lock().unwrap().take();
        }
        started
    }
}

impl KeyGrab {
    /// Take keys again for `window`, or pause (0) without unhooking.
    pub fn set_window(&self, window: isize) {
        GRAB_WINDOW.store(window, Ordering::Relaxed);
    }
}

impl Drop for KeyGrab {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        GRAB_WINDOW.store(0, Ordering::Relaxed);
        // SAFETY: posting to the hook thread we started; it exits on WM_QUIT.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        GRAB_FORWARD.lock().unwrap().take();
    }
}

/// How often [`Injector`] reads where its monitor is.
const MONITOR_REREAD: Duration = Duration::from_secs(1);

/// Applies remote input to this machine. Releases everything it pressed when dropped,
/// so a disconnect can never leave a key or mouse button stuck.
///
/// Remote input never reaches this process's own windows: the person being
/// helped must stay in charge of PeerDesk itself (permissions, disconnect).
/// Clicks and wheel over our window and keys while it has focus are dropped,
/// and a drag cannot be carried onto it (no dropping files to send them away).
/// The one exception is a viewer with full access
/// ([`Injector::set_reach_own_windows`]).
pub struct Injector {
    index: usize,
    monitor: MonitorRect,
    /// When `monitor` was last read: monitors move (a laptop lid closed
    /// makes another one the main screen, resolution changes).
    read_at: Instant,
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<MouseButton>,
    /// Where the viewer's pointer went while the person here had the mouse.
    waiting_at: Option<(f32, f32)>,
    /// Keys the viewer holds, whether or not they were let through.
    viewer_keys: HashSet<(u16, bool)>,
    /// Remote input may reach this process's own windows.
    reach_own: bool,
}

impl Injector {
    /// `monitor`: 1-based index of the shared monitor, 0 = primary.
    pub fn new(monitor: usize) -> Result<Self> {
        Ok(Self {
            index: monitor,
            monitor: monitor_rect(monitor)?,
            read_at: Instant::now(),
            keys: HashSet::new(),
            buttons: HashSet::new(),
            waiting_at: None,
            viewer_keys: HashSet::new(),
            reach_own: false,
        })
    }

    /// Let remote input reach PeerDesk's own windows (`true`), or keep it
    /// away from them as usual.
    pub fn set_reach_own_windows(&mut self, on: bool) {
        self.reach_own = on;
    }

    pub fn monitor(&self) -> MonitorRect {
        self.monitor
    }

    /// The monitor index this injector maps onto (0 = primary).
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn apply(&mut self, ev: InputEvent) -> Result<()> {
        if self.read_at.elapsed() >= MONITOR_REREAD {
            self.read_at = Instant::now();
            if let Ok(rect) = monitor_rect(self.index) {
                self.monitor = rect;
            }
        }
        // The person at this computer comes first: while they use the mouse or
        // keyboard, remote input waits (only releases of what we hold get through).
        let release = matches!(
            ev,
            InputEvent::MouseButton { down: false, .. }
                | InputEvent::Key { down: false, .. }
                | InputEvent::ReleaseAll
        );
        let repeat = match ev {
            InputEvent::Key {
                scancode,
                extended,
                down: true,
            } => !self.viewer_keys.insert((scancode, extended)),
            InputEvent::Key {
                scancode, extended, ..
            } => {
                self.viewer_keys.remove(&(scancode, extended));
                false
            }
            InputEvent::ReleaseAll => {
                self.viewer_keys.clear();
                false
            }
            _ => false,
        };
        if !release {
            let last = LAST_LOCAL_INPUT.load(Ordering::Relaxed);
            match turn(local_idle(last), &ev, repeat) {
                Turn::Remote => {}
                Turn::Local => {
                    if let InputEvent::MouseMove { x, y } = ev {
                        self.waiting_at = Some((x, y));
                    }
                    self.release_all();
                    return Ok(());
                }
                Turn::TakeBack => {
                    // Unless the person here moved again this very moment.
                    let _ = LAST_LOCAL_INPUT.compare_exchange(
                        last,
                        0,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                    // The viewer clicks where its own pointer is, not where
                    // the person here left this one.
                    if let Some((x, y)) = self.waiting_at.take()
                        && matches!(ev, InputEvent::MouseButton { .. })
                    {
                        let (dx, dy) = self.absolute(x, y);
                        send(&[move_input(dx, dy)])?;
                    }
                }
            }
        }
        match ev {
            InputEvent::MouseMove { x, y } => {
                if !self.reach_own && !self.buttons.is_empty() && is_own_window(self.pixel(x, y)) {
                    return Ok(());
                }
                let (dx, dy) = self.absolute(x, y);
                send(&[move_input(dx, dy)])
            }
            InputEvent::MouseButton { button, down } => {
                if down {
                    if !self.reach_own && cursor_on_own_window() {
                        return Ok(());
                    }
                    self.buttons.insert(button);
                } else if !self.buttons.remove(&button) {
                    // Never pressed by us (it was dropped): nothing to release.
                    return Ok(());
                }
                send(&[button_input(button, down)])
            }
            InputEvent::Wheel { .. } if !self.reach_own && cursor_on_own_window() => Ok(()),
            InputEvent::Wheel { dx, dy } => {
                let mut inputs = Vec::with_capacity(2);
                if dy != 0 {
                    inputs.push(mouse(0, 0, i32::from(dy) as u32, MOUSEEVENTF_WHEEL));
                }
                if dx != 0 {
                    inputs.push(mouse(0, 0, i32::from(dx) as u32, MOUSEEVENTF_HWHEEL));
                }
                send(&inputs)
            }
            InputEvent::Key {
                scancode,
                extended,
                down,
            } => {
                if down {
                    if !self.reach_own && own_window_has_focus() {
                        return Ok(());
                    }
                    self.keys.insert((scancode, extended));
                } else if !self.keys.remove(&(scancode, extended)) {
                    return Ok(());
                }
                send(&[key(scancode, extended, down)])
            }
            InputEvent::ReleaseAll => {
                self.release_all();
                Ok(())
            }
        }
    }

    /// Release every key and button this injector pressed.
    pub fn release_all(&mut self) {
        let mut inputs: Vec<INPUT> = self
            .keys
            .drain()
            .map(|(sc, ext)| key(sc, ext, false))
            .collect();
        inputs.extend(self.buttons.drain().map(|b| button_input(b, false)));
        if !inputs.is_empty() {
            let _ = send(&inputs);
        }
    }

    /// Normalised monitor position -> virtual-desktop pixel.
    fn pixel(&self, x: f32, y: f32) -> POINT {
        POINT {
            x: self.monitor.x + to_pixels(x, self.monitor.width),
            y: self.monitor.y + to_pixels(y, self.monitor.height),
        }
    }

    /// Normalised monitor position -> SendInput's 0..=65535 virtual-desktop space.
    #[allow(unsafe_code)]
    fn absolute(&self, x: f32, y: f32) -> (i32, i32) {
        let POINT { x: px, y: py } = self.pixel(x, y);
        // SAFETY: plain metric queries.
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
            )
        };
        let nx = ((i64::from(px - vx) * 65535) / i64::from(vw - 1)) as i32;
        let ny = ((i64::from(py - vy) * 65535) / i64::from(vh - 1)) as i32;
        (nx, ny)
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Does `hwnd`'s top-level window belong to this process?
#[allow(unsafe_code)]
fn is_ours(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: plain window queries; a stale handle just yields pid 0.
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        GetWindowThreadProcessId(if root.is_invalid() { hwnd } else { root }, Some(&mut pid));
    }
    pid == std::process::id()
}

#[allow(unsafe_code)]
fn is_own_window(p: POINT) -> bool {
    // SAFETY: plain window query.
    is_ours(unsafe { WindowFromPoint(p) })
}

#[allow(unsafe_code)]
fn cursor_on_own_window() -> bool {
    let mut p = POINT::default();
    // SAFETY: writes into a local POINT.
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    is_own_window(p)
}

#[allow(unsafe_code)]
fn own_window_has_focus() -> bool {
    // SAFETY: plain window query.
    is_ours(unsafe { GetForegroundWindow() })
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OUR_INPUT,
            },
        },
    }
}

fn move_input(dx: i32, dy: i32) -> INPUT {
    mouse(
        dx,
        dy,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

fn button_input(button: MouseButton, down: bool) -> INPUT {
    let (flags, data) = match (button, down) {
        (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
        (MouseButton::Back, false) => (MOUSEEVENTF_XUP, XBUTTON1),
        (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
        (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, XBUTTON2),
    };
    mouse(0, 0, data, flags)
}

fn key(scancode: u16, extended: bool, down: bool) -> INPUT {
    let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scancode,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OUR_INPUT,
            },
        },
    }
}

#[allow(unsafe_code)]
fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() || relayed(inputs) {
        return Ok(());
    }
    send_here(inputs)
}

#[allow(unsafe_code)]
fn send_here(inputs: &[INPUT]) -> Result<()> {
    // SAFETY: `inputs` is a valid slice of fully initialised INPUT structs.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        // Typical cause: the foreground window runs elevated (UIPI) or the
        // secure desktop (UAC prompt, lock screen) is active.
        bail!("input blocked by Windows (elevated window or secure desktop?)");
    }
    Ok(())
}

/// Takes encoded input for the administrator helper ([`inject`] there);
/// `false` when the helper is gone.
pub type Relay = Box<dyn Fn(Vec<u8>) -> bool + Send + Sync>;
static RELAY: RwLock<Option<Relay>> = RwLock::new(None);

/// Send what the [`Injector`] does through a helper that runs as
/// administrator, or (`None`) do it here again. Windows drops, without an
/// error, what an ordinary process sends to an administrator's window
/// (Task Manager, say).
pub fn set_relay(relay: Option<Relay>) {
    *RELAY.write().unwrap() = relay;
}

/// Hand `inputs` to the relay, if there is one that works.
fn relayed(inputs: &[INPUT]) -> bool {
    match RELAY.read().unwrap().as_ref() {
        None => return false,
        Some(relay) if relay(inputs.iter().flat_map(encode).collect()) => return true,
        Some(_) => {}
    }
    tracing::warn!("the administrator helper ended; input goes the ordinary way");
    set_relay(None);
    false
}

/// Bytes of one encoded input: what it is, then four numbers.
pub const RECORD: usize = 17;

#[allow(unsafe_code)]
fn encode(i: &INPUT) -> [u8; RECORD] {
    // SAFETY: `type` says which member of the union is set; this crate makes
    // only these two kinds.
    let (kind, n) = unsafe {
        if i.r#type == INPUT_MOUSE {
            let m = i.Anonymous.mi;
            (0, [m.dx as u32, m.dy as u32, m.mouseData, m.dwFlags.0])
        } else {
            let k = i.Anonymous.ki;
            (1, [u32::from(k.wScan), k.dwFlags.0, 0, 0])
        }
    };
    let mut out = [kind; RECORD];
    for (to, n) in out[1..].as_chunks_mut().0.iter_mut().zip(n) {
        *to = n.to_le_bytes();
    }
    out
}

fn decode(b: &[u8; RECORD]) -> Option<INPUT> {
    let n = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    match b[0] {
        0 => Some(mouse(
            n(1) as i32,
            n(5) as i32,
            n(9),
            MOUSE_EVENT_FLAGS(n(13)),
        )),
        1 => {
            let flags = KEYBD_EVENT_FLAGS(n(5));
            Some(key(
                n(1) as u16,
                flags.contains(KEYEVENTF_EXTENDEDKEY),
                !flags.contains(KEYEVENTF_KEYUP),
            ))
        }
        _ => None,
    }
}

/// In the administrator helper: do what a [`Relay`] was given.
pub fn inject(record: &[u8; RECORD]) -> Result<()> {
    match decode(record) {
        Some(input) => send_here(&[input]),
        None => bail!("unknown input record"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_LEFT: u32 = 0x25;
    const VK_A: u32 = 0x41;
    const VK_MENU: u32 = 0x12;

    #[test]
    fn the_person_here_keeps_the_mouse_until_idle() {
        let ms = |n| Some(Duration::from_millis(n));
        let moved = InputEvent::MouseMove { x: 0.5, y: 0.5 };
        let click = |down| InputEvent::MouseButton {
            button: MouseButton::Left,
            down,
        };
        assert_eq!(turn(None, &moved, false), Turn::Remote);
        // However much the viewer moves, the mouse stays with the person here.
        assert_eq!(turn(ms(0), &moved, false), Turn::Local);
        assert_eq!(turn(ms(3500), &moved, false), Turn::Local);
        assert_eq!(turn(ms(4000), &moved, false), Turn::TakeBack);
        // A click asks for the control, but not in a short pause: a viewer
        // busy clicking would get it back every time.
        assert_eq!(turn(ms(900), &click(true), false), Turn::Local);
        assert_eq!(turn(ms(2000), &click(true), false), Turn::TakeBack);
        // A wheel turn does not, nor does a key that is merely still held.
        let wheel = InputEvent::Wheel { dx: 0, dy: 120 };
        assert_eq!(turn(ms(2000), &wheel, false), Turn::Local);
        let key = InputEvent::Key {
            scancode: 0x11,
            extended: false,
            down: true,
        };
        assert_eq!(turn(ms(2000), &key, true), Turn::Local);
        assert_eq!(turn(ms(2000), &key, false), Turn::TakeBack);
    }

    #[test]
    fn relayed_input_arrives_unchanged() {
        for input in [
            move_input(65535, 12),
            button_input(MouseButton::Forward, true),
            mouse(0, 0, (-120i32) as u32, MOUSEEVENTF_WHEEL),
            key(0x5B, true, true),
            key(0x1E, false, false),
        ] {
            let bytes = encode(&input);
            assert_eq!(encode(&decode(&bytes).unwrap()), bytes);
        }
        assert!(decode(&[9; RECORD]).is_none());
    }

    #[test]
    fn a_mouse_kept_on_the_other_monitor_is_apart() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let game = rect(0, 0, 1920, 1080);
        assert!(apart(&game, &rect(1920, 0, 3840, 1080)));
        assert!(!apart(&game, &rect(1800, 0, 3000, 1080)));
        assert!(!apart(&game, &game));
    }

    #[test]
    fn a_program_with_our_rights_does_not_outrank_us() {
        assert!(!outranks_us(std::process::id()));
        // No such process: unknown, so nothing to warn about.
        assert!(!outranks_us(u32::MAX));
    }

    #[test]
    fn windows_key_and_its_shortcuts_are_taken() {
        let mut s = GrabState::default();
        // Win, Left (Win+Left), Left up, Win up: all go to the other side.
        assert!(s.on_key(VK_LWIN, false, true, false, false));
        assert!(s.on_key(VK_LEFT, false, true, false, false));
        assert!(s.on_key(VK_LEFT, true, true, false, false));
        assert!(s.on_key(VK_LWIN, true, true, false, false));
        // Win released: plain keys are the viewer window's again.
        assert!(!s.on_key(VK_LEFT, false, true, false, false));
        assert!(!s.on_key(VK_A, false, true, false, false));
    }

    #[test]
    fn alt_tab_and_ctrl_esc_are_taken_plain_keys_are_not() {
        let mut s = GrabState::default();
        assert!(!s.on_key(VK_MENU, false, true, true, false));
        assert!(s.on_key(VK_TAB, false, true, true, false));
        assert!(s.on_key(VK_TAB, true, true, true, false));
        assert!(!s.on_key(VK_TAB, false, true, false, false));
        assert!(s.on_key(VK_ESCAPE, false, true, false, true));
        assert!(s.on_key(VK_ESCAPE, true, true, false, false));
        assert!(!s.on_key(VK_ESCAPE, false, true, false, false));
    }

    #[test]
    fn nothing_is_taken_while_the_viewer_is_not_in_front() {
        let mut s = GrabState::default();
        assert!(!s.on_key(VK_LWIN, false, false, false, false));
        assert!(!s.on_key(VK_LEFT, false, false, false, false));
        assert!(!s.on_key(VK_LWIN, true, false, false, false));
    }

    #[test]
    fn a_taken_key_is_released_on_the_other_side_even_after_focus_moves() {
        let mut s = GrabState::default();
        assert!(s.on_key(VK_LWIN, false, true, false, false));
        // The viewer lost focus while Win was down: its release still goes
        // out, so nothing stays pressed over there or appears here.
        assert!(s.on_key(VK_LWIN, true, false, false, false));
        assert!(s.wins.is_empty() && s.taken.is_empty());
    }
}
