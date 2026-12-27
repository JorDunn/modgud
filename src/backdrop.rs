//! What is behind everything else on the screen: the machine's own wallpaper,
//! or the wallpaper of the selected user, and the fade from one to the next.
//!
//! [`Backdrop`] decides and `main.rs` acts, as with `modules::reveal`. Its
//! methods start no work and read no clock. A method that needs something done
//! returns an [`Errand`], and the result comes back through another method.
//!
//! # One load at a time
//!
//! A user can move over many tiles in a second, and one decoded image can take
//! 59 MB. So at most one load runs. When it ends and another user is selected
//! by then, its picture is dropped unseen and the load for that user starts.
//! Everybody selected in between is skipped. This is also why a load that ends
//! late cannot replace a newer picture.
//!
//! A load is a thread, and a thread cannot be stopped. One that takes too long
//! ([`Backdrop::overdue`]) is given up, but it keeps its place until it has
//! really ended: a second one next to it would take its memory on top. Nobody
//! else's picture is loaded until then, and that user's not again.
//!
//! While a load is on its way, the picture of the last user stays for a moment,
//! so that quick loads fade from one picture to the next. After [`PATIENCE`]
//! the machine's image comes in between. Without it, one user's picture could
//! stay behind the name of another.
//!
//! # Layers
//!
//! The pictures are a pile. A new one goes on top and fades in, and once it is
//! all there, whatever lies under it is thrown away. So the picture on top is
//! always the newest, and a change in the middle of a fade needs no special
//! case. The pile has at most [`MAX_LAYERS`].
//!
//! A large picture needs a moment to reach the graphics card, and draws nothing
//! until then. A new layer is therefore drawn fully transparent at first, and
//! its fade starts when `iced` reports that the picture is there.
//!
//! # Time
//!
//! The fade is the theme's `motion.wake`. With reduced motion the theme gives
//! it a length of 0, and the new picture is there at once.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use iced::advanced::image::{Handle, Id};
use iced::widget::{container, image, Space, Stack};
use iced::{ContentFit, Element, Fill};
use midgard::style::container::surface;
use midgard::{motion, Chrome, Theme};

use crate::modules::reveal::Selected;
use crate::user_wallpaper::Loaded;

/// How many redraws follow a new picture, one for each
/// `main.rs`'s `WALLPAPER_WARMUP_INTERVAL`. The picture goes to the graphics
/// card in the background, and nothing else would draw it when it gets there.
/// Ten in a second is far more than that takes, and an idle greeter still
/// redraws only once a minute.
const WARMUP_FRAMES: u8 = 10;

/// The most pictures held at once: the one that was there, and two that fade in
/// over it. If more come within one fade, the lowest goes early.
const MAX_LAYERS: usize = 3;

/// How long the picture of the last user may stay when the next one is not
/// there yet.
const PATIENCE: Duration = Duration::from_millis(500);

/// Something for `main.rs` to do.
#[derive(Debug, PartialEq)]
#[must_use]
pub enum Errand {
    None,
    /// Load the wallpaper of this user, then call [`Backdrop::loaded`]. If that
    /// takes too long, call [`Backdrop::overdue`] first.
    Load(u32),
    /// Get this picture to the graphics card, then call
    /// [`Backdrop::uploaded`].
    Upload(Handle),
}

pub struct Backdrop {
    /// The image that the machine's config names, once it is loaded.
    machine: Option<Handle>,
    /// Whose wallpaper should show. `None` is the machine's own.
    wanted: Option<u32>,
    /// When that was last changed.
    wanted_since: Instant,
    /// Whose wallpaper is being loaded. Only the end of the load clears it.
    loading: Option<u32>,
    /// From the bottom to the top. The first one is always there and always
    /// drawn in full.
    layers: Vec<Layer>,
    /// When the picture on the screen was last worked out.
    now: Instant,
    /// Redraws still to come; see [`WARMUP_FRAMES`].
    warmup: u8,
    /// The users whose file was refused, so that the log says so once.
    refused: BTreeSet<u32>,
    /// The users whose file took too long. It is not tried again, because the
    /// next user would have to wait for it.
    given_up: BTreeSet<u32>,
}

struct Layer {
    /// Whose turn this layer is. `None` is the machine.
    owner: Option<u32>,
    /// The user's own picture. `None` draws the machine's image, or the plain
    /// background if there is none.
    picture: Option<Handle>,
    /// When the fade began. `None` while the picture is on its way to the
    /// graphics card.
    since: Option<Instant>,
}

impl Backdrop {
    /// The plain background, until [`Backdrop::machine_loaded`] is called.
    pub fn new(now: Instant) -> Self {
        Backdrop {
            machine: None,
            wanted: None,
            wanted_since: now,
            loading: None,
            layers: vec![Layer {
                owner: None,
                picture: None,
                since: Some(now),
            }],
            now,
            warmup: 0,
            refused: BTreeSet::new(),
            given_up: BTreeSet::new(),
        }
    }

    /// The machine's own image is loaded. `None` means that there is none, or
    /// that it cannot be used.
    pub fn machine_loaded(&mut self, image: Option<Handle>) {
        if image.is_some() {
            self.warmup = WARMUP_FRAMES;
        }
        self.machine = image;
    }

    /// Follows the selection in the reveal machine.
    pub fn select(&mut self, selected: Selected, t: &Theme, now: Instant) -> Errand {
        let wanted = match selected {
            Selected::User(uid) => Some(uid),
            Selected::Nobody => None,
            Selected::Unchanged => return Errand::None,
        };
        if wanted == self.wanted {
            return Errand::None;
        }
        self.wanted = wanted;
        self.wanted_since = now;
        // Not seen yet, and not wanted any more.
        self.layers.retain(|layer| layer.since.is_some());
        self.pursue(t, now)
    }

    /// The load that [`Errand::Load`] asked for has ended.
    pub fn loaded(&mut self, uid: u32, loaded: Loaded, t: &Theme, now: Instant) -> Errand {
        self.loading = None;
        if let Err(reason) = &loaded {
            self.refuse(uid, reason);
        }
        if self.wanted == Some(uid) && self.top_owner() != Some(uid) {
            self.show(Some(uid), loaded.ok(), t, now)
        } else {
            self.pursue(t, now)
        }
    }

    /// The load for this user takes too long. It still runs, and
    /// [`Backdrop::loaded`] follows if it ever ends.
    pub fn overdue(&mut self, uid: u32, t: &Theme, now: Instant) -> Errand {
        if self.loading != Some(uid) {
            return Errand::None;
        }
        self.given_up.insert(uid);
        self.refuse(uid, "reading it takes too long");
        self.pursue(t, now)
    }

    /// Time has passed while [`Backdrop::is_waiting`] was true.
    pub fn waited(&mut self, t: &Theme, now: Instant) -> Errand {
        let patient = now.saturating_duration_since(self.wanted_since) < PATIENCE;
        if patient || !self.is_waiting() {
            return Errand::None;
        }
        self.show(None, None, t, now)
    }

    /// Whether a user's picture is on the screen, and it is not the one of the
    /// selected user.
    pub fn is_waiting(&self) -> bool {
        let top = self.layers.last();
        self.top_owner() != self.wanted && top.is_some_and(|top| top.picture.is_some())
    }

    /// Says once in the log why a user's file is not used.
    fn refuse(&mut self, uid: u32, reason: &str) {
        if self.refused.insert(uid) {
            eprintln!(
                "modgud: the login wallpaper of user {uid} is not used: {reason} — showing the \
                 machine's own"
            );
        }
    }

    /// The picture with this id has reached the graphics card.
    pub fn uploaded(&mut self, id: Id, t: &Theme, now: Instant) {
        if self.waiting().is_some_and(|picture| picture.id() == id) {
            self.start_fade(t, now);
        }
    }

    /// One of the redraws after a new picture. After the last one the fade
    /// starts in any case: iced does not report every upload, for example not
    /// one that it was asked for before the window opened.
    pub fn warmed(&mut self, t: &Theme, now: Instant) {
        self.warmup = self.warmup.saturating_sub(1);
        if self.warmup == 0 && self.waiting().is_some() {
            self.start_fade(t, now);
        }
    }

    /// Moves the fade on to `now`.
    pub fn advance(&mut self, t: &Theme, now: Instant) {
        self.now = now;
        let covering = |layer: &Layer| opacity(layer, t, now) >= 1.0;
        if let Some(lowest_seen) = self.layers.iter().rposition(covering) {
            self.layers.drain(..lowest_seen);
        }
    }

    pub fn is_warming(&self) -> bool {
        self.warmup > 0
    }

    pub fn is_fading(&self) -> bool {
        self.layers
            .iter()
            .skip(1)
            .any(|layer| layer.since.is_some())
    }

    /// Does the next thing that brings the wanted picture to the screen.
    fn pursue(&mut self, t: &Theme, now: Instant) -> Errand {
        if self.top_owner() == self.wanted {
            return Errand::None;
        }
        match self.wanted {
            None => self.show(None, None, t, now),
            Some(uid) if self.given_up.contains(&uid) => self.show(Some(uid), None, t, now),
            // `loaded` comes back here when the load that runs has ended.
            Some(_) if self.loading.is_some() => Errand::None,
            Some(uid) => {
                self.loading = Some(uid);
                Errand::Load(uid)
            }
        }
    }

    /// Puts a picture on top.
    fn show(
        &mut self,
        owner: Option<u32>,
        picture: Option<Handle>,
        t: &Theme,
        now: Instant,
    ) -> Errand {
        // From the machine's image to the machine's image: nothing to fade.
        if let Some(top) = self.layers.last_mut() {
            if top.picture.is_none() && picture.is_none() {
                top.owner = owner;
                return Errand::None;
            }
        }
        self.layers.push(Layer {
            owner,
            picture,
            since: None,
        });
        if self.layers.len() > MAX_LAYERS {
            self.layers.remove(0);
        }
        match self.waiting().cloned() {
            Some(picture) => {
                self.warmup = WARMUP_FRAMES;
                Errand::Upload(picture)
            }
            // The plain background needs no upload.
            None => {
                self.start_fade(t, now);
                Errand::None
            }
        }
    }

    fn start_fade(&mut self, t: &Theme, now: Instant) {
        if let Some(top) = self.layers.last_mut() {
            top.since.get_or_insert(now);
        }
        self.advance(t, now);
    }

    fn top_owner(&self) -> Option<u32> {
        self.layers.last().and_then(|layer| layer.owner)
    }

    /// The picture on top, if it is still on its way to the graphics card.
    fn waiting(&self) -> Option<&Handle> {
        let top = self.layers.last()?;
        match top.since {
            None => self.picture_of(top),
            Some(_) => None,
        }
    }

    fn picture_of<'a>(&'a self, layer: &'a Layer) -> Option<&'a Handle> {
        layer.picture.as_ref().or(self.machine.as_ref())
    }

    /// Fills the screen. The bottom layer is only drawn when it is an image:
    /// `main.rs` has the plain background under everything.
    pub fn view<'a, Message: 'a>(&'a self, t: &Theme) -> Element<'a, Message> {
        let mut pile = Stack::new().width(Fill).height(Fill);
        for (position, layer) in self.layers.iter().enumerate() {
            let opacity = if position == 0 {
                1.0
            } else {
                opacity(layer, t, self.now)
            };
            if let Some(picture) = self.picture_of(layer) {
                pile = pile.push(
                    image(picture.clone())
                        .width(Fill)
                        .height(Fill)
                        .content_fit(ContentFit::Cover)
                        .opacity(opacity),
                );
            } else if position > 0 {
                let plain = surface(t, Chrome::Shell);
                pile = pile.push(container(Space::new().width(Fill).height(Fill)).style(
                    move |theme| {
                        let style = plain(theme);
                        container::Style {
                            background: style.background.map(|color| color.scale_alpha(opacity)),
                            ..style
                        }
                    },
                ));
            }
        }
        pile.into()
    }
}

/// How much of `layer` shows at `now`, from 0 to 1.
fn opacity(layer: &Layer, t: &Theme, now: Instant) -> f32 {
    let Some(since) = layer.since else {
        return 0.0;
    };
    let fade = &t.motion.wake;
    let elapsed = now.saturating_duration_since(since);
    motion::ease(fade.easing, motion::fraction(elapsed, fade.duration))
}

#[cfg(test)]
mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use midgard::theme::Mode;

    const ADA: u32 = 1000;
    const BOB: u32 = 1001;
    const EVE: u32 = 1002;

    /// A backdrop with a clock, whose uploads end at once unless a test says
    /// otherwise.
    struct Stage {
        backdrop: Backdrop,
        t: Theme,
        now: Instant,
    }

    fn picture(shade: u8) -> Handle {
        Handle::from_rgba(1, 1, vec![shade; 4])
    }

    impl Stage {
        fn new() -> Stage {
            let now = Instant::now();
            Stage {
                backdrop: Backdrop::new(now),
                t: Theme::index(Mode::Light),
                now,
            }
        }

        fn select(&mut self, selected: Selected) -> Errand {
            self.backdrop.select(selected, &self.t, self.now)
        }

        fn loaded(&mut self, uid: u32, loaded: Loaded) -> Errand {
            self.backdrop.loaded(uid, loaded, &self.t, self.now)
        }

        fn overdue(&mut self, uid: u32) -> Errand {
            self.backdrop.overdue(uid, &self.t, self.now)
        }

        fn waited(&mut self, time: Duration) -> Errand {
            self.now += time;
            self.backdrop.waited(&self.t, self.now)
        }

        fn upload(&mut self, errand: Errand) {
            let Errand::Upload(picture) = errand else {
                panic!("{errand:?} is no upload");
            };
            self.backdrop.uploaded(picture.id(), &self.t, self.now);
        }

        fn wait(&mut self, time: Duration) {
            self.now += time;
            self.backdrop.advance(&self.t, self.now);
        }

        fn fade(&self) -> Duration {
            Duration::from_millis(self.t.motion.wake.duration.into())
        }

        /// Selects a user, loads the picture and lets the fade end.
        fn settle_on(&mut self, uid: u32, picture: &Handle) {
            assert_eq!(self.select(Selected::User(uid)), Errand::Load(uid));
            let errand = self.loaded(uid, Ok(picture.clone()));
            self.upload(errand);
            self.wait(self.fade());
            assert_eq!(self.seen(), [(Some(picture.id()), 1.0)]);
        }

        /// What is drawn: the pictures from the bottom up, each with its
        /// opacity. `None` is the plain background.
        fn seen(&self) -> Vec<(Option<Id>, f32)> {
            let layers = self.backdrop.layers.iter().enumerate();
            layers
                .map(|(position, layer)| {
                    let opacity = match position {
                        0 => 1.0,
                        _ => opacity(layer, &self.t, self.backdrop.now),
                    };
                    (self.backdrop.picture_of(layer).map(Handle::id), opacity)
                })
                .collect()
        }
    }

    // ---- The fade --------------------------------------------------------

    #[test]
    fn the_picture_of_the_selected_user_fades_in() {
        let mut stage = Stage::new();
        let ada = picture(1);

        assert_eq!(stage.select(Selected::User(ADA)), Errand::Load(ADA));
        assert_eq!(stage.seen(), [(None, 1.0)]);
        let errand = stage.loaded(ADA, Ok(ada.clone()));
        // Drawn, so that it gets to the graphics card, but not seen.
        assert_eq!(stage.seen(), [(None, 1.0), (Some(ada.id()), 0.0)]);
        stage.wait(stage.fade());
        assert_eq!(stage.seen().last(), Some(&(Some(ada.id()), 0.0)));

        stage.upload(errand);
        assert!(stage.backdrop.is_fading());
        stage.wait(stage.fade() / 2);
        let (_, half) = *stage.seen().last().unwrap();
        assert!(half > 0.0 && half < 1.0, "{half}");
        stage.wait(stage.fade() / 2);
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
        assert!(!stage.backdrop.is_fading());
    }

    #[test]
    fn with_reduced_motion_the_picture_is_there_at_once() {
        let mut stage = Stage::new();
        // What the theme resolver does; libmidgard tests that part.
        stage.t.motion.wake.duration = 0;
        let ada = picture(1);
        let _ = stage.select(Selected::User(ADA));
        let errand = stage.loaded(ADA, Ok(ada.clone()));
        stage.upload(errand);
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
        assert!(!stage.backdrop.is_fading());
    }

    #[test]
    fn a_picture_whose_upload_is_never_reported_still_shows() {
        let mut stage = Stage::new();
        let ada = picture(1);
        let _ = stage.select(Selected::User(ADA));
        let _ = stage.loaded(ADA, Ok(ada.clone()));
        for _ in 0..WARMUP_FRAMES {
            assert!(!stage.backdrop.is_fading());
            stage.backdrop.warmed(&stage.t, stage.now);
        }
        assert!(!stage.backdrop.is_warming());
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
    }

    // ---- Which picture ---------------------------------------------------

    /// Ada's load is still running when Bob and then Eve are selected.
    #[test]
    fn quick_changes_end_on_the_last_user_and_show_nobody_else() {
        let mut stage = Stage::new();
        let (ada, eve) = (picture(1), picture(3));
        assert_eq!(stage.select(Selected::User(ADA)), Errand::Load(ADA));
        assert_eq!(stage.select(Selected::User(BOB)), Errand::None);
        assert_eq!(stage.select(Selected::User(EVE)), Errand::None);

        assert_eq!(stage.loaded(ADA, Ok(ada)), Errand::Load(EVE));
        assert_eq!(stage.seen(), [(None, 1.0)]);
        let errand = stage.loaded(EVE, Ok(eve.clone()));
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(eve.id()), 1.0)]);
        // Everything is done: a repeated selection asks for nothing.
        assert_eq!(stage.select(Selected::User(EVE)), Errand::None);
    }

    /// Bob's picture has not begun to show when Ada is selected again.
    #[test]
    fn a_picture_that_waits_for_its_upload_is_dropped_with_the_selection() {
        let mut stage = Stage::new();
        let (ada, bob) = (picture(1), picture(2));
        stage.settle_on(ADA, &ada);
        let _ = stage.select(Selected::User(BOB));
        let late = stage.loaded(BOB, Ok(bob));

        // Ada's is still there, so it is not loaded again.
        assert_eq!(stage.select(Selected::User(ADA)), Errand::None);
        stage.upload(late);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
    }

    #[test]
    fn a_change_in_the_middle_of_a_fade_ends_on_the_new_user() {
        let mut stage = Stage::new();
        let (ada, bob, new_ada) = (picture(1), picture(2), picture(3));
        stage.settle_on(ADA, &ada);
        let _ = stage.select(Selected::User(BOB));
        let errand = stage.loaded(BOB, Ok(bob));
        stage.upload(errand);
        stage.wait(stage.fade() / 2);

        assert_eq!(stage.select(Selected::User(ADA)), Errand::Load(ADA));
        let errand = stage.loaded(ADA, Ok(new_ada.clone()));
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(new_ada.id()), 1.0)]);
    }

    #[test]
    fn the_same_user_selected_again_during_the_load_gets_that_load() {
        let mut stage = Stage::new();
        let ada = picture(1);
        let _ = stage.select(Selected::User(ADA));
        let _ = stage.select(Selected::User(BOB));
        let _ = stage.select(Selected::User(ADA));
        assert_eq!(stage.loaded(ADA, Ok(ada.clone())), Errand::Upload(ada));
    }

    #[test]
    fn a_selection_that_says_nothing_about_a_user_changes_nothing() {
        let mut stage = Stage::new();
        let ada = picture(1);
        stage.settle_on(ADA, &ada);
        assert_eq!(stage.select(Selected::Unchanged), Errand::None);
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
    }

    /// However fast the pictures come, only a few are held.
    #[test]
    fn the_pile_has_a_limit() {
        let mut stage = Stage::new();
        for uid in ADA..ADA + 20 {
            let _ = stage.select(Selected::User(uid));
            let errand = stage.loaded(uid, Ok(picture(1)));
            stage.upload(errand);
            assert!(stage.seen().len() <= MAX_LAYERS);
        }
    }

    /// A thread cannot be stopped, so the next load waits until it has ended.
    #[test]
    fn a_load_that_takes_too_long_keeps_its_place_until_it_has_ended() {
        let mut stage = Stage::new();
        let (machine, slow, bob) = (picture(9), picture(1), picture(2));
        stage.backdrop.machine_loaded(Some(machine.clone()));
        let _ = stage.select(Selected::User(ADA));
        let _ = stage.overdue(ADA);
        assert_eq!(stage.select(Selected::User(BOB)), Errand::None);
        assert_eq!(stage.select(Selected::User(EVE)), Errand::None);
        assert_eq!(stage.select(Selected::User(BOB)), Errand::None);
        assert_eq!(stage.seen(), [(Some(machine.id()), 1.0)]);

        // Ada again: the machine's image, and her own not even when it comes.
        // Then Bob, whose load can start when hers has ended.
        assert_eq!(stage.select(Selected::User(ADA)), Errand::None);
        assert_eq!(stage.seen(), [(Some(machine.id()), 1.0)]);
        assert_eq!(stage.select(Selected::User(BOB)), Errand::None);
        assert_eq!(stage.loaded(ADA, Ok(slow)), Errand::Load(BOB));
        let errand = stage.loaded(BOB, Ok(bob.clone()));
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(bob.id()), 1.0)]);
        // And Ada's is not tried again, so that it cannot block everybody.
        let errand = stage.select(Selected::User(ADA));
        assert_eq!(errand, Errand::Upload(machine));
    }

    #[test]
    fn a_picture_that_comes_too_late_is_not_shown() {
        let mut stage = Stage::new();
        let _ = stage.select(Selected::User(ADA));
        assert_eq!(stage.overdue(ADA), Errand::None);
        assert_eq!(stage.loaded(ADA, Ok(picture(1))), Errand::None);
        assert_eq!(stage.seen(), [(None, 1.0)]);
    }

    /// Ada's picture must not stay behind Bob's name.
    #[test]
    fn a_wait_for_the_next_picture_shows_the_machines_image() {
        let mut stage = Stage::new();
        let (machine, ada, bob) = (picture(9), picture(1), picture(2));
        stage.backdrop.machine_loaded(Some(machine.clone()));
        stage.settle_on(ADA, &ada);
        assert!(!stage.backdrop.is_waiting());

        let _ = stage.select(Selected::User(BOB));
        assert!(stage.backdrop.is_waiting());
        assert_eq!(stage.waited(PATIENCE / 2), Errand::None);
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
        let errand = stage.waited(PATIENCE / 2);
        assert_eq!(errand, Errand::Upload(machine.clone()));
        assert!(!stage.backdrop.is_waiting(), "it would never end");
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(machine.id()), 1.0)]);

        let errand = stage.loaded(BOB, Ok(bob.clone()));
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(bob.id()), 1.0)]);
    }

    // ---- The fallback ----------------------------------------------------

    #[test]
    fn a_refused_file_gives_the_machines_image() {
        let mut stage = Stage::new();
        let (machine, ada) = (picture(9), picture(1));
        stage.backdrop.machine_loaded(Some(machine.clone()));
        assert!(stage.backdrop.is_warming());
        stage.settle_on(ADA, &ada);

        let _ = stage.select(Selected::User(BOB));
        let errand = stage.loaded(BOB, Err("no".to_string()));
        assert_eq!(errand, Errand::Upload(machine.clone()));
        stage.upload(errand);
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(Some(machine.id()), 1.0)]);
        // The file is not tried again and again while Bob stays selected.
        assert_eq!(stage.select(Selected::User(BOB)), Errand::None);
    }

    #[test]
    fn without_a_machine_image_it_fades_to_the_plain_background() {
        let mut stage = Stage::new();
        let ada = picture(1);
        stage.settle_on(ADA, &ada);
        assert_eq!(stage.select(Selected::Nobody), Errand::None);
        stage.wait(stage.fade() / 2);
        let (plain, half) = *stage.seen().last().unwrap();
        assert!(plain.is_none() && half > 0.0 && half < 1.0, "{half}");
        stage.wait(stage.fade());
        assert_eq!(stage.seen(), [(None, 1.0)]);
    }

    /// The machine's image may take longer than the first user's.
    #[test]
    fn a_late_machine_image_does_not_cover_the_users() {
        let mut stage = Stage::new();
        let (machine, ada) = (picture(9), picture(1));
        stage.settle_on(ADA, &ada);
        stage.backdrop.machine_loaded(Some(machine));
        assert_eq!(stage.seen(), [(Some(ada.id()), 1.0)]);
    }

    #[test]
    fn two_users_without_a_picture_need_no_fade() {
        let mut stage = Stage::new();
        stage.backdrop.machine_loaded(Some(picture(9)));
        let _ = stage.select(Selected::User(ADA));
        assert_eq!(stage.loaded(ADA, Err("no".to_string())), Errand::None);
        assert_eq!(stage.select(Selected::User(BOB)), Errand::Load(BOB));
        assert_eq!(stage.loaded(BOB, Err("no".to_string())), Errand::None);
        assert!(!stage.backdrop.is_fading());
    }

    #[test]
    fn a_refused_file_is_remembered_so_that_it_is_logged_once() {
        let mut stage = Stage::new();
        for uid in [ADA, BOB, ADA] {
            let _ = stage.select(Selected::User(uid));
            let _ = stage.loaded(uid, Err("no".to_string()));
        }
        assert_eq!(stage.backdrop.refused, BTreeSet::from([ADA, BOB]));
    }
}
