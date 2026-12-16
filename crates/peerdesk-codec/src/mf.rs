//! Hardware H.264 encoding through Windows Media Foundation.
//!
//! Media Foundation exposes the GPU vendors' encoders (NVIDIA NVENC, AMD AMF,
//! Intel Quick Sync) as hardware MFTs, so one code path covers all of them and
//! no vendor SDK is needed at build or run time.
//!
//! Hardware MFTs are asynchronous: they ask for input and announce output via
//! events. [`MfEncoder::encode`] wraps that into "one frame in, one access unit
//! out", which low-latency mode delivers without frame delay.

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
            Variant::VARIANT,
        },
    },
    core::{GUID, Interface, PWSTR},
};
use yuv::{
    BufferStoreMut, YuvBiPlanarImageMut, YuvConversionMode, YuvRange, YuvStandardMatrix,
    bgra_to_yuv_nv12,
};

use crate::{EncodedFrame, Encoder, EncoderConfig};

/// How long to wait for the encoder to produce a frame before giving up on it
/// for this call (it is returned with the next call instead).
const OUTPUT_TIMEOUT: Duration = Duration::from_millis(100);

/// Name of the first hardware H.264 encoder, if the machine has one.
pub fn hardware_encoder_name() -> Option<String> {
    init().ok()?;
    let list = enum_hardware_encoders().ok()?;
    list.first().map(friendly_name)
}

pub struct MfEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    cfg: EncoderConfig,
    name: String,
    /// The MFT allocates output samples itself (usual for hardware encoders).
    provides_samples: bool,
    output_size: u32,
    /// "Need input" events received but not yet answered.
    input_credits: u32,
    /// SPS/PPS from the output type, for encoders that do not repeat them inline.
    sequence_header: Vec<u8>,
    force_keyframe: bool,
    frame_index: u64,
    started: Instant,
}

// SAFETY: the MFT is created with MF_TRANSFORM_ASYNC_UNLOCK on a COM MTA
// thread and only ever used from the single encoder thread that owns it.
unsafe impl Send for MfEncoder {}

impl MfEncoder {
    pub fn new(cfg: EncoderConfig) -> Result<Self> {
        anyhow::ensure!(
            cfg.width.is_multiple_of(2) && cfg.height.is_multiple_of(2),
            "H.264 4:2:0 needs even dimensions, got {}x{}",
            cfg.width,
            cfg.height
        );
        init()?;
        let candidates = enum_hardware_encoders()?;
        let mut last_err = anyhow!("no hardware H.264 encoder found");
        for activate in candidates {
            let name = friendly_name(&activate);
            match unsafe { Self::create(&activate, cfg, name.clone()) } {
                Ok(enc) => return Ok(enc),
                Err(e) => {
                    tracing::debug!("hardware encoder {name} unusable: {e:#}");
                    last_err = e.context(name);
                }
            }
        }
        Err(last_err)
    }

    /// Encoder name as reported by the driver, e.g. "NVIDIA H.264 Encoder MFT".
    pub fn name(&self) -> &str {
        &self.name
    }

    unsafe fn create(activate: &IMFActivate, cfg: EncoderConfig, name: String) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject().context("activate MFT")?;
            let attrs = transform.GetAttributes().context("MFT attributes")?;
            attrs
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .context("unlock async MFT")?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let events: IMFMediaEventGenerator =
                transform.cast().context("MFT is not asynchronous")?;
            let codec: Option<ICodecAPI> = transform.cast().ok();

            // Codec settings that must be in place before the media types.
            if let Some(c) = &codec {
                set_u32(c, &CODECAPI_AVLowLatencyMode, 1);
                set_u32(
                    c,
                    &CODECAPI_AVEncCommonRateControlMode,
                    // Low-delay VBR: spends little on an unchanged screen, unlike CBR.
                    eAVEncCommonRateControlMode_LowDelayVBR.0 as u32,
                );
                set_u32(c, &CODECAPI_AVEncCommonMeanBitRate, cfg.bitrate_kbps * 1000);
                set_u32(c, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
                // One reference frame: lower latency, small decoder buffer.
                set_u32(c, &CODECAPI_AVEncVideoMaxNumRefFrame, 1);
                // Keyframes only on request: the stream is reliable.
                set_u32(c, &CODECAPI_AVEncMPVGOPSize, 0);
            }

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_kbps * 1000)?;
            set_video_format(&out_type, cfg)?;
            out_type.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                if cfg.high_profile {
                    eAVEncH264VProfile_High.0 as u32
                } else {
                    eAVEncH264VProfile_ConstrainedBase.0 as u32
                },
            )?;
            transform
                .SetOutputType(0, &out_type, 0)
                .context("set H.264 output type")?;

            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            set_video_format(&in_type, cfg)?;
            transform
                .SetInputType(0, &in_type, 0)
                .context("set NV12 input type")?;

            let sequence_header = transform
                .GetOutputCurrentType(0)
                .ok()
                .and_then(|t| blob(&t, &MF_MT_MPEG_SEQUENCE_HEADER))
                .unwrap_or_default();

            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;

            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                transform,
                events,
                codec,
                cfg,
                name,
                provides_samples,
                output_size: info.cbSize.max(cfg.width * cfg.height),
                input_credits: 0,
                sequence_header,
                force_keyframe: true,
                frame_index: 0,
                started: Instant::now(),
            })
        }
    }

    /// Next event without blocking.
    fn poll_event(&self) -> Result<Option<IMFMediaEvent>> {
        match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(e) => Ok(Some(e)),
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
            Err(e) => Err(e).context("MFT event"),
        }
    }

    /// Wait until the encoder wants input, collecting any output on the way.
    fn wait_for_input(&mut self, out: &mut Vec<u8>, keyframe: &mut bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.input_credits == 0 {
            match self.poll_event()? {
                Some(ev) => {
                    self.on_event(&ev, out, keyframe)?;
                }
                None if Instant::now() > deadline => bail!("hardware encoder stalled"),
                None => std::thread::sleep(Duration::from_micros(200)),
            }
        }
        Ok(())
    }

    fn on_event(
        &mut self,
        ev: &IMFMediaEvent,
        out: &mut Vec<u8>,
        keyframe: &mut bool,
    ) -> Result<bool> {
        let kind = unsafe { ev.GetType()? };
        if kind == METransformNeedInput.0 as u32 {
            self.input_credits += 1;
            Ok(false)
        } else if kind == METransformHaveOutput.0 as u32 {
            self.drain_output(out, keyframe)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn drain_output(&mut self, out: &mut Vec<u8>, keyframe: &mut bool) -> Result<()> {
        unsafe {
            let sample = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                Some(s)
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let res = self.transform.ProcessOutput(0, &mut buffers, &mut status);
            let sample = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
            drop(std::mem::ManuallyDrop::take(&mut buffers[0].pEvents));
            if let Err(e) = res {
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    // Output type renegotiation: accept what the encoder offers.
                    let t = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &t, 0)?;
                    return Ok(());
                }
                return Err(e).context("ProcessOutput");
            }
            let Some(sample) = sample else {
                return Ok(());
            };
            if sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 {
                *keyframe = true;
            }
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut len))?;
            out.extend_from_slice(std::slice::from_raw_parts(ptr, len as usize));
            buf.Unlock()?;
        }
        Ok(())
    }

    fn make_sample(&self, bgra: &[u8]) -> Result<IMFSample> {
        let (w, h) = (self.cfg.width, self.cfg.height);
        let y_len = (w * h) as usize;
        let total = y_len + y_len / 2;
        unsafe {
            let buffer = MFCreateMemoryBuffer(total as u32)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let dst = std::slice::from_raw_parts_mut(ptr, total);
            let (y, uv) = dst.split_at_mut(y_len);
            let mut image = YuvBiPlanarImageMut {
                y_plane: BufferStoreMut::Borrowed(y),
                y_stride: w,
                uv_plane: BufferStoreMut::Borrowed(uv),
                uv_stride: w,
                width: w,
                height: h,
            };
            let conv = bgra_to_yuv_nv12(
                &mut image,
                bgra,
                w * 4,
                YuvRange::Limited,
                YuvStandardMatrix::Bt709,
                YuvConversionMode::Balanced,
            );
            buffer.Unlock()?;
            conv.map_err(|e| anyhow!("BGRA to NV12: {e:?}"))?;
            buffer.SetCurrentLength(total as u32)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // 100 ns units.
            let t = self.started.elapsed().as_nanos() as i64 / 100;
            sample.SetSampleTime(t)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.cfg.fps.max(1)))?;
            Ok(sample)
        }
    }
}

impl Encoder for MfEncoder {
    fn encode(&mut self, bgra: &[u8], _timestamp_ms: u64) -> Result<Option<EncodedFrame>> {
        let (w, h) = (self.cfg.width as usize, self.cfg.height as usize);
        anyhow::ensure!(bgra.len() == w * h * 4, "frame size mismatch");

        let mut data = Vec::new();
        let mut keyframe = false;
        self.wait_for_input(&mut data, &mut keyframe)?;

        if std::mem::take(&mut self.force_keyframe)
            && let Some(c) = &self.codec
        {
            set_u32(c, &CODECAPI_AVEncVideoForceKeyFrame, 1);
        }
        let sample = self.make_sample(bgra)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
        self.input_credits -= 1;
        self.frame_index += 1;

        // Wait for this frame's output.
        let deadline = Instant::now() + OUTPUT_TIMEOUT;
        let mut got_output = !data.is_empty();
        while !got_output {
            match self.poll_event()? {
                Some(ev) => got_output |= self.on_event(&ev, &mut data, &mut keyframe)?,
                None if Instant::now() > deadline => break,
                None => std::thread::sleep(Duration::from_micros(100)),
            }
        }
        if data.is_empty() {
            return Ok(None);
        }
        // CBR pads with filler NAL units; they carry nothing, so do not send them.
        let mut data = strip_nal_types(&data, &[9, 12]);
        if keyframe && !self.sequence_header.is_empty() && !has_sps(&data) {
            let mut with_header = self.sequence_header.clone();
            with_header.extend_from_slice(&data);
            data = with_header;
        }
        Ok(Some(EncodedFrame { data, keyframe }))
    }

    fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<()> {
        let c = self
            .codec
            .as_ref()
            .context("encoder does not support bitrate changes")?;
        let v = VARIANT::from(kbps * 1000);
        unsafe { c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v) }.context("set mean bitrate")?;
        self.cfg.bitrate_kbps = kbps;
        Ok(())
    }

    fn config(&self) -> EncoderConfig {
        self.cfg
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

pub(crate) fn init() -> Result<()> {
    unsafe {
        // S_FALSE (already initialised) is fine; RPC_E_CHANGED_MODE means an
        // STA thread, where hardware MFTs still work in practice.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup")?;
    }
    Ok(())
}

fn enum_hardware_encoders() -> Result<Vec<IMFActivate>> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&output),
            &mut raw,
            &mut count,
        )
        .context("MFTEnumEx")?;
        let mut list = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = std::ptr::read(raw.add(i)) {
                list.push(a);
            }
        }
        if !raw.is_null() {
            CoTaskMemFree(Some(raw as *const _));
        }
        // Laptops often have an integrated and a discrete GPU; Windows lists
        // them in arbitrary order. Prefer the discrete NVIDIA / AMD encoder.
        list.sort_by_key(|a| vendor_rank(&friendly_name(a)));
        Ok(list)
    }
}

/// Lower is better.
fn vendor_rank(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n.contains("nvidia") {
        0
    } else if n.contains("amd") {
        1
    } else if n.contains("intel") || n.contains("quick") {
        2
    } else {
        3
    }
}

/// Names of all hardware H.264 encoders, best first.
pub fn hardware_encoder_names() -> Vec<String> {
    if init().is_err() {
        return Vec::new();
    }
    enum_hardware_encoders()
        .map(|l| l.iter().map(friendly_name).collect())
        .unwrap_or_default()
}

fn friendly_name(a: &IMFActivate) -> String {
    unsafe {
        let mut s = PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len)
            .is_err()
        {
            return "hardware encoder".into();
        }
        let name = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0 as *const _));
        name
    }
}

fn set_video_format(t: &IMFMediaType, cfg: EncoderConfig) -> Result<()> {
    unsafe {
        t.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(cfg.width) << 32) | u64::from(cfg.height),
        )?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(cfg.fps.max(1)) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // Same colour signalling as the CPU encoder (BT.709, limited range).
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    }
    Ok(())
}

fn set_u32(c: &ICodecAPI, api: &GUID, value: u32) {
    let v = VARIANT::from(value);
    if let Err(e) = unsafe { c.SetValue(api, &v) } {
        tracing::debug!("codec option {api:?} not supported: {e}");
    }
}

fn blob(t: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    unsafe {
        let len = t.GetBlobSize(key).ok()?;
        let mut v = vec![0u8; len as usize];
        t.GetBlob(key, &mut v, None).ok()?;
        Some(v)
    }
}

/// Remove NAL units of the given types (e.g. 9 = access unit delimiter,
/// 12 = filler) from an Annex B access unit.
pub(crate) fn strip_nal_types(data: &[u8], drop: &[u8]) -> Vec<u8> {
    // Start offsets of every NAL unit (position of its 00 00 01 start code).
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            let s = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((s, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(data.len());
    for (n, &(s, payload)) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(data.len(), |&(next, _)| next);
        let kind = data.get(payload).map_or(0, |b| b & 0x1f);
        if !drop.contains(&kind) {
            out.extend_from_slice(&data[s..end]);
        }
    }
    out
}

/// Does this Annex B access unit contain an SPS NAL unit?
fn has_sps(data: &[u8]) -> bool {
    data.windows(4)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_filler_and_delimiters() {
        let au = [
            0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x65, 1, 2, 0, 0, 1, 0x0c, 0xff, 0xff,
        ];
        assert_eq!(strip_nal_types(&au, &[9, 12]), vec![0, 0, 0, 1, 0x65, 1, 2]);
    }

    #[test]
    fn sps_detection() {
        assert!(has_sps(&[0, 0, 0, 1, 0x67, 1, 2]));
        assert!(!has_sps(&[0, 0, 0, 1, 0x65, 1, 2]));
    }
}
