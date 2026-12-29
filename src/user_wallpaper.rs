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
//! reached. Before one starts, `image_sieve.rs` checks the sizes, works out how
//! much memory the file will need, and leaves out everything but the picture.
//! The result is scaled to what a screen can show.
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
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;

use crate::image_sieve::{sift, too_much_memory, Sifted};
use crate::modules::users::PICTURE_THREAD;
use crate::picture_loads::PictureLoads;
use crate::wallpaper::{on_a_thread, MACHINE_THREAD, MAX_DIMENSION};

/// The file's fixed name in the user's folder. It has no extension, because
/// the content alone says which format it is.
pub const FILE_NAME: &str = "wallpaper";

/// The largest file that is read.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// The largest width and the largest height of an image, in pixels.
pub const MAX_SIDE: u32 = 7680;

/// The most memory that the decoded pixels may take. The largest image at 8
/// bits for each of four channels takes 225 MiB. The `image` crate checks this,
/// and counts nothing else.
const MAX_PIXEL_BYTES: u64 = 256 * 1024 * 1024;

/// The most memory that one load may take while it decodes, everything
/// included. `image_sieve.rs` works out what a file needs before a decoder sees
/// it, and a file that needs more is refused.
///
/// It is as low as the limits for the file and for the sides allow. The most
/// expensive picture that people really have at 7680 x 7680 is a progressive
/// JPEG with full color, which needs 546 MiB with a file of 16 MiB.
pub const MAX_MEMORY: u64 = 560 * 1024 * 1024;

/// The most that [`shrink`] and the step to four channels take next to the
/// decoded pixels.
pub const SCALING_BYTES: u64 = 4 * (MAX_DIMENSION as u64).pow(2);

/// How long one load may take, without the time it waits for other pictures. A
/// thread cannot be stopped, so nothing ends then: the load is only reported as
/// overdue.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// The name of the thread that loads.
const THREAD: &str = "user-wallpaper";

/// The longest reason that goes to the log. Some of it comes from a decoder,
/// which may quote the file.
const MAX_REASON_CHARS: usize = 200;

/// What a load gives: the picture, or why the file is not used, on one line.
pub type Loaded = Result<Handle, String>;

/// Loads the wallpaper of the user `uid` from its folder below `dir`.
pub fn load(dir: &Path, uid: u32, loads: &PictureLoads) -> Loaded {
    // Held until the end, and dropped there: `_` alone would drop it at once.
    let _loading = loads.users_files()?;
    let file = open(dir, uid)?;
    let bytes = read(file, MAX_FILE_BYTES)?;
    decode_checked(bytes, &WALLPAPER, loads, to_handle)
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
pub fn load_steps(dir: PathBuf, uid: u32, loads: PictureLoads) -> impl Stream<Item = Progress> {
    let loads = loads.for_one_load();
    let waiting = loads.clone();
    steps(
        TIME_LIMIT,
        move || waiting.has_waited(),
        move || load(&dir, uid, &loads),
    )
}

/// Runs `work` on a thread of its own, and reports when it is overdue and when
/// it has ended. If `has_waited` says so when the time is up, the load has not
/// had all of that time for itself, and the time starts again.
fn steps(
    limit: Duration,
    has_waited: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() -> Loaded + Send + 'static,
) -> impl Stream<Item = Progress> {
    iced::stream::channel(1, async move |mut reports| {
        // Pinned, so that the time limit can borrow it and give it back.
        let mut work = std::pin::pin!(on_a_thread(THREAD, work));
        let answer = loop {
            match tokio::time::timeout(limit, &mut work).await {
                Ok(answer) => break answer,
                Err(_) if has_waited() => {}
                Err(_) => {
                    // An error means that the greeter is closing.
                    let _ = reports.send(Progress::Overdue).await;
                    break work.await;
                }
            }
        };
        // No answer: a decoder panicked.
        let loaded = answer.unwrap_or_else(|| Err("reading it failed".to_string()));
        let _ = reports.send(Progress::Ended(loaded)).await;
    })
}

/// Keeps a panic on a thread that decodes a picture out of the log: a user's
/// wallpaper, the profile pictures and the machine's wallpaper. Such a file may
/// be able to make a decoder panic, and the log has its own line about the file
/// then. Every other panic is reported as before.
pub fn silence_decoder_panics() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let name = std::thread::current().name().map(str::to_owned);
        if !matches!(
            name.as_deref(),
            Some(THREAD | PICTURE_THREAD | MACHINE_THREAD)
        ) {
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
        return Err(not_regular());
    }
    if stat.st_uid != uid {
        return Err(format!("it belongs to user {}", stat.st_uid));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > MAX_FILE_BYTES) {
        return Err(too_large(MAX_FILE_BYTES));
    }

    reopen(&found).map_err(reason)
}

/// Why a file from [`open_linked`] is not used. The callers log the two kinds
/// in different ways: a file that is not there is often no mistake.
#[derive(Debug)]
pub enum NotUsed {
    /// The system did not give the file, for example because there is none.
    Failed(Errno),
    /// The file is there, and is not one that may be read or decoded.
    Refused(String),
}

// With this, `?` turns an error of the system into the first kind.
impl From<Errno> for NotUsed {
    fn from(err: Errno) -> NotUsed {
        NotUsed::Failed(err)
    }
}

/// The user id of root.
const ROOT: u32 = 0;

/// Opens a regular file of at most `max_file` bytes, for a profile picture or
/// the machine's wallpaper.
///
/// With `only_of`, the file must belong to that user or to root. The greeter
/// may read files that other users may not, so without this a user could link
/// to one and have it shown. A profile picture passes the account's user id.
/// The machine's wallpaper passes `None`: any owner will do there.
///
/// Unlike [`open`], this follows a symlink: people link `~/.face` to a photo,
/// and administrators link the wallpaper to an image. The first open only names
/// the file (`O_PATH`), so that a pipe cannot make the thread wait and a device
/// does nothing.
pub fn open_linked(
    path: &Path,
    max_file: u64,
    only_of: Option<u32>,
) -> Result<std::fs::File, NotUsed> {
    let found = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    // Asked of the handle, not of the path: this is the file that is read.
    let stat = rustix::fs::fstat(&found)?;
    // First, so that the reason says nothing else about somebody else's file.
    if only_of.is_some_and(|uid| stat.st_uid != uid && stat.st_uid != ROOT) {
        return Err(NotUsed::Refused("it belongs to another user".to_string()));
    }
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(NotUsed::Refused(not_regular()));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > max_file) {
        return Err(NotUsed::Refused(too_large(max_file)));
    }
    Ok(reopen(&found)?)
}

/// Opens for reading the very file that `found`, an `O_PATH` handle, names.
fn reopen(found: &impl AsRawFd) -> rustix::io::Result<std::fs::File> {
    // The entry in `/proc` leads to the very file that `found` names, whatever
    // is at its path by now. `NONBLOCK` is for a file lease: its owner can use
    // one to make an ordinary open wait.
    let opened = rustix::fs::open(
        format!("/proc/self/fd/{}", found.as_raw_fd()),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(opened.into())
}

/// Reads all of `file`, but never more than one byte over the limit.
pub fn read(file: impl Read, max_file: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(max_file.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(reason)?;
    if bytes.len() as u64 > max_file {
        return Err(too_large(max_file));
    }
    Ok(bytes)
}

/// What one image may cost before it is decoded.
pub struct Bounds {
    /// The largest width and height, in pixels.
    pub max_side: u32,
    /// The most memory that one load may take, everything included.
    pub max_memory: u64,
    /// The most memory that the decoded pixels may take.
    pub max_pixels: u64,
    /// The most that the caller takes to scale down a picture of this width
    /// and height.
    pub scaling: fn(u32, u32) -> u64,
}

const WALLPAPER: Bounds = Bounds {
    max_side: MAX_SIDE,
    max_memory: MAX_MEMORY,
    max_pixels: MAX_PIXEL_BYTES,
    scaling: |_, _| SCALING_BYTES,
};

/// What the screen gets of a decoded wallpaper.
fn to_handle(image: DynamicImage) -> Handle {
    let pixels = shrink(image).into_rgba8();
    let (width, height) = pixels.dimensions();
    Handle::from_rgba(width, height, pixels.into_raw())
}

/// The one way from a file to a decoder: `image_sieve.rs` first, then a look at
/// the memory of the machine, then the decoder on the file that the sieve
/// built. The users' wallpapers, the profile pictures in `modules/users.rs` and
/// the machine's own wallpaper in `wallpaper.rs` all come through here.
///
/// May wait for other pictures; see `picture_loads.rs`. `finish` does the rest
/// of the work that the sum counts, such as the scaling. It is called in here
/// so that the memory stays set aside until that is done too.
///
/// Takes the file by value, so that it is gone before the decoder starts.
pub fn decode_checked<T>(
    file: Vec<u8>,
    bounds: &Bounds,
    loads: &PictureLoads,
    finish: impl FnOnce(DynamicImage) -> T,
) -> Result<T, String> {
    let checked = check(file, bounds)?;
    let _room = loads.room(checked.sifted.memory)?;
    checked.decode().map(finish)
}

/// An image that is within its [`Bounds`] and not decoded yet.
pub struct Checked<'a> {
    format: ImageFormat,
    /// What goes to the decoder. `sifted.memory` is the most that the whole
    /// load can take, scaling included.
    pub sifted: Sifted,
    bounds: &'a Bounds,
}

/// The first half of [`decode_checked`]: everything that can be said without a
/// decoder.
pub fn check(file: Vec<u8>, bounds: &Bounds) -> Result<Checked<'_>, String> {
    let format = match image::guess_format(&file) {
        Ok(format @ (ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)) => format,
        _ => return Err("it is not a JPEG, PNG or WebP image".to_string()),
    };
    let sifted = sift(
        format,
        &file,
        bounds.max_side,
        bounds.max_memory,
        bounds.scaling,
    )?;
    drop(file);
    if sifted.memory > bounds.max_memory {
        return Err(too_much_memory());
    }
    Ok(Checked {
        format,
        sifted,
        bounds,
    })
}

impl Checked<'_> {
    /// The second half of [`decode_checked`].
    pub fn decode(self) -> Result<DynamicImage, String> {
        let (sifted, bounds) = (self.sifted, self.bounds);
        // `Limits` is `#[non_exhaustive]`, so it cannot be written as a literal.
        let mut limits = Limits::default();
        limits.max_image_width = Some(bounds.max_side);
        limits.max_image_height = Some(bounds.max_side);
        limits.max_alloc = Some(bounds.max_pixels);
        let bytes = std::io::Cursor::new(sifted.bytes.as_slice());
        let mut reader = ImageReader::with_format(bytes, self.format);
        reader.limits(limits.clone());
        // Reads the header and checks the sides.
        let decoder = reader.into_decoder().map_err(reason)?;
        if !sifted.fits(&decoder) {
            return Err("the decoder finds another picture in it".to_string());
        }
        limits.reserve(decoder.total_bytes()).map_err(reason)?;
        DynamicImage::from_decoder(decoder).map_err(reason)
    }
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

fn not_regular() -> String {
    "it is not a regular file".to_string()
}

fn too_large(max_file: u64) -> String {
    format!("it is over {} MiB", max_file / 1024 / 1024)
}

/// An error as part of one line in the log, whatever is in it.
pub fn reason(err: impl std::fmt::Display) -> String {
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
    use crate::hostile_images::{self, chunk, crc32, webp};
    use crate::picture_loads::tests::State;
    use iced::futures::StreamExt;
    use image::{Rgb, RgbImage};
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    /// The part of [`load`] behind the reading, with all the memory it wants.
    pub fn decode(file: Vec<u8>) -> Loaded {
        let loads = PictureLoads::roomy(Path::new("/nowhere"));
        decode_checked(file, &WALLPAPER, &loads, to_handle)
    }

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
            load(&self.dir, self.uid, &PictureLoads::roomy(&self.dir))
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
        let reason = load(&shared.dir, other, &PictureLoads::roomy(&shared.dir)).unwrap_err();
        assert!(reason.contains("belongs to user"), "{reason}");
    }

    // ---- The machine's memory ----------------------------------------------

    #[test]
    fn a_wallpaper_is_left_out_when_memory_is_short() {
        let shared = Shared::new();
        shared.write(encoded(6, 4, ImageFormat::Png));
        let short = PictureLoads::on_a_machine_with(&shared.dir, Some(1024 * 1024));
        let reason = load(&shared.dir, shared.uid, &short).unwrap_err();
        assert!(reason.contains("too little memory"), "{reason}");
        assert_eq!(reason.lines().count(), 1);
    }

    /// The marker is there before the file is opened, and gone afterwards.
    #[test]
    fn a_start_after_one_that_ended_while_loading_opens_no_wallpaper() {
        let state = State::new();
        let shared = Shared::new();
        shared.write(encoded(6, 4, ImageFormat::Png));
        assert!(load(&shared.dir, shared.uid, &state.start()).is_ok());
        assert!(!state.has_marker());

        state.killed_while_loading();
        // The missing file would be the reason if it had been looked for.
        std::fs::remove_file(shared.file()).unwrap();
        let reason = load(&shared.dir, shared.uid, &state.start()).unwrap_err();
        assert!(reason.contains("last start"), "{reason}");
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
        assert!(read(endless, MAX_FILE_BYTES)
            .unwrap_err()
            .contains("over 16 MiB"));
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

    // ---- What the decoder needs besides the pixels -------------------------

    /// One pixel, and 65,536 groups of prefix codes. The decoder would build
    /// 1.3 GB of tables for them.
    #[test]
    fn a_tiny_webp_with_a_great_many_codes_is_refused() {
        let few = hostile_images::webp_with_groups(3);
        assert!(decode(few).is_ok(), "the test file itself is broken");
        let shared = Shared::new();
        shared.write(hostile_images::webp_with_groups(65_536));
        shared.assert_refused("memory");
    }

    /// The coefficients of all four components are held at once, on top of the
    /// pixels.
    #[test]
    fn a_huge_progressive_jpeg_with_four_components_is_refused() {
        let small = hostile_images::progressive_jpeg(64, 64, 4, 1);
        assert_eq!(size(decode(small)), (64, 64));
        let shared = Shared::new();
        shared.write(hostile_images::progressive_jpeg(7680, 7680, 4, 1));
        shared.assert_refused("memory");
    }

    #[test]
    fn a_jpeg_with_far_too_many_scans_is_refused() {
        let real = hostile_images::progressive_jpeg(64, 64, 3, 20);
        assert_eq!(size(decode(real)), (64, 64));
        let shared = Shared::new();
        shared.write(hostile_images::progressive_jpeg(64, 64, 3, 90));
        shared.assert_refused("scans");
    }

    // ---- Content ---------------------------------------------------------

    /// Features add up over all crates, so any other crate in the tree could
    /// turn a decoder on.
    #[test]
    fn only_three_decoders_are_built() {
        let mut built: Vec<_> = ImageFormat::all()
            .filter(ImageFormat::reading_enabled)
            .collect();
        built.sort_by_key(|format| format.to_mime_type());
        assert_eq!(
            built,
            [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP]
        );
    }

    /// The `image` crate knows these too, by how they start, and would decode
    /// them if another crate turned their decoders on. This build has no
    /// encoder for them, so the test has only the first bytes of each.
    #[test]
    fn no_other_format_is_decoded() {
        let others: [(ImageFormat, &[u8]); 6] = [
            (ImageFormat::Bmp, b"BM"),
            (ImageFormat::Gif, b"GIF89a"),
            (ImageFormat::Tiff, b"II*\0"),
            (ImageFormat::Qoi, b"qoif"),
            (ImageFormat::Pnm, b"P6"),
            (ImageFormat::Ico, b"\0\0\x01\0"),
        ];
        for (format, start) in others {
            let file = [start, &[0; 100]].concat();
            assert_eq!(image::guess_format(&file).unwrap(), format);
            let shared = Shared::new();
            shared.write(file);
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
                let _ = decode(whole[..length].to_vec());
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
            assert!(decode(whole.clone()).is_ok(), "{format:?}");
            for tenths in 1..10 {
                let cut = whole[..whole.len() * tenths / 10].to_vec();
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
        let mut steps = std::pin::pin!(steps(Duration::from_millis(20), || false, hangs));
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

    /// The time that other pictures take is not the fault of this one.
    #[tokio::test]
    async fn a_load_that_waits_for_its_turn_is_not_overdue() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let work = move || {
            let _ = held.recv();
            Err("done".to_string())
        };
        // Waits at the first five looks. The fifth lets the work end.
        let looks = AtomicU32::new(0);
        let has_waited = move || {
            if looks.fetch_add(1, Ordering::SeqCst) == 4 {
                release.send(()).unwrap();
            }
            true
        };
        let reports = reports(steps(Duration::from_millis(5), has_waited, work)).await;
        assert!(matches!(reports.as_slice(), [Progress::Ended(Err(_))]));
    }

    #[tokio::test]
    async fn a_load_that_panics_gives_a_reason() {
        let panics = || -> Loaded { panic!("on purpose") };
        let reports = reports(steps(TIME_LIMIT, || false, panics)).await;
        let [Progress::Ended(Err(reason))] = reports.as_slice() else {
            panic!("one report was expected");
        };
        assert_eq!(reason, "reading it failed");
    }

    #[test]
    #[ignore = "changes the whole process; the test below starts it"]
    fn panic_twice() {
        silence_decoder_panics();
        for (name, words) in [
            (THREAD, "in a decoder"),
            (PICTURE_THREAD, "in a picture's decoder"),
            (MACHINE_THREAD, "in the machine's decoder"),
            ("other", "somewhere else"),
        ] {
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
        assert!(!log.contains("in a picture's decoder"), "{log}");
        assert!(!log.contains("in the machine's decoder"), "{log}");
    }

    #[tokio::test]
    async fn the_steps_end_with_what_the_load_gives() {
        let shared = Shared::new();
        shared.write(encoded(3, 2, ImageFormat::Png));
        let loads = PictureLoads::roomy(&shared.dir);
        let mut reports = reports(load_steps(shared.dir.clone(), shared.uid, loads)).await;
        assert_eq!(reports.len(), 1);
        let Some(Progress::Ended(loaded)) = reports.pop() else {
            panic!("the load was quick");
        };
        assert_eq!(size(loaded), (3, 2));
    }
}
