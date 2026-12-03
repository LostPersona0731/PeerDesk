//! System audio: host captures and encodes, viewer decodes and plays.
//!
//! Packets travel as QUIC datagrams: no retransmission, no head-of-line
//! blocking. Every datagram also carries the previous packet, so a single
//! lost packet is played from that copy; longer gaps are concealed by Opus.
//!
//! Payload after the header: `[previous len u16 LE][previous opus][current opus]`.

use std::sync::Arc;

use anyhow::Result;
use peerdesk_audio::opus::{OpusDecoder, OpusEncoder};
use peerdesk_net::Session;
use peerdesk_proto::AudioPacketHeader;
use tokio::sync::mpsc;

/// Plenty for transparent stereo music at 10 ms frames.
const BITRATE_BPS: i32 = 128_000;

/// Running audio capture for one viewer. Stops when dropped.
pub struct AudioHost {
    #[cfg(windows)]
    _capture: peerdesk_audio::LoopbackCapture,
    sender: tokio::task::JoinHandle<()>,
}

impl AudioHost {
    #[cfg(windows)]
    pub fn start(session: Arc<Session>) -> Result<Self> {
        let mut encoder = OpusEncoder::new(BITRATE_BPS)?;
        // A few packets of slack; beyond that drop audio rather than delay it.
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(8);
        let mut seq = 0u32;
        let mut packet = Vec::new();
        let mut previous: Vec<u8> = Vec::new();
        let capture = peerdesk_audio::LoopbackCapture::start(move |pcm| {
            if let Err(e) = encoder.encode(pcm, &mut packet) {
                tracing::debug!("opus: {e:#}");
                return;
            }
            seq = seq.wrapping_add(1);
            let header = AudioPacketHeader {
                seq,
                captured_unix_us: peerdesk_capture::unix_us(),
            };
            let _ = tx.try_send(header.encode_with(&with_redundancy(&previous, &packet)));
            std::mem::swap(&mut previous, &mut packet);
        })?;
        let sender = tokio::spawn(async move {
            while let Some(datagram) = rx.recv().await {
                if !session.granted().audio {
                    continue;
                }
                if let Err(e) = session.send_datagram(datagram) {
                    tracing::debug!("audio datagram dropped: {e:#}");
                }
            }
        });
        Ok(Self {
            _capture: capture,
            sender,
        })
    }

    #[cfg(not(windows))]
    pub fn start(_session: Arc<Session>) -> Result<Self> {
        anyhow::bail!("system audio capture is only implemented on Windows")
    }
}

impl Drop for AudioHost {
    fn drop(&mut self) {
        self.sender.abort();
    }
}

fn with_redundancy(previous: &[u8], current: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + previous.len() + current.len());
    out.extend_from_slice(&(previous.len() as u16).to_le_bytes());
    out.extend_from_slice(previous);
    out.extend_from_slice(current);
    out
}

/// `(previous, current)`; previous is empty for the first packet.
fn split_redundancy(payload: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = payload.split_first_chunk::<2>()?;
    let len = usize::from(u16::from_le_bytes(*len));
    (rest.len() >= len).then(|| rest.split_at(len))
}

/// Viewer side: decodes audio datagrams, recovers or conceals gaps.
pub struct AudioReceiver {
    decoder: OpusDecoder,
    last_seq: Option<u32>,
    pub packets: u64,
    pub lost: u64,
    /// Lost packets played from the copy in the next datagram.
    pub recovered: u64,
}

impl AudioReceiver {
    pub fn new() -> Result<Self> {
        Ok(Self {
            decoder: OpusDecoder::new()?,
            last_seq: None,
            packets: 0,
            lost: 0,
            recovered: 0,
        })
    }

    /// Decode one datagram into interleaved stereo samples (appended to `out`).
    /// Returns the packet header, or `None` for datagrams that are not audio.
    pub fn on_datagram(
        &mut self,
        datagram: &[u8],
        out: &mut Vec<i16>,
    ) -> Option<AudioPacketHeader> {
        let (header, payload) = AudioPacketHeader::decode(datagram)?;
        let (previous, payload) = split_redundancy(payload)?;
        if let Some(last) = self.last_seq {
            let gap = header.seq.wrapping_sub(last);
            if gap == 0 || gap > u32::MAX / 2 {
                return None; // duplicate or reordered late packet
            }
            // Conceal up to 5 lost packets (50 ms); after longer gaps just resume.
            // The one right before this packet comes along as a copy.
            let missing = gap - 1;
            let recoverable = missing >= 1 && !previous.is_empty();
            for _ in 0..missing.min(5).saturating_sub(u32::from(recoverable)) {
                let _ = self.decoder.decode(None, out);
            }
            if recoverable {
                if let Err(e) = self.decoder.decode(Some(previous), out) {
                    tracing::debug!("opus decode (copy): {e:#}");
                }
                self.recovered += 1;
            }
            self.lost += u64::from(missing);
        }
        self.last_seq = Some(header.seq);
        self.packets += 1;
        if let Err(e) = self.decoder.decode(Some(payload), out) {
            tracing::debug!("opus decode: {e:#}");
        }
        Some(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_audio::{FRAME_LEN, opus::OpusEncoder};

    fn packets(n: u32) -> Vec<Vec<u8>> {
        let mut enc = OpusEncoder::new(BITRATE_BPS).unwrap();
        let mut previous = Vec::new();
        (1..=n)
            .map(|seq| {
                let pcm: Vec<i16> = (0..FRAME_LEN)
                    .map(|i| ((i as f32 * 0.05 + seq as f32).sin() * 8000.0) as i16)
                    .collect();
                let mut packet = Vec::new();
                enc.encode(&pcm, &mut packet).unwrap();
                let header = AudioPacketHeader {
                    seq,
                    captured_unix_us: 0,
                };
                let out = header.encode_with(&with_redundancy(&previous, &packet));
                previous = packet;
                out
            })
            .collect()
    }

    #[test]
    fn single_loss_is_recovered_from_copy() {
        let all = packets(6);
        let mut rx = AudioReceiver::new().unwrap();
        let mut out = Vec::new();
        for (i, p) in all.iter().enumerate() {
            if i == 3 {
                continue; // lost
            }
            rx.on_datagram(p, &mut out).unwrap();
        }
        assert_eq!((rx.lost, rx.recovered), (1, 1));
        // Nothing missing from the timeline: 6 frames of audio.
        assert_eq!(out.len(), 6 * FRAME_LEN);
    }

    #[test]
    fn longer_gap_is_concealed() {
        let all = packets(8);
        let mut rx = AudioReceiver::new().unwrap();
        let mut out = Vec::new();
        for (i, p) in all.iter().enumerate() {
            if (2..5).contains(&i) {
                continue;
            }
            rx.on_datagram(p, &mut out).unwrap();
        }
        assert_eq!((rx.lost, rx.recovered), (3, 1));
        assert_eq!(out.len(), 8 * FRAME_LEN);
    }
}
