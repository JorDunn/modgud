//! `fake-greetd` — a scripted greetd server for developing this greeter.
//!
//! CLAUDE.md's nested-niri rule: live UI testing happens inside a throwaway
//! windowed niri with `GREETD_SOCK` pointed here, never at the real greetd.
//! This binary is that target.
//!
//! ```sh
//! export GREETD_SOCK=/tmp/fake-greetd.sock
//! cargo run --bin fake-greetd -- --scenario expired-password &
//! niri -c ./contrib/niri-greeter.kdl
//! ```
//!
//! All of the behaviour lives in `src/fake_server.rs`, which this file pulls
//! in by path so that `src/main.rs` can pull in the *same* file under
//! `#[cfg(test)]` and drive it in-process from `greetd.rs`'s tests. Without
//! the shared file the tests would be asserting against a second, drifting
//! copy of the scripts.
//!
//! Exit codes: 2 for a bad command line, 1 for a socket that cannot be
//! bound. There is no success exit — the server runs until it is killed.

#[path = "../fake_server.rs"]
mod fake_server;

use std::path::PathBuf;

use fake_server::{script, Args};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cfg = match fake_server::parse_args(std::env::args().skip(1)) {
        Ok(Args::Run(cfg)) => cfg,
        Ok(Args::Help) => {
            println!("{}", fake_server::USAGE);
            return;
        }
        Err(err) => {
            eprintln!("fake-greetd: {err}");
            std::process::exit(2);
        }
    };

    let Some(path) = std::env::var_os("GREETD_SOCK").map(PathBuf::from) else {
        eprintln!("fake-greetd: GREETD_SOCK is not set; nothing to bind");
        eprintln!("\n{}", fake_server::USAGE);
        std::process::exit(2);
    };

    // A loud refusal rather than a silent one: pointing this at the real
    // greetd socket would be the single worst mistake available here.
    if fake_server::is_real_greetd_socket(&path) {
        eprintln!(
            "fake-greetd: refusing to bind {} — that is the real greetd's socket",
            path.display()
        );
        std::process::exit(2);
    }

    let listener = match fake_server::bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("fake-greetd: cannot bind {}: {err}", path.display());
            std::process::exit(1);
        }
    };

    eprintln!(
        "fake-greetd: scenario {} ({} beats) on {}",
        cfg.scenario.as_str(),
        script(&cfg).len(),
        path.display()
    );

    fake_server::serve(listener, cfg).await;
}
