//! Keyboard focus: what can be focused on the greeter, and in what order.
//!
//! PLAN.md's Stage 5 bullet 1 asks for `FocusTarget { Tile(usize),
//! NotListed, Field, Session(usize), Power(PowerAction) }` "with Tab /
//! Shift-Tab / arrow traversal as pure functions, unit-tested". Everything
//! in this file is exactly that: no iced types, no state machine, no
//! rendering — a description of what is on screen ([`Layout`]) and pure
//! functions over it.
//!
//! # Why the traversal is ours and not iced's
//!
//! iced has `focus_next`/`focus_previous` operations, but they walk the
//! widget tree in construction order and know nothing about rows. The
//! greeter's ring is two-dimensional (a strip of user tiles, then the
//! field, then session pills, then the power cluster), and the §4 focus
//! ring is drawn by `saola_theme::style::button::selection_tile`'s own
//! `focused` parameter — which needs *this* crate to say which target has
//! focus. So focus is app state, and this module is the only thing that
//! moves it.
//!
//! The one exception is the text field: a `text_input` only receives
//! keystrokes when iced itself considers it focused, so whenever
//! [`FocusTarget::Field`] becomes the focused target the reveal machine
//! also emits `Effect::Focus(..)` to hand iced's own focus to the field.
//!
//! # Rows
//!
//! ```text
//! row 0   [ tile 0 ] [ tile 1 ] … [ Not listed? ]
//! row 1   [ the username / password field       ]
//! row 2   [ session pill 0 ] [ session pill 1 ] …   (Stage 7)
//! row 3   [ power ] [ reboot ] [ suspend ]          (Stage 6)
//! ```
//!
//! Tab walks that whole list in order and wraps; Left/Right wrap inside one
//! row; Up/Down step between rows and clamp at the ends (a ring that wrapped
//! vertically *and* horizontally is disorienting, and the top and bottom
//! rows are where a keyboard user most often lands).
//!
//! The power cluster is drawn top-right but comes *last* in the ring: the
//! tiles are what a login starts with, and "controls last" is the
//! conventional order. Up from the tile row therefore stays on the tile row
//! rather than jumping to the power buttons.

/// The three logind actions §7's power cluster offers.
///
/// **Stage 6 owns this type** (PLAN.md's module map puts it in
/// `modules/power.rs`, which does not exist yet). It lives here because
/// [`FocusTarget::Power`] is part of *this* stage's binding contract and
/// cannot name a type from a module that has not been written. Stage 6
/// should move it to `modules::power` and re-export or import it here —
/// nothing in this file depends on where it lives, and no power action is
/// executed anywhere in this stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Stage 6: modules::power is what constructs these
pub enum PowerAction {
    PowerOff,
    Reboot,
    Suspend,
}

/// One thing the keyboard can be on.
///
/// `Tile(usize)` and `Session(usize)` index into the roster and the session
/// list respectively; both are validated against the live [`Layout`] on
/// every traversal (see [`advance`]), so a stale index from a roster that
/// changed under the user cannot strand focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTarget {
    /// User tile `n`.
    Tile(usize),
    /// The "Not listed?" tile, which opens the username field.
    NotListed,
    /// The one text field on screen — the username field while it is open,
    /// otherwise the greetd prompt's answer field. Only ever one of the two
    /// exists at a time, so they share a target.
    Field,
    /// Session pill `n` (Stage 7 renders these; traversal already handles
    /// them).
    Session(usize),
    /// A power button (Stage 6 renders these).
    Power(PowerAction),
}

/// What is on screen right now, as far as focus is concerned. Built fresh
/// from the reveal machine's state on every traversal — never stored, so it
/// cannot go stale.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// How many user tiles are drawn (0 when `show_user_list #false`, or
    /// while discovery has not resolved yet).
    pub tiles: usize,
    /// Whether the "Not listed?" tile is drawn.
    pub not_listed: bool,
    /// Whether a text field is drawn.
    pub field: bool,
    /// How many session pills are drawn (Stage 7).
    pub sessions: usize,
    /// The power buttons, in the order they are drawn (Stage 6).
    pub power: Vec<PowerAction>,
}

/// One keyboard traversal step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// Tab.
    Next,
    /// Shift-Tab.
    Previous,
    Left,
    Right,
    Up,
    Down,
}

impl Layout {
    /// The rows of the diagram in this module's doc comment, with empty
    /// rows omitted entirely — an absent row must not swallow an Up or Down
    /// step.
    pub fn rows(&self) -> Vec<Vec<FocusTarget>> {
        let mut rows = Vec::new();

        let mut tiles: Vec<FocusTarget> = (0..self.tiles).map(FocusTarget::Tile).collect();
        if self.not_listed {
            tiles.push(FocusTarget::NotListed);
        }
        if !tiles.is_empty() {
            rows.push(tiles);
        }

        if self.field {
            rows.push(vec![FocusTarget::Field]);
        }

        if self.sessions > 0 {
            rows.push((0..self.sessions).map(FocusTarget::Session).collect());
        }

        if !self.power.is_empty() {
            rows.push(self.power.iter().copied().map(FocusTarget::Power).collect());
        }

        rows
    }

    /// Every target, in Tab order.
    pub fn order(&self) -> Vec<FocusTarget> {
        self.rows().into_iter().flatten().collect()
    }

    /// Whether `target` is actually on screen.
    pub fn contains(&self, target: FocusTarget) -> bool {
        self.order().contains(&target)
    }

    /// Where focus goes when it has nowhere sensible to be — the first
    /// tile, or the first target of whatever is drawn instead.
    pub fn first(&self) -> Option<FocusTarget> {
        self.order().first().copied()
    }

    /// `current`'s (row, column) coordinates, if it is on screen.
    fn position(&self, current: FocusTarget) -> Option<(usize, usize)> {
        self.rows()
            .into_iter()
            .enumerate()
            .find_map(|(row, cells)| {
                cells
                    .iter()
                    .position(|cell| *cell == current)
                    .map(|column| (row, column))
            })
    }
}

/// Move focus one step. Returns `None` only when nothing at all is
/// focusable; a `current` that is no longer on screen falls back to
/// [`Layout::first`] rather than stranding the keyboard.
///
/// Pure: no state, no time, no iced. Every edge case in this module's tests
/// is a call to this one function.
pub fn advance(layout: &Layout, current: FocusTarget, movement: Move) -> Option<FocusTarget> {
    let rows = layout.rows();
    if rows.is_empty() {
        return None;
    }

    let Some((row, column)) = layout.position(current) else {
        return layout.first();
    };

    match movement {
        Move::Next | Move::Previous => {
            let order = layout.order();
            let index = order.iter().position(|target| *target == current)?;
            let len = order.len();
            // `+ len - 1` rather than `- 1`: usize arithmetic, and index 0
            // going backwards must land on the last entry, not underflow.
            let next = match movement {
                Move::Next => (index + 1) % len,
                _ => (index + len - 1) % len,
            };
            order.get(next).copied()
        }

        Move::Left | Move::Right => {
            let cells = rows.get(row)?;
            let len = cells.len();
            let next = match movement {
                Move::Right => (column + 1) % len,
                _ => (column + len - 1) % len,
            };
            cells.get(next).copied()
        }

        Move::Up | Move::Down => {
            // Clamped, not wrapped — see this module's doc comment.
            let target_row = match movement {
                Move::Up => row.saturating_sub(1),
                _ => (row + 1).min(rows.len().saturating_sub(1)),
            };
            let cells = rows.get(target_row)?;
            // A shorter row keeps the rightmost cell rather than losing
            // focus: Session(1) → Up → Field, not `None`.
            let column = column.min(cells.len().saturating_sub(1));
            cells.get(column).copied()
        }
    }
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and Stage 5's verify command enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn full() -> Layout {
        Layout {
            tiles: 2,
            not_listed: true,
            field: true,
            sessions: 2,
            power: vec![PowerAction::PowerOff, PowerAction::Reboot],
        }
    }

    #[test]
    fn tab_walks_every_target_in_visual_order_and_wraps() {
        let layout = full();
        let order = layout.order();
        assert_eq!(
            order,
            vec![
                FocusTarget::Tile(0),
                FocusTarget::Tile(1),
                FocusTarget::NotListed,
                FocusTarget::Field,
                FocusTarget::Session(0),
                FocusTarget::Session(1),
                FocusTarget::Power(PowerAction::PowerOff),
                FocusTarget::Power(PowerAction::Reboot),
            ]
        );

        let mut current = FocusTarget::Tile(0);
        for expected in order.iter().skip(1).chain(order.first()) {
            current = advance(&layout, current, Move::Next).expect("a target");
            assert_eq!(current, *expected);
        }
    }

    #[test]
    fn shift_tab_walks_backwards_and_wraps() {
        let layout = full();
        assert_eq!(
            advance(&layout, FocusTarget::Tile(1), Move::Previous),
            Some(FocusTarget::Tile(0))
        );
        assert_eq!(
            advance(&layout, FocusTarget::Tile(0), Move::Previous),
            Some(FocusTarget::Power(PowerAction::Reboot))
        );
    }

    #[test]
    fn left_and_right_wrap_within_a_row() {
        let layout = full();
        assert_eq!(
            advance(&layout, FocusTarget::Tile(0), Move::Right),
            Some(FocusTarget::Tile(1))
        );
        assert_eq!(
            advance(&layout, FocusTarget::NotListed, Move::Right),
            Some(FocusTarget::Tile(0))
        );
        assert_eq!(
            advance(&layout, FocusTarget::Tile(0), Move::Left),
            Some(FocusTarget::NotListed)
        );
    }

    #[test]
    fn up_and_down_move_between_rows_and_clamp_at_the_ends() {
        let layout = full();
        assert_eq!(
            advance(&layout, FocusTarget::Tile(1), Move::Down),
            Some(FocusTarget::Field)
        );
        assert_eq!(
            advance(&layout, FocusTarget::Field, Move::Down),
            Some(FocusTarget::Session(0))
        );
        assert_eq!(
            advance(&layout, FocusTarget::Field, Move::Up),
            Some(FocusTarget::Tile(0))
        );
        // The top row has nothing above it, and the bottom row nothing
        // below: both clamp rather than wrap.
        assert_eq!(
            advance(&layout, FocusTarget::Tile(0), Move::Up),
            Some(FocusTarget::Tile(0))
        );
        assert_eq!(
            advance(&layout, FocusTarget::Power(PowerAction::Reboot), Move::Down),
            Some(FocusTarget::Power(PowerAction::Reboot))
        );
    }

    #[test]
    fn a_column_index_is_clamped_when_the_next_row_is_shorter() {
        let layout = full();
        // Session(1) is column 1; the field row has a single column.
        assert_eq!(
            advance(&layout, FocusTarget::Session(1), Move::Up),
            Some(FocusTarget::Field)
        );
    }

    #[test]
    fn an_empty_layout_has_nowhere_to_go() {
        let layout = Layout::default();
        assert!(layout.order().is_empty());
        assert_eq!(advance(&layout, FocusTarget::Field, Move::Next), None);
        assert_eq!(layout.first(), None);
    }

    #[test]
    fn a_target_that_is_not_in_the_layout_falls_back_to_the_first_one() {
        // The roster shrank (discovery resolved late) while focus sat on a
        // tile that no longer exists — traversal must not strand focus.
        let layout = Layout {
            tiles: 1,
            not_listed: true,
            ..Layout::default()
        };
        assert_eq!(
            advance(&layout, FocusTarget::Tile(7), Move::Next),
            Some(FocusTarget::Tile(0))
        );
        assert_eq!(
            advance(&layout, FocusTarget::Session(0), Move::Left),
            Some(FocusTarget::Tile(0))
        );
    }

    #[test]
    fn a_single_target_row_stays_put_under_every_movement() {
        let layout = Layout {
            field: true,
            ..Layout::default()
        };
        for movement in [
            Move::Next,
            Move::Previous,
            Move::Left,
            Move::Right,
            Move::Up,
            Move::Down,
        ] {
            assert_eq!(
                advance(&layout, FocusTarget::Field, movement),
                Some(FocusTarget::Field),
                "{movement:?} moved off the only focusable target"
            );
        }
    }

    #[test]
    fn the_tile_row_holds_the_not_listed_entry_even_with_no_tiles() {
        let layout = Layout {
            not_listed: true,
            field: true,
            ..Layout::default()
        };
        assert_eq!(
            layout.order(),
            vec![FocusTarget::NotListed, FocusTarget::Field]
        );
        assert_eq!(layout.first(), Some(FocusTarget::NotListed));
    }

    #[test]
    fn containment_is_checked_against_the_live_layout() {
        let layout = Layout {
            tiles: 1,
            ..Layout::default()
        };
        assert!(layout.contains(FocusTarget::Tile(0)));
        assert!(!layout.contains(FocusTarget::Tile(1)));
        assert!(!layout.contains(FocusTarget::NotListed));
        assert!(!layout.contains(FocusTarget::Power(PowerAction::Suspend)));
    }
}
