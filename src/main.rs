//! modgud: a greetd frontend for the Midgard desktop environment.
//!
//! This file is the iced application: it owns the window, starts the
//! background tasks, layers the view, and turns the reveal machine's `Effect`s
//! into work. `docs/ARCHITECTURE.md` describes the whole app.
//!
//! # Connecting to greetd
//!
//! **What `boot()` does with a connect failure.** `GreetdBackend::connect` can
//! fail (no `$GREETD_SOCK`, nothing listening — the common case outside a real
//! greetd session, e.g. this crate's own `cargo test`/nested-niri dev loop
//! before `fake-greetd` is started). [`Greeter::backend`] remembers the
//! `Result`; `view` renders the `Err` arm's message under the clock instead of
//! leaving a silent blank screen, and any `Backend` call attempted without one
//! answers the reveal machine with `Step::Unavailable`. **This is not an error
//! state that exits**: per `CLAUDE.md`'s exit-code invariant, `iced::exit()`
//! is constructed in exactly one place — the `Effect::Exit` arm of
//! [`Greeter::apply`], which the machine reaches only from `Starting` after
//! `Step::Success`. A connect failure just sits on screen until the process is
//! killed.
//!
//! # The window and what it draws
//!
//! **The window.** A plain `iced::application`, not a session-lock or
//! layer-shell surface (`docs/ARCHITECTURE.md`, "Decisions", Window row).
//! `window::Settings.fullscreen` is set here *in addition to*
//! `contrib/niri-greeter.kdl`'s own `open-fullscreen true` window rule. The
//! two could have fought, but a nested-niri run showed no conflict, so both
//! stay. `exit_on_close_request` is turned off deliberately: iced's default
//! (`true`) would let a stray `WindowEvent::CloseRequested` end the run loop
//! with `Ok(())` for no reason this crate asked for — exactly the shape
//! [`HANDED_OFF`] and [`exit_code`] exist to catch (docs/REVIEW-v0.1.md H-1) —
//! for a window that has no close button and no legitimate reason to receive
//! that event at all.
//!
//! **The wallpaper.** Decoded off the UI thread (`wallpaper::load_task`,
//! `Task::perform`ed from `boot`) and cached under `config.state_dir` — see
//! `wallpaper.rs`'s module doc comment for why `Handle::from_rgba`
//! specifically, and for the post-load warm-up burst
//! ([`WALLPAPER_WARMUP_INTERVAL`], ported from saola-lockscreen's identical
//! fix) that closes the gap between "the texture finished uploading to the
//! GPU" and "something actually asked for a redraw".
//!
//! Over it comes the wallpaper of the selected user. After every message that
//! can change the selection, `Greeter::follow_selection` asks the reveal
//! machine who is selected and tells `backdrop.rs`, which decides what to load
//! and what to draw. `user_wallpaper.rs` reads the file.
//!
//! **Layering**, back to front: an unconditional container in the theme's
//! plain background color (the wallpaper's fallback — if there is no image, or
//! the image layer above it draws nothing, the color shows through
//! with no `if`/`else` needed here), the wallpaper ([`Backdrop::view`]), the §7
//! lock/greeter scrim (`ScrimKind::LockRest` at rest, `LockAwake` once the
//! reveal machine is awake), the band at the top edge that keeps the power icons
//! visible (`widget::top_scrim`), the centred clock/date column (`modules::clock`)
//! plus the reveal surface and the backend-error message when present, and the
//! top-right cluster: the battery (`modules::battery`) and the power buttons
//! (`Reveal::power_view`), with the power error (`Reveal::power_error_view`)
//! under them.
//!
//! # Users and saved state
//!
//! `boot()` reads `state_file::read` synchronously (one small file, not worth
//! a `Task`) and starts `modules::users::discover` as a parallel `Task`,
//! following the same "one `Task`, one message, one field" shape
//! `wallpaper`/`backend` use.
//!
//! # The reveal machine, and the one exit
//!
//! `Greeter::reveal` holds the whole login flow. The roster and the state
//! file's contents live *inside* that struct: `Reveal::update`'s signature is
//! binding — `(&mut self, Message, Instant) -> Effect` — so everything a
//! transition needs has to be reachable from `self`.
//!
//! **The effect boundary.** `modules::reveal` decides; this file acts.
//! [`Greeter::apply`] is the only translation site, and its
//! `Effect::Exit` arm is the only `iced::exit()` in the crate —
//! `grep -n 'iced::exit' src/` should return exactly one line, forever. See
//! that arm's comment and `modules::reveal`'s doc comment for the whole
//! argument; the machine cannot reach iced's exit at all, by construction.
//!
//! **The message loop.** Every `Backend` call is a `Task::perform` whose
//! output comes back as `Message::Reveal(reveal::Message::Step(..))`, so
//! greetd's replies re-enter the machine through exactly one door. A call
//! made with no connected backend answers with the same
//! `Step::Unavailable(greetd::NOT_CONNECTED)` a dead socket would produce,
//! rather than silently doing nothing.
//!
//! # Power controls, caps-lock and layout indicators
//!
//! `Reveal::power_view` and `Greeter::keyboard` share one property that sets
//! them apart from the rest of the screen: **they render regardless of
//! `Reveal::is_awake`**, in `Greeter::view`, right alongside `self.reveal
//! .view(..)`'s awake-gated call rather than inside it — see `modules::
//! reveal`'s doc comment ("The power cluster ignores this machine's own
//! state") and `modules::keyboard::Keyboard::view`'s doc comment for why.
//!
//! `Effect::Power` is the one `reveal::Effect` variant that calls a service
//! but does **not** go through [`Greeter::converse`] — it has nothing to do
//! with greetd, and `modules::power::execute` already carries its own `Result`
//! rather than needing the "no backend connected" fallback `converse` exists
//! for.
//!
//! The caps-lock heuristic reads a **second**, independent
//! `iced::event::listen_with` call in `Greeter::subscription`, mapped to
//! `Message::Keyboard` — not a widened `reveal::Message`. `modules::
//! reveal::event_to_message` (the listener `input` already subscribes)
//! deliberately drops every key's content (its
//! `the_wake_message_carries_no_key_content` test), so a second listener was
//! the only way to get the actual key without weakening that guarantee. See
//! `modules::keyboard`'s doc comment for the redaction that follows from
//! reading every keystroke, including the ones typed into the password field.
//!
//! # The "Starting niri…" handoff
//!
//! [`Greeter::apply`]'s `Effect::Start` arm writes `state.toml` (via the free
//! function [`record_start`]) *before* calling `Backend::start_session`, so a
//! start that never completes still leaves the timestamp the next boot's
//! session-failed banner reads. Session discovery and selection, the `env`
//! passed along (`XDG_SESSION_TYPE`/`XDG_CURRENT_DESKTOP`), and the dedicated
//! `Title` "Starting niri…" view all live inside `modules::session` and
//! `modules::reveal`.

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iced::alignment::Horizontal::Right;
use iced::widget::{column, container, image, row, stack, Space};
use iced::{padding, window, Center, Element, Fill, Task};
use midgard::style::container::{scrim, ScrimKind};
use midgard::theme::{TypeRole, BEHAVIOUR};
use midgard::widget::text::error as error_text;
use midgard::{style, to_iced_theme, widget, Chrome, Theme};

use backdrop::{Backdrop, Errand};
use backend::{Backend, Step, StepFuture};
use config::GreeterConfig;
use greetd::GreetdBackend;
use modules::battery::Battery;
use modules::clock::Clock;
use modules::keyboard::Keyboard;
use modules::reveal::{Effect, RequestId, Reveal};
use modules::users::{Discovered, Roster};
use picture_loads::PictureLoads;
use user_wallpaper::Progress;

mod backdrop;
mod backend;
mod config;
mod file_threads;
mod greetd;
#[cfg(test)]
mod hostile_images;
mod image_sieve;
mod modules;
mod picture_loads;
mod state_file;
mod system_theme;
mod user_wallpaper;
mod vp8l;
mod wallpaper;

/// Draws every screen without a display, to test what a theme can do to it.
#[cfg(test)]
mod screen_tests;

/// The scripted greetd server (`src/bin/fake-greetd.rs`). Compiled into this
/// binary **only under `cfg(test)`** so `greetd.rs`'s tests can drive a real
/// socket conversation, and so the shipped greeter carries no scripted-auth
/// code at all. The `fake-greetd` binary pulls the same file in with
/// `#[path = "../fake_server.rs"]`.
#[cfg(test)]
mod fake_server;

/// How far apart the redraws after a new wallpaper are — ported from
/// saola-lockscreen's identical fix (see its `main.rs` module doc comment's
/// "warm-up ticks" section for the full `iced_wgpu` investigation this is based
/// on). [`Backdrop`] counts them, and the subscription that arms these disarms
/// itself once it has had enough (`Greeter::subscription`), so an at-rest
/// surface still wakes only once a minute (the clock's own tick).
const WALLPAPER_WARMUP_INTERVAL: Duration = Duration::from_millis(100);

/// Set in exactly **one** place — [`Greeter::apply`]'s `Effect::Exit` arm,
/// immediately before the crate's only `iced::exit()` call — and read in
/// exactly one place, [`main`]. This is a *guard* on exit 0, never a
/// producer of it.
///
/// # Why this exists (docs/REVIEW-v0.1.md H-1)
///
/// `CLAUDE.md`'s exit-code invariant is a claim about this crate's *state
/// machine*: `Effect::Exit` has exactly one producer, `Starting` after
/// `Step::Success`. It is not, on its own, a claim about the *process*.
/// `iced_winit` discards the `Result<(), EventLoopError>` winit's own run
/// loop returns (`iced_winit-0.14.0/src/lib.rs:449-453`), so a Wayland-level
/// failure with nothing to do with this crate — niri (the greeter's own
/// compositor) crashing, or the Wayland connection breaking — makes
/// `.run()` return `Ok(())` with **no** `Effect::Exit` ever having fired.
/// Before this flag, that `Ok(())` became process exit 0: a login surface
/// reporting a clean handoff that never happened.
///
/// A grep for this flag's single `.store` call site must always turn up
/// exactly one hit outside doc comments — the same one-producer property
/// `iced::exit` itself has.
static HANDED_OFF: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    user_wallpaper::silence_decoder_panics();
    let result = iced::application(Greeter::boot, Greeter::update, Greeter::view)
        .theme(Greeter::theme)
        .subscription(Greeter::subscription)
        .window(window::Settings {
            fullscreen: true,
            decorations: false,
            // See this file's module doc comment: the sole `exit(0)` arm
            // belongs to the reveal machine. A stray close request must never
            // let iced's default handling end the run loop with `Ok(())`,
            // which becomes process exit 0.
            exit_on_close_request: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: "io.nodetwo.Midgard.Greeter".to_string(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run();

    let code = exit_code(result, HANDED_OFF.load(Ordering::SeqCst));
    // Not part of the exit code, and the same for every code: the shell that
    // started Modgud tells niri to quit whatever the code is. This does it when
    // a thread may keep the process, and with it the shell.
    file_threads::tell_niri_if_needed();
    code
}

/// Turns iced's own `Result` plus [`HANDED_OFF`] into this process's exit
/// code. Split out of [`main`] so H-1's fix — "`Ok(())` alone is no longer
/// enough to earn exit 0" — is a plain function a test can call without
/// opening a window.
fn exit_code(result: iced::Result, handed_off: bool) -> ExitCode {
    match (result, handed_off) {
        (Ok(()), true) => ExitCode::SUCCESS,
        // `Ok(())` without a handoff is iced/winit ending the run loop for a
        // reason this crate never asked for (docs/REVIEW-v0.1.md H-1) — the
        // Wayland connection broke, or niri itself went away. Exit 0 must
        // never be reachable this way.
        (Ok(()), false) => {
            eprintln!("modgud: exited without completing a login handoff");
            ExitCode::from(3)
        }
        (Err(err), _) => {
            eprintln!("modgud: {err}");
            ExitCode::from(1)
        }
    }
}

/// The greeter's whole state (`docs/ARCHITECTURE.md`, "App shape"): the
/// window's visuals, the connected backend, and the reveal machine, which owns
/// the users, the sessions and the saved state itself.
struct Greeter {
    /// The design-system theme, built once at boot and bridged to
    /// `iced::Theme` by [`Greeter::theme`] on every render. The machine's
    /// selected theme and mode, or Index in light mode when none is set; see
    /// `system_theme.rs`.
    theme: Theme,
    /// Read once in `boot`, never re-read (`docs/ARCHITECTURE.md`,
    /// "Decisions", Config row). `wallpaper`/`state_dir` are consumed at boot
    /// to build the wallpaper task before this field is even set;
    /// `hide_users`, `failure_delay`, `session_command` and `show_sessions`
    /// are consumed inside `modules::reveal::Reveal::new`. This field itself
    /// is read in `Greeter::apply`'s `Effect::Start` arm — `state_dir` is
    /// where `record_start` writes.
    config: GreeterConfig,
    /// Says for each picture whether it may be loaded now. The threads that
    /// load have their own handles to it.
    loads: PictureLoads,
    /// The §7 wallpaper ground: which picture shows, and the fade between
    /// two. The machine's own arrives with `Message::WallpaperLoaded`, a
    /// user's with `Message::UserWallpaperLoaded`; with neither, the plain
    /// background shows.
    backdrop: Backdrop,
    /// The centred clock + date module. Stateless (see that module's doc
    /// comment) — kept as a field only for the same module-uniformity
    /// reason saola-panel keeps its own empty `Clock` field.
    clock: Clock,
    /// The top-right battery readout. Unlike `Clock`, this one caches a
    /// D-Bus snapshot (`modules::battery::Battery::view` must never touch
    /// D-Bus itself).
    battery: Battery,
    /// `None` until `GreetdBackend::connect`'s `Task` resolves. `Ok` is
    /// what [`Greeter::converse`] runs every greetd round trip against;
    /// `Err` is rendered under the clock, *and* answers any attempted call
    /// with `Step::Unavailable`. See this file's module doc comment for why
    /// a connect failure is not an exit path.
    backend: Option<Result<Arc<dyn Backend>, String>>,
    /// The reveal state machine — tiles, the greetd conversation, and the
    /// one edge that ends this process (see `modules::reveal`'s doc
    /// comment). It owns the roster and the state file's contents because
    /// `Reveal::update`'s signature is binding (`(&mut self, Message,
    /// Instant) -> Effect`), so everything a transition needs has to be
    /// reachable from `self`.
    reveal: Reveal,
    /// The caps-lock guess and the XKB layout name. See `modules::keyboard`'s
    /// doc comment for why this reads every keypress through its **own**
    /// listener (below, in [`Greeter::subscription`]) rather than widening
    /// `reveal::Message`.
    keyboard: Keyboard,
}

impl Greeter {
    /// Boot. Connects to greetd and starts the wallpaper decode as two
    /// parallel `Task`s rather than blocking on either — see this file's
    /// module doc comment for why a connect failure is not fatal to startup,
    /// and `wallpaper.rs`'s doc comment for why the decode must not run
    /// synchronously here either (the same "don't block the first frame"
    /// reasoning saola-lockscreen's own H-1 fix documents in detail for its
    /// own boot-time wallpaper decode).
    fn boot() -> (Self, Task<Message>) {
        let config = GreeterConfig::load();

        // Read once, synchronously: this is one small file under
        // `state_dir` (or none at all on a fresh install), not the kind of
        // I/O worth a `Task` the way the wallpaper decode and the greetd
        // connect are — see `state_file.rs`'s module doc comment.
        let state = state_file::read(&config.state_dir);

        let loads = PictureLoads::new(&config.state_dir);

        let wallpaper_task = Task::perform(
            wallpaper::load_task(
                config.wallpaper.clone(),
                config.state_dir.clone(),
                config.wallpaper_named,
                loads.clone(),
            ),
            Message::WallpaperLoaded,
        );

        // `GreetdBackend::connect` is `async` and reads `$GREETD_SOCK` itself.
        // The successful arm is boxed into `Arc<dyn Backend>` here — the one
        // place in the crate that erases `GreetdBackend`'s concrete type
        // (`docs/ARCHITECTURE.md`, "App shape").
        let backend_task = Task::perform(GreetdBackend::connect(), |result| {
            Message::BackendConnected(result.map(|backend| Arc::new(backend) as Arc<dyn Backend>))
        });

        // The list of users first, then one message for each profile picture
        // (`modules::users::discover`). The stream outlives `boot`'s own stack
        // frame, so it gets its own copy of the config.
        let users_task = Task::run(
            modules::users::discover(config.clone(), loads.clone()),
            |step| match step {
                Discovered::Listed(roster) => Message::UsersLoaded(roster),
                Discovered::Picture(name, picture) => Message::PictureLoaded(name, picture),
            },
        );

        // Two clocks, deliberately: `Instant` for every timeout in the
        // reveal machine (immune to the wall clock jumping) and Unix
        // seconds for the session-failed window, which compares against a
        // timestamp written by a *previous* process. A clock this side of
        // 1970 is not worth an error path — it just reads as "no recent
        // session".
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let reveal = Reveal::new(&config, &state, Instant::now(), now_unix);

        // The keyboard-layout snapshot, same "one-shot Task, one message"
        // shape as `users_task` above — see `modules::keyboard::
        // fetch_layouts`'s doc comment for why this is a separate call
        // from the event stream `Greeter::subscription` also runs.
        let layouts_task = Task::perform(modules::keyboard::fetch_layouts(), |layouts| {
            Message::Keyboard(modules::keyboard::Message::LayoutsLoaded(layouts))
        });

        let greeter = Greeter {
            theme: system_theme::load(),
            config,
            loads,
            backdrop: Backdrop::new(Instant::now()),
            clock: Clock,
            battery: Battery::default(),
            backend: None,
            reveal,
            keyboard: Keyboard::default(),
        };

        (
            greeter,
            Task::batch([wallpaper_task, backend_task, users_task, layouts_task]),
        )
    }

    /// Bridges the Midgard `Theme` into the `iced::Theme` the renderer
    /// wants (`to_iced_theme`'s own doc comment covers the palette
    /// mapping). Kept on `Greeter` rather than read fresh here because the
    /// theme comes from the system's files, which are read once at boot.
    fn theme(&self) -> iced::Theme {
        to_iced_theme(&self.theme, Chrome::Shell)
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
            // the plain background, per the fallback contract `wallpaper.rs`
            // documents.
            Message::WallpaperLoaded(handle) => {
                self.backdrop.machine_loaded(handle);
                Task::none()
            }

            // The wallpaper of a selected user, or why it is not used. By now
            // somebody else may be selected; the backdrop sorts that out.
            Message::UserWallpaperLoaded(uid, loaded) => {
                let now = Instant::now();
                let errand = self.backdrop.loaded(uid, loaded, &self.theme, now);
                self.run(errand)
            }

            Message::UserWallpaperOverdue(uid) => {
                let errand = self.backdrop.overdue(uid, &self.theme, Instant::now());
                self.run(errand)
            }

            Message::WallpaperAwaited => {
                let errand = self.backdrop.waited(&self.theme, Instant::now());
                self.run(errand)
            }

            Message::WallpaperUploaded(id) => {
                self.backdrop.uploaded(id, &self.theme, Instant::now());
                Task::none()
            }

            // A warm-up tick. Like the clock's `Tick`, arriving is most of
            // its job — the redraw it causes is what lets the async GPU
            // upload's result reach the screen.
            Message::WallpaperWarmed => {
                self.backdrop.warmed(&self.theme, Instant::now());
                Task::none()
            }

            Message::WallpaperFaded => {
                self.backdrop.advance(&self.theme, Instant::now());
                Task::none()
            }

            // See this file's module doc comment: `Ok` is what
            // `converse` runs round trips against, `Err` is rendered under
            // the clock and answers calls with `Step::Unavailable`.
            Message::BackendConnected(result) => {
                self.backend = Some(result);
                Task::none()
            }

            // `modules::users::discover` has the list. No partial
            // update — the whole roster is replaced, same shape as
            // `WallpaperLoaded`/`BackendConnected`.
            Message::UsersLoaded(roster) => {
                self.reveal.set_users(roster);
                self.follow_selection()
            }

            // One profile picture, some time after the list.
            Message::PictureLoaded(name, picture) => {
                self.reveal.set_picture(&name, picture);
                Task::none()
            }

            // The caps-lock heuristic and the layout name. `Keyboard::
            // update` is synchronous and has nothing of its own to hand
            // back — see `modules::keyboard`'s doc comment for why this
            // message type exists separately from `reveal::Message` at
            // all.
            Message::Keyboard(message) => {
                self.keyboard.update(message);
                Task::none()
            }

            // The reveal flow. Every decision happens inside
            // `modules::reveal`; this arm only turns the `Effect` it
            // returns into the corresponding `iced::Task`.
            //
            // `Instant::now()` is read here, not inside the machine, so its
            // idle timeout and failure delay stay testable with injected
            // time (see that module's doc comment).
            Message::Reveal(message) => {
                let effect = self.reveal.update(message, Instant::now());
                let work = self.apply(effect);
                // Second, so that a login never waits for a picture.
                Task::batch([work, self.follow_selection()])
            }
        }
    }

    /// Shows the wallpaper of whoever is selected now. Cheap when nothing has
    /// changed.
    fn follow_selection(&mut self) -> Task<Message> {
        let selected = self.reveal.selected();
        let errand = self.backdrop.select(selected, &self.theme, Instant::now());
        self.run(errand)
    }

    /// Starts what the backdrop asks for. None of it touches the login: the
    /// file is read on a thread of its own.
    fn run(&self, errand: Errand) -> Task<Message> {
        match errand {
            Errand::None => Task::none(),
            Errand::Load(uid) => Task::run(
                user_wallpaper::load_steps(
                    self.config.user_wallpaper_dir.clone(),
                    uid,
                    self.loads.clone(),
                ),
                move |progress| match progress {
                    Progress::Overdue => Message::UserWallpaperOverdue(uid),
                    Progress::Ended(loaded) => Message::UserWallpaperLoaded(uid, loaded),
                },
            ),
            Errand::Upload(picture) => {
                let id = picture.id();
                // An error means that the picture cannot be drawn. It then
                // shows nothing, whether its fade starts or not.
                iced_runtime::image::allocate(picture).map(move |_| Message::WallpaperUploaded(id))
            }
        }
    }

    /// The **only** place in this crate that turns a `reveal::Effect` into
    /// work — and, in its `Effect::Exit` arm, the only place that calls
    /// `iced::exit()`.
    fn apply(&mut self, effect: Effect) -> Task<Message> {
        match effect {
            Effect::None => Task::none(),

            // Hand iced's own keyboard focus to a field. The reveal
            // machine's focus *ring* is its own state (`modules::focus`);
            // this is the other half — without it a `text_input` receives
            // no keystrokes.
            Effect::Focus(id) => iced::widget::operation::focus(id),

            Effect::CreateSession(request, username) => {
                self.converse(request, move |backend| backend.create_session(username))
            }

            // Never cancelled once started: a dropped `respond` future frees
            // its copy of the password unzeroed (see `greetd.rs`).
            // `Task::perform` does not cancel, and nothing here does either —
            // a stale reply is dropped by the state machine, not by killing
            // the future.
            Effect::Respond(request, response) => {
                self.converse(request, move |backend| backend.respond(response))
            }

            Effect::Cancel(request) => self.converse(request, |backend| backend.cancel_session()),

            // Two independent tasks. `converse` takes the cancel's place in
            // the queue for greetd before it returns, so the order in which
            // iced runs them does not matter.
            Effect::CancelAndFocus(request, field) => Task::batch([
                self.converse(request, |backend| backend.cancel_session()),
                iced::widget::operation::focus(field),
            ]),

            Effect::Start {
                request,
                username,
                session_name,
                cmd,
                env,
            } => {
                // Writes the state file *before* the handoff, and nowhere else
                // (`docs/ARCHITECTURE.md`, "Reveal state machine", State file)
                // — so a start that never completes still leaves the timestamp
                // the next boot's session-failed banner reads. A write failure
                // is silent, the same "best-effort, never blocks the login"
                // rule `wallpaper.rs`'s cache-write already follows: this is
                // record-keeping for a *future* boot, not something the
                // handoff in front of the user right now depends on.
                let now_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs());
                let _ = record_start(&self.config.state_dir, &username, &session_name, now_unix);
                self.converse(request, move |backend| backend.start_session(cmd, env))
            }

            // The two-step confirm's second click/Enter. Never routed through
            // `Greeter::converse` — this has nothing to do with greetd, and a
            // "no backend" fallback would be the wrong answer for a D-Bus call
            // that has its own, unrelated error path
            // (`modules::power::execute` already returns `Err` for every
            // failure it can see, no `Option` fallback needed).
            Effect::Power(action) => Task::perform(modules::power::execute(action), |result| {
                Message::Reveal(modules::reveal::Message::PowerCompleted(result))
            }),

            // ==================================================
            //  THE exit edge, and the whole of this crate's
            //  exit-0 surface.
            //
            //  greetd accepted `start_session`: the real session
            //  starts as soon as this process is gone, so ending
            //  the run loop with `Ok(())` — which becomes process
            //  exit 0 — is now a truthful statement. Every other
            //  way out of this binary is non-zero, and
            //  `modules::reveal`'s
            //  `exit_is_produced_by_exactly_one_state_and_message`
            //  test asserts that `Effect::Exit` has exactly one
            //  producer.
            //
            //  H-1 (docs/REVIEW-v0.1.md): that state-machine
            //  guarantee is not, on its own, a guarantee about the
            //  *process* — iced can end the run loop with `Ok(())`
            //  for reasons that never reach this arm. `HANDED_OFF`
            //  is the flag `main`'s `exit_code` reads to tell those
            //  two `Ok(())`s apart; this is its one `store` site,
            //  and it must run immediately before `iced::exit()`.
            // ==================================================
            Effect::Exit => {
                // Pictures may still be loading. This is a good end all the
                // same, and the next start should not take it for a crash.
                self.loads.handed_over();
                HANDED_OFF.store(true, Ordering::SeqCst);
                iced::exit()
            }
        }
    }

    /// Runs one greetd round trip and routes its reply back into the state
    /// machine as `reveal::Message::Step`, together with `request`, the id the
    /// effect came with. The machine uses it to drop a reply that comes too
    /// late.
    ///
    /// With no connected backend — `$GREETD_SOCK` unset, or the connect
    /// task still in flight — the machine is told the same thing
    /// `greetd.rs` would have told it, so "no socket" and "socket died"
    /// take the identical path through the state machine instead of one of
    /// them silently doing nothing.
    fn converse<F>(&self, request: RequestId, call: F) -> Task<Message>
    where
        F: FnOnce(&Arc<dyn Backend>) -> StepFuture,
    {
        let answer = move |step| Message::Reveal(modules::reveal::Message::Step(request, step));

        match &self.backend {
            Some(Ok(backend)) => Task::perform(call(backend), answer),
            _ => Task::done(answer(Step::Unavailable(greetd::NOT_CONNECTED.to_string()))),
        }
    }

    /// Back to front: the theme's plain background (the wallpaper's fallback
    /// and the base layer regardless), the wallpaper image when loaded, the §7 at-rest scrim,
    /// the top band,
    /// the centred clock/date column (plus a connect-failure message, if
    /// any), and the top-right battery cluster. See this file's module doc
    /// comment for the full layering rationale.
    fn view(&self) -> Element<'_, Message> {
        let ground = container(Space::new().width(Fill).height(Fill))
            .width(Fill)
            .height(Fill)
            .style(style::container::surface(&self.theme, Chrome::Shell));

        let mut content = column![self.clock.view(&self.theme).map(Message::Clock)]
            .align_x(Center)
            .spacing(self.theme.sizes.popover_padding);

        // The awake surface: tiles, the chosen account, greetd's question
        // and the message line. Nothing at rest: this column shows only the
        // clock and date until the first key or click
        // (`docs/ARCHITECTURE.md`, "Decisions", Reveal row).
        if self.reveal.is_awake() {
            content = content.push(self.reveal.view(&self.theme).map(Message::Reveal));
        }

        // The caps-lock / layout indicator. **Always** appended, even at
        // rest — see `modules::keyboard::Keyboard::view`'s doc comment for
        // why (it renders an empty `Space` when there is nothing to show,
        // the same "quiet until proven otherwise" convention `modules::
        // battery` uses, so this line costs nothing when idle).
        content = content.push(self.keyboard.view(&self.theme).map(Message::Keyboard));

        // A connect failure that the reveal machine has not turned into a
        // message of its own yet (it only learns about the socket when it
        // first tries to use it), surfaced so `$GREETD_SOCK` being unset
        // does not look like a hung, blank screen.
        if let Some(Err(failure)) = &self.backend {
            content = content.push(
                error_text(&self.theme, Chrome::Shell, failure.as_str())
                    .size(self.theme.typography.role(TypeRole::Secondary).size),
            );
        }

        let centred = container(content)
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill);

        let mut layers = stack![ground, self.backdrop.view(&self.theme)];
        // §7's two lock/greeter scrims: `LockRest` at rest (strong enough for
        // the clock to stay readable on any wallpaper), `LockAwake` once
        // anything is asked of the user.
        let scrim_kind = if self.reveal.is_awake() {
            ScrimKind::LockAwake
        } else {
            ScrimKind::LockRest
        };
        layers = layers.push(
            container(Space::new().width(Fill).height(Fill))
                .width(Fill)
                .height(Fill)
                .style(scrim(&self.theme, Chrome::Shell, scrim_kind)),
        );
        // The lock scrims are set for the clock. The power icons at the top
        // edge need more behind them, so a band lies over the scrim there, at
        // rest and awake. It is under everything else and takes no input.
        layers = layers.push(widget::top_scrim(&self.theme, Chrome::Shell));
        layers = layers.push(centred);

        // The top-right battery + power cluster. `Reveal::power_view` draws
        // unconditionally — see that method's doc comment for why the power
        // buttons cannot wait for `is_awake()` the way the rest of
        // `self.reveal.view` does.
        //
        // A power button holds its icon above an empty block kept for the
        // caption, so the icon sits above the button's middle. The same
        // space under the battery reading puts it on the icons' line.
        let sizes = &self.theme.sizes;
        let caption_room = sizes.gap_tight + sizes.grid_tile_label;
        let battery = container(self.battery.view(&self.theme).map(Message::Battery))
            .padding(padding::bottom(caption_room));
        let buttons = row![
            battery,
            self.reveal.power_view(&self.theme).map(Message::Reveal),
        ]
        .align_y(Center)
        .spacing(sizes.lock_stack_gap);
        // The power error goes under the buttons and takes what width it
        // needs to the left. `align_x(Right)` keeps the buttons at the right
        // edge however wide the error is.
        let mut cluster = column![buttons].align_x(Right).spacing(sizes.gap_tight);
        if let Some(error) = self.reveal.power_error_view(&self.theme) {
            cluster = cluster.push(error.map(Message::Reveal));
        }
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

    /// Nine things:
    ///
    /// 1. The clock's minute-aligned tick — a greeter always shows the
    ///    time.
    /// 2. The battery's D-Bus feed.
    /// 3. The wallpaper's post-load warm-up burst, armed for about a
    ///    second after a new picture and `none` otherwise.
    /// 4. The reveal machine's own timer — the idle-timeout tick while
    ///    awake, the failure countdown while delaying, and `none` at rest
    ///    (see `modules::reveal::Reveal::subscription`), so an untouched
    ///    greeter still wakes only once a minute.
    /// 5. The wake listener: any click, tap or keypress, in any state.
    ///    `_status` is deliberately ignored — iced's `text_input`
    ///    *captures* Escape without publishing a message of its own, so a
    ///    listener that skipped captured events would never see the Escape
    ///    that dismisses the prompt.
    /// 6. The keyboard-layout event stream.
    /// 7. A **second**, independent key listener for the caps-lock heuristic —
    ///    see `modules::keyboard`'s doc comment for why this is not folded
    ///    into #5's listener: #5 deliberately drops every key's content before
    ///    it reaches `reveal::Message`, and the caps heuristic needs exactly
    ///    the content #5 throws away.
    /// 8. The redraws of a fade from one wallpaper to the next, at the pace
    ///    the theme library sets for every animation, and only during one.
    /// 9. A look at the clock while one user's wallpaper is behind another
    ///    user's name, so that the machine's own can take its place.
    fn subscription(&self) -> iced::Subscription<Message> {
        let fade = if self.backdrop.is_fading() {
            iced::time::every(Duration::from_millis(BEHAVIOUR.frame.into()))
                .map(|_instant| Message::WallpaperFaded)
        } else {
            iced::Subscription::none()
        };
        let warmup = if self.backdrop.is_warming() {
            iced::time::every(WALLPAPER_WARMUP_INTERVAL).map(|_instant| Message::WallpaperWarmed)
        } else {
            iced::Subscription::none()
        };
        let wait = if self.backdrop.is_waiting() {
            iced::time::every(WALLPAPER_WARMUP_INTERVAL).map(|_instant| Message::WallpaperAwaited)
        } else {
            iced::Subscription::none()
        };
        let input = iced::event::listen_with(|event, _status, _window| {
            modules::reveal::event_to_message(&event)
        });
        let caps_input = iced::event::listen_with(|event, _status, _window| {
            if let iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key, modifiers, ..
            }) = event
            {
                Some(modules::keyboard::Message::KeyEvent { key, modifiers })
            } else {
                None
            }
        });
        iced::Subscription::batch([
            self.clock.subscription().map(Message::Clock),
            self.battery.subscription().map(Message::Battery),
            warmup,
            fade,
            wait,
            self.reveal.subscription().map(Message::Reveal),
            input.map(Message::Reveal),
            self.keyboard.subscription().map(Message::Keyboard),
            caps_input.map(Message::Keyboard),
        ])
    }
}

/// Builds and writes the `Effect::Start` record: `state.toml`'s `last-user`,
/// `last-session` and `last-session-started-at`. Pulled out of
/// [`Greeter::apply`]'s `Effect::Start` arm into its own free function so the
/// "state file is written, with the right fields" claim has a direct unit test
/// to sit on — the same reasoning `modules::session`'s pure helpers get their
/// own tests rather than only being exercised through `Reveal`.
///
/// The *ordering* claim ("written before the handoff") is not re-tested here —
/// reading `Greeter::apply`'s `Effect::Start` arm shows this call sits
/// textually before `self.converse(..)`, and there is no `await` between them
/// for a scheduler to reorder — so it is verified by code reading and by a
/// nested-niri run, the same way `Effect::Exit`'s single-producer claim leans
/// on `modules::reveal`'s own test plus `main.rs`'s single consuming arm, not
/// a `main.rs`-level test.
fn record_start(
    state_dir: &Path,
    username: &str,
    session_name: &str,
    now_unix: u64,
) -> std::io::Result<()> {
    state_file::write(
        state_dir,
        &state_file::State {
            last_user: Some(username.to_string()),
            last_session_started_at: Some(now_unix),
            last_session: Some(session_name.to_string()),
        },
    )
}

/// The greeter's top-level message enum. `Debug` is **hand-written** rather
/// than derived: `Message::Reveal` can carry a `Password`, so a derived
/// impl would put the user's password into the journal one keystroke at a
/// time — iced formats messages in its own tracing (the same
/// reasoning saola-lockscreen's `Message` and this crate's own
/// `backend::Password` give for their hand-written impls). Nothing carried
/// by any variant below except `Reveal` is a secret: `WallpaperLoaded` only ever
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
    /// `user_wallpaper::load_steps` has ended, for the user with this uid.
    UserWallpaperLoaded(u32, user_wallpaper::Loaded),
    /// The same load takes too long, and still runs.
    UserWallpaperOverdue(u32),
    /// Time has passed while the selected user's picture was not there yet.
    WallpaperAwaited,
    /// The picture with this id has reached the graphics card.
    WallpaperUploaded(iced::advanced::image::Id),
    /// One redraw of a fade.
    WallpaperFaded,
    /// A post-load warm-up tick (see [`WALLPAPER_WARMUP_INTERVAL`]). Carries
    /// nothing — arriving is its whole job.
    WallpaperWarmed,
    /// `GreetdBackend::connect`'s `Task` resolved. `Ok`'s `Arc<dyn Backend>`
    /// has no `Debug` impl (the trait doesn't require one — see
    /// `backend.rs`'s doc comment on why methods are boxed futures, not
    /// `async fn`, for `dyn`-compatibility), which is exactly why this
    /// enum's `Debug` is hand-written instead of derived.
    BackendConnected(Result<Arc<dyn Backend>, String>),
    /// `modules::users::discover` has the list. `Roster`'s own `Debug`
    /// is hand-written too (names only, no avatar pixel data) — see
    /// `modules/users.rs`'s doc comment on why `Avatar` has no `Debug` at
    /// all.
    UsersLoaded(Roster),
    /// The profile picture of the user with this name has been decoded.
    PictureLoaded(String, iced::widget::image::Handle),
    /// The reveal flow's own message (`modules::reveal::Message`). **This
    /// is the variant that can carry a password**, which is why the `Debug`
    /// impl below delegates to that enum's own redacting one rather than
    /// deriving anything.
    Reveal(modules::reveal::Message),
    /// The keyboard module's own message (`modules::keyboard::Message`).
    /// **This can also carry a raw key** (`Message::KeyEvent`, including
    /// every character typed into the password field) — see that module's
    /// doc comment. Its own `Debug` is hand-written and redacting, same
    /// two-layer belt-and-braces as `Reveal` above.
    Keyboard(modules::keyboard::Message),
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
            Message::UserWallpaperLoaded(uid, loaded) => {
                let loaded = loaded.as_ref().map(|_| "..");
                write!(f, "UserWallpaperLoaded({uid}, {loaded:?})")
            }
            Message::UserWallpaperOverdue(uid) => write!(f, "UserWallpaperOverdue({uid})"),
            Message::WallpaperAwaited => f.write_str("WallpaperAwaited"),
            Message::WallpaperUploaded(_) => f.write_str("WallpaperUploaded(..)"),
            Message::WallpaperFaded => f.write_str("WallpaperFaded"),
            Message::WallpaperWarmed => f.write_str("WallpaperWarmed"),
            Message::BackendConnected(Ok(_)) => f.write_str("BackendConnected(Ok(..))"),
            Message::BackendConnected(Err(err)) => write!(f, "BackendConnected(Err({err:?}))"),
            Message::UsersLoaded(roster) => write!(f, "UsersLoaded({roster:?})"),
            Message::PictureLoaded(name, _) => write!(f, "PictureLoaded({name:?}, ..)"),
            // Delegates to `reveal::Message`'s hand-written, redacting
            // `Debug` — see that impl. Two layers, so neither one alone is
            // load-bearing for keeping a password out of the journal.
            Message::Reveal(message) => write!(f, "Reveal({message:?})"),
            Message::Keyboard(message) => write!(f, "Keyboard({message:?})"),
        }
    }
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

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("modgud-test-main-{}-{}", std::process::id(), label));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn record_start_writes_the_username_session_and_timestamp() {
        let dir = temp_dir("record-start");

        record_start(&dir, "jordan", "niri-session", 1_725_350_000).unwrap();
        let state = state_file::read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(state.last_user.as_deref(), Some("jordan"));
        assert_eq!(state.last_session.as_deref(), Some("niri-session"));
        assert_eq!(state.last_session_started_at, Some(1_725_350_000));
    }

    #[test]
    fn a_second_record_start_overwrites_the_first() {
        // The state file's whole point is remembering the *last* start —
        // proves `write`'s full-document replacement (see `state_file.rs`'s
        // doc comment) actually reaches this call site, not just its own
        // unit tests.
        let dir = temp_dir("record-start-overwrite");

        record_start(&dir, "jordan", "niri-session", 1_000).unwrap();
        record_start(&dir, "morgan", "sway", 2_000).unwrap();
        let state = state_file::read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(state.last_user.as_deref(), Some("morgan"));
        assert_eq!(state.last_session.as_deref(), Some("sway"));
        assert_eq!(state.last_session_started_at, Some(2_000));
    }

    #[test]
    fn record_start_to_an_unwritable_directory_returns_an_error_not_a_panic() {
        let missing_dir = std::env::temp_dir().join(format!(
            "modgud-test-main-record-start-missing-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&missing_dir).ok();

        let result = record_start(&missing_dir, "jordan", "niri-session", 0);

        assert!(result.is_err());
    }

    // ---- Effects that become work ----------------------------------------

    /// The tests in `modules::reveal` act on effects with their own copy of
    /// [`Greeter::apply`], so they cannot see a mistake in the real one. This
    /// arm alone sends the cancel after a failed login for a typed username;
    /// without it greetd would refuse every later login.
    #[test]
    fn a_failed_typed_username_sends_the_cancel_and_a_focus_task() {
        use modules::reveal::Message as RevealMessage;

        // The tasks from `boot` are dropped unrun, so no users are found and
        // waking opens the username field.
        let (mut greeter, _) = Greeter::boot();
        let fake = Arc::new(backend::FakeBackend::new([]));
        let _ = greeter.update(Message::BackendConnected(Ok(fake.clone())));
        let _ = greeter.update(Message::Reveal(RevealMessage::Woke));
        let typed = RevealMessage::UsernameChanged("ada".to_string());
        let _ = greeter.update(Message::Reveal(typed));
        // Straight to the machine, because the id is only in the effect.
        let effect = greeter
            .reveal
            .update(RevealMessage::Submitted, Instant::now());
        let Effect::CreateSession(request, _) = effect else {
            panic!("expected a create_session, got {effect:?}");
        };

        let failed = RevealMessage::Step(request, Step::Unavailable("no".to_string()));
        let task = greeter.update(Message::Reveal(failed));

        // The fake records a call when it is made, so nothing has to run.
        assert_eq!(fake.calls(), vec![backend::Call::CancelSession]);
        // The cancel's round trip and the focus. iced shows how many pieces of
        // work a task has, not what they are.
        assert_eq!(task.units(), 2, "the focus task is missing");
    }

    /// Without this, the next start would take the login for a crash and show
    /// no pictures.
    #[test]
    fn a_login_while_pictures_load_leaves_no_marker() {
        let state = picture_loads::tests::State::new();
        let (mut greeter, _) = Greeter::boot();
        greeter.loads = state.start();
        let _loading = greeter.loads.users_files().unwrap();
        assert!(state.has_marker());
        let _ = greeter.apply(Effect::Exit);
        assert!(!state.has_marker());
    }

    // ---- H-1: the exit-code invariant, at the process level -------------
    //
    // docs/REVIEW-v0.1.md H-1: `iced_winit` discards winit's own
    // `EventLoopError` on a Wayland-level failure, so `iced::application(..)
    // .run()` can return `Ok(())` even though `Effect::Exit` never fired.
    // `exit_code` is the fix's whole decision, pulled out of `main` so it is
    // testable without a window: a plain `Ok(())` is *not* enough to earn
    // exit 0 any more, `handed_off` is.

    fn boxed_error() -> Box<dyn std::error::Error + Send + Sync> {
        Box::new(std::io::Error::other("no display"))
    }

    #[test]
    fn a_completed_handoff_exits_zero() {
        assert_eq!(exit_code(Ok(()), true), ExitCode::SUCCESS);
    }

    #[test]
    fn an_ok_result_with_no_handoff_is_not_exit_zero() {
        // This is the exact shape H-1 found: `iced`'s run loop ended with
        // `Ok(())` for a reason this crate never asked for (its own
        // compositor died, the Wayland connection broke) and the process
        // must not look like a clean handoff happened.
        assert_ne!(exit_code(Ok(()), false), ExitCode::SUCCESS);
    }

    #[test]
    fn an_iced_error_is_never_exit_zero_even_with_a_stale_handoff_flag() {
        // `handed_off` cannot un-fail a real `iced::Error` — the `Err` arm
        // always wins, regardless of the flag.
        let err = iced::Error::WindowCreationFailed(boxed_error());
        assert_ne!(exit_code(Err(err), true), ExitCode::SUCCESS);
    }
}
