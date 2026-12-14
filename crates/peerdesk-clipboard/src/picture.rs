//! Pictures as pixels and PNG bytes: the code that needs no clipboard, so it is
//! tested everywhere. The Win32 side is in `sys/picture.rs`.

use std::{fmt, io::Cursor};

use crate::{Picture, PictureError, PictureLimits, Pixels, Png};

impl fmt::Display for PictureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooBig => f.write_str("the picture is too big"),
            Self::Invalid(why) => write!(f, "not a usable picture: {why}"),
        }
    }
}

impl std::error::Error for PictureError {}

fn invalid(why: impl fmt::Display) -> PictureError {
    PictureError::Invalid(why.to_string())
}

impl PictureLimits {
    /// Check a size before anything is allocated for it.
    pub(crate) fn check_size(&self, width: u32, height: u32) -> Result<(), PictureError> {
        if width == 0 || height == 0 {
            return Err(invalid("empty picture"));
        }
        if width > self.max_side
            || height > self.max_side
            || u64::from(width) * u64::from(height) > self.max_pixels
        {
            return Err(PictureError::TooBig);
        }
        Ok(())
    }
}

/// The length of a 32-bit picture, if it is sane.
fn bgra_len(width: u32, height: u32) -> Option<usize> {
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?;
    usize::try_from(bytes).ok()
}

/// Screenshots and 24-bit sources come with alpha all 0, which would paste as
/// invisible: make them opaque. Pictures with real alpha are left alone.
pub(crate) fn fix_alpha(bgra: &mut [u8]) {
    if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        for px in bgra.as_chunks_mut::<4>().0.iter_mut() {
            px[3] = 255;
        }
    }
}

impl Picture {
    /// The pixels of the picture. PNG bytes come from another program and are
    /// decoded as carefully as the other side's; plain pixels are only checked.
    /// Slow for big pictures: not for the clipboard thread.
    pub fn into_pixels(self, limits: PictureLimits) -> Result<Pixels, PictureError> {
        match self {
            Self::Png(bytes) => decode_png(&bytes, limits),
            Self::Bgra {
                width,
                height,
                pixels,
            } => {
                limits.check_size(width, height)?;
                if bgra_len(width, height) != Some(pixels.len()) {
                    return Err(invalid("pixel data does not match the size"));
                }
                Ok(Pixels {
                    width,
                    height,
                    bgra: pixels,
                })
            }
        }
    }

    /// The picture as a PNG of our own making. PNG bytes of another program are
    /// decoded and encoded again: only the pixels are passed on, nothing else
    /// such a file can carry (a note, a time, a place), and the same pixels
    /// always give the same bytes. Slow for big pictures: not for the clipboard
    /// thread.
    pub fn into_png(self, limits: PictureLimits) -> Result<Png, PictureError> {
        encode_png(&self.into_pixels(limits)?, limits)
    }
}

/// Encode pixels as PNG. `TooBig` when the size, or the bytes that come out, are
/// over the limits. Slow for big pictures: not for the clipboard thread.
pub fn encode_png(pixels: &Pixels, limits: PictureLimits) -> Result<Png, PictureError> {
    limits.check_size(pixels.width, pixels.height)?;
    if bgra_len(pixels.width, pixels.height) != Some(pixels.bgra.len()) {
        return Err(invalid("pixel data does not match the size"));
    }
    let bytes = encode(pixels.width, pixels.height, &pixels.bgra)?;
    if bytes.len() > limits.max_png_bytes {
        return Err(PictureError::TooBig);
    }
    Ok(Png {
        width: pixels.width,
        height: pixels.height,
        bytes,
    })
}

/// B, G, R, A pixels to PNG: RGB when nothing is transparent (smaller), else RGBA.
fn encode(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>, PictureError> {
    let opaque = bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let data: Vec<u8> = if opaque {
        encoder.set_color(png::ColorType::Rgb);
        bgra.as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| [px[2], px[1], px[0]])
            .collect()
    } else {
        encoder.set_color(png::ColorType::Rgba);
        bgra.as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| [px[2], px[1], px[0], px[3]])
            .collect()
    };
    let mut writer = encoder.write_header().map_err(invalid)?;
    writer.write_image_data(&data).map_err(invalid)?;
    writer.finish().map_err(invalid)?;
    Ok(out)
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// The size the header of a PNG claims, read from its fixed place before a decoder
/// gets to see anything.
fn claimed_size(bytes: &[u8]) -> Result<(u32, u32), PictureError> {
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return Err(invalid("not a PNG"));
    }
    let at =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Ok((at(16), at(20)))
}

/// Decode PNG bytes that came from the other side. Never trusted: the size is
/// checked before anything big is allocated.
pub fn decode_png(bytes: &[u8], limits: PictureLimits) -> Result<Pixels, PictureError> {
    if bytes.len() > limits.max_png_bytes {
        return Err(PictureError::TooBig);
    }
    let (claimed_width, claimed_height) = claimed_size(bytes)?;
    limits.check_size(claimed_width, claimed_height)?;

    let allowance = limits
        .max_pixels
        .saturating_mul(4)
        .saturating_add(1 << 20)
        .min(usize::MAX as u64) as usize;
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: allowance });
    // Palettes, low bit depths and transparency colours become plain 8-bit samples.
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(invalid)?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    limits.check_size(width, height)?;
    let max_len = bgra_len(width, height).ok_or(PictureError::TooBig)?;
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight {
        return Err(invalid("unexpected bit depth"));
    }
    let channels = match color {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err(invalid("palette was not expanded")),
    };
    let size = reader
        .output_buffer_size()
        .filter(|&size| size <= max_len)
        .ok_or(PictureError::TooBig)?;
    let mut raw = vec![0u8; size];
    let frame = reader.next_frame(&mut raw).map_err(invalid)?;
    let raw = &raw[..frame.buffer_size()];
    if raw.len() != width as usize * height as usize * channels {
        return Err(invalid("unexpected amount of pixel data"));
    }
    let mut bgra = Vec::with_capacity(max_len);
    match color {
        png::ColorType::Grayscale => {
            bgra.extend(raw.iter().flat_map(|&g| [g, g, g, 255]));
        }
        png::ColorType::GrayscaleAlpha => {
            bgra.extend(
                raw.as_chunks::<2>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[0], p[0], p[1]]),
            );
        }
        png::ColorType::Rgb => {
            bgra.extend(
                raw.as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|p| [p[2], p[1], p[0], 255]),
            );
        }
        _ => {
            bgra.extend(
                raw.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[2], p[1], p[0], p[3]]),
            );
        }
    }
    Ok(Pixels {
        width,
        height,
        bgra,
    })
}

/// Bytes of a `BITMAPV5HEADER` followed by the pixel rows, bottom row first, for
/// `CF_DIBV5`. Windows makes `CF_DIB` and `CF_BITMAP` out of it by itself.
pub(crate) fn dibv5(pixels: &Pixels) -> Result<Vec<u8>, PictureError> {
    const HEADER: usize = 124;
    let len = bgra_len(pixels.width, pixels.height).ok_or(PictureError::TooBig)?;
    if pixels.width == 0 || pixels.height == 0 || len != pixels.bgra.len() {
        return Err(invalid("pixel data does not match the size"));
    }
    let width = i32::try_from(pixels.width).map_err(|_| PictureError::TooBig)?;
    let height = i32::try_from(pixels.height).map_err(|_| PictureError::TooBig)?;
    let image_size = u32::try_from(len).map_err(|_| PictureError::TooBig)?;
    let mut out = Vec::with_capacity(HEADER + len);
    out.extend_from_slice(&(HEADER as u32).to_le_bytes()); // bV5Size
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes()); // positive: rows are bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
    out.extend_from_slice(&image_size.to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution, colours used and important
    out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // red mask
    out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // green mask
    out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // blue mask
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // alpha mask
    out.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
    out.resize(108, 0); // endpoints and gamma
    out.extend_from_slice(&4u32.to_le_bytes()); // LCS_GM_IMAGES
    out.resize(HEADER, 0); // profile data, profile size, reserved
    let row = pixels.width as usize * 4;
    for line in pixels.bgra.chunks_exact(row).rev() {
        out.extend_from_slice(line);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: PictureLimits = PictureLimits {
        max_png_bytes: 1 << 20,
        max_pixels: 1 << 20,
        max_side: 4096,
    };

    fn bgra(width: u32, height: u32, alpha: impl Fn(u32) -> u8) -> Vec<u8> {
        (0..width * height)
            .flat_map(|i| [i as u8, (i * 3) as u8, (i * 7) as u8, alpha(i)])
            .collect()
    }

    fn color_type(bytes: &[u8]) -> png::ColorType {
        let reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        reader.info().color_type
    }

    fn round_trip(width: u32, height: u32, pixels: Vec<u8>) -> Png {
        let png = Picture::Bgra {
            width,
            height,
            pixels: pixels.clone(),
        }
        .into_png(LIMITS)
        .unwrap();
        assert_eq!((png.width, png.height), (width, height));
        let back = decode_png(&png.bytes, LIMITS).unwrap();
        assert_eq!((back.width, back.height), (width, height));
        assert_eq!(back.bgra, pixels);
        png
    }

    #[test]
    fn opaque_picture_is_written_as_rgb() {
        let png = round_trip(5, 4, bgra(5, 4, |_| 255));
        assert_eq!(color_type(&png.bytes), png::ColorType::Rgb);
    }

    #[test]
    fn partly_transparent_picture_keeps_its_alpha() {
        let png = round_trip(5, 4, bgra(5, 4, |i| (i * 10) as u8));
        assert_eq!(color_type(&png.bytes), png::ColorType::Rgba);
    }

    #[test]
    fn odd_sizes_round_trip() {
        round_trip(1, 1, vec![1, 2, 3, 255]);
        round_trip(3, 2, bgra(3, 2, |_| 255));
        round_trip(3, 2, bgra(3, 2, |i| 100 + i as u8));
    }

    /// A PNG with a note in it, as another program might put on the clipboard.
    fn png_with_a_note(width: u32, height: u32, bgra: &[u8]) -> Vec<u8> {
        let rgba: Vec<u8> = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| [px[2], px[1], px[0], px[3]])
            .collect();
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_text_chunk("Comment".to_string(), "taken at home".to_string())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
        writer.finish().unwrap();
        out
    }

    fn holds_the_note(bytes: &[u8]) -> bool {
        bytes.windows(13).any(|w| w == b"taken at home")
    }

    #[test]
    fn png_bytes_of_another_program_are_encoded_again() {
        let pixels = bgra(3, 2, |_| 255);
        let ours = round_trip(3, 2, pixels.clone());
        let theirs = png_with_a_note(3, 2, &pixels);
        assert!(holds_the_note(&theirs));
        // Only the pixels are passed on, as the bytes we make from pixels.
        let again = Picture::Png(theirs).into_png(LIMITS).unwrap();
        assert_eq!(again, ours);
        assert!(!holds_the_note(&again.bytes));
        assert!(matches!(
            Picture::Png(vec![1, 2, 3]).into_png(LIMITS),
            Err(PictureError::Invalid(_))
        ));
    }

    #[test]
    fn pixels_are_encoded_without_giving_them_up() {
        let pixels = Pixels {
            width: 3,
            height: 2,
            bgra: bgra(3, 2, |i| 100 + i as u8),
        };
        let png = encode_png(&pixels, LIMITS).unwrap();
        assert_eq!(decode_png(&png.bytes, LIMITS).unwrap(), pixels);
        let short = Pixels {
            width: 3,
            height: 2,
            bgra: vec![0; 8],
        };
        assert!(matches!(
            encode_png(&short, LIMITS),
            Err(PictureError::Invalid(_))
        ));
        let small = PictureLimits {
            max_png_bytes: 10,
            ..LIMITS
        };
        assert!(matches!(
            encode_png(&pixels, small),
            Err(PictureError::TooBig)
        ));
    }

    #[test]
    fn limits_are_enforced() {
        let pixels = bgra(8, 8, |_| 255);
        let make = || Picture::Bgra {
            width: 8,
            height: 8,
            pixels: pixels.clone(),
        };
        let png = make().into_png(LIMITS).unwrap();
        let few_pixels = PictureLimits {
            max_pixels: 63,
            ..LIMITS
        };
        let short_side = PictureLimits {
            max_side: 7,
            ..LIMITS
        };
        let few_bytes = PictureLimits {
            max_png_bytes: png.bytes.len() - 1,
            ..LIMITS
        };
        for limits in [few_pixels, short_side, few_bytes] {
            assert!(matches!(make().into_png(limits), Err(PictureError::TooBig)));
            assert!(matches!(
                decode_png(&png.bytes, limits),
                Err(PictureError::TooBig)
            ));
            assert!(matches!(
                Picture::Png(png.bytes.clone()).into_png(limits),
                Err(PictureError::TooBig)
            ));
        }
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn a_header_claiming_a_huge_size_is_refused() {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&u32::MAX.to_be_bytes());
        ihdr.extend_from_slice(&u32::MAX.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        assert!(matches!(
            decode_png(&bytes, LIMITS),
            Err(PictureError::TooBig)
        ));
        assert!(matches!(
            Picture::Png(bytes).into_png(LIMITS),
            Err(PictureError::TooBig)
        ));
    }

    #[test]
    fn garbage_and_truncated_bytes_are_invalid() {
        let png = round_trip(6, 6, bgra(6, 6, |_| 255)).bytes;
        let mut cases: Vec<Vec<u8>> = vec![vec![], vec![0; 100], b"hello, world".to_vec()];
        for cut in [8, 20, 33, png.len() / 2, png.len() - 25] {
            cases.push(png[..cut].to_vec());
        }
        let mut bad_colour = png.clone();
        bad_colour[25] = 9;
        cases.push(bad_colour);
        for bytes in cases {
            assert!(
                matches!(decode_png(&bytes, LIMITS), Err(PictureError::Invalid(_))),
                "{} bytes",
                bytes.len()
            );
        }
    }

    #[test]
    fn grey_and_palette_pictures_decode() {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 2, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[10, 200]).unwrap();
        }
        let grey = decode_png(&out, LIMITS).unwrap();
        assert_eq!(grey.bgra, vec![10, 10, 10, 255, 200, 200, 200, 255]);

        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 2, 1);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::One);
            encoder.set_palette(vec![1, 2, 3, 4, 5, 6]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0b0100_0000]).unwrap();
        }
        let indexed = decode_png(&out, LIMITS).unwrap();
        assert_eq!(indexed.bgra, vec![3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn alpha_fix_only_touches_all_zero_alpha() {
        let mut shot = vec![1, 2, 3, 0, 4, 5, 6, 0];
        fix_alpha(&mut shot);
        assert_eq!(shot, vec![1, 2, 3, 255, 4, 5, 6, 255]);
        let mut real = vec![1, 2, 3, 0, 4, 5, 6, 7];
        fix_alpha(&mut real);
        assert_eq!(real, vec![1, 2, 3, 0, 4, 5, 6, 7]);
    }

    #[test]
    fn dibv5_has_the_header_and_bottom_up_rows() {
        let pixels = Pixels {
            width: 2,
            height: 3,
            bgra: (0..6u8).flat_map(|row| [row; 4]).collect(),
        };
        let dib = dibv5(&pixels).unwrap();
        let word = |at: usize| u32::from_le_bytes(dib[at..at + 4].try_into().unwrap());
        assert_eq!(dib.len(), 124 + 24);
        assert_eq!(word(0), 124);
        assert_eq!(word(4), 2);
        assert_eq!(word(8), 3);
        assert_eq!(u16::from_le_bytes([dib[12], dib[13]]), 1);
        assert_eq!(u16::from_le_bytes([dib[14], dib[15]]), 32);
        assert_eq!(word(16), 3);
        assert_eq!(word(20), 24);
        assert_eq!(word(40), 0x00FF_0000);
        assert_eq!(word(44), 0x0000_FF00);
        assert_eq!(word(48), 0x0000_00FF);
        assert_eq!(word(52), 0xFF00_0000);
        assert_eq!(word(56), 0x7352_4742);
        assert_eq!(word(108), 4);
        // Source pixels 0..1 are the top row, so they come last.
        assert_eq!(&dib[124..132], &[4, 4, 4, 4, 5, 5, 5, 5]);
        assert_eq!(&dib[140..148], &[0, 0, 0, 0, 1, 1, 1, 1]);
        let bad = Pixels {
            width: 2,
            height: 3,
            bgra: vec![0; 5],
        };
        assert!(dibv5(&bad).is_err());
    }
}
