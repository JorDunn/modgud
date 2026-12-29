//! Tests that draw the real login screens without a display.
//!
//! A theme file can hold any number, and some of them make the renderer panic.
//! A panic on this surface keeps people from logging in, so these tests draw
//! every screen with such numbers and look at the result.
//!
//! Other tests change one color of the theme and look at which screens change
//! with it. That shows what is drawn in that color, whatever the theme is.

// Test code, not a runtime path; see `main.rs`'s test module.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{operation, Id, Operation, Tree};
use iced::advanced::{clipboard, layout, Layout, Renderer as _, Shell};
use iced::widget::text::LineHeight;
use iced::{mouse, touch, window, Color, Event, Font, Pixels, Point, Rectangle, Size};
use midgard::avatar::Avatar;
use midgard::theme::{Color as ThemeColor, Mode, TypeRole};
use midgard::Theme;

use crate::backend::{Password, Step};
use crate::modules::battery::Battery;
use crate::modules::focus::Move;
use crate::modules::power::{self, PowerAction};
use crate::modules::reveal::{Choice, Effect, Message, Reveal};
use crate::modules::session::Session;
use crate::modules::users::{Roster, User};
use crate::picture_loads::PictureLoads;
use crate::system_theme::tests::Machine;
use crate::user_wallpaper::tests::{encoded, Shared};
use crate::{state_file, user_wallpaper, Greeter, GreeterConfig};

/// The made-up screen. Big enough for every part of the layout.
const SCREEN: Size<u32> = Size::new(900, 700);

/// One moment of a login, ready to draw.
struct Screen {
    name: &'static str,
    greeter: Greeter,
}

/// Every kind of screen, with everything on it that has a border, a corner
/// or an icon.
fn every_screen() -> Vec<Screen> {
    let now = Instant::now();
    let screen = |name, steps: &dyn Fn(&mut Reveal)| {
        let (mut greeter, _) = Greeter::boot();
        let mut reveal = Reveal::new(
            &GreeterConfig::default(),
            &state_file::State::default(),
            now,
            0,
        );
        reveal.set_users(roster());
        reveal.set_sessions(["Niri", "Sway"].map(session).into());
        steps(&mut reveal);
        greeter.reveal = reveal;
        Screen { name, greeter }
    };
    let wake = |reveal: &mut Reveal| {
        reveal.update(Message::Woke, now);
    };
    let tab_to_power = |reveal: &mut Reveal| {
        wake(reveal);
        // Back from the first tile, round to the last power button.
        reveal.update(Message::FocusMoved(Move::Previous), now);
    };
    let prompt = |reveal: &mut Reveal| {
        wake(reveal);
        let effect = reveal.update(Message::TileChosen(Choice::User(0)), now);
        answer(reveal, &effect, question(), now);
    };
    let submit = |reveal: &mut Reveal| {
        prompt(reveal);
        reveal.update(Message::Changed(Password::new("typed".to_string())), now);
        reveal.update(Message::Submitted, now)
    };

    let mut no_greetd = screen("rest, no greetd", &|_| {});
    no_greetd.greeter.backend = Some(Err("No greetd.".to_string()));
    let mut crashed = screen("tiles, after a session that crashed", &|_| {});
    let state = state_file::State {
        last_session_started_at: Some(0),
        ..state_file::State::default()
    };
    crashed.greeter.reveal = Reveal::new(&GreeterConfig::default(), &state, now, 0);
    crashed.greeter.reveal.set_users(roster());
    wake(&mut crashed.greeter.reveal);

    vec![
        no_greetd,
        crashed,
        screen("rest", &|_| {}),
        screen("rest, a power button armed", &|reveal| {
            reveal.update(Message::PowerChosen(PowerAction::Reboot), now);
        }),
        screen("rest, a power button focused, a power error", &|reveal| {
            reveal.update(Message::PowerCompleted(Err("No.".to_string())), now);
            reveal.update(Message::PowerFocused(PowerAction::Suspend), now);
        }),
        screen("tiles", &wake),
        screen("tiles, a power button in keyboard focus", &tab_to_power),
        screen("rest, after a power button had keyboard focus", &|reveal| {
            tab_to_power(reveal);
            reveal.update(Message::Dismissed, now);
        }),
        screen("tiles, with an error from greetd", &|reveal| {
            wake(reveal);
            let effect = reveal.update(Message::TileChosen(Choice::User(0)), now);
            answer(reveal, &effect, Step::Unavailable("No.".to_string()), now);
        }),
        screen("session pills, one focused", &|reveal| {
            wake(reveal);
            reveal.update(Message::SessionChosen(1), now);
        }),
        screen("username field", &|reveal| {
            wake(reveal);
            reveal.update(Message::TileChosen(Choice::NotListed), now);
        }),
        screen("password prompt", &|reveal| {
            prompt(reveal);
            reveal.update(Message::Changed(Password::new("typed".to_string())), now);
        }),
        screen("waiting for greetd, with a message", &|reveal| {
            let effect = submit(reveal);
            answer(reveal, &effect, Step::Info("Touch it.".to_string()), now);
        }),
        screen("waiting for greetd, with an error", &|reveal| {
            let effect = submit(reveal);
            answer(reveal, &effect, Step::Error("Expired.".to_string()), now);
        }),
        screen("password rejected", &|reveal| {
            let effect = submit(reveal);
            answer(reveal, &effect, Step::Failed("No.".to_string()), now);
        }),
        screen("starting", &|reveal| {
            let effect = submit(reveal);
            answer(reveal, &effect, Step::Success, now);
        }),
    ]
}

fn question() -> Step {
    Step::Prompt {
        secret: true,
        text: "Password:".to_string(),
    }
}

/// Hands the machine greetd's `step` as the answer to `effect`.
fn answer(reveal: &mut Reveal, effect: &Effect, step: Step, now: Instant) {
    let (Effect::CreateSession(request, _) | Effect::Respond(request, _)) = effect else {
        panic!("{effect:?} asks greetd nothing");
    };
    reveal.update(Message::Step(*request, step), now);
}

fn roster() -> Roster {
    let photo = iced::widget::image::Handle::from_rgba(96, 96, vec![200; 96 * 96 * 4]);
    let user = |(uid, name, avatar): (u32, &str, Avatar)| User {
        name: name.to_string(),
        display_name: name.to_string(),
        uid,
        avatar,
    };
    Roster {
        users: [
            (1000, "ada", Avatar::Initials("A".to_string())),
            (1001, "bob", Avatar::Photo(photo)),
        ]
        .map(user)
        .into(),
    }
}

fn session(name: &str) -> Session {
    Session {
        name: name.to_string(),
        exec: vec![name.to_string()],
        desktop_names: Vec::new(),
    }
}

fn renderer(backend: &str) -> iced::Renderer {
    iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        Font::DEFAULT,
        Pixels(16.0),
        Some(backend),
    ))
    .expect("the renderer needs no display")
}

/// Where the text field is, if there is one.
#[derive(Default)]
struct Field(Option<Rectangle>, Option<Id>);

impl Operation for Field {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, _: &mut dyn operation::TextInput) {
        *self = Field(Some(bounds), id.cloned());
    }
}

/// Draws `greeter` and returns the pixels. A text field looks different when
/// it is focused and when the pointer is on it, so `focused` picks one.
fn draw(renderer: &mut iced::Renderer, greeter: &Greeter, focused: bool) -> Vec<u8> {
    draw_on(renderer, greeter, focused, SCREEN)
}

/// [`draw`] on a screen of another size.
fn draw_on(
    renderer: &mut iced::Renderer,
    greeter: &Greeter,
    focused: bool,
    screen: Size<u32>,
) -> Vec<u8> {
    let room = Size::new(screen.width as f32, screen.height as f32);
    let bounds = Rectangle::with_size(room);

    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, renderer, &limits);
    let layout = Layout::new(&node);

    let widget = view.as_widget_mut();
    let mut field = Field::default();
    widget.operate(&mut tree, layout, renderer, &mut field);
    let mut cursor = mouse::Cursor::Unavailable;
    if let Field(Some(bounds), Some(id)) = field {
        if focused {
            let mut focus = operation::focusable::focus::<()>(id);
            widget.operate(&mut tree, layout, renderer, &mut focus);
        } else {
            cursor = mouse::Cursor::Available(bounds.center());
        }
    }

    // iced works out whether a widget is hovered, focused or disabled when it
    // handles an event, not when it draws.
    let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
    let mut messages = Vec::new();
    widget.update(
        &mut tree,
        &redraw,
        layout,
        cursor,
        renderer,
        &mut clipboard::Null,
        &mut Shell::new(&mut messages),
        &bounds,
    );

    renderer.reset(bounds);
    let style = renderer::Style {
        text_color: Color::BLACK,
    };
    let theme = greeter.theme();
    widget.draw(&tree, renderer, &theme, &style, layout, cursor, &bounds);
    renderer.screenshot(screen, 1.0, Color::BLACK)
}

/// Whether drawing `greeter` with one color of the theme changed gives another
/// picture. `color` picks that color.
fn draws_in(
    renderer: &mut iced::Renderer,
    greeter: &mut Greeter,
    color: fn(&mut Theme) -> &mut ThemeColor,
) -> bool {
    // As below, the clock may move on between two drawings, but only once.
    (0..2).all(|_| {
        let normal = draw(renderer, greeter, false);
        let before = *color(&mut greeter.theme);
        color(&mut greeter.theme).g = !before.g;
        let changed = draw(renderer, greeter, false);
        *color(&mut greeter.theme) = before;
        changed != normal
    })
}

/// The names of the screens that draw something in `color`.
fn screens_with(theme: &Theme, color: fn(&mut Theme) -> &mut ThemeColor) -> Vec<&'static str> {
    let mut renderer = renderer("tiny-skia");
    every_screen()
        .into_iter()
        .filter_map(|Screen { name, mut greeter }| {
            greeter.theme = theme.clone();
            draws_in(&mut renderer, &mut greeter, color).then_some(name)
        })
        .collect()
}

/// The ring is all that is left of a refused password once the delay is over,
/// so this looks at the drawn field, in the theme's danger color.
#[test]
fn the_prompt_after_a_refused_password_is_ringed_in_the_danger_color() {
    for theme in [Theme::index(Mode::Light), Theme::classic(Mode::Light)] {
        let mut renderer = renderer("tiny-skia");
        let now = Instant::now();
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = theme;
        let mut reveal = Reveal::new(
            &GreeterConfig::default(),
            &state_file::State::default(),
            now,
            0,
        );
        reveal.set_users(roster());
        reveal.update(Message::Woke, now);
        let effect = reveal.update(Message::TileChosen(Choice::User(0)), now);
        answer(&mut reveal, &effect, question(), now);
        reveal.update(Message::Changed(Password::new("typed".to_string())), now);
        let effect = reveal.update(Message::Submitted, now);
        answer(&mut reveal, &effect, Step::Failed("No.".to_string()), now);
        let later = now + Duration::from_secs(2);
        let effect = reveal.update(Message::FailureDelayElapsed, later);
        answer(&mut reveal, &effect, question(), later);
        greeter.reveal = reveal;

        // The delay's countdown line is gone, so only the ring can be in the
        // danger color.
        assert!(draws_in(&mut renderer, &mut greeter, |t| {
            &mut t.shell.status.danger
        }));

        greeter
            .reveal
            .update(Message::Tick, later + Duration::from_secs(2));
        assert!(!draws_in(&mut renderer, &mut greeter, |t| {
            &mut t.shell.status.danger
        }));
    }
}

#[test]
fn errors_and_nothing_else_are_drawn_in_the_danger_color() {
    let screens = screens_with(&Theme::index(Mode::Light), |t| &mut t.shell.status.danger);
    assert_eq!(
        screens,
        [
            "rest, no greetd",
            "tiles, after a session that crashed",
            "rest, a power button focused, a power error",
            "tiles, with an error from greetd",
            "waiting for greetd, with an error",
            "password rejected",
        ]
    );
}

/// The label under a power button and a message that is not an error are the
/// only text in this color. No error is, except next to such a label.
#[test]
fn information_and_power_labels_are_drawn_in_the_accent_text_color() {
    let screens = screens_with(&Theme::index(Mode::Light), |t| {
        &mut t.shell.interaction.accent_text
    });
    assert_eq!(
        screens,
        [
            "rest, a power button armed",
            "rest, a power button focused, a power error",
            "tiles, a power button in keyboard focus",
            "rest, after a power button had keyboard focus",
            "waiting for greetd, with a message",
        ]
    );
}

/// Index draws the ring outside a button and Classic inside it. At rest the
/// keyboard cannot reach a power button, so none has a ring there, and a
/// click or the pointer gives it none either.
#[test]
fn only_what_has_the_keyboard_focus_has_a_ring() {
    for theme in [Theme::index(Mode::Light), Theme::classic(Mode::Dark)] {
        let screens = screens_with(&theme, |t| &mut t.shell.interaction.focus);
        assert_eq!(
            screens,
            [
                "tiles, after a session that crashed",
                "tiles",
                "tiles, a power button in keyboard focus",
                "tiles, with an error from greetd",
                "session pills, one focused",
            ],
            "{}",
            theme.id
        );
    }
}

/// The color in the middle of the left edge, where nothing but the background
/// and the scrim over it is drawn.
fn background(renderer: &mut iced::Renderer, greeter: &Greeter) -> [u8; 3] {
    let pixels = draw(renderer, greeter, false);
    let start = (SCREEN.height / 2 * SCREEN.width) as usize * 4;
    [pixels[start], pixels[start + 1], pixels[start + 2]]
}

/// From the file to the screen: two folders, and a selection that moves. Only
/// the first user has a picture that can be used.
#[tokio::test]
async fn the_background_follows_the_selected_user() {
    let shared = Shared::new();
    shared.write(encoded(8, 8, image::ImageFormat::Png));
    let mut renderer = renderer("tiny-skia");
    let (mut greeter, _) = Greeter::boot();
    greeter.theme = Theme::index(Mode::Light);
    greeter.config.user_wallpaper_dir = shared.dir.clone();
    let mut users = roster();
    users.users[0].uid = shared.uid;
    users.users[1].uid = shared.uid + 1;
    let plain = background(&mut renderer, &greeter);

    // The first of the two is preselected, so the picture shows at rest.
    let _ = greeter.update(crate::Message::UsersLoaded(users));
    let red = after_the_load(&mut greeter, shared.uid, &shared);
    assert!(background(&mut renderer, &greeter) == plain, "too early");
    let half = greeter.theme.motion.wake.duration / 2;
    let later = |ms: u32| Instant::now() + Duration::from_millis(ms.into());
    greeter
        .backdrop
        .uploaded(red, &greeter.theme, Instant::now());
    greeter.backdrop.advance(&greeter.theme, later(half));
    let halfway = background(&mut renderer, &greeter);
    greeter.backdrop.advance(&greeter.theme, later(half * 3));
    let ada = background(&mut renderer, &greeter);
    assert!(ada[0] > ada[1] + 50, "{ada:?} is not red");
    assert!(plain[1] > halfway[1] && halfway[1] > ada[1], "{halfway:?}");

    // The second one has no file.
    let _ = greeter.update(crate::Message::Reveal(Message::Woke));
    let _ = greeter.update(crate::Message::Reveal(Message::TileFocused(1)));
    let uid = shared.uid + 1;
    let loaded = user_wallpaper::load(&shared.dir, uid, &PictureLoads::roomy(&shared.dir));
    let _ = greeter.update(crate::Message::UserWallpaperLoaded(uid, loaded));
    greeter.backdrop.advance(&greeter.theme, later(half * 3));
    let bob = background(&mut renderer, &greeter);
    let _ = greeter.update(crate::Message::Reveal(Message::TileFocused(0)));
    assert!(bob[0].abs_diff(bob[1]) < 20, "{bob:?} is still red");
}

/// Hands the greeter the picture it asked for, and returns the picture's id.
fn after_the_load(greeter: &mut Greeter, uid: u32, shared: &Shared) -> iced::advanced::image::Id {
    let loaded = user_wallpaper::load(&shared.dir, uid, &PictureLoads::roomy(&shared.dir));
    let id = loaded.as_ref().unwrap().id();
    let _ = greeter.update(crate::Message::UserWallpaperLoaded(uid, loaded));
    id
}

/// With no user tiles, every place the keyboard can go shows a ring. The field
/// is the exception here: its ring comes with iced's own focus, which the
/// effect asks for.
#[test]
fn with_no_tiles_every_key_press_leaves_the_focus_on_something_drawn() {
    let now = Instant::now();
    let mut renderer = renderer("tiny-skia");
    let hidden = GreeterConfig {
        show_user_list: false,
        ..GreeterConfig::default()
    };
    let nobody = Roster { users: Vec::new() };
    for (config, users) in [(hidden, roster()), (GreeterConfig::default(), nobody)] {
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = Theme::index(Mode::Light);
        greeter.reveal = Reveal::new(&config, &state_file::State::default(), now, 0);
        greeter.reveal.set_users(users);
        greeter.reveal.update(Message::Woke, now);
        // Twice round the field and the three power buttons, each way.
        for movement in [Move::Next, Move::Previous] {
            for press in 1..=8 {
                let effect = greeter.reveal.update(Message::FocusMoved(movement), now);
                if matches!(effect, Effect::Focus(_)) {
                    continue;
                }
                assert!(
                    draws_in(&mut renderer, &mut greeter, |t| &mut t
                        .shell
                        .interaction
                        .focus),
                    "{movement:?} {press}: no ring"
                );
            }
        }
    }
}

/// The full name of the account `bob`.
const FULL_NAME: &str = "Robert Tables";

/// What the reveal machine has heard of the users of the machine.
#[derive(Clone, Copy, PartialEq)]
enum Accounts {
    /// `bob` is one, with a full name and a picture.
    Bob,
    /// The list has arrived, and it is empty.
    Empty,
    /// The list never arrives. This is what ships with a hidden list: the
    /// accounts are not looked up (`users::discover`).
    NeverListed,
}

/// A login that ends in a refused password, for a typed `name`, drawn at every
/// step up to that.
fn typed_login(
    renderer: &mut iced::Renderer,
    config: &GreeterConfig,
    accounts: Accounts,
    name: &str,
) -> Vec<(&'static str, Vec<u8>, Vec<String>)> {
    let now = Instant::now();
    let (mut greeter, _) = Greeter::boot();
    greeter.theme = Theme::index(Mode::Light);
    greeter.reveal = Reveal::new(config, &state_file::State::default(), now, 0);
    let mut users = roster();
    users.users[1].display_name = FULL_NAME.to_string();
    if accounts == Accounts::Empty {
        users.users.clear();
    }
    if accounts != Accounts::NeverListed {
        greeter.reveal.set_users(users);
    }

    let mut screens = Vec::new();
    let mut look = |step, greeter: &Greeter| {
        let pixels = draw(renderer, greeter, false);
        screens.push((step, pixels, texts(renderer, greeter)));
    };
    look("rest", &greeter);
    greeter.reveal.update(Message::Woke, now);
    if config.show_user_list {
        let not_listed = Message::TileChosen(Choice::NotListed);
        greeter.reveal.update(not_listed, now);
    }
    let typed = Message::UsernameChanged(name.to_string());
    greeter.reveal.update(typed, now);
    look("typed", &greeter);
    let created = greeter.reveal.update(Message::Submitted, now);
    look("waiting for greetd", &greeter);
    answer(&mut greeter.reveal, &created, question(), now);
    look("password prompt", &greeter);
    let password = Password::new("typed".to_string());
    greeter.reveal.update(Message::Changed(password), now);
    let sent = greeter.reveal.update(Message::Submitted, now);
    look("password sent", &greeter);
    let refused = Step::Failed("No.".to_string());
    answer(&mut greeter.reveal, &sent, refused, now);
    look("password refused", &greeter);
    screens
}

/// Every piece of text that `greeter` shows.
fn texts(renderer: &mut iced::Renderer, greeter: &Greeter) -> Vec<String> {
    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let room = Size::new(SCREEN.width as f32, SCREEN.height as f32);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, renderer, &limits);
    let mut found = Texts::default();
    let layout = Layout::new(&node);
    view.as_widget_mut()
        .operate(&mut tree, layout, renderer, &mut found);
    found.0.into_iter().map(|(text, _)| text).collect()
}

/// Whoever turns the list off does not want the login screen to tell who has
/// an account. So a machine with that account must draw every step exactly as
/// a machine without it, and as the greeter that ships, which gets no list.
#[test]
fn with_the_list_hidden_a_typed_name_looks_the_same_with_and_without_an_account() {
    let mut renderer = renderer("tiny-skia");
    let hidden = GreeterConfig {
        show_user_list: false,
        ..GreeterConfig::default()
    };
    // The clock may move on between two drawings, but only once.
    let different = |renderer: &mut iced::Renderer, other| -> Vec<&'static str> {
        let with = typed_login(renderer, &hidden, Accounts::Bob, "bob");
        let without = typed_login(renderer, &hidden, other, "bob");
        for (step, _, texts) in with[2..].iter().chain(&without[2..]) {
            assert!(texts.iter().any(|text| text == "bob"), "{step}: {texts:?}");
        }
        // At rest, a list that arrives moves the keyboard to a power button,
        // which then shows its label. So the screen at rest of a greeter
        // that never gets a list is its own, and says nothing about anybody.
        let skipped = usize::from(other == Accounts::NeverListed);
        if skipped == 1 {
            let (step, _, texts) = &without[0];
            let names = ["bob", FULL_NAME];
            assert!(
                !texts.iter().any(|text| names.contains(&text.as_str())),
                "{step}: {texts:?}"
            );
        }
        with.iter()
            .zip(&without)
            .skip(skipped)
            .filter(|(with, without)| with != without)
            .map(|(with, _)| with.0)
            .collect()
    };
    for other in [Accounts::Empty, Accounts::NeverListed] {
        let steps = different(&mut renderer, other);
        if !steps.is_empty() {
            let again = different(&mut renderer, other);
            assert_eq!(again, [""; 0], "and before: {steps:?}");
        }
    }
}

/// The counterpart: with the list shown, the account's tile is there for
/// everybody to see, and a typed name still brings up what is on it.
#[test]
fn with_the_list_shown_a_typed_name_brings_up_the_listed_account() {
    let mut renderer = renderer("tiny-skia");
    let config = GreeterConfig::default();
    for (name, header) in [("bob", FULL_NAME), ("nobody", "nobody")] {
        let screens = typed_login(&mut renderer, &config, Accounts::Bob, name);
        for (step, _, texts) in &screens[2..] {
            assert!(texts.iter().any(|text| text == header), "{step}: {texts:?}");
        }
    }
}

/// The text and the field of a login in which greetd sent `message(n)` eight
/// times, each as an error, so that as many as fit the limit are up, and then
/// answered with `last`. A session that crashed puts one more line at the top.
fn after_many_messages(
    renderer: &iced::Renderer,
    screen: Size<u32>,
    message: impl Fn(usize) -> String,
    last: Step,
) -> (Vec<(String, Rectangle)>, Option<Rectangle>) {
    let now = Instant::now();
    let (mut greeter, _) = Greeter::boot();
    let state = state_file::State {
        last_session_started_at: Some(0),
        ..state_file::State::default()
    };
    greeter.reveal = Reveal::new(&GreeterConfig::default(), &state, now, 0);
    greeter.reveal.set_users(roster());
    greeter
        .reveal
        .set_sessions(["Niri", "Sway"].map(session).into());
    greeter.reveal.update(Message::Woke, now);
    let choose = Message::TileChosen(Choice::User(0));
    let mut effect = greeter.reveal.update(choose, now);
    for n in 0..8 {
        let (Effect::CreateSession(request, _) | Effect::Respond(request, _)) = effect else {
            panic!("{effect:?} asks greetd nothing");
        };
        let step = Message::Step(request, Step::Error(message(n)));
        effect = greeter.reveal.update(step, now);
    }
    answer(&mut greeter.reveal, &effect, last, now);

    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let room = Size::new(screen.width as f32, screen.height as f32);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, renderer, &limits);
    let layout = Layout::new(&node);
    let mut texts = Texts::default();
    view.as_widget_mut()
        .operate(&mut tree, layout, renderer, &mut texts);
    let mut field = Field::default();
    view.as_widget_mut()
        .operate(&mut tree, layout, renderer, &mut field);
    (texts.0, field.0)
}

fn is_on(screen: Size<u32>, bounds: Rectangle) -> bool {
    bounds.x >= 0.0
        && bounds.y >= 0.0
        && bounds.x + bounds.width <= screen.width as f32
        && bounds.y + bounds.height <= screen.height as f32
        && bounds.height > 0.0
}

/// greetd and PAM decide how much they say. Four messages as long as one may
/// be, in ordinary words, are all on the screen with everything else.
#[test]
fn the_most_and_longest_messages_are_all_on_the_screen() {
    let renderer = renderer("tiny-skia");
    let long = |n: usize| format!("Message {n}: {}", "the account is locked. ".repeat(20));
    for screen in [Size::new(1280, 720), Size::new(1920, 1080)] {
        for last in [question(), Step::Unavailable(long(9))] {
            let (texts, field) = after_many_messages(&renderer, screen, long, last);
            let messages = texts.iter().filter(|(text, _)| text.starts_with("Message"));
            assert_eq!(messages.count(), 4);
            for (text, bounds) in &texts {
                assert!(
                    is_on(screen, *bounds),
                    "{screen:?}: {text:.20} at {bounds:?}"
                );
            }
            assert!(field.is_none_or(|bounds| is_on(screen, bounds)));
        }
    }
}

/// The widest text there is, on a small screen, may lose the end of the
/// messages, but never pushes the field or a button off the screen.
#[test]
fn messages_never_push_the_field_or_a_button_off_the_screen() {
    let renderer = renderer("tiny-skia");
    let wide = |n: usize| format!("{n} {}\n{}", "W".repeat(150), "W ".repeat(150));
    for screen in [SCREEN, Size::new(1024, 600)] {
        for last in [question(), Step::Unavailable(wide(9))] {
            let (texts, field) = after_many_messages(&renderer, screen, wide, last);
            for (text, bounds) in texts.iter().filter(|(text, _)| !text.contains("WWW")) {
                assert!(
                    is_on(screen, *bounds),
                    "{screen:?}: {text:.20} at {bounds:?}"
                );
            }
            if let Some(bounds) = field {
                assert!(is_on(screen, bounds), "{screen:?}: the field at {bounds:?}");
            }
        }
    }
}

/// libmidgard sets no upper limit on a theme's line height. Nothing on these
/// screens uses it, so even a huge one must change nothing. If this fails,
/// something started to use it, and it needs a limit in `system_theme.rs`.
#[test]
fn a_huge_line_height_does_not_change_any_screen() {
    let mut renderer = renderer("tiny-skia");
    for Screen { name, mut greeter } in every_screen() {
        // The clock on the screen may move on between two drawings, so
        // compare within one minute; it can only move on once.
        let same = (0..2).any(|_| {
            greeter.theme = Theme::index(Mode::Light);
            let normal = draw(&mut renderer, &greeter, true);
            greeter.theme.typography.line_height = f32::MAX;
            draw(&mut renderer, &greeter, true) == normal
        });
        assert!(same, "{name} changed");
    }
}

/// The corners and lines that a theme file sets and these screens draw.
fn theme_with(radius: &str, control: &str, ring: &str, offset: &str) -> String {
    format!(
        "[geometry.radius]\navatar = {radius}\ncontrol = {radius}\nrow = {radius}\n\
         tile = {radius}\n[geometry.stroke]\nhairline = {control}\n\
         control_border = {control}\nring = {ring}\nring_offset = {offset}\n"
    )
}

/// The software renderer panics on some corners and lines. Whatever a theme
/// file asks for, the theme that comes out of loading it must draw. The first
/// two are refused; the others are the ends of what is accepted.
#[test]
fn no_corner_or_line_in_a_theme_file_makes_a_screen_panic() {
    let machine = Machine::new("draw");
    let mut renderer = renderer("tiny-skia");
    let mut screens = every_screen();
    for (extra, id) in [
        (theme_with("-inf", "1", "2", "2"), "index"),
        (theme_with("-3.4e38", "1", "2", "2"), "index"),
        (theme_with("0", "-1000", "0", "-1000"), "mine"),
        (theme_with("1e30", "24", "24", "64"), "mine"),
    ] {
        machine.select_index_with(&extra);
        let (theme, _) = machine.load();
        for Screen { greeter, .. } in &mut screens {
            greeter.theme = theme.clone();
            draw(&mut renderer, greeter, true);
            draw(&mut renderer, greeter, false);
        }
        assert_eq!(theme.id.as_str(), id, "{extra}");
    }
}

// ---- The top-right cluster -------------------------------------------

/// Window sizes in logical pixels: landscape, the portrait size the fault was
/// seen at, and both at a scale of 1.5.
const ROOMS: [Size; 4] = [
    Size::new(1920.0, 1080.0),
    Size::new(1238.0, 1457.0),
    Size::new(1280.0, 720.0),
    Size::new(825.3, 971.3),
];

/// What the battery reads in these tests.
const READING: &str = "55%";

/// Errors logind could give: short, several lines long, and one long word.
fn power_errors() -> [String; 3] {
    [
        "No.".to_string(),
        "Could not suspend: the operation was refused by another program. ".repeat(6),
        format!("Could not suspend: {}", "org.example.Refused".repeat(20)),
    ]
}

/// Every piece of text on the screen and where it is.
#[derive(Default)]
struct Texts(Vec<(String, Rectangle)>);

impl Operation for Texts {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_string(), bounds));
    }
}

/// The boxes in the layout that are squares of `side`.
fn squares(layout: Layout<'_>, side: f32, found: &mut Vec<Rectangle>) {
    let bounds = layout.bounds();
    if bounds.size() == Size::new(side, side) {
        found.push(bounds);
    }
    for child in layout.children() {
        squares(child, side, found);
    }
}

/// Where the parts of the cluster are.
struct Cluster {
    reading: Option<Rectangle>,
    buttons: Vec<Rectangle>,
    icons: Vec<Rectangle>,
    error: Option<Rectangle>,
}

/// Lays out the screen at rest and finds the cluster.
fn cluster(theme: &Theme, room: Size, battery: bool, error: Option<&str>) -> Cluster {
    let (mut greeter, _) = Greeter::boot();
    greeter.theme = theme.clone();
    if battery {
        greeter.battery = Battery::discharging(55.0);
    }
    if let Some(error) = error {
        let failed = Message::PowerCompleted(Err(error.to_string()));
        greeter.reveal.update(failed, Instant::now());
    }

    let renderer = renderer("tiny-skia");
    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
    let layout = Layout::new(&node);
    let mut texts = Texts::default();
    view.as_widget_mut()
        .operate(&mut tree, layout, &renderer, &mut texts);

    let find = |wanted: &str| {
        texts
            .0
            .iter()
            .find(|(text, _)| text == wanted)
            .map(|(_, bounds)| *bounds)
    };
    let (mut buttons, mut icons) = (Vec::new(), Vec::new());
    squares(layout, theme.sizes.bare_icon_target, &mut buttons);
    squares(layout, theme.sizes.icon_bare, &mut icons);
    assert_eq!((buttons.len(), icons.len()), (3, 3));
    Cluster {
        reading: find(READING),
        buttons,
        icons,
        error: error.and_then(find),
    }
}

/// The space around a button for a focus ring drawn outside it.
fn ring_room(theme: &Theme) -> f32 {
    if theme.geometry.stroke.ring_offset > 0.0 {
        midgard::style::container::focus_frame_padding(theme)
    } else {
        0.0
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.5
}

fn both_themes() -> [Theme; 2] {
    [Theme::index(Mode::Light), Theme::classic(Mode::Dark)]
}

#[test]
fn battery_and_power_buttons_sit_together_at_the_top_right() {
    for theme in both_themes() {
        for room in ROOMS {
            let found = cluster(&theme, room, true, None);
            let frame = ring_room(&theme);
            let edge = theme.sizes.popover_padding + frame;
            let gap = theme.sizes.lock_stack_gap;
            let [first, second, third] = found.buttons[..] else {
                panic!("three buttons");
            };
            assert!(close(third.x + third.width, room.width - edge), "{room:?}");
            assert!(close(third.y, edge), "{room:?}");
            assert!(close(second.x - first.x - first.width, gap + 2.0 * frame));
            assert!(close(third.x - second.x - second.width, gap + 2.0 * frame));
            let reading = found.reading.expect("a battery reading");
            assert!(close(first.x - reading.x - reading.width, gap + frame));
        }
    }
}

#[test]
fn the_battery_reading_lines_up_with_the_power_icons() {
    for theme in both_themes() {
        for room in ROOMS {
            let found = cluster(&theme, room, true, None);
            let reading = found.reading.expect("a battery reading");
            for icon in found.icons {
                assert!(
                    close(reading.center_y(), icon.center_y()),
                    "{} {room:?}: {} and {}",
                    theme.id,
                    reading.center_y(),
                    icon.center_y()
                );
            }
        }
    }
}

#[test]
fn a_power_error_moves_nothing_and_is_not_cut() {
    for theme in both_themes() {
        for room in ROOMS {
            for battery in [true, false] {
                let rest = cluster(&theme, room, battery, None);
                for error in power_errors() {
                    let failed = cluster(&theme, room, battery, Some(&error));
                    assert_eq!(failed.buttons, rest.buttons, "{room:?} {error}");
                    assert_eq!(failed.reading, rest.reading, "{room:?} {error}");

                    let line = failed.error.expect("the error is on screen");
                    let edge = theme.sizes.popover_padding;
                    assert!(close(line.x + line.width, room.width - edge), "{line:?}");
                    assert!(line.x >= edge - 0.5, "{room:?} {line:?}");
                    let button = rest.buttons.first().expect("a button");
                    assert!(line.y >= button.y + button.height, "{line:?}");
                }
            }
        }
    }
}

// ---- The session pills -----------------------------------------------

/// Names to put in the pills: a plain one, one with letters that go below the
/// line, and a long one.
const PILL_NAMES: [&str; 3] = ["Niri", "gypsy", "Plasma on Wayland with software rendering"];

#[test]
fn session_names_sit_in_the_middle_of_their_pills_and_are_not_cut() {
    let room = Size::new(1238.0, 1457.0);
    let now = Instant::now();
    for theme in both_themes() {
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = theme.clone();
        greeter.reveal.set_users(roster());
        greeter.reveal.set_sessions(PILL_NAMES.map(session).into());
        greeter.reveal.update(Message::Woke, now);

        let renderer = renderer("tiny-skia");
        let mut view = greeter.view();
        let mut tree = Tree::new(&view);
        let limits = layout::Limits::new(Size::ZERO, room);
        let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let mut texts = Texts::default();
        view.as_widget_mut()
            .operate(&mut tree, layout, &renderer, &mut texts);

        let mut pills = Vec::new();
        boxes_of_height(layout, theme.sizes.list_row, &mut pills);
        let size = theme.typography.role(TypeRole::Body).size;
        let line = f32::from(LineHeight::default().to_absolute(Pixels(size)));

        for name in PILL_NAMES {
            let (_, text) = texts
                .0
                .iter()
                .find(|(text, _)| text == name)
                .expect("a pill for every session");
            // The pill is the box as wide as its name and the padding on
            // both sides; the row that holds all the pills is as tall.
            let width = text.width + 2.0 * theme.sizes.popover_padding;
            let pill = pills
                .iter()
                .find(|pill| close(pill.width, width) && pill.contains(text.center()))
                .expect("the name is in a pill of the theme's row height");
            let found = format!("{} {name}: {text:?} in {pill:?}", theme.id);
            // One whole line: less is cut, more has wrapped.
            assert!(close(text.height, line), "{found}");
            assert!(close(text.center_y(), pill.center_y()), "{found}");
            assert!(close(text.center_x(), pill.center_x()), "{found}");
        }
    }
}

/// The boxes in the layout that are `height` tall.
fn boxes_of_height(layout: Layout<'_>, height: f32, found: &mut Vec<Rectangle>) {
    let bounds = layout.bounds();
    if close(bounds.height, height) {
        found.push(bounds);
    }
    for child in layout.children() {
        boxes_of_height(child, height, found);
    }
}

// ---- The power icons over a wallpaper --------------------------------

/// The least contrast that lets an icon be seen (WCAG 2.1, non-text).
const ICON_CONTRAST: f64 = 3.0;

fn every_look() -> [Theme; 4] {
    [
        Theme::index(Mode::Light),
        Theme::index(Mode::Dark),
        Theme::classic(Mode::Light),
        Theme::classic(Mode::Dark),
    ]
}

/// A wallpaper of the given gray levels, one for each pixel. It is a tenth of
/// the screen in each direction, so `mixed` gives squares of ten pixels, and
/// every power icon has both white and black behind it.
fn wallpaper(gray: fn(u32, u32) -> u8) -> iced::widget::image::Handle {
    let (width, height) = (SCREEN.width / 10, SCREEN.height / 10);
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let level = gray(x, y);
            [level, level, level, 255]
        })
        .collect::<Vec<_>>();
    iced::widget::image::Handle::from_rgba(width, height, pixels)
}

type Wallpaper = (&'static str, Option<fn(u32, u32) -> u8>);

const WALLPAPERS: [Wallpaper; 4] = [
    ("no wallpaper", None),
    ("white", Some(|_, _| 255)),
    ("black", Some(|_, _| 0)),
    ("mixed", Some(|x, y| if (x + y) % 2 == 0 { 255 } else { 0 })),
];

fn pixel(pixels: &[u8], x: u32, y: u32) -> ThemeColor {
    let at = (y * SCREEN.width + x) as usize * 4;
    ThemeColor::rgb(pixels[at], pixels[at + 1], pixels[at + 2])
}

fn contrast(a: ThemeColor, b: ThemeColor) -> f64 {
    let (a, b) = (a.relative_luminance(), b.relative_luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Where the three power icons are on the screen that [`draw`] draws.
fn icon_boxes(renderer: &iced::Renderer, greeter: &Greeter) -> Vec<Rectangle> {
    let room = Size::new(SCREEN.width as f32, SCREEN.height as f32);
    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, renderer, &limits);
    let mut icons = Vec::new();
    squares(
        Layout::new(&node),
        greeter.theme.sizes.icon_bare,
        &mut icons,
    );
    assert_eq!(icons.len(), 3);
    icons
}

/// Draws `greeter` and measures each power icon: its color against what is
/// behind it, taken at the corners of its box, where no glyph reaches. A color
/// that lets the background through is blended with it first. Returns the
/// lowest of those contrasts. `tints` has the color of each icon.
fn icon_contrast(renderer: &mut iced::Renderer, greeter: &Greeter, tints: [ThemeColor; 3]) -> f64 {
    let pixels = draw(renderer, greeter, false);
    let mut lowest = f64::MAX;
    for (icon, tint) in icon_boxes(renderer, greeter).into_iter().zip(tints) {
        // One pixel inside the box, whose edges may lie between two pixels.
        let (left, top) = (icon.x.ceil() as u32, icon.y.ceil() as u32);
        let right = (icon.x + icon.width).floor() as u32 - 1;
        let bottom = (icon.y + icon.height).floor() as u32 - 1;
        for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let behind = pixel(&pixels, x, y);
            lowest = lowest.min(contrast(tint.over(behind), behind));
        }
    }
    lowest
}

/// The screens to measure, with the color of each power icon on them.
fn power_screens(theme: &Theme) -> [(&'static str, Greeter, [ThemeColor; 3]); 3] {
    let plain = theme.shell.text.tertiary;
    let live = theme.shell.interaction.accent_text;
    let screen = |steps: &[Message]| {
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = theme.clone();
        greeter.reveal.set_users(roster());
        for message in steps {
            greeter.reveal.update(message.clone(), Instant::now());
        }
        greeter
    };
    let armed = Message::PowerChosen(PowerAction::Reboot);
    let tints = power::ALL.map(|action| {
        if action == PowerAction::Reboot {
            live
        } else {
            plain
        }
    });
    [
        ("rest", screen(&[]), [plain; 3]),
        ("awake", screen(&[Message::Woke]), [plain; 3]),
        ("rest, a button armed", screen(&[armed]), tints),
    ]
}

#[test]
fn the_power_icons_are_clear_over_any_wallpaper() {
    let mut renderer = renderer("tiny-skia");
    for theme in every_look() {
        for (name, gray) in WALLPAPERS {
            for (screen, mut greeter, tints) in power_screens(&theme) {
                greeter.backdrop.machine_loaded(gray.map(wallpaper));
                let lowest = icon_contrast(&mut renderer, &greeter, tints);
                assert!(
                    lowest >= ICON_CONTRAST,
                    "{} {:?}, {name}, {screen}: {lowest:.2}:1",
                    theme.id,
                    theme.mode
                );
            }
        }
    }
}

/// The band must not lie over the icons. The icons get a color that nothing
/// else on the screen has, and it must be on the screen as it is.
#[test]
fn the_power_icons_are_over_the_band() {
    let marker = ThemeColor::rgb(255, 0, 255);
    let mut renderer = renderer("tiny-skia");
    for mut theme in every_look() {
        theme.shell.text.tertiary = marker;
        for (screen, mut greeter, _) in power_screens(&theme).into_iter().take(2) {
            greeter.backdrop.machine_loaded(Some(wallpaper(|_, _| 255)));
            let pixels = draw(&mut renderer, &greeter, false);
            for icon in icon_boxes(&renderer, &greeter) {
                let found = (icon.y as u32..(icon.y + icon.height) as u32).any(|y| {
                    (icon.x as u32..(icon.x + icon.width) as u32)
                        .any(|x| pixel(&pixels, x, y) == marker)
                });
                assert!(found, "{} {:?}, {screen}: {icon:?}", theme.id, theme.mode);
            }
        }
    }
}

/// Halfway from a white picture of the machine's to the selected user's own.
#[tokio::test]
async fn the_power_icons_are_clear_during_a_fade() {
    let shared = Shared::new();
    shared.write(encoded(8, 8, image::ImageFormat::Png));
    let mut renderer = renderer("tiny-skia");
    for theme in every_look() {
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = theme.clone();
        greeter.config.user_wallpaper_dir = shared.dir.clone();
        greeter.backdrop.machine_loaded(Some(wallpaper(|_, _| 255)));
        let mut users = roster();
        users.users[0].uid = shared.uid;
        let _ = greeter.update(crate::Message::UsersLoaded(users));
        let picture = after_the_load(&mut greeter, shared.uid, &shared);
        let now = Instant::now();
        greeter.backdrop.uploaded(picture, &greeter.theme, now);
        let half = greeter.theme.motion.wake.duration / 2;
        greeter
            .backdrop
            .advance(&greeter.theme, now + Duration::from_millis(half.into()));
        assert!(greeter.backdrop.is_fading());

        let tints = [theme.shell.text.tertiary; 3];
        let lowest = icon_contrast(&mut renderer, &greeter, tints);
        assert!(
            lowest >= ICON_CONTRAST,
            "{} {:?}: {lowest:.2}:1",
            theme.id,
            theme.mode
        );
    }
}

/// The band reaches the clock on a low screen. The clock is drawn over it.
#[test]
fn the_clock_is_over_the_band_on_a_low_screen() {
    let low = Size::new(900, 320);
    let mut renderer = renderer("tiny-skia");
    for theme in every_look() {
        let (mut greeter, _) = Greeter::boot();
        greeter.theme = theme.clone();
        greeter.backdrop.machine_loaded(Some(wallpaper(|_, _| 255)));
        let pixels = draw_on(&mut renderer, &greeter, false, low);
        let text = theme.shell.text.primary;
        // The middle of the screen, away from the power buttons.
        let found = (0..low.height).any(|y| {
            (200..600).any(|x| {
                let at = pixel(&pixels, x, y);
                at == ThemeColor::rgb(text.r, text.g, text.b)
            })
        });
        assert!(found, "{} {:?}: the clock is dimmed", theme.id, theme.mode);
    }
}

/// What a click or a tap at `point` sends, and whether a widget took it.
fn press(greeter: &Greeter, point: Point, touch_screen: bool) -> (Vec<crate::Message>, bool) {
    let renderer = renderer("tiny-skia");
    let room = Size::new(SCREEN.width as f32, SCREEN.height as f32);
    let bounds = Rectangle::with_size(room);
    let mut view = greeter.view();
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, room);
    let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
    let events = if touch_screen {
        let id = touch::Finger(0);
        [
            Event::Touch(touch::Event::FingerPressed {
                id,
                position: point,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id,
                position: point,
            }),
        ]
    } else {
        [
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]
    };
    let mut messages = Vec::new();
    let mut taken = false;
    for event in events {
        let mut shell = Shell::new(&mut messages);
        view.as_widget_mut().update(
            &mut tree,
            &event,
            Layout::new(&node),
            mouse::Cursor::Available(point),
            &renderer,
            &mut clipboard::Null,
            &mut shell,
            &bounds,
        );
        taken |= shell.is_event_captured();
    }
    drop(view);
    (messages, taken)
}

/// The band takes no click and no tap: one beside the buttons is left for the
/// wake listener, and one on a button still presses it.
#[test]
fn the_band_takes_no_click_or_tap() {
    let (greeter, _) = Greeter::boot();
    let renderer = renderer("tiny-skia");
    let icons = icon_boxes(&renderer, &greeter);
    for touch_screen in [false, true] {
        let row = icons[0].center_y();
        let (messages, taken) = press(&greeter, Point::new(40.0, row), touch_screen);
        assert!(messages.is_empty() && !taken, "{messages:?}");

        for (icon, action) in icons.iter().zip(power::ALL) {
            let (messages, _) = press(&greeter, icon.center(), touch_screen);
            let chosen = messages.iter().any(|message| {
                matches!(message, crate::Message::Reveal(Message::PowerChosen(it)) if *it == action)
            });
            assert!(chosen, "{action:?}: {messages:?}");
        }
    }
}
