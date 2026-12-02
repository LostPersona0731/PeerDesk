//! Manual check: plays a 440 Hz tone for 2 s with `Playback` while capturing
//! with `LoopbackCapture`, then prints the captured peak level.
//! Run: cargo run -p peerdesk-audio --example loopback_probe

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use peerdesk_audio::{FRAME_SAMPLES, LoopbackCapture, Playback, SAMPLE_RATE};
        use std::sync::{Arc, Mutex};

        let peak = Arc::new(Mutex::new((0i32, 0usize)));
        let capture = LoopbackCapture::start({
            let peak = peak.clone();
            move |pcm| {
                let mut p = peak.lock().unwrap();
                p.0 =
                    p.0.max(pcm.iter().map(|&s| i32::from(s).abs()).max().unwrap_or(0));
                p.1 += 1;
            }
        })?;
        let playback = Playback::start()?;
        for f in 0..200 {
            let frame: Vec<i16> = (0..FRAME_SAMPLES)
                .flat_map(|i| {
                    let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                    let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 6000.0) as i16;
                    [s, s]
                })
                .collect();
            playback.push(&frame);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(capture);
        let (max, frames) = *peak.lock().unwrap();
        println!("captured {frames} frames, peak {max} (played peak 6000)");
    }
    Ok(())
}
