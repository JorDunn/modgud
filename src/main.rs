//! saola-greeter: a greetd frontend for the Saola desktop environment.
//!
//! # Stage 1: crate skeleton
//!
//! Stage 1 wired up the dependency set and module layout without a window:
//! `main` printed the crate version and exited non-zero.
//!
//! # Stage 2: the greetd backend (no UI)
//!
//! `backend.rs` and `greetd.rs` landed in full — the `Backend` trait,
//! `Step`, `Password`, and `GreetdBackend` — but `main.rs` stayed the Stage
//! 1 placeholder, so nothing in the non-test build constructed a
//! `GreetdBackend` yet. Two `#[allow(dead_code)]` module attributes stood
//! in for Stage 1's crate-level one.
//!
//! # Stage 3: window, wallpaper, clock, battery cluster
//!
//! This stage is the first real iced application. `boot()` now connects to
//! `$GREETD_SOCK` via `GreetdBackend::connect()` (Stage 2's own doc comment
//! names this exact call site), so Stage 2's two `#[allow(dead_code)]`
//! attributes are gone. Everything `Backend`/`GreetdBackend` expose is
//! reachable from `main` from here on.
//!
//! **What `boot()` does with a connect failure.** `GreetdBackend::connect`
//! can fail (no `$GREETD_SOCK`, nothing listening — the common case outside
//! a real greetd session, e.g. this crate's own `cargo test`/nested-niri
//! dev loop before `fake-greetd` is started). Stage 5's reveal machine is
//! the eventual consumer of a *successful* connect (PLAN.md's Architecture:
//! `Reveal` holds the `Arc<dyn Backend>`); this stage has nowhere to hand
//! one yet, so [`Greeter::backend`] just remembers the `Result` and `view`
//! renders the `Err` arm's message under the clock instead of leaving a
//! silent blank screen. **This is not an error state that exits**: per
//! `CLAUDE.md`'s exit-code invariant, `iced::exit()` is constructed in
//! exactly one place — Stage 5's `Starting` state, after `Step::Success` —
//! and this file has no such arm at all yet. A connect failure just sits on
//! screen until the process is killed, the same as every other exit path
//! this crate does not yet define.
//!
//! **The window.** A plain `iced::application`, not a session-lock or
//! layer-shell surface (PLAN.md's Architecture: "Plain iced 0.14 window,
//! fullscreened by a niri window rule"). `window::Settings.fullscreen` is
//! set here *in addition to* `contrib/niri-greeter.kdl`'s own
//! `open-fullscreen true` window rule — PLAN.md's "Risks and open
//! questions" flagged that the two might fight; nothing observed fighting
//! them in this stage (see this stage's handoff for the nested-niri
//! result), so both stay. `exit_on_close_request` is turned off
//! deliberately: iced's default (`true`) would let a stray
//! `WindowEvent::CloseRequested` end the run loop with `Ok(())`, which
//! `iced::Result`'s `Termination` impl turns into process **exit 0** — the
//! exact "looks like a clean handoff" outcome the exit-code invariant
//! exists to prevent, for a window that has no close button and no
//! legitimate reason to receive that event at all.
//!
//! **The wallpaper.** Decoded off the UI thread (`wallpaper::load_task`,
//! `Task::perform`ed from `boot`) and cached under `config.state_dir` — see
//! `wallpaper.rs`'s module doc comment for why `Handle::from_rgba`
//! specifically, and for the post-load warm-up burst
//! ([`WALLPAPER_WARMUP_FRAMES`]/[`WALLPAPER_WARMUP_INTERVAL`], ported from
//! saola-lockscreen's identical fix) that closes the gap between "the
//! texture finished uploading to the GPU" and "something actually asked
//! for a redraw".
//!
//! **Layering**, back to front: an unconditional ink container (the
//! wallpaper's fallback — if `self.wallpaper` is `None`, or the image
//! layer above it draws nothing, the ink shows through with no `if`/`else`
//! needed here), the wallpaper image when loaded (`ContentFit::Cover`),
//! the §7 "at rest" scrim (`ScrimKind::LockRest`), the centred clock/date
//! column (`modules::clock`) plus the backend-error message when present,
//! and the top-right battery cluster (`modules::battery`) with an empty
//! `Space` reserved for Stage 6's power buttons.
//!
//! # Stage 4: user discovery, avatars, state file
//!
//! `boot()` now also reads `state_file::read` synchronously (one small file,
//! not worth a `Task`) and kicks off `modules::users::discover` as a third
//! parallel `Task`, following the same "one `Task`, one message, one field"
//! shape `wallpaper`/`backend` already use. Neither `Greeter::users` nor
//! `Greeter::state` has a reader yet — Stage 5's reveal machine is the tile
//! view and the preselection logic, and Stage 7 wants `state` for the
//! session-failed banner — so both fields carry narrow `#[allow(dead_code)]`
//! attributes until then.

use std::sync::Arc;
use std::time::Duration;

use iced::widget::{column, container, image, row, stack, text, Space};
use iced::{window, Center, ContentFit, Element, Fill, Task};
use saola_theme::convert::{ui_font_regular, ColorExt};
use saola_theme::style::container::{scrim, ScrimKind};
use saola_theme::{style, to_iced_theme, Theme};

use backend::Backend;
use config::GreeterConfig;
use greetd::GreetdBackend;
use modules::battery::Battery;
use modules::clock::Clock;
use modules::users::Roster;

mod backend;
mod config;
mod greetd;
mod modules;
mod state_file;
mod wallpaper;

/// The scripted greetd server (`src/bin/fake-greetd.rs`). Compiled into this
/// binary **only under `cfg(test)`** so `greetd.rs`'s tests can drive a real
/// socket conversation, and so the shipped greeter carries no scripted-auth
/// code at all. The `fake-greetd` binary pulls the same file in with
/// `#[path = "../fake_server.rs"]`.
#[cfg(test)]
mod fake_server;

/// How many post-load redraw ticks `Message::WallpaperLoaded` arms, and how
/// far apart they fire — ported from saola-lockscreen's identical fix (see
/// its `main.rs` module doc comment's "warm-up ticks" section for the full
/// `iced_wgpu` investigation this is based on). Ten ticks 100ms apart is
/// deliberately generous: the GPU upload itself takes milliseconds, and the
/// subscription that arms these disarms itself once the counter runs out
/// (`Greeter::subscription`), so an at-rest surface still wakes only once a
/// minute (the clock's own tick) once the burst is spent.
const WALLPAPER_WARMUP_FRAMES: u8 = 10;
const WALLPAPER_WARMUP_INTERVAL: Duration = Duration::from_millis(100);

fn main() -> iced::Result {
    iced::application(Greeter::boot, Greeter::update, Greeter::view)
        .theme(Greeter::theme)
        .subscription(Greeter::subscription)
        .window(window::Settings {
            fullscreen: true,
            decorations: false,
            // See this file's module doc comment: the sole `exit(0)` arm
            // belongs to Stage 5's reveal machine. A stray close request
            // must never let iced's default handling end the run loop with
            // `Ok(())`, which becomes process exit 0.
            exit_on_close_request: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: "saola-greeter".to_string(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}

/// The greeter's whole state. Grows across the remaining stages toward
/// PLAN.md's Architecture `struct Greeter` (adding `power`, `keyboard`,
/// `users`, `sessions`, `reveal`, `state_file`); this stage adds the
/// window/visuals fields plus the connected backend.
struct Greeter {
    /// The design-system theme, built once at boot (`Theme::saola()`, no
    /// `colors {}` override support yet) and bridged to `iced::Theme` by
    /// [`Greeter::theme`] on every render.
    theme: Theme,
    /// Read once in `boot`, never re-read (Architecture: no live reload).
    /// `wallpaper`/`state_dir` are consumed at boot to build the wallpaper
    /// task before this field is even set — the remaining knobs
    /// (`hide_users`, `failure_delay`, `session_command`, `show_sessions`)
    /// have no consumer yet; Stages 4, 5, and 7 are the ones that add one.
    #[allow(dead_code)] // Stages 4/5/7: users, reveal machine, and sessions
    config: GreeterConfig,
    /// The §7 wallpaper ground. `None` until `Message::WallpaperLoaded`
    /// delivers a handle (or forever, on any decode failure) — either way,
    /// `None` means "draw ink instead", the same fallback for every case
    /// (see `wallpaper.rs`'s doc comment).
    wallpaper: Option<image::Handle>,
    /// Redraw ticks left in the post-load warm-up burst. Zero — the steady
    /// state — means the warm-up subscription is not armed at all.
    wallpaper_warmup: u8,
    /// The centred clock + date module. Stateless (see that module's doc
    /// comment) — kept as a field only for the same module-uniformity
    /// reason saola-panel keeps its own empty `Clock` field.
    clock: Clock,
    /// The top-right battery readout. Unlike `Clock`, this one caches a
    /// D-Bus snapshot (`modules::battery::Battery::view` must never touch
    /// D-Bus itself).
    battery: Battery,
    /// `None` until `GreetdBackend::connect`'s `Task` resolves. `Ok` is
    /// consumed by Stage 5's reveal state machine — nothing in this stage
    /// calls any `Backend` method — so today `view` only reads the `Err`
    /// arm, to surface a connect failure instead of a silent blank screen.
    /// See this file's module doc comment for why that is not an exit
    /// path.
    backend: Option<Result<Arc<dyn Backend>, String>>,
    /// The §7 tile roster. Starts empty (`Idle` needs no roster per this
    /// stage's PLAN.md note) and is replaced wholesale when
    /// `Message::UsersLoaded` delivers `modules::users::discover`'s result —
    /// there is no partial-update path, the same "one Task, one message,
    /// one field" shape `wallpaper`/`backend` already use. Nothing reads it
    /// yet; Stage 5's tile view is the first consumer.
    #[allow(dead_code)] // Stage 5: reveal machine renders tiles from this
    users: Roster,
    /// `state_file::read`'s result — `last-user`/`last-session`/
    /// `last-session-started-at` from the previous boot, or every field
    /// `None` on a fresh install (see `state_file.rs`'s resilience rules).
    /// Read exactly once, here; nothing writes it back until Stage 7's
    /// `Effect::RecordStart`. Nothing reads this field yet either — Stage
    /// 5 wants `last_user` for tile preselection and Stage 7 wants
    /// `last_session`/`last_session_started_at` for the session-failed
    /// banner.
    #[allow(dead_code)] // Stages 5/7: preselection and session-failed banner
    state: state_file::State,
}

impl Greeter {
    /// Boot. Connects to greetd and starts the wallpaper decode as two
    /// parallel `Task`s rather than blocking on either — see this file's
    /// module doc comment for why a connect failure is not fatal to
    /// startup, and `wallpaper.rs`'s doc comment for why the decode must
    /// not run synchronously here either (the same "don't block the first
    /// frame" reasoning saola-lockscreen's Stage 7 H-1 fix documents in
    /// detail for its own boot-time wallpaper decode).
    fn boot() -> (Self, Task<Message>) {
        let config = GreeterConfig::load();

        // Read once, synchronously: this is one small file under
        // `state_dir` (or none at all on a fresh install), not the kind of
        // I/O worth a `Task` the way the wallpaper decode and the greetd
        // connect are — see `state_file.rs`'s module doc comment.
        let state = state_file::read(&config.state_dir);

        let wallpaper_task = Task::perform(
            wallpaper::load_task(config.wallpaper.clone(), config.state_dir.clone()),
            Message::WallpaperLoaded,
        );

        // `GreetdBackend::connect` is `async` and reads `$GREETD_SOCK`
        // itself (`greetd.rs`'s own doc comment names this exact call
        // site as Stage 3's job). The successful arm is boxed into
        // `Arc<dyn Backend>` here — the one place in the crate that
        // erases `GreetdBackend`'s concrete type — matching PLAN.md's
        // Architecture (`struct Greeter { backend: Arc<dyn Backend>, .. }`).
        let backend_task = Task::perform(GreetdBackend::connect(), |result| {
            Message::BackendConnected(result.map(|backend| Arc::new(backend) as Arc<dyn Backend>))
        });

        // `modules::users::discover` takes `&GreeterConfig` (see that
        // function's doc comment) but this `Task`'s future must be
        // `'static` — it outlives `boot`'s own stack frame — so a clone is
        // moved into the async block and borrowed from inside it, rather
        // than trying to borrow `config` itself across the `await`.
        let users_config = config.clone();
        let users_task = Task::perform(
            async move { modules::users::discover(&users_config).await },
            Message::UsersLoaded,
        );

        let greeter = Greeter {
            theme: Theme::saola(),
            config,
            wallpaper: None,
            wallpaper_warmup: 0,
            clock: Clock,
            battery: Battery::default(),
            backend: None,
            users: Roster { users: Vec::new() },
            state,
        };

        (
            greeter,
            Task::batch([wallpaper_task, backend_task, users_task]),
        )
    }

    /// Bridges `saola_tokens::Theme` into the `iced::Theme` the renderer
    /// wants (`to_iced_theme`'s own doc comment covers the palette
    /// mapping). Kept on `Greeter` rather than read fresh here because a
    /// future `colors {}` config override (mirroring the panel's) would
    /// need to apply to a theme built once at boot, not a fresh default
    /// every render.
    fn theme(&self) -> iced::Theme {
        to_iced_theme(&self.theme)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            // The clock carries no state (see `modules::clock`'s doc
            // comment) — `Tick` exists only to wake the runtime so `view`
            // re-reads `Local::now()` on its next render.
            Message::Clock(modules::clock::Message::Tick) => Task::none(),

            // The battery module's D-Bus worker pushed a fresh snapshot.
            Message::Battery(modules::battery::Message::Updated(battery)) => {
                self.battery = battery;
                Task::none()
            }

            // The wallpaper decode resolved, off the UI thread. `None`
            // means "nothing configured" or "failed to decode" — both draw
            // ink, per the fallback contract `wallpaper.rs` documents.
            Message::WallpaperLoaded(handle) => {
                // Arm the warm-up burst only when there is actually a
                // texture to upload — a `None` wallpaper stays ink forever,
                // so extra frames would be pure waste.
                self.wallpaper_warmup = if handle.is_some() {
                    WALLPAPER_WARMUP_FRAMES
                } else {
                    0
                };
                self.wallpaper = handle;
                Task::none()
            }

            // A warm-up tick. Like the clock's `Tick`, arriving is its
            // whole job — the redraw it causes is what lets the async GPU
            // upload's result reach the screen. This arm only counts the
            // burst down so `subscription` disarms the timer.
            Message::WallpaperWarmed => {
                self.wallpaper_warmup = self.wallpaper_warmup.saturating_sub(1);
                Task::none()
            }

            // See this file's module doc comment: the `Ok` arm is not
            // consumed anywhere yet (Stage 5's job); `view` reads the `Err`
            // arm to show a connect failure instead of a silent screen.
            Message::BackendConnected(result) => {
                self.backend = Some(result);
                Task::none()
            }

            // `modules::users::discover`'s `Task` resolved. No partial
            // update — the whole roster is replaced, same shape as
            // `WallpaperLoaded`/`BackendConnected`. Nothing reads
            // `self.users` yet (Stage 5's job); see that field's doc
            // comment.
            Message::UsersLoaded(roster) => {
                self.users = roster;
                Task::none()
            }
        }
    }

    /// Back to front: ink (the wallpaper's fallback and the base layer
    /// regardless), the wallpaper image when loaded, the §7 at-rest scrim,
    /// the centred clock/date column (plus a connect-failure message, if
    /// any), and the top-right battery cluster. See this file's module doc
    /// comment for the full layering rationale.
    fn view(&self) -> Element<'_, Message> {
        let ink = container(Space::new().width(Fill).height(Fill))
            .width(Fill)
            .height(Fill)
            .style(style::container::ink_surface(&self.theme));

        let mut content = column![self.clock.view(&self.theme).map(Message::Clock)]
            .align_x(Center)
            .spacing(self.theme.sizes.popover_padding);

        // A connect failure has nowhere else to go yet (Stage 5 owns the
        // real prompt/message surface) — surfaced here so `$GREETD_SOCK`
        // being unset or unreachable doesn't look like a hung, blank
        // screen during this stage's nested-niri testing.
        if let Some(Err(failure)) = &self.backend {
            content = content.push(
                text(failure.clone())
                    .font(ui_font_regular(&self.theme))
                    .size(self.theme.typography.size.secondary)
                    .color(self.theme.on_ink.secondary.into_iced()),
            );
        }

        let centred = container(content)
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill);

        let mut layers = stack![ink];
        if let Some(wallpaper) = &self.wallpaper {
            layers = layers.push(
                image(wallpaper.clone())
                    .width(Fill)
                    .height(Fill)
                    .content_fit(ContentFit::Cover),
            );
        }
        // §7's "at rest" scrim sits over the wallpaper unconditionally in
        // this stage — there is no reveal machine yet to switch it to
        // `LockAwake` (Stage 5's job).
        layers = layers.push(
            container(Space::new().width(Fill).height(Fill))
                .width(Fill)
                .height(Fill)
                .style(scrim(&self.theme, ScrimKind::LockRest)),
        );
        layers = layers.push(centred);

        // The top-right battery + power cluster. `Space::new()` is the
        // empty slot Stage 6's power buttons fill; an empty `row` entry
        // costs nothing to render and keeps the cluster's shape stable
        // once those buttons land.
        let cluster = row![
            self.battery.view(&self.theme).map(Message::Battery),
            Space::new(),
        ]
        .align_y(Center)
        .spacing(self.theme.sizes.lock_stack_gap);
        layers = layers.push(
            container(cluster)
                .width(Fill)
                .height(Fill)
                .align_right(Fill)
                .align_top(Fill)
                .padding(self.theme.sizes.popover_padding),
        );

        layers.into()
    }

    /// Three things, always: the clock's minute-aligned tick, the
    /// battery's D-Bus feed, and — only while the warm-up burst is armed —
    /// the post-wallpaper-load redraw ticks. No input listener yet (Stage
    /// 5's reveal machine adds the click/keypress wake-up).
    fn subscription(&self) -> iced::Subscription<Message> {
        let warmup = if self.wallpaper_warmup > 0 {
            iced::time::every(WALLPAPER_WARMUP_INTERVAL).map(|_instant| Message::WallpaperWarmed)
        } else {
            iced::Subscription::none()
        };
        iced::Subscription::batch([
            self.clock.subscription().map(Message::Clock),
            self.battery.subscription().map(Message::Battery),
            warmup,
        ])
    }
}

/// The greeter's top-level message enum. `Debug` is **hand-written** rather
/// than derived: `Password` does not exist as a `Message` payload until
/// Stage 5, but the habit starts here so a later variant carrying one
/// cannot silently gain a derived, unredacted `Debug` by accident (the same
/// reasoning saola-lockscreen's `Message` and this crate's own
/// `backend::Password` give for their hand-written impls). Nothing carried
/// by any variant below is a secret today: `WallpaperLoaded` only ever
/// carries image data (and `image::Handle` doesn't derive `Debug` in iced
/// 0.14 regardless — see saola-lockscreen's `main.rs` for that compile-time
/// detail), and `BackendConnected`'s `Err` arm is greetd's own already
/// user-readable wording (`greetd.rs`'s `NOT_CONNECTED`/`TRANSPORT_FAILED`
/// constants, or a `std::io::Error`'s message — never anything the user
/// typed).
enum Message {
    Clock(modules::clock::Message),
    Battery(modules::battery::Message),
    /// `wallpaper::load_task`'s future resolved, off the UI thread. `None`
    /// means "nothing configured" or "failed to decode".
    WallpaperLoaded(Option<image::Handle>),
    /// A post-load warm-up tick (see [`WALLPAPER_WARMUP_FRAMES`]). Carries
    /// nothing — arriving is its whole job.
    WallpaperWarmed,
    /// `GreetdBackend::connect`'s `Task` resolved. `Ok`'s `Arc<dyn Backend>`
    /// has no `Debug` impl (the trait doesn't require one — see
    /// `backend.rs`'s doc comment on why methods are boxed futures, not
    /// `async fn`, for `dyn`-compatibility), which is exactly why this
    /// enum's `Debug` is hand-written instead of derived.
    BackendConnected(Result<Arc<dyn Backend>, String>),
    /// `modules::users::discover`'s `Task` resolved. `Roster`'s own `Debug`
    /// is hand-written too (names only, no avatar pixel data) — see
    /// `modules/users.rs`'s doc comment on why `Avatar` has no `Debug` at
    /// all.
    UsersLoaded(Roster),
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Message::Clock(message) => write!(f, "Clock({message:?})"),
            Message::Battery(message) => write!(f, "Battery({message:?})"),
            Message::WallpaperLoaded(handle) => write!(
                f,
                "WallpaperLoaded({})",
                if handle.is_some() { "Some(..)" } else { "None" }
            ),
            Message::WallpaperWarmed => f.write_str("WallpaperWarmed"),
            Message::BackendConnected(Ok(_)) => f.write_str("BackendConnected(Ok(..))"),
            Message::BackendConnected(Err(err)) => write!(f, "BackendConnected(Err({err:?}))"),
            Message::UsersLoaded(roster) => write!(f, "UsersLoaded({roster:?})"),
        }
    }
}
