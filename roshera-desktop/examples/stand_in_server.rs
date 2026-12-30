//! What the tests run in place of the server. A file `behave` in the home
//! folder tells it to stop at once (`stop`); a request for `/crash` ends it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn main() -> std::io::Result<()> {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let home = std::path::PathBuf::from(var("ROSHERA_HOME"));
    println!("home {}", home.display());
    println!("screens {}", var("ROSHERA_UI_DIST"));
    if std::fs::read_to_string(home.join("behave")).is_ok_and(|b| b == "stop") {
        println!("the disk is full");
        std::process::exit(3);
    }
    let port: u16 = var("SERVER_PORT").parse().unwrap_or(0);
    let listener = TcpListener::bind((var("SERVER_HOST").as_str(), port))?;
    for line in listener.incoming() {
        // A caller that hangs up does not end the server, as it does not the real one.
        let _ = line.and_then(answer);
    }
    Ok(())
}

fn answer(mut line: TcpStream) -> std::io::Result<()> {
    let mut asked = [0u8; 512];
    let n = line.read(&mut asked)?;
    if asked[..n].starts_with(b"GET /crash") {
        std::process::exit(9);
    }
    line.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}
