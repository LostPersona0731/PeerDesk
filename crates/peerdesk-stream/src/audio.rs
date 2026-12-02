//! System audio: host captures and encodes, viewer decodes and plays.
//!
//! Packets travel as QUIC datagrams: no retransmission, no head-of-line
//! blocking. A lost 10 ms packet is concealed by the Opus decoder.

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
            let _ = tx.try_send(header.encode_with(&packet));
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

/// Viewer side: decodes audio datagrams, conceals gaps.
pub struct AudioReceiver {
    decoder: OpusDecoder,
    last_seq: Option<u32>,
    pub packets: u64,
    pub lost: u64,
}

impl AudioReceiver {
    pub fn new() -> Result<Self> {
        Ok(Self {
            decoder: OpusDecoder::new()?,
            last_seq: None,
            packets: 0,
            lost: 0,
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
        if let Some(last) = self.last_seq {
            let gap = header.seq.wrapping_sub(last);
            if gap == 0 || gap > u32::MAX / 2 {
                return None; // duplicate or reordered late packet
            }
            // Conceal up to 5 lost packets (50 ms); after longer gaps just resume.
            for _ in 1..gap.min(6) {
                let _ = self.decoder.decode(None, out);
            }
            self.lost += u64::from(gap - 1);
        }
        self.last_seq = Some(header.seq);
        self.packets += 1;
        if let Err(e) = self.decoder.decode(Some(payload), out) {
            tracing::debug!("opus decode: {e:#}");
        }
        Some(header)
    }
}
