use std::{
    collections::HashSet,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use peerdesk_proto::{InputEvent, MouseButton};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS,
            MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
            MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
            MOUSEEVENTF_XUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetMessageW,
            GetSystemMetrics, GetWindowThreadProcessId, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
            LLMHF_INJECTED, MONITORINFOF_PRIMARY, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
            SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
            WindowFromPoint,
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
#[allow(unsafe_code)]
pub fn monitor_rect(index: usize) -> Result<MonitorRect> {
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
    let rect = if index == 0 {
        found.list.iter().find(|(_, primary)| *primary)
    } else {
        found.list.get(index - 1)
    };
    let Some((r, _)) = rect else {
        bail!("monitor {index} not found");
    };
    Ok(MonitorRect {
        x: r.left,
        y: r.top,
        width: (r.right - r.left).max(1) as u32,
        height: (r.bottom - r.top).max(1) as u32,
    })
}

/// How long the local mouse and keyboard must be idle before remote input resumes.
pub const LOCAL_PRIORITY: Duration = Duration::from_millis(1500);

/// Milliseconds since [`epoch`] of the last mouse or keyboard event made by a
/// person at this computer (not injected); 0 = none yet.
static LAST_LOCAL_INPUT: AtomicU64 = AtomicU64::new(0);

fn note_local_input() {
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
    let last = LAST_LOCAL_INPUT.load(Ordering::Relaxed);
    last != 0 && epoch().elapsed().as_millis() as u64 - last < LOCAL_PRIORITY.as_millis() as u64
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
                    let module = GetModuleHandleW(None).ok();
                    let hinstance = module.map(Into::into);
                    let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), hinstance, 0);
                    // The keyboard is a bonus: without it, the mouse still counts.
                    let key_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), hinstance, 0);
                    let _ = tx.send(mouse_hook.is_ok().then(|| GetCurrentThreadId()));
                    let Ok(mouse_hook) = mouse_hook else { return };
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
                    let _ = UnhookWindowsHookEx(mouse_hook);
                    if let Ok(k) = key_hook {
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

/// Applies remote input to this machine. Releases everything it pressed when dropped,
/// so a disconnect can never leave a key or mouse button stuck.
///
/// Remote input never reaches this process's own windows: the person being
/// helped must stay in charge of PeerDesk itself (permissions, disconnect).
/// Clicks and wheel over our window and keys while it has focus are dropped,
/// and a drag cannot be carried onto it (no dropping files to send them away).
pub struct Injector {
    monitor: MonitorRect,
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<MouseButton>,
}

impl Injector {
    /// `monitor`: 1-based index of the shared monitor, 0 = primary.
    pub fn new(monitor: usize) -> Result<Self> {
        Ok(Self {
            monitor: monitor_rect(monitor)?,
            keys: HashSet::new(),
            buttons: HashSet::new(),
        })
    }

    pub fn monitor(&self) -> MonitorRect {
        self.monitor
    }

    pub fn apply(&mut self, ev: InputEvent) -> Result<()> {
        // The person at this computer comes first: while they use the mouse or
        // keyboard, remote input waits (only releases of what we hold get through).
        if local_input_active() {
            let release = matches!(
                ev,
                InputEvent::MouseButton { down: false, .. }
                    | InputEvent::Key { down: false, .. }
                    | InputEvent::ReleaseAll
            );
            if !release {
                self.release_all();
                return Ok(());
            }
        }
        match ev {
            InputEvent::MouseMove { x, y } => {
                if !self.buttons.is_empty() && is_own_window(self.pixel(x, y)) {
                    return Ok(());
                }
                let (dx, dy) = self.absolute(x, y);
                send(&[mouse(
                    dx,
                    dy,
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                )])
            }
            InputEvent::MouseButton { button, down } => {
                if down {
                    if cursor_on_own_window() {
                        return Ok(());
                    }
                    self.buttons.insert(button);
                } else if !self.buttons.remove(&button) {
                    // Never pressed by us (it was dropped): nothing to release.
                    return Ok(());
                }
                send(&[button_input(button, down)])
            }
            InputEvent::Wheel { .. } if cursor_on_own_window() => Ok(()),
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
                    if own_window_has_focus() {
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
                dwExtraInfo: 0,
            },
        },
    }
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
                dwExtraInfo: 0,
            },
        },
    }
}

#[allow(unsafe_code)]
fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` is a valid slice of fully initialised INPUT structs.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        // Typical cause: the foreground window runs elevated (UIPI) or the
        // secure desktop (UAC prompt, lock screen) is active.
        bail!("input blocked by Windows (elevated window or secure desktop?)");
    }
    Ok(())
}
