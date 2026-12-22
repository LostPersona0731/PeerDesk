use std::sync::Arc;

use anyhow::Result;
use peerdesk_net::Session;
use peerdesk_proto::{ControlMessage, MAX_VIDEO_FRAME, UniStreamKind, VideoFrameHeader};

/// A received, not yet decoded video frame.
pub struct ReceivedFrame {
    pub header: VideoFrameHeader,
    /// H.264 Annex B access unit.
    pub data: Vec<u8>,
    /// Local wall clock when the frame was fully received (µs since epoch).
    pub received_unix_us: u64,
}

/// Reads video streams from the host and acknowledges each frame.
pub struct VideoReceiver {
    session: Arc<Session>,
    last_seq: u64,
    /// After a gap, skip frames until the next keyframe.
    waiting_for_keyframe: bool,
}

impl VideoReceiver {
    pub fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            last_seq: 0,
            waiting_for_keyframe: true,
        }
    }

    /// Next decodable frame. `None` when the session ends.
    pub async fn next(&mut self) -> Result<Option<ReceivedFrame>> {
        loop {
            let Some(buf) = self.session.recv_uni(MAX_VIDEO_FRAME + 1024).await? else {
                return Ok(None);
            };
            let Some((&kind, rest)) = buf.split_first() else {
                continue;
            };
            if UniStreamKind::from_u8(kind) != Some(UniStreamKind::Video) {
                continue;
            }
            let (header, payload) = VideoFrameHeader::decode_from(rest)?;
            // Ack right away so the host can send the next frame while we decode.
            self.session
                .send(&ControlMessage::FrameAck { seq: header.seq })
                .await?;

            let in_order = header.seq == self.last_seq + 1;
            if header.keyframe {
                // Counting starts over with the stream: after a switch to
                // another monitor, late frames of the old one come first and
                // their higher numbers must not outlive them.
                self.last_seq = header.seq;
                self.waiting_for_keyframe = false;
            } else if !in_order || self.waiting_for_keyframe {
                self.last_seq = self.last_seq.max(header.seq);
                // A P-frame without its reference would corrupt the picture.
                if !self.waiting_for_keyframe {
                    tracing::debug!("frame {} out of order, asking for keyframe", header.seq);
                    self.waiting_for_keyframe = true;
                }
                self.session.send(&ControlMessage::RequestKeyframe).await?;
                continue;
            } else {
                self.last_seq = header.seq;
            }
            return Ok(Some(ReceivedFrame {
                header,
                data: payload.to_vec(),
                received_unix_us: peerdesk_capture::unix_us(),
            }));
        }
    }

    /// The decoder failed: recover with a fresh keyframe.
    pub async fn decoder_error(&mut self) -> Result<()> {
        self.waiting_for_keyframe = true;
        self.session.send(&ControlMessage::RequestKeyframe).await
    }
}
