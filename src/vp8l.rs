//! Adds up the memory that the lossless WebP decoder will ask for, from the
//! image data itself and before the decoder sees it.
//!
//! The `image-webp` crate has no limit for this. The size of the picture says
//! little: a file can hold one pixel and 65,536 groups of prefix codes, and the
//! decoder makes five tables for each. How many groups there are is written
//! nowhere. It is the highest number in a small image inside the stream, which
//! comes after other small images. So this module reads the stream as the
//! decoder does, up to the pixels of the picture itself, and stops as soon as
//! the sum is over the limit.
//!
//! The names and the numbers come from the [specification], the sums from
//! `lossless.rs` and `huffman.rs` of `image-webp` 0.2.4. When that crate
//! changes, compare them again; `image_sieve.rs` has a test that measures.
//!
//! Where a file breaks the format, this module refuses it. It must never read a
//! file in another way than the decoder and go on: then the sum would be wrong.
//!
//! [specification]: https://developers.google.com/speed/webp/docs/webp_lossless_bitstream_specification

/// How many symbols each of the five codes of a group has: green with the
/// lengths of copies, red, blue, alpha, and the distances of copies. The color
/// cache adds to the first.
const ALPHABETS: [usize; 5] = [256 + 24, 256, 256, 256, 40];

/// The order in which the lengths of the code for the lengths are written.
const LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// The longest code, in bits.
const MAX_LENGTH: u32 = 15;

/// Codes up to this length are in the decoder's table. Longer ones also need
/// nodes in a tree.
const TABLE_BITS: u32 = 10;

/// What one group takes in the decoder's list, besides its tables: five times
/// 56 bytes. The list doubles when it is full, and holds the old and the new
/// copy for a moment, so three times that.
const GROUP_BYTES: u64 = 3 * 5 * 56;

/// What the allocator adds to each table or tree, rounded up.
const ALLOCATION_BYTES: u64 = 32;

/// The first 120 distances of a copy stand for places near the pixel: so many
/// columns to the left, and so many rows up.
#[rustfmt::skip]
const NEAR: [(i64, i64); 120] = [
    (0, 1),  (1, 0),  (1, 1),  (-1, 1), (0, 2),  (2, 0),  (1, 2),  (-1, 2),
    (2, 1),  (-2, 1), (2, 2),  (-2, 2), (0, 3),  (3, 0),  (1, 3),  (-1, 3),
    (3, 1),  (-3, 1), (2, 3),  (-2, 3), (3, 2),  (-3, 2), (0, 4),  (4, 0),
    (1, 4),  (-1, 4), (4, 1),  (-4, 1), (3, 3),  (-3, 3), (2, 4),  (-2, 4),
    (4, 2),  (-4, 2), (0, 5),  (3, 4),  (-3, 4), (4, 3),  (-4, 3), (5, 0),
    (1, 5),  (-1, 5), (5, 1),  (-5, 1), (2, 5),  (-2, 5), (5, 2),  (-5, 2),
    (4, 4),  (-4, 4), (3, 5),  (-3, 5), (5, 3),  (-5, 3), (0, 6),  (6, 0),
    (1, 6),  (-1, 6), (6, 1),  (-6, 1), (2, 6),  (-2, 6), (6, 2),  (-6, 2),
    (4, 5),  (-4, 5), (5, 4),  (-5, 4), (3, 6),  (-3, 6), (6, 3),  (-6, 3),
    (0, 7),  (7, 0),  (1, 7),  (-1, 7), (5, 5),  (-5, 5), (7, 1),  (-7, 1),
    (4, 6),  (-4, 6), (6, 4),  (-6, 4), (2, 7),  (-2, 7), (7, 2),  (-7, 2),
    (3, 7),  (-3, 7), (7, 3),  (-7, 3), (5, 6),  (-5, 6), (6, 5),  (-6, 5),
    (8, 0),  (4, 7),  (-4, 7), (7, 4),  (-7, 4), (8, 1),  (8, 2),  (6, 6),
    (-6, 6), (8, 3),  (5, 7),  (-5, 7), (7, 5),  (-7, 5), (8, 4),  (6, 7),
    (-6, 7), (7, 6),  (-7, 6), (8, 5),  (7, 7),  (-7, 7), (8, 6),  (8, 7)
];

/// Why the sum could not be made.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// It is over the limit.
    TooMuch,
    /// The stream breaks the format, or ends too early.
    Broken,
}

type Result<T> = std::result::Result<T, Refusal>;

/// The size that the header of a lossless image gives, and what follows it.
pub fn header(image: &[u8]) -> Result<(u32, u32, &[u8])> {
    let (header, rest) = image.split_first_chunk::<5>().ok_or(Refusal::Broken)?;
    let [0x2f, a, b, c, d] = *header else {
        return Err(Refusal::Broken);
    };
    let bits = u32::from_le_bytes([a, b, c, d]);
    // Fourteen bits each, then one for alpha and three for the version.
    if bits >> 29 != 0 {
        return Err(Refusal::Broken);
    }
    Ok(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1, rest))
}

/// What the decoder needs besides the pixels, in bytes. `stream` is a lossless
/// image without its header, or the alpha channel of a lossy one.
pub fn working_memory(stream: &[u8], width: u32, height: u32, limit: u64) -> Result<u64> {
    let mut reader = Reader {
        rest: stream,
        buffer: 0,
        held: 0,
        spent: 0,
        limit,
    };
    let width = reader.transforms(width, height)?;
    reader.groups(width, height)?;
    Ok(reader.spent)
}

struct Reader<'a> {
    rest: &'a [u8],
    /// The next bits, the first one lowest.
    buffer: u64,
    /// How many bits of `buffer` are in use.
    held: u32,
    spent: u64,
    limit: u64,
}

/// A prefix code. The table has an entry for every value of the next `bits`
/// bits: the symbol, and how many of the bits belong to it.
struct Code {
    bits: u32,
    table: Vec<(u16, u8)>,
}

impl Code {
    /// A code with one symbol, which takes no bits.
    fn single(symbol: u16) -> Code {
        Code {
            bits: 0,
            table: vec![(symbol, 0)],
        }
    }

    fn new(lengths: &[u8]) -> Result<Code> {
        let used = |(_, length): &(usize, &u8)| **length != 0;
        let mut symbols = lengths.iter().enumerate().filter(used);
        let first = symbols.next().ok_or(Refusal::Broken)?.0;
        let first = u16::try_from(first).map_err(|_| Refusal::Broken)?;
        if symbols.next().is_none() {
            return Ok(Code::single(first));
        }
        let bits = longest(lengths)?;
        let mut table = vec![(0, 0); 1 << bits];
        // Codes are given out by length and then by symbol, and written with
        // the highest bit first.
        let mut code = 0u32;
        for length in 1..=bits {
            for (symbol, _) in lengths
                .iter()
                .enumerate()
                .filter(|(_, l)| u32::from(**l) == length)
            {
                let entry = (
                    u16::try_from(symbol).map_err(|_| Refusal::Broken)?,
                    u8::try_from(length).map_err(|_| Refusal::Broken)?,
                );
                let start = (code.reverse_bits() >> (32 - length)) as usize;
                for slot in table.iter_mut().skip(start).step_by(1 << length) {
                    *slot = entry;
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(Code { bits, table })
    }
}

/// The length of the longest code. An error if the codes do not fill the space
/// exactly; the decoder refuses those too.
fn longest(lengths: &[u8]) -> Result<u32> {
    let longest = u32::from(lengths.iter().copied().max().unwrap_or(0));
    if longest > MAX_LENGTH {
        return Err(Refusal::Broken);
    }
    let taken: u64 = lengths
        .iter()
        .filter(|length| **length != 0)
        .map(|length| 1 << (longest - u32::from(*length)))
        .sum();
    if taken == 1 << longest {
        Ok(longest)
    } else {
        Err(Refusal::Broken)
    }
}

/// What the decoder's tables for one code take. A complete code with `n`
/// symbols that do not fit in the table needs at most `2 * n` tree nodes of 16
/// bytes, and the decoder makes room for that many.
fn table_bytes(lengths: &[u8]) -> Result<u64> {
    match lengths.iter().filter(|length| **length != 0).count() {
        0 => Err(Refusal::Broken),
        1 => Ok(0),
        _ => {
            let table = 4 << longest(lengths)?.min(TABLE_BITS);
            let deep = |length: &&u8| u32::from(**length) > TABLE_BITS;
            let nodes = 2 * lengths.iter().filter(deep).count() as u64;
            Ok(table + 16 * nodes + 2 * ALLOCATION_BYTES)
        }
    }
}

/// How many blocks of `1 << bits` pixels cover `size` pixels.
fn blocks(size: u32, bits: u32) -> u32 {
    size.div_ceil(1 << bits)
}

impl Reader<'_> {
    fn spend(&mut self, bytes: u64) -> Result<()> {
        self.spent += bytes;
        if self.spent > self.limit {
            return Err(Refusal::TooMuch);
        }
        Ok(())
    }

    // ---- Bits ------------------------------------------------------------

    /// After this there are at least 56 bits, or all that are left.
    fn fill(&mut self) {
        while self.held <= 56 {
            let Some((byte, rest)) = self.rest.split_first() else {
                return;
            };
            self.buffer |= u64::from(*byte) << self.held;
            self.held += 8;
            self.rest = rest;
        }
    }

    fn drop_bits(&mut self, count: u32) -> Result<()> {
        self.held = self.held.checked_sub(count).ok_or(Refusal::Broken)?;
        self.buffer >>= count;
        Ok(())
    }

    /// The next `count` bits as a number, at most 32.
    fn bits(&mut self, count: u32) -> Result<u32> {
        self.fill();
        let value = self.buffer & ((1 << count) - 1);
        self.drop_bits(count)?;
        Ok(value as u32)
    }

    fn flag(&mut self) -> Result<bool> {
        Ok(self.bits(1)? == 1)
    }

    fn symbol(&mut self, code: &Code) -> Result<u16> {
        self.fill();
        let next = (self.buffer & ((1 << code.bits) - 1)) as usize;
        let (symbol, length) = *code.table.get(next).ok_or(Refusal::Broken)?;
        self.drop_bits(length.into())?;
        Ok(symbol)
    }

    // ---- Codes -----------------------------------------------------------

    /// Reads one code and gives the length for each of its symbols. For the
    /// short form with two symbols there is no length to read: both have one
    /// bit, and the first symbol is the bit 0.
    fn lengths(&mut self, alphabet: usize) -> Result<Lengths> {
        if self.flag()? {
            let two = self.flag()?;
            let wide = self.flag()?;
            let first = self.bits(if wide { 8 } else { 1 })? as u16;
            let second = if two {
                Some(self.bits(8)? as u16)
            } else {
                None
            };
            let highest = usize::from(first.max(second.unwrap_or(0)));
            if highest >= alphabet {
                return Err(Refusal::Broken);
            }
            return Ok(Lengths::Short(first, second));
        }

        let mut lengths = [0; LENGTH_ORDER.len()];
        let count = 4 + self.bits(4)? as usize;
        for symbol in LENGTH_ORDER.iter().take(count) {
            let length = self.bits(3)? as u8;
            *lengths.get_mut(*symbol).ok_or(Refusal::Broken)? = length;
        }
        let code = Code::new(&lengths)?;
        let mut to_read = if self.flag()? {
            let size = 2 + 2 * self.bits(3)?;
            let count = 2 + self.bits(size)? as usize;
            if count > alphabet {
                return Err(Refusal::Broken);
            }
            count
        } else {
            alphabet
        };

        let mut lengths = Vec::with_capacity(alphabet);
        let mut last = 8;
        while lengths.len() < alphabet && to_read > 0 {
            to_read -= 1;
            let (length, times) = match self.symbol(&code)? {
                16 => (last, 3 + self.bits(2)?),
                17 => (0, 3 + self.bits(3)?),
                18 => (0, 11 + self.bits(7)?),
                length => (length as u8, 1),
            };
            if length != 0 {
                last = length;
            }
            let end = lengths.len() + times as usize;
            if end > alphabet {
                return Err(Refusal::Broken);
            }
            lengths.resize(end, length);
        }
        Ok(Lengths::Long(lengths))
    }

    /// How many bits choose a place in the color cache, if there is one.
    fn color_cache(&mut self) -> Result<Option<u32>> {
        if !self.flag()? {
            return Ok(None);
        }
        let bits = self.bits(4)?;
        if !(1..=11).contains(&bits) {
            return Err(Refusal::Broken);
        }
        self.spend(4 << bits)?;
        Ok(Some(bits))
    }

    /// The alphabet of the code at `position` in a group.
    fn alphabets(cache: Option<u32>) -> [usize; 5] {
        let mut alphabets = ALPHABETS;
        if let (Some(bits), [green, ..]) = (cache, &mut alphabets) {
            *green += 1 << bits;
        }
        alphabets
    }

    // ---- Images ----------------------------------------------------------

    /// The transforms, each with a small image. Gives the width that the main
    /// image has: with a palette, several pixels share one.
    fn transforms(&mut self, mut width: u32, height: u32) -> Result<u32> {
        let mut seen = [false; 4];
        while self.flag()? {
            let kind = self.bits(2)?;
            let seen = seen.get_mut(kind as usize).ok_or(Refusal::Broken)?;
            if std::mem::replace(seen, true) {
                return Err(Refusal::Broken);
            }
            match kind {
                // Predictions, and colors that depend on one another.
                0 | 1 => {
                    let bits = 2 + self.bits(3)?;
                    self.small_image(blocks(width, bits), blocks(height, bits))?;
                }
                // Green is subtracted from the others; it has no data.
                2 => {}
                _ => {
                    let colors = 1 + self.bits(8)?;
                    self.small_image(colors, 1)?;
                    let bits = match colors {
                        ..=2 => 3,
                        3..=4 => 2,
                        5..=16 => 1,
                        _ => 0,
                    };
                    width = blocks(width, bits);
                }
            }
        }
        Ok(width)
    }

    /// The prefix codes of the main image. Its pixels come after them.
    fn groups(&mut self, width: u32, height: u32) -> Result<()> {
        let cache = self.color_cache()?;
        let mut groups = 1;
        if self.flag()? {
            let bits = 2 + self.bits(3)?;
            let (width, height) = (blocks(width, bits), blocks(height, bits));
            let numbers = self.small_image(width, height)?;
            // The decoder keeps the numbers in a list of their own.
            self.spend(2 * numbers.len() as u64)?;
            let number = |[red, green, ..]: &[u8; 4]| u32::from(*red) << 8 | u32::from(*green);
            groups = 1 + numbers.iter().map(number).max().unwrap_or(0);
        }
        for _ in 0..groups {
            self.spend(GROUP_BYTES)?;
            for alphabet in Self::alphabets(cache) {
                let lengths = self.lengths(alphabet)?;
                self.spend(lengths.table_bytes()?)?;
            }
        }
        Ok(())
    }

    /// Reads one of the small images. They have only one group of codes.
    fn small_image(&mut self, width: u32, height: u32) -> Result<Vec<[u8; 4]>> {
        let size = width as usize * height as usize;
        self.spend(4 * size as u64)?;
        let mut cache = self
            .color_cache()?
            .map(|bits| (bits, vec![[0; 4]; 1 << bits]));
        let bits = cache.as_ref().map(|(bits, _)| *bits);
        let [green, red, blue, alpha, distance] = Self::alphabets(bits);
        let mut code = |alphabet| {
            let lengths = self.lengths(alphabet)?;
            self.spend(lengths.table_bytes()?)?;
            lengths.code()
        };
        let green = code(green)?;
        let red = code(red)?;
        let blue = code(blue)?;
        let alpha = code(alpha)?;
        let distance = code(distance)?;

        let mut pixels: Vec<[u8; 4]> = Vec::with_capacity(size);
        while pixels.len() < size {
            let before = pixels.len();
            match self.symbol(&green)? {
                value @ ..=255 => {
                    let red = self.symbol(&red)? as u8;
                    let blue = self.symbol(&blue)? as u8;
                    let alpha = self.symbol(&alpha)? as u8;
                    pixels.push([red, value as u8, blue, alpha]);
                }
                value @ 256..=279 => {
                    let length = self.copy_value(u32::from(value) - 256)?;
                    let symbol = self.symbol(&distance)?;
                    let away = self.copy_value(symbol.into())?;
                    let away = near(away, width);
                    let from = before.checked_sub(away).ok_or(Refusal::Broken)?;
                    if length > size - before {
                        return Err(Refusal::Broken);
                    }
                    for position in from..from + length {
                        pixels.push(*pixels.get(position).ok_or(Refusal::Broken)?);
                    }
                }
                value => {
                    let (_, colors) = cache.as_ref().ok_or(Refusal::Broken)?;
                    let place = usize::from(value) - 280;
                    pixels.push(*colors.get(place).ok_or(Refusal::Broken)?);
                }
            }
            if let Some((bits, colors)) = &mut cache {
                for pixel in pixels.iter().skip(before) {
                    let [red, green, blue, alpha] = *pixel;
                    let color = u32::from_be_bytes([alpha, red, green, blue]);
                    let place = color.wrapping_mul(0x1e35_a7bd) >> (32 - *bits);
                    if let Some(slot) = colors.get_mut(place as usize) {
                        *slot = *pixel;
                    }
                }
            }
        }
        Ok(pixels)
    }

    /// The length or the distance of a copy. Large ones have bits of their own.
    fn copy_value(&mut self, symbol: u32) -> Result<usize> {
        if symbol < 4 {
            return Ok(symbol as usize + 1);
        }
        let extra = (symbol - 2) >> 1;
        let start = (2 + (symbol & 1)) << extra;
        Ok((start + self.bits(extra)?) as usize + 1)
    }
}

/// How far back a copy starts, in pixels.
fn near(distance: usize, width: u32) -> usize {
    match NEAR.get(distance - 1) {
        None => distance - NEAR.len(),
        Some((left, up)) => usize::try_from(left + up * i64::from(width))
            .unwrap_or(0)
            .max(1),
    }
}

/// A code as it is written in the file.
enum Lengths {
    Short(u16, Option<u16>),
    Long(Vec<u8>),
}

impl Lengths {
    fn table_bytes(&self) -> Result<u64> {
        match self {
            Lengths::Short(_, None) => Ok(0),
            // Three nodes, and a table with two entries.
            Lengths::Short(_, Some(_)) => Ok(3 * 16 + 2 * 4 + 2 * ALLOCATION_BYTES),
            Lengths::Long(lengths) => table_bytes(lengths),
        }
    }

    fn code(&self) -> Result<Code> {
        match self {
            Lengths::Short(symbol, None) => Ok(Code::single(*symbol)),
            Lengths::Short(first, Some(second)) => Ok(Code {
                bits: 1,
                table: vec![(*first, 1), (*second, 1)],
            }),
            Lengths::Long(lengths) => Code::new(lengths),
        }
    }
}
