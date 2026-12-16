//! Video codec layer: scaling, H.264 encode and decode.
//!
//! The default encoder is Cisco's openh264 (CPU, built from source, BSD).
//! x264 and NVENC backends plug in behind the same [`Encoder`] trait later.

mod h264;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
pub mod mp4;
mod scale;

pub use h264::{OpenH264Decoder, OpenH264Encoder};
/// Hybrid-GPU laptops (NVIDIA Optimus, AMD PowerXpress) run programs on the
/// integrated GPU unless the executable exports these symbols. NVIDIA's
/// encoder refuses to start otherwise. Executables export them with
/// `/EXPORT:NvOptimusEnablement /EXPORT:AmdPowerXpressRequestHighPerformance`
/// (see their build.rs).
#[cfg(windows)]
#[allow(unsafe_code, non_upper_case_globals)]
#[unsafe(no_mangle)]
#[used]
pub static NvOptimusEnablement: u32 = 1;

#[cfg(windows)]
#[allow(unsafe_code, non_upper_case_globals)]
#[unsafe(no_mangle)]
#[used]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;

#[cfg(windows)]
pub use mf::{MfEncoder, hardware_encoder_name, hardware_encoder_names};
pub use scale::{Scaler, fit_within};

/// Available encoder backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderKind {
    /// CPU, Cisco openh264 (default, always available).
    #[default]
    OpenH264,
    /// CPU, x264 (planned).
    X264,
    /// NVIDIA GPU (planned).
    Nvenc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Encoder threads; 0 = automatic.
    pub threads: u16,
    /// Use H.264 High profile (CABAC, 8x8 transform: ~10-15% smaller at the
    /// same quality). Only if the viewer's decoder supports it; openh264's
    /// decoder does not handle CABAC reliably. Ignored by openh264.
    pub high_profile: bool,
}

/// One encoded H.264 access unit (Annex B).
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

pub trait Encoder: Send {
    /// Encode one BGRA frame of exactly `width x height` (the configured size).
    /// `None` when the encoder decided to skip the frame.
    fn encode(&mut self, bgra: &[u8], timestamp_ms: u64) -> anyhow::Result<Option<EncodedFrame>>;
    /// Force the next frame to be a keyframe (new viewer, decoder error).
    fn request_keyframe(&mut self);
    /// Change the target bitrate on the fly (adaptive bitrate).
    fn set_bitrate(&mut self, kbps: u32) -> anyhow::Result<()>;
    fn config(&self) -> EncoderConfig;
}

/// Reasonable default bitrate for low-latency screen content.
/// About 0.12 bit per pixel per frame, clamped to 2..=60 Mbit/s.
pub fn default_bitrate_kbps(width: u32, height: u32, fps: u32) -> u32 {
    // Sharp text needs more than camera video; the adaptive controller
    // lowers this whenever the network cannot carry it.
    let bps = f64::from(width) * f64::from(height) * f64::from(fps) * 0.15;
    ((bps / 1000.0) as u32).clamp(2_000, 80_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_defaults() {
        assert_eq!(default_bitrate_kbps(1920, 1080, 60), 18_662);
        assert_eq!(default_bitrate_kbps(640, 360, 5), 2_000);
        assert_eq!(default_bitrate_kbps(3840, 2160, 60), 74_649);
    }

    /// Encode a synthetic moving pattern, decode it and compare.
    #[test]
    fn encode_decode_roundtrip() {
        let (w, h) = (320u32, 240u32);
        let mut enc = OpenH264Encoder::new(EncoderConfig {
            width: w,
            height: h,
            fps: 30,
            bitrate_kbps: 2_000,
            threads: 1,
            high_profile: false,
        })
        .unwrap();
        let mut dec = OpenH264Decoder::new().unwrap();
        let mut rgba = Vec::new();
        let mut decoded = 0;
        for i in 0..10u32 {
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for (p, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = (p as u32 % w + i * 8) % w;
                px.copy_from_slice(&[(x % 256) as u8, 80, 200, 255]);
            }
            let Some(frame) = enc.encode(&bgra, u64::from(i) * 33).unwrap() else {
                continue;
            };
            if i == 0 {
                assert!(frame.keyframe);
            }
            if let Some((dw, dh)) = dec.decode_rgba(&frame.data, &mut rgba).unwrap() {
                assert_eq!((dw, dh), (w, h));
                decoded += 1;
                // BGRA [_, 80, 200] means G=80, R=200. Allow codec loss.
                let (r, g) = (rgba[0], rgba[1]);
                assert!((185..=215).contains(&r), "red={r}");
                assert!((65..=95).contains(&g), "green={g}");
            }
        }
        assert!(decoded >= 9, "decoded {decoded}");
    }
}

#[cfg(all(test, windows))]
mod hw_tests {
    use super::*;

    /// Runs on machines with a GPU encoder; skipped (passes) elsewhere, e.g. CI.
    #[test]
    fn hardware_encode_decode_roundtrip() {
        let Some(name) = hardware_encoder_name() else {
            eprintln!("no hardware encoder, skipping");
            return;
        };
        let (w, h) = (1280u32, 720u32);
        let mut enc = match MfEncoder::new(EncoderConfig {
            width: w,
            height: h,
            fps: 60,
            bitrate_kbps: 8_000,
            threads: 0,
            high_profile: false,
        }) {
            Ok(e) => e,
            Err(e) => panic!("{name} found but unusable: {e:#}"),
        };
        let mut dec = OpenH264Decoder::new().unwrap();
        let mut rgba = Vec::new();
        let (mut decoded, mut keyframes) = (0, 0);
        let mut times = Vec::new();
        for i in 0..60u32 {
            if i == 30 {
                enc.set_bitrate(4_000).unwrap();
                enc.request_keyframe();
            }
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for (p, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = (p as u32 % w + i * 8) % w;
                px.copy_from_slice(&[(x % 256) as u8, 80, 200, 255]);
            }
            let t = std::time::Instant::now();
            let Some(frame) = enc.encode(&bgra, u64::from(i) * 16).unwrap() else {
                continue;
            };
            times.push(t.elapsed());
            keyframes += u32::from(frame.keyframe);
            if let Some((dw, dh)) = dec.decode_rgba(&frame.data, &mut rgba).unwrap() {
                assert_eq!((dw, dh), (w, h));
                decoded += 1;
                let (r, g) = (rgba[0], rgba[1]);
                assert!((175..=225).contains(&r), "red={r}");
                assert!((55..=105).contains(&g), "green={g}");
            }
        }
        times.sort();
        eprintln!("available: {:?}", hardware_encoder_names());
        eprintln!(
            "{}: decoded {decoded}/60, {keyframes} keyframes, median encode {:?}",
            enc.name(),
            times[times.len() / 2]
        );
        assert!(decoded >= 55, "decoded {decoded}");
        assert!(keyframes >= 2, "first frame and requested keyframe");
    }
}
