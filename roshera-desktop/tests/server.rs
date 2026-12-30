//! The server behind the window: started, watched and never left behind.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // a test stops at the first thing that is not so

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use roshera_desktop::server::{Places, Server, ServerError};

fn example(name: &str) -> PathBuf {
    let mut at = std::env::current_exe().unwrap();
    at.pop();
    at.pop();
    at.join("examples")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// A home with a space and a percent sign in its name, as user folders have.
fn places(at: &Path) -> Places {
    let screens = at.join("ui");
    std::fs::create_dir_all(&screens).unwrap();
    std::fs::write(screens.join("index.html"), "<p>screens</p>").unwrap();
    let home = at.join("Asha 100% Rao").join("Roshera");
    std::fs::create_dir_all(&home).unwrap();
    Places {
        server: example("stand_in_server"),
        screens,
        home,
    }
}

fn wait(server: &mut Server) -> Result<(), ServerError> {
    while !server.ready()? {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn reached(address: &str) -> bool {
    TcpStream::connect(address.trim_start_matches("http://")).is_ok()
}

fn gone(address: &str) -> bool {
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(10) {
        if !reached(address) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn crash(server: &mut Server) {
    let mut line = TcpStream::connect(server.address().trim_start_matches("http://")).unwrap();
    line.write_all(b"GET /crash HTTP/1.1\r\n\r\n").unwrap();
    let begun = Instant::now();
    while !server.stopped() {
        assert!(begun.elapsed() < Duration::from_secs(10), "it did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn it_runs_in_its_home_and_stops_with_its_holder() {
    let at = tempfile::tempdir().unwrap();
    let places = places(at.path());
    let mut server = Server::start(places.clone()).unwrap();
    wait(&mut server).unwrap();
    let address = server.address();
    assert!(address.starts_with("http://127.0.0.1:"), "{address}");
    let log = places.log_end();
    assert!(
        log.contains(&format!("home {}", places.home.display())),
        "{log}"
    );
    assert!(
        log.contains(&format!("screens {}", places.screens.display())),
        "{log}"
    );
    drop(server);
    assert!(gone(&address), "the server outlived the window");
}

#[test]
fn two_apps_at_once_take_two_ports() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut one = Server::start(places(a.path())).unwrap();
    wait(&mut one).unwrap();
    let mut two = Server::start(places(b.path())).unwrap();
    wait(&mut two).unwrap();
    assert_ne!(one.address(), two.address());
}

#[test]
fn the_address_is_the_same_next_time_and_another_where_it_is_taken() {
    let at = tempfile::tempdir().unwrap();
    let places = places(at.path());
    let start = || {
        let mut server = Server::start(places.clone()).unwrap();
        wait(&mut server).unwrap();
        server.address()
    };
    let first = start();
    assert!(gone(&first));
    assert_eq!(start(), first, "a sign-in is kept by address");
    assert!(gone(&first));
    let other = std::net::TcpListener::bind(first.trim_start_matches("http://")).unwrap();
    let moved = start();
    assert_ne!(moved, first);
    drop(other);
    assert!(gone(&moved));
    std::fs::write(places.home.join("port"), "not a port").unwrap();
    start();
}

#[test]
fn a_part_that_is_missing_is_named() {
    let at = tempfile::tempdir().unwrap();
    let mut places = places(at.path());
    places.screens = at.path().join("elsewhere");
    match Server::start(places.clone()).err() {
        Some(ServerError::Missing(part)) => assert_eq!(part, places.screens.join("index.html")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_server_that_stops_at_once_says_why() {
    let at = tempfile::tempdir().unwrap();
    let places = places(at.path());
    std::fs::write(places.home.join("behave"), "stop").unwrap();
    let mut server = Server::start(places.clone()).unwrap();
    let begun = Instant::now();
    assert!(matches!(wait(&mut server), Err(ServerError::Stopped)));
    assert!(
        begun.elapsed() < Duration::from_secs(20),
        "it waited out the limit"
    );
    assert!(
        places.log_end().ends_with("the disk is full"),
        "{}",
        places.log_end()
    );
}

#[test]
fn a_crash_is_started_again_where_it_was_and_not_for_ever() {
    let at = tempfile::tempdir().unwrap();
    let places = places(at.path());
    let mut server = Server::start(places.clone()).unwrap();
    wait(&mut server).unwrap();
    let address = server.address();
    for _ in 0..2 {
        crash(&mut server);
        server.start_again().unwrap();
        wait(&mut server).unwrap();
        assert_eq!(server.address(), address, "the screens would not find it");
    }
    assert!(
        places.log().with_file_name("server-before.log").is_file(),
        "the crash's log is lost"
    );
    crash(&mut server);
    assert!(matches!(
        server.start_again(),
        Err(ServerError::KeepsStopping)
    ));
}

/// A window that is killed runs no code of its own any more.
#[cfg(windows)]
#[test]
fn killing_the_window_ends_the_server() {
    let at = tempfile::tempdir().unwrap();
    let places = places(at.path());
    let mut holder = Command::new(example("holder"))
        .args([&places.server, &places.screens, &places.home])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(holder.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();
    assert!(reached(address), "'{address}' was never up");
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(gone(address), "the server outlived the window");
}
