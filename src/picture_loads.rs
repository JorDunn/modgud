//! Decides about every picture before it is decoded: the machine's wallpaper,
//! the users' wallpapers and the profile pictures. This is the one place that
//! looks at how much memory the machine has.
//!
//! Each load has a limit of its own (`user_wallpaper.rs`), but on a small
//! machine even one load under its limit can be too much, and three of them can
//! run side by side. If the kernel then ends the greeter, greetd starts it
//! again, the same files are still there, and nobody can log in.
//! `docs/ARCHITECTURE.md`, "Memory for the pictures", has the rules. There are
//! two, and they do not depend on each other.
//!
//! # Room
//!
//! [`PictureLoads::room`] compares what a file needs with the memory that is
//! available, and keeps [`RESERVE`] free. While other loads run and there is no
//! room for one more next to them, it waits for them to end. So the loads take
//! turns when memory is short, and run side by side when it is not.
//!
//! # The marker
//!
//! A file in the state folder exists for as long as users' pictures are being
//! read and decoded. A greeter that is killed cannot delete it. The next start
//! finds it, and then loads no user's picture at all, however much memory there
//! is. That start also leaves the file where it is: only a login that worked
//! deletes it ([`PictureLoads::handed_over`]). So between two starts that
//! pictures have ended, somebody has always logged in, and that cannot become a
//! loop.
//!
//! # What waits
//!
//! Only the threads that load pictures. The login never asks for room.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

const MIB: u64 = 1024 * 1024;

/// What must stay available next to a load.
const RESERVE: u64 = 512 * MIB;

/// The marker's fixed name in the state folder.
const MARKER: &str = "loading-pictures";

/// Gives the memory that is available, in bytes. `None` when nobody can say.
type Available = Box<dyn Fn() -> Option<u64> + Send + Sync>;

/// One for the whole greeter. A clone is another handle to the same one, so
/// that each thread can have its own (`Arc` counts the handles).
#[derive(Clone)]
pub struct PictureLoads {
    shared: Arc<Shared>,
    /// Whether the load that has this handle waits for room.
    waiting: Arc<AtomicBool>,
    /// Whether it has got room after a wait, and nobody has asked since.
    waited: Arc<AtomicBool>,
}

struct Shared {
    marker: PathBuf,
    /// The marker was there when this greeter started.
    ended_early: bool,
    available: Available,
    running: Mutex<Running>,
    /// Wakes the threads that wait in [`PictureLoads::room`].
    room_given_back: Condvar,
}

#[derive(Default)]
struct Running {
    /// How many loads of users' files run. The marker exists while this is not
    /// 0.
    users: usize,
    /// The sums of all the pictures that are being decoded, in bytes.
    taken: u64,
    /// The login has worked, and this greeter is about to end.
    handed_over: bool,
}

impl PictureLoads {
    /// Looks for the marker of the last start, and changes nothing yet.
    pub fn new(state_dir: &Path) -> PictureLoads {
        PictureLoads::with(state_dir, Box::new(available))
    }

    fn with(state_dir: &Path, available: Available) -> PictureLoads {
        let marker = state_dir.join(MARKER);
        let shared = Shared {
            ended_early: marker.symlink_metadata().is_ok(),
            marker,
            available,
            running: Mutex::default(),
            room_given_back: Condvar::new(),
        };
        PictureLoads {
            shared: Arc::new(shared),
            waiting: Arc::default(),
            waited: Arc::default(),
        }
    }

    /// A handle for one load, whose [`PictureLoads::has_waited`] is about that
    /// load only.
    pub fn for_one_load(&self) -> PictureLoads {
        PictureLoads {
            shared: self.shared.clone(),
            waiting: Arc::default(),
            waited: Arc::default(),
        }
    }

    /// Whether the load with this handle has waited for other pictures at any
    /// time since the last call. A load waits for its turn once, so this cannot
    /// be true for ever.
    pub fn has_waited(&self) -> bool {
        // `swap` gives the old value and puts `false` in its place.
        let waited = self.waited.swap(false, Ordering::SeqCst);
        waited || self.waiting.load(Ordering::SeqCst)
    }

    /// Must be called before a user's file is opened, and the answer kept until
    /// its picture is done. An error says why no user's picture may be loaded.
    pub fn users_files(&self) -> Result<UsersFiles, String> {
        if self.shared.ended_early {
            return Err("the last start ended while users' pictures were being loaded".to_string());
        }
        let mut running = self.running();
        if running.handed_over {
            return Err("the login is done".to_string());
        }
        if running.users == 0 {
            // Without the marker nothing would stop a loop, so no marker means
            // no pictures. The file is empty: that it exists says everything.
            std::fs::File::create(&self.shared.marker)
                .map_err(|err| format!("the state folder cannot be written ({err})"))?;
        }
        running.users += 1;
        Ok(UsersFiles(self.clone()))
    }

    /// Must be called before a picture is decoded, and the answer kept until
    /// its memory is free again. `memory` is the most that the load can take.
    pub fn room(&self, memory: u64) -> Result<Room, String> {
        let mut running = self.running();
        loop {
            let available = (self.shared.available)()
                .ok_or("how much memory is available cannot be read".to_string())?;
            // A load that runs has used a part of its sum already, and that part
            // is missing from `available` too. It is counted twice then, so the
            // loads may take turns a little too early, but never too late.
            let needed = memory.saturating_add(RESERVE).saturating_add(running.taken);
            if needed <= available {
                running.taken = running.taken.saturating_add(memory);
                return Ok(Room {
                    loads: self.clone(),
                    memory,
                });
            }
            if running.taken == 0 {
                return Err(format!(
                    "too little memory is available: {} MiB, and it needs {} MiB with {} MiB to spare",
                    available / MIB,
                    memory.div_ceil(MIB),
                    RESERVE / MIB
                ));
            }
            // `wait` opens the lock while it sleeps, so that the others can give
            // their room back.
            self.waiting.store(true, Ordering::SeqCst);
            let woken = self.shared.room_given_back.wait(running);
            running = woken.unwrap_or_else(PoisonError::into_inner);
            self.waited.store(true, Ordering::SeqCst);
            self.waiting.store(false, Ordering::SeqCst);
        }
    }

    /// The login has worked, so this start ends well, also when pictures are
    /// still being loaded. Deletes the marker.
    ///
    /// Runs on the UI thread, so a state folder that never answers would stop the
    /// login here. It would have stopped the greeter long before: the folder is
    /// read before the first frame. `docs/ARCHITECTURE.md`, "A file system that
    /// never answers", says why that is accepted. A picture's file cannot do it:
    /// nobody holds the lock while a picture is read.
    pub fn handed_over(&self) {
        // Under the lock, and noted there, so that a thread that is about to
        // begin a load cannot bring the marker back.
        let mut running = self.running();
        running.handed_over = true;
        self.delete_marker();
    }

    /// If this fails, the next start shows no user's picture, and that is all.
    fn delete_marker(&self) {
        let _ = std::fs::remove_file(&self.shared.marker);
    }

    /// A thread that panics while it holds the lock leaves only whole numbers
    /// behind, so what it held is still good.
    fn running(&self) -> MutexGuard<'_, Running> {
        let lock = self.shared.running.lock();
        lock.unwrap_or_else(PoisonError::into_inner)
    }
}

/// Users' files are being loaded. Dropping it ends that.
#[must_use]
pub struct UsersFiles(PictureLoads);

impl Drop for UsersFiles {
    fn drop(&mut self) {
        let mut running = self.0.running();
        running.users = running.users.saturating_sub(1);
        if running.users == 0 {
            self.0.delete_marker();
        }
    }
}

/// The memory for one picture. Dropping it gives the memory back.
#[must_use]
pub struct Room {
    loads: PictureLoads,
    memory: u64,
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut running = self.loads.running();
        running.taken = running.taken.saturating_sub(self.memory);
        self.loads.shared.room_given_back.notify_all();
    }
}

/// What the machine can still give to this process, in bytes: what the kernel
/// says for the whole machine, or what the limit of a control group leaves, if
/// that is less.
fn available() -> Option<u64> {
    let machine = machine_available(&std::fs::read_to_string("/proc/meminfo").ok()?)?;
    // One line for each hierarchy. Version 2, the only one with the files that
    // are read here, is the one that starts with `0::`.
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let limited = groups
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .and_then(|group| group_available(Path::new("/sys/fs/cgroup"), group));
    Some(limited.map_or(machine, |limited| limited.min(machine)))
}

/// `MemAvailable` in the text of `/proc/meminfo`, in bytes.
fn machine_available(meminfo: &str) -> Option<u64> {
    let kib = named_number(meminfo, "MemAvailable:")?;
    kib.checked_mul(1024)
}

/// The number behind `name` in a text with one name and number on each line.
fn named_number(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some(name)).then(|| words.next()?.parse().ok())?
    })
}

/// The least that the memory limits of the control group `group`, and of the
/// groups around it, leave. `root` is where the groups are mounted. `None`
/// when there is no limit.
fn group_available(root: &Path, group: &str) -> Option<u64> {
    let folder = root.join(group.trim_start_matches('/'));
    folder
        .ancestors()
        .take_while(|folder| folder.starts_with(root))
        .filter_map(left_in_group)
        .min()
}

/// What the limit of this one group leaves. `None` when it has none.
fn left_in_group(folder: &Path) -> Option<u64> {
    let read = |name| std::fs::read_to_string(folder.join(name)).ok();
    // Without a limit the file says `max`, which is no number. Over `max` the
    // kernel ends a process, and over `high` it slows it down until it hardly
    // moves, so both count.
    let limit = ["memory.max", "memory.high"]
        .into_iter()
        .filter_map(|name| read(name)?.trim().parse::<u64>().ok())
        .min()?;
    let used: u64 = read("memory.current")?.trim().parse().ok()?;
    // The kernel keeps files in memory and drops them when it needs the room.
    let stat = read("memory.stat").unwrap_or_default();
    let files = ["inactive_file", "active_file"]
        .into_iter()
        .filter_map(|name| named_number(&stat, name))
        .fold(0, u64::saturating_add);
    Some(limit.saturating_sub(used.saturating_sub(files)))
}

#[cfg(test)]
pub mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicU64};
    use std::sync::mpsc;
    use std::time::Duration;

    impl PictureLoads {
        /// For tests about something else: memory without an end.
        pub fn roomy(state_dir: &Path) -> PictureLoads {
            PictureLoads::with(state_dir, Box::new(|| Some(u64::MAX)))
        }

        /// Panics at every look at the memory.
        pub fn that_panics(state_dir: &Path) -> PictureLoads {
            PictureLoads::with(state_dir, Box::new(|| panic!("on purpose")))
        }

        /// A machine with this much memory available at every look.
        pub fn on_a_machine_with(state_dir: &Path, available: Option<u64>) -> PictureLoads {
            PictureLoads::with(state_dir, Box::new(move || available))
        }
    }

    /// A state folder.
    pub struct State(pub PathBuf);

    impl State {
        pub fn new() -> State {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("modgud-test-loads-{}-{count}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            State(dir)
        }

        pub fn start(&self) -> PictureLoads {
            PictureLoads::roomy(&self.0)
        }

        pub fn has_marker(&self) -> bool {
            self.0.join(MARKER).exists()
        }

        /// What a greeter that was killed during a load leaves behind.
        pub fn killed_while_loading(&self) {
            // `forget` skips the destructor, as a kill does.
            std::mem::forget(self.start().users_files().unwrap());
        }
    }

    impl Drop for State {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn with_available(available: u64) -> PictureLoads {
        PictureLoads::on_a_machine_with(Path::new("/nowhere"), Some(available))
    }

    fn refusal<T>(answer: Result<T, String>) -> String {
        answer.map(|_| ()).expect_err("it should be refused")
    }

    // ---- Room ------------------------------------------------------------

    #[test]
    fn a_picture_gets_room_only_when_the_reserve_stays() {
        let needs = 100 * MIB;
        assert!(with_available(needs + RESERVE).room(needs).is_ok());
        let why = refusal(with_available(needs + RESERVE - 1).room(needs));
        assert!(why.contains("memory"), "{why}");
        assert_eq!(why.lines().count(), 1);
    }

    #[test]
    fn a_sum_that_overflows_gets_no_room() {
        assert!(with_available(u64::MAX - 1).room(u64::MAX).is_err());
    }

    #[test]
    fn no_picture_gets_room_when_the_available_memory_is_not_known() {
        let loads = PictureLoads::on_a_machine_with(Path::new("/nowhere"), None);
        let why = refusal(loads.room(1));
        assert!(why.contains("cannot be read"), "{why}");
    }

    /// Nothing gives the first room back, so a wait would never end.
    #[test]
    fn with_enough_memory_two_pictures_have_room_side_by_side() {
        let loads = with_available(300 * MIB + RESERVE);
        let _first = loads.room(200 * MIB).unwrap();
        let _second = loads.room(100 * MIB).unwrap();
    }

    /// Asks for room on a thread of its own, and reports the answer.
    fn ask(loads: &PictureLoads, memory: u64) -> mpsc::Receiver<Result<Room, String>> {
        let (answer, answered) = mpsc::channel();
        let loads = loads.clone();
        std::thread::spawn(move || answer.send(loads.room(memory)));
        answered
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn with_short_memory_the_second_picture_waits_for_the_first() {
        let loads = with_available(300 * MIB + RESERVE - 1);
        let first = loads.room(200 * MIB).unwrap();
        let its_own = loads.for_one_load();
        let second = ask(&its_own, 100 * MIB);
        // Too short a wait here could only hide a mistake, not fail.
        assert!(second.recv_timeout(Duration::from_millis(100)).is_err());
        while !its_own.has_waited() {
            std::thread::yield_now();
        }
        assert!(its_own.has_waited(), "it still waits");
        assert!(!loads.has_waited());
        drop(first);
        assert!(second.recv_timeout(LONG).unwrap().is_ok());
        assert!(its_own.has_waited(), "since the last question");
        assert!(!its_own.has_waited());
    }

    /// The first picture stays in memory, so there is less than before.
    #[test]
    fn the_memory_is_looked_at_again_after_the_wait() {
        let left = Arc::new(AtomicU64::new(300 * MIB + RESERVE - 1));
        let look = left.clone();
        let look = move || Some(look.load(Ordering::SeqCst));
        let loads = PictureLoads::with(Path::new("/nowhere"), Box::new(look));
        let first = loads.room(200 * MIB).unwrap();
        let second = ask(&loads, 100 * MIB);
        left.store(50 * MIB + RESERVE, Ordering::SeqCst);
        drop(first);
        assert!(second.recv_timeout(LONG).unwrap().is_err());
    }

    #[test]
    fn a_decoder_that_panics_gives_its_room_back() {
        let loads = with_available(200 * MIB + RESERVE);
        let decoder = loads.clone();
        let panics = std::thread::spawn(move || {
            let _room = decoder.room(200 * MIB).unwrap();
            panic!("on purpose");
        });
        assert!(panics.join().is_err());
        assert!(ask(&loads, 200 * MIB).recv_timeout(LONG).unwrap().is_ok());
    }

    // ---- The marker --------------------------------------------------------

    #[test]
    fn the_marker_is_there_for_as_long_as_users_files_are_loaded() {
        let state = State::new();
        let loads = state.start();
        assert!(!state.has_marker());
        let wallpaper = loads.users_files().unwrap();
        let pictures = loads.users_files().unwrap();
        assert!(state.has_marker());
        drop(wallpaper);
        assert!(state.has_marker(), "the pictures are still being loaded");
        drop(pictures);
        assert!(!state.has_marker());
        assert!(state.start().users_files().is_ok());
    }

    #[test]
    fn after_a_kill_no_start_loads_users_pictures_until_a_login_works() {
        let state = State::new();
        state.killed_while_loading();
        // However often it is started, and however often it asks.
        for _ in 0..3 {
            let loads = state.start();
            for _ in 0..2 {
                let why = refusal(loads.users_files());
                assert!(why.contains("last start"), "{why}");
            }
        }
        let loads = state.start();
        loads.handed_over();
        assert!(loads.users_files().is_err(), "it was a start without them");
        assert!(state.start().users_files().is_ok());
    }

    /// The machine's own wallpaper still loads then.
    #[test]
    fn a_start_after_a_kill_still_has_room() {
        let state = State::new();
        state.killed_while_loading();
        assert!(state.start().room(MIB).is_ok());
    }

    #[test]
    fn a_login_during_a_load_is_a_good_end() {
        let state = State::new();
        let loads = state.start();
        let loading = loads.users_files().unwrap();
        loads.handed_over();
        assert!(!state.has_marker());
        // A thread that still runs must not bring it back.
        assert!(loads.users_files().is_err());
        assert!(!state.has_marker());
        drop(loading);
        assert!(state.start().users_files().is_ok());
    }

    #[test]
    fn users_pictures_are_not_loaded_when_the_marker_cannot_be_written() {
        let state = State::new();
        let missing = state.0.join("missing");
        let loads = PictureLoads::roomy(&missing);
        for _ in 0..2 {
            let why = refusal(loads.users_files());
            assert!(why.contains("state folder"), "{why}");
        }
        assert!(loads.room(MIB).is_ok(), "the machine's own wallpaper");
        loads.handed_over();
        assert!(!missing.exists());
    }

    // ---- How much memory is available --------------------------------------

    #[test]
    fn the_machine_says_how_much_is_available() {
        let text = "MemTotal:  2000 kB\nMemFree:  10 kB\nMemAvailable:   1000 kB\n";
        assert_eq!(machine_available(text), Some(1000 * 1024));
        for text in ["", "MemFree: 10 kB", "MemAvailable: much kB"] {
            assert_eq!(machine_available(text), None, "{text:?}");
        }
        assert!(available().is_some(), "this machine has some");
    }

    /// Writes the files of one control group.
    fn group(dir: &Path, files: [(&str, u64); 3], high: &str) {
        std::fs::create_dir_all(dir).unwrap();
        for (name, value) in files {
            std::fs::write(dir.join(name), format!("{value}\n")).unwrap();
        }
        std::fs::write(dir.join("memory.high"), high).unwrap();
        let stat = "anon 5\nfile 900\ninactive_file 30\nactive_file 20\n";
        std::fs::write(dir.join("memory.stat"), stat).unwrap();
    }

    /// The kernel can take back what it keeps of files, so that counts as free.
    #[test]
    fn the_tightest_limit_of_the_groups_counts() {
        let state = State::new();
        let root = &state.0;
        std::fs::create_dir_all(root.join("free/greeter")).unwrap();
        assert_eq!(group_available(root, "/free/greeter"), None);

        let used = |max| [("memory.max", max), ("memory.current", 400), ("unused", 0)];
        group(&root.join("a"), used(1000), "max");
        assert_eq!(group_available(root, "/a"), Some(650));
        // The group inside has a wider limit, and one without any.
        group(&root.join("a/b"), used(5000), "max");
        assert_eq!(group_available(root, "/a/b"), Some(650));
        group(&root.join("a/b"), used(5000), "500");
        assert_eq!(group_available(root, "/a/b"), Some(150));
        group(&root.join("a/b"), used(300), "max");
        assert_eq!(group_available(root, "/a/b"), Some(0));
    }
}
