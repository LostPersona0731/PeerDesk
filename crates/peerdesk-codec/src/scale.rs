use anyhow::{Result, anyhow};
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image, ImageRef},
};

/// Largest even size with the same aspect ratio that fits in `max_w x max_h`.
/// `0` for a limit means "no limit". Never upscales.
pub fn fit_within(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let max_w = if max_w == 0 { width } else { max_w.min(width) };
    let max_h = if max_h == 0 {
        height
    } else {
        max_h.min(height)
    };
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let w = ((f64::from(width) * scale) as u32) & !1;
    let h = ((f64::from(height) * scale) as u32) & !1;
    (w.max(2), h.max(2))
}

/// BGRA resizer. Also crops odd source sizes to even, as H.264 4:2:0 needs.
pub struct Scaler {
    resizer: Resizer,
    out: Vec<u8>,
}

impl Default for Scaler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scaler {
    pub fn new() -> Self {
        Self {
            resizer: Resizer::new(),
            out: Vec::new(),
        }
    }

    /// Resize `src` (`sw x sh`, packed BGRA) to `dw x dh`.
    /// Returns `src` untouched when no work is needed.
    pub fn scale<'a>(
        &'a mut self,
        src: &'a [u8],
        sw: u32,
        sh: u32,
        dw: u32,
        dh: u32,
    ) -> Result<&'a [u8]> {
        if (sw, sh) == (dw, dh) {
            return Ok(src);
        }
        let src_img = ImageRef::new(sw, sh, src, PixelType::U8x4)
            .map_err(|e| anyhow!("bad source frame: {e}"))?;
        self.out.resize((dw * dh * 4) as usize, 0);
        let mut dst = Image::from_slice_u8(dw, dh, &mut self.out, PixelType::U8x4)
            .map_err(|e| anyhow!("bad target frame: {e}"))?;
        // Same size minus an odd row/column: plain crop, no filtering.
        let alg = if dw + 1 >= sw && dh + 1 >= sh {
            ResizeAlg::Nearest
        } else {
            // Bilinear keeps text readable when shrinking 4K -> 1080p and is cheap.
            ResizeAlg::Convolution(FilterType::Bilinear)
        };
        let mut opts = ResizeOptions::new().resize_alg(alg);
        if alg == ResizeAlg::Nearest {
            opts = opts.crop(0.0, 0.0, f64::from(dw), f64::from(dh));
        }
        self.resizer
            .resize(&src_img, &mut dst, &opts)
            .map_err(|e| anyhow!("resize failed: {e}"))?;
        Ok(&self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit() {
        assert_eq!(fit_within(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit_within(2560, 1440, 1920, 1920), (1920, 1080));
        assert_eq!(fit_within(1920, 1080, 0, 0), (1920, 1080));
        assert_eq!(fit_within(1366, 767, 0, 0), (1366, 766));
        assert_eq!(fit_within(1280, 720, 1920, 1080), (1280, 720));
    }

    #[test]
    fn scales() {
        let src = vec![128u8; 101 * 51 * 4];
        let mut s = Scaler::new();
        assert_eq!(s.scale(&src, 101, 51, 100, 50).unwrap().len(), 100 * 50 * 4);
        assert_eq!(s.scale(&src, 101, 51, 50, 24).unwrap().len(), 50 * 24 * 4);
    }
}
