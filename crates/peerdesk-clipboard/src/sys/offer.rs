//! The COM data object that puts the other side's files on the clipboard as
//! virtual files: names and sizes are known at once, the content is fetched
//! the first time somebody asks for it.
//!
//! Explorer takes virtual files, but browsers, chat programs and many others
//! only take files that have a path. For them the object also lists `CF_HDROP`:
//! asked for it, it fetches the files and answers with their paths.

use std::{
    ffi::c_void,
    mem::{ManuallyDrop, size_of},
    os::windows::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, DATA_S_SAMEFORMATETC, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX,
            DV_E_TYMED, E_FAIL, E_INVALIDARG, E_NOTIMPL, GlobalFree, HANDLE, HGLOBAL,
            OLE_E_ADVISENOTSUPPORTED, S_OK, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
        System::{
            Com::{
                COWAIT_DISPATCH_CALLS, COWAIT_DISPATCH_WINDOW_MESSAGES, CoWaitForMultipleHandles,
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IBindCtx, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IStream, STGM_READ,
                STGM_SHARE_DENY_NONE, STGMEDIUM, TYMED_HGLOBAL, TYMED_ISTREAM,
            },
            DataExchange::{GetClipboardFormatNameW, RegisterClipboardFormatW},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE, ReleaseStgMedium},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
        },
        UI::Shell::{
            FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FILEDESCRIPTORW,
            IDataObjectAsyncCapability_Impl, SHCreateStdEnumFmtEtc, SHCreateStreamOnFileEx,
        },
    },
    core::{BOOL, Error, HRESULT, HSTRING, PCWSTR, Ref, Result, w},
};

use crate::{
    Events, RemoteFile,
    layout::{Entry, layout, tops},
    sys::sharer,
};

/// Programs that watch the clipboard ask for the paths the moment it changes, and
/// an answer would fetch files nobody pastes. No person is this quick.
const NOT_A_PASTE: Duration = Duration::from_millis(700);

/// The program that asks for the paths stands still until it has them. After this
/// long it gets none; the files keep coming, for the next paste.
const PATHS_WAIT: Duration = Duration::from_secs(20);

/// The clipboard format ids this object deals in.
pub(crate) struct Formats {
    pub descriptor: u16,
    pub contents: u16,
    pub drop_effect: u16,
    pub paste_succeeded: u16,
    pub performed_drop_effect: u16,
    /// Says that the files on the clipboard are the peer's, not copied here.
    pub from_peer: u16,
}

impl Formats {
    pub(crate) fn get() -> &'static Formats {
        static FORMATS: OnceLock<Formats> = OnceLock::new();
        FORMATS.get_or_init(|| Formats {
            descriptor: register(w!("FileGroupDescriptorW")),
            contents: register(w!("FileContents")),
            drop_effect: register(w!("Preferred DropEffect")),
            paste_succeeded: register(w!("Paste Succeeded")),
            performed_drop_effect: register(w!("Performed DropEffect")),
            from_peer: register(w!("PeerDesk Files From Peer")),
        })
    }
}

#[allow(unsafe_code)]
fn register(name: PCWSTR) -> u16 {
    // SAFETY: `name` is a NUL-terminated literal; registered ids fit in 16 bits.
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

/// A format's registered name, or its number for the built-in ones.
#[allow(unsafe_code)]
fn format_name(format: u16) -> String {
    let mut name = [0u16; 64];
    // SAFETY: the call writes at most the length of the buffer it is given.
    let len = unsafe { GetClipboardFormatNameW(u32::from(format), &mut name) };
    match usize::try_from(len) {
        Ok(len) if len > 0 => String::from_utf16_lossy(&name[..len]),
        _ => format!("#{format}"),
    }
}

/// One trace line per question a paste target asks. When a paste goes wrong in
/// somebody's program, this is the only way to see what it asked and what we said.
fn trace_question(id: u64, call: &str, fe: &FORMATETC, answer: HRESULT) {
    tracing::trace!(
        id,
        format = %format_name(fe.cfFormat),
        lindex = fe.lindex,
        tymed = fe.tymed,
        answer = %format_args!("{:#010x}", answer.0),
        "{call}"
    );
}

/// A manual-reset Windows event. It stays signalled once set, so any number of
/// waiting pastes are released and later ones do not wait at all.
struct Done(HANDLE);

// SAFETY: an event handle may be used from any thread.
#[allow(unsafe_code)]
unsafe impl Send for Done {}
// SAFETY: as above; setting and waiting are thread-safe kernel operations.
#[allow(unsafe_code)]
unsafe impl Sync for Done {}

impl Done {
    #[allow(unsafe_code)]
    fn new() -> Result<Self> {
        // SAFETY: plain Win32 call without arguments that need to outlive it.
        unsafe { CreateEventW(None, true, false, PCWSTR::null()).map(Self) }
    }

    #[allow(unsafe_code)]
    fn set(&self) {
        // SAFETY: the handle is valid until `drop`.
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    /// Wait until set while still answering other callers' COM calls and window
    /// messages. A plain wait here would freeze the clipboard thread, and with
    /// it every other question a paste target asks us meanwhile.
    #[allow(unsafe_code)]
    fn wait(&self) {
        let flags = (COWAIT_DISPATCH_CALLS | COWAIT_DISPATCH_WINDOW_MESSAGES).0 as u32;
        // SAFETY: the handle is valid until `drop`; the slice lives through the call.
        unsafe {
            if CoWaitForMultipleHandles(flags, INFINITE, &[self.0]).is_err() {
                // No COM wait possible on this thread: an ordinary wait is the next best thing.
                WaitForSingleObject(self.0, INFINITE);
            }
        }
    }
}

impl Done {
    /// [`Self::wait`], for at most `time`. Returns whether it is set.
    #[allow(unsafe_code)]
    fn wait_for(&self, time: Duration) -> bool {
        let flags = (COWAIT_DISPATCH_CALLS | COWAIT_DISPATCH_WINDOW_MESSAGES).0 as u32;
        // SAFETY: as in `wait`.
        unsafe {
            let _ = CoWaitForMultipleHandles(flags, time.as_millis() as u32, &[self.0]);
            WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0
        }
    }
}

impl Drop for Done {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: we own the handle and nobody uses it after this.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

enum Fetch {
    /// Nobody has asked for content yet.
    Idle,
    Running,
    Ready(PathBuf),
    Failed(String),
}

#[derive(Default)]
struct PasteState {
    /// Something has been reported through `pasted`.
    reported: bool,
    /// `pasted(.., true)` has been sent.
    moved_reported: bool,
    /// The last "Performed DropEffect" a paste target wrote back.
    performed: Option<u32>,
}

/// Everything about one offer that outlives the COM object: the fetch worker and
/// `clear` hold it too.
pub(crate) struct OfferShared {
    id: u64,
    cut: bool,
    entries: Vec<Entry>,
    events: Arc<dyn Events>,
    done: Done,
    fetch: Mutex<Fetch>,
    paste: Mutex<PasteState>,
    async_mode: AtomicBool,
    in_operation: AtomicBool,
    /// When it last went on the clipboard.
    placed: Mutex<Instant>,
    /// `handed_out` has been called.
    handed_out: AtomicBool,
}

impl OfferShared {
    /// It went on the clipboard (again) just now.
    pub(crate) fn placed(&self) {
        *self.placed.lock().unwrap() = Instant::now();
    }

    /// The files and folders the peer copied.
    pub(crate) fn tops(&self) -> impl Iterator<Item = &str> {
        tops(&self.entries)
    }

    /// The paths of the files on this computer, for a program that takes no
    /// virtual ones; `None` when it gets none (now).
    fn paths(self: &Arc<Self>) -> Option<Vec<PathBuf>> {
        if self.placed.lock().unwrap().elapsed() < NOT_A_PASTE || sharer::asked_without_need() {
            tracing::debug!(id = self.id, "no paths for a program that only looks");
            return None;
        }
        self.start_fetch();
        if !self.done.wait_for(PATHS_WAIT) {
            tracing::info!(id = self.id, "a paste into a program came before its files");
            self.events.not_here_yet(self.id);
            return None;
        }
        let folder = self
            .folder()
            .inspect_err(|why| tracing::warn!(id = self.id, why, "no paths for a paste"))
            .ok()?;
        if !self.handed_out.swap(true, Ordering::SeqCst) {
            self.events.handed_out(self.id);
        }
        Some(self.tops().map(|name| folder.join(name)).collect())
    }

    /// The folder with the files, fetching them first if nobody has yet. Every
    /// caller waits for the one fetch.
    fn folder(self: &Arc<Self>) -> std::result::Result<PathBuf, String> {
        self.start_fetch();
        self.done.wait();
        match &*self.fetch.lock().unwrap() {
            Fetch::Ready(folder) => Ok(folder.clone()),
            Fetch::Failed(why) => Err(why.clone()),
            Fetch::Idle | Fetch::Running => Err("content is not ready".to_owned()),
        }
    }

    fn start_fetch(self: &Arc<Self>) {
        {
            let mut state = self.fetch.lock().unwrap();
            if !matches!(*state, Fetch::Idle) {
                return;
            }
            *state = Fetch::Running;
        }
        let me = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("peerdesk-clipboard-fetch".into())
            .spawn(move || {
                let result = match catch_unwind(AssertUnwindSafe(|| me.events.fetch(me.id))) {
                    Ok(Ok(folder)) => Ok(folder),
                    Ok(Err(e)) => Err(format!("{e:#}")),
                    Err(_) => Err("fetching the files panicked".to_owned()),
                };
                me.finish_fetch(result);
            });
        if let Err(e) = spawned {
            self.finish_fetch(Err(format!("cannot start the fetch thread: {e}")));
        }
    }

    fn finish_fetch(&self, result: std::result::Result<PathBuf, String>) {
        {
            let mut state = self.fetch.lock().unwrap();
            // A `cancel` that came first stays in force.
            if matches!(*state, Fetch::Running) {
                *state = match result {
                    Ok(folder) => Fetch::Ready(folder),
                    Err(why) => Fetch::Failed(why),
                };
            }
        }
        self.done.set();
    }

    /// The offer was taken off the clipboard: pastes that wait for content, and
    /// pastes that come later, fail.
    pub(crate) fn cancel(&self) {
        *self.fetch.lock().unwrap() =
            Fetch::Failed("the files were taken off the clipboard".into());
        self.done.set();
    }

    /// The offer was taken off the clipboard by something newer. A paste that
    /// has asked for content keeps it, or keeps waiting for it; without one,
    /// nothing is fetched any more. Returns whether there is such a paste.
    pub(crate) fn retire(&self) -> bool {
        {
            let mut state = self.fetch.lock().unwrap();
            if !matches!(*state, Fetch::Idle) {
                return true;
            }
            *state = Fetch::Failed("the files were taken off the clipboard".into());
        }
        self.done.set();
        false
    }

    /// Tell the caller a paste ended well. Moves are reported once; a plain
    /// "done" is not repeated and does not follow a move.
    fn report_pasted(&self, moved: bool) {
        {
            let mut state = self.paste.lock().unwrap();
            if moved {
                if state.moved_reported {
                    return;
                }
                state.moved_reported = true;
            } else if state.reported {
                return;
            }
            state.reported = true;
        }
        self.events.pasted(self.id, moved);
    }
}

impl Drop for OfferShared {
    /// The clipboard, every paste target and the fetch worker let go of it.
    fn drop(&mut self) {
        // Often inside a COM release: a panic must not get out of here.
        let _ = catch_unwind(AssertUnwindSafe(|| self.events.released(self.id)));
    }
}

/// Build the offer: the COM object for the clipboard and the shared part that
/// lets the clipboard thread cancel it.
pub(crate) fn create(
    id: u64,
    files: &[RemoteFile],
    cut: bool,
    events: Arc<dyn Events>,
) -> anyhow::Result<(IDataObject, Arc<OfferShared>)> {
    let entries = layout(files);
    if entries.is_empty() {
        anyhow::bail!("none of the files can be shown on the clipboard");
    }
    let shared = Arc::new(OfferShared {
        id,
        cut,
        entries,
        events,
        done: Done::new()?,
        fetch: Mutex::new(Fetch::Idle),
        paste: Mutex::new(PasteState::default()),
        async_mode: AtomicBool::new(true),
        in_operation: AtomicBool::new(false),
        placed: Mutex::new(Instant::now()),
        handed_out: AtomicBool::new(false),
    });
    let object: IDataObject = FileOffer {
        shared: Arc::clone(&shared),
        formats: Formats::get(),
    }
    .into();
    Ok((object, shared))
}

/// The data object itself. It lives in a module of its own because the
/// `implement` macro generates unsafe COM plumbing, and this is where the
/// allowance for that applies.
mod object {
    #![allow(unsafe_code)]

    use std::sync::Arc;

    use windows::{
        Win32::{System::Com::IDataObject, UI::Shell::IDataObjectAsyncCapability},
        core::implement,
    };

    use super::{Formats, OfferShared};

    #[implement(IDataObject, IDataObjectAsyncCapability)]
    pub(super) struct FileOffer {
        pub(super) shared: Arc<OfferShared>,
        pub(super) formats: &'static Formats,
    }
}

use object::{FileOffer, FileOffer_Impl};

/// What a request is asking for.
enum Kind {
    Descriptor,
    /// Index into the entry list.
    Contents(usize),
    DropEffect,
    Paths,
    FromPeer,
}

impl FileOffer {
    /// Decide what a FORMATETC asks for, or why we cannot serve it. A `lindex`
    /// of -1 for FileContents is accepted only when `query` (QueryGetData).
    fn classify(&self, fe: &FORMATETC, query: bool) -> std::result::Result<Kind, HRESULT> {
        let f = self.formats;
        let known = fe.cfFormat == f.descriptor
            || fe.cfFormat == f.contents
            || fe.cfFormat == f.drop_effect
            || fe.cfFormat == f.from_peer
            || fe.cfFormat == CF_HDROP.0;
        if !known {
            return Err(DV_E_FORMATETC);
        }
        if fe.dwAspect != DVASPECT_CONTENT.0 {
            return Err(DV_E_DVASPECT);
        }
        let wanted = if fe.cfFormat == f.contents {
            TYMED_ISTREAM
        } else {
            TYMED_HGLOBAL
        };
        if fe.tymed & wanted.0 as u32 == 0 {
            return Err(DV_E_TYMED);
        }
        if fe.cfFormat == f.descriptor {
            Ok(Kind::Descriptor)
        } else if fe.cfFormat == f.drop_effect {
            Ok(Kind::DropEffect)
        } else if fe.cfFormat == CF_HDROP.0 {
            Ok(Kind::Paths)
        } else if fe.cfFormat == f.from_peer {
            Ok(Kind::FromPeer)
        } else if (query && fe.lindex == -1)
            || usize::try_from(fe.lindex).is_ok_and(|i| i < self.shared.entries.len())
        {
            Ok(Kind::Contents(fe.lindex.max(0) as usize))
        } else {
            Err(DV_E_LINDEX)
        }
    }

    fn contents(&self, index: usize) -> Result<STGMEDIUM> {
        let shared = &self.shared;
        let entry = &shared.entries[index];
        if entry.is_dir {
            return Err(DV_E_LINDEX.into());
        }
        let folder = shared.folder().map_err(|why| {
            tracing::warn!(id = shared.id, why, "no content for a paste");
            Error::from(E_FAIL)
        })?;
        let path = HSTRING::from(folder.join(&entry.name).as_os_str());
        let mode = STGM_READ.0 | STGM_SHARE_DENY_NONE.0;
        // SAFETY: `path` outlives the call; no template stream is passed.
        #[allow(unsafe_code)]
        let stream = unsafe {
            SHCreateStreamOnFileEx(
                &path,
                mode,
                FILE_ATTRIBUTE_NORMAL.0,
                false,
                None::<&IStream>,
            )
        }
        .inspect_err(|e| {
            tracing::warn!(id = shared.id, name = %entry.name, "cannot open a fetched file: {e}");
        })?;
        let mut medium = STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            ..Default::default()
        };
        medium.u.pstm = ManuallyDrop::new(Some(stream));
        Ok(medium)
    }
}

impl IDataObject_Impl for FileOffer_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        // SAFETY: COM passes a valid FORMATETC or null.
        #[allow(unsafe_code)]
        let fe = unsafe { pformatetcin.as_ref() }.ok_or_else(|| Error::from(E_INVALIDARG))?;
        let data = self
            .classify(fe, false)
            .map_err(Error::from)
            .and_then(|kind| match kind {
                Kind::Descriptor => hglobal_medium(&descriptor_bytes(&self.shared.entries)),
                Kind::DropEffect => {
                    let effect = if self.shared.cut {
                        DROPEFFECT_MOVE
                    } else {
                        DROPEFFECT_COPY
                    };
                    hglobal_medium(&effect.0.to_le_bytes())
                }
                Kind::Contents(index) => self.contents(index),
                Kind::FromPeer => hglobal_medium(&[1]),
                Kind::Paths => match self.shared.paths() {
                    Some(paths) => hglobal_medium(&drop_bytes(&paths)),
                    None => Err(DV_E_FORMATETC.into()),
                },
            });
        let answer = data.as_ref().err().map_or(S_OK, Error::code);
        trace_question(self.shared.id, "GetData", fe, answer);
        data
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        // SAFETY: COM passes a valid FORMATETC or null.
        #[allow(unsafe_code)]
        let Some(fe) = (unsafe { pformatetc.as_ref() }) else {
            return E_INVALIDARG;
        };
        let answer = match self.classify(fe, true) {
            Ok(_) => S_OK,
            Err(hr) => hr,
        };
        trace_question(self.shared.id, "QueryGetData", fe, answer);
        answer
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatectin.is_null() || pformatetcout.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: both pointers are non-null and COM guarantees they are valid.
        #[allow(unsafe_code)]
        unsafe {
            *pformatetcout = *pformatectin;
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> Result<()> {
        // SAFETY: COM passes valid pointers or null.
        #[allow(unsafe_code)]
        let (fe, medium) = unsafe { (pformatetc.as_ref(), pmedium.as_ref()) };
        if let Some(fe) = fe {
            tracing::trace!(id = self.shared.id, format = %format_name(fe.cfFormat), "SetData");
        }
        if let (Some(fe), Some(medium)) = (fe, medium) {
            let f = self.formats;
            let bookkeeping =
                fe.cfFormat == f.paste_succeeded || fe.cfFormat == f.performed_drop_effect;
            if let (true, Some(effect)) = (bookkeeping, read_dword(medium)) {
                if fe.cfFormat == f.performed_drop_effect {
                    self.shared.paste.lock().unwrap().performed = Some(effect);
                } else {
                    let moved = self.shared.cut && effect == DROPEFFECT_MOVE.0;
                    let performed = self.shared.paste.lock().unwrap().performed;
                    tracing::debug!(
                        id = self.shared.id,
                        effect,
                        ?performed,
                        moved,
                        "paste succeeded"
                    );
                    self.shared.report_pasted(moved);
                }
            }
        }
        // Paste targets write bookkeeping formats back; we take any and keep none.
        if frelease.as_bool() && !pmedium.is_null() {
            // SAFETY: with fRelease the medium is ours to release; it is valid and not used again.
            #[allow(unsafe_code)]
            unsafe {
                ReleaseStgMedium(pmedium as *mut STGMEDIUM);
            }
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        tracing::trace!(
            id = self.shared.id,
            direction = dwdirection,
            "EnumFormatEtc"
        );
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let f = self.formats;
        // FileContents is listed once, with index 0; a paste target asks for each
        // file with its own index. A program that reads the format straight from the
        // clipboard makes OLE ask with index -1 instead, which gets no data and
        // starts no transfer. The paths come last: programs that take both kinds
        // go by the order, and virtual files show progress and cost no wait.
        let list = [
            format_etc(f.descriptor, -1, TYMED_HGLOBAL.0),
            format_etc(f.contents, 0, TYMED_ISTREAM.0),
            format_etc(f.drop_effect, -1, TYMED_HGLOBAL.0),
            format_etc(f.from_peer, -1, TYMED_HGLOBAL.0),
            format_etc(CF_HDROP.0, -1, TYMED_HGLOBAL.0),
        ];
        // SAFETY: the list is copied by the call.
        #[allow(unsafe_code)]
        unsafe {
            SHCreateStdEnumFmtEtc(&list)
        }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Paste targets that move files tell us through this interface when they are done.
impl IDataObjectAsyncCapability_Impl for FileOffer_Impl {
    fn SetAsyncMode(&self, fdoopasync: BOOL) -> Result<()> {
        tracing::trace!(
            id = self.shared.id,
            on = fdoopasync.as_bool(),
            "SetAsyncMode"
        );
        self.shared
            .async_mode
            .store(fdoopasync.as_bool(), Ordering::SeqCst);
        Ok(())
    }

    fn GetAsyncMode(&self) -> Result<BOOL> {
        let on = self.shared.async_mode.load(Ordering::SeqCst);
        tracing::trace!(id = self.shared.id, on, "GetAsyncMode");
        Ok(on.into())
    }

    fn StartOperation(&self, _pbcreserved: Ref<IBindCtx>) -> Result<()> {
        tracing::trace!(id = self.shared.id, "StartOperation");
        self.shared.in_operation.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn InOperation(&self) -> Result<BOOL> {
        let running = self.shared.in_operation.load(Ordering::SeqCst);
        tracing::trace!(id = self.shared.id, running, "InOperation");
        Ok(running.into())
    }

    fn EndOperation(
        &self,
        hresult: HRESULT,
        _pbcreserved: Ref<IBindCtx>,
        dweffects: u32,
    ) -> Result<()> {
        tracing::trace!(
            id = self.shared.id,
            result = %format_args!("{:#010x}", hresult.0),
            effect = dweffects,
            "EndOperation"
        );
        self.shared.in_operation.store(false, Ordering::SeqCst);
        if hresult.is_ok() {
            self.shared
                .report_pasted(self.shared.cut && dweffects == DROPEFFECT_MOVE.0);
        }
        Ok(())
    }
}

fn format_etc(format: u16, lindex: i32, tymed: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex,
        tymed: tymed as u32,
    }
}

/// The two halves of a 64-bit size, as a descriptor stores them.
pub(crate) fn split_size(size: u64) -> (u32, u32) {
    ((size >> 32) as u32, size as u32)
}

/// The bytes of a FILEGROUPDESCRIPTORW: a count, then one packed descriptor per entry.
pub(crate) fn descriptor_bytes(entries: &[Entry]) -> Vec<u8> {
    const SIZE: usize = size_of::<FILEDESCRIPTORW>();
    let mut out = Vec::with_capacity(4 + SIZE * entries.len());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        let (high, low) = split_size(entry.size);
        let mut name = [0u16; 260];
        for (slot, unit) in name.iter_mut().zip(entry.name.encode_utf16()) {
            *slot = unit;
        }
        let d = FILEDESCRIPTORW {
            dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_PROGRESSUI.0) as u32,
            dwFileAttributes: if entry.is_dir {
                FILE_ATTRIBUTE_DIRECTORY.0
            } else {
                FILE_ATTRIBUTE_NORMAL.0
            },
            nFileSizeHigh: high,
            nFileSizeLow: low,
            cFileName: name,
            ..Default::default()
        };
        // SAFETY: the struct is plain data with no padding (packed, 1-byte alignment).
        #[allow(unsafe_code)]
        let bytes = unsafe { std::slice::from_raw_parts(std::ptr::addr_of!(d).cast::<u8>(), SIZE) };
        out.extend_from_slice(bytes);
    }
    out
}

/// The bytes of a CF_HDROP: a DROPFILES header (where the names start, a point, a
/// flag, "names are UTF-16"), then the paths, each ended by a zero, and one more.
pub(crate) fn drop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let mut out: Vec<u8> = [20u32, 0, 0, 0, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for path in paths {
        let units = path.as_os_str().encode_wide().chain([0]);
        out.extend(units.flat_map(u16::to_le_bytes));
    }
    out.extend([0, 0]);
    out
}

/// Copy `bytes` into a new movable global memory block (what an HGLOBAL medium carries).
#[allow(unsafe_code)]
pub(crate) fn hglobal_from(bytes: &[u8]) -> Result<HGLOBAL> {
    // SAFETY: the block is at least `bytes.len()` long while locked; it is freed on failure
    // and otherwise handed to the caller, who owns it.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            let error = Error::from_thread();
            let _ = GlobalFree(Some(handle));
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
        Ok(handle)
    }
}

fn hglobal_medium(bytes: &[u8]) -> Result<STGMEDIUM> {
    let mut medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    };
    medium.u.hGlobal = hglobal_from(bytes)?;
    Ok(medium)
}

/// The DWORD an HGLOBAL medium holds, if it holds one.
#[allow(unsafe_code)]
pub(crate) fn read_dword(medium: &STGMEDIUM) -> Option<u32> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    // SAFETY: for an HGLOBAL medium the union holds a global handle; the memory is only
    // read while locked and only if it is big enough.
    unsafe {
        let handle = medium.u.hGlobal;
        if handle.is_invalid() || GlobalSize(handle) < 4 {
            return None;
        }
        let ptr: *mut c_void = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        let value = ptr.cast::<u32>().read_unaligned();
        let _ = GlobalUnlock(handle);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use windows::Win32::UI::Shell::IDataObjectAsyncCapability;

    use super::*;
    use crate::{
        sys::testpaste::{self, read_stream, with_com},
        testutil::{FakeEvents, TempDir},
    };

    fn files() -> Vec<RemoteFile> {
        vec![
            RemoteFile {
                name: "a.txt".into(),
                size: 5,
            },
            RemoteFile {
                name: "sub/b.bin".into(),
                size: 3,
            },
            RemoteFile {
                name: "sub/c.txt".into(),
                size: 6,
            },
        ]
    }

    fn folder_with_files() -> TempDir {
        let dir = TempDir::new();
        dir.write("a.txt", b"alpha");
        dir.write("sub/b.bin", &[1, 2, 3]);
        dir.write("sub/c.txt", b"gamma!");
        dir
    }

    #[test]
    fn sizes_split_into_high_and_low() {
        assert_eq!(split_size(0), (0, 0));
        assert_eq!(split_size(u32::MAX as u64), (0, u32::MAX));
        assert_eq!(split_size(1 << 32), (1, 0));
        assert_eq!(split_size((5u64 << 32) + 123), (5, 123));
        assert_eq!(split_size(u64::MAX), (u32::MAX, u32::MAX));
    }

    #[test]
    fn descriptor_parses_back() {
        let big = (3u64 << 32) + 77;
        let entries = layout(&[
            RemoteFile {
                name: "x/y.bin".into(),
                size: big,
            },
            RemoteFile {
                name: "z".into(),
                size: 2,
            },
        ]);
        let parsed = testpaste::parse_descriptor(&descriptor_bytes(&entries));
        let expected: Vec<_> = entries
            .iter()
            .map(|e| (e.name.clone(), e.size, e.is_dir))
            .collect();
        assert_eq!(parsed, expected);
        assert_eq!(parsed[1], ("x\\y.bin".to_owned(), big, false));
    }

    #[test]
    fn data_object_serves_descriptor_and_drop_effect() {
        let events = Arc::new(FakeEvents::default());
        with_com(move || {
            let (object, _shared) = create(1, &files(), true, events).unwrap();
            let bytes = testpaste::get_bytes(&object, Formats::get().descriptor).unwrap();
            let entries = testpaste::parse_descriptor(&bytes);
            let names: Vec<_> = entries.into_iter().map(|e| (e.0, e.1, e.2)).collect();
            assert_eq!(
                names,
                vec![
                    ("a.txt".to_owned(), 5, false),
                    ("sub".to_owned(), 0, true),
                    ("sub\\b.bin".to_owned(), 3, false),
                    ("sub\\c.txt".to_owned(), 6, false),
                ]
            );
            let effect = testpaste::get_bytes(&object, Formats::get().drop_effect).unwrap();
            assert_eq!(effect, DROPEFFECT_MOVE.0.to_le_bytes());
        });
    }

    #[test]
    fn drop_effect_is_copy_unless_cut() {
        let events = Arc::new(FakeEvents::default());
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            let effect = testpaste::get_bytes(&object, Formats::get().drop_effect).unwrap();
            assert_eq!(effect, DROPEFFECT_COPY.0.to_le_bytes());
        });
    }

    #[test]
    fn query_get_data_knows_exactly_our_formats() {
        let events = Arc::new(FakeEvents::default());
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            let f = Formats::get();
            let ask = |format: u16, tymed: i32, lindex: i32| {
                let fe = format_etc(format, lindex, tymed);
                // SAFETY: valid FORMATETC.
                #[allow(unsafe_code)]
                unsafe {
                    object.QueryGetData(&fe)
                }
            };
            assert_eq!(ask(f.descriptor, TYMED_HGLOBAL.0, -1), S_OK);
            assert_eq!(ask(f.drop_effect, TYMED_HGLOBAL.0, -1), S_OK);
            assert_eq!(ask(f.contents, TYMED_ISTREAM.0, 0), S_OK);
            assert_eq!(ask(f.contents, TYMED_ISTREAM.0, 3), S_OK);
            assert_eq!(ask(f.contents, TYMED_ISTREAM.0, 4), DV_E_LINDEX);
            assert_eq!(ask(f.contents, TYMED_HGLOBAL.0, 0), DV_E_TYMED);
            assert_eq!(ask(f.paste_succeeded, TYMED_HGLOBAL.0, -1), DV_E_FORMATETC);
            assert_eq!(ask(CF_HDROP.0, TYMED_HGLOBAL.0, -1), S_OK);
            assert_eq!(ask(13, TYMED_HGLOBAL.0, -1), DV_E_FORMATETC);
        });
    }

    #[test]
    fn enumerates_the_formats_with_the_paths_last() {
        let events = Arc::new(FakeEvents::default());
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            let ids = testpaste::enum_formats(&object);
            let f = Formats::get();
            assert_eq!(
                ids,
                vec![
                    f.descriptor,
                    f.contents,
                    f.drop_effect,
                    f.from_peer,
                    CF_HDROP.0
                ]
            );
        });
    }

    #[test]
    fn paths_are_those_of_the_fetched_files_once_somebody_pastes() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let counted = Arc::clone(&events);
        let expected = drop_bytes(&[dir.path().join("a.txt"), dir.path().join("sub")]);
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            // The moment it is on the clipboard only programs that watch it ask.
            assert!(testpaste::get_bytes(&object, CF_HDROP.0).is_err());
            assert_eq!(counted.fetch_count(), 0);
            let before = Instant::now().checked_sub(NOT_A_PASTE).unwrap();
            *shared.placed.lock().unwrap() = before;
            for _ in 0..2 {
                let bytes = testpaste::get_bytes(&object, CF_HDROP.0).unwrap();
                assert_eq!(bytes[..expected.len()], expected);
            }
            assert_eq!(counted.fetch_count(), 1);
            assert_eq!(counted.handed_out.load(Ordering::SeqCst), 1);
            shared.placed();
            assert!(testpaste::get_bytes(&object, CF_HDROP.0).is_err());
        });
    }

    #[test]
    fn contents_stream_the_fetched_files_and_fetch_once() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let counted = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            // Entries: 0 a.txt, 1 sub (folder), 2 sub\b.bin, 3 sub\c.txt.
            let get = |i| read_stream(&testpaste::get_contents(&object, i).unwrap());
            assert_eq!(get(0), b"alpha");
            assert_eq!(get(2), [1, 2, 3]);
            assert_eq!(get(3), b"gamma!");
            let dir_error = testpaste::get_contents(&object, 1).unwrap_err();
            assert_eq!(dir_error.code(), DV_E_LINDEX);
            let range_error = testpaste::get_contents(&object, 9).unwrap_err();
            assert_eq!(range_error.code(), DV_E_LINDEX);
        });
        assert_eq!(counted.fetch_count(), 1);
    }

    /// What OLE asks when a program reads the format straight from the clipboard.
    #[test]
    fn a_request_for_no_particular_file_is_refused_without_a_fetch() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let counted = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            let fe = format_etc(Formats::get().contents, -1, TYMED_ISTREAM.0);
            // SAFETY: valid FORMATETC.
            #[allow(unsafe_code)]
            let answer = unsafe { object.GetData(&fe) };
            assert_eq!(answer.err().map(|e| e.code()), Some(DV_E_LINDEX));
        });
        assert_eq!(counted.fetch_count(), 0);
    }

    #[test]
    fn failing_fetch_fails_every_request_without_retrying() {
        let events = Arc::new(FakeEvents::default());
        let counted = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(1, &files(), false, events).unwrap();
            assert!(testpaste::get_contents(&object, 0).is_err());
            assert!(testpaste::get_contents(&object, 2).is_err());
        });
        assert_eq!(counted.fetch_count(), 1);
    }

    #[test]
    fn cancel_makes_later_requests_fail() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let counted = Arc::clone(&events);
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            shared.cancel();
            assert!(testpaste::get_contents(&object, 0).is_err());
        });
        assert_eq!(counted.fetch_count(), 0);
    }

    #[test]
    fn retiring_an_offer_nobody_pasted_makes_later_requests_fail() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        let counted = Arc::clone(&events);
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            assert!(!shared.retire());
            assert!(testpaste::get_contents(&object, 0).is_err());
        });
        assert_eq!(counted.fetch_count(), 0);
    }

    #[test]
    fn a_paste_that_has_begun_outlives_retiring_but_not_cancelling() {
        let dir = folder_with_files();
        let events = Arc::new(FakeEvents::with_folder(dir.path()));
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            let get = |i| testpaste::get_contents(&object, i);
            assert_eq!(read_stream(&get(0).unwrap()), b"alpha");
            assert!(shared.retire());
            // The files not asked for yet still come.
            assert_eq!(read_stream(&get(3).unwrap()), b"gamma!");
            shared.cancel();
            assert!(get(2).is_err());
        });
    }

    #[test]
    fn a_waiting_request_gets_its_files_after_retiring() {
        let dir = folder_with_files();
        let (go, wait) = std::sync::mpsc::channel();
        let events = Arc::new(Slow(Mutex::new(wait), Some(dir.path().to_owned())));
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            let other = thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(100));
                assert!(shared.retire());
                thread::sleep(std::time::Duration::from_millis(100));
                go.send(()).unwrap();
            });
            let stream = testpaste::get_contents(&object, 0).unwrap();
            assert_eq!(read_stream(&stream), b"alpha");
            other.join().unwrap();
        });
    }

    #[test]
    fn letting_go_of_an_offer_is_reported_once_the_last_paste_did() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, shared) = create(9, &files(), false, events).unwrap();
            let paste = object.clone();
            drop(shared);
            drop(object);
            assert!(seen.released.lock().unwrap().is_empty());
            drop(paste);
            assert_eq!(*seen.released.lock().unwrap(), vec![9]);
        });
    }

    /// Blocks in `fetch` until told to go, then hands out the folder, if any.
    struct Slow(Mutex<std::sync::mpsc::Receiver<()>>, Option<PathBuf>);

    impl Events for Slow {
        fn copied(&self, _: crate::Copied) {}
        fn replaced(&self) {}
        fn fetch(&self, _id: u64) -> anyhow::Result<PathBuf> {
            let _ = self.0.lock().unwrap().recv();
            self.1.clone().ok_or_else(|| anyhow::anyhow!("too late"))
        }
        fn pasted(&self, _: u64, _: bool) {}
    }

    #[test]
    fn a_waiting_request_is_released_by_cancel() {
        let (go, wait) = std::sync::mpsc::channel();
        let events = Arc::new(Slow(Mutex::new(wait), None));
        with_com(move || {
            let (object, shared) = create(1, &files(), false, events).unwrap();
            let canceller = thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(100));
                shared.cancel();
            });
            assert!(testpaste::get_contents(&object, 0).is_err());
            canceller.join().unwrap();
        });
        let _ = go.send(());
    }

    fn paste_succeeded(object: &IDataObject, effect: u32) {
        testpaste::set_dword(object, Formats::get().paste_succeeded, effect);
    }

    #[test]
    fn paste_succeeded_move_on_a_cut_offer_reports_once() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(7, &files(), true, events).unwrap();
            paste_succeeded(&object, DROPEFFECT_MOVE.0);
            paste_succeeded(&object, DROPEFFECT_MOVE.0);
        });
        assert_eq!(seen.pasted_calls(), vec![(7, true)]);
    }

    #[test]
    fn paste_succeeded_move_on_a_copy_offer_is_not_a_move() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(7, &files(), false, events).unwrap();
            paste_succeeded(&object, DROPEFFECT_MOVE.0);
        });
        assert_eq!(seen.pasted_calls(), vec![(7, false)]);
    }

    #[test]
    fn performed_drop_effect_alone_reports_nothing() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(7, &files(), true, events).unwrap();
            let format = Formats::get().performed_drop_effect;
            testpaste::set_dword(&object, format, DROPEFFECT_MOVE.0);
        });
        assert!(seen.pasted_calls().is_empty());
    }

    #[test]
    fn end_operation_reports_and_never_downgrades_a_move() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, shared) = create(3, &files(), true, events).unwrap();
            let cap: IDataObjectAsyncCapability = windows::core::Interface::cast(&object).unwrap();
            // SAFETY: plain calls on a live object.
            #[allow(unsafe_code)]
            unsafe {
                assert!(cap.GetAsyncMode().unwrap().as_bool());
                cap.SetAsyncMode(false).unwrap();
                assert!(!cap.GetAsyncMode().unwrap().as_bool());
                assert!(!cap.InOperation().unwrap().as_bool());
                cap.StartOperation(None::<&IBindCtx>).unwrap();
                assert!(cap.InOperation().unwrap().as_bool());
                cap.EndOperation(S_OK, None::<&IBindCtx>, DROPEFFECT_MOVE.0)
                    .unwrap();
                assert!(!cap.InOperation().unwrap().as_bool());
                // Later reports neither repeat the move nor downgrade it.
                cap.EndOperation(S_OK, None::<&IBindCtx>, DROPEFFECT_MOVE.0)
                    .unwrap();
                cap.EndOperation(S_OK, None::<&IBindCtx>, DROPEFFECT_COPY.0)
                    .unwrap();
            }
            paste_succeeded(&object, DROPEFFECT_MOVE.0);
            assert!(!shared.async_mode.load(Ordering::SeqCst));
        });
        assert_eq!(seen.pasted_calls(), vec![(3, true)]);
    }

    #[test]
    fn failed_end_operation_reports_nothing() {
        let events = Arc::new(FakeEvents::default());
        let seen = Arc::clone(&events);
        with_com(move || {
            let (object, _shared) = create(3, &files(), true, events).unwrap();
            let cap: IDataObjectAsyncCapability = windows::core::Interface::cast(&object).unwrap();
            // SAFETY: plain call on a live object.
            #[allow(unsafe_code)]
            unsafe {
                cap.EndOperation(E_FAIL, None::<&IBindCtx>, 0).unwrap();
            }
        });
        assert!(seen.pasted_calls().is_empty());
    }

    #[test]
    fn no_showable_files_is_an_error() {
        let events = Arc::new(FakeEvents::default());
        let bad = vec![RemoteFile {
            name: "../x".into(),
            size: 1,
        }];
        assert!(create(1, &bad, false, events).is_err());
    }
}

/// The shell's own drop target (what Explorer uses for a paste or a drop) gets the
/// object and has to bring the files over. The trace shows what it asked.
#[cfg(test)]
mod shell_drop_tests {
    #![allow(unsafe_code)]

    use std::{
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    use windows::{
        Win32::{
            Foundation::POINTL,
            System::{
                Ole::{DROPEFFECT_COPY, IDropTarget, OleInitialize, OleUninitialize},
                SystemServices::MK_LBUTTON,
            },
            UI::{
                Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName},
                WindowsAndMessaging::{
                    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
                    QS_ALLINPUT, TranslateMessage,
                },
            },
        },
        core::HSTRING,
    };

    use super::*;
    use crate::{Copied, testutil::TempDir};

    /// Like `FakeEvents`, but `fetch` waits first.
    struct SlowEvents {
        folder: PathBuf,
        delay: Duration,
        fetches: AtomicUsize,
        pasted: Mutex<Vec<(u64, bool)>>,
    }

    impl Events for SlowEvents {
        fn copied(&self, _copied: Copied) {}

        fn replaced(&self) {}

        fn fetch(&self, id: u64) -> anyhow::Result<PathBuf> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            eprintln!("[events] fetch({id}) starts, sleeping {:?}", self.delay);
            std::thread::sleep(self.delay);
            eprintln!("[events] fetch({id}) returns");
            Ok(self.folder.clone())
        }

        fn pasted(&self, id: u64, moved: bool) {
            eprintln!("[events] pasted({id}, moved={moved})");
            self.pasted.lock().unwrap().push((id, moved));
        }
    }

    fn files() -> Vec<RemoteFile> {
        vec![
            RemoteFile {
                name: "a.txt".into(),
                size: 5,
            },
            RemoteFile {
                name: "sub/b.bin".into(),
                size: 3,
            },
            RemoteFile {
                name: "sub/c.txt".into(),
                size: 6,
            },
        ]
    }

    fn arrived(dest: &Path) -> bool {
        let expected: [(&str, &[u8]); 3] = [
            ("a.txt", b"alpha"),
            ("sub/b.bin", &[1, 2, 3]),
            ("sub/c.txt", b"gamma!"),
        ];
        expected
            .iter()
            .all(|(rel, bytes)| std::fs::read(dest.join(rel)).is_ok_and(|got| got == *bytes))
    }

    fn listing(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap_or(&path).display();
            if path.is_dir() {
                out.push(format!("{rel}\\"));
                listing(&path, base, out);
            } else {
                out.push(format!(
                    "{rel} ({} bytes)",
                    entry.metadata().map_or(0, |m| m.len())
                ));
            }
        }
    }

    /// Needs no clipboard, but hands the files to the real shell: ignored by default.
    #[test]
    #[ignore = "uses the shell's drop target"]
    fn shell_drop_takes_the_files() {
        shell_drop(false);
    }

    /// The same for a cut: the shell must say it was a move, or the originals
    /// would stay on the other side.
    #[test]
    #[ignore = "uses the shell's drop target"]
    fn shell_drop_of_a_cut_is_reported_as_a_move() {
        shell_drop(true);
    }

    fn shell_drop(cut: bool) {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(std::io::stderr)
            .with_thread_ids(true)
            .try_init();
        let delay_ms: u64 = std::env::var("PEERDESK_TEST_FETCH_DELAY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);

        // SAFETY: balanced with OleUninitialize at the end; every COM object made
        // below is dropped before that (the inner block).
        unsafe { OleInitialize(None).unwrap() };
        {
            let source = TempDir::new();
            source.write("a.txt", b"alpha");
            source.write("sub/b.bin", &[1, 2, 3]);
            source.write("sub/c.txt", b"gamma!");
            let dest = TempDir::new();

            let events = Arc::new(SlowEvents {
                folder: source.path().to_owned(),
                delay: Duration::from_millis(delay_ms),
                fetches: AtomicUsize::new(0),
                pasted: Mutex::new(Vec::new()),
            });
            let mut copied = files();
            copied.push(RemoteFile {
                name: "hollow/".into(),
                size: 0,
            });
            let (object, shared) = create(1, &copied, cut, events.clone()).unwrap();
            // Long enough ago for the paths to be given out too.
            *shared.placed.lock().unwrap() = Instant::now().checked_sub(NOT_A_PASTE).unwrap();

            let item: IShellItem = unsafe {
                SHCreateItemFromParsingName(&HSTRING::from(dest.path().as_os_str()), None)
            }
            .unwrap();
            let target: IDropTarget =
                unsafe { item.BindToHandler(None, &BHID_SFUIObject) }.unwrap();

            let point = POINTL { x: 0, y: 0 };
            let allowed = if cut {
                DROPEFFECT_COPY | DROPEFFECT_MOVE
            } else {
                DROPEFFECT_COPY
            };
            let mut effect = allowed;
            let enter = unsafe { target.DragEnter(&object, MK_LBUTTON, point, &mut effect) };
            eprintln!("[test] delay {delay_ms} ms: DragEnter -> {enter:?}, effect {effect:?}");

            let start = Instant::now();
            let mut effect = allowed;
            let dropped = unsafe { target.Drop(&object, MK_LBUTTON, point, &mut effect) };
            eprintln!(
                "[test] Drop -> {dropped:?}, effect {effect:?}, returned after {:?}",
                start.elapsed()
            );

            let mut ok = arrived(dest.path());
            while !ok && start.elapsed() < Duration::from_secs(30) {
                // SAFETY: plain message pump on this thread.
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
                }
                ok = arrived(dest.path());
            }
            let took = start.elapsed();
            let mut held = Vec::new();
            listing(dest.path(), dest.path(), &mut held);
            eprintln!(
                "[test] arrived={ok} after {took:?}; fetches={}, pasted={:?}; destination holds {held:?}",
                events.fetches.load(Ordering::SeqCst),
                events.pasted.lock().unwrap()
            );
            drop(target);
            drop(item);
            drop(object);
            assert!(ok, "the shell did not deliver the files: {held:?}");
            assert!(dest.path().join("hollow").is_dir(), "the empty folder");
            let moved = events.pasted.lock().unwrap().iter().any(|p| p.1);
            assert_eq!(moved, cut, "reported as a move");
        }
        unsafe { OleUninitialize() };
    }
}
