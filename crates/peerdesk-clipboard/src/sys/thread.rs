//! The clipboard thread: a hidden window that hears about clipboard changes and
//! owns the data object we put there. Everything that touches the clipboard
//! happens on this one thread, because OLE ties a clipboard owner to the thread
//! (and its message loop) that set it.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, S_OK, WPARAM},
        System::{
            Com::IDataObject,
            DataExchange::{
                AddClipboardFormatListener, GetClipboardSequenceNumber,
                RemoveClipboardFormatListener,
            },
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleSetClipboard, OleUninitialize},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            HWND_MESSAGE, KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer,
            TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLIPBOARDUPDATE, WM_TIMER,
            WNDCLASSW,
        },
    },
    core::{HRESULT, Interface, PCWSTR, w},
};

use super::{
    offer::{self, OfferShared},
    picture, sharer, watch,
};
use crate::{Events, PictureLimits, Pixels, RemoteFile};

/// How long a caller waits for the clipboard thread before giving up. The thread
/// can be busy for a moment while another program holds the clipboard.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

const CLASS_NAME: PCWSTR = w!("PeerDeskClipboardWindow");

enum Command {
    Offer {
        id: u64,
        files: Vec<RemoteFile>,
        cut: bool,
        reply: mpsc::Sender<Result<()>>,
    },
    Withdraw {
        reply: mpsc::Sender<()>,
    },
    Clear {
        reply: mpsc::Sender<()>,
    },
    WatchPictures {
        limits: PictureLimits,
        reply: mpsc::Sender<()>,
    },
    SetPicture {
        png: Vec<u8>,
        pixels: Pixels,
        reply: mpsc::Sender<Result<()>>,
    },
    Stop,
}

/// What other threads share with the clipboard thread.
struct Shared {
    /// The hidden window, as an integer so this can be shared between threads.
    hwnd: AtomicIsize,
    queue: Mutex<VecDeque<Command>>,
}

/// Handle to the clipboard thread.
pub(crate) struct Handle {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Handle {
    pub(crate) fn start(events: Arc<dyn Events>) -> Result<Self> {
        let shared = Arc::new(Shared {
            hwnd: AtomicIsize::new(0),
            queue: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("peerdesk-clipboard".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || run(events, shared, ready_tx)
            })
            .context("cannot start the clipboard thread")?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                bail!("the clipboard thread stopped while starting")
            }
        }
    }

    pub(crate) fn offer(&self, id: u64, files: Vec<RemoteFile>, cut: bool) -> Result<()> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Offer {
            id,
            files,
            cut,
            reply,
        })?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| anyhow!("the clipboard thread did not answer"))?
    }

    pub(crate) fn withdraw(&self) {
        let (reply, answer) = mpsc::channel();
        if self.send(Command::Withdraw { reply }).is_ok() {
            let _ = answer.recv_timeout(REPLY_TIMEOUT);
        }
    }

    pub(crate) fn clear(&self) {
        let (reply, answer) = mpsc::channel();
        if self.send(Command::Clear { reply }).is_ok() {
            let _ = answer.recv_timeout(REPLY_TIMEOUT);
        }
    }

    pub(crate) fn watch_pictures(&self, limits: PictureLimits) {
        let (reply, answer) = mpsc::channel();
        if self.send(Command::WatchPictures { limits, reply }).is_ok() {
            let _ = answer.recv_timeout(REPLY_TIMEOUT);
        }
    }

    pub(crate) fn set_picture(&self, png: Vec<u8>, pixels: Pixels) -> Result<()> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SetPicture { png, pixels, reply })?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| anyhow!("the clipboard thread did not answer"))?
    }

    /// Queue a command and wake the thread's message loop.
    #[allow(unsafe_code)]
    fn send(&self, command: Command) -> Result<()> {
        self.shared.queue.lock().unwrap().push_back(command);
        let hwnd = HWND(self.shared.hwnd.load(Ordering::SeqCst) as *mut c_void);
        // SAFETY: plain Win32 call; the window may be gone, which is reported as an error.
        unsafe { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) }
            .context("the clipboard thread is gone")
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The offer currently on the clipboard.
struct Current {
    object: IDataObject,
    offer: Arc<OfferShared>,
    /// What lies at the top of it: the files and folders the peer copied.
    names: Vec<String>,
    /// How often it may still be put back after [`State::put_back`].
    put_backs: Cell<u32>,
}

/// Enough for a program that writes twice, too few for an endless fight.
const PUT_BACKS: u32 = 5;

/// State of the clipboard thread, reached from the window procedure.
struct State {
    hwnd: HWND,
    events: Arc<dyn Events>,
    shared: Arc<Shared>,
    current: RefCell<Option<Current>>,
    /// Earlier offers a paste still takes content from.
    retired: RefCell<Vec<Weak<OfferShared>>>,
    /// The clipboard change that was last looked at, so one copy is reported once.
    last_sequence: Cell<u32>,
    /// Looks still to come at a change that could not be read, because another
    /// program had the clipboard open.
    looks_left: Cell<u32>,
    /// Set once pictures are to be reported.
    pictures: Cell<Option<PictureLimits>>,
}

enum PutBack {
    Done,
    /// The clipboard was busy.
    Later,
    /// Something else was copied, or it was put back too often.
    No,
}

/// The timer for looking again at a clipboard that was busy.
const LOOK_AGAIN: usize = 1;
const LOOK_AGAIN_MS: u32 = 250;
/// About five seconds of looking.
const LOOKS: u32 = 20;

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn state() -> Option<Rc<State>> {
    STATE.with(|s| s.borrow().clone())
}

/// Balances `OleInitialize`.
struct OleGuard;

impl OleGuard {
    #[allow(unsafe_code)]
    fn new() -> Result<Self> {
        // SAFETY: plain call; undone by `drop` on this same thread.
        unsafe { OleInitialize(None) }.context("OleInitialize failed")?;
        Ok(Self)
    }
}

impl Drop for OleGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: balances the successful OleInitialize in `new`.
        unsafe { OleUninitialize() };
    }
}

/// Body of the clipboard thread.
#[allow(unsafe_code)]
fn run(events: Arc<dyn Events>, shared: Arc<Shared>, ready: mpsc::Sender<Result<()>>) {
    let _ole = match OleGuard::new() {
        Ok(guard) => guard,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let hwnd = match create_window() {
        Ok(hwnd) => hwnd,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // SAFETY: `hwnd` is the window we just made, on this thread.
    if let Err(e) = unsafe { AddClipboardFormatListener(hwnd) } {
        // SAFETY: as above.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = ready.send(Err(anyhow!(e).context("cannot watch the clipboard")));
        return;
    }
    shared.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
    let state = Rc::new(State {
        hwnd,
        events,
        shared,
        current: RefCell::new(None),
        retired: RefCell::new(Vec::new()),
        // Whatever is on the clipboard right now was not copied while we watched.
        // SAFETY: plain Win32 call.
        last_sequence: Cell::new(unsafe { GetClipboardSequenceNumber() }),
        looks_left: Cell::new(0),
        pictures: Cell::new(None),
    });
    STATE.with(|s| *s.borrow_mut() = Some(Rc::clone(&state)));
    let _ = ready.send(Ok(()));

    // SAFETY: an ordinary message loop on the thread that owns the window.
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Leave the clipboard clean, then tear down in the reverse order of setup. The
    // data object must be released before OLE is shut down.
    state.clear_current();
    STATE.with(|s| *s.borrow_mut() = None);
    // SAFETY: the window is ours and still alive.
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
    }
    drop(state);
}

#[allow(unsafe_code)]
fn create_window() -> Result<HWND> {
    // SAFETY: plain Win32 calls; the class and window procedure live for the whole process.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            let error = windows::core::Error::from_thread();
            // A second `ClipFiles` finds the class from the first one.
            if error.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(anyhow!(error).context("cannot register the clipboard window"));
            }
        }
        // A message-only window: never shown, only receives messages.
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .context("cannot create the clipboard window")
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled = match msg {
        WM_CLIPBOARDUPDATE => state().map(|s| {
            s.looks_left.set(LOOKS);
            s.on_clipboard_update();
        }),
        WM_TIMER if wparam.0 == LOOK_AGAIN => state().map(|s| s.on_clipboard_update()),
        WM_APP => state().map(|s| s.run_commands()),
        _ => None,
    };
    if handled.is_some() {
        return LRESULT(0);
    }
    // SAFETY: forwarding the message we were given.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Is `object` still what the clipboard holds? `OleIsCurrentClipboard` answers S_OK
/// for yes and S_FALSE for no; the `windows` wrapper turns both into `Ok`, so the
/// raw call is made here.
#[allow(unsafe_code)]
fn is_current(object: &IDataObject) -> bool {
    windows::core::link!("ole32.dll" "system" fn OleIsCurrentClipboard(pdataobj: *mut c_void) -> HRESULT);
    // SAFETY: `object` is a live COM object.
    unsafe { OleIsCurrentClipboard(object.as_raw()) == S_OK }
}

/// How often, and how long apart, to try when another program holds the clipboard
/// (clipboard history and managers do so for a moment after every change).
const SET_TRIES: u32 = 10;
const SET_PAUSE: Duration = Duration::from_millis(30);

#[allow(unsafe_code)]
fn set_clipboard(object: Option<&IDataObject>) -> windows::core::Result<()> {
    let mut attempt = 1;
    loop {
        // SAFETY: plain call on the clipboard thread, which owns the OLE clipboard.
        match unsafe { OleSetClipboard(object) } {
            Err(e) if attempt >= SET_TRIES => return Err(e),
            Err(_) => {
                attempt += 1;
                thread::sleep(SET_PAUSE);
            }
            Ok(()) => return Ok(()),
        }
    }
}

impl State {
    fn on_clipboard_update(&self) {
        // A callback that panics must not unwind through the window procedure.
        let result = catch_unwind(AssertUnwindSafe(|| self.check_clipboard()));
        if result.is_err() {
            tracing::error!("clipboard update handler panicked");
        }
    }

    /// Look again a little later, for as long as looks are left.
    #[allow(unsafe_code)]
    fn look_again(&self) {
        let left = self.looks_left.get();
        if left == 0 {
            tracing::warn!("the clipboard stayed busy; this copy is not shared");
            return;
        }
        self.looks_left.set(left - 1);
        // SAFETY: our own window, on its own thread; the timer ends with it.
        unsafe { SetTimer(Some(self.hwnd), LOOK_AGAIN, LOOK_AGAIN_MS, None) };
    }

    /// Another program that shares the clipboard took the place of our files. If
    /// it did so with the same copy (as files of its own, or as their path), ours
    /// go back: they are the ones that can be pasted here.
    fn put_back(&self, object: &IDataObject) -> PutBack {
        let (names, left) = match self.current.borrow().as_ref() {
            Some(c) if c.object == *object => (c.names.clone(), c.put_backs.get()),
            _ => return PutBack::No,
        };
        if left == 0 {
            return PutBack::No;
        }
        if !watch::holds_files() {
            match watch::read_text(self.hwnd) {
                Ok(Some(text)) if names.iter().any(|n| text.contains(n.as_str())) => {}
                Ok(_) => return PutBack::No,
                Err(()) => return PutBack::Later,
            }
        }
        if let Err(e) = set_clipboard(Some(object)) {
            tracing::debug!("cannot put the peer's files back: {e}");
            return PutBack::Later;
        }
        if let Some(c) = self.current.borrow().as_ref() {
            c.put_backs.set(left - 1);
            c.offer.placed();
        }
        tracing::info!("another program replaced the peer's files on the clipboard; put back");
        PutBack::Done
    }

    fn check_clipboard(&self) {
        // One look per timer; `look_again` sets the next.
        // SAFETY: plain Win32 call on our own window.
        #[allow(unsafe_code)]
        let _ = unsafe { KillTimer(Some(self.hwnd), LOOK_AGAIN) };
        // Asked without holding the borrow: these are COM calls, and other
        // messages may be handled in between.
        let object = self.current.borrow().as_ref().map(|c| c.object.clone());
        if let Some(object) = object {
            if is_current(&object) {
                return;
            }
            if sharer::filled_by_sharer() {
                match self.put_back(&object) {
                    PutBack::Done => return,
                    PutBack::Later if self.looks_left.get() > 0 => return self.look_again(),
                    PutBack::Later | PutBack::No => {}
                }
            }
            // Somebody else copied something; our files are no longer on the clipboard.
            let gone = self.current.borrow_mut().take_if(|c| c.object == object);
            if let Some(gone) = gone {
                self.retire(&gone);
            }
        }
        // SAFETY: plain Win32 call.
        #[allow(unsafe_code)]
        let sequence = unsafe { GetClipboardSequenceNumber() };
        if sequence == self.last_sequence.get() {
            return;
        }
        // Nobody copied this here: the peer may well have, and it would get its own
        // files back as if they were ours.
        if sharer::filled_by_sharer() {
            self.last_sequence.set(sequence);
            tracing::debug!("another program's shared clipboard is not sent on");
            return;
        }
        match watch::read_copied(self.hwnd) {
            watch::Read::Files(copied) => {
                self.last_sequence.set(sequence);
                self.events.copied(copied);
            }
            watch::Read::NoFiles => {
                self.last_sequence.set(sequence);
                self.events.replaced();
                self.check_picture();
            }
            // Clipboard managers and the like open it at every change too.
            watch::Read::Busy => self.look_again(),
        }
    }

    fn run_commands(&self) {
        loop {
            let command = self.shared.queue.lock().unwrap().pop_front();
            let Some(command) = command else { break };
            match command {
                Command::Offer {
                    id,
                    files,
                    cut,
                    reply,
                } => {
                    let _ = reply.send(self.offer(id, files, cut));
                }
                Command::Withdraw { reply } => {
                    self.withdraw_current();
                    let _ = reply.send(());
                }
                Command::Clear { reply } => {
                    self.clear_current();
                    let _ = reply.send(());
                }
                Command::WatchPictures { limits, reply } => {
                    self.pictures.set(Some(limits));
                    let _ = reply.send(());
                }
                Command::SetPicture { png, pixels, reply } => {
                    let _ = reply.send(self.set_picture(&png, &pixels));
                }
                Command::Stop => {
                    self.clear_current();
                    // SAFETY: plain Win32 call; ends the message loop.
                    #[allow(unsafe_code)]
                    unsafe {
                        PostQuitMessage(0);
                    }
                }
            }
        }
    }

    /// Report the picture on the clipboard, if pictures are watched and there is one.
    fn check_picture(&self) {
        let Some(limits) = self.pictures.get() else {
            return;
        };
        match picture::read_picture(self.hwnd, limits) {
            picture::Read::Picture(found) => self.events.picture(found),
            picture::Read::TooBig => self.events.picture_too_big(),
            // Nothing to report, or not readable: the next change will be looked at.
            picture::Read::Nothing | picture::Read::Busy => {}
        }
    }

    /// Put a picture on the clipboard in place of whatever is there.
    fn set_picture(&self, png: &[u8], pixels: &Pixels) -> Result<()> {
        self.withdraw_current();
        let result = picture::write_picture(self.hwnd, png, pixels);
        // Our own change, not a copy by somebody else.
        // SAFETY: plain Win32 call.
        #[allow(unsafe_code)]
        self.last_sequence
            .set(unsafe { GetClipboardSequenceNumber() });
        result
    }

    /// Put a new offer on the clipboard in place of the old one.
    fn offer(&self, id: u64, files: Vec<RemoteFile>, cut: bool) -> Result<()> {
        let old = self.current.borrow_mut().take();
        if let Some(old) = &old {
            self.retire(old);
        }
        let put =
            offer::create(id, &files, cut, Arc::clone(&self.events)).and_then(|(object, offer)| {
                set_clipboard(Some(&object)).context("cannot put the files on the clipboard")?;
                let names = offer.tops().map(str::to_owned).collect();
                Ok(Current {
                    object,
                    offer,
                    names,
                    put_backs: Cell::new(PUT_BACKS),
                })
            });
        match put {
            Ok(current) => {
                *self.current.borrow_mut() = Some(current);
                Ok(())
            }
            Err(e) => {
                // The old files are not offered any more, so do not leave them sitting there.
                if old.as_ref().is_some_and(|old| is_current(&old.object)) {
                    let _ = set_clipboard(None);
                    // Our own change, not a replacement by somebody else.
                    // SAFETY: plain Win32 call.
                    #[allow(unsafe_code)]
                    self.last_sequence
                        .set(unsafe { GetClipboardSequenceNumber() });
                }
                Err(e)
            }
        }
    }

    /// Something newer took the place of `offer`: a paste under way goes on, and
    /// is remembered for [`Self::clear_current`].
    fn retire(&self, old: &Current) {
        let mut retired = self.retired.borrow_mut();
        retired.retain(|r| r.strong_count() > 0);
        if old.offer.retire() {
            retired.push(Arc::downgrade(&old.offer));
        }
    }

    /// Take our files off the clipboard if they are still there, and make every
    /// paste that waits for content fail, of earlier offers too.
    fn clear_current(&self) {
        let retired = self.retired.take();
        for offer in retired.iter().filter_map(Weak::upgrade) {
            offer.cancel();
        }
        if let Some(offer) = self.withdraw_current() {
            offer.cancel();
        }
    }

    /// Take our files off the clipboard if they are still there. A paste under
    /// way goes on.
    fn withdraw_current(&self) -> Option<Arc<OfferShared>> {
        let current = self.current.borrow_mut().take()?;
        self.retire(&current);
        if is_current(&current.object) {
            let _ = set_clipboard(None);
            // Our own change: not a replacement somebody else made.
            // SAFETY: plain Win32 call.
            #[allow(unsafe_code)]
            self.last_sequence
                .set(unsafe { GetClipboardSequenceNumber() });
        }
        Some(current.offer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use windows::Win32::System::{
        DataExchange::IsClipboardFormatAvailable,
        Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, OleGetClipboard, OleInitialize, OleUninitialize},
    };

    use super::*;
    use crate::ClipFiles;
    use crate::{
        sys::{
            offer::Formats,
            testpaste::{self, read_stream},
        },
        testutil::{FakeEvents, TempDir},
    };

    /// The real clipboard is shared by the whole machine, so these tests take turns.
    static CLIPBOARD: Mutex<()> = Mutex::new(());

    fn lock_clipboard() -> std::sync::MutexGuard<'static, ()> {
        CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn remote_files() -> Vec<RemoteFile> {
        vec![
            RemoteFile {
                name: "one.txt".into(),
                size: 3,
            },
            RemoteFile {
                name: "two.bin".into(),
                size: 4,
            },
            RemoteFile {
                name: "folder/three.txt".into(),
                size: 5,
            },
        ]
    }

    fn folder_with_files() -> TempDir {
        let dir = TempDir::new();
        dir.write("one.txt", b"one");
        dir.write("two.bin", &[9, 8, 7, 6]);
        dir.write("folder/three.txt", b"three");
        dir
    }

    /// Our descriptor is on the clipboard (from any program's point of view).
    #[allow(unsafe_code)]
    fn descriptor_on_clipboard() -> bool {
        let format = u32::from(Formats::get().descriptor);
        // SAFETY: plain Win32 call.
        unsafe { IsClipboardFormatAvailable(format) }.is_ok()
    }

    /// Paste like Explorer would, on a thread of its own with its own COM apartment:
    /// returns `(name, bytes)` for every file, folders skipped, and the drop effect.
    #[allow(unsafe_code)]
    fn paste_like_explorer(finish_as_move: bool) -> (Vec<(String, Vec<u8>)>, u32) {
        thread::spawn(move || {
            // SAFETY: balanced below; every COM object is dropped before the uninitialise.
            unsafe { OleInitialize(None).unwrap() };
            let (files, effect) = {
                let data = unsafe { OleGetClipboard() }.expect("our files are on the clipboard");
                let f = Formats::get();
                let effect_bytes = testpaste::get_bytes(&data, f.drop_effect).unwrap();
                let effect = u32::from_le_bytes(effect_bytes.try_into().unwrap());
                let descriptor = testpaste::get_bytes(&data, f.descriptor).unwrap();
                let mut files = Vec::new();
                for (index, (name, _size, is_dir)) in testpaste::parse_descriptor(&descriptor)
                    .into_iter()
                    .enumerate()
                {
                    if is_dir {
                        continue;
                    }
                    let stream = testpaste::get_contents(&data, index as i32).unwrap();
                    files.push((name, read_stream(&stream)));
                }
                if finish_as_move {
                    testpaste::set_dword(&data, f.paste_succeeded, DROPEFFECT_MOVE.0);
                }
                (files, effect)
            };
            // SAFETY: balances OleInitialize above.
            unsafe { OleUninitialize() };
            (files, effect)
        })
        .join()
        .unwrap()
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_round_trip() {
        let _turn = lock_clipboard();
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.offer(11, remote_files(), false).unwrap();
        assert!(descriptor_on_clipboard());

        let (files, effect) = paste_like_explorer(false);
        assert_eq!(effect, DROPEFFECT_COPY.0);
        assert_eq!(
            files,
            vec![
                ("one.txt".to_owned(), b"one".to_vec()),
                ("two.bin".to_owned(), vec![9, 8, 7, 6]),
                ("folder\\three.txt".to_owned(), b"three".to_vec()),
            ]
        );
        // A second paste does not fetch again.
        assert_eq!(paste_like_explorer(false).0.len(), 3);
        assert_eq!(events.fetch_count(), 1);
        // Files we put there ourselves are not reported as copied.
        assert!(events.copied.lock().unwrap().is_empty());

        clip.clear();
        assert!(!descriptor_on_clipboard());
        drop(clip);
        assert!(!descriptor_on_clipboard());
    }

    /// A clipboard manager that keeps the clipboard open right after a copy
    /// must not make the copy go unnoticed.
    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_copy_is_seen_after_another_program_held_the_clipboard() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let _clip = ClipFiles::start(events.clone()).unwrap();
        let path = std::path::PathBuf::from("C:\\copied while busy.txt");
        assert!(!crate::holds_files());
        put_files(&path);
        assert!(crate::holds_files());
        // SAFETY: opened and closed on this thread.
        #[allow(unsafe_code)]
        unsafe {
            while OpenClipboard(None).is_err() {}
            thread::sleep(Duration::from_millis(900));
            CloseClipboard().unwrap();
        }
        assert!(wait_for(|| !events.copied.lock().unwrap().is_empty()));
        settle();
        let copied = events.copied.lock().unwrap();
        assert_eq!(copied.len(), 1, "reported once");
        assert_eq!(copied[0].paths, [path]);
    }

    /// Not a test by itself: run under the name of a clipboard sharer by
    /// [`as_sharer`], it puts files or text on the clipboard like one.
    #[test]
    #[ignore = "helper of the tests below"]
    fn sharer_process() {
        use windows::Win32::UI::WindowsAndMessaging::{PM_REMOVE, PeekMessageW};
        let (Ok(what), Ok(value)) = (
            std::env::var("PEERDESK_TEST_SHARER"),
            std::env::var("PEERDESK_TEST_VALUE"),
        ) else {
            return;
        };
        // A window of its own, so that the clipboard has an owner to ask about.
        // SAFETY: test only; the window lives as long as the process.
        #[allow(unsafe_code)]
        unsafe {
            OleInitialize(None).unwrap();
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap();
            if what == "files" {
                put_files_as(Some(window), std::path::Path::new(&value));
            } else {
                put_text_as(Some(window), &value);
            }
            for _ in 0..200 {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Fill the clipboard as another clipboard-sharing program would, and let it
    /// live on for a moment.
    fn as_sharer(dir: &TempDir, what: &str, value: &str) -> std::process::Child {
        let exe = dir.path().join("MouseWithoutBordersHelper.exe");
        if !exe.exists() {
            std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        }
        std::process::Command::new(exe)
            .args(["sharer_process", "--ignored"])
            .env("PEERDESK_TEST_SHARER", what)
            .env("PEERDESK_TEST_VALUE", value)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Not a test by itself: run under the name of some program by [`paste_as`],
    /// it pastes what is on the clipboard and writes down what it got.
    #[test]
    #[ignore = "helper of the tests below"]
    #[allow(unsafe_code)]
    fn paster_process() {
        use windows::Win32::{
            System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
            System::Ole::CF_HDROP,
            UI::Shell::{DragQueryFileW, HDROP},
        };
        let (Ok(how), Ok(out)) = (
            std::env::var("PEERDESK_TEST_PASTE"),
            std::env::var("PEERDESK_TEST_VALUE"),
        ) else {
            return;
        };
        // SAFETY: test only; everything opened is closed again below.
        let got: Vec<String> = unsafe {
            OleInitialize(None).unwrap();
            let paths = |handle| {
                let drop = HDROP(handle);
                let count = DragQueryFileW(drop, u32::MAX, None);
                (0..count)
                    .map(|i| {
                        let mut name = [0u16; 512];
                        let len = DragQueryFileW(drop, i, Some(&mut name));
                        String::from_utf16_lossy(&name[..len as usize])
                    })
                    .collect()
            };
            if how == "raw" {
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    PCWSTR::null(),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
                .unwrap();
                OpenClipboard(Some(window)).unwrap();
                let got = GetClipboardData(u32::from(CF_HDROP.0));
                let got = got.map_or(Vec::new(), |h| paths(h.0));
                CloseClipboard().unwrap();
                got
            } else {
                let data = OleGetClipboard().unwrap();
                match testpaste::get_bytes(&data, CF_HDROP.0) {
                    Ok(mut bytes) => paths(bytes.as_mut_ptr().cast()),
                    Err(_) => Vec::new(),
                }
            }
        };
        std::fs::write(out, got.join("\n")).unwrap();
    }

    /// The paths a program called `name` gets when it pastes.
    fn paste_as(tool: &TempDir, name: &str, how: &str) -> Vec<String> {
        let exe = tool.path().join(name);
        if !exe.exists() {
            std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        }
        let out = tool.path().join("got.txt");
        let _ = std::fs::remove_file(&out);
        let status = std::process::Command::new(exe)
            .args(["paster_process", "--ignored"])
            .env("PEERDESK_TEST_PASTE", how)
            .env("PEERDESK_TEST_VALUE", &out)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{name} {how}");
        let got = std::fs::read_to_string(&out).unwrap();
        got.lines().map(str::to_owned).collect()
    }

    /// Programs that only take files with a path get them, and only they do:
    /// nothing is fetched for one that merely looks.
    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_programs_get_paths_when_they_paste() {
        let _turn = lock_clipboard();
        let dir = folder_with_files();
        let tool = TempDir::new();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.offer(41, remote_files(), false).unwrap();
        thread::sleep(Duration::from_millis(1000));
        for name in ["explorer.exe", "PowerToys.MouseWithoutBorders.exe"] {
            for how in ["raw", "ole"] {
                assert!(paste_as(&tool, name, how).is_empty(), "{name} {how}");
            }
        }
        assert_eq!(events.fetch_count(), 0);
        let expected: Vec<String> = ["one.txt", "two.bin", "folder"]
            .iter()
            .map(|n| dir.path().join(n).to_string_lossy().into_owned())
            .collect();
        for how in ["raw", "ole"] {
            assert_eq!(paste_as(&tool, "chat.exe", how), expected, "{how}");
        }
        assert_eq!(events.fetch_count(), 1);
        // Our own files are never taken for a copy made here.
        assert!(!crate::holds_files());
        assert!(events.copied.lock().unwrap().is_empty());
        assert_eq!(events.replaced.load(std::sync::atomic::Ordering::SeqCst), 0);
        // Explorer still takes them its own way.
        assert_eq!(paste_like_explorer(false).0[0].1, b"one");
    }

    /// Mouse without Borders between the same two computers hands over the same
    /// copy: the peer's files stay on the clipboard, and nothing goes back to it.
    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_another_sharer_does_not_take_the_place_of_the_files() {
        let _turn = lock_clipboard();
        let dir = folder_with_files();
        let tool = TempDir::new();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let clip = ClipFiles::start(events.clone()).unwrap();
        // Before the peer's files are announced: not a copy made here.
        let mut other = as_sharer(&tool, "files", "C:\\one.txt");
        assert!(wait_for(crate::filled_by_sharer));
        settle();
        assert!(events.copied.lock().unwrap().is_empty());
        other.wait().unwrap();
        // Over the files: as files, and as the path of one.
        clip.offer(31, remote_files(), false).unwrap();
        for what in ["files", "text"] {
            let mut other = as_sharer(&tool, what, "C:\\Users\\me\\Desktop\\one.txt");
            thread::sleep(Duration::from_millis(1200));
            assert!(descriptor_on_clipboard(), "put back after {what}");
            assert!(!crate::holds_files());
            other.wait().unwrap();
        }
        let (files, _) = paste_like_explorer(false);
        assert_eq!(files[0].1, b"one");
        assert!(events.copied.lock().unwrap().is_empty());
        assert_eq!(events.replaced.load(std::sync::atomic::Ordering::SeqCst), 0);
        // A text of its own is newer than the files.
        let mut other = as_sharer(&tool, "text", "something else");
        assert!(wait_for(|| !descriptor_on_clipboard()));
        settle();
        assert!(!descriptor_on_clipboard());
        other.wait().unwrap();
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_reports_when_something_else_replaces_our_files() {
        let _turn = lock_clipboard();
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.offer(21, remote_files(), false).unwrap();
        // Our own offer and our own clearing are not replacements.
        clip.clear();
        clip.offer(22, remote_files(), false).unwrap();
        thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(events.replaced.load(std::sync::atomic::Ordering::SeqCst), 0);
        // Another program empties the clipboard (or puts text on it).
        thread::spawn(|| {
            // SAFETY: balanced below.
            #[allow(unsafe_code)]
            unsafe {
                OleInitialize(None).unwrap();
                set_clipboard(None).unwrap();
                OleUninitialize();
            }
        })
        .join()
        .unwrap();
        for _ in 0..40 {
            if events.replaced.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(events.replaced.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(clip);
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_cut_reports_the_move() {
        let _turn = lock_clipboard();
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.offer(12, remote_files(), true).unwrap();
        let (files, effect) = paste_like_explorer(true);
        assert_eq!(effect, DROPEFFECT_MOVE.0);
        assert_eq!(files.len(), 3);
        assert_eq!(events.pasted_calls(), vec![(12, true)]);
        drop(clip);
        assert!(!descriptor_on_clipboard());
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_failed_fetch_and_bad_offer() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.offer(1, remote_files(), false).unwrap();
        // The fetch fails (no folder), so the paste fails; nothing is left half done.
        let pasted = thread::spawn(|| {
            // SAFETY: balanced below.
            #[allow(unsafe_code)]
            unsafe {
                OleInitialize(None).unwrap();
                let data = OleGetClipboard().unwrap();
                let failed = testpaste::get_contents(&data, 0).is_err();
                drop(data);
                OleUninitialize();
                failed
            }
        })
        .join()
        .unwrap();
        assert!(pasted);
        // An offer of nothing showable is refused and leaves the clipboard clean.
        let bad = vec![RemoteFile {
            name: "..".into(),
            size: 0,
        }];
        assert!(clip.offer(2, bad, false).is_err());
        assert!(!descriptor_on_clipboard());
    }

    use windows::Win32::{
        Foundation::{HANDLE, HGLOBAL},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{CF_BITMAP, CF_DIB, CF_UNICODETEXT},
        },
    };

    use crate::{Picture, PictureLimits, Pixels, decode_png};

    /// Put `path` on the clipboard as copied, like another program would.
    fn put_files(path: &std::path::Path) {
        put_files_as(None, path);
    }

    fn put_text_as(owner: Option<HWND>, text: &str) {
        let bytes: Vec<u8> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        put_bytes_as(owner, u32::from(CF_UNICODETEXT.0), &bytes);
    }

    fn put_files_as(owner: Option<HWND>, path: &std::path::Path) {
        use windows::Win32::System::Ole::CF_HDROP;
        // DROPFILES: where the names start, a point, a flag, "names are UTF-16".
        let mut drop = Vec::new();
        for field in [20u32, 0, 0, 0, 1] {
            drop.extend(field.to_le_bytes());
        }
        let names = path.to_string_lossy();
        drop.extend(
            names
                .encode_utf16()
                .chain([0, 0])
                .flat_map(u16::to_le_bytes),
        );
        put_bytes_as(owner, u32::from(CF_HDROP.0), &drop);
    }

    #[allow(unsafe_code)]
    fn put_bytes_as(owner: Option<HWND>, format: u32, bytes: &[u8]) {
        // SAFETY: the block is as long as the bytes copied into it; the clipboard is
        // opened and closed here and owns the block once set.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(handle).cast(), bytes.len());
            let _ = GlobalUnlock(handle);
            assert!(wait_for(|| OpenClipboard(owner).is_ok()));
            EmptyClipboard().unwrap();
            SetClipboardData(format, Some(HANDLE(handle.0))).unwrap();
            CloseClipboard().unwrap();
        }
    }

    const LIMITS: PictureLimits = PictureLimits {
        max_png_bytes: 1 << 20,
        max_pixels: 1 << 20,
        max_side: 4096,
    };

    fn wait_for(what: impl Fn() -> bool) -> bool {
        for _ in 0..60 {
            if what() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// Settle time for "nothing must happen" checks.
    fn settle() {
        thread::sleep(Duration::from_millis(500));
    }

    /// 3x2 picture, top row first, B, G, R, A.
    fn sample_pixels(alpha: u8) -> Pixels {
        let bgra = (0..6u8)
            .flat_map(|i| [i * 10, i * 20, i * 30, alpha])
            .collect();
        Pixels {
            width: 3,
            height: 2,
            bgra,
        }
    }

    fn sample_png(pixels: &Pixels) -> Vec<u8> {
        Picture::Bgra {
            width: pixels.width,
            height: pixels.height,
            pixels: pixels.bgra.clone(),
        }
        .into_png(LIMITS)
        .unwrap()
        .bytes
    }

    /// Another program's CF_DIB: 24 bits, bottom row first, rows padded to 4 bytes.
    #[allow(unsafe_code)]
    fn put_dib24(pixels: &Pixels, with_text: bool) {
        let (w, h) = (pixels.width as usize, pixels.height as usize);
        let stride = (w * 3).div_ceil(4) * 4;
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&(w as i32).to_le_bytes());
        dib.extend_from_slice(&(h as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[0; 24]);
        for row in (0..h).rev() {
            let start = dib.len();
            for col in 0..w {
                let at = (row * w + col) * 4;
                dib.extend_from_slice(&pixels.bgra[at..at + 3]);
            }
            dib.resize(start + stride, 0);
        }
        let text: Vec<u8> = "hi\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let block = |bytes: &[u8]| -> HGLOBAL {
            // SAFETY: the block is as long as the bytes copied into it.
            unsafe {
                let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
                let ptr = GlobalLock(handle);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                let _ = GlobalUnlock(handle);
                handle
            }
        };
        let (dib, text) = (block(&dib), block(&text));
        // SAFETY: the clipboard is opened and closed here; it owns the blocks once set.
        unsafe {
            let mut opened = false;
            for _ in 0..50 {
                if OpenClipboard(None).is_ok() {
                    opened = true;
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
            assert!(opened, "cannot open the clipboard");
            EmptyClipboard().unwrap();
            SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(dib.0))).unwrap();
            if with_text {
                SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(text.0))).unwrap();
            }
            let _ = CloseClipboard();
        }
    }

    fn read_now(limits: PictureLimits) -> Option<Picture> {
        crate::read_clipboard_picture(limits).unwrap()
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_set_picture_reads_back_and_is_not_reported() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.watch_pictures(LIMITS);
        let pixels = sample_pixels(255);
        clip.set_picture(sample_png(&pixels), pixels.clone())
            .unwrap();
        settle();
        assert!(events.pictures.lock().unwrap().is_empty());
        assert_eq!(events.replaced.load(std::sync::atomic::Ordering::SeqCst), 0);
        let Some(Picture::Png(bytes)) = read_now(LIMITS) else {
            panic!("the PNG format should be there");
        };
        assert_eq!(decode_png(&bytes, LIMITS).unwrap(), pixels);
        // The device-independent formats were made, too.
        // SAFETY: plain Win32 calls.
        #[allow(unsafe_code)]
        unsafe {
            assert!(IsClipboardFormatAvailable(u32::from(CF_DIB.0)).is_ok());
            assert!(IsClipboardFormatAvailable(u32::from(CF_BITMAP.0)).is_ok());
        }
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_picture_of_another_program_is_reported() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.watch_pictures(LIMITS);
        let pixels = sample_pixels(255);
        put_dib24(&pixels, false);
        assert!(wait_for(|| !events.pictures.lock().unwrap().is_empty()));
        let got = events.pictures.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0],
            Picture::Bgra {
                width: 3,
                height: 2,
                pixels: pixels.bgra.clone(),
            }
        );
        // The same reading, as the example tool does it.
        assert_eq!(read_now(LIMITS), Some(got[0].clone()));
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_picture_beside_text_is_not_reported() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.watch_pictures(LIMITS);
        put_dib24(&sample_pixels(255), true);
        assert!(wait_for(|| events
            .replaced
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0));
        settle();
        assert!(events.pictures.lock().unwrap().is_empty());
        assert_eq!(events.too_big.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_picture_over_the_limits_is_reported_as_too_big() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        clip.watch_pictures(PictureLimits {
            max_pixels: 5,
            ..LIMITS
        });
        put_dib24(&sample_pixels(255), false);
        assert!(wait_for(|| events
            .too_big
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0));
        settle();
        assert_eq!(events.too_big.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(events.pictures.lock().unwrap().is_empty());
    }

    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_pictures_are_not_reported_before_watching() {
        let _turn = lock_clipboard();
        let events = Arc::new(FakeEvents::default());
        let clip = ClipFiles::start(events.clone()).unwrap();
        put_dib24(&sample_pixels(255), false);
        assert!(wait_for(|| events
            .replaced
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0));
        settle();
        assert!(events.pictures.lock().unwrap().is_empty());
        assert_eq!(events.too_big.load(std::sync::atomic::Ordering::SeqCst), 0);
        drop(clip);
    }
}
