use anyhow::{Context, Result, anyhow};
use openh264::{
    OpenH264API, Timestamp,
    decoder::Decoder,
    encoder::{
        BitRate, Complexity, Encoder as Oh264, EncoderConfig as Oh264Config, FrameRate, FrameType,
        IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
    },
    formats::{BgraSliceU8, YUVBuffer, YUVSource},
};

use crate::{EncodedFrame, Encoder, EncoderConfig};

/// CPU H.264 encoder tuned for low-latency screen content.
pub struct OpenH264Encoder {
    enc: Oh264,
    yuv: YUVBuffer,
    cfg: EncoderConfig,
    force_keyframe: bool,
    /// Multi-slice mode is switched on after the first frame initialised the encoder.
    slices_applied: bool,
}

impl OpenH264Encoder {
    pub fn new(cfg: EncoderConfig) -> Result<Self> {
        anyhow::ensure!(
            cfg.width.is_multiple_of(2) && cfg.height.is_multiple_of(2),
            "H.264 4:2:0 needs even dimensions, got {}x{}",
            cfg.width,
            cfg.height
        );
        let config = Oh264Config::new()
            // "Camera" mode is ~4x faster than openh264's screen-content mode
            // at similar size for desktop content (measured on 1080p screenshots).
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(cfg.bitrate_kbps.saturating_mul(1000)))
            .max_frame_rate(FrameRate::from_hz(cfg.fps as f32))
            // Never drop frames silently; we already drop at the capture side.
            .skip_frames(false)
            .complexity(Complexity::Low)
            // No periodic IDR: streams are reliable, keyframes only on request.
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .num_threads(cfg.threads.max(1))
            .vui(VuiConfig::bt709());
        let enc = Oh264::with_api_config(OpenH264API::from_source(), config)
            .context("creating openh264 encoder")?;
        Ok(Self {
            enc,
            yuv: YUVBuffer::new(cfg.width as usize, cfg.height as usize),
            cfg,
            force_keyframe: false,
            slices_applied: false,
        })
    }
}

impl Encoder for OpenH264Encoder {
    fn encode(&mut self, bgra: &[u8], timestamp_ms: u64) -> Result<Option<EncodedFrame>> {
        let dims = (self.cfg.width as usize, self.cfg.height as usize);
        anyhow::ensure!(bgra.len() == dims.0 * dims.1 * 4, "frame size mismatch");
        self.yuv.read_bgra8(BgraSliceU8::new(bgra, dims));
        if std::mem::take(&mut self.force_keyframe) {
            self.enc.force_intra_frame();
        }
        let bs = self
            .enc
            .encode_at(&self.yuv, Timestamp::from_millis(timestamp_ms))
            .map_err(|e| anyhow!("encode failed: {e}"))?;
        let frame_type = bs.frame_type();
        let mut data = Vec::new();
        bs.write_vec(&mut data);
        if !self.slices_applied {
            self.slices_applied = true;
            if self.cfg.threads > 1 {
                enable_slices(&mut self.enc, self.cfg.threads);
            }
        }
        let keyframe = match frame_type {
            FrameType::Skip | FrameType::Invalid => return Ok(None),
            FrameType::IDR | FrameType::I => true,
            _ => false,
        };
        if data.is_empty() {
            return Ok(None);
        }
        Ok(Some(EncodedFrame { data, keyframe }))
    }

    fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    #[allow(unsafe_code)]
    fn set_bitrate(&mut self, kbps: u32) -> Result<()> {
        use openh264_sys2::{ENCODER_OPTION_BITRATE, SBitrateInfo, SPATIAL_LAYER_ALL};
        let mut info = SBitrateInfo {
            iLayer: SPATIAL_LAYER_ALL,
            iBitrate: i32::try_from(kbps.saturating_mul(1000)).unwrap_or(i32::MAX),
        };
        // SAFETY: plain C struct passed by pointer to the initialised encoder.
        let rc = unsafe {
            self.enc
                .raw_api()
                .set_option(ENCODER_OPTION_BITRATE, (&raw mut info).cast())
        };
        anyhow::ensure!(rc == 0, "openh264 rejected bitrate {kbps} kbit/s ({rc})");
        self.cfg.bitrate_kbps = kbps;
        Ok(())
    }

    fn config(&self) -> EncoderConfig {
        self.cfg
    }
}

/// CPU H.264 decoder (used by the CLI viewer and tests; the app decodes with WebCodecs).
pub struct OpenH264Decoder {
    dec: Decoder,
}

impl OpenH264Decoder {
    pub fn new() -> Result<Self> {
        Ok(Self {
            dec: Decoder::new().context("creating openh264 decoder")?,
        })
    }

    /// Decode one access unit into tightly packed RGBA. Returns the frame size,
    /// or `None` if the decoder needs more data.
    pub fn decode_rgba(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<Option<(u32, u32)>> {
        let Some(yuv) = self
            .dec
            .decode(packet)
            .map_err(|e| anyhow!("decode failed: {e}"))?
        else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        out.resize(w * h * 4, 0);
        yuv.write_rgba8(out);
        Ok(Some((w as u32, h as u32)))
    }
}

/// The openh264 crate always configures a single slice, which keeps every
/// encoder thread but one idle. Split the picture into `n` slices so they can
/// be encoded in parallel (about 1.7x faster on 1080p with 4 slices).
#[allow(unsafe_code)]
fn enable_slices(enc: &mut Oh264, n: u16) {
    use openh264_sys2::{ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, SEncParamExt, SM_FIXEDSLCNUM_SLICE};
    // SAFETY: the encoder is initialised (one frame was encoded); GetOption fills a
    // plain C struct which we modify and hand straight back to SetOption.
    unsafe {
        let api = enc.raw_api();
        let mut p: SEncParamExt = std::mem::zeroed();
        if api.get_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, (&raw mut p).cast()) != 0 {
            return;
        }
        p.sSpatialLayers[0].sSliceArgument.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
        p.sSpatialLayers[0].sSliceArgument.uiSliceNum = u32::from(n);
        p.iMultipleThreadIdc = n;
        api.set_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, (&raw mut p).cast());
    }
    enc.force_intra_frame();
}
