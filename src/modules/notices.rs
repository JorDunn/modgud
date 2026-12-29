//! The lines under the field: what greetd and PAM say, and the greeter's own
//! errors.
//!
//! One login can send several of them before it asks for something or ends.
//! `pam_faillock`, for one, says that an account is locked in one message and
//! for how long in the next. So they are kept as a list, oldest first.
//!
//! The list is small on purpose. It is drawn on a login screen, under a field
//! that must stay on that screen, and its text comes from whatever PAM modules
//! the machine has.

/// The most messages on the screen at once.
const MAX_NOTICES: usize = 4;

/// The most characters of one message.
const MAX_CHARS: usize = 200;

/// Whether a line of text tells the user that something went wrong. It only
/// picks the color; no transition looks at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

/// One message, with its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    kind: NoticeKind,
    text: String,
    /// The greeter's own "Incorrect password." line, which is out of date as
    /// soon as a login succeeds. greetd's lines and the greeter's other
    /// errors are not marked.
    refusal: bool,
}

impl Notice {
    pub fn info(text: String) -> Self {
        Notice {
            kind: NoticeKind::Info,
            text,
            refusal: false,
        }
    }

    pub fn error(text: String) -> Self {
        Notice {
            kind: NoticeKind::Error,
            text,
            refusal: false,
        }
    }

    /// The error line for a wrong password.
    pub fn refused(text: String) -> Self {
        Notice {
            refusal: true,
            ..Notice::error(text)
        }
    }
}

/// The messages on the screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notices {
    lines: Vec<Notice>,
    /// The lines are left over from the login before this one. They stay up to
    /// be read, and the first new one replaces them all.
    earlier: bool,
}

impl Notices {
    /// Adds a message below the others.
    ///
    /// A blank one adds nothing. One that is on the screen already moves to the
    /// bottom instead of showing twice. Over [`MAX_NOTICES`], the oldest
    /// information goes, so that an error is never pushed out by anything but
    /// a newer error.
    pub fn push(&mut self, mut notice: Notice) {
        self.drop_earlier();
        notice.text = shorten(&notice.text);
        if notice.text.is_empty() {
            return;
        }
        self.lines
            .retain(|line| (line.kind, &line.text) != (notice.kind, &notice.text));
        self.lines.push(notice);
        if self.lines.len() > MAX_NOTICES {
            let oldest_info = self
                .lines
                .iter()
                .position(|line| line.kind == NoticeKind::Info);
            // `remove` panics out of range. The list is longer than
            // `MAX_NOTICES` here, so both positions are in it.
            self.lines.remove(oldest_info.unwrap_or(0));
        }
    }

    pub fn clear(&mut self) {
        *self = Notices::default();
    }

    /// Writes the failure countdown into its own line, and leaves the other
    /// lines alone.
    pub fn count_down(&mut self, text: String) {
        match self.lines.iter_mut().find(|line| line.refusal) {
            Some(line) => line.text = text,
            None => self.push(Notice::refused(text)),
        }
    }

    /// Marks every line as left over from an earlier login.
    pub fn keep_from_earlier_login(&mut self) {
        self.earlier = true;
    }

    /// Removes the lines of an earlier login, if that is what is up.
    pub fn drop_earlier(&mut self) {
        if self.earlier {
            self.clear();
        }
    }

    /// The login was accepted: nothing of a refused password stays.
    pub fn drop_refusal(&mut self) {
        self.drop_earlier();
        self.lines.retain(|line| !line.refusal);
    }

    /// Every line, from top to bottom.
    pub fn lines(&self) -> impl Iterator<Item = (NoticeKind, &str)> {
        self.lines
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
    }
}

/// `text` as one message may take: at most two rows and [`MAX_CHARS`]
/// characters. Further line breaks become spaces, and a cut ends in an
/// ellipsis. Counted in `char`s, so a cut never splits one in half.
fn shorten(text: &str) -> String {
    // Everything that the text renderer may start a new row at.
    let mut rows = text
        .split([
            '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .map(str::trim)
        .filter(|row| !row.is_empty());
    let mut short = rows.next().unwrap_or_default().to_string();
    let rest = rows.collect::<Vec<_>>().join(" ");
    if !rest.is_empty() {
        short.push('\n');
        short.push_str(&rest);
    }
    if short.chars().count() > MAX_CHARS {
        short = short.chars().take(MAX_CHARS - 1).collect();
        short.push('\u{2026}');
    }
    short
}
