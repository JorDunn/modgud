//! Reads the wallpaper that a user shares with the login screen.
//!
//! The file is `<user-wallpaper-dir>/<uid>/`[`FILE_NAME`]. The package creates
//! the folders and the user writes the file, so **everything in it is hostile
//! input, read before anybody has logged in**. `docs/ARCHITECTURE.md`, "Login
//! wallpapers", has the contract for the program that writes it.
//!
//! # Opening the file
//!
//! The user owns the folder and can swap what is in it at any moment, so a
//! check by path says nothing about what a later open finds. [`open`] looks the
//! file up once and does everything else through that one lookup:
//!
//! 1. `openat2` finds the file. The kernel itself refuses a symlink anywhere
//!    below the wallpaper folder, and a file system that a user mounted over
//!    their own folder (FUSE can make a read wait forever).
//! 2. `O_PATH` gives a handle that only names the file. Nothing is opened yet,
//!    so a pipe cannot make us wait and a device does nothing.
//! 3. The type, the owner and the size are read from that handle.
//! 4. Only then is the same file opened for reading, through the handle.
//!
//! The file can still grow or change while it is read, so the read itself has
//! a limit too, and the decoder works on the copy in memory.
//!
//! # Decoding
//!
//! The first bytes choose the format, never a name. Only three decoders can be
//! reached. Sizes are checked from the header before any pixel is decoded, and
//! the result is scaled to what a screen can show.
//!
//! # Nothing is kept on disk
//!
//! `wallpaper.rs` caches the decoded pixels of the machine's own image. This
//! module does not: a user can set any time stamp on their own file, so a cache
//! could show an old image, and one file for every user would need a limit of
//! its own. Every load reads the file again.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use iced::futures::{SinkExt, Stream};
use iced::widget::image::Handle;
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};

use crate::wallpaper::{on_a_thread, MAX_DIMENSION};

/// The file's fixed name in the user's folder. It has no extension, because
/// the content alone says which format it is.
pub const FILE_NAME: &str = "wallpaper";

/// The largest file that is read.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// The largest width and the largest height of an image, in pixels.
const MAX_SIDE: u32 = 7680;

/// The most memory that the `image` crate may use for the pixels it decodes.
/// The largest image at 8 bits for each of four channels takes 225 MiB. The
/// JPEG and WebP decoders have some working memory on top that this does not
/// count, but [`MAX_SIDE`] limits that.
const MAX_DECODER_BYTES: u64 = 256 * 1024 * 1024;

/// How long one load may take. A thread cannot be stopped, so nothing ends
/// then: the load is only reported as overdue.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// The name of the thread that loads.
const THREAD: &str = "user-wallpaper";

/// The longest reason that goes to the log. Some of it comes from a decoder,
/// which may quote the file.
const MAX_REASON_CHARS: usize = 200;

/// What a load gives: the picture, or why the file is not used, on one line.
pub type Loaded = Result<Handle, String>;

/// Loads the wallpaper of the user `uid` from its folder below `dir`.
pub fn load(dir: &Path, uid: u32) -> Loaded {
    let file = open(dir, uid)?;
    let bytes = read(file)?;
    decode(&bytes)
}

/// What a load on its own thread reports.
pub enum Progress {
    /// The load has run for [`TIME_LIMIT`], and still runs. Comes at most once.
    Overdue,
    /// The thread has ended. Always the last one, and the only sign that the
    /// memory of the load is free again.
    Ended(Loaded),
}

/// [`load`] on a thread of its own.
pub fn load_steps(dir: PathBuf, uid: u32) -> impl Stream<Item = Progress> {
    steps(TIME_LIMIT, move || load(&dir, uid))
}

/// Runs `work` on a thread of its own, and reports when it is overdue and when
/// it has ended.
fn steps(
    limit: Duration,
    work: impl FnOnce() -> Loaded + Send + 'static,
) -> impl Stream<Item = Progress> {
    iced::stream::channel(1, async move |mut reports| {
        // Pinned, so that the time limit can borrow it and give it back.
        let mut work = std::pin::pin!(on_a_thread(THREAD, work));
        let answer = match tokio::time::timeout(limit, &mut work).await {
            Ok(answer) => answer,
            Err(_) => {
                // An error means that the greeter is closing.
                let _ = reports.send(Progress::Overdue).await;
                work.await
            }
        };
        // No answer: a decoder panicked.
        let loaded = answer.unwrap_or_else(|| Err("reading it failed".to_string()));
        let _ = reports.send(Progress::Ended(loaded)).await;
    })
}

/// Keeps a panic in [`load`] out of the log. A user's file may be able to make a
/// decoder panic, and the log has its own line about the file then. Every other
/// panic is reported as before.
pub fn silence_decoder_panics() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if std::thread::current().name() != Some(THREAD) {
            report(panic);
        }
    }));
}

/// Opens the user's file, if it is one that may be read. See the module doc
/// comment for the order of the steps.
fn open(dir: &Path, uid: u32) -> Result<std::fs::File, String> {
    let folder = rustix::fs::open(
        dir,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(reason)?;
    let found = rustix::fs::openat2(
        &folder,
        format!("{uid}/{FILE_NAME}"),
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(reason)?;

    let stat = rustix::fs::fstat(&found).map_err(reason)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err("it is not a regular file".to_string());
    }
    if stat.st_uid != uid {
        return Err(format!("it belongs to user {}", stat.st_uid));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > MAX_FILE_BYTES) {
        return Err(too_large());
    }

    // The entry in `/proc` leads to the very file that `found` names, whatever
    // is at its path by now. `NONBLOCK` is for a file lease: its owner can use
    // one to make an ordinary open wait.
    let opened = rustix::fs::open(
        format!("/proc/self/fd/{}", found.as_raw_fd()),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(reason)?;
    Ok(opened.into())
}

/// Reads all of `file`, but never more than one byte over the limit.
fn read(file: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(reason)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Loaded {
    let format = match image::guess_format(bytes) {
        Ok(format @ (ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)) => format,
        _ => return Err("it is not a JPEG, PNG or WebP image".to_string()),
    };
    match format {
        ImageFormat::WebP => check_webp_frames(bytes)?,
        ImageFormat::Jpeg => check_jpeg_end(bytes)?,
        // The PNG decoder refuses a file that is cut off.
        _ => {}
    }

    // `Limits` is `#[non_exhaustive]`, so it cannot be written as a literal.
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODER_BYTES);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits);
    // Reads the header, checks the limits, and only then decodes.
    let image = reader.decode().map_err(reason)?;

    let pixels = shrink(image).into_rgba8();
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        return Err("it is empty".to_string());
    }
    Ok(Handle::from_rgba(width, height, pixels.into_raw()))
}

/// Refuses a JPEG file that is cut off. The decoder accepts one and paints the
/// missing part gray.
///
/// A whole file ends with the end marker. Looking for the marker elsewhere
/// proves nothing, because a preview inside the file has one of its own. Some
/// programs pad the file with zeros.
fn check_jpeg_end(bytes: &[u8]) -> Result<(), String> {
    let end = bytes.iter().rposition(|byte| *byte != 0);
    let whole = end.and_then(|end| bytes.get(..=end));
    if !whole.is_some_and(|whole| whole.ends_with(&[0xff, 0xd9])) {
        return Err("it has no end marker, so it may be cut off".to_string());
    }
    Ok(())
}

/// Refuses a WebP file whose frame is larger than allowed, or that is animated.
///
/// An extended WebP file gives its size twice: once for the whole image, which
/// is what `image` checks, and once in a lossy frame. The decoder makes room
/// for the frame, up to 16383 pixels on each side, before it compares the two.
/// The frames of an animation are a second way to the same place.
fn check_webp_frames(bytes: &[u8]) -> Result<(), String> {
    // After the 12 bytes of the file header come the chunks: four letters, the
    // length, and that many bytes, padded to an even number.
    let mut rest = bytes.get(12..).unwrap_or_default();
    while let Some((header, after)) = rest.split_first_chunk::<8>() {
        let [a, b, c, d, length @ ..] = *header;
        let name = [a, b, c, d];
        if name == *b"ANIM" || name == *b"ANMF" {
            return Err("it is an animation".to_string());
        }
        if name == *b"VP8 " {
            // Three bytes of flags, three of signature, the width, the height.
            // The top two bits of each size are for something else.
            if let Some(&[_, _, _, _, _, _, w0, w1, h0, h1]) = after.first_chunk::<10>() {
                let side = |low, high| u32::from(u16::from_le_bytes([low, high]) & 0x3fff);
                if side(w0, w1) > MAX_SIDE || side(h0, h1) > MAX_SIDE {
                    return Err(format!("a side is over {MAX_SIDE} pixels"));
                }
            }
        }
        let length = u32::from_le_bytes(length) as usize;
        rest = after.get(length + length % 2..).unwrap_or_default();
    }
    Ok(())
}

/// Scales `image` down to what the largest screens show.
///
/// `wallpaper.rs` has a finer filter for the machine's own image. That one
/// works on a copy with 16 bytes for each pixel, which for the largest image
/// allowed here is 450 MiB more: enough for one user's file to get the greeter
/// killed on a small machine. This filter makes no such copy.
fn shrink(image: DynamicImage) -> DynamicImage {
    if image.width() <= MAX_DIMENSION && image.height() <= MAX_DIMENSION {
        return image;
    }
    image.thumbnail(MAX_DIMENSION, MAX_DIMENSION)
}

fn too_large() -> String {
    format!("it is over {} MiB", MAX_FILE_BYTES / 1024 / 1024)
}

/// An error as part of one line in the log, whatever is in it.
fn reason(err: impl std::fmt::Display) -> String {
    err.to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_REASON_CHARS)
        .collect()
}

#[cfg(test)]
pub mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use iced::futures::StreamExt;
    use image::{Rgb, RgbImage};
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    /// A made-up wallpaper folder. The files in it belong to whoever runs the
    /// tests, so that is the user they are loaded for.
    pub struct Shared {
        pub dir: PathBuf,
        pub uid: u32,
    }

    impl Shared {
        pub fn new() -> Shared {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("modgud-test-shared-{}-{count}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::remove_dir_all(&dir).ok();
            let uid = rustix::process::getuid().as_raw();
            std::fs::create_dir_all(dir.join(uid.to_string())).unwrap();
            Shared { dir, uid }
        }

        fn file(&self) -> PathBuf {
            self.dir.join(self.uid.to_string()).join(FILE_NAME)
        }

        pub fn write(&self, bytes: impl AsRef<[u8]>) {
            std::fs::write(self.file(), bytes).unwrap();
        }

        fn load(&self) -> Loaded {
            load(&self.dir, self.uid)
        }

        /// The load is refused, for a reason that has `part` in it.
        fn assert_refused(&self, part: &str) {
            let reason = self.load().expect_err("the file should be refused");
            assert!(reason.contains(part), "{part:?} is not in {reason:?}");
            assert_eq!(reason.lines().count(), 1, "{reason:?}");
        }
    }

    impl Drop for Shared {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    pub fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Vec::new();
        RgbImage::from_pixel(width, height, Rgb([200, 40, 40]))
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    fn size(loaded: Loaded) -> (u32, u32) {
        match loaded.unwrap() {
            Handle::Rgba { width, height, .. } => (width, height),
            _ => panic!("the pixels should be decoded already"),
        }
    }

    /// One WebP chunk.
    fn chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let length = u32::try_from(content.len()).unwrap().to_le_bytes();
        let mut bytes = [name.as_slice(), &length, content].concat();
        bytes.resize(bytes.len().next_multiple_of(2), 0);
        bytes
    }

    fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
        let content = [b"WEBP".to_vec(), chunks.concat()].concat();
        chunk(b"RIFF", &content)
    }

    // ---- Good files ------------------------------------------------------

    #[test]
    fn each_format_loads_whatever_the_name_says() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let shared = Shared::new();
            shared.write(encoded(6, 4, format));
            assert_eq!(size(shared.load()), (6, 4), "{format:?}");
        }
    }

    #[test]
    fn the_longest_side_allowed_loads_and_is_scaled_to_the_screen() {
        let shared = Shared::new();
        shared.write(encoded(MAX_SIDE, 16, ImageFormat::Png));
        assert_eq!(size(shared.load()), (MAX_DIMENSION, 8));
    }

    /// Also when size and time stamp are those of the old one.
    #[test]
    fn a_changed_file_gives_the_new_picture() {
        let shared = Shared::new();
        let solid = |shade| {
            let mut bytes = Vec::new();
            RgbImage::from_pixel(2, 2, Rgb([shade; 3]))
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            bytes
        };
        let (old, new) = (solid(10), solid(20));
        assert_eq!(old.len(), new.len(), "the test needs files of one size");
        let pixels = |loaded: Loaded| match loaded.unwrap() {
            Handle::Rgba { pixels, .. } => pixels[0],
            _ => panic!("the pixels should be decoded already"),
        };

        shared.write(old);
        let written = std::fs::metadata(shared.file()).unwrap();
        assert_eq!(pixels(shared.load()), 10);
        shared.write(new);
        std::fs::File::options()
            .write(true)
            .open(shared.file())
            .unwrap()
            .set_modified(written.modified().unwrap())
            .unwrap();
        assert_eq!(pixels(shared.load()), 20);
    }

    // ---- What is at the path ---------------------------------------------

    #[test]
    fn a_missing_file_or_folder_is_refused() {
        let shared = Shared::new();
        shared.assert_refused("No such file");
        std::fs::remove_dir_all(&shared.dir).unwrap();
        shared.assert_refused("No such file");
    }

    #[test]
    fn a_symlink_to_a_good_file_is_refused() {
        let shared = Shared::new();
        let target = shared.dir.join("target");
        std::fs::write(&target, encoded(2, 2, ImageFormat::Png)).unwrap();
        std::os::unix::fs::symlink(&target, shared.file()).unwrap();
        assert!(shared.load().is_err());
    }

    #[test]
    fn a_symlink_in_place_of_the_folder_is_refused() {
        let shared = Shared::new();
        shared.write(encoded(2, 2, ImageFormat::Png));
        let folder = shared.dir.join(shared.uid.to_string());
        std::fs::rename(&folder, shared.dir.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink("elsewhere", &folder).unwrap();
        assert!(shared.load().is_err());
    }

    /// Nobody writes to the pipe, so an ordinary open would never return.
    #[test]
    fn a_pipe_is_refused_without_waiting() {
        let shared = Shared::new();
        rustix::fs::mkfifoat(rustix::fs::CWD, shared.file(), Mode::RUSR).unwrap();
        let start = Instant::now();
        shared.assert_refused("not a regular file");
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_folder_and_a_socket_are_refused() {
        let shared = Shared::new();
        std::fs::create_dir(shared.file()).unwrap();
        shared.assert_refused("not a regular file");
        std::fs::remove_dir(shared.file()).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(shared.file()).unwrap();
        shared.assert_refused("not a regular file");
    }

    #[test]
    fn a_file_of_somebody_else_is_refused() {
        let shared = Shared::new();
        shared.write(encoded(2, 2, ImageFormat::Png));
        let other = shared.uid + 1;
        let mine = shared.dir.join(shared.uid.to_string());
        std::fs::rename(mine, shared.dir.join(other.to_string())).unwrap();
        let reason = load(&shared.dir, other).unwrap_err();
        assert!(reason.contains("belongs to user"), "{reason}");
    }

    // ---- Size ------------------------------------------------------------

    /// The file has no content to speak of, so only its size can refuse it.
    #[test]
    fn a_file_over_the_limit_is_refused_before_it_is_read() {
        let shared = Shared::new();
        shared.write(encoded(2, 2, ImageFormat::Png));
        let file = std::fs::File::options().write(true).open(shared.file());
        let file = file.unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        shared.assert_refused("over 16 MiB");
        // At the limit it is read, and the decoder ignores the empty rest.
        file.set_len(MAX_FILE_BYTES).unwrap();
        assert_eq!(size(shared.load()), (2, 2));
    }

    /// The file can grow after its size was checked.
    #[test]
    fn the_read_itself_stops_at_the_limit() {
        let endless = std::io::repeat(0);
        assert!(read(endless).unwrap_err().contains("over 16 MiB"));
    }

    #[test]
    fn a_side_that_is_too_long_is_refused() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            for (width, height) in [(MAX_SIDE + 1, 1), (1, MAX_SIDE + 1)] {
                let shared = Shared::new();
                shared.write(encoded(width, height, format));
                assert!(shared.load().is_err(), "{format:?} {width}x{height}");
            }
        }
    }

    /// A few bytes that promise 7680 x 7680 pixels of 8 bytes each. Nothing
    /// but the header is there, so any other reason would mention its end.
    #[test]
    fn pixels_that_need_too_much_memory_are_refused_from_the_header() {
        let mut png = Vec::new();
        image::ImageBuffer::from_pixel(1, 1, image::Rgba([1u16; 4]))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        // The sizes follow the signature and the chunk's length and name; the
        // chunk's checksum follows its 13 bytes.
        png[16..20].copy_from_slice(&MAX_SIDE.to_be_bytes());
        png[20..24].copy_from_slice(&MAX_SIDE.to_be_bytes());
        let checksum = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&checksum.to_be_bytes());
        let shared = Shared::new();
        shared.write(png);
        shared.assert_refused("limit");
    }

    /// The checksum of a PNG chunk.
    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0, |crc: u32, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
            })
        })
    }

    /// The image says 16 x 16, and the frame inside it 16383 x 16383. The
    /// decoder would make room for the frame first.
    #[test]
    fn a_webp_frame_larger_than_its_image_is_refused() {
        let extended = [0, 0, 0, 0, 15, 0, 0, 15, 0, 0];
        let frame = [0x10, 0, 0, 0x9d, 0x01, 0x2a, 0xff, 0x3f, 0xff, 0x3f, 0, 0];
        let shared = Shared::new();
        // An odd chunk in between, to see that the padding is skipped.
        shared.write(webp(&[
            chunk(b"VP8X", &extended),
            chunk(b"JUNK", &[1, 2, 3]),
            chunk(b"VP8 ", &frame),
        ]));
        shared.assert_refused("over 7680 pixels");
    }

    #[test]
    fn an_animated_webp_is_refused() {
        let shared = Shared::new();
        shared.write(webp(&[
            chunk(b"VP8X", &[2, 0, 0, 0, 15, 0, 0, 15, 0, 0]),
            chunk(b"ANIM", &[0; 6]),
        ]));
        shared.assert_refused("animation");
    }

    // ---- Content ---------------------------------------------------------

    /// The `image` crate can decode these too, and a name must not help them.
    #[test]
    fn no_other_format_is_decoded() {
        let others = [
            ImageFormat::Bmp,
            ImageFormat::Gif,
            ImageFormat::Tiff,
            ImageFormat::Qoi,
            ImageFormat::Pnm,
            ImageFormat::Ico,
        ];
        for format in others {
            let shared = Shared::new();
            shared.write(encoded(2, 2, format));
            shared.assert_refused("not a JPEG, PNG or WebP");
        }
        for bytes in [b"".as_slice(), b"not an image", b"<svg/>"] {
            let shared = Shared::new();
            shared.write(bytes);
            shared.assert_refused("not a JPEG, PNG or WebP");
        }
    }

    /// Cut off anywhere, a file gives a reason or a picture, never a panic.
    #[test]
    fn a_truncated_file_never_panics() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let whole = encoded(40, 40, format);
            for length in 0..whole.len() {
                let _ = decode(&whole[..length]);
            }
        }
    }

    /// The pixels are noise, so that they fill most of the file and a cut goes
    /// through them.
    #[test]
    fn a_truncated_file_is_refused() {
        let mut seed = 1u32;
        let noise = RgbImage::from_fn(64, 64, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, r, g, b] = seed.to_le_bytes();
            Rgb([r, g, b])
        });
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let mut whole = Vec::new();
            noise
                .write_to(&mut Cursor::new(&mut whole), format)
                .unwrap();
            assert!(decode(&whole).is_ok(), "{format:?}");
            for tenths in 1..10 {
                let cut = &whole[..whole.len() * tenths / 10];
                assert!(decode(cut).is_err(), "{format:?}, {tenths}/10");
            }
        }
    }

    #[test]
    fn a_reason_is_one_short_line_whatever_the_error_says() {
        let reason = reason(format!("bad\nname\u{1b}[31m{}", "x".repeat(5000)));
        assert!(!reason.chars().any(char::is_control));
        assert_eq!(reason.chars().count(), MAX_REASON_CHARS);
    }

    async fn reports(steps: impl Stream<Item = Progress>) -> Vec<Progress> {
        steps.collect().await
    }

    /// Overdue comes while the thread still runs, and the end only after it.
    #[tokio::test]
    async fn an_overdue_load_ends_only_when_its_thread_has_ended() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let hangs = move || {
            let _ = held.recv();
            Err("done".to_string())
        };
        let mut steps = std::pin::pin!(steps(Duration::from_millis(20), hangs));
        assert!(matches!(steps.next().await, Some(Progress::Overdue)));
        let early = tokio::time::timeout(Duration::from_millis(50), steps.next()).await;
        assert!(early.is_err(), "the thread still runs");
        release.send(()).unwrap();
        let Some(Progress::Ended(Err(reason))) = steps.next().await else {
            panic!("the thread has ended");
        };
        assert_eq!(reason, "done");
        assert!(steps.next().await.is_none());
    }

    #[tokio::test]
    async fn a_load_that_panics_gives_a_reason() {
        let panics = || -> Loaded { panic!("on purpose") };
        let reports = reports(steps(TIME_LIMIT, panics)).await;
        let [Progress::Ended(Err(reason))] = reports.as_slice() else {
            panic!("one report was expected");
        };
        assert_eq!(reason, "reading it failed");
    }

    #[test]
    #[ignore = "changes the whole process; the test below starts it"]
    fn panic_twice() {
        silence_decoder_panics();
        for (name, words) in [(THREAD, "in a decoder"), ("other", "somewhere else")] {
            let thread = std::thread::Builder::new().name(name.to_string());
            let panics = thread.spawn(move || panic!("{words}")).unwrap();
            assert!(panics.join().is_err());
        }
    }

    #[test]
    fn only_a_panic_in_a_decoder_stays_out_of_the_log() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture"])
            .arg("user_wallpaper::tests::panic_twice")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        assert!(log.contains("somewhere else"), "{log}");
        assert!(!log.contains("in a decoder"), "{log}");
    }

    #[tokio::test]
    async fn the_steps_end_with_what_the_load_gives() {
        let shared = Shared::new();
        shared.write(encoded(3, 2, ImageFormat::Png));
        let mut reports = reports(load_steps(shared.dir.clone(), shared.uid)).await;
        assert_eq!(reports.len(), 1);
        let Some(Progress::Ended(loaded)) = reports.pop() else {
            panic!("the load was quick");
        };
        assert_eq!(size(loaded), (3, 2));
    }
}
