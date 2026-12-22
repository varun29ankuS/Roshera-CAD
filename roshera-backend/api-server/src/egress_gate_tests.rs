//! EGRESS GATE (N1, 2026-12-06): nothing leaves the machine except calls to
//! the configured AI provider.
//!
//! A design partner's data-protection review asks one question of a CAD
//! tool: where can my geometry go? This gate answers it from the source, in
//! the style of the repo's other source-scanning gates. It reads every
//! production source file of every crate Roshera owns (not `vendor/`, not
//! test code — every inline `#[cfg(test)] mod name { ... }` block, per
//! `roshera-backend/CLAUDE.md`, and `*_tests.rs` / `tests.rs` / `tests/`
//! are test code by definition) and checks two things against allowlists
//! that carry a reason per entry:
//!
//! 1. **Outbound client sites** — every file that builds or names an HTTP
//!    client (`reqwest::`, `Client::builder(`, `hyper::client`, `ureq::`)
//!    or opens a raw socket (`TcpStream::connect`, `UdpSocket::bind`,
//!    `tokio_tungstenite::connect`).
//! 2. **URL hosts** — every `http://` / `https://` host spelled in code (not
//!    in a `//` comment line).
//!
//! Both directions fail: a NEW site or host fails until it is justified
//! here, and a STALE allowlist entry fails until it is deleted, so the list
//! is always the exact egress surface.
//!
//! What this does not see: the vendored goose agent host (`vendor/goose`),
//! whose only outbound traffic Roshera enables is the AI-provider call —
//! its PostHog telemetry module is not compiled (no `telemetry` feature) and
//! is pinned off besides (`goose_acp::pin_goose_telemetry_off`); and URLs
//! that arrive at runtime from configuration (the provider base URL the
//! user connects, `ROSHERA_OMNIGRAPH_URL`), which are the operator's choice.

#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Every crate in the Roshera workspace (`roshera-backend/Cargo.toml`
/// members, minus `vendor/`).
const OWNED_CRATES: &[&str] = &[
    "shared-types",
    "geometry-engine",
    "geometry-math",
    "session-manager",
    "timeline-engine",
    "api-server",
    "ai-integration",
    "export-engine",
    "ros-format",
    "verdict-harness",
    "assembly-engine",
    "sim-engine",
];

/// Files that build or name an outbound client, and why each is allowed.
const CLIENT_SITES: &[(&str, &str)] = &[
    (
        "ai-integration/src/providers/claude.rs",
        "the Anthropic Messages API client (api.anthropic.com or the configured base URL)",
    ),
    (
        "ai-integration/src/providers/universal_endpoint.rs",
        "the hosted AI-provider endpoint the user configured",
    ),
    (
        "api-server/src/ai_provider_config.rs",
        "model discovery: GET on the configured AI provider's own models URL",
    ),
    (
        "api-server/src/ontology.rs",
        "the local ontology sidecar (default 127.0.0.1; ROSHERA_OMNIGRAPH_URL is operator config)",
    ),
];

/// Hosts spelled in production code, and why each is allowed.
const HOSTS: &[(&str, &str)] = &[
    ("api.anthropic.com", "the Claude API — the configured AI provider"),
    ("127.0.0.1", "loopback: the local ontology sidecar, and the CORS default origin (the local app)"),
    (
        "localhost",
        "loopback: the agent host's MCP client reaching this server, the CORS default origin, the boot banner",
    ),
    (
        "docs.roshera.com",
        "text of an error-documentation link in an error payload; never fetched",
    ),
    (
        "www.hubs.com",
        "a citation in DFM guidance text; never fetched",
    ),
    (
        "www.xometry.com",
        "a citation in DFM guidance text; never fetched",
    ),
    (
        "www.w3.org",
        "the SVG XML namespace identifier in drawing output; never fetched",
    ),
];

const CLIENT_MARKERS: &[&str] = &[
    "reqwest::",
    "Client::builder(",
    "hyper::client",
    "ureq::",
    "TcpStream::connect",
    "UdpSocket::bind",
    "tokio_tungstenite::connect",
];

fn backend_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn is_test_path(rel: &str) -> bool {
    rel.ends_with("_tests.rs")
        || rel.ends_with("/tests.rs")
        || rel.contains("/tests/")
        || rel.contains("/primitive_tests/")
        || rel.contains("/test_math/")
}

fn production_sources(root: &Path, crate_name: &str, out: &mut Vec<(String, String)>) {
    let mut stack = vec![root.join(crate_name).join("src")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if is_test_path(&rel) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                out.push((rel, text));
            }
        }
    }
}

/// The host after each `http://` / `https://` on a line (a `{` host — a
/// format placeholder — is reported as `{`).
fn hosts_on(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    for scheme in ["http://", "https://"] {
        let mut rest = line;
        while let Some(at) = rest.find(scheme) {
            let after = &rest[at + scheme.len()..];
            let host: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '{'))
                .collect();
            let host = if host.starts_with('{') {
                "{".to_string()
            } else {
                host
            };
            if !host.is_empty() {
                found.push(host);
            }
            rest = after;
        }
    }
    found
}

/// Which lines belong to an inline test module: a `#[cfg(test)]` whose next
/// item (after further attributes, comments or blank lines) opens
/// `mod name {`, through that module's closing brace. A `#[cfg(test)]` on a
/// single statement, a test-only item, or a `mod name;` file declaration is
/// not a test module — the old "first `#[cfg(test)]` line" boundary hid
/// nearly all of `main.rs` (its `*_tests.rs` registrations sit at the top)
/// and most of `handlers/timeline.rs` (an inline test hook) from the scan.
pub(crate) fn test_module_lines(lines: &[&str]) -> Vec<bool> {
    let mut in_test = vec![false; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_start().starts_with("#[cfg(test)]") {
            let mut j = i + 1;
            while j < lines.len() {
                let t = lines[j].trim_start();
                if t.is_empty() || t.starts_with("#[") || t.starts_with("//") {
                    j += 1;
                } else {
                    break;
                }
            }
            let opens_module = lines.get(j).is_some_and(|l| {
                let t = l.trim_start();
                let t = t
                    .strip_prefix("pub(crate) ")
                    .or_else(|| t.strip_prefix("pub "))
                    .unwrap_or(t);
                t.starts_with("mod ") && t.trim_end().ends_with('{')
            });
            if opens_module {
                let mut depth: i64 = 0;
                let mut k = j;
                while k < lines.len() {
                    depth += code_brace_balance(lines[k]);
                    k += 1;
                    if depth <= 0 {
                        break;
                    }
                }
                for flag in &mut in_test[i..k] {
                    *flag = true;
                }
                i = k;
                continue;
            }
        }
        i += 1;
    }
    in_test
}

/// `{` minus `}` on a line, outside string and char literals and `//`
/// comments (a `"\n}\n"` in a test must not close its module early).
fn code_brace_balance(line: &str) -> i64 {
    let mut balance = 0;
    let mut chars = line.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '/' if chars.peek() == Some(&'/') => break,
            '\'' => {
                // A char literal ('{', '\'', '\n') — skip it whole; a
                // lifetime ('a) has no closing quote within two chars.
                let rest: String = chars.clone().take(3).collect();
                if rest.starts_with('\\') {
                    if let Some(end) = rest[1..].find('\'') {
                        for _ in 0..end + 2 {
                            chars.next();
                        }
                    }
                } else if rest.chars().nth(1) == Some('\'') {
                    chars.next();
                    chars.next();
                }
            }
            '{' => balance += 1,
            '}' => balance -= 1,
            _ => {}
        }
    }
    balance
}

struct Scan {
    clients: BTreeMap<String, Vec<usize>>,
    hosts: BTreeMap<String, Vec<String>>,
    files: usize,
}

fn scan() -> Scan {
    let root = backend_root();
    let mut sources = Vec::new();
    for c in OWNED_CRATES {
        production_sources(&root, c, &mut sources);
    }
    let mut clients: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut hosts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rel, text) in &sources {
        let lines: Vec<&str> = text.lines().collect();
        let in_test = test_module_lines(&lines);
        for (i, line) in lines.iter().enumerate() {
            if in_test[i] {
                continue;
            }
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if CLIENT_MARKERS.iter().any(|m| line.contains(m)) {
                clients.entry(rel.clone()).or_default().push(i + 1);
            }
            for host in hosts_on(line) {
                hosts
                    .entry(host)
                    .or_default()
                    .push(format!("{rel}:{}", i + 1));
            }
        }
    }
    Scan {
        clients,
        hosts,
        files: sources.len(),
    }
}

#[test]
fn egress_surface_is_exactly_the_allowlisted_ai_provider_and_loopback() {
    let scan = scan();
    assert!(
        scan.files > 500,
        "the egress scan read only {} production files — the workspace layout moved; \
         re-point OWNED_CRATES rather than letting the gate pass on an empty scan",
        scan.files
    );

    let allowed_clients: BTreeSet<&str> = CLIENT_SITES.iter().map(|(f, _)| *f).collect();
    let found_clients: BTreeSet<&str> = scan.clients.keys().map(String::as_str).collect();
    let new_clients: Vec<String> = found_clients
        .difference(&allowed_clients)
        .map(|f| format!("{f} (lines {:?})", scan.clients[*f]))
        .collect();
    let stale_clients: Vec<&&str> = allowed_clients.difference(&found_clients).collect();

    let allowed_hosts: BTreeSet<&str> = HOSTS.iter().map(|(h, _)| *h).collect();
    let found_hosts: BTreeSet<&str> = scan.hosts.keys().map(String::as_str).collect();
    let new_hosts: Vec<String> = found_hosts
        .difference(&allowed_hosts)
        .map(|h| format!("{h} at {:?}", scan.hosts[*h]))
        .collect();
    let stale_hosts: Vec<&&str> = allowed_hosts.difference(&found_hosts).collect();

    assert!(
        new_clients.is_empty() && new_hosts.is_empty(),
        "NEW egress — an outbound client or host no allowlist entry justifies. Nothing may \
         leave the machine except calls to the configured AI provider: remove it, or add it \
         to egress_gate_tests.rs with the reason it is allowed.\n  clients: {new_clients:#?}\n  \
         hosts: {new_hosts:#?}"
    );
    assert!(
        stale_clients.is_empty() && stale_hosts.is_empty(),
        "STALE egress allowlist entries — the source no longer has them; delete the lines so \
         the list stays the exact egress surface.\n  clients: {stale_clients:?}\n  \
         hosts: {stale_hosts:?}"
    );
}

/// The scanner itself must see what it claims to see — a probe line for
/// each marker class, so a broken parser cannot pass the gate vacuously.
#[test]
fn egress_scanner_detects_hosts_and_skips_placeholders() {
    assert_eq!(
        hosts_on(r#"let u = "https://exfil.example.net/x"; let v = "http://10.0.0.1:9";"#),
        vec!["10.0.0.1".to_string(), "exfil.example.net".to_string()]
    );
    assert_eq!(
        hosts_on(r#"format!("https://{host}/v1")"#),
        vec!["{".to_string()]
    );
    // Inline test modules are skipped through their closing brace (a brace
    // in a string does not close them); a cfg(test) statement and a
    // `mod x;` declaration are not test modules.
    let src = [
        "#[cfg(test)]",
        "mod helper_tests;",
        "fn prod() { let _ = \"https://after-decl.example\"; }",
        "#[cfg(test)]",
        "hook();",
        "#[cfg(test)]",
        "#[allow(clippy::panic)]",
        "mod tests {",
        "    fn t() { let _ = \"\\n}\\n\"; let _ = '}'; }",
        "}",
        "fn tail() {}",
    ];
    let flags = test_module_lines(&src);
    assert_eq!(
        flags,
        vec![false, false, false, false, false, true, true, true, true, true, false]
    );
    assert_eq!(code_brace_balance(r#"let s = "{"; // }"#), 0);
    assert!(is_test_path("api-server/src/egress_gate_tests.rs"));
    assert!(is_test_path("geometry-engine/src/tests/foo.rs"));
    assert!(!is_test_path("api-server/src/ontology.rs"));
}
