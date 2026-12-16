use std::{
    collections::HashSet,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicIsize, AtomicU64, Ordering},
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
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
            KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
            MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
            MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
            MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetMessageW,
            GetSystemMetrics, GetWindowThreadProcessId, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN,
            LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, LLMHF_INJECTED, MONITORINFOF_PRIMARY, MSG,
            MSLLHOOKSTRUCT, PostThreadMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT, WindowFromPoint,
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

/// Tag on every event this crate injects (`dwExtraInfo`), so our own hooks
/// can tell it apart from keys injected by other software. Keys can arrive
/// marked as injected even when a person types them: through another remote
/// desktop tool, an on-screen keyboard or key remapping software.
const OUR_INPUT: usize = 0x5044_4B31; // "PDK1"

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
                    // SAFETY: plain queries about the window in front.
                    let active = target != 0
                        && unsafe {
                            let front = GetForegroundWindow();
                            !front.is_invalid() && GetAncestor(front, GA_ROOT).0 as isize == target
                        };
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
                    let hook = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(keyboard),
                        module.map(Into::into),
                        0,
                    );
                    let _ = tx.send(hook.is_ok().then(|| GetCurrentThreadId()));
                    let Ok(hook) = hook else { return };
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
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
/// The one exception is a viewer the user lets in to use PeerDesk too
/// ([`Injector::set_reach_own_windows`]).
pub struct Injector {
    index: usize,
    monitor: MonitorRect,
    /// When `monitor` was last read: monitors move (a laptop lid closed
    /// makes another one the main screen, resolution changes).
    read_at: Instant,
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<MouseButton>,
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
            reach_own: false,
        })
    }

    /// Let remote input reach PeerDesk's own windows (`true`), or keep it
    /// away from them as usual.
    pub fn set_reach_own_windows(&mut self, on: bool) {
        self.reach_own = on;
    }

    fn on_own_window(&self, p: POINT) -> bool {
        !self.reach_own && is_own_window(p)
    }

    fn cursor_on_own_window(&self) -> bool {
        !self.reach_own && cursor_on_own_window()
    }

    fn own_window_has_focus(&self) -> bool {
        !self.reach_own && own_window_has_focus()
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
                if !self.buttons.is_empty() && self.on_own_window(self.pixel(x, y)) {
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
                    if self.cursor_on_own_window() {
                        return Ok(());
                    }
                    self.buttons.insert(button);
                } else if !self.buttons.remove(&button) {
                    // Never pressed by us (it was dropped): nothing to release.
                    return Ok(());
                }
                send(&[button_input(button, down)])
            }
            InputEvent::Wheel { .. } if self.cursor_on_own_window() => Ok(()),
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
                    if self.own_window_has_focus() {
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

#[cfg(test)]
mod tests {
    use super::*;

    const VK_LEFT: u32 = 0x25;
    const VK_A: u32 = 0x41;
    const VK_MENU: u32 = 0x12;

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
