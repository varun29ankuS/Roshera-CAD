//! Holds a server as the window does, for the test that kills it.
//! usage: holder <server program> <screens> <home>

use roshera_desktop::server::{Places, Server};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut given = std::env::args_os().skip(1).map(std::path::PathBuf::from);
    let mut next = || given.next().ok_or("three paths are needed");
    let mut server = Server::start(Places {
        server: next()?,
        screens: next()?,
        home: next()?,
    })?;
    while !server.ready()? {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    println!("{}", server.address());
    std::thread::sleep(std::time::Duration::from_secs(60));
    Ok(())
}
