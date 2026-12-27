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
//! Every failure mode here — unreadable file, undecodable bytes, a decoded
//! image with a zero width or height — returns `None` and logs one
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
//! header stores a hash of (source path, mtime, size), recomputed from the
//! configured wallpaper's metadata every boot. A mismatch — a new wallpaper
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

/// Cache-format magic + version, the first 8 bytes of the cache file. Bump
/// the trailing digit if the header layout below ever changes — old files
/// then fail the magic check and re-decode, instead of being misread.
const CACHE_MAGIC: &[u8; 8] = b"MIDGAWG1";

/// Header layout: magic (8) + key hash (u64 LE) + width (u32 LE) + height
/// (u32 LE), then exactly `width * height * 4` RGBA bytes.
const CACHE_HEADER_LEN: usize = 24;

/// The longest side the cached wallpaper is downscaled to. `ContentFit::Cover`
/// crops/scales at render time anyway, so pixels beyond ~4K density never
/// reach the screen — downscaling once at cache-build time shrinks the cache
/// file, the boot-time read, and every subsequent GPU upload.
pub const MAX_DIMENSION: u32 = 3840;

/// The cache file's fixed name under `state_dir`.
const CACHE_FILE_NAME: &str = "wallpaper.rgba";

/// Loads and decodes the wallpaper at `path`, caching the decoded pixels
/// under `state_dir`. See the module doc comment for the fallback contract
/// (every failure degrades to `None`, logged, except a cache *write*
/// failure, which is silent) and why `Handle::from_rgba` specifically.
/// `named_by_config` says whether the config asked for `path`; see
/// [`is_worth_a_warning`].
pub fn load(path: &Path, state_dir: &Path, named_by_config: bool) -> Option<Handle> {
    // Metadata first, not the file contents: on a cache hit the source
    // image's bytes are never read at all — its (path, mtime, size) key is
    // all that's needed to know the cache is still current.
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) => {
            if is_worth_a_warning(&err, named_by_config) {
                eprintln!(
                    "modgud: wallpaper {} is not readable ({err}) — showing the plain background",
                    path.display()
                );
            }
            return None;
        }
    };

    let key = cache_key(path, &metadata);
    let cache_path = state_dir.join(CACHE_FILE_NAME);
    if let Some(key) = key {
        if let Ok(bytes) = std::fs::read(&cache_path) {
            if let Some((width, height, pixels)) = decode_cache(bytes, key) {
                return Some(Handle::from_rgba(width, height, pixels));
            }
        }
    }

    // The slow path: full decode, downscale to the cap, then remember the
    // result for next time.
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!(
                "modgud: wallpaper {} is not readable ({err}) — showing the plain background",
                path.display()
            );
            return None;
        }
    };

    let Some(image) = image::load_from_memory(&bytes).ok() else {
        eprintln!(
            "modgud: wallpaper {} could not be decoded as an image — showing the plain background",
            path.display()
        );
        return None;
    };

    let rgba = scale_to_cap(image, MAX_DIMENSION).into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        eprintln!(
            "modgud: wallpaper {} decoded to an empty image — showing the plain background",
            path.display()
        );
        return None;
    }
    let pixels = rgba.into_raw();

    if let Some(key) = key {
        write_cache(&cache_path, &encode_cache(key, width, height, &pixels));
    }

    Some(Handle::from_rgba(width, height, pixels))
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
) -> Pin<Box<dyn Future<Output = Option<Handle>> + Send>> {
    Box::pin(async move {
        on_a_thread("wallpaper", move || {
            load(&path, &state_dir, named_by_config)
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
    use std::io::Cursor;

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
}
