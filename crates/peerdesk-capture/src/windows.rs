use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use windows::{
    Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW},
    core::HSTRING,
};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame as WgcFrame,
    graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl},
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

use crate::{CaptureConfig, FrameSlot, MonitorInfo};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

struct Handler {
    slot: Arc<FrameSlot>,
    /// Cleared when this capture is being replaced: its end must not close
    /// the slot the new capture keeps filling.
    live: Arc<AtomicBool>,
    /// Scratch buffer for un-padding rows.
    scratch: Vec<u8>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = (Arc<FrameSlot>, Arc<AtomicBool>);
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let (slot, live) = ctx.flags;
        Ok(Self {
            slot,
            live,
            scratch: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut WgcFrame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if !self.live.load(Ordering::Relaxed) {
            return Ok(());
        }
        let width = frame.width();
        let height = frame.height();
        let buffer = frame.buffer()?;
        let scratch = &mut self.scratch;
        let live = &self.live;
        self.slot.put(|out| {
            let packed = buffer.as_nopadding_buffer(scratch);
            out.clear();
            out.extend_from_slice(packed);
            // Replaced meanwhile: this may be a monitor no longer shared.
            live.load(Ordering::Relaxed).then_some((width, height))
        });
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        if self.live.load(Ordering::Relaxed) {
            self.slot.close();
        }
        Ok(())
    }
}

/// Running capture session. Stops when dropped.
pub struct Capturer {
    control: Option<CaptureControl<Handler, BoxError>>,
    live: Arc<AtomicBool>,
    slot: Arc<FrameSlot>,
    /// Windows' device name of the captured monitor (`\\.\DISPLAY1`), to
    /// notice when it goes away (a laptop lid closed, a cable pulled).
    device: Option<String>,
    /// [`MonitorInfo::id`] of the captured monitor.
    id: Option<String>,
}

impl Capturer {
    pub fn start(cfg: CaptureConfig) -> Result<(Self, Arc<FrameSlot>)> {
        let slot = Arc::new(FrameSlot::default());
        Ok((Self::start_into(cfg, slot.clone())?, slot))
    }

    /// Not capturing yet, as after [`Self::pause`].
    pub fn idle() -> (Self, Arc<FrameSlot>) {
        let slot = Arc::new(FrameSlot::default());
        slot.close();
        let new = Self {
            control: None,
            live: Arc::new(AtomicBool::new(false)),
            slot: slot.clone(),
            device: None,
            id: None,
        };
        (new, slot)
    }

    /// Replace the running capture with one using `cfg` (e.g. cursor on/off,
    /// another monitor), feeding the same slot, so the consumer does not
    /// notice. A slot the old capture closed when it ended opens again. When
    /// the new one does not start, the old one goes on.
    pub fn restart(&mut self, cfg: CaptureConfig) -> Result<()> {
        // First silence the old capture: none of its frames may come after
        // the new one's, or show a monitor that is no longer shared.
        let was_live = self.live.swap(false, Ordering::Relaxed);
        let waiting = self.slot.clear();
        let new = match Self::start_into(cfg, self.slot.clone()) {
            Ok(new) => new,
            Err(e) => {
                self.live.store(was_live, Ordering::Relaxed);
                self.slot.put_back(waiting);
                // It may have ended while nobody listened.
                if self.control.as_ref().is_none_or(|c| c.is_finished()) {
                    self.slot.close();
                }
                return Err(e);
            }
        };
        // Stops the old capture; not "live" any more, so the slot stays open.
        let old = std::mem::replace(self, new);
        drop(old);
        self.slot.reopen();
        Ok(())
    }

    /// Stop capturing and forget the frame waiting, until [`Self::restart`].
    /// The slot closes.
    pub fn pause(&mut self) {
        self.live.store(false, Ordering::Relaxed);
        self.shutdown();
        self.slot.clear();
        self.slot.close();
    }

    /// Is this the monitor being captured ([`MonitorInfo::id`])?
    pub fn shows(&self, id: &str) -> bool {
        self.control.is_some() && self.id.as_deref() == Some(id)
    }

    /// Where the captured monitor is in the list now; `None` while paused.
    pub fn index(&self) -> Option<usize> {
        self.control.as_ref()?;
        find_monitor(self.id.as_deref()?)
    }

    /// Is the captured monitor still part of the desktop? False once Windows
    /// took it away; true when that can't be told.
    pub fn is_present(&self) -> bool {
        let Some(device) = &self.device else {
            return true;
        };
        match Monitor::enumerate() {
            Ok(list) => list
                .iter()
                .any(|m| m.device_name().is_ok_and(|d| &d == device)),
            Err(_) => true,
        }
    }

    fn start_into(cfg: CaptureConfig, slot: Arc<FrameSlot>) -> Result<Self> {
        let monitor = if let Some(id) = &cfg.only {
            Monitor::enumerate()
                .map_err(|e| anyhow!("listing monitors: {e}"))?
                .into_iter()
                .find(|m| monitor_id(m).as_ref() == Some(id))
                .context("the only monitor that may be shared is not connected")?
        } else if cfg.monitor == 0 {
            Monitor::primary().context("no primary monitor")?
        } else {
            Monitor::from_index(cfg.monitor)
                .with_context(|| format!("monitor {} not found", cfg.monitor))?
        };
        let device = monitor.device_name().ok();
        let id = monitor_id(&monitor);
        let live = Arc::new(AtomicBool::new(true));
        let interval = Duration::from_secs_f64(1.0 / f64::from(cfg.max_fps.clamp(1, 240)));
        let settings = Settings::new(
            monitor,
            if cfg.cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            },
            // No yellow border around the shared screen, where Windows lets us
            // choose (not on Windows 10): asking anyway fails the capture.
            if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
                DrawBorderSettings::WithoutBorder
            } else {
                DrawBorderSettings::Default
            },
            SecondaryWindowSettings::Default,
            if limits_rate() {
                MinimumUpdateIntervalSettings::Custom(interval)
            } else {
                MinimumUpdateIntervalSettings::Default
            },
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            (slot.clone(), live.clone()),
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|e| anyhow!("failed to start screen capture: {e}"))?;
        Ok(Self {
            control: Some(control),
            live,
            slot,
            device,
            id,
        })
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(control) = self.control.take()
            && let Err(e) = control.stop()
        {
            tracing::warn!("stopping capture: {e}");
        }
        if self.live.load(Ordering::Relaxed) {
            self.slot.close();
        }
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Whether Windows keeps captures to [`CaptureConfig::max_fps`]. Versions
/// before Windows 11 24H2 cannot: whoever takes the frames has to.
pub fn limits_rate() -> bool {
    GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false)
}

/// Windows' path of the monitor device, which names the device and connector;
/// the name of the desktop's display (`\\.\DISPLAY1`) when it has none.
#[allow(unsafe_code)]
fn monitor_id(m: &Monitor) -> Option<String> {
    /// `EDD_GET_DEVICE_INTERFACE_NAME`
    const INTERFACE_NAME: u32 = 1;
    let display = m.device_name().ok()?;
    let mut dev = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: a valid string and a properly sized struct to fill.
    let found =
        unsafe { EnumDisplayDevicesW(&HSTRING::from(&display), 0, &mut dev, INTERFACE_NAME) };
    let end = dev.DeviceID.iter().position(|c| *c == 0).unwrap_or(0);
    if !found.as_bool() || end == 0 {
        return Some(display);
    }
    Some(String::from_utf16_lossy(&dev.DeviceID[..end]))
}

/// Index of the monitor `id` ([`MonitorInfo::id`]), if it is connected.
pub fn find_monitor(id: &str) -> Option<usize> {
    let list = Monitor::enumerate().ok()?;
    let at = list
        .iter()
        .position(|m| monitor_id(m).as_deref() == Some(id))?;
    Some(at + 1)
}

/// Index of the main screen among [`monitors`].
pub fn primary_index() -> Option<usize> {
    let main = Monitor::primary().ok()?.device_name().ok()?;
    let list = Monitor::enumerate().ok()?;
    let at = list
        .iter()
        .position(|m| m.device_name().is_ok_and(|d| d == main))?;
    Some(at + 1)
}

pub fn monitors() -> Result<Vec<MonitorInfo>> {
    let list = Monitor::enumerate().map_err(|e| anyhow!("listing monitors: {e}"))?;
    Ok(list
        .into_iter()
        .enumerate()
        .map(|(i, m)| MonitorInfo {
            index: i + 1,
            id: monitor_id(&m).unwrap_or_default(),
            name: m
                .name()
                .or_else(|_| m.device_name())
                .unwrap_or_else(|_| format!("Monitor {}", i + 1)),
            width: m.width().unwrap_or(0),
            height: m.height().unwrap_or(0),
        })
        .collect())
}
