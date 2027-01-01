//! The single-user app's folder and what the server is told when a variable is
//! not set (`home.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::ffi::OsString;

use session_manager::database::{create_database, DatabaseConfig, DatabaseType};

use crate::home::{database_type, read, Boot, HomeError};

fn boot(set: &[(&str, &str)]) -> Result<Boot, HomeError> {
    read(|name| set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into()))
}

fn defaults(boot: &Boot) -> HashMap<&'static str, String> {
    let text = |v: &OsString| v.to_string_lossy().to_string();
    boot.defaults.iter().map(|(n, v)| (*n, text(v))).collect()
}

/// Without a home nothing moves: all addresses, 8081, and no database, folder
/// or secret is chosen for the operator.
#[test]
fn without_a_home_the_server_is_what_it_was() {
    let plain = boot(&[]).expect("boots");
    assert_eq!(
        (plain.host.to_string(), plain.port),
        ("0.0.0.0".into(), 8081)
    );
    let given = defaults(&plain);
    assert_eq!(given.len(), 1, "{given:?}");
    assert_eq!(given["ROSHERA_URL"], "http://127.0.0.1:8081");
}

/// Mutation: keep the fixed 8081 for the tools -> RED.
#[test]
fn the_agents_tools_call_the_port_the_server_is_on() {
    let moved = boot(&[("SERVER_PORT", "9123")]).expect("boots");
    assert_eq!(moved.port, 9123);
    assert_eq!(defaults(&moved)["ROSHERA_URL"], "http://127.0.0.1:9123");
}

/// Mutation: leave one path relative -> RED; listen on all addresses -> RED.
#[test]
fn a_home_holds_everything_and_only_this_computer_reaches_it() {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("My Roshera");
    let app = boot(&[("ROSHERA_HOME", &home.to_string_lossy())]).expect("boots");
    assert!(app.host.is_loopback());
    let given = defaults(&app);
    for name in [
        "ROSHERA_GOOSE_ROOT",
        "ROSHERA_AGENT_WORKSPACE",
        "ROSHERA_AI_PROVIDER_STATE",
        "ROSHERA_EXPORT_DIR",
    ] {
        let path = std::path::Path::new(&given[name]);
        assert!(path.starts_with(&home), "{name}: {}", path.display());
    }
    assert!(given["DATABASE_URL"].starts_with("sqlite://"), "{given:?}");
}

/// Mutation: put the home's value over one that is set -> RED.
#[test]
fn a_variable_somebody_set_wins() {
    let dir = tempfile::tempdir().expect("dir");
    let app = boot(&[
        ("ROSHERA_HOME", &dir.path().to_string_lossy()),
        ("DATABASE_URL", "postgresql://db/roshera"),
        ("SERVER_HOST", "0.0.0.0"),
        ("ROSHERA_JWT_SECRET", "chosen"),
    ])
    .expect("boots");
    let given = defaults(&app);
    assert!(!given.contains_key("DATABASE_URL"));
    assert!(!given.contains_key("ROSHERA_JWT_SECRET"));
    assert!(!app.host.is_loopback());
    assert!(!dir.path().join("token-secret").exists());
}

/// Mutation: make a new secret at every start -> RED; use a cut-off one -> RED.
#[test]
fn the_token_secret_is_kept_and_a_broken_one_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().to_string_lossy().to_string();
    let secret =
        || boot(&[("ROSHERA_HOME", &home)]).map(|b| defaults(&b)["ROSHERA_JWT_SECRET"].clone());
    let first = secret().expect("made");
    assert_eq!(first.len(), 64);
    assert_eq!(secret().expect("kept"), first);
    let other = tempfile::tempdir().expect("dir");
    let elsewhere = boot(&[("ROSHERA_HOME", &other.path().to_string_lossy())]).expect("boots");
    assert_ne!(defaults(&elsewhere)["ROSHERA_JWT_SECRET"], first);
    for broken in ["", "abc", &"g".repeat(64)] {
        std::fs::write(dir.path().join("token-secret"), broken).expect("write");
        assert!(
            matches!(secret(), Err(HomeError::Secret { .. })),
            "{broken:?}"
        );
    }
}

#[test]
fn a_setting_that_cannot_be_read_stops_the_start() {
    for (name, value) in [("SERVER_PORT", "80a"), ("SERVER_HOST", "my-pc")] {
        let refused = boot(&[(name, value)]).expect_err("refused").to_string();
        assert!(
            refused.contains(name) && refused.contains(value),
            "{refused}"
        );
    }
}

/// Mutation: say the whole address in the refusal -> RED (it holds a password).
#[test]
fn the_database_is_the_kind_its_address_names() {
    let kind = |url: &str| database_type(url).expect("known");
    assert!(matches!(kind("sqlite://a.db"), DatabaseType::SQLite));
    assert!(matches!(kind("postgres://h/d"), DatabaseType::PostgreSQL));
    assert!(matches!(kind("postgresql://h/d"), DatabaseType::PostgreSQL));
    let refused = database_type("mysql://root:hunter2@h/d")
        .err()
        .expect("refused");
    assert!(!refused.to_string().contains("hunter2"), "{refused}");
}

/// The home's database opens in a folder nobody prepared, under a name with a
/// space and signs that mean something in a URL, and holds what was put in it.
///
/// Mutation: leave the `%` as it is -> RED; drop `mode=rwc` -> RED.
#[tokio::test]
async fn the_homes_database_is_a_file_that_is_there_after_a_restart() {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("100%25 #1 parts");
    let app = boot(&[("ROSHERA_HOME", &home.to_string_lossy())]).expect("boots");
    let url = defaults(&app)["DATABASE_URL"].clone();
    let open = || {
        let config = DatabaseConfig {
            db_type: database_type(&url).expect("known"),
            url: url.clone(),
            max_connections: 4,
            connect_timeout: 5,
            run_migrations: true,
        };
        async move { create_database(&config).await.expect("opens") }
    };
    let user = session_manager::UserData {
        id: "user_asha".into(),
        email: "asha@example.com".into(),
        name: "Asha".into(),
        password_hash: "x".into(),
        created_at: chrono::Utc::now(),
        last_login: None,
        is_active: true,
        is_verified: false,
        profile: serde_json::json!({}),
    };
    let first = open().await;
    assert!(!first.has_users().await.expect("asked"));
    first.save_user(&user).await.expect("saved");
    assert!(home.join("roshera.db").is_file());
    let again = open().await;
    assert!(again.has_users().await.expect("asked"));
    assert_eq!(
        again.load_user("user_asha").await.expect("kept").name,
        "Asha"
    );
}

fn account(name: &str) -> crate::handlers::auth::RegisterRequest {
    serde_json::from_value(serde_json::json!({
        "username": name,
        "email": format!("{name}@example.com"),
        "password": "Turning-4-Shafts!",
        "full_name": null,
    }))
    .expect("request")
}

/// Two programs ask for the first account at once: one gets it, and nobody
/// after. A team's server goes on taking accounts.
///
/// Mutation: ask `has_users` without the lock -> RED; never ask it -> RED.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_single_user_app_takes_one_account() {
    use crate::handlers::auth::{register_on, setup_on};
    let mut state = crate::router_integration_tests::make_test_state().await;
    let dir = tempfile::tempdir().expect("dir");
    let app = boot(&[("ROSHERA_HOME", &dir.path().to_string_lossy())]).expect("boots");
    let url = defaults(&app)["DATABASE_URL"].clone();
    let config = DatabaseConfig {
        db_type: database_type(&url).expect("known"),
        url,
        max_connections: 4,
        connect_timeout: 5,
        run_migrations: true,
    };
    state.database = create_database(&config).await.expect("opens");
    let waits = || async {
        let own = setup_on(&state, true).await.expect("answered").0;
        let team = setup_on(&state, false).await.expect("answered").0;
        // The sign-in screen sends nobody to an administrator who is not there.
        assert!(own.one_account && !team.one_account);
        assert_eq!(own.needs_first_account, team.needs_first_account);
        own.needs_first_account
    };
    assert!(waits().await);
    // A refused password leaves the place free, and says which rule it broke.
    let mut weak = account("asha");
    weak.password = "short".into();
    let refused = register_on(&state, weak, true).await.expect("answered").0;
    assert_eq!(refused.error.as_deref(), Some("WEAK_PASSWORD"));
    assert!(
        refused.message.contains("8 characters"),
        "{}",
        refused.message
    );
    assert!(waits().await);
    let ask = |name: &'static str| {
        let state = state.clone();
        tokio::spawn(async move {
            let answer = register_on(&state, account(name), true).await;
            answer.expect("answered").0
        })
    };
    let asked = [ask("asha"), ask("ravi"), ask("meera"), ask("john")];
    let mut made = 0;
    for one in asked {
        let answer = one.await.expect("joined");
        made += usize::from(answer.success);
        if !answer.success {
            assert_eq!(answer.error.as_deref(), Some("REGISTRATION_CLOSED"));
        }
    }
    assert_eq!(made, 1);
    assert!(!waits().await);
    let team = register_on(&state, account("priya"), false).await;
    assert!(team.expect("answered").0.success);
}

/// The size an export reports is its file's own, in every format.
///
/// Mutation: work it out from the triangles, as before -> RED.
#[tokio::test]
async fn an_export_says_the_size_of_its_own_file() {
    use crate::durability_boot_tests::{dispatch, post};
    let state = crate::router_integration_tests::make_test_state().await;
    let cube = serde_json::json!({
        "shape_type": "box",
        "parameters": {"width": 40.0, "height": 10.0, "depth": 30.0},
        "position": [0.0, 0.0, 0.0],
    });
    let (made, body) = dispatch(&state, post("/api/geometry", cube)).await;
    assert!(made.is_success(), "{body}");
    for format in ["STL", "OBJ", "STEP", "ROS"] {
        let ask = serde_json::json!({"format": format, "objects": []});
        let (status, body) = dispatch(&state, post("/api/export", ask)).await;
        assert!(status.is_success(), "{format}: {body}");
        let name = body["filename"].as_str().expect("a file name");
        let file = crate::home::export_dir().join(name);
        let size = std::fs::metadata(&file).expect("written").len();
        assert_eq!(body["file_size"].as_u64(), Some(size), "{format}");
        std::fs::remove_file(&file).expect("the test's own file");
    }
}
