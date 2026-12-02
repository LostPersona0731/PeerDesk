//! Thin safe wrappers around libopus (via `unsafe-libopus`).

#![allow(unsafe_code)]

use anyhow::{Result, bail};
#[allow(clippy::unsafe_removed_from_name)]
use unsafe_libopus as ffi;

use crate::{CHANNELS, FRAME_LEN, FRAME_SAMPLES, SAMPLE_RATE};

/// Largest packet we produce; 10 ms at 510 kbit/s fits easily.
pub const MAX_PACKET: usize = 1500;

pub struct OpusEncoder(*mut ffi::OpusEncoder);

// SAFETY: the encoder state is plain heap memory owned by this value and only
// used through `&mut self`.
unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    /// Music-capable, low-delay mode (no speech-specific processing).
    pub fn new(bitrate_bps: i32) -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid arguments; the result is checked below.
        let st = unsafe {
            ffi::opus_encoder_create(
                SAMPLE_RATE as i32,
                CHANNELS as i32,
                ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY,
                &mut err,
            )
        };
        if st.is_null() || err != ffi::OPUS_OK {
            bail!("opus_encoder_create failed ({err})");
        }
        // SAFETY: `st` is a live encoder.
        let rc = unsafe { ffi::opus_encoder_ctl!(st, ffi::OPUS_SET_BITRATE_REQUEST, bitrate_bps) };
        if rc != ffi::OPUS_OK {
            // SAFETY: created above, not used afterwards.
            unsafe { ffi::opus_encoder_destroy(st) };
            bail!("opus bitrate {bitrate_bps} rejected ({rc})");
        }
        Ok(Self(st))
    }

    /// Encode one 10 ms frame of interleaved stereo samples into `out`.
    pub fn encode(&mut self, pcm: &[i16], out: &mut Vec<u8>) -> Result<()> {
        anyhow::ensure!(pcm.len() == FRAME_LEN, "expected {FRAME_LEN} samples");
        out.resize(MAX_PACKET, 0);
        // SAFETY: buffers are valid for the given lengths.
        let n = unsafe {
            ffi::opus_encode(
                self.0,
                pcm.as_ptr(),
                FRAME_SAMPLES as i32,
                out.as_mut_ptr(),
                MAX_PACKET as i32,
            )
        };
        if n < 0 {
            bail!("opus_encode failed ({n})");
        }
        out.truncate(n as usize);
        Ok(())
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_encoder_create, destroyed exactly once.
        unsafe { ffi::opus_encoder_destroy(self.0) };
    }
}

pub struct OpusDecoder(*mut ffi::OpusDecoder);

// SAFETY: as for the encoder.
unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    pub fn new() -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid arguments; checked below.
        let st = unsafe { ffi::opus_decoder_create(SAMPLE_RATE as i32, CHANNELS as i32, &mut err) };
        if st.is_null() || err != ffi::OPUS_OK {
            bail!("opus_decoder_create failed ({err})");
        }
        Ok(Self(st))
    }

    /// Decode one packet into interleaved samples (appended to `out`).
    /// `None` = the packet was lost: Opus conceals the gap.
    pub fn decode(&mut self, packet: Option<&[u8]>, out: &mut Vec<i16>) -> Result<()> {
        let start = out.len();
        // Room for the longest Opus frame (120 ms).
        out.resize(start + 5760 * CHANNELS, 0);
        let (ptr, len) = packet.map_or((std::ptr::null(), 0), |p| (p.as_ptr(), p.len() as i32));
        let frame = if packet.is_some() {
            5760
        } else {
            FRAME_SAMPLES as i32
        };
        // SAFETY: `out` has room for `frame` samples per channel.
        let n = unsafe { ffi::opus_decode(self.0, ptr, len, out[start..].as_mut_ptr(), frame, 0) };
        if n < 0 {
            out.truncate(start);
            bail!("opus_decode failed ({n})");
        }
        out.truncate(start + n as usize * CHANNELS);
        Ok(())
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_decoder_create, destroyed exactly once.
        unsafe { ffi::opus_decoder_destroy(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_roundtrip() {
        let mut enc = OpusEncoder::new(128_000).unwrap();
        let mut dec = OpusDecoder::new().unwrap();
        let mut packet = Vec::new();
        let mut pcm_out = Vec::new();
        let mut total_in = Vec::new();
        for f in 0..50 {
            let frame: Vec<i16> = (0..FRAME_SAMPLES)
                .flat_map(|i| {
                    let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                    let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
                    [s, s]
                })
                .collect();
            enc.encode(&frame, &mut packet).unwrap();
            assert!(
                !packet.is_empty() && packet.len() < 400,
                "{} bytes",
                packet.len()
            );
            dec.decode(Some(&packet), &mut pcm_out).unwrap();
            total_in.extend_from_slice(&frame);
        }
        // One lost packet is concealed with a full frame.
        let before = pcm_out.len();
        dec.decode(None, &mut pcm_out).unwrap();
        assert_eq!(pcm_out.len() - before, FRAME_LEN);

        // Energy survives encoding (codec delay makes sample-exact comparison moot).
        let energy =
            |s: &[i16]| s.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / s.len() as f64;
        let (a, b) = (
            energy(&total_in[FRAME_LEN * 10..]),
            energy(&pcm_out[FRAME_LEN * 10..FRAME_LEN * 50]),
        );
        assert!((b / a - 1.0).abs() < 0.2, "energy in {a:.0} out {b:.0}");
    }
}
