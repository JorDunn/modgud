//! Builds image files that no ordinary program writes, for the tests of
//! `image_sieve.rs` and `user_wallpaper.rs`. They are small programs and not
//! files in the repository, so that a reader can see what is wrong with each.

// Test code, not a runtime path; see `main.rs`'s test module.
#![allow(clippy::unwrap_used, clippy::expect_used)]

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
    let blocks = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8);
    let data = vec![0; (blocks * usize::from(components)).div_ceil(8)];

    let mut file = vec![0xff, 0xd8];
    file.extend(segment(0xdb, &[[0].as_slice(), &[1; 64]].concat()));
    if components == 4 {
        file.extend(segment(0xee, b"Adobe\0\x64\0\0\0\0\0"));
    }
    file.extend(segment(0xc2, &frame));
    file.extend(segment(0xc4, &table));
    for _ in 0..scans {
        file.extend(segment(0xda, &scan));
        file.extend(&data);
    }
    file.extend([0xff, 0xd9]);
    file
}
