use std::{sync::Arc, time::Duration};

use anyhow::{Context as _, Result, anyhow};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame as WgcFrame,
    graphics_capture_api::InternalCaptureControl,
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
    /// Scratch buffer for un-padding rows.
    scratch: Vec<u8>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Arc<FrameSlot>;
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            slot: ctx.flags,
            scratch: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut WgcFrame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let width = frame.width();
        let height = frame.height();
        let buffer = frame.buffer()?;
        let scratch = &mut self.scratch;
        self.slot.put(|out| {
            let packed = buffer.as_nopadding_buffer(scratch);
            out.clear();
            out.extend_from_slice(packed);
            Some((width, height))
        });
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.slot.close();
        Ok(())
    }
}

/// Running capture session. Stops when dropped.
pub struct Capturer {
    control: Option<CaptureControl<Handler, BoxError>>,
    slot: Arc<FrameSlot>,
}

impl Capturer {
    pub fn start(cfg: CaptureConfig) -> Result<(Self, Arc<FrameSlot>)> {
        let monitor = if cfg.monitor == 0 {
            Monitor::primary().context("no primary monitor")?
        } else {
            Monitor::from_index(cfg.monitor)
                .with_context(|| format!("monitor {} not found", cfg.monitor))?
        };
        let slot = Arc::new(FrameSlot::default());
        let interval = Duration::from_secs_f64(1.0 / f64::from(cfg.max_fps.clamp(1, 240)));
        let settings = Settings::new(
            monitor,
            if cfg.cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            },
            // No yellow border around the shared screen.
            DrawBorderSettings::WithoutBorder,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Custom(interval),
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            slot.clone(),
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|e| anyhow!("failed to start screen capture: {e}"))?;
        Ok((
            Self {
                control: Some(control),
                slot: slot.clone(),
            },
            slot,
        ))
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
        self.slot.close();
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn monitors() -> Result<Vec<MonitorInfo>> {
    let list = Monitor::enumerate().map_err(|e| anyhow!("listing monitors: {e}"))?;
    Ok(list
        .into_iter()
        .enumerate()
        .map(|(i, m)| MonitorInfo {
            index: i + 1,
            name: m
                .name()
                .or_else(|_| m.device_name())
                .unwrap_or_else(|_| format!("Monitor {}", i + 1)),
            width: m.width().unwrap_or(0),
            height: m.height().unwrap_or(0),
        })
        .collect())
}
