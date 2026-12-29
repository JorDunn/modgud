//! The threads that read pictures, and what to do when one of them keeps this
//! process from ending.
//!
//! # A read that nothing can stop
//!
//! Reading a file can block, so each load has a plain thread of its own.
//! Usually such a thread ends with the process: when `main` returns, the kernel
//! kills it, wherever it is. But a program can provide a file system (FUSE), and
//! if that program has taken a read and never answers, the kernel lets nothing
//! interrupt the thread, not even SIGKILL. The process then stays until the file
//! system answers or is gone, although `main` has returned long ago.
//!
//! # Why that matters
//!
//! greetd starts the user's session when the greeter's niri has ended, and the
//! shell in `contrib/niri-greeter.kdl` tells niri to quit when Modgud has ended.
//! With such a thread Modgud does not end, so the shell waits. greetd gives up
//! after 5 seconds and ends niri itself, at every login.
//!
//! So `main` calls [`tell_niri_if_needed`] as its last step. If a load still
//! runs then, Modgud tells niri to quit, as the shell would have. It works with
//! an older copy of that config in `/etc/greetd` too, and has no part in the
//! exit code. `docs/ARCHITECTURE.md`, "A file system that never answers", says
//! what it does not cover.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use niri_ipc::socket::SOCKET_PATH_ENV;
use niri_ipc::{Action, Reply, Request};

/// How many threads from [`start`] run. One number for the whole process,
/// because `main` asks after iced has dropped everything the greeter had.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How the path in `$GREETD_SOCK` begins when greetd itself has started the
/// greeter: `/run/greetd.sock` or `/run/greetd-<pid>.sock`.
const GREETD_SOCKET_PREFIX: &str = "/run/greetd";

/// How long niri may take to read the request, and to answer it. It answers at
/// once, and without an answer greetd still ends niri after 5 seconds. The
/// connection itself has no limit: the standard library sets none for a Unix
/// socket.
const NIRI_TIME_LIMIT: Duration = Duration::from_secs(1);

/// Counts one thread for as long as this exists.
struct Running;

impl Running {
    fn new() -> Running {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs `work` on a thread of its own. Everything that reads a picture must
/// start its thread here, so that it is counted.
///
/// Not tokio's `spawn_blocking`: when the greeter exits, the runtime waits for
/// every such job to finish, so a large image would hold up the start of the
/// user's session.
pub fn start(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    // Counted before the thread exists, so that there is no gap. The closure
    // owns it, so it is dropped when `work` returns or panics, and also when the
    // thread cannot be started.
    let running = Running::new();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let _running = running;
            work();
        })?;
    Ok(())
}

/// Whether a thread from [`start`] still runs. It may be stuck, or only slow:
/// nobody can tell the two apart.
fn any_running() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

/// Tells niri to quit if this process may not be able to end. Must come last in
/// `main`: niri takes the window away.
pub fn tell_niri_if_needed() {
    let greetd = std::env::var_os("GREETD_SOCK");
    let niri = std::env::var_os(SOCKET_PATH_ENV);
    let Some(socket) = niri_to_tell(any_running(), greetd.as_deref(), niri.as_deref()) else {
        return;
    };
    report(quit_niri(socket, NIRI_TIME_LIMIT), &mut std::io::stderr());
}

/// Writes the log line about the request to quit.
///
/// Not `eprintln!`, which panics when the write fails, for example because
/// nobody reads the log any more. This runs as the last step of `main`, after
/// the exit code is settled, and a panic there would turn the code of a good
/// login into a failure. A line that cannot be written is lost instead.
fn report(told: std::io::Result<()>, log: &mut impl Write) {
    let line = match told {
        Ok(()) => "modgud: a picture is still being read, so niri was told to quit".to_string(),
        Err(err) => format!("modgud: niri could not be told to quit ({err})"),
    };
    // The error is dropped on purpose: there is no other place to say it.
    let _ = writeln!(log, "{line}");
}

/// The socket of the niri that has to quit, if one has to.
///
/// Only when greetd itself runs the greeter. Somebody who tries Modgud with
/// `fake-greetd` in a window on their desktop has a `$NIRI_SOCKET` as well, and
/// must not lose that session.
fn niri_to_tell<'a>(
    still_reading: bool,
    greetd: Option<&OsStr>,
    niri: Option<&'a OsStr>,
) -> Option<&'a Path> {
    // Compared as text: `Path::starts_with` goes by whole parts of the path.
    let by_greetd =
        greetd.is_some_and(|path| path.to_string_lossy().starts_with(GREETD_SOCKET_PREFIX));
    niri.filter(|_| still_reading && by_greetd).map(Path::new)
}

/// What `niri msg action quit --skip-confirmation` does, with a time limit on
/// the writing and the reading.
fn quit_niri(socket: &Path, limit: Duration) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(limit))?;
    stream.set_read_timeout(Some(limit))?;

    let request = Request::Action(Action::Quit {
        skip_confirmation: true,
    });
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;

    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    if answer.is_empty() {
        // niri closed the connection: it was gone before it could answer.
        return Ok(());
    }
    // `Reply` is niri's own `Result`, inside the one for the JSON.
    let reply: Reply = serde_json::from_str(&answer)?;
    reply.map(|_| ()).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    // Not a runtime path; see the other test modules.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::mpsc;

    // Other tests in this process start threads too, so only "still runs" can be
    // asserted about the count, and never "nothing runs".
    #[test]
    fn a_thread_that_does_not_end_is_noticed() {
        let (release, held) = mpsc::channel::<()>();
        start("test", move || {
            let _ = held.recv();
        })
        .unwrap();
        assert!(any_running());
        drop(release);
    }

    #[test]
    fn niri_is_told_only_by_a_real_greeter_and_only_while_a_picture_is_read() {
        let niri = Some(OsStr::new("/run/user/967/niri.sock"));
        let greetd = Some(OsStr::new("/run/greetd-688.sock"));
        let told = |reading, greetd| niri_to_tell(reading, greetd, niri).is_some();

        assert!(told(true, greetd));
        assert!(told(true, Some(OsStr::new("/run/greetd.sock"))));
        assert!(!told(false, greetd), "the shell does it");
        let fake = Some(OsStr::new("/run/user/1000/fake-greetd.sock"));
        assert!(!told(true, fake), "somebody's desktop");
        assert!(!told(true, None));
        assert_eq!(niri_to_tell(true, greetd, None), None);
    }

    /// A socket that gives one connection to `serve`.
    fn niri(name: &str, serve: impl FnOnce(UnixStream) + Send + 'static) -> PathBuf {
        let path = std::env::temp_dir().join(format!("modgud-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let bound = path.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = std::fs::remove_file(bound);
            serve(stream);
        });
        path
    }

    /// Answers `reply`, and reports the request.
    fn answering(name: &str, reply: &'static str) -> (PathBuf, mpsc::Receiver<String>) {
        let (asked, request) = mpsc::channel();
        let path = niri(name, move |mut stream| {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            asked.send(line).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        });
        (path, request)
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn niri_gets_the_request_to_quit_without_asking() {
        let (socket, request) = answering("quit", "{\"Ok\":\"Handled\"}\n");
        quit_niri(&socket, LONG).unwrap();
        assert_eq!(
            request.recv().unwrap(),
            "{\"Action\":{\"Quit\":{\"skip_confirmation\":true}}}\n"
        );
    }

    #[test]
    fn a_niri_that_is_gone_before_it_answers_has_quit() {
        let (socket, _request) = answering("gone", "");
        assert!(quit_niri(&socket, LONG).is_ok());
    }

    #[test]
    fn a_niri_that_refuses_is_an_error() {
        let (socket, _request) = answering("refuses", "{\"Err\":\"no\"}\n");
        assert_eq!(quit_niri(&socket, LONG).unwrap_err().to_string(), "no");
    }

    /// A log that nobody reads any more.
    struct Unread;

    impl Write for Unread {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn a_log_that_nobody_reads_costs_only_the_line() {
        report(Ok(()), &mut Unread);
        report(Err(std::io::Error::other("no")), &mut Unread);
    }

    #[test]
    fn the_log_says_whether_niri_was_told() {
        let mut log = Vec::new();
        report(Ok(()), &mut log);
        report(Err(std::io::Error::other("no")), &mut log);
        assert_eq!(
            String::from_utf8(log).unwrap(),
            "modgud: a picture is still being read, so niri was told to quit\n\
             modgud: niri could not be told to quit (no)\n"
        );
    }

    /// Would never return without the time limit.
    #[test]
    fn a_niri_that_never_answers_does_not_keep_modgud() {
        let (release, held) = mpsc::channel::<()>();
        let socket = niri("silent", move |_stream| {
            let _ = held.recv();
        });
        assert!(quit_niri(&socket, Duration::from_millis(10)).is_err());
        drop(release);
    }
}
