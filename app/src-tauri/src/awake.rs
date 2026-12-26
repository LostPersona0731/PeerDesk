//! Keeping this computer awake for somebody who is not at it.
//!
//! Windows sends a computer that woke up with nobody there (a Wake on LAN
//! signal, a timer) back to sleep after about two minutes, and an idle one
//! after the time in its power settings, even while somebody only watches
//! its screen. A power request holds both off for as long as it exists.

use std::sync::OnceLock;

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE},
        System::{
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerClearRequest, PowerCreateRequest,
                PowerRegisterSuspendResumeNotification, PowerRequestSystemRequired,
                PowerSetRequest,
            },
            SystemServices::POWER_REQUEST_CONTEXT_VERSION,
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
        UI::WindowsAndMessaging::{
            DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
        },
    },
    core::{PWSTR, w},
};

/// The computer does not go to sleep by itself while this exists. The screen
/// may still switch off, and a person can still send it to sleep.
pub struct Awake(HANDLE);

// SAFETY: a power request may be used and closed from any thread.
#[allow(unsafe_code)]
unsafe impl Send for Awake {}

impl Awake {
    /// `None` when Windows refuses; then the computer sleeps as it always did.
    #[allow(unsafe_code)]
    pub fn hold() -> Option<Self> {
        // Shown to an administrator by `powercfg /requests`.
        let reason = w!("PeerDesk: remote access");
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.0.cast_mut()),
            },
        };
        // SAFETY: the context and its literal outlive the call, which only
        // reads them; the handle is owned by `Self` from here on.
        let held = unsafe {
            let held = PowerCreateRequest(&context).map(Self);
            held.and_then(|h| PowerSetRequest(h.0, PowerRequestSystemRequired).map(|()| h))
        };
        held.inspect_err(|e| tracing::debug!("staying awake: {e}"))
            .ok()
    }
}

impl Drop for Awake {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: our handle, not used after this.
        unsafe {
            let _ = PowerClearRequest(self.0, PowerRequestSystemRequired);
            let _ = CloseHandle(self.0);
        }
    }
}

/// How the computer came back from sleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resumed {
    /// It is running again; whether somebody is there is not known.
    Running,
    /// Somebody is at it: Windows says so in addition, right away or once
    /// they touch it.
    Person,
}

fn resumed(event: u32) -> Option<Resumed> {
    match event {
        PBT_APMRESUMEAUTOMATIC => Some(Resumed::Running),
        PBT_APMRESUMESUSPEND => Some(Resumed::Person),
        _ => None,
    }
}

type Tell = Box<dyn Fn(Resumed) + Send + Sync>;

static TELL: OnceLock<Tell> = OnceLock::new();

/// Call `tell` whenever the computer comes back from sleep, until the program
/// ends. It runs on a thread of Windows and must return quickly. Once only.
#[allow(unsafe_code)]
pub fn on_resume(tell: impl Fn(Resumed) + Send + Sync + 'static) {
    if TELL.set(Box::new(tell)).is_err() {
        return;
    }
    let recipient = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(on_power_event),
        Context: std::ptr::null_mut(),
    };
    let mut registration = std::ptr::null_mut();
    // SAFETY: the parameters are read during the call; the callback is a
    // function of this program and is never taken back.
    let result = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE((&raw const recipient).cast_mut().cast()),
            &mut registration,
        )
    };
    if result != ERROR_SUCCESS {
        tracing::warn!("cannot hear of the computer waking up: {result:?}");
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn on_power_event(
    _context: *const std::ffi::c_void,
    event: u32,
    _setting: *const std::ffi::c_void,
) -> u32 {
    if let (Some(how), Some(tell)) = (resumed(event), TELL.get()) {
        // Nothing may unwind into Windows.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tell(how)));
    }
    ERROR_SUCCESS.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computer_can_be_held_awake_more_than_once() {
        let first = Awake::hold();
        let second = Awake::hold();
        assert!(first.is_some() && second.is_some());
    }

    #[test]
    fn only_coming_back_counts() {
        assert_eq!(resumed(PBT_APMRESUMEAUTOMATIC), Some(Resumed::Running));
        assert_eq!(resumed(PBT_APMRESUMESUSPEND), Some(Resumed::Person));
        // Going to sleep, and a change of the power source.
        assert_eq!(resumed(4), None);
        assert_eq!(resumed(10), None);
    }
}
