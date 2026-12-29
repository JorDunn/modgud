//! Boot-time wallpaper decoding — a port of saola-lockscreen's
//! `wallpaper.rs`.
//!
//! # Why `Handle::from_rgba`, not `Handle::from_path`
//!
//! The lockscreen's own `wallpaper.rs` documents this in detail (read it
//! before touching this file); the short version, confirmed there by
//! reading `iced_wgpu-0.14.0/src/image/cache.rs` directly rather than
//! guessing: `Handle::Path`/`Handle::Bytes` are decoded **off-thread** on
//! first use and draw nothing for that frame, and the GPU texture upload
//! itself is *also* asynchronous for any buffer 2 MiB or larger (true of
//! essentially any real wallpaper). A normal windowed app never notices —
//! it keeps requesting frames — but this crate's window only redraws when
//! something asks it to (a clock tick, an input event, the warm-up burst
//! below), so a `Handle::Path` wallpaper can sit invisible for a long time.
//! `Handle::Rgba` is the one variant `iced_wgpu`'s cache resolves
//! *synchronously*, so decoding ourselves and handing back RGBA bytes is
//! not an optimization here — it is the fix for a real "never renders" bug.
//!
//! # Fallback contract (binding — `docs/ARCHITECTURE.md`, "Decisions")
//!
//! Every failure mode here — no file, a file that is not a regular one, one
//! that is over a limit or cannot be decoded — returns `None` and logs one
//! `eprintln!` explaining why. The one exception is not a failure: no image
//! is shipped, so nothing at the default path, with no `wallpaper` key in the
//! config, returns `None` without a word.
//!
//! `None` reaching `main.rs`'s `Greeter::view` means "draw the theme's plain
//! background instead," the same fallback in every case; callers do not need to
//! (and must not) distinguish them. A greeter must always come up (`CLAUDE.md`'s panic-surface rule), so
//! nothing here panics, unwraps, or expects on a path fed by a config file
//! or a file on disk.
//!
//! # The same checks as a user's file
//!
//! By default only root can write this file. But the config can name any file,
//! also one that an ordinary user can write, so it is opened and decoded with
//! the code for the users' pictures in `user_wallpaper.rs`. Only the limits
//! differ ([`MACHINE`]), and the owner does not matter.
//!
//! # The decoded-pixel cache, and why it lives under `state_dir`
//!
//! Every successful decode is downscaled to [`MAX_DIMENSION`] and cached at
//! `<state_dir>/wallpaper.rgba`, so a later boot reads pixels straight off
//! disk instead of paying a full image-codec decode again. Unlike the
//! lockscreen's `$XDG_CACHE_HOME`-based cache, the cache path here is wherever
//! `config::GreeterConfig::state_dir` says — **never** `$HOME` or any XDG
//! variable, because the greeter process's home is `/`
//! (`docs/ARCHITECTURE.md`, "Environment") and has no such directories to
//! offer. `state_dir` itself is created by tmpfiles.d (`0750 greeter
//! greeter`), never by this crate — see
//! `contrib/tmpfiles.d/midgard-greeter.conf`.
//!
//! Invalidation is by content key, not by trusting the file: the cache
//! header stores a hash of (source path, mtime, size), recomputed every boot
//! from the metadata of the file that was opened. A mismatch — a new wallpaper
//! path, an edited file — simply misses and re-decodes rather than serving
//! stale pixels. The hash is `DefaultHasher` (not guaranteed stable across
//! Rust releases — a toolchain bump may invalidate the cache once; the
//! cost is one silent re-decode).
//!
//! A **failed cache write is silent** — no `eprintln!` — unlike every
//! decode failure above. `state_dir` being unwritable (wrong permissions,
//! read-only mount, tmpfiles.d not having run yet) is not a wallpaper
//! problem the way an undecodable image is: the wallpaper still rendered
//! this boot from the full decode, and the only cost is that the *next*
//! boot re-decodes too. Warning about it every single boot would be noise
//! for a condition this module already tolerates indefinitely.
//!
//! # Boot-time cost and the warm-up ticks
//!
//! The decode (disk read + image codec + an RGBA copy, or a cache-hit file
//! read) happens off the UI thread — [`load_task`] gives it a thread of its
//! own — so it never blocks `Greeter::boot` itself. But per the
//! `Handle::from_rgba` note above, the GPU upload for a large buffer is still
//! asynchronous, and this crate's window only redraws on an explicit wake.
//! `main.rs` arms a short burst of sub-second redraw ticks after
//! `Message::WallpaperLoaded` delivers a handle (ported from the lockscreen's
//! later fix, `WALLPAPER_WARMUP_INTERVAL` and `backdrop.rs`) so the
//! uploaded texture reaches the screen within about a second of the decode
//! finishing, rather than waiting for the clock's next minute tick.
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::SystemTime;

use iced::widget::image::Handle;
use image::DynamicImage;

use crate::picture_loads::PictureLoads;
use crate::user_wallpaper::{self, Bounds, NotUsed};

/// Cache-format magic + version, the first 8 bytes of the cache file. Bump
/// the trailing digit if the header layout below ever changes — old files
/// then fail the magic check and re-decode, instead of being misread. Bump it
/// too when fewer images are accepted, as version 2 did. Otherwise the cached
/// pixels of a file that is refused now would stay on the screen.
const CACHE_MAGIC: &[u8; 8] = b"MIDGAWG2";

/// Header layout: magic (8) + key hash (u64 LE) + width (u32 LE) + height
/// (u32 LE), then exactly `width * height * 4` RGBA bytes.
const CACHE_HEADER_LEN: usize = 24;

/// The longest side the cached wallpaper is downscaled to. `ContentFit::Cover`
/// crops/scales at render time anyway, so pixels beyond ~4K density never
/// reach the screen — downscaling once at cache-build time shrinks the cache
/// file, the boot-time read, and every subsequent GPU upload.
pub const MAX_DIMENSION: u32 = 3840;

/// The largest file that is read. A PNG of 7680 x 4320 with 8 bits for each of
/// three channels is under 96 MiB even when nothing in it can be compressed.
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// What the machine's wallpaper may cost. `docs/ARCHITECTURE.md`, "The
/// machine's wallpaper", says why, and has the measurements.
///
/// The sides are wide enough for one image across several monitors. For
/// anything near a square, `max_memory` is the limit that counts.
///
/// `max_pixels` is what the `image` crate itself is told to allow. The sum
/// counts the pixels at least twice, so `max_memory` refuses first, and this
/// one only holds if the sum is ever wrong.
const MACHINE: Bounds = Bounds {
    max_side: 16_384,
    max_memory: 640 * 1024 * 1024,
    max_pixels: 320 * 1024 * 1024,
    scaling: scaling_bytes,
};

/// The name of the thread that loads the machine's wallpaper.
pub const MACHINE_THREAD: &str = "wallpaper";

/// The cache file's fixed name under `state_dir`.
const CACHE_FILE_NAME: &str = "wallpaper.rgba";

/// Loads and decodes the wallpaper at `path`, caching the decoded pixels
/// under `state_dir`. See the module doc comment for the fallback contract
/// (every failure degrades to `None`, logged, except a cache *write*
/// failure, which is silent) and why `Handle::from_rgba` specifically.
/// `named_by_config` says whether the config asked for `path`; see
/// [`is_worth_a_warning`].
pub fn load(
    path: &Path,
    state_dir: &Path,
    named_by_config: bool,
    loads: &PictureLoads,
) -> Option<Handle> {
    // A decoder may panic on a damaged file. Caught here, it is one more reason
    // for the log. The panic itself is kept out of it on this thread, so nothing
    // else would say that something went wrong. `AssertUnwindSafe` is a promise
    // that nobody uses what the panic left half done: only `loads` is still
    // used, and it is ready for that.
    let work = std::panic::AssertUnwindSafe(|| try_load(path, state_dir, loads));
    let loaded = std::panic::catch_unwind(work)
        .unwrap_or_else(|_| Err(NotUsed::Refused("reading it failed".to_string())));
    match loaded {
        Ok(handle) => Some(handle),
        Err(why) => {
            if let Some(line) = warning(path, why, named_by_config) {
                eprintln!("modgud: {line}");
            }
            None
        }
    }
}

/// The line for the log about a file that is not used, if it needs one.
fn warning(path: &Path, why: NotUsed, named_by_config: bool) -> Option<String> {
    let reason = match why {
        NotUsed::Failed(err) => {
            let err = std::io::Error::from(err);
            if !is_worth_a_warning(&err, named_by_config) {
                return None;
            }
            user_wallpaper::reason(err)
        }
        NotUsed::Refused(reason) => reason,
    };
    Some(format!(
        "wallpaper {} is not used: {reason} — showing the plain background",
        user_wallpaper::reason(path.display())
    ))
}

fn try_load(path: &Path, state_dir: &Path, loads: &PictureLoads) -> Result<Handle, NotUsed> {
    // Opened, but not read yet: on a cache hit the source image's bytes are
    // never read at all — its (path, mtime, size) key is all that's needed to
    // know the cache is still current. The key comes from the open file and not
    // from the path, which could lead to another file by now.
    let file = user_wallpaper::open_linked(path, MAX_FILE_BYTES, None)?;
    let key = file
        .metadata()
        .ok()
        .and_then(|metadata| cache_key(path, &metadata));
    let cache_path = state_dir.join(CACHE_FILE_NAME);
    if let Some(key) = key {
        if let Ok(bytes) = std::fs::read(&cache_path) {
            if let Some((width, height, pixels)) = decode_cache(bytes, key) {
                return Ok(Handle::from_rgba(width, height, pixels));
            }
        }
    }

    // The slow path: full decode, downscale to the cap, then remember the
    // result for next time.
    let bytes = user_wallpaper::read(file, MAX_FILE_BYTES).map_err(NotUsed::Refused)?;
    let rgba = user_wallpaper::decode_checked(bytes, &MACHINE, loads, |image| {
        let rgba = scale_to_cap(image, MAX_DIMENSION).into_rgba8();
        // In here, because the sum counts the copy for the cache too.
        if let Some(key) = key {
            let (width, height) = rgba.dimensions();
            write_cache(&cache_path, &encode_cache(key, width, height, &rgba));
        }
        rgba
    });
    let rgba = rgba.map_err(NotUsed::Refused)?;
    let (width, height) = rgba.dimensions();
    Ok(Handle::from_rgba(width, height, rgba.into_raw()))
}

/// The most that [`load`] takes next to the decoded pixels of an image of this
/// size, once the decoder is done.
fn scaling_bytes(width: u32, height: u32) -> u64 {
    let (longest, cap) = (u64::from(width.max(height)), u64::from(MAX_DIMENSION));
    let (width, height) = (u64::from(width), u64::from(height));
    if longest <= cap {
        // Four bytes for each pixel in the step to four channels, and four for
        // the copy that goes to the cache.
        return 8 * width * height;
    }
    // `resize` shrinks the height first, into 16 bytes for each pixel, and then
    // the width, into at most 8. It rounds the sides, so rounding up is safe.
    let scaled = |side: u64| (side * cap).div_ceil(longest);
    16 * width * scaled(height) + 8 * scaled(width) * scaled(height)
}

/// Whether a failed look at the wallpaper is worth a line in the log.
///
/// Only one case is silent: nothing exists at a path the config did not name.
/// No image is shipped, so that is the normal install.
fn is_worth_a_warning(err: &std::io::Error, named_by_config: bool) -> bool {
    named_by_config || err.kind() != std::io::ErrorKind::NotFound
}

/// The cache's freshness key: a hash of the source's path, mtime, and byte
/// size. `None` when the filesystem can't produce an mtime (some exotic
/// mounts), which just disables caching rather than failing the load.
fn cache_key(path: &Path, metadata: &std::fs::Metadata) -> Option<u64> {
    let modified = metadata.modified().ok()?;
    let nanos = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    nanos.hash(&mut hasher);
    metadata.len().hash(&mut hasher);
    Some(hasher.finish())
}

/// Serializes decoded pixels into the cache-file byte layout (see
/// [`CACHE_HEADER_LEN`]). Pure, so the roundtrip is unit-testable without
/// touching a filesystem.
fn encode_cache(key: u64, width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CACHE_HEADER_LEN + pixels.len());
    bytes.extend_from_slice(CACHE_MAGIC);
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(pixels);
    bytes
}

/// Validates and unpacks a cache file's bytes: `None` for anything that
/// isn't a well-formed, current cache — wrong magic (old format), a stale
/// `expected_key` (wallpaper changed), zero dimensions, or a byte count
/// that doesn't match `width × height × 4` (truncated write). All of them
/// mean "re-decode", never an error. Takes `bytes` by value so the pixel
/// payload can reuse the read buffer's allocation (`drain`) instead of
/// copying a potentially large buffer.
fn decode_cache(mut bytes: Vec<u8>, expected_key: u64) -> Option<(u32, u32, Vec<u8>)> {
    let header = bytes.get(..CACHE_HEADER_LEN)?;
    if &header[..8] != CACHE_MAGIC {
        return None;
    }
    let key = u64::from_le_bytes(header[8..16].try_into().ok()?);
    if key != expected_key {
        return None;
    }
    let width = u32::from_le_bytes(header[16..20].try_into().ok()?);
    let height = u32::from_le_bytes(header[20..24].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bytes.len() - CACHE_HEADER_LEN != expected_len {
        return None;
    }
    bytes.drain(..CACHE_HEADER_LEN);
    Some((width, height, bytes))
}

/// Best-effort cache write: temp file + rename so a crash mid-write can
/// never leave a half-length file at the real path. Failure is
/// **deliberately silent** — see the module doc comment's explanation of
/// why an unwritable `state_dir` does not deserve an `eprintln!` on every
/// boot the way an undecodable wallpaper does.
fn write_cache(path: &Path, bytes: &[u8]) {
    let _ = (|| -> std::io::Result<()> {
        let tmp = path.with_extension("rgba.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)
    })();
}

/// Downscales `image` so its longest side is at most `cap`, preserving
/// aspect ratio; anything already within the cap passes through untouched
/// (this function never upscales). `CatmullRom` rather than `Lanczos3`:
/// visually equivalent at these mild ratios, meaningfully cheaper on a
/// one-time cache build; rather than `Triangle`: this output is the
/// permanent cached copy, so it's worth the better filter once.
fn scale_to_cap(image: DynamicImage, cap: u32) -> DynamicImage {
    if image.width() <= cap && image.height() <= cap {
        return image;
    }
    image.resize(cap, cap, image::imageops::FilterType::CatmullRom)
}

/// Runs [`load`] off the UI thread, for `main.rs`'s `Greeter::boot` to hand
/// to `iced::Task::perform`.
pub fn load_task(
    path: PathBuf,
    state_dir: PathBuf,
    named_by_config: bool,
    loads: PictureLoads,
) -> Pin<Box<dyn Future<Output = Option<Handle>> + Send>> {
    Box::pin(async move {
        on_a_thread(MACHINE_THREAD, move || {
            load(&path, &state_dir, named_by_config, &loads)
        })
        .await
        .flatten()
    })
}

/// Runs `work` on a thread of its own and waits for the answer without
/// blocking. `None` when there is no answer: the thread could not start, or
/// `work` panicked.
///
/// Not tokio's `spawn_blocking`: when the greeter exits, the runtime waits for
/// every such job to finish, so a large image would hold up the start of the
/// user's session. A plain thread simply ends with the process.
pub async fn on_a_thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            // An error means that nobody waits any more.
            let _ = answer.send(work());
        })
        .ok()?;
    answered.await.ok()
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and the gate in `docs/DISPATCH.md` enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::hostile_images::{self, png_chunk, progressive_jpeg};
    use crate::image_sieve::tests::{alone, memory, webp_with_alpha};
    use crate::user_wallpaper::tests::encoded;
    use image::ImageFormat;
    use rustix::fs::Mode;
    use std::io::Cursor;

    /// [`super::load`] with all the memory it wants.
    fn load(path: &Path, state_dir: &Path, named_by_config: bool) -> Option<Handle> {
        let loads = PictureLoads::roomy(state_dir);
        super::load(path, state_dir, named_by_config, &loads)
    }

    fn try_load(path: &Path, state_dir: &Path) -> Result<Handle, NotUsed> {
        super::try_load(path, state_dir, &PictureLoads::roomy(state_dir))
    }

    /// A tiny (2×2) valid PNG, built in memory with the same `image` crate
    /// we're testing the decode side of — no fixture file committed to the
    /// repo.
    fn tiny_png_bytes() -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(pixels)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encoding a 2x2 RGBA buffer as PNG cannot fail");
        bytes
    }

    /// The happy path, exercised through the public [`load`] entry point (not
    /// a lower-level `decode` helper — this module has no production caller
    /// for one: avatar loading has its own small decoder in `modules::users`).
    #[test]
    fn valid_png_loads_to_a_handle() {
        // A dedicated state dir, not the shared `temp_dir()` root: `load`
        // writes `<state_dir>/wallpaper.rgba` on success, and every test in
        // this module runs concurrently — sharing that path with another
        // test would be exactly the kind of cross-test race this crate's
        // tests otherwise avoid (see `fake_server`'s per-test socket paths).
        let state_dir = std::env::temp_dir().join(format!(
            "modgud-test-wallpaper-valid-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&state_dir).unwrap();
        let path = state_dir.join("source.png");
        std::fs::write(&path, tiny_png_bytes()).unwrap();

        let result = load(&path, &state_dir, true);

        std::fs::remove_dir_all(&state_dir).ok();
        assert!(result.is_some());
    }

    #[test]
    fn missing_file_falls_back_to_none() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "modgud-test-wallpaper-missing-{}.png",
            std::process::id()
        ));
        std::fs::remove_file(&path).ok();

        assert!(load(&path, &dir, true).is_none());
    }

    /// No image is shipped, so nothing at the default path is the normal
    /// case and says nothing. A named path that is missing is a mistake.
    #[test]
    fn only_a_named_missing_wallpaper_is_worth_a_warning() {
        let path = std::env::temp_dir().join(format!(
            "modgud-test-wallpaper-unshipped-{}.png",
            std::process::id()
        ));
        std::fs::remove_file(&path).ok();
        let err = std::fs::metadata(&path).unwrap_err();

        assert!(!is_worth_a_warning(&err, false));
        assert!(is_worth_a_warning(&err, true));
    }

    /// A file that is there but out of reach warns, named or not. A path
    /// that runs through a regular file gives such an error for any user,
    /// root included.
    #[test]
    fn an_unreadable_wallpaper_is_always_worth_a_warning() {
        let file = std::env::temp_dir().join(format!(
            "modgud-test-wallpaper-notdir-{}",
            std::process::id()
        ));
        std::fs::write(&file, b"").unwrap();
        let err = std::fs::metadata(file.join("wallpaper.png")).unwrap_err();
        std::fs::remove_file(&file).ok();

        assert!(is_worth_a_warning(&err, false));
        assert!(is_worth_a_warning(&err, true));
    }

    /// Undecodable bytes at a real path also fall back to `None`, exercised
    /// through `load` (not just `decode`) so the "unreadable vs.
    /// undecodable" distinction in the module doc comment is proven at the
    /// public entry point too.
    #[test]
    fn undecodable_file_falls_back_to_none() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "modgud-test-wallpaper-garbage-{}.png",
            std::process::id()
        ));
        std::fs::write(&path, b"not an image").unwrap();

        let result = load(&path, &dir, true);

        std::fs::remove_file(&path).ok();
        assert!(result.is_none());
    }

    /// The cache roundtrip: what `encode_cache` writes, `decode_cache`
    /// reads back byte-identically under the same key.
    #[test]
    fn cache_roundtrips() {
        let pixels = vec![1u8, 2, 3, 4, 5, 6, 7, 8]; // 2×1 RGBA
        let encoded = encode_cache(42, 2, 1, &pixels);

        assert_eq!(decode_cache(encoded, 42), Some((2, 1, pixels)));
    }

    /// A stale key — the wallpaper file changed since the cache was
    /// written — misses rather than serving the old pixels.
    #[test]
    fn cache_with_wrong_key_misses() {
        let encoded = encode_cache(42, 1, 1, &[0, 0, 0, 255]);
        assert_eq!(decode_cache(encoded, 43), None);
    }

    /// Garbage or old-format bytes (wrong magic) miss instead of being
    /// misread as pixels.
    #[test]
    fn cache_with_wrong_magic_misses() {
        let mut encoded = encode_cache(42, 1, 1, &[0, 0, 0, 255]);
        encoded[0] = b'X';
        assert_eq!(decode_cache(encoded, 42), None);
    }

    /// A truncated payload misses; this is the crash-mid-write case
    /// `write_cache`'s rename already guards against, validated
    /// independently here.
    #[test]
    fn truncated_cache_misses() {
        let mut encoded = encode_cache(42, 1, 1, &[0, 0, 0, 255]);
        encoded.pop();
        assert_eq!(decode_cache(encoded, 42), None);
    }

    /// A file shorter than the header itself misses without panicking.
    #[test]
    fn undersized_cache_misses() {
        assert_eq!(decode_cache(vec![1, 2, 3], 42), None);
    }

    /// A header claiming zero dimensions misses — the same reject rule
    /// [`load`]'s slow path applies to a freshly decoded image, applied
    /// here to the cache path instead.
    #[test]
    fn zero_dimension_cache_misses() {
        let encoded = encode_cache(42, 0, 0, &[]);
        assert_eq!(decode_cache(encoded, 42), None);
    }

    /// An oversized image is downscaled to the cap on its longest side,
    /// preserving aspect ratio.
    #[test]
    fn oversized_image_is_scaled_to_cap() {
        let big = DynamicImage::ImageRgba8(image::RgbaImage::new(100, 50));
        let scaled = scale_to_cap(big, 50);
        assert_eq!((scaled.width(), scaled.height()), (50, 25));
    }

    /// An image already within the cap passes through untouched — the cap
    /// never upscales.
    #[test]
    fn small_image_is_not_upscaled() {
        let small = DynamicImage::ImageRgba8(image::RgbaImage::new(30, 20));
        let scaled = scale_to_cap(small, 50);
        assert_eq!((scaled.width(), scaled.height()), (30, 20));
    }

    /// `resize` rounds a side; the sum must not be under what it makes.
    #[test]
    fn the_sum_for_scaling_covers_the_scaled_picture() {
        for (width, height) in [(3841, 200), (7680, 43), (50, 16_384), (16_384, 1)] {
            let small = scale_to_cap(DynamicImage::new_luma8(width, height), MAX_DIMENSION);
            let made = 16 * u64::from(width) * u64::from(small.height())
                + 8 * u64::from(small.width()) * u64::from(small.height());
            let sum = scaling_bytes(width, height);
            assert!(sum >= made, "{width}x{height}: {sum} is under {made}");
        }
    }

    /// A runtime waits for its own blocking jobs when it is dropped, and the
    /// greeter drops iced's when it hands over to the session.
    #[test]
    fn a_slow_image_does_not_hold_up_the_exit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let work = on_a_thread("test", move || held.recv());
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = work => panic!("nothing has released it"),
                () = tokio::task::yield_now() => {}
            }
        });

        // Would never return if the runtime waited.
        drop(runtime);
        release.send(()).expect("the thread should still be there");
    }

    #[tokio::test]
    async fn work_that_panics_gives_no_answer() {
        let answer = on_a_thread("test", || -> u8 { panic!("on purpose") }).await;
        assert_eq!(answer, None);
    }

    /// End-to-end: loading the same wallpaper twice writes then reads the
    /// cache — the second `load` must not need to re-decode to produce a
    /// handle (this test can't observe "did it re-decode" directly, but it
    /// does prove the write path and the cache-hit read path both work
    /// against a real state dir without panicking or losing the image).
    #[test]
    fn a_repeated_load_round_trips_through_the_cache_directory() {
        let state_dir = std::env::temp_dir().join(format!(
            "modgud-test-wallpaper-cache-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&state_dir).unwrap();
        let wallpaper_path = state_dir.join("source.png");
        std::fs::write(&wallpaper_path, tiny_png_bytes()).unwrap();

        let first = load(&wallpaper_path, &state_dir, true);
        let second = load(&wallpaper_path, &state_dir, true);

        std::fs::remove_dir_all(&state_dir).ok();
        assert!(first.is_some());
        assert!(second.is_some());
    }

    /// A `state_dir` that does not exist (and so cannot hold a cache file)
    /// must not prevent the wallpaper from loading — the cache write
    /// failure is silent, per the module doc comment, and the decode still
    /// succeeds and returns a handle.
    #[test]
    fn an_unwritable_state_dir_still_loads_the_wallpaper() {
        let missing_state_dir = std::env::temp_dir().join(format!(
            "modgud-test-missing-state-dir-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&missing_state_dir).ok();
        let wallpaper_path = std::env::temp_dir().join(format!(
            "modgud-test-wallpaper-source-{}.png",
            std::process::id()
        ));
        std::fs::write(&wallpaper_path, tiny_png_bytes()).unwrap();

        let result = load(&wallpaper_path, &missing_state_dir, true);

        std::fs::remove_file(&wallpaper_path).ok();
        assert!(result.is_some());
        assert!(!missing_state_dir.exists());
    }

    // ---- What is at the path, and what is in it --------------------------

    /// A folder for one test: the wallpaper, and the state folder in one.
    struct Machine {
        dir: PathBuf,
    }

    impl Machine {
        fn new(name: &str) -> Machine {
            let name = format!("modgud-test-machine-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            Machine { dir }
        }

        fn image(&self) -> PathBuf {
            self.dir.join("wallpaper.png")
        }

        /// The file is refused, for a reason that has `part` in it, on one line.
        fn assert_refused(&self, part: &str) {
            let why = try_load(&self.image(), &self.dir)
                .map(|_| ())
                .expect_err("the file should be refused");
            let line = warning(&self.image(), why, false).expect("a line for the log");
            assert!(line.contains(part), "{part:?} is not in {line:?}");
            assert_eq!(line.lines().count(), 1, "{line:?}");
        }

        /// The size of the picture, or `None` when the file is refused.
        fn load(&self) -> Option<(u32, u32)> {
            match load(&self.image(), &self.dir, true)? {
                Handle::Rgba { width, height, .. } => Some((width, height)),
                _ => panic!("the pixels should be decoded already"),
            }
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    #[test]
    fn each_format_loads_whatever_the_name_says() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let machine = Machine::new("formats");
            std::fs::write(machine.image(), encoded(6, 4, format)).unwrap();
            assert_eq!(machine.load(), Some((6, 4)), "{format:?}");
        }
    }

    #[test]
    fn a_link_to_an_image_is_followed() {
        let machine = Machine::new("link");
        let target = machine.dir.join("photo");
        std::fs::write(&target, encoded(6, 4, ImageFormat::Png)).unwrap();
        std::os::unix::fs::symlink(&target, machine.image()).unwrap();
        assert_eq!(machine.load(), Some((6, 4)));
    }

    /// Nobody writes to the pipe, so an ordinary open would never return.
    #[test]
    fn a_pipe_is_refused_without_waiting() {
        let machine = Machine::new("pipe");
        rustix::fs::mkfifoat(rustix::fs::CWD, machine.image(), Mode::RUSR).unwrap();
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            machine.assert_refused("not a regular file");
            done.send(machine.load())
        });
        // Far longer than it can take, so that a busy machine does not fail.
        let loaded = answer
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the pipe was opened and nothing writes to it");
        assert_eq!(loaded, None);
    }

    #[test]
    fn a_folder_and_a_link_to_a_device_are_refused() {
        let machine = Machine::new("folder");
        std::fs::create_dir(machine.image()).unwrap();
        machine.assert_refused("not a regular file");
        std::fs::remove_dir(machine.image()).unwrap();
        std::os::unix::fs::symlink("/dev/zero", machine.image()).unwrap();
        machine.assert_refused("not a regular file");
    }

    #[test]
    fn only_a_missing_file_that_nobody_named_is_silent() {
        let machine = Machine::new("missing");
        let line = |named| {
            let why = try_load(&machine.image(), &machine.dir).map(|_| ());
            warning(&machine.image(), why.unwrap_err(), named)
        };
        assert_eq!(line(false), None);
        assert!(line(true).unwrap().contains("No such file"));
    }

    /// 990 KB that took 1454 MiB to decode.
    #[test]
    fn a_small_file_that_needs_a_great_deal_of_memory_is_refused() {
        let machine = Machine::new("crafted");
        let file = hostile_images::progressive_jpeg(13_000, 13_000, 3, 1);
        assert!(file.len() < 1024 * 1024);
        std::fs::write(machine.image(), file).unwrap();
        machine.assert_refused("memory limit");
        assert_eq!(machine.load(), None);
    }

    #[test]
    fn a_file_over_the_size_limit_is_refused() {
        let machine = Machine::new("large");
        std::fs::write(machine.image(), encoded(6, 4, ImageFormat::Png)).unwrap();
        let file = std::fs::File::options().write(true).open(machine.image());
        // Behind a good picture there is nothing but a hole.
        file.unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
        machine.assert_refused("over 128 MiB");
        assert_eq!(machine.load(), None);
    }

    /// The first bytes of a GIF, with a whole picture behind them.
    #[test]
    fn another_format_is_refused() {
        let machine = Machine::new("gif");
        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
        std::fs::write(machine.image(), gif).unwrap();
        machine.assert_refused("not a JPEG, PNG or WebP");
        assert_eq!(machine.load(), None);
    }

    /// The second load finds a file that cannot be decoded, with the size and
    /// the time of the first. Only the cache can still give the picture.
    #[test]
    fn an_unchanged_image_is_not_decoded_again() {
        let machine = Machine::new("unchanged");
        let good = encoded(6, 4, ImageFormat::Png);
        std::fs::write(machine.image(), &good).unwrap();
        let written = std::fs::metadata(machine.image()).unwrap();
        let time = written.modified().unwrap();
        assert_eq!(machine.load(), Some((6, 4)));

        std::fs::write(machine.image(), vec![0; good.len()]).unwrap();
        let set_time = |time| {
            let file = std::fs::File::options().write(true).open(machine.image());
            file.unwrap().set_modified(time).unwrap();
        };
        set_time(time);
        assert_eq!(machine.load(), Some((6, 4)));
        set_time(time + std::time::Duration::from_secs(1));
        assert_eq!(machine.load(), None);
    }

    /// The cache needs no decoder, so it still gives the picture.
    #[test]
    fn when_memory_is_short_only_a_cached_image_shows() {
        let machine = Machine::new("short");
        std::fs::write(machine.image(), encoded(6, 4, ImageFormat::Png)).unwrap();
        let short = PictureLoads::on_a_machine_with(&machine.dir, Some(MIB));
        let why = super::try_load(&machine.image(), &machine.dir, &short).map(|_| ());
        let line = warning(&machine.image(), why.unwrap_err(), false).unwrap();
        assert!(line.contains("too little memory"), "{line}");
        assert_eq!(line.lines().count(), 1);
        assert_eq!(machine.load(), Some((6, 4)));
        assert!(super::load(&machine.image(), &machine.dir, false, &short).is_some());
    }

    /// The panic comes from the look at the memory, so from outside a decoder.
    #[test]
    fn a_panic_anywhere_in_the_load_gives_no_picture() {
        let machine = Machine::new("panic");
        std::fs::write(machine.image(), encoded(6, 4, ImageFormat::Png)).unwrap();
        let loads = PictureLoads::that_panics(&machine.dir);
        assert!(super::load(&machine.image(), &machine.dir, false, &loads).is_none());
    }

    // ---- The limits ------------------------------------------------------

    const MIB: u64 = 1024 * 1024;

    /// The most that loading this file can take, or why it is refused.
    fn sum(file: Vec<u8>) -> Result<u64, String> {
        user_wallpaper::check(file, &MACHINE).map(|checked| checked.sifted.memory)
    }

    /// A PNG with four channels of `depth` bits and no pixels. The sum needs
    /// only the header.
    fn png_header(width: u32, height: u32, depth: u8) -> Vec<u8> {
        let sides = [width.to_be_bytes(), height.to_be_bytes()].concat();
        let header = [sides.as_slice(), &[depth, 6, 0, 0, 0]].concat();
        [
            b"\x89PNG\r\n\x1a\n".as_slice(),
            &png_chunk(b"IHDR", &header),
            &png_chunk(b"IEND", &[]),
        ]
        .concat()
    }

    /// For each of these there is room left for a file of the largest size,
    /// except for the PNG with 16 bits.
    #[test]
    fn ordinary_wallpapers_are_within_the_limits() {
        let room = MACHINE.max_memory - MAX_FILE_BYTES;
        // The last one is three monitors side by side.
        for (width, height) in [
            (3840, 2160),
            (7680, 4320),
            (4320, 7680),
            (5000, 5000),
            (11_520, 2160),
        ] {
            let png = sum(png_header(width, height, 8)).unwrap();
            assert!(png <= room, "{width}x{height} PNG: {png}");
            let (width, height) = (width as u16, height as u16);
            let jpeg = progressive_jpeg(width, height, 3, 1);
            let jpeg = sum(jpeg).unwrap();
            assert!(jpeg <= room, "{width}x{height} JPEG: {jpeg}");
        }
        let deep = sum(png_header(7680, 4320, 16)).unwrap();
        assert!(deep + 60 * MIB <= MACHINE.max_memory, "{deep}");
    }

    #[test]
    fn an_image_that_takes_too_much_memory_or_is_too_long_is_refused() {
        for file in [
            progressive_jpeg(7680, 7680, 3, 1),
            png_header(7680, 7680, 8),
        ] {
            assert!(sum(file).unwrap_err().contains("memory limit"));
        }
        assert!(sum(png_header(16_384, 1, 8)).is_ok());
        let long = sum(png_header(16_385, 1, 8)).unwrap_err();
        assert!(long.contains("over 16384 pixels"), "{long}");
    }

    /// The largest side of a square for which `file` gives one that is accepted.
    fn largest(file: impl Fn(u32) -> Vec<u8>) -> u32 {
        let (mut good, mut bad) = (1, MACHINE.max_side + 1);
        while bad - good > 1 {
            let middle = good.midpoint(bad);
            *(if sum(file(middle)).is_ok() {
                &mut good
            } else {
                &mut bad
            }) = middle;
        }
        good
    }

    /// A PNG of noise, so that the file is as large as its pixels.
    fn noise_png(width: u32, height: u32) -> Vec<u8> {
        let mut random = hostile_images::Random(1);
        let picture = image::RgbImage::from_fn(width, height, |_, _| {
            image::Rgb(std::array::from_fn(|_| random.below(256) as u8))
        });
        written(picture.into())
    }

    fn written(picture: DynamicImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// Loads the file at `MODGUD_IMAGE`, and says how much memory that took.
    #[test]
    #[ignore = "needs a process of its own; the tests below start it"]
    fn load_one_file() {
        let path = PathBuf::from(std::env::var("MODGUD_IMAGE").unwrap());
        // No cache there, so nothing is read from one.
        let state_dir = path.with_extension("nowhere");
        let before = memory("VmRSS:");
        // Sets the highest value back to the present one.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let start = std::time::Instant::now();
        let result = match try_load(&path, &state_dir) {
            Ok(_) => "accepted".to_string(),
            Err(why) => format!("{why:?}"),
        };
        let time = start.elapsed();
        let took = memory("VmHWM:") - before;
        println!("took {took} KiB in {time:.1?}, {result}");
    }

    /// Loads each file in a new process, so that no memory that is left over
    /// from making it can hide what the load takes. Returns how many of them
    /// were accepted.
    fn measure(files: Vec<(&str, Make)>) -> usize {
        let machine = Machine::new(&format!("measure-{}", files.len()));
        let mut accepted = 0;
        for (name, make) in files {
            let file = make();
            let length = file.len() as u64;
            std::fs::write(machine.image(), &file).unwrap();
            let expected = sum(file);
            let image = machine.image().display().to_string();
            let said = alone(
                "wallpaper::tests::load_one_file",
                &[("MODGUD_IMAGE", &image)],
            );
            let line = said.lines().find(|line| line.starts_with("took "));
            let line = line.expect("a line from the test");
            println!(
                "{name}: file {} KiB, sum {:?} MiB, {line}",
                length / 1024,
                expected.as_ref().map(|sum| sum / MIB),
            );
            let took = line.split(' ').nth(1).unwrap().parse::<u64>().unwrap();
            accepted += usize::from(line.ends_with("accepted"));
            // A few megabytes of the process are not from the load. A refused
            // file is only read and copied.
            let most = expected.unwrap_or(2 * length);
            assert!(took * 1024 <= most + 8 * MIB, "{name}: {line}");
        }
        accepted
    }

    fn jpeg(width: u32, height: u32, components: u8) -> Vec<u8> {
        progressive_jpeg(width as u16, height as u16, components, 1)
    }

    /// Makes one file, when its turn comes.
    type Make = Box<dyn Fn() -> Vec<u8>>;

    /// For the numbers in `docs/ARCHITECTURE.md`. Run it under a memory limit:
    ///
    /// ```text
    /// systemd-run --user --scope -p MemoryMax=2G -p MemorySwapMax=0 \
    ///     cargo test --release --bin modgud -- --ignored --exact --nocapture \
    ///     wallpaper::tests::measure_the_memory
    /// ```
    #[test]
    #[ignore = "takes gigabytes of memory in total, and a release build"]
    fn measure_the_memory() {
        let mut files: Vec<(&str, Make)> = vec![
            ("JPEG, 8K", Box::new(|| jpeg(7680, 4320, 3))),
            ("PNG of noise, 8K", Box::new(|| noise_png(7680, 4320))),
            (
                "PNG with 16 bits, 8K",
                Box::new(|| written(DynamicImage::new_rgba16(7680, 4320))),
            ),
            (
                "PNG, three 4K monitors",
                Box::new(|| noise_png(11_520, 2160)),
            ),
        ];
        for (name, components) in [("JPEG, largest", 3), ("JPEG, four, largest", 4)] {
            let make = move || {
                let side = largest(|side| jpeg(side, side, components));
                println!("{name}: {side} x {side}");
                jpeg(side, side, components)
            };
            files.push((name, Box::new(make)));
        }
        let png = || {
            // The real file is a little larger than one without pixels.
            let side = largest(|side| png_header(side, side, 8)) - 20;
            println!("PNG, largest: about {side} x {side}");
            written(DynamicImage::new_rgba8(side, side))
        };
        files.push(("PNG, largest", Box::new(png)));
        let webp = || {
            let side = largest(|side| webp_with_alpha(side, 1));
            println!("WebP with alpha, largest: {side} x {side}");
            webp_with_alpha(side, 1)
        };
        files.push(("WebP with alpha, largest", Box::new(webp)));
        files.push(("JPEG from the review", Box::new(|| jpeg(13_000, 13_000, 3))));
        files.push(("JPEG, 7680 x 7680", Box::new(|| jpeg(7680, 7680, 3))));
        assert_eq!(measure(files), 8);
    }

    /// With smaller pictures, so that a filter or a decoder that changes cannot
    /// make the sum wrong without anybody noticing.
    #[test]
    fn no_load_takes_more_than_the_sum() {
        let files: Vec<(&str, Make)> = vec![
            ("JPEG", Box::new(|| jpeg(1200, 900, 4))),
            ("JPEG, scaled", Box::new(|| jpeg(4000, 400, 3))),
            ("PNG", Box::new(|| noise_png(800, 600))),
            ("PNG, scaled", Box::new(|| noise_png(4000, 400))),
            ("WebP with alpha", Box::new(|| webp_with_alpha(800, 1))),
        ];
        assert_eq!(measure(files), 5);
    }
}
