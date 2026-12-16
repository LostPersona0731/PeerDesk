//! Writing a received stream to an MP4 file through Windows Media Foundation:
//! the H.264 access units go in as they came (no re-encoding), the sound is
//! encoded as AAC, which every player knows.

#![allow(unsafe_code)]

use std::path::Path;

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{GUID, HSTRING},
};

use crate::mf;

/// Sound goes in as interleaved 16-bit stereo at this rate.
pub const SAMPLE_RATE: u32 = 48_000;
const AAC_BYTES_PER_SECOND: u32 = 20_000;

/// One MP4 file being written. Times and durations are in microseconds from
/// its start. Use it on one thread; drop without [`Self::finish`] leaves a
/// file no player opens.
pub struct Mp4Writer {
    sink: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
}

impl Mp4Writer {
    /// `sequence_header` is the stream's SPS and PPS (Annex B), see
    /// [`sequence_header`]. Without an AAC encoder (Windows N editions) the
    /// file has no sound: check [`Self::has_audio`].
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        sequence_header: &[u8],
        with_audio: bool,
    ) -> Result<Self> {
        ensure!(!sequence_header.is_empty(), "no SPS/PPS in the stream");
        mf::init()?;
        if with_audio {
            match Self::open(path, width, height, sequence_header, true) {
                Ok(w) => return Ok(w),
                Err(e) => tracing::warn!("recording without sound: {e:#}"),
            }
        }
        Self::open(path, width, height, sequence_header, false)
    }

    fn open(path: &Path, width: u32, height: u32, header: &[u8], audio: bool) -> Result<Self> {
        // SAFETY: plain Media Foundation calls on objects owned here; every
        // pointer passed outlives its call.
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.context("no attribute store")?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            // Otherwise a write waits for the other stream to catch up.
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attrs)
                .context("creating the file")?;

            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pair(60, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, header)?;
            let video = sink.AddStream(&t).context("video stream")?;
            // The same type in and out: passed through.
            sink.SetInputMediaType(video, &t, None)
                .context("video stream type")?;

            let audio = if audio {
                let out = audio_type(&MFAudioFormat_AAC)?;
                out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES_PER_SECOND)?;
                let index = sink.AddStream(&out).context("sound stream")?;
                let pcm = audio_type(&MFAudioFormat_PCM)?;
                pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * 4)?;
                sink.SetInputMediaType(index, &pcm, None)
                    .context("AAC encoder")?;
                Some(index)
            } else {
                None
            };
            sink.BeginWriting().context("starting the file")?;
            Ok(Self { sink, video, audio })
        }
    }

    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// One Annex B access unit. The first must be a keyframe.
    pub fn video(&self, data: &[u8], key: bool, at_us: u64, duration_us: u64) -> Result<()> {
        self.write(self.video, data, key, at_us, duration_us)
            .context("writing video")
    }

    /// Interleaved stereo samples; ignored if the file has no sound.
    pub fn audio(&self, pcm: &[i16], at_us: u64) -> Result<()> {
        let Some(stream) = self.audio else {
            return Ok(());
        };
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let duration = pcm.len() as u64 / 2 * 1_000_000 / u64::from(SAMPLE_RATE);
        self.write(stream, &bytes, true, at_us, duration)
            .context("writing sound")
    }

    fn write(&self, stream: u32, data: &[u8], key: bool, at: u64, duration: u64) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let len = u32::try_from(data.len())?;
        // SAFETY: the buffer holds `len` bytes while it is locked, and `data`
        // is exactly that long.
        unsafe {
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i64::try_from(at * 10)?)?;
            sample.SetSampleDuration(i64::try_from(duration * 10)?)?;
            if key {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.sink.WriteSample(stream, &sample)?;
        }
        Ok(())
    }

    /// Write the index; only now can the file be played.
    pub fn finish(self) -> Result<()> {
        // SAFETY: the sink writer is owned here and not used afterwards.
        unsafe { self.sink.Finalize() }.context("closing the file")
    }
}

fn audio_type(subtype: &GUID) -> Result<IMFMediaType> {
    // SAFETY: a new media type, filled with plain values.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        Ok(t)
    }
}

fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// The SPS and PPS inside an Annex B access unit; empty if it lacks one.
pub fn sequence_header(data: &[u8]) -> Vec<u8> {
    let has = |kind: u8| {
        data.windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == kind)
    };
    if !has(7) || !has(8) {
        return Vec::new();
    }
    let others: Vec<u8> = (0..32).filter(|k| !matches!(k, 7 | 8)).collect();
    mf::strip_nal_types(data, &others)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Encoder, EncoderConfig, OpenH264Encoder};

    /// Number of samples, end time (us) of the last one, of one stream.
    fn read_back(path: &Path, stream: u32) -> (u32, i64) {
        // SAFETY: a source reader owned here, read to its end.
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).unwrap();
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .unwrap();
            reader.SetStreamSelection(stream, true).unwrap();
            let (mut n, mut end, mut keys) = (0, 0, 0);
            loop {
                let (mut flags, mut sample) = (0, None);
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .unwrap();
                if let Some(s) = sample {
                    n += 1;
                    if stream == MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32 {
                        let b = s.ConvertToContiguousBuffer().unwrap();
                        let (mut p, mut len) = (std::ptr::null_mut(), 0);
                        b.Lock(&mut p, None, Some(&mut len)).unwrap();
                        let d = std::slice::from_raw_parts(p, len as usize);
                        // Keyframes keep their own SPS and PPS.
                        let key = s.GetUINT32(&MFSampleExtension_CleanPoint).is_ok();
                        assert_eq!(!sequence_header(d).is_empty(), key);
                        keys += u32::from(key);
                        b.Unlock().unwrap();
                    }
                    end = (s.GetSampleTime().unwrap() + s.GetSampleDuration().unwrap()) / 10;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    if stream == MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32 {
                        assert_eq!(keys, 2);
                    }
                    return (n, end);
                }
            }
        }
    }

    #[test]
    fn writes_a_file_that_reads_back() {
        let (w, h) = (320u32, 240u32);
        let mut enc = OpenH264Encoder::new(EncoderConfig {
            width: w,
            height: h,
            fps: 30,
            bitrate_kbps: 1000,
            threads: 1,
            high_profile: false,
        })
        .unwrap();
        let path = std::env::temp_dir().join(format!("peerdesk-mp4-{}.mp4", std::process::id()));
        let mut out = None;
        let frames = 30u64;
        for i in 0..frames {
            let shade = (i * 8) as u8;
            let bgra = vec![shade; (w * h * 4) as usize];
            if i == 15 {
                enc.request_keyframe();
            }
            let f = enc.encode(&bgra, i * 33).unwrap().unwrap();
            if i == 0 {
                let header = sequence_header(&f.data);
                assert!(!header.is_empty());
                out = Some(Mp4Writer::create(&path, w, h, &header, true).unwrap());
            }
            // The last frame stands for two seconds (a still screen).
            let duration = if i + 1 == frames { 2_000_000 } else { 33_333 };
            let file = out.as_ref().unwrap();
            file.video(&f.data, f.keyframe, i * 33_333, duration)
                .unwrap();
        }
        let file = out.unwrap();
        let audio = file.has_audio();
        for i in 0..300u64 {
            file.audio(&[1000i16; 960], i * 10_000).unwrap();
        }
        file.finish().unwrap();
        let (n, end) = read_back(&path, MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32);
        assert_eq!(n as u64, frames);
        assert!((2_950_000..3_000_000).contains(&end), "video ends at {end}");
        if audio {
            let (n, end) = read_back(&path, MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32);
            assert!(n > 100);
            assert!((2_900_000..3_200_000).contains(&end), "sound ends at {end}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn header_needs_both_parameter_sets() {
        let au = [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3];
        assert_eq!(sequence_header(&au), au[..12]);
        assert!(sequence_header(&au[..6]).is_empty());
        assert!(sequence_header(&au[12..]).is_empty());
    }
}
