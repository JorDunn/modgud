//! Looks at an image file before a decoder does. [`sift`] gives back a file
//! with only the parts that make up the picture, and the most memory that
//! decoding it can take.
//!
//! The decoders have limits for the size of the picture and for its pixels.
//! They have none, or a loose one, for everything else in a file: tables, the
//! data they collect before they draw, color profiles, previews. A file of a
//! few megabytes could so take gigabytes, and a failed allocation ends the
//! whole greeter. So the sum is made here, from the file, before any of it is
//! allocated.
//!
//! Two rules keep that sum true:
//!
//! - **The decoder gets a new file, not the user's.** It has the chunks or
//!   segments that this module knows, in the plainest form. Profiles,
//!   previews, comments and animations are gone, and so is any doubt about
//!   whether the decoder finds the same parts in the file as this module does.
//! - **The sums follow the decoders' own code**: `image` 0.25.10, `png` 0.18.1,
//!   `zune-jpeg` 0.5.15 and `image-webp` 0.2.4. When one of them changes,
//!   run the measurement at the end of this file again.

use image::ImageFormat;

use crate::vp8l::{self, Refusal};
use crate::wallpaper::MAX_DIMENSION;

/// The most times that a JPEG may send its data. Ordinary programs write 1 for
/// a plain file and about 10 for a progressive one, or 18 with four
/// components. Each one costs time over the whole picture.
const MAX_SCANS: usize = 32;

/// For what is small in every decoder: rows, edges, code tables of a JPEG.
const SMALL_BYTES: u64 = 8 * 1024 * 1024;

/// A file that is ready for its decoder.
#[derive(Debug)]
pub struct Sifted {
    pub bytes: Vec<u8>,
    /// The most memory that decoding and scaling can take, the pixels and
    /// `bytes` included.
    pub memory: u64,
}

impl Sifted {
    /// `picture` is what the decoded pixels take, and `working` what the
    /// decoder needs on top of them.
    fn new(bytes: Vec<u8>, picture: u64, working: u64) -> Sifted {
        // After the decoder has ended, `user_wallpaper.rs` makes a smaller
        // picture from the pixels, and then gives it four channels.
        let scaled = picture.max(4 * u64::from(MAX_DIMENSION).pow(2));
        let memory = bytes.len() as u64 + picture + working.max(scaled) + SMALL_BYTES;
        Sifted { bytes, memory }
    }
}

/// Prepares a JPEG, PNG or WebP file in which no side may be over `max_side`.
/// `max_memory` only ends the count early: compare [`Sifted::memory`] with it.
pub fn sift(
    format: ImageFormat,
    file: &[u8],
    max_side: u32,
    max_memory: u64,
) -> Result<Sifted, String> {
    match format {
        ImageFormat::Jpeg => jpeg(file, max_side),
        ImageFormat::Png => png(file, max_side),
        ImageFormat::WebP => webp(file, max_side, max_memory),
        _ => Err("no other format is supported".to_string()),
    }
}

fn cut_off() -> String {
    "it has no proper end, so it may be cut off".to_string()
}

fn broken() -> String {
    "it is damaged".to_string()
}

/// The number of pixels, if the sides are allowed.
fn pixels(width: u32, height: u32, max_side: u32) -> Result<u64, String> {
    if width == 0 || height == 0 {
        return Err("it is empty".to_string());
    }
    if width > max_side || height > max_side {
        return Err(format!("a side is over {max_side} pixels"));
    }
    Ok(u64::from(width) * u64::from(height))
}

// ---- PNG -------------------------------------------------------------------

/// Keeps the header, the palette, the transparency and the pixels. The others
/// can be large, and a color profile or a text can be compressed so that it
/// grows a thousandfold.
///
/// The decoder turns the pixels into the picture row by row, so it needs no
/// other memory that grows with the picture.
fn png(file: &[u8], max_side: u32) -> Result<Sifted, String> {
    let (signature, mut rest) = file.split_first_chunk::<8>().ok_or_else(cut_off)?;
    let mut bytes = Vec::with_capacity(file.len());
    bytes.extend(signature);
    let mut picture = 0;
    loop {
        // The length of the content, four letters, the content, a checksum.
        let (length, after) = rest.split_first_chunk::<4>().ok_or_else(cut_off)?;
        let length = u32::from_be_bytes(*length) as usize;
        let chunk = rest.get(..length.saturating_add(12)).ok_or_else(cut_off)?;
        rest = rest.get(chunk.len()..).unwrap_or_default();
        let (name, content) = after.split_first_chunk::<4>().ok_or_else(cut_off)?;
        match name {
            b"IHDR" => {
                let header = content.first_chunk::<9>().ok_or_else(broken)?;
                let [w0, w1, w2, w3, h0, h1, h2, h3, depth] = *header;
                let width = u32::from_be_bytes([w0, w1, w2, w3]);
                let height = u32::from_be_bytes([h0, h1, h2, h3]);
                // Four channels, whatever the file has.
                let each = if depth == 16 { 8 } else { 4 };
                picture = pixels(width, height, max_side)? * each;
            }
            b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" => {}
            _ => continue,
        }
        bytes.extend(chunk);
        if name == b"IEND" {
            return Ok(Sifted::new(bytes, picture, 0));
        }
    }
}

// ---- JPEG ------------------------------------------------------------------

/// What the frame header of a JPEG says.
struct Frame {
    pixels: u64,
    components: u8,
    /// The coefficients of the whole picture, two bytes for each.
    coefficients: u64,
}

/// Keeps the frame, the tables, the scans, and the two segments that say how
/// the colors are meant. Everything after the end marker goes too: some
/// cameras put a second picture there.
fn jpeg(file: &[u8], max_side: u32) -> Result<Sifted, String> {
    let mut rest = file.strip_prefix(&[0xff, 0xd8]).ok_or_else(broken)?;
    let mut bytes = Vec::with_capacity(file.len());
    bytes.extend([0xff, 0xd8]);
    let mut frame: Option<Frame> = None;
    let mut progressive = false;
    let mut scans = 0;
    // Whether the decoder has to collect the picture before it can draw it.
    let mut collects = false;
    loop {
        let (_, marker, after) = next_marker(rest).ok_or_else(cut_off)?;
        rest = after;
        match marker {
            // The end.
            0xd9 => break,
            // These have no content.
            0x01 | 0xd0..=0xd8 => continue,
            _ => {}
        }
        let (length, _) = rest.split_first_chunk::<2>().ok_or_else(cut_off)?;
        let length = usize::from(u16::from_be_bytes(*length));
        let segment = rest.get(..length).ok_or_else(cut_off)?;
        let content = segment.get(2..).ok_or_else(broken)?;
        rest = rest.get(length..).unwrap_or_default();
        match marker {
            // A frame of a kind that the decoder knows.
            0xc0..=0xc2 => {
                if frame.is_some() {
                    return Err(broken());
                }
                progressive = marker == 0xc2;
                frame = Some(jpeg_frame(content, max_side)?);
            }
            // Tables, how often the decoder restarts, and the color segments
            // of JFIF and Adobe.
            0xc4 | 0xdb | 0xdd | 0xe0 | 0xee => {}
            // A scan; its data comes below.
            0xda => {}
            0xc3 | 0xc5..=0xcf | 0xdc => return Err("it is a rare kind of JPEG".to_string()),
            _ => continue,
        }
        bytes.extend([0xff, marker]);
        bytes.extend(segment);
        if marker == 0xda {
            let frame = frame.as_ref().ok_or_else(broken)?;
            scans += 1;
            if scans > MAX_SCANS {
                return Err(format!("it has over {MAX_SCANS} scans"));
            }
            if scans == 1 {
                collects = progressive || content.first() != Some(&frame.components);
            }
            let data = scan_data(rest).ok_or_else(cut_off)?;
            bytes.extend(data);
            rest = rest.get(data.len()..).unwrap_or_default();
        }
    }
    bytes.extend([0xff, 0xd9]);

    let frame = frame.ok_or_else(broken)?;
    let picture = frame.pixels * if frame.components == 1 { 1 } else { 3 };
    let collected = if collects { frame.coefficients } else { 0 };
    // `image` copies the file.
    let copy = bytes.len() as u64;
    Ok(Sifted::new(bytes, picture, collected + copy))
}

/// The next marker, as what comes before it, its number, and what comes after.
/// In between, a 0 after the byte 255 says that it is not a marker, and a
/// marker may have more than one 255 in front.
fn next_marker(bytes: &[u8]) -> Option<(&[u8], u8, &[u8])> {
    let mut start = 0;
    loop {
        start += bytes.get(start..)?.iter().position(|byte| *byte == 0xff)?;
        let fill = bytes.get(start..)?.iter().position(|byte| *byte != 0xff)?;
        let end = start + fill;
        match *bytes.get(end)? {
            0 => start = end + 1,
            marker => return Some((bytes.get(..start)?, marker, bytes.get(end + 1..)?)),
        }
    }
}

/// The data of a scan: up to the next marker that is not a restart.
fn scan_data(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = bytes;
    loop {
        let (data, marker, after) = next_marker(rest)?;
        if !matches!(marker, 0xd0..=0xd7) {
            let left = rest.len() - data.len();
            return bytes.get(..bytes.len() - left);
        }
        rest = after;
    }
}

fn jpeg_frame(content: &[u8], max_side: u32) -> Result<Frame, String> {
    let (header, components) = content.split_first_chunk::<6>().ok_or_else(broken)?;
    let [_, h0, h1, w0, w1, count] = *header;
    let width = u32::from(u16::from_be_bytes([w0, w1]));
    let height = u32::from(u16::from_be_bytes([h0, h1]));
    let pixels = pixels(width, height, max_side)?;
    if !matches!(count, 1 | 3 | 4) || components.len() != usize::from(count) * 3 {
        return Err(broken());
    }

    // Each component says how many blocks of 8 x 8 it has across and down in
    // one unit. A unit is as large as the largest of them, and the picture is
    // a whole number of units.
    let sampling: Vec<(u32, u32)> = components
        .as_chunks::<3>()
        .0
        .iter()
        .map(|[_, both, _]| (u32::from(both >> 4), u32::from(both & 15)))
        .collect();
    let allowed = |(across, down): &(u32, u32)| (1..=4).contains(across) && (1..=4).contains(down);
    if !sampling.iter().all(allowed) {
        return Err(broken());
    }
    let across = sampling
        .iter()
        .map(|(across, _)| *across)
        .max()
        .unwrap_or(1);
    let down = sampling.iter().map(|(_, down)| *down).max().unwrap_or(1);
    let units = u64::from(width.div_ceil(8 * across)) * u64::from(height.div_ceil(8 * down));
    let blocks: u32 = sampling.iter().map(|(across, down)| across * down).sum();
    Ok(Frame {
        pixels,
        components: count,
        coefficients: units * u64::from(blocks) * 64 * 2,
    })
}

// ---- WebP ------------------------------------------------------------------

/// The parts of a WebP file that make up a picture that does not move.
#[derive(Default)]
struct Parts<'a> {
    /// The size and flags of an extended file.
    extended: Option<&'a [u8]>,
    lossy: Option<&'a [u8]>,
    lossless: Option<&'a [u8]>,
    alpha: Option<&'a [u8]>,
}

fn webp(file: &[u8], max_side: u32, max_memory: u64) -> Result<Sifted, String> {
    let parts = webp_parts(file)?;
    let canvas = parts.extended.map(webp_canvas).transpose()?;
    if let Some((width, height, _)) = canvas {
        pixels(width, height, max_side)?;
    }
    let has_alpha = canvas.is_some_and(|(_, _, alpha)| alpha);

    let mut chunks = Vec::new();
    let (size, picture, working) = match (parts.lossy, parts.lossless) {
        (Some(lossy), None) => {
            let (width, height) = lossy_size(lossy)?;
            let count = pixels(width, height, max_side)?;
            let alpha = parts.alpha.filter(|_| has_alpha);
            if let Some(alpha) = alpha {
                chunks.push((b"ALPH", alpha));
            }
            chunks.push((b"VP8 ", lossy));
            // Brightness for every pixel and two colors for every fourth, both
            // for whole blocks of 16 x 16.
            let blocks = u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16));
            let planes = blocks * 384;
            let picture = count * if alpha.is_some() { 4 } else { 3 };
            // The decoder copies the data, into a buffer that can be twice as
            // large and grows from half of that.
            let copies = 4 * lossy.len() as u64;
            let mut working = planes + copies;
            if let Some(alpha) = alpha {
                working += alpha_memory(alpha, width, height, max_memory)?;
            }
            ((width, height), picture, working)
        }
        (None, Some(lossless)) => {
            let (width, height, stream) = vp8l::header(lossless).map_err(refusal)?;
            let count = pixels(width, height, max_side)?;
            chunks.push((b"VP8L", lossless));
            // Without alpha the decoder makes four channels first, and then
            // copies three of them into the picture.
            let opaque = match canvas {
                Some((_, _, alpha)) => !alpha,
                None => lossless.get(4).is_some_and(|byte| byte & 0x10 == 0),
            };
            let (picture, first) = if opaque { (3, 4) } else { (4, 0) };
            let working = vp8l::working_memory(stream, width, height, max_memory);
            let working = count * first + working.map_err(refusal)?;
            ((width, height), count * picture, working)
        }
        _ => return Err(broken()),
    };
    if canvas.is_some_and(|(width, height, _)| (width, height) != size) {
        return Err(broken());
    }

    let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
    if let Some(extended) = parts.extended {
        // Only the flag for alpha stays, and for a lossy picture only if it has
        // any.
        let lossless = parts.lossless.is_some();
        let alpha = has_alpha && (lossless || parts.alpha.is_some());
        let flags = if alpha { 0x10 } else { 0 };
        let mut header = extended.get(..10).ok_or_else(broken)?.to_vec();
        if let Some(first) = header.first_mut() {
            *first = flags;
        }
        push_chunk(&mut bytes, b"VP8X", &header)?;
    }
    for (name, content) in chunks {
        push_chunk(&mut bytes, name, content)?;
    }
    let length = u32::try_from(bytes.len() - 8).map_err(|_| broken())?;
    if let Some(place) = bytes.get_mut(4..8) {
        place.copy_from_slice(&length.to_le_bytes());
    }
    Ok(Sifted::new(bytes, picture, working))
}

fn webp_parts(file: &[u8]) -> Result<Parts<'_>, String> {
    let mut parts = Parts::default();
    // After the 12 bytes of the file header come the chunks: four letters, the
    // length, and that many bytes, padded to an even number. Nothing may come
    // after the length that the file header gives.
    let (header, rest) = file.split_first_chunk::<12>().ok_or_else(cut_off)?;
    let [_, _, _, _, l0, l1, l2, l3, ..] = *header;
    let length = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
    let length = length.checked_sub(4).ok_or_else(broken)?;
    let mut rest = rest.get(..length).ok_or_else(cut_off)?;
    while let Some((header, after)) = rest.split_first_chunk::<8>() {
        let [a, b, c, d, length @ ..] = *header;
        let length = u32::from_le_bytes(length) as usize;
        let content = after.get(..length).ok_or_else(cut_off)?;
        rest = after.get(length + length % 2..).unwrap_or_default();
        let place = match &[a, b, c, d] {
            b"ANIM" | b"ANMF" => return Err("it is an animation".to_string()),
            b"VP8X" => &mut parts.extended,
            b"VP8 " => &mut parts.lossy,
            b"VP8L" => &mut parts.lossless,
            b"ALPH" => &mut parts.alpha,
            _ => continue,
        };
        // The decoder uses the first of each kind.
        place.get_or_insert(content);
    }
    Ok(parts)
}

/// Width, height, and whether the file says that it has alpha.
fn webp_canvas(extended: &[u8]) -> Result<(u32, u32, bool), String> {
    let content = extended.first_chunk::<10>().ok_or_else(broken)?;
    let [flags, _, _, _, w0, w1, w2, h0, h1, h2] = *content;
    let width = u32::from_le_bytes([w0, w1, w2, 0]) + 1;
    let height = u32::from_le_bytes([h0, h1, h2, 0]) + 1;
    if flags & 0x02 != 0 {
        return Err("it is an animation".to_string());
    }
    Ok((width, height, flags & 0x10 != 0))
}

fn lossy_size(lossy: &[u8]) -> Result<(u32, u32), String> {
    // Three bytes of flags, three of signature, the width, the height. The top
    // two bits of each size are for something else.
    let header = lossy.first_chunk::<10>().ok_or_else(broken)?;
    let [_, _, _, 0x9d, 0x01, 0x2a, w0, w1, h0, h1] = *header else {
        return Err(broken());
    };
    let side = |low, high| u32::from(u16::from_le_bytes([low, high]) & 0x3fff);
    Ok((side(w0, w1), side(h0, h1)))
}

/// What the alpha channel of a lossy picture takes until it is merged.
fn alpha_memory(alpha: &[u8], width: u32, height: u32, limit: u64) -> Result<u64, String> {
    let (first, stream) = alpha.split_first().ok_or_else(broken)?;
    let count = u64::from(width) * u64::from(height);
    match first & 3 {
        // As it is.
        0 => Ok(count),
        // A lossless picture whose green is the alpha.
        1 => {
            let working = vp8l::working_memory(stream, width, height, limit);
            Ok(count * 5 + working.map_err(refusal)?)
        }
        _ => Err(broken()),
    }
}

fn refusal(refusal: Refusal) -> String {
    match refusal {
        Refusal::TooMuch => too_much_memory(),
        Refusal::Broken => broken(),
    }
}

pub fn too_much_memory() -> String {
    "decoding it would go over the memory limit".to_string()
}

fn push_chunk(bytes: &mut Vec<u8>, name: &[u8; 4], content: &[u8]) -> Result<(), String> {
    let length = u32::try_from(content.len()).map_err(|_| broken())?;
    bytes.extend(name);
    bytes.extend(length.to_le_bytes());
    bytes.extend(content);
    if content.len() % 2 == 1 {
        bytes.push(0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::hostile_images::{
        chunk, finish_with_groups, lossless, lossy, png_chunk, progressive_jpeg, segment, webp,
        webp_with_groups,
    };
    use crate::user_wallpaper::tests::encoded;
    use crate::user_wallpaper::{decode, MAX_MEMORY, MAX_SIDE};
    use std::path::Path;
    use std::process::Command;
    use std::time::Instant;

    fn sifted(format: ImageFormat, file: &[u8]) -> Result<Sifted, String> {
        sift(format, file, MAX_SIDE, MAX_MEMORY)
    }

    // ---- What is left out ------------------------------------------------

    /// Each file has parts that decoders keep, unpack or read again and again.
    /// None of them reaches the decoder, and the picture stays the same.
    #[test]
    fn only_the_picture_reaches_the_decoder() {
        let secret = [b"left out".as_slice(), &[7; 3000]].concat();
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let plain = encoded(20, 10, format);
            let mut file = plain.clone();
            match format {
                ImageFormat::Jpeg => {
                    for marker in [0xe1, 0xe2, 0xed, 0xfe] {
                        file.splice(2..2, segment(marker, &secret));
                    }
                    // Like the second picture that some cameras add.
                    file.extend(&secret);
                }
                ImageFormat::Png => {
                    for name in [b"iCCP", b"zTXt", b"eXIf", b"acTL"] {
                        // Behind the signature and the header.
                        file.splice(33..33, png_chunk(name, &secret));
                    }
                }
                _ => {
                    let picture = plain[12..].to_vec();
                    file = webp(&[
                        chunk(b"VP8X", &[0x2c, 0, 0, 0, 19, 0, 0, 9, 0, 0]),
                        chunk(b"ICCP", &secret),
                        picture,
                        chunk(b"EXIF", &secret),
                        chunk(b"XMP ", &secret),
                    ]);
                }
            }
            let sifted = sifted(format, &file).unwrap();
            let left = sifted.bytes.windows(8).any(|part| part == b"left out");
            assert!(!left, "{format:?}");
            let decoder = |bytes: &[u8]| image::load_from_memory_with_format(bytes, format);
            assert_eq!(decoder(&sifted.bytes).unwrap(), decoder(&plain).unwrap());
        }
    }

    /// Two frames in one file, of which a decoder could pick the other.
    #[test]
    fn a_file_with_two_pictures_for_one_place_is_refused() {
        let jpeg = progressive_jpeg(16, 16, 3, 1);
        let mut twice = jpeg.clone();
        let frame = jpeg.windows(2).position(|two| two == [0xff, 0xc2]);
        let frame = frame.unwrap();
        twice.splice(frame..frame, jpeg[frame..frame + 19].to_vec());
        assert!(sifted(ImageFormat::Jpeg, &jpeg).is_ok());
        assert!(sifted(ImageFormat::Jpeg, &twice).is_err());

        let both = webp(&[
            chunk(b"VP8X", &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            chunk(b"VP8 ", &lossy(1, 1)),
            webp_with_groups(1)[12..].to_vec(),
        ]);
        assert!(sifted(ImageFormat::WebP, &both).is_err());
    }

    /// Some programs set the flag for alpha and write none. Both `image` and
    /// the sum have to go by what is there.
    #[test]
    fn a_lossy_webp_that_only_claims_alpha_loads() {
        let file = webp(&[
            chunk(b"VP8X", &[0x10, 0, 0, 0, 31, 0, 0, 31, 0, 0]),
            chunk(b"VP8 ", &lossy(32, 32)),
        ]);
        assert!(decode(file).is_ok());
    }

    /// A lossless file that `cwebp` 1.x wrote (through ImageMagick), with
    /// transforms, a color cache and several groups of codes.
    #[test]
    fn a_file_of_the_usual_webp_program_is_read_to_the_end() {
        let file = include_bytes!("../tests/images/lossless.webp");
        let sifted = sifted(ImageFormat::WebP, file).unwrap();
        let plain = image::load_from_memory(file).unwrap();
        assert_eq!(image::load_from_memory(&sifted.bytes).unwrap(), plain);
    }

    /// Whatever a byte says, there is an answer: no panic and no endless loop.
    #[test]
    fn a_damaged_file_never_panics() {
        let good = [
            (ImageFormat::Jpeg, progressive_jpeg(40, 40, 3, 2)),
            (ImageFormat::Png, encoded(20, 10, ImageFormat::Png)),
            (ImageFormat::WebP, webp_with_alpha(20, 3)),
            (ImageFormat::WebP, webp_with_groups(3)),
            (
                ImageFormat::WebP,
                include_bytes!("../tests/images/lossless.webp").to_vec(),
            ),
        ];
        let mut seed = 1u32;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % below
        };
        for (format, file) in good {
            assert!(sifted(format, &file).is_ok(), "{format:?}");
            for _ in 0..200 {
                let mut damaged = file.clone();
                for _ in 0..=random(3) {
                    // Most of what counts is near the start.
                    let end = if random(2) == 0 { 80 } else { file.len() };
                    let place = random(end.min(file.len()));
                    damaged[place] = random(256) as u8;
                }
                let _ = sifted(format, &damaged);
            }
        }
    }

    // ---- The sum ---------------------------------------------------------

    /// The largest number up to `limit` for which `file` gives one that is
    /// accepted.
    fn largest(limit: u32, file: impl Fn(u32) -> Vec<u8>) -> u32 {
        let (mut good, mut bad) = (1, limit + 1);
        while bad - good > 1 {
            let middle = good.midpoint(bad);
            let bytes = file(middle);
            let format = image::guess_format(&bytes).unwrap();
            let accepted = sifted(format, &bytes).is_ok_and(|s| s.memory <= MAX_MEMORY);
            *(if accepted { &mut good } else { &mut bad }) = middle;
        }
        good
    }

    fn jpeg_of(side: u32, components: u8) -> Vec<u8> {
        let side = u16::try_from(side).unwrap();
        progressive_jpeg(side, side, components, 1)
    }

    fn webp_with_codes(side: u32, groups: u32) -> Vec<u8> {
        let image = finish_with_groups(&mut lossless(side, side), groups);
        webp(&[chunk(b"VP8L", &image)])
    }

    /// The alpha is a lossless picture of its own.
    fn webp_with_alpha(side: u32, groups: u32) -> Vec<u8> {
        let image = finish_with_groups(&mut Default::default(), groups);
        let [low, high, ..] = (side - 1).to_le_bytes();
        webp(&[
            chunk(b"VP8X", &[0x10, 0, 0, 0, low, high, 0, low, high, 0]),
            chunk(b"ALPH", &[&[1], image.as_slice()].concat()),
            chunk(b"VP8 ", &lossy(side, side)),
        ])
    }

    /// Files that each spend the memory in another place. With `at_the_limit`,
    /// each is the most expensive one of its kind that is accepted.
    fn expensive_files(at_the_limit: bool) -> [(&'static str, Vec<u8>); 6] {
        let pick = |small, limit, file: &dyn Fn(u32) -> Vec<u8>| {
            file(if at_the_limit {
                largest(limit, file)
            } else {
                small
            })
        };
        let side = if at_the_limit { MAX_SIDE } else { 800 };
        let codes = |n| webp_with_codes(side, n);
        let alpha_codes = |n| webp_with_alpha(side * 3 / 4, n);
        [
            ("JPEG, three components", jpeg_of(side, 3)),
            ("JPEG, four", pick(side, side, &|n| jpeg_of(n, 4))),
            ("WebP, codes", pick(500, 65_536, &codes)),
            ("WebP, one pixel", pick(2000, 65_536, &webp_with_groups)),
            ("WebP, alpha", pick(side, side, &|n| webp_with_alpha(n, 1))),
            ("WebP, alpha with codes", pick(500, 65_536, &alpha_codes)),
        ]
    }

    /// The same picture is fine without alpha, or a little smaller.
    #[test]
    fn a_huge_lossy_webp_with_alpha_is_over_the_limit() {
        let memory = |file: Vec<u8>| sifted(ImageFormat::WebP, &file).unwrap().memory;
        let opaque = webp(&[chunk(b"VP8 ", &lossy(MAX_SIDE, MAX_SIDE))]);
        assert!(memory(opaque) < MAX_MEMORY);
        assert!(memory(webp_with_alpha(5760, 1)) < MAX_MEMORY);
        assert!(memory(webp_with_alpha(MAX_SIDE, 1)) > MAX_MEMORY);
    }

    /// The memory of this process in KiB, now or at its highest.
    fn memory(name: &str) -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with(name)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    /// Decodes a file and compares what it took with the sum. Nothing else may
    /// run in the process.
    fn measure(name: &str, file: Vec<u8>) {
        const MIB: u64 = 1024 * 1024;
        let format = image::guess_format(&file).unwrap();
        let sum = sifted(format, &file).map_or(0, |sifted| sifted.memory);
        let before = memory("VmRSS:") - file.len() as u64 / 1024;
        // Sets the highest value back to the present one.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let length = file.len();
        let start = Instant::now();
        let refused = decode(file).err();
        let time = start.elapsed();
        let took = (memory("VmHWM:") - before) * 1024;
        println!(
            "{name}: file {:.1} MiB, sum {} MiB, took {} MiB in {time:.1?}, {}",
            length as f64 / MIB as f64,
            sum / MIB,
            took / MIB,
            refused.as_deref().unwrap_or("accepted")
        );
        // A few megabytes of the process are not from the decoder.
        assert!(took <= sum.min(MAX_MEMORY) + 8 * MIB || refused.is_some());
        assert!(took <= MAX_MEMORY + 40 * MIB);
    }

    /// Measures the most expensive files, and every file in the folder that
    /// `MODGUD_IMAGES` names. For the numbers in `docs/ARCHITECTURE.md`:
    ///
    /// ```text
    /// cargo test --release --bin modgud -- --ignored --exact --nocapture \
    ///     image_sieve::tests::measure_the_memory
    /// ```
    #[test]
    #[ignore = "needs a process of its own; the test below starts it"]
    fn measure_the_memory() {
        for (name, file) in expensive_files(std::env::var("MODGUD_SMALL").is_err()) {
            measure(name, file);
        }
        if let Ok(folder) = std::env::var("MODGUD_IMAGES") {
            let mut paths: Vec<_> = std::fs::read_dir(Path::new(&folder))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            paths.sort();
            for path in paths {
                measure(&path.to_string_lossy(), std::fs::read(&path).unwrap());
            }
        }
    }

    /// The same with smaller pictures, so that a decoder that changes cannot
    /// make the sums wrong without anybody noticing.
    #[test]
    fn no_decoder_takes_more_than_the_sum() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture"])
            .arg("image_sieve::tests::measure_the_memory")
            .env("MODGUD_SMALL", "1")
            .env_remove("MODGUD_IMAGES")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        assert_eq!(said.matches(", accepted").count(), 6, "{said}");
    }
}
