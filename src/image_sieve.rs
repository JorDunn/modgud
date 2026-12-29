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
//! Three rules keep that sum true:
//!
//! - **The decoder gets a new file, not the user's.** It has only the chunks or
//!   segments that make up the picture, each once where the format wants one,
//!   and in the order that the decoder expects. Profiles, previews, comments
//!   and animations are gone.
//! - **Both must find the same parts in that file.** A decoder can take a
//!   length to mean something else than this module does, miss the next part,
//!   and find another picture inside it. So no part goes on only because its
//!   length fits in the file: its content has to fill the length exactly, as
//!   the decoder's own code reads it, or the part is written anew. After that,
//!   [`Sifted::fits`] compares what the decoder found with what is here.
//! - **The sums follow the decoders' own code**: `image` 0.25.10, `png` 0.18.1,
//!   `zune-jpeg` 0.5.15 and `image-webp` 0.2.4. When one of them changes,
//!   run the measurement at the end of this file again.

use image::{ImageDecoder, ImageFormat};

use crate::vp8l::{self, Refusal};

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
    /// What the decoder needs on top of the pixels.
    working: u64,
    /// The width and the height.
    size: (u32, u32),
    /// The most bytes that the decoded pixels can take.
    picture: u64,
}

impl Sifted {
    /// `picture` is what the decoded pixels take, and `working` what the
    /// decoder needs on top of them.
    ///
    /// [`sift`] fills in `memory`, which needs what the caller does next.
    fn new(bytes: Vec<u8>, size: (u32, u32), picture: u64, working: u64) -> Sifted {
        Sifted {
            bytes,
            memory: 0,
            working,
            size,
            picture,
        }
    }

    /// Whether the decoder that read the start of `bytes` found the picture that
    /// the sum is for. It should always be so. If a decoder ever reads a part in
    /// another way, this ends the load before the pixels get their memory.
    pub fn fits(&self, decoder: &impl ImageDecoder) -> bool {
        decoder.dimensions() == self.size && decoder.total_bytes() <= self.picture
    }
}

/// Prepares a JPEG, PNG or WebP file in which no side may be over `max_side`.
/// `max_memory` only ends the count early: compare [`Sifted::memory`] with it.
/// `scaling` gives the most that the caller takes to make its smaller picture
/// from one of this width and height, next to the decoded pixels.
pub fn sift(
    format: ImageFormat,
    file: &[u8],
    max_side: u32,
    max_memory: u64,
    scaling: fn(u32, u32) -> u64,
) -> Result<Sifted, String> {
    let mut sifted = match format {
        ImageFormat::Jpeg => jpeg(file, max_side),
        ImageFormat::Png => png(file, max_side),
        ImageFormat::WebP => webp(file, max_side, max_memory),
        _ => Err("no other format is supported".to_string()),
    }?;
    // The decoder has ended when the caller scales the pixels, so only the
    // larger of what each needs counts. At least the size of the pixels counts,
    // because the wallpaper's smaller copy may be as large as they are.
    let (width, height) = sifted.size;
    let after = sifted.picture.max(scaling(width, height));
    sifted.memory =
        sifted.bytes.len() as u64 + sifted.picture + sifted.working.max(after) + SMALL_BYTES;
    Ok(sifted)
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

/// The last chunk of every PNG file: no content, the name, the checksum.
const PNG_END: [u8; 12] = *b"\0\0\0\0IEND\xae\x42\x60\x82";

/// Keeps the header, the palette, the transparency and the pixels. The others
/// can be large, and a color profile or a text can be compressed so that it
/// grows a thousandfold.
///
/// Every chunk says how long it is, and the decoder goes by that alone, so a
/// chunk can be copied as it is. It checks the content and the checksum itself.
/// It stops after the pixels, though: a second header behind them would count
/// here and not there, so there may be only one.
///
/// The decoder turns the pixels into the picture row by row, so it needs no
/// other memory that grows with the picture.
fn png(file: &[u8], max_side: u32) -> Result<Sifted, String> {
    let (signature, mut rest) = file.split_first_chunk::<8>().ok_or_else(cut_off)?;
    let mut bytes = Vec::with_capacity(file.len());
    bytes.extend(signature);
    let mut header = None;
    let (mut palette, mut transparency, mut data) = (false, false, false);
    loop {
        // The length of the content, four letters, the content, a checksum.
        let (length, after) = rest.split_first_chunk::<4>().ok_or_else(cut_off)?;
        let length = u32::from_be_bytes(*length) as usize;
        let chunk = rest.get(..length.saturating_add(12)).ok_or_else(cut_off)?;
        rest = rest.get(chunk.len()..).unwrap_or_default();
        let (name, content) = after.split_first_chunk::<4>().ok_or_else(cut_off)?;
        let content = content.get(..length).ok_or_else(cut_off)?;
        match name {
            b"IHDR" => {
                if header.is_some() {
                    return Err(broken());
                }
                header = Some(png_header(content, max_side)?);
            }
            b"PLTE" | b"tRNS" | b"IDAT" | b"IEND" if header.is_none() => return Err(broken()),
            b"PLTE" if palette => return Err(broken()),
            // The decoder reads neither behind the first pixels.
            b"PLTE" | b"tRNS" if data => continue,
            // It ignores a second one.
            b"tRNS" if transparency => continue,
            b"PLTE" => palette = true,
            b"tRNS" => transparency = true,
            b"IDAT" => data = true,
            b"IEND" => break,
            _ => continue,
        }
        bytes.extend(chunk);
    }
    bytes.extend(PNG_END);
    let (size, picture) = header.ok_or_else(broken)?;
    Ok(Sifted::new(bytes, size, picture, 0))
}

/// The size, and the most bytes that the pixels can take.
fn png_header(content: &[u8], max_side: u32) -> Result<((u32, u32), u64), String> {
    let [w0, w1, w2, w3, h0, h1, h2, h3, depth, _, _, _, _] = *content else {
        return Err(broken());
    };
    let width = u32::from_be_bytes([w0, w1, w2, w3]);
    let height = u32::from_be_bytes([h0, h1, h2, h3]);
    // Four channels, whatever the file has.
    let each = if depth == 16 { 8 } else { 4 };
    Ok(((width, height), pixels(width, height, max_side)? * each))
}

// ---- JPEG ------------------------------------------------------------------

/// What the frame header of a JPEG says.
struct Frame {
    size: (u32, u32),
    pixels: u64,
    components: u8,
    /// The coefficients of the whole picture, two bytes for each.
    coefficients: u64,
}

/// Keeps the frame, the tables, the scans, and what Adobe's segment says about
/// the colors. Everything after the end marker goes too: some cameras put a
/// second picture there.
///
/// `zune-jpeg` does not cut a segment out by its length and then read it. Each
/// kind has its own reader, which goes on wherever it stops. So for each kind
/// that is kept, the content is checked to end where that reader stops.
///
/// The JFIF segment, APP0, is left out. The reader for it takes one byte too
/// many from a short one. All it looks for is `AVI1`, the mark of a frame from a
/// video, which may come without code tables. Such a frame is refused.
fn jpeg(file: &[u8], max_side: u32) -> Result<Sifted, String> {
    let mut rest = file.strip_prefix(&[0xff, 0xd8]).ok_or_else(broken)?;
    let mut bytes = Vec::with_capacity(file.len());
    bytes.extend([0xff, 0xd8]);
    // The frame waits here for the first scan, so that the color segment can
    // always come before it.
    let mut frame: Option<(Frame, u8, &[u8])> = None;
    let mut color = None;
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
                frame = Some((jpeg_frame(content, max_side)?, marker, content));
            }
            0xc4 => {
                whole_tables(content, code_table)?;
                push_segment(&mut bytes, marker, content)?;
            }
            0xdb => {
                whole_tables(content, quantization_table)?;
                push_segment(&mut bytes, marker, content)?;
            }
            // After how many units the decoder restarts.
            0xdd => {
                if content.len() != 2 {
                    return Err(broken());
                }
                push_segment(&mut bytes, marker, content)?;
            }
            // Behind the first scan it is too late to change the colors.
            0xee if scans == 0 => color = adobe_color(content)?.or(color),
            0xda => {
                let (frame, kind, header) = frame.as_ref().ok_or_else(broken)?;
                // How many components, two bytes for each, and three more.
                let components = *content.first().ok_or_else(broken)?;
                let length = 1 + 2 * usize::from(components) + 3;
                if !(1..=4).contains(&components) || content.len() != length {
                    return Err(broken());
                }
                scans += 1;
                if scans > MAX_SCANS {
                    return Err(format!("it has over {MAX_SCANS} scans"));
                }
                if scans == 1 {
                    // With one component there are no colors to change, and the
                    // decoder would give three channels for it.
                    if let Some(color) = color.filter(|_| frame.components != 1) {
                        let adobe = [b"Adobe\0\x64\0\0\0\0".as_slice(), &[color]].concat();
                        push_segment(&mut bytes, 0xee, &adobe)?;
                    }
                    push_segment(&mut bytes, *kind, header)?;
                    collects = *kind == 0xc2 || components != frame.components;
                }
                push_segment(&mut bytes, marker, content)?;
                let data = scan_data(rest).ok_or_else(cut_off)?;
                bytes.extend(data);
                rest = rest.get(data.len()..).unwrap_or_default();
            }
            0xc3 | 0xc5..=0xcf | 0xdc => return Err("it is a rare kind of JPEG".to_string()),
            _ => {}
        }
    }
    bytes.extend([0xff, 0xd9]);

    let (frame, ..) = frame.filter(|_| scans > 0).ok_or_else(broken)?;
    let picture = frame.pixels * if frame.components == 1 { 1 } else { 3 };
    let collected = if collects { frame.coefficients } else { 0 };
    // `image` copies the file.
    let copy = bytes.len() as u64;
    Ok(Sifted::new(bytes, frame.size, picture, collected + copy))
}

fn push_segment(bytes: &mut Vec<u8>, marker: u8, content: &[u8]) -> Result<(), String> {
    // The length counts its own two bytes.
    let length = u16::try_from(content.len() + 2).map_err(|_| broken())?;
    bytes.extend([0xff, marker]);
    bytes.extend(length.to_be_bytes());
    bytes.extend(content);
    Ok(())
}

/// Checks that a segment is a row of whole tables and nothing else. `length`
/// gives the length of the table at the start of what is left.
fn whole_tables(content: &[u8], length: fn(&[u8]) -> Option<usize>) -> Result<(), String> {
    let mut rest = content;
    while !rest.is_empty() {
        let table = length(rest).ok_or_else(broken)?;
        rest = rest.get(table..).ok_or_else(broken)?;
    }
    Ok(())
}

/// A code table: its number, how many codes there are of each of the 16
/// lengths, and one byte for each code.
fn code_table(content: &[u8]) -> Option<usize> {
    let (number, counts) = content.split_first()?;
    let codes: usize = counts.get(..16)?.iter().map(|n| usize::from(*n)).sum();
    // Two kinds, and four of each.
    (number >> 4 <= 1 && number & 15 < 4 && codes <= 256).then_some(1 + 16 + codes)
}

/// 64 numbers of one or two bytes, behind a byte that says which.
fn quantization_table(content: &[u8]) -> Option<usize> {
    let number = content.first()?;
    (number >> 4 <= 1 && number & 15 < 4).then_some(1 + 64 * usize::from((number >> 4) + 1))
}

/// How Adobe's segment says that the colors are meant. Other programs use the
/// same marker for something else.
fn adobe_color(content: &[u8]) -> Result<Option<u8>, String> {
    if !content.starts_with(b"Adobe") {
        return Ok(None);
    }
    match content.get(11) {
        Some(color @ 0..=2) => Ok(Some(*color)),
        _ => Err(broken()),
    }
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
    let [8, h0, h1, w0, w1, count] = *header else {
        return Err("it is a rare kind of JPEG".to_string());
    };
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
        size: (width, height),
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
    if canvas.is_some() {
        // Only the flag for alpha stays, and for a lossy picture only if it has
        // any.
        let lossless = parts.lossless.is_some();
        let alpha = has_alpha && (lossless || parts.alpha.is_some());
        let flags = if alpha { 0x10 } else { 0 };
        let [w0, w1, w2, _] = (size.0 - 1).to_le_bytes();
        let [h0, h1, h2, _] = (size.1 - 1).to_le_bytes();
        let header = [flags, 0, 0, 0, w0, w1, w2, h0, h1, h2];
        push_chunk(&mut bytes, b"VP8X", &header)?;
    }
    for (name, content) in chunks {
        push_chunk(&mut bytes, name, content)?;
    }
    let length = u32::try_from(bytes.len() - 8).map_err(|_| broken())?;
    if let Some(place) = bytes.get_mut(4..8) {
        place.copy_from_slice(&length.to_le_bytes());
    }
    Ok(Sifted::new(bytes, size, picture, working))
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
    // two bits of each size are for something else. The lowest flag is set in a
    // picture that builds on the one before, and that one has no size.
    let header = lossy.first_chunk::<10>().ok_or_else(broken)?;
    let [flags, _, _, 0x9d, 0x01, 0x2a, w0, w1, h0, h1] = *header else {
        return Err(broken());
    };
    if flags & 1 != 0 {
        return Err(broken());
    }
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
pub mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::hostile_images::{
        chunk, damaged, finish_with_groups, jpeg_in_a_segment, lossless, lossy, png_chunk,
        progressive_jpeg, segment, webp, webp_with_groups, Random,
    };
    use crate::user_wallpaper::tests::decode;
    use crate::user_wallpaper::tests::encoded;
    use crate::user_wallpaper::{MAX_MEMORY, MAX_SIDE, SCALING_BYTES};
    use image::{ImageDecoder, ImageReader, ImageResult};
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::Instant;

    fn sifted(format: ImageFormat, file: &[u8]) -> Result<Sifted, String> {
        sift(format, file, MAX_SIDE, MAX_MEMORY, |_, _| SCALING_BYTES)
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
                    let jfif = |bytes: &[u8]| bytes.windows(4).any(|part| part == b"JFIF");
                    assert!(jfif(&plain));
                    assert!(!jfif(&sifted(format, &plain).unwrap().bytes));
                    for marker in [0xe0, 0xe1, 0xe2, 0xed, 0xee, 0xfe] {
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

    /// The size and the pixel bytes that the decoder reports for a file.
    fn decoder_says(format: ImageFormat, file: &[u8]) -> ImageResult<((u32, u32), u64)> {
        let decoder = ImageReader::with_format(Cursor::new(file), format).into_decoder()?;
        Ok((decoder.dimensions(), decoder.total_bytes()))
    }

    /// `zune-jpeg` reads five bytes from each APP0 segment that says it is
    /// longer than that, although two of the length are the length itself. With
    /// four bytes of content it takes one of the next marker as well, and then
    /// looks for markers inside the segment after it.
    #[test]
    fn a_jpeg_inside_a_segment_is_never_decoded() {
        for scans in [1, 98] {
            let file = jpeg_in_a_segment(0xe0, &[0; 4], 0xe0, 640, scans);
            // The decoder alone finds the hidden one.
            let alone = decoder_says(ImageFormat::Jpeg, &file).unwrap();
            assert_eq!(alone.0, (640, 640));
            let sifted = sifted(ImageFormat::Jpeg, &file).unwrap();
            let found = decoder_says(ImageFormat::Jpeg, &sifted.bytes).unwrap();
            assert_eq!(found.0, (1, 1), "{scans} scans");
        }
    }

    /// The decoder stops after the pixels, so it never sees the second header.
    #[test]
    fn a_png_with_a_second_header_is_refused() {
        let mut file = encoded(20, 10, ImageFormat::Png);
        let small = encoded(1, 1, ImageFormat::Png)[8..33].to_vec();
        let end = file.len() - 12;
        file.splice(end..end, small);
        assert_eq!(
            decoder_says(ImageFormat::Png, &file).unwrap().0,
            (20, 10),
            "the decoder alone takes the first"
        );
        assert!(sifted(ImageFormat::Png, &file).is_err());
    }

    /// An Adobe segment behind the frame made the decoder give three channels
    /// for a picture with one, and the sum had one.
    #[test]
    fn a_gray_jpeg_has_one_channel_whatever_its_color_segment_says() {
        let mut file = progressive_jpeg(16, 16, 1, 1);
        let scan = file.windows(2).position(|two| two == [0xff, 0xda]).unwrap();
        file.splice(scan..scan, segment(0xee, b"Adobe\0\x64\0\0\0\0\x01"));
        let sifted = sifted(ImageFormat::Jpeg, &file).unwrap();
        let found = decoder_says(ImageFormat::Jpeg, &sifted.bytes).unwrap();
        assert_eq!(found, ((16, 16), 256));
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

    /// The same for every file in the folder that `MODGUD_IMAGES` names: the
    /// decoder makes the same pixels from the file and from the new one.
    #[test]
    #[ignore = "needs a folder with ordinary pictures"]
    fn ordinary_files_keep_their_pixels() {
        let mut count = 0;
        for (path, file) in files_in(&std::env::var("MODGUD_IMAGES").unwrap()) {
            let format = image::guess_format(&file).unwrap();
            let decoder = |bytes: &[u8]| image::load_from_memory_with_format(bytes, format);
            let sifted = match sifted(format, &file) {
                Ok(sifted) => sifted,
                Err(reason) => {
                    println!("{path}: refused, {reason}");
                    continue;
                }
            };
            let same = decoder(&sifted.bytes).unwrap() == decoder(&file).unwrap();
            assert!(same, "{path}");
            count += 1;
        }
        println!("{count} files have the same pixels");
    }

    fn files_in(folder: &str) -> Vec<(String, Vec<u8>)> {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        paths.sort();
        let read = |path: PathBuf| (path.display().to_string(), std::fs::read(&path).unwrap());
        paths.into_iter().map(read).collect()
    }

    // ---- One file, two readers -------------------------------------------

    /// The last guard, for a decoder that reads a part in a way that nobody
    /// thought of.
    #[test]
    fn a_decoder_with_another_picture_does_not_fit() {
        let sifted = sifted(ImageFormat::Png, &encoded(20, 10, ImageFormat::Png)).unwrap();
        let fits = |file: &[u8]| {
            let reader = ImageReader::with_format(Cursor::new(file), ImageFormat::Png);
            sifted.fits(&reader.into_decoder().unwrap())
        };
        assert!(fits(&sifted.bytes));
        assert!(!fits(&encoded(20, 11, ImageFormat::Png)));
        // The same size with 16 bits for each channel.
        let mut deep = Vec::new();
        image::DynamicImage::new_rgba16(20, 10)
            .write_to(&mut Cursor::new(&mut deep), ImageFormat::Png)
            .unwrap();
        assert!(!fits(&deep));
    }

    /// Every kind of JPEG segment in every short length, with a whole JPEG in
    /// the segment after it. The decoder must find the picture that is counted.
    #[test]
    fn no_short_segment_lets_the_decoder_into_the_next_one() {
        let mut accepted = 0;
        for marker in 0xc0..=0xfe {
            // These have no length.
            if matches!(marker, 0xd0..=0xd9) {
                continue;
            }
            for length in 0..=20 {
                for start in [b"".as_slice(), b"Adobe", b"AVI1", &[0x11; 20]] {
                    let mut content = start.to_vec();
                    content.resize(length, 0);
                    for cover in [marker, 0xe0, 0xee] {
                        let file = jpeg_in_a_segment(marker, &content, cover, 64, 1);
                        let Ok(sifted) = sifted(ImageFormat::Jpeg, &file) else {
                            continue;
                        };
                        assert_eq!(sifted.size, (1, 1));
                        // The decoder may refuse the file, but not see another.
                        if let Ok(found) = decoder_says(ImageFormat::Jpeg, &sifted.bytes) {
                            let place = format!("{marker:x} with {content:?}, then {cover:x}");
                            assert_eq!(found, ((1, 1), 3), "{place}");
                            accepted += 1;
                        }
                    }
                }
            }
        }
        assert!(accepted > 5000, "only {accepted} files got to the decoder");
    }

    /// Small good files, each with a larger one that may end up inside it.
    fn files_to_damage() -> Vec<(ImageFormat, Vec<u8>, Vec<u8>)> {
        let real = include_bytes!("../tests/images/lossless.webp").to_vec();
        let (jpeg, png, webp) = (ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP);
        let mut palette = encoded(9, 9, png);
        palette.splice(33..33, png_chunk(b"PLTE", &[7; 30]));
        palette.splice(33..33, png_chunk(b"tRNS", &[0, 1, 0, 2, 0, 3]));
        vec![
            (jpeg, encoded(20, 10, jpeg), progressive_jpeg(90, 90, 4, 1)),
            (jpeg, progressive_jpeg(40, 40, 3, 2), encoded(70, 70, jpeg)),
            (jpeg, progressive_jpeg(30, 30, 4, 1), encoded(70, 70, jpeg)),
            (jpeg, progressive_jpeg(30, 30, 1, 3), encoded(70, 70, jpeg)),
            (png, encoded(20, 10, png), encoded(90, 90, png)),
            (png, palette, encoded(90, 90, png)),
            (webp, webp_with_alpha(20, 3), webp_with_groups(3)),
            (webp, webp_with_groups(3), encoded(90, 90, webp)),
            (webp, encoded(20, 10, webp), webp_with_alpha(90, 1)),
            (webp, real, encoded(20, 10, webp)),
        ]
    }

    /// What is wrong with how a damaged file was handled, if anything. The
    /// first answer says whether the decoder gave a picture.
    fn compare_readers(format: ImageFormat, file: &[u8], most: u64) -> Result<bool, String> {
        // A panic here goes on to the caller: the sieve may never panic.
        let Ok(sifted) = sifted(format, file) else {
            return Ok(false);
        };
        let again = sifted_again(format, &sifted.bytes)?;
        if again.bytes != sifted.bytes || again.size != sifted.size {
            return Err("the sieve reads its own file in another way".to_string());
        }
        if let Ok((size, bytes)) = decoder_says(format, &sifted.bytes) {
            if size != sifted.size || bytes > sifted.picture {
                let (counted, most) = (sifted.size, sifted.picture);
                return Err(format!(
                    "counted {counted:?} and {most} bytes, but the decoder says {size:?} and {bytes}"
                ));
            }
        }
        if sifted.memory > MAX_MEMORY || sifted.picture > most {
            return Ok(false);
        }

        let before = memory("VmRSS:");
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        // A decoder may panic; `user_wallpaper.rs` runs it on a thread for that.
        let bytes = file.to_vec();
        let decoded = std::panic::catch_unwind(|| decode(bytes));
        let took = memory("VmHWM:").saturating_sub(before) * 1024;
        if took > sifted.memory + 8 * 1024 * 1024 {
            return Err(format!("it took {took} bytes, not {}", sifted.memory));
        }
        Ok(matches!(decoded, Ok(Ok(_))))
    }

    fn sifted_again(format: ImageFormat, file: &[u8]) -> Result<Sifted, String> {
        sifted(format, file).map_err(|reason| format!("its own file is refused: {reason}"))
    }

    /// Damages files and lets both readers have them. `MODGUD_FILES` says how
    /// many, `MODGUD_FIRST` with which number to start, and `MODGUD_PIXELS` up to
    /// how many bytes of pixels a file is decoded and not only looked at:
    ///
    /// ```text
    /// MODGUD_FILES=1000000 cargo test --release --bin modgud -- --ignored \
    ///     --exact --nocapture image_sieve::tests::damage_files
    /// ```
    #[test]
    #[ignore = "needs a process of its own; the test below starts it"]
    fn damage_files() {
        let number = |name, otherwise: u32| -> u32 {
            std::env::var(name).map_or(otherwise, |value| value.parse().unwrap())
        };
        let first = number("MODGUD_FIRST", 0);
        let last = first + number("MODGUD_FILES", 6000);
        let most = u64::from(number("MODGUD_PIXELS", 100_000));
        // Panics in the decoder are expected. One in the sieve ends the test, and
        // the number of its file is the last line then.
        std::panic::set_hook(Box::new(|_| {}));
        let good = files_to_damage();
        for (format, file, _) in &good {
            assert_eq!(compare_readers(*format, file, most), Ok(true));
        }
        let (mut pictures, mut wrong) = (0, 0);
        let mut slowest = (std::time::Duration::ZERO, 0);
        for number in first..last {
            let (format, file, other) = &good[number as usize % good.len()];
            let file = damaged(*format, file, other, &mut Random(number));
            let start = Instant::now();
            let result = std::panic::catch_unwind(|| compare_readers(*format, &file, most));
            slowest = slowest.max((start.elapsed(), number));
            match result {
                Ok(Ok(picture)) => pictures += u32::from(picture),
                Ok(Err(problem)) => {
                    println!("file {number}, {format:?}: {problem}");
                    wrong += 1;
                }
                Err(_) => {
                    println!("file {number}, {format:?}: the sieve panicked");
                    wrong += 1;
                }
            }
        }
        let files = last - first;
        println!("{files} files, {pictures} gave a picture, {wrong} wrong, slowest {slowest:?}");
        // Otherwise the damage is so bad that the decoders are not tested.
        assert!(wrong == 0 && pictures > files / 20);
    }

    /// Runs a test that needs a process of its own, and gives what it printed.
    /// `test` is its full name.
    pub fn alone(test: &str, settings: &[(&str, &str)]) -> String {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture"])
            .arg(test)
            .env_remove("MODGUD_IMAGES")
            .envs(settings.iter().copied())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{said}");
        said
    }

    /// Whatever a byte says: no panic and no endless loop in the sieve, and the
    /// decoder finds the picture that was counted and takes no more than that.
    #[test]
    fn a_damaged_file_is_read_in_one_way() {
        let said = alone("image_sieve::tests::damage_files", &[]);
        assert!(said.contains("6000 files"), "{said}");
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
    pub fn webp_with_alpha(side: u32, groups: u32) -> Vec<u8> {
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
    fn expensive_files(at_the_limit: bool) -> [(&'static str, Vec<u8>); 7] {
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
            (
                "JPEG, another inside",
                jpeg_in_a_segment(0xe0, &[0; 4], 0xe0, side as u16, 1),
            ),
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
    pub fn memory(name: &str) -> u64 {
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
            for (path, file) in files_in(&folder) {
                measure(&path, file);
            }
        }
    }

    /// The same with smaller pictures, so that a decoder that changes cannot
    /// make the sums wrong without anybody noticing.
    #[test]
    fn no_decoder_takes_more_than_the_sum() {
        let said = alone(
            "image_sieve::tests::measure_the_memory",
            &[("MODGUD_SMALL", "1")],
        );
        assert_eq!(said.matches(", accepted").count(), 7, "{said}");
    }
}
