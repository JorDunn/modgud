//! Builds image files that no ordinary program writes, for the tests of
//! `image_sieve.rs` and `user_wallpaper.rs`. They are small programs and not
//! files in the repository, so that a reader can see what is wrong with each.

// Test code, not a runtime path; see `main.rs`'s test module.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use image::ImageFormat;

/// Writes a bit stream with the lowest bit of each byte first, as lossless
/// WebP does.
#[derive(Default)]
pub struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    pub fn put(&mut self, value: u32, count: u32) -> &mut Bits {
        for bit in 0..count {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.last_mut().expect("a byte was just added");
            *last |= u8::from(value >> bit & 1 == 1) << (self.used % 8);
            self.used += 1;
        }
        self
    }

    /// A prefix code with one symbol. Reading it takes no bits.
    fn only(&mut self, symbol: u32) -> &mut Bits {
        self.put(1, 1).put(0, 1).put(1, 1).put(symbol, 8)
    }

    /// A prefix code with a symbol for each length in `lengths`, all below 16.
    /// Every length is written out with four bits.
    fn code(&mut self, lengths: &[u32]) -> &mut Bits {
        // Not simple; all 19 lengths of the code for the lengths follow, in
        // the order that the format gives: 17, 18, then 0 and so on. The
        // sixteen lengths from 0 to 15 get four bits, the repeats none.
        self.put(0, 1).put(15, 4);
        for symbol in [
            17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ] {
            self.put(if symbol < 16 { 4 } else { 0 }, 3);
        }
        // How many symbols follow. The number has eight bits, less two.
        let count = u32::try_from(lengths.len()).expect("a short list");
        self.put(1, 1).put(3, 3).put(count - 2, 8);
        for length in lengths {
            // A code is written with its highest bit first.
            self.put(length.reverse_bits() >> 28, 4);
        }
        self
    }
}

pub fn chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).expect("a small chunk");
    let mut bytes = [name.as_slice(), &length.to_le_bytes(), content].concat();
    bytes.resize(bytes.len().next_multiple_of(2), 0);
    bytes
}

pub fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
    chunk(b"RIFF", &[b"WEBP".to_vec(), chunks.concat()].concat())
}

/// The start of a lossless image: signature, size, no alpha, version 0.
pub fn lossless(width: u32, height: u32) -> Bits {
    let mut bits = Bits::default();
    bits.put(0x2f, 8).put(width - 1, 14).put(height - 1, 14);
    bits.put(0, 4);
    bits
}

/// The rest of a lossless image: one color everywhere, and `groups` groups of
/// five prefix codes. The pixels use only the last one, which needs no bits for
/// them. In the others each code has sixteen symbols, and the longest takes 15
/// bits, so that the decoder's table for it has its full size and it needs a
/// tree as well.
pub fn finish_with_groups(bits: &mut Bits, groups: u32) -> Vec<u8> {
    // No transform, no color cache, and an image that says which group each
    // block of 512 x 512 pixels uses. It has no cache either, and one color.
    // Its red and green say the group, and the highest one says how many follow.
    bits.put(0, 1).put(0, 1).put(1, 1).put(7, 3).put(0, 1);
    let last = groups - 1;
    bits.only(last & 0xff).only(last >> 8);
    bits.only(0).only(0).only(0);
    for _ in 0..last * 5 {
        bits.code(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15]);
    }
    for _ in 0..5 {
        bits.only(0);
    }
    std::mem::take(&mut bits.bytes)
}

/// A lossless WebP file of 1 x 1 pixel with so many groups of prefix codes.
pub fn webp_with_groups(groups: u32) -> Vec<u8> {
    let image = finish_with_groups(&mut lossless(1, 1), groups);
    webp(&[chunk(b"VP8L", &image)])
}

/// A lossy WebP image in which every bit is zero, after a proper header.
pub fn lossy(width: u32, height: u32) -> Vec<u8> {
    let blocks = (width.div_ceil(16) * height.div_ceil(16)) as usize;
    let modes = (blocks + 1000).min(500_000);
    // Three bytes of flags: the size of the first part above, and in the lowest
    // five bits that the picture stands alone and is meant to be shown.
    let flags = u32::try_from(modes).expect("a small part") << 5 | 0x10;
    let mut bytes = flags.to_le_bytes()[..3].to_vec();
    bytes.extend([0x9d, 0x01, 0x2a]);
    for side in [width, height] {
        bytes.extend(&side.to_le_bytes()[..2]);
    }
    bytes.resize(bytes.len() + modes + blocks * 8 + 1000, 0);
    bytes
}

/// One PNG chunk, with its checksum.
pub fn png_chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).expect("a small chunk");
    let named = [name.as_slice(), content].concat();
    let checksum = crc32(&named).to_be_bytes();
    [length.to_be_bytes().as_slice(), &named, &checksum].concat()
}

/// The checksum of a PNG chunk.
pub fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc: u32, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
        })
    })
}

pub fn segment(marker: u8, content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len() + 2).expect("a short segment");
    [&[0xff, marker], length.to_be_bytes().as_slice(), content].concat()
}

/// A progressive JPEG in one gray, with this many color components. `scans`
/// says how often its data is sent.
pub fn progressive_jpeg(width: u16, height: u16, components: u8, scans: usize) -> Vec<u8> {
    let blocks = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8);
    let data = vec![0; (blocks * usize::from(components)).div_ceil(8)];
    jpeg_with_data(width, height, components, scans, &data)
}

/// A progressive JPEG of which each scan has this data. The decoder reads zeros
/// after the last byte, so even none is enough for a picture of any size.
fn jpeg_with_data(width: u16, height: u16, components: u8, scans: usize, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![8];
    frame.extend(height.to_be_bytes());
    frame.extend(width.to_be_bytes());
    frame.push(components);
    let mut scan = vec![components];
    for id in 1..=components {
        frame.extend([id, 0x11, 0]);
        scan.extend([id, 0]);
    }
    scan.extend([0, 0, 0]);
    // One code: a single zero bit, which says that a block is like the last.
    let mut table = [0; 18];
    table[1] = 1;

    let mut file = vec![0xff, 0xd8];
    file.extend(segment(0xdb, &[[0].as_slice(), &[1; 64]].concat()));
    if components == 4 {
        file.extend(segment(0xee, b"Adobe\0\x64\0\0\0\0\0"));
    }
    file.extend(segment(0xc2, &frame));
    file.extend(segment(0xc4, &table));
    for _ in 0..scans {
        file.extend(segment(0xda, &scan));
        file.extend(data);
    }
    file.extend([0xff, 0xd9]);
    file
}

/// A JPEG of 1 x 1 pixel with two more segments in front. The first has the
/// number `marker` and this content. The second has the number `cover`, and in
/// it is a whole other JPEG with this side, four components and `scans` scans.
///
/// A decoder that reads the first segment to a wrong end can miss the start of
/// the second, and then it finds the picture inside.
pub fn jpeg_in_a_segment(
    marker: u8,
    content: &[u8],
    cover: u8,
    side: u16,
    scans: usize,
) -> Vec<u8> {
    let hidden = jpeg_with_data(side, side, 4, scans, &[]);
    let mut file = progressive_jpeg(1, 1, 3, 1);
    let front = [segment(marker, content), segment(cover, &hidden[2..])].concat();
    file.splice(2..2, front);
    file
}

/// Numbers that look random and are the same in every run.
pub struct Random(pub u32);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as usize % limit
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.below(256) as u8).collect()
    }
}

/// Cuts a good file into its signature and its segments or chunks. The data of a
/// JPEG scan stays with the segment in front of it.
pub fn parts(format: ImageFormat, file: &[u8]) -> Vec<Vec<u8>> {
    let mut ends = Vec::new();
    let mut place = match format {
        ImageFormat::Jpeg => 2,
        ImageFormat::Png => 8,
        _ => 12,
    };
    while place < file.len() {
        ends.push(place);
        let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        place += match format {
            ImageFormat::Jpeg if file[place + 1] == 0xd9 => 2,
            ImageFormat::Jpeg => {
                let mut length = 2 + usize::from(file[place + 2]) * 256;
                length += usize::from(file[place + 3]);
                if file[place + 1] == 0xda {
                    let data = file[place + length..].windows(2);
                    let marker = |two: &[u8]| two[0] == 0xff && !matches!(two[1], 0 | 0xd0..=0xd7);
                    length += data.into_iter().position(marker).unwrap();
                }
                length
            }
            ImageFormat::Png => 12 + number(place).swap_bytes() as usize,
            _ => 8 + number(place + 4).next_multiple_of(2) as usize,
        };
    }
    ends.push(file.len());
    let mut parts = vec![file[..ends[0]].to_vec()];
    parts.extend(ends.windows(2).map(|two| file[two[0]..two[1]].to_vec()));
    parts
}

/// Damages a file where two readers could come to disagree: at the lengths, the
/// names and the borders of its parts. `other` is a second file of the same
/// format, and may end up inside.
pub fn damaged(format: ImageFormat, file: &[u8], other: &[u8], random: &mut Random) -> Vec<u8> {
    let mut parts = parts(format, file);
    let others = self::parts(format, other);
    for _ in 0..=random.below(3) {
        // Never the signature: without it nothing is read at all.
        let place = 1 + random.below(parts.len() - 1);
        match random.below(9) {
            0 => change_length(format, &mut parts[place], random),
            1 => rename(format, &mut parts[place], random),
            2 => {
                let part = parts[place].clone();
                parts.insert(1 + random.below(parts.len()), part);
            }
            3 if parts.len() > 2 => drop(parts.remove(place)),
            4 => {
                let to = 1 + random.below(parts.len() - 1);
                parts.swap(place, to);
            }
            // One part of the other file, or a short one with all of it behind,
            // inside a part that nobody should look into.
            5 => parts.insert(place, others[1 + random.below(others.len() - 1)].clone()),
            6 => {
                let count = random.below(20);
                let mut short = part(format, &random.bytes(count));
                rename(format, &mut short, random);
                if random.below(4) == 0 {
                    change_length(format, &mut short, random);
                }
                let mut cover = part(format, &others[1..].concat());
                rename(format, &mut cover, random);
                parts.splice(place..place, [short, cover]);
            }
            7 => {
                let count = 1 + random.below(4);
                let stray = (0..count).map(|_| random.pick(&[0, 0xff, 0xd0, 0xd9, 0xda, 0xe0]));
                parts.insert(place, stray.collect());
            }
            _ => {
                let part = &mut parts[place];
                for _ in 0..=random.below(3) {
                    let at = random.below(part.len());
                    part[at] = random.below(256) as u8;
                }
            }
        }
    }
    if format == ImageFormat::Png && random.below(8) != 0 {
        parts
            .iter_mut()
            .skip(1)
            .for_each(|part| repair_checksum(part));
    }
    let mut file = parts.concat();
    if format == ImageFormat::WebP && random.below(8) != 0 {
        let length = u32::try_from(file.len() - 8).unwrap();
        file[4..8].copy_from_slice(&length.to_le_bytes());
    }
    file
}

/// A part with this content and a name that readers skip.
fn part(format: ImageFormat, content: &[u8]) -> Vec<u8> {
    match format {
        ImageFormat::Jpeg => segment(0xfe, content),
        ImageFormat::Png => png_chunk(b"teSt", content),
        _ => chunk(b"TEST", content),
    }
}

/// Sets the length to a low number, or moves it by a few.
fn change_length(format: ImageFormat, part: &mut [u8], random: &mut Random) {
    // Where the lowest byte is, and the one above it.
    let (low, high) = match format {
        ImageFormat::Jpeg => (3, 2),
        ImageFormat::Png => (3, 2),
        _ => (4, 5),
    };
    if part.len() <= low.max(high) {
        return;
    }
    let length = u16::from_be_bytes([part[high], part[low]]);
    let length = match random.below(3) {
        0 => random.below(24) as u16,
        1 => length.wrapping_add(random.below(9) as u16).wrapping_sub(4),
        _ => random.below(65_536) as u16,
    };
    [part[high], part[low]] = length.to_be_bytes();
}

fn rename(format: ImageFormat, part: &mut [u8], random: &mut Random) {
    let (place, names): (usize, &[&[u8]]) = match format {
        ImageFormat::Jpeg => {
            // Twice for those that the decoder has a reader for.
            let known = [
                0xc0, 0xc1, 0xc2, 0xc4, 0xda, 0xdb, 0xdd, 0xe0, 0xe1, 0xe2, 0xed, 0xee,
            ];
            if let Some(marker) = part.get_mut(1) {
                *marker = match random.below(3) {
                    0 => 0xc0 + random.below(64) as u8,
                    _ => random.pick(&known),
                };
            }
            return;
        }
        ImageFormat::Png => (
            4,
            &[
                b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND", b"acTL", b"fcTL", b"fdAT", b"iCCP",
            ],
        ),
        _ => (
            0,
            &[
                b"VP8X", b"VP8 ", b"VP8L", b"ALPH", b"ANIM", b"ANMF", b"ICCP", b"RIFF",
            ],
        ),
    };
    if let Some(name) = part.get_mut(place..place + 4) {
        name.copy_from_slice(random.pick(names));
    }
}

/// Without this the decoder refuses nearly every damaged PNG at once.
fn repair_checksum(part: &mut [u8]) {
    if let Some(end) = part.len().checked_sub(4).filter(|end| *end >= 8) {
        let checksum = crc32(&part[4..end]).to_be_bytes();
        part[end..].copy_from_slice(&checksum);
    }
}
