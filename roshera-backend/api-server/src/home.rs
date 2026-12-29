//! Where the server keeps its files and whom it listens to.
//!
//! `ROSHERA_HOME=<folder>` runs Roshera as a single-user app: everything it
//! writes goes under that folder, the database is a file there, tokens stay
//! valid over a restart, and only this computer can reach it. Unset, the server
//! is what it was: Postgres, `state/` beside the working folder, all addresses.
//!
//! The app's settings are DEFAULTS for the variables the rest of the server
//! already reads. A variable somebody set always wins, so each can be changed
//! alone.

use std::ffi::OsString;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use session_manager::database::DatabaseType;

pub(crate) const HOME_ENV: &str = "ROSHERA_HOME";
const HOST_ENV: &str = "SERVER_HOST";
const PORT_ENV: &str = "SERVER_PORT";
const JWT_ENV: &str = "ROSHERA_JWT_SECRET";
pub(crate) const EXPORT_ENV: &str = "ROSHERA_EXPORT_DIR";
const DEFAULT_PORT: u16 = 8081;

#[derive(Debug, thiserror::Error)]
pub(crate) enum HomeError {
    #[error("{name}='{value}' is not {what}")]
    Setting {
        name: &'static str,
        value: String,
        what: &'static str,
    },
    #[error("the Roshera folder '{path}' cannot be used: {source}")]
    Folder {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "'{path}' does not hold a token secret; delete it to sign everybody out and make a new one"
    )]
    Secret { path: String },
}

fn folder_error(path: &Path, source: std::io::Error) -> HomeError {
    HomeError::Folder {
        path: path.display().to_string(),
        source,
    }
}

/// The address to listen on, and what to give the variables nobody set.
#[derive(Debug)]
pub(crate) struct Boot {
    pub(crate) host: IpAddr,
    pub(crate) port: u16,
    pub(crate) defaults: Vec<(&'static str, OsString)>,
}

/// Read the settings with `var` and prepare the home folder if there is one.
pub(crate) fn read(var: impl Fn(&str) -> Option<OsString>) -> Result<Boot, HomeError> {
    let text = |name: &str| {
        var(name)
            .map(|v| v.to_string_lossy().trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let port = match text(PORT_ENV) {
        None => DEFAULT_PORT,
        Some(value) => value.parse().map_err(|_| HomeError::Setting {
            name: PORT_ENV,
            value,
            what: "a port",
        })?,
    };
    let home = text(HOME_ENV).map(PathBuf::from);
    let host = match text(HOST_ENV) {
        Some(value) => value.parse().map_err(|_| HomeError::Setting {
            name: HOST_ENV,
            value,
            what: "an IP address",
        })?,
        None if home.is_some() => IpAddr::from([127, 0, 0, 1]),
        None => IpAddr::from([0, 0, 0, 0]),
    };
    // The agent's tools call this server back: on the port it is really on.
    let mut defaults: Vec<(&'static str, OsString)> =
        vec![("ROSHERA_URL", format!("http://127.0.0.1:{port}").into())];
    if let Some(home) = home {
        let home = std::path::absolute(&home).map_err(|e| folder_error(&home, e))?;
        std::fs::create_dir_all(&home).map_err(|e| folder_error(&home, e))?;
        let under = |parts: &[&str]| -> OsString {
            parts.iter().fold(home.clone(), |p, s| p.join(s)).into()
        };
        defaults.extend([
            ("DATABASE_URL", sqlite_url(&home.join("roshera.db")).into()),
            ("ROSHERA_GOOSE_ROOT", under(&["agent", "goose"])),
            ("ROSHERA_AGENT_WORKSPACE", under(&["agent", "workspace"])),
            ("ROSHERA_AI_PROVIDER_STATE", under(&["ai-provider.json"])),
            (EXPORT_ENV, under(&["exports"])),
        ]);
        if text(JWT_ENV).is_none() {
            let secret = token_secret(&home.join("token-secret"))?;
            defaults.push((JWT_ENV, secret.into()));
        }
    }
    defaults.retain(|(name, _)| text(name).is_none());
    Ok(Boot {
        host,
        port,
        defaults,
    })
}

/// Read the settings and hand the defaults to the rest of the server. Call it
/// once, before anything else reads the environment.
pub(crate) fn settle() -> Result<Boot, HomeError> {
    let boot = read(|name| std::env::var_os(name))?;
    for (name, value) in &boot.defaults {
        std::env::set_var(name, value);
    }
    Ok(boot)
}

/// Whether this is one person's app (`ROSHERA_HOME`) and not a team's server.
pub(crate) fn is_single_user() -> bool {
    std::env::var_os(HOME_ENV).is_some_and(|v| !v.to_string_lossy().trim().is_empty())
}

/// Where exported files are written and downloaded from.
pub(crate) fn export_dir() -> PathBuf {
    std::env::var_os(EXPORT_ENV).map_or_else(|| PathBuf::from("exports"), PathBuf::from)
}

/// The database a URL names: a file for `sqlite:`, else Postgres.
pub(crate) fn database_type(url: &str) -> Result<DatabaseType, HomeError> {
    match url.split_once(':').map(|(scheme, _)| scheme) {
        Some("sqlite") => Ok(DatabaseType::SQLite),
        Some("postgres" | "postgresql") => Ok(DatabaseType::PostgreSQL),
        // The rest of the URL may hold a password: only its scheme is said.
        scheme => Err(HomeError::Setting {
            name: "DATABASE_URL",
            value: format!("{}:...", scheme.unwrap_or("")),
            what: "a sqlite: or postgresql: address",
        }),
    }
}

/// The file as a database URL that makes it when it is not there. `%`, `?` and
/// `#` are allowed in a folder's name and mean something in a URL.
fn sqlite_url(file: &Path) -> String {
    let path = file
        .to_string_lossy()
        .replace('\\', "/")
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    format!("sqlite://{path}?mode=rwc")
}

/// The secret tokens are signed with: made once, then kept, so a restart signs
/// nobody out.
fn token_secret(file: &Path) -> Result<String, HomeError> {
    match std::fs::read_to_string(file) {
        Ok(text) => {
            let text = text.trim();
            if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(text.to_string());
            }
            // An empty or cut-off secret would sign tokens anybody can forge.
            Err(HomeError::Secret {
                path: file.display().to_string(),
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use std::io::Write;
            // Two random UUIDs: 244 bits from the operating system.
            let part = || uuid::Uuid::new_v4().simple().to_string();
            let secret = part() + &part();
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut out = options.open(file).map_err(|e| folder_error(file, e))?;
            crate::ai_provider_config::restrict_acl_windows(file);
            out.write_all(secret.as_bytes())
                .and_then(|()| out.sync_all())
                .map_err(|e| folder_error(file, e))?;
            Ok(secret)
        }
        Err(e) => Err(folder_error(file, e)),
    }
}
