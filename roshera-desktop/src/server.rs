//! The Roshera server behind the window.
//!
//! It runs as a program of its own on a free port that only this computer can
//! reach, keeps everything in one folder, is started again if it stops by
//! itself, and never outlives the window: on Windows the two are tied by a job,
//! so even a window that is killed takes the server with it. The server commits
//! each step as it is made, so stopping it loses nothing.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A first start on a slow disk, with a virus scanner reading the program.
const START_LIMIT: Duration = Duration::from_secs(90);
/// How many times the server may stop by itself within [`CRASH_WINDOW`] before
/// it is left stopped.
const CRASHES_ALLOWED: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(120);
/// How much of the log's end is shown when the server does not start.
const LOG_SHOWN: usize = 2000;

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("a part of Roshera is missing: {0}")]
    Missing(PathBuf),
    #[error("the folder {folder} cannot be used: {source}")]
    Folder { folder: PathBuf, source: io::Error },
    #[error("no free port on this computer: {0}")]
    Port(io::Error),
    #[error("the server could not be run: {0}")]
    Run(io::Error),
    #[error("the server stopped before it was ready")]
    Stopped,
    #[error("the server did not answer within {0} seconds")]
    Silent(u64),
    #[error("the server stopped {CRASHES_ALLOWED} times in a short while")]
    KeepsStopping,
}

/// Where the parts of the app are, and where it keeps what it is given.
#[derive(Debug, Clone)]
pub struct Places {
    pub server: PathBuf,
    pub screens: PathBuf,
    pub home: PathBuf,
}

impl Places {
    /// The app's own folder holds the server and the screens.
    pub fn beside(app: &Path, home: PathBuf) -> Self {
        Self {
            server: app.join(format!("roshera-server{}", std::env::consts::EXE_SUFFIX)),
            screens: app.join("ui"),
            home,
        }
    }

    pub fn log(&self) -> PathBuf {
        self.home.join("logs").join("server.log")
    }

    /// The end of the server's log, from a whole line on.
    pub fn log_end(&self) -> String {
        let text = fs::read(self.log()).unwrap_or_default();
        let end = String::from_utf8_lossy(&text[text.len().saturating_sub(LOG_SHOWN)..]);
        match end.split_once('\n') {
            Some((_, rest)) if text.len() > LOG_SHOWN => rest.trim().to_string(),
            _ => end.trim().to_string(),
        }
    }
}

/// The running server. Dropping it stops it.
pub struct Server {
    places: Places,
    port: u16,
    child: Child,
    run_at: Instant,
    crashes: Vec<Instant>,
    /// Last, so that it is let go after the child is stopped.
    tie: tie::Tie,
}

impl Server {
    /// Runs the server; [`Self::ready`] says when it answers.
    pub fn start(places: Places) -> Result<Self, ServerError> {
        for part in [&places.server, &places.screens.join("index.html")] {
            if !part.is_file() {
                return Err(ServerError::Missing(part.clone()));
            }
        }
        let port = port_for(&places.home).map_err(ServerError::Port)?;
        let tie = tie::Tie::new().map_err(ServerError::Run)?;
        let child = run(&places, port, &tie)?;
        Ok(Self {
            places,
            port,
            child,
            run_at: Instant::now(),
            crashes: Vec::new(),
            tie,
        })
    }

    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn process(&self) -> u32 {
        self.child.id()
    }

    /// Whether the server answers yet; an error once it is clear it will not.
    pub fn ready(&mut self) -> Result<bool, ServerError> {
        let answered = answers(self.port);
        // Looked at after the answer: another program could have taken the port.
        if self.stopped() {
            return Err(ServerError::Stopped);
        }
        if !answered && self.run_at.elapsed() > START_LIMIT {
            return Err(ServerError::Silent(START_LIMIT.as_secs()));
        }
        Ok(answered)
    }

    /// Whether the server's program has ended.
    pub fn stopped(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Runs a server that stopped by itself again, at the same address, so the
    /// screens find it where it was.
    pub fn start_again(&mut self) -> Result<(), ServerError> {
        let now = Instant::now();
        self.crashes
            .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        self.crashes.push(now);
        if self.crashes.len() >= CRASHES_ALLOWED {
            return Err(ServerError::KeepsStopping);
        }
        self.child = run(&self.places, self.port, &self.tie)?;
        self.run_at = now;
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // An error here means that it has ended already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The port this home had last time, or a free one where another program has it.
/// The screens keep the sign-in and the settings by address: at a new one every
/// start would be the first.
fn port_for(home: &Path) -> io::Result<u16> {
    let note = home.join("port");
    let before = fs::read_to_string(&note)
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .filter(|port| *port != 0);
    if let Some(port) = before {
        if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return Ok(port);
        }
    }
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    // Not kept, the app still runs; it asks for the sign-in again next time.
    if let Err(e) = fs::create_dir_all(home).and_then(|()| fs::write(&note, port.to_string())) {
        eprintln!("the port was not kept in {}: {e}", note.display());
    }
    Ok(port)
}

fn run(places: &Places, port: u16, tie: &tie::Tie) -> Result<Child, ServerError> {
    let log = places.log();
    let output = open_log(&log).map_err(|source| ServerError::Folder {
        folder: places.home.clone(),
        source,
    })?;
    let errors = output.try_clone().map_err(ServerError::Run)?;
    let mut command = Command::new(&places.server);
    command
        .current_dir(&places.home)
        .env("ROSHERA_HOME", &places.home)
        .env("ROSHERA_UI_DIST", &places.screens)
        .env("SERVER_HOST", "127.0.0.1")
        .env("SERVER_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(errors);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(ServerError::Run)?;
    if let Err(e) = tie.hold(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ServerError::Run(e));
    }
    Ok(child)
}

/// A new log; the one before it is kept, for a report after a crash.
fn open_log(log: &Path) -> io::Result<File> {
    if let Some(folder) = log.parent() {
        fs::create_dir_all(folder)?;
    }
    if log.exists() {
        fs::rename(log, log.with_file_name("server-before.log"))?;
    }
    File::create(log)
}

/// Whether the server at `port` says it is well.
fn answers(port: u16) -> bool {
    let ask = || -> io::Result<bool> {
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut line = TcpStream::connect_timeout(&to, Duration::from_millis(500))?;
        line.set_read_timeout(Some(Duration::from_secs(2)))?;
        line.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
        let mut status = [0u8; 12];
        line.read_exact(&mut status)?;
        Ok(&status == b"HTTP/1.1 200")
    };
    ask().unwrap_or(false)
}

#[cfg(windows)]
mod tie {
    //! A job that ends every program in it when the last handle to it closes,
    //! which Windows does for us however this program ends.

    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Tie(OwnedHandle);

    impl Tie {
        pub fn new() -> io::Result<Self> {
            // SAFETY: null attributes and name are allowed; the handle is owned by nobody else.
            let job = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                OwnedHandle::from_raw_handle(job)
            };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `limits` is the structure this class asks for and outlives the call.
            let set = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(job))
        }

        pub fn hold(&self, child: &Child) -> io::Result<()> {
            // SAFETY: both handles are open for as long as the borrows last.
            let held =
                unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) };
            if held == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod tie {
    //! Elsewhere the server is stopped when [`super::Server`] is dropped.

    use std::io;
    use std::process::Child;

    pub struct Tie;

    impl Tie {
        pub fn new() -> io::Result<Self> {
            Ok(Self)
        }

        pub fn hold(&self, _child: &Child) -> io::Result<()> {
            Ok(())
        }
    }
}
