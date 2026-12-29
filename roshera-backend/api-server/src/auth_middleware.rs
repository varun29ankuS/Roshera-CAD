//! Authentication middleware for API server
//!
//! This module provides JWT-based authentication and API key validation
//! middleware for all API endpoints.

use axum::{
    extract::{Request, State},
    http::{header::AUTHORIZATION, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use session_manager::{AuthManager, Permission, PrincipalKind};
use std::sync::{Arc, OnceLock};
use tracing::{debug, warn};

/// Authentication error response
#[derive(Debug, Serialize)]
pub struct AuthError {
    pub error: String,
    pub code: String,
    pub status: u16,
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(self),
        )
            .into_response()
    }
}

/// Extracted authentication information
#[derive(Debug, Clone)]
pub struct AuthInfo {
    pub user_id: String,
    pub session_id: Option<String>,
    pub permissions: Vec<Permission>,
    pub roles: Vec<String>, // Added roles field for production compatibility
    pub is_api_key: bool,
    /// The principal-kind claim minted at credential-issue time (see
    /// `session_manager::PrincipalKind`). This is the honest human/agent
    /// signal `is_api_key` was never able to provide — `is_api_key` stays
    /// a legitimate transport fact (JWT vs. API key), while `principal`
    /// is the identity fact `author_from_auth_info`
    /// (`handlers/timeline.rs`) derives `Author::AIAgent` from.
    pub principal: PrincipalKind,
    /// Under `ROSHERA_DEV_INSECURE` only: the credential this request sent
    /// that the server rejected -- its scheme and why, never the secret --
    /// for which it was made the anonymous dev user. `None` for every
    /// credential the server accepted, and always under
    /// [`AuthPosture::Required`] (which answers a rejected credential 401).
    pub rejected_credential: Option<String>,
}

/// The api-server's authentication posture, resolved once at startup
/// from the environment and threaded through [`AppState`] so it is a
/// property of the running process rather than a per-request
/// environment read.
///
/// # Secure by default
///
/// The default — an empty environment — is [`AuthPosture::Required`].
/// This is the launch-gate invariant: a server that nobody configured
/// enforces authentication. The previous design defaulted to a soft
/// pass-through mode (`ROSHERA_REQUIRE_AUTH` unset ⇒ anonymous requests
/// accepted), which meant the default and only-reachable configuration
/// was open. That is inverted here.
///
/// # The insecure opt-out is explicit and loud
///
/// [`AuthPosture::InsecureDevBypass`] is selected *only* by
/// `ROSHERA_DEV_INSECURE` set to `1`/`true`. It exists so Varun's local
/// dev loop — a frontend that does not yet emit `Authorization` headers
/// — keeps working without a credential. It is impossible to enable by
/// accident: no other variable selects it, a merely-present variable
/// (`ROSHERA_DEV_INSECURE=0`) does not, and every resolution that lands
/// on it logs an unmissable warning (see [`AuthPosture::from_env`]).
///
/// # Decoupled from `ROSHERA_DEV_BRIDGE`
///
/// `ROSHERA_DEV_BRIDGE` mounts the viewport debug bridge. Previously it
/// *also* silently granted full permissions without a credential check,
/// so enabling a debug viewport disabled authentication as a side
/// effect. Those two concerns are now separate: `ROSHERA_DEV_BRIDGE`
/// mounts routes and nothing more; only `ROSHERA_DEV_INSECURE` moves the
/// auth posture. Overloading a convenience flag with an auth bypass is
/// exactly how a bypass gets shipped by accident.
/// What every boot under [`AuthPosture::InsecureDevBypass`] says, in the log
/// AND on stderr (whatever `RUST_LOG` filters). Dev mode honours a real
/// login (Varun, 2026-12-08): a request with a VALID credential is that
/// principal, and a valid login is signed in (`policy::logged_in`). A request
/// with no credential, or one the server rejects, is the anonymous dev user:
/// minted for a person, so without `X-Roshera-Agent` it is a PERSON to the
/// policy (`policy::Principal::of_request`), and NOT signed in, so it signs
/// nothing a person signs. Every response says dev mode is on
/// ([`DEV_INSECURE_HEADER`]).
pub const INSECURE_DEV_WARNING: &str = "ROSHERA_DEV_INSECURE is set — authentication is \
     NOT REQUIRED. A request that sends a valid credential (a login's bearer token or an \
     API key) is that principal, and a valid login is signed in. A request with no \
     credential, or with one the server rejects (logged, by its scheme), is the anonymous \
     dev user: it is granted full permissions, the drawing policy treats it as a PERSON \
     unless it sends an X-Roshera-Agent header, and it is NOT signed in, so it cannot sign \
     what a person signs (approve an agent's approval request or a change, change a part's \
     value, waive, approve a sheet or a part's target, confirm GD&T). Every response \
     carries X-Roshera-Dev-Insecure: 1. This is a local-development convenience and MUST \
     NOT be set in any deployment that fronts real users, runs a pilot, or is reachable \
     from a network.";

/// The response header every answer carries while [`AuthPosture::InsecureDevBypass`]
/// is on (`1`), so a client -- the app's banner, a script -- can tell a dev
/// server from a real one on any response. Absent under
/// [`AuthPosture::Required`]. CORS exposes it (`build_cors_layer`): the app
/// calls the server cross-origin and could not read it otherwise.
pub(crate) const DEV_INSECURE_HEADER: &str = "x-roshera-dev-insecure";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPosture {
    /// Enforce a valid credential on every non-exempt request. Missing
    /// or invalid credentials are rejected with 401 at the middleware
    /// boundary before any handler runs. The default.
    Required,
    /// Local-development bypass: inject a permissive `AuthInfo` (every
    /// geometry permission) without checking any credential. Selected
    /// only by `ROSHERA_DEV_INSECURE=1`. Never a default.
    InsecureDevBypass,
}

impl AuthPosture {
    /// Resolve the posture from the process environment. Logs loudly
    /// when it lands on [`AuthPosture::InsecureDevBypass`] so an
    /// operator who set the flag — or inherited it from a shell profile
    /// — sees it on every boot.
    pub fn from_env() -> Self {
        let posture = Self::from_env_with(|k| std::env::var(k).ok());
        if posture == AuthPosture::InsecureDevBypass {
            tracing::warn!(target: "api_server.auth.insecure", "{INSECURE_DEV_WARNING}");
            // Also straight to stderr: a log filter (`RUST_LOG=error`) must
            // not make the bypass silent.
            eprintln!("\n  WARNING: {INSECURE_DEV_WARNING}\n");
        }
        posture
    }

    /// Environment-getter seam for [`AuthPosture::from_env`]. Callers
    /// (and tests) supply the lookup closure so resolution is
    /// deterministic and does not race the process-global environment.
    pub fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let truthy = get("ROSHERA_DEV_INSECURE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if truthy {
            AuthPosture::InsecureDevBypass
        } else {
            AuthPosture::Required
        }
    }
}

/// State handed to the global [`auth_middleware`] layer: the process's
/// single `AuthManager` plus the resolved [`AuthPosture`]. Bundled so
/// the posture is baked into the router at build time rather than read
/// from the environment on every request — which makes the enforcement
/// path deterministic under test and immune to mid-flight env mutation.
#[derive(Clone)]
pub struct AuthLayerState {
    pub auth_manager: Arc<AuthManager>,
    pub posture: AuthPosture,
}

/// Build a permissive AuthInfo for the `ROSHERA_DEV_INSECURE` bypass.
/// Every permission is granted; user_id is a stable sentinel so audit
/// logs are still distinguishable from real users.
///
/// This is reached only when the resolved [`AuthPosture`] is
/// [`AuthPosture::InsecureDevBypass`], which itself logs a loud warning
/// once at startup ([`AuthPosture::from_env`]), for a request that sends no
/// valid credential. Full permissions — including `DeleteGeometry` — so a
/// local dev frontend can exercise the whole surface without a credential.
/// The user id of the `ROSHERA_DEV_INSECURE` credential ([`dev_auth_info`]).
pub(crate) const DEV_INSECURE_USER_ID: &str = "dev-insecure";
/// The session id of the `ROSHERA_DEV_INSECURE` credential.
const DEV_INSECURE_SESSION_ID: &str = "dev-session";

/// Whether `auth` is the `ROSHERA_DEV_INSECURE` bypass credential, which a
/// caller with no valid credential gets: a person's acts that need a real
/// login (every signature, `policy::logged_in`) refuse it.
pub(crate) fn is_dev_credential(auth: &AuthInfo) -> bool {
    auth.user_id == DEV_INSECURE_USER_ID
        && auth.session_id.as_deref() == Some(DEV_INSECURE_SESSION_ID)
}

fn dev_auth_info() -> AuthInfo {
    AuthInfo {
        user_id: DEV_INSECURE_USER_ID.to_string(),
        session_id: Some(DEV_INSECURE_SESSION_ID.to_string()),
        permissions: vec![
            Permission::CreateGeometry,
            Permission::ModifyGeometry,
            Permission::DeleteGeometry,
            Permission::ViewGeometry,
            Permission::ExportGeometry,
            Permission::RecordSession,
            Permission::ModifySettings,
        ],
        roles: vec!["dev".to_string()],
        is_api_key: false,
        principal: PrincipalKind::Human,
        rejected_credential: None,
    }
}

/// Returns true when `auth_middleware` should admit this path without a
/// credential. This is the authentication surface's public allowlist —
/// the exact set of routes reachable before you hold a credential — and
/// it is deliberately tiny and enumerated (no prefix wildcards beyond
/// the two that are load-bearing) so a new route cannot fall into it by
/// accident:
///
/// * `/` and `/health` — liveness/readiness probes. An orchestrator
///   must be able to health-check the container without a credential.
/// * `/ws` — the WebSocket *upgrade*. The socket carries the full
///   geometry command surface and is authenticated in-band, per
///   connection, in `protocol::message_handlers`: a header-based 401
///   here would abort the upgrade before the client can send its
///   `Authenticate` frame. The in-band gate refuses every command frame
///   until authentication succeeds, so exempting the upgrade does not
///   expose the command surface.
/// * `/api/auth/login`, `/api/auth/register`, `/api/auth/refresh` — the
///   credential-issuing routes. Requiring a credential to reach the
///   only routes that mint one would make authentication unreachable.
///   `/api/auth/setup` tells the sign-in screen whether the first account
///   is still to be made, and nothing more.
///   `/api/auth/logout` is deliberately *not* here: revoking a session
///   requires presenting that session's token, which the middleware
///   validates like any other request.
pub(crate) fn path_is_exempt(path: &str) -> bool {
    matches!(
        path,
        "/" | "/health"
            | "/api/auth/login"
            | "/api/auth/register"
            | "/api/auth/refresh"
            | "/api/auth/setup"
    ) || path == "/ws"
        || path.starts_with("/ws/")
}

/// Authentication middleware that validates JWT tokens or API keys.
///
/// Layered globally onto the router with an [`AuthLayerState`] carrying
/// the process's single `AuthManager` and the resolved [`AuthPosture`].
///
/// Path-based exemptions (`path_is_exempt`) skip `/` and `/health` so
/// liveness probes need no credential. **`/ws` is no longer exempt at
/// this layer for anything but the upgrade handshake** — the WebSocket
/// carries the full geometry command surface and is gated in-band per
/// connection in `protocol::message_handlers` (a header-based 401 here
/// would break the upgrade before the client can send its
/// `Authenticate` frame; see that module for the in-band gate).
///
/// Posture:
///
/// * [`AuthPosture::Required`] (default) — a missing, malformed, or
///   invalid `Authorization` header returns 401 immediately. There is
///   no anonymous pass-through: the previous soft mode is gone.
/// * [`AuthPosture::InsecureDevBypass`] (`ROSHERA_DEV_INSECURE=1`) — a
///   valid credential is validated and honoured exactly as above (a login
///   is signed in; an API key is its principal); no credential, or one the
///   server rejects, is the permissive anonymous dev identity, never a 401
///   (a stale MCP key, an app token from before a restart). A rejection is
///   logged by its scheme and carried on the identity
///   ([`AuthInfo::rejected_credential`]) so a refusal can say so. Every
///   response carries [`DEV_INSECURE_HEADER`]; the posture also logs a loud
///   warning once at startup.
pub async fn auth_middleware(
    State(layer): State<AuthLayerState>,
    mut request: Request,
    next: Next,
) -> Response {
    let mut response = match auth_middleware_inner(&layer, &mut request).await {
        Ok(()) => next.run(request).await,
        Err(e) => e.into_response(),
    };
    if layer.posture == AuthPosture::InsecureDevBypass {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(DEV_INSECURE_HEADER),
            axum::http::HeaderValue::from_static("1"),
        );
    }
    response
}

/// Internal helper that performs the credential check and mutates the
/// request's extensions, returning `Ok(())` if the request should
/// proceed (with `AuthInfo` injected) or `Err(AuthError)` if it should
/// be rejected at the middleware boundary. Split out so the outer
/// `auth_middleware` returns plain `Response` — axum's
/// `from_fn_with_state` requires the middleware future's output to be
/// `IntoResponse`, and a `Result<…, AuthError>` falls foul of the
/// `FromFn` extractor-tuple resolver in axum 0.8 when mixed with the
/// `State` extractor.
async fn auth_middleware_inner(
    layer: &AuthLayerState,
    request: &mut Request,
) -> Result<(), AuthError> {
    // Exempt the public surface (health checks, WS upgrade, root).
    if path_is_exempt(request.uri().path()) {
        return Ok(());
    }

    let auth_header = request
        .headers()
        .get(AUTHORIZATION)
        .map(|h| h.to_str().map(str::to_string));

    if layer.posture == AuthPosture::InsecureDevBypass {
        // Dev mode honours a real login (Varun, 2026-12-08): a valid
        // credential is that principal. No credential is the anonymous dev
        // user, and so is a rejected one -- never a 401 here, so the MCP's
        // stale key and the app's token from before a restart keep working --
        // but the rejection is logged and carried, never silent.
        let rejection = match auth_header {
            None => {
                insert_dev_identity(request, None);
                return Ok(());
            }
            Some(Err(_)) => AuthError {
                error: "the Authorization header is not text".to_string(),
                code: "AUTH_INVALID_FORMAT".to_string(),
                status: 401,
            },
            Some(Ok(header)) => match apply_credential(layer, request, &header).await {
                Ok(()) => return Ok(()),
                // A valid API key over its own budget is that key, not a
                // stranger: it is answered 429 as in the required posture,
                // never quietly re-made as somebody else.
                Err(e) if e.code == "API_KEY_RATE_LIMITED" => return Err(e),
                Err(e) => e,
            },
        };
        let scheme = request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .map(credential_scheme)
            .unwrap_or("Authorization header");
        warn!(
            target: "api_server.auth.insecure",
            scheme,
            reason = %rejection.error,
            "ROSHERA_DEV_INSECURE: the {scheme} credential this request sent was rejected ({}); \
             the request is the anonymous dev user, who is not signed in",
            rejection.error
        );
        insert_dev_identity(request, Some(format!("{scheme} ({})", rejection.error)));
        return Ok(());
    }

    // AuthPosture::Required — a valid credential is mandatory.
    let auth_header = auth_header.and_then(Result::ok).ok_or_else(|| AuthError {
        error: "Missing authorization header".to_string(),
        code: "AUTH_MISSING".to_string(),
        status: 401,
    })?;
    apply_credential(layer, request, &auth_header).await
}

/// The anonymous dev identity onto `request`, with the rejected credential
/// that made it so, when one was sent.
fn insert_dev_identity(request: &mut Request, rejected_credential: Option<String>) {
    request.extensions_mut().insert(AuthInfo {
        rejected_credential,
        ..dev_auth_info()
    });
}

/// The scheme an `Authorization` value names -- `Bearer`, `ApiKey`, or the
/// header itself when it names neither -- for a log line and a refusal.
/// Never any of the secret.
fn credential_scheme(header: &str) -> &'static str {
    if header.starts_with("Bearer ") {
        "Bearer"
    } else if header.starts_with("ApiKey ") {
        "ApiKey"
    } else {
        "Authorization header"
    }
}

/// Validate one `Authorization` value (a login's bearer token or an API key)
/// and, when it is valid, put the identity it names on `request`. The one
/// validation both postures use.
async fn apply_credential(
    layer: &AuthLayerState,
    request: &mut Request,
    auth_header: &str,
) -> Result<(), AuthError> {
    let auth_info = if let Some(token) = auth_header.strip_prefix("Bearer ") {
        validate_jwt(layer.auth_manager.as_ref(), token).await?
    } else if let Some(api_key) = auth_header.strip_prefix("ApiKey ") {
        let (info, key_identity) = validate_api_key(layer.auth_manager.as_ref(), api_key).await?;
        // The verified key's id, exposed to downstream layers so
        // `agent_activity::record_agent_operations` can attribute an
        // agent request to the ACP session whose per-session key this
        // is — the key id is the one certain link (see that module's
        // attribution contract).
        request.extensions_mut().insert(key_identity);
        info
    } else {
        return Err(AuthError {
            error: "Invalid authorization format".to_string(),
            code: "AUTH_INVALID_FORMAT".to_string(),
            status: 401,
        });
    };

    // Insert auth info into request extensions
    request.extensions_mut().insert(auth_info);

    Ok(())
}

/// Permission-checking middleware (legacy `AuthError`-shaped variant).
///
/// Retained for callers that want the simple `AuthError` JSON shape.
/// New mutation routes should layer one of the typed
/// `require_*_geometry` middlewares below, which return the catalogued
/// `ApiError::permission_denied(...)` so the failure participates in
/// the stable error catalog the rest of the API exposes.
pub async fn require_permission(
    required_permission: Permission,
) -> impl Fn(
    Request,
    Next,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Response, AuthError>> + Send>,
> + Clone {
    move |request: Request, next: Next| {
        let required = required_permission.clone();
        Box::pin(async move {
            // Get auth info from request extensions
            let auth_info = request
                .extensions()
                .get::<AuthInfo>()
                .ok_or_else(|| AuthError {
                    error: "Authentication required".to_string(),
                    code: "AUTH_REQUIRED".to_string(),
                    status: 401,
                })?
                .clone();

            // Check if user has required permission
            if !auth_info.permissions.contains(&required) {
                return Err(AuthError {
                    error: format!("Permission denied: {:?} required", required),
                    code: "PERMISSION_DENIED".to_string(),
                    status: 403,
                });
            }

            Ok(next.run(request).await)
        })
    }
}

// =====================================================================
// AUDIT-H7 — typed per-route permission gates for kernel mutations.
//
// Every mutation handler exposed by the api-server (fillet, chamfer,
// boolean, extrude, delete-geometry, …) receives `AuthInfo` via the
// `FromRequestParts` impl above but, prior to AUDIT-H7, never inspected
// the `permissions` field. In soft mode (`ROSHERA_REQUIRE_AUTH` unset)
// the anonymous `AuthInfo` carries an empty permission list, so no
// caller is ever rejected; in strict mode the same handlers still
// happily executed against any valid token regardless of the scopes
// it actually carries. The middlewares below close that gap:
//
//   1. They are layered per-route via `.route_layer(...)` in
//      `build_router`, so adding a new mutation route forces the
//      developer to think about which permission gates it.
//   2. They short-circuit with `ApiError::permission_denied(...)`,
//      which serialises to the stable `permission_denied` code in
//      the error catalog (HTTP 403, non-retryable). Agents
//      pattern-matching on `error_code` get the same wire shape they
//      already handle from `/api/permissions/*` and the explicit
//      lock-conflict surface.
//   3. They are *enforced only when `ROSHERA_REQUIRE_AUTH=1`*. In
//      soft mode (development default) they pass through. This
//      matches `auth_middleware`'s own soft/strict mode matrix and
//      lets existing dev frontends that have not yet wired
//      Authorization headers continue working until the operator
//      flips the env var. The strict-mode toggle is the single
//      switch that activates both layers of the protection.
// =====================================================================

/// Inner helper shared by every `require_*_geometry` middleware. In
/// strict mode (`ROSHERA_REQUIRE_AUTH=1`) the request's `AuthInfo`
/// extension must contain `required`; otherwise the layer short-
/// circuits with `ApiError::permission_denied(name)`. In soft mode
/// the layer is a no-op and forwards to `next`.
async fn enforce_permission_layer(
    required: Permission,
    name: &'static str,
    request: Request,
    next: Next,
) -> Response {
    // The global `auth_middleware` runs before this per-route layer and
    // always injects an `AuthInfo`: a validated credential under
    // `AuthPosture::Required`, or a full-permission dev identity under
    // `AuthPosture::InsecureDevBypass`. This layer therefore only has to
    // refine the check to scope. A missing extension is unreachable in
    // normal operation (it would mean the front door was bypassed); we
    // fail closed on it regardless.
    let auth_info = match request.extensions().get::<AuthInfo>().cloned() {
        Some(info) => info,
        None => {
            return crate::error_catalog::ApiError::permission_denied(name).into_response();
        }
    };

    if auth_info.permissions.contains(&required) {
        return next.run(request).await;
    }

    tracing::warn!(
        target: "api_server.auth.permission_denied",
        user_id = %auth_info.user_id,
        required = %name,
        "rejected mutation: caller lacks required permission",
    );
    crate::error_catalog::ApiError::permission_denied(name).into_response()
}

/// Direct in-handler check used by handlers that don't take a
/// `route_layer` (typically because the same Axum path serves both a
/// read and a mutate verb, and only the mutating verb should gate).
/// Returns `Ok(())` to proceed, `Err(ApiError)` to short-circuit with
/// a 403.
///
/// The caller reaches this only after the global `auth_middleware` has
/// admitted the request, so `auth` is either a validated credential
/// (`AuthPosture::Required`) or the full-permission dev identity
/// (`AuthPosture::InsecureDevBypass`). The check is therefore an
/// unconditional scope test. Use the route-layer form when possible —
/// it keeps the policy at the router definition site rather than buried
/// in handler bodies.
pub fn enforce_permission(
    auth: &AuthInfo,
    required: Permission,
    name: &'static str,
) -> Result<(), crate::error_catalog::ApiError> {
    if auth.permissions.contains(&required) {
        return Ok(());
    }
    tracing::warn!(
        target: "api_server.auth.permission_denied",
        user_id = %auth.user_id,
        required = %name,
        "rejected mutation: caller lacks required permission",
    );
    Err(crate::error_catalog::ApiError::permission_denied(name))
}

/// Route layer for endpoints that introduce new geometry into the
/// model: `/api/geometry` (POST), `/api/geometry/extrude` (POST),
/// `/api/sketch/{id}/extrude` (POST), `/api/sketch/{id}/revolve`
/// (POST), `/api/csketch/{id}/extrude` (POST),
/// `/api/csketch/{id}/revolve` (POST), …
pub async fn require_create_geometry(request: Request, next: Next) -> Response {
    enforce_permission_layer(Permission::CreateGeometry, "create_geometry", request, next).await
}

/// Route layer for endpoints that mutate an existing solid in place:
/// fillet, chamfer, shell, mirror, pattern, boolean, face-extrude,
/// transform, …
pub async fn require_modify_geometry(request: Request, next: Next) -> Response {
    enforce_permission_layer(Permission::ModifyGeometry, "modify_geometry", request, next).await
}

/// Route layer for endpoints that delete a solid from the model.
pub async fn require_delete_geometry(request: Request, next: Next) -> Response {
    enforce_permission_layer(Permission::DeleteGeometry, "delete_geometry", request, next).await
}

/// Route layer for endpoints that export geometry to STL/OBJ/STEP/…
pub async fn require_export_geometry(request: Request, next: Next) -> Response {
    enforce_permission_layer(Permission::ExportGeometry, "export_geometry", request, next).await
}

/// Route layer for the AI provider connection dialog: `GET/PUT/DELETE
/// /api/ai/provider`, `POST /api/ai/provider/test`. Applied to the read
/// as well as the writes — the response surfaces CLI sign-in state and
/// the credential resolution/shadow report, which is configuration
/// surface a Viewer-role caller has no business probing even though
/// none of it is a raw secret.
pub async fn require_modify_settings(request: Request, next: Next) -> Response {
    enforce_permission_layer(Permission::ModifySettings, "modify_settings", request, next).await
}

/// Validate JWT token
async fn validate_jwt(auth_manager: &AuthManager, token: &str) -> Result<AuthInfo, AuthError> {
    match auth_manager.verify_token(token) {
        Ok(claims) => {
            debug!("JWT validated for user: {}", claims.sub);

            // Get user permissions (simplified - in real app, query from DB)
            let permissions = get_default_user_permissions();

            Ok(AuthInfo {
                user_id: claims.sub.clone(),
                session_id: Some(claims.jti.clone()), // Use JWT ID as session ID
                permissions,
                roles: vec!["user".to_string()], // Default role
                is_api_key: false,
                principal: claims.principal.clone(),
                rejected_credential: None,
            })
        }
        Err(e) => {
            warn!("JWT validation failed: {}", e);
            Err(AuthError {
                error: "Invalid or expired token".to_string(),
                code: "TOKEN_INVALID".to_string(),
                status: 401,
            })
        }
    }
}

/// Validate API key. Returns the derived `AuthInfo` together with the
/// verified key's identity (`agent_activity::ApiKeyIdentity`) so the
/// caller can expose the key id — never the secret — to downstream
/// attribution layers.
async fn validate_api_key(
    auth_manager: &AuthManager,
    api_key: &str,
) -> Result<(AuthInfo, crate::agent_activity::ApiKeyIdentity), AuthError> {
    match auth_manager.verify_api_key(api_key) {
        Ok(key_info) => {
            debug!("API key validated for user: {}", key_info.user_id);

            // Decode the stored permission strings back into `Permission`
            // via the one canonical codec (`Permission::from_str`,
            // `session-manager/src/permissions.rs`). This used to match
            // a hand-written snake_case alphabet ("create_geometry", …)
            // that no writer in the codebase ever produced — every key's
            // permissions are minted and persisted in the PascalCase
            // form (`get_user_permission_strings`, `provision_api_key`,
            // the SQL persistence path in `database.rs`), so every
            // string here silently fell through to `None` and any
            // API-key-authenticated request — including a goose ACP
            // session's minted agent key — carried an EMPTY permission
            // set no matter what it was provisioned with.
            let permissions: Vec<Permission> = key_info
                .permissions
                .iter()
                .filter_map(|p| Permission::from_str(p))
                .collect();

            Ok((
                AuthInfo {
                    user_id: key_info.user_id,
                    session_id: None,
                    permissions,
                    roles: vec!["api_user".to_string()], // API key role
                    is_api_key: true,
                    principal: key_info.principal,
                    rejected_credential: None,
                },
                crate::agent_activity::ApiKeyIdentity(key_info.id),
            ))
        }
        // A spent budget is not a bad key: answering 401 here sent the
        // agent to replace a credential that was fine.
        Err(shared_types::SessionError::RateLimitExceeded) => {
            let (requests, window, retry) = auth_manager
                .api_key_rate_limit_retry(api_key)
                .unwrap_or((0, 0, 0));
            warn!(
                "API key rate limited: {requests} requests per {window} s used; retry in {retry} s"
            );
            Err(AuthError {
                error: format!(
                    "This API key has used its {requests} requests per {window} s \
                     (counted over a sliding window); retry in {retry} s. The key itself is valid."
                ),
                code: "API_KEY_RATE_LIMITED".to_string(),
                status: 429,
            })
        }
        Err(e) => {
            warn!("API key validation failed: {}", e);
            Err(AuthError {
                error: "Invalid API key".to_string(),
                code: "API_KEY_INVALID".to_string(),
                status: 401,
            })
        }
    }
}

/// Get default permissions for authenticated users.
///
/// Includes `DeleteGeometry`: a logged-in human driving the frontend
/// must be able to delete a solid. Omitting it (as an earlier revision
/// did) meant that under `AuthPosture::Required` a valid JWT user was
/// silently 403'd on every delete while creates and modifies succeeded
/// — an inconsistency that only surfaces once auth is actually enforced.
/// Scoped-down credentials (API keys) still carry exactly the
/// permissions minted into them; this default applies to JWT sessions.
pub(crate) fn get_default_user_permissions() -> Vec<Permission> {
    vec![
        Permission::CreateGeometry,
        Permission::ModifyGeometry,
        Permission::DeleteGeometry,
        Permission::ViewGeometry,
        Permission::ExportGeometry,
        Permission::RecordSession,
        // Lets an authenticated JWT session use the AI provider
        // connection dialog (`GET/PUT/DELETE /api/ai/provider`, `POST
        // /api/ai/provider/test`). Without this, every logged-in human
        // frontend user gets 403'd on the dialog under
        // `AuthPosture::Required` — `Permission::ModifySettings` existed
        // in the enum but was granted to nobody until this line.
        Permission::ModifySettings,
    ]
}

/// A rate-limit bucket class. Each class gets its own independent budget
/// per identity — see [`rate_limit_middleware`] — so that high-frequency
/// traffic in one class (the viewport polling `/api/parts`, an agent
/// turn issuing dozens of MCP tool calls) cannot exhaust the budget a
/// low-frequency class needs (opening the AI-provider dialog).
///
/// # Per-class budgets and the worst-case total
///
/// | Class            | Budget       | Why                                                             |
/// |-------------------|-------------|-------------------------------------------------------------------|
/// | [`Preview`](Self::Preview)       | 600 req/min | A tool's side-effect-free preview, sent as a value is typed or dragged. |
/// | [`Drag`](Self::Drag)             | 1800 req/min | A live sketch drag's frames, one every 40 ms while the button is down (1500/min), with room to spare. |
/// | [`Poll`](Self::Poll)             | 300 req/min | Frequent, non-mutating browser reads (parts/datums/hierarchy/scene/perception/viewport-bridge status), often several panels polling concurrently. |
/// | [`Agent`](Self::Agent)           | 240 req/min | `/acp` plus any MCP-tagged request; must absorb one full agent turn's burst of tool calls without any single call tripping the limiter. |
/// | [`Ambient`](Self::Ambient)       | 240 req/min | What a tab writes in the background on the person's behalf: the Blackboard notebook's sync (`/api/blackboard*` writes) and pointer sharing (`POST /api/agent/user-context`). A resync once sent 341 notebook writes and starved every edit (2026-12-12). |
/// | [`Mutation`](Self::Mutation)     | 100 req/min | Everything else: real user/agent actions that change state, plus the auth-exempt `/health` probe. Unchanged from the original single-bucket figure. |
/// | [`ProviderConfig`](Self::ProviderConfig) | 30 req/min | The AI-provider dialog (`/api/ai/provider`, all methods) — low-frequency human configuration traffic that must never starve behind poll/mutation noise; this is the exact bug this module fixes. |
/// | [`ProviderTest`](Self::ProviderTest)     | 10 req/min | `/api/ai/provider/test` makes a real outbound vendor round trip, so it is deliberately tighter than `ProviderConfig` rather than sharing its bucket or being exempted outright. |
/// | [`EvalHarness`](Self::EvalHarness) | 6000 req/min | Opt-in, server-side-allowlisted only (see [`is_eval_identity`]) — the nightly `roshera-eval` sweep, which posts hundreds of mutations per scenario across 18 scenarios and cannot fit inside `Mutation`'s 100/min. Nobody lands here by default; see that function's doc for why this cannot be acquired by a spoofed header. |
///
/// **Worst-case total per identity per minute is now 600 + 1800 + 300 +
/// 240 + 240 + 100 + 30 + 10 + 6000 = 9320** for an identity on the
/// `EvalHarness` allowlist, 3320 for everyone else. Splitting one bucket into nine
/// necessarily raises the ceiling a client *may* reach across all
/// classes combined — that is the intended trade, not an oversight: the
/// goal is that no class can starve another, not a higher single-class
/// ceiling. `EvalHarness` is wide but still bounded — it is a dedicated
/// rate class, not a bypass — and it is reachable only by an identity
/// `auth_middleware` has already validated and that a server-side env
/// allowlist names explicitly; every individual bucket above is finite
/// (none of them is "unlimited", and `Mutation` keeps the original
/// figure exactly for everyone not on that allowlist).
///
/// No path in this classifier is unbounded: [`classify_request`] always
/// returns exactly one of the nine classes above, so every request lands
/// in a bucket with a finite budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateLimitClass {
    /// A tool's side-effect-free preview (see [`PREVIEW_PATHS`]): run on a
    /// snapshot and restored, sent as a value is typed or dragged. Its own
    /// budget, so previewing never spends the one real edits need.
    Preview,
    /// A live sketch drag's frames (see [`is_sketch_drag`]): the solver
    /// follows the cursor while the button is down, a frame every 40 ms.
    /// Each frame re-solves the sketch in memory and records nothing; its
    /// own budget, so a drag never spends the one real edits need.
    Drag,
    /// Frequent, non-mutating browser/viewport reads. Matched by
    /// GET/HEAD on a known read-only prefix (see [`is_poll_prefix`]).
    Poll,
    /// `/acp` traffic and any request carrying a non-empty
    /// `X-Roshera-Agent` header — the same header
    /// `main::agent_author_layer` reads to attribute kernel ops to the
    /// requesting agent, sent by the MCP server and any direct agent
    /// caller. Checked before the poll/mutation split, so an agent's own
    /// reads (e.g. polling `/api/frame` mid-turn) land here too, not in
    /// `Poll` or `Mutation`.
    Agent,
    /// `GET/PUT/DELETE /api/ai/provider` — the AI-provider connection
    /// dialog.
    ProviderConfig,
    /// `POST /api/ai/provider/test` — same dialog surface as
    /// `ProviderConfig`, split out because this one call costs a real
    /// vendor round trip.
    ProviderTest,
    /// The nightly `roshera-eval` sweep. Granted ONLY when the request's
    /// already-validated `AuthInfo.user_id` (never a client-supplied
    /// header) appears on the server-side `ROSHERA_EVAL_IDENTITIES`
    /// allowlist — see [`is_eval_identity`] for the full contract.
    EvalHarness,
    /// Background writes a tab makes on the person's behalf: the
    /// Blackboard notebook's sync and pointer sharing (see
    /// [`is_ambient_write`]). Their own bucket, so however many a resync or
    /// a retry sends, the person's edits are never refused for them.
    Ambient,
    /// Everything not matched above: sketch/csketch/boolean/assembly/
    /// timeline mutations, session and auth-credential routes (including
    /// `/health`), and any GET that isn't on the poll allowlist.
    Mutation,
}

impl RateLimitClass {
    /// `(bucket label, max requests, window in seconds)`. The label is
    /// folded into the bucket key (`"{client_id}|{label}"`) so the nine
    /// classes cannot collide inside `AuthManager`'s shared
    /// `rate_limits` map.
    const fn budget(self) -> (&'static str, usize, i64) {
        match self {
            RateLimitClass::Poll => ("poll", 300, 60),
            RateLimitClass::Preview => ("preview", 600, 60),
            RateLimitClass::Drag => ("drag", 1800, 60),
            RateLimitClass::Agent => ("agent", 240, 60),
            RateLimitClass::Ambient => ("ambient", 240, 60),
            RateLimitClass::Mutation => ("mutation", 100, 60),
            RateLimitClass::ProviderConfig => ("provider-config", 30, 60),
            RateLimitClass::ProviderTest => ("provider-test", 10, 60),
            RateLimitClass::EvalHarness => ("eval-harness", 6000, 60),
        }
    }
}

/// Parse the `ROSHERA_EVAL_IDENTITIES` allowlist: a comma-separated list
/// of `AuthInfo.user_id` values — **not usernames**. `handlers::auth::login`
/// mints `user_id = format!("user_{username}")`, so an operator who lists
/// the bare username (e.g. `eval-account`) instead of the minted id
/// (`user_eval-account`) would list an allowlist entry that never
/// matches any real request. Empty entries produced by stray/trailing
/// commas or whitespace are dropped. Environment-getter seam mirrors
/// [`AuthPosture::from_env_with`]: callers (and tests) supply the lookup
/// closure so resolution is deterministic and tests never touch the
/// process environment or the cached production reader below.
fn eval_identities_from_env_with<F>(get: F) -> Vec<String>
where
    F: Fn(&str) -> Option<String>,
{
    get("ROSHERA_EVAL_IDENTITIES")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Cached resolution of the `ROSHERA_EVAL_IDENTITIES` env allowlist —
/// read once per process, the same discipline [`AuthPosture::from_env`]
/// uses, rather than re-parsing the environment on every request. Tests
/// MUST NOT call this: it is a process-global `OnceLock`, so the first
/// value observed by any test in the binary would pin every later test.
/// Tests call [`eval_identities_from_env_with`] (or [`is_eval_identity`]
/// directly with an explicit slice) instead.
fn eval_identities_from_env() -> &'static [String] {
    static ALLOWLIST: OnceLock<Vec<String>> = OnceLock::new();
    ALLOWLIST.get_or_init(|| eval_identities_from_env_with(|k| std::env::var(k).ok()))
}

/// The ONLY gate for [`RateLimitClass::EvalHarness`]: true when
/// `user_id` — which callers MUST source from `request.extensions().get::<AuthInfo>()`,
/// i.e. an identity `auth_middleware` has already cryptographically
/// validated (a verified JWT or API key) — appears verbatim in
/// `allowlist`.
///
/// This is deliberately a pure function with no header, IP, or
/// `client_id`-fallback input: [`rate_limit_middleware`]'s own `client_id`
/// falls back to the client-supplied `X-Forwarded-For` header for
/// unauthenticated requests, and keying the eval exemption off that value
/// would let ANY caller mint the eval budget for free by sending
/// `X-Forwarded-For: <allowlisted-id>` with no credential at all — exactly
/// the header-spoofing pattern this exemption must never become. Being
/// pure also makes it fully testable with an explicit slice, independent
/// of [`eval_identities_from_env`]'s process-global cache.
fn is_eval_identity(user_id: &str, allowlist: &[String]) -> bool {
    allowlist.iter().any(|id| id == user_id)
}

/// Read-only prefixes the frontend/viewport polls continuously (see
/// `ModelTree.tsx`, `Datums.tsx`, `AgentEyePanel.tsx` in `roshera-app`).
/// Only GET/HEAD on these prefixes count as [`RateLimitClass::Poll`] —
/// several of them (`/api/parts`, `/api/datums`, `/api/agent/parts`)
/// also serve POST/DELETE mutations on the same path (create, clear-all,
/// rename), which must fall through to [`RateLimitClass::Mutation`]
/// instead, so the method check in [`classify_request`] is load-bearing,
/// not incidental.
const POLL_PREFIXES: &[&str] = &[
    "/api/parts",
    "/api/datums",
    "/api/hierarchy",
    "/api/scene",
    "/api/agent",
    "/api/viewport",
    // Read-only observed-agent-activity snapshot (`agent_activity.rs`),
    // polled ~1 Hz by the Blackboard while a turn runs — it must not
    // drain the caller's Mutation budget. GET-only route; the method
    // check in `classify_request` keeps this listing safe regardless.
    "/api/acp/activity",
    // Polled every few seconds by the Blackboard, the timeline bar, the
    // document switcher and the sketch panel. As Mutation, one idle tab spent
    // ~60 of the 100/min mutation budget on these GETs and two tabs exhausted
    // it, so creating or opening a document came back 429. GET/HEAD only.
    "/api/blackboard",
    "/api/timeline",
    "/api/branches",
    "/api/durability",
    "/api/documents",
    "/api/document",
    "/api/sketch",
    // The sketch workbench re-reads its sketch (snapshot, freedoms,
    // constraints) after every change: as Mutation, a few sketch actions
    // spent the user's whole 100/min budget and every tab of theirs came
    // back 429 (Varun 2026-11-14: "unable to select parts and features").
    "/api/csketch",
    // The approval requests, polled every few seconds by the app: as
    // Mutation they spent ~20/min of an idle tab's edit budget (2026-12-12).
    // GET/HEAD only -- creating or deciding an approval stays Mutation.
    "/api/approvals",
];

/// A write the app makes in the background on the person's behalf, not an
/// edit of theirs: the Blackboard notebook's sync (`POST`/`PATCH`/`DELETE`
/// under `/api/blackboard`) and pointer sharing (`/api/agent/user-context`).
/// Called only for non-GET requests; an agent's own writes are classed
/// [`RateLimitClass::Agent`] before this is asked.
fn is_ambient_write(path: &str) -> bool {
    let under = |prefix: &str| {
        path.strip_prefix(prefix)
            .map(|rest| rest.is_empty() || rest.starts_with('/'))
            .unwrap_or(false)
    };
    under("/api/blackboard") || under("/api/agent/user-context")
}

/// The preview routes: each runs its operation against a snapshot of the
/// model and restores it -- no id mapped, no frame broadcast, no event
/// recorded. Exact paths, so a look-alike never lands in this budget.
const PREVIEW_PATHS: &[&str] = &[
    "/api/geometry/preview",
    "/api/geometry/face/extrude/preview",
    "/api/section/preview",
    "/api/sketch/regions/preview",
];

/// `POST /api/csketch/{id}/drag` and nothing else: the id must be a sketch
/// id, and a longer or shorter path is not a drag.
fn is_sketch_drag(path: &str) -> bool {
    path.strip_prefix("/api/csketch/")
        .and_then(|rest| rest.strip_suffix("/drag"))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

fn is_poll_prefix(path: &str) -> bool {
    POLL_PREFIXES.iter().any(|prefix| {
        path.strip_prefix(prefix)
            .map(|rest| rest.is_empty() || rest.starts_with('/'))
            .unwrap_or(false)
    })
}

/// Classify a request into a [`RateLimitClass`] for [`rate_limit_middleware`].
/// Thin wrapper over [`classify_request_with_allowlist`] using the
/// process's cached [`eval_identities_from_env`]; see that function for
/// why tests drive the `_with_allowlist` core directly instead.
fn classify_request(request: &Request) -> RateLimitClass {
    classify_request_with_allowlist(request, eval_identities_from_env())
}

/// Order matters: `/api/ai/provider/test` and `/api/ai/provider` are
/// checked first so they can never fall into `Agent` (an MCP-tagged
/// probe of the dialog would otherwise share the agent bucket) or `Poll`
/// (a GET on the dialog would otherwise share the poll bucket) — both of
/// which would reintroduce a starvation path for the exact surface this
/// module protects. `EvalHarness` is checked next, ahead of `/acp` and
/// the `X-Roshera-Agent` header split: the `roshera-eval` client sends
/// that same header on every request (it mirrors the production MCP
/// client), so if the eval check ran after the agent-header check an
/// allowlisted eval identity's traffic would be silently classified as
/// `Agent` (240/min) instead of `EvalHarness` (6000/min) and the
/// exemption would be dead code for the exact traffic it exists to
/// serve. `Agent` is checked before the poll/mutation split so a
/// non-exempt agent's own read traffic is bounded by the agent budget,
/// not the human poll budget.
fn classify_request_with_allowlist(request: &Request, eval_allowlist: &[String]) -> RateLimitClass {
    let path = request.uri().path();

    if path == "/api/ai/provider/test" {
        return RateLimitClass::ProviderTest;
    }
    if path == "/api/ai/provider" {
        return RateLimitClass::ProviderConfig;
    }
    // See `is_eval_identity`'s doc: gated on the AuthInfo `auth_middleware`
    // already validated, never on a client-supplied header.
    if let Some(auth_info) = request.extensions().get::<AuthInfo>() {
        if is_eval_identity(&auth_info.user_id, eval_allowlist) {
            return RateLimitClass::EvalHarness;
        }
    }
    if path == "/acp" || path.starts_with("/acp/") {
        return RateLimitClass::Agent;
    }
    let is_agent_traffic = request
        .headers()
        .get("x-roshera-agent")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| !v.is_empty());
    if is_agent_traffic {
        return RateLimitClass::Agent;
    }
    let method = request.method();
    let read = method == axum::http::Method::GET || method == axum::http::Method::HEAD;
    if read && is_poll_prefix(path) {
        return RateLimitClass::Poll;
    }
    if !read && PREVIEW_PATHS.contains(&path) {
        return RateLimitClass::Preview;
    }
    if !read && is_sketch_drag(path) {
        return RateLimitClass::Drag;
    }
    if !read && is_ambient_write(path) {
        return RateLimitClass::Ambient;
    }
    RateLimitClass::Mutation
}

/// Rate limiting middleware. Enforces a separate
/// [`RateLimitClass`] budget per identity via
/// `AuthManager::check_rate_limit_budget`, keyed as `"{client_id}|{class
/// label}"` — see [`RateLimitClass`] for the nine classes, their
/// budgets, and the resulting worst-case total per identity.
///
/// Shares [`AuthLayerState`] with [`auth_middleware`] so the layer knows
/// the process's resolved [`AuthPosture`] as well as its `AuthManager`.
/// The posture is load-bearing here:
///
/// * [`AuthPosture::Required`] (default) — the limit is per authenticated
///   identity (the `AuthInfo.user_id` the front door validated), falling
///   back to the peer IP (`x-forwarded-for`) for the auth-exempt public
///   surface. This is the real, enforced limit and MUST stay on.
///
/// * [`AuthPosture::InsecureDevBypass`] (`ROSHERA_DEV_INSECURE=1`) — the
///   limiter is bypassed. Under this posture authentication is fully
///   disabled and every credential-free request collapses to the single
///   permissive sentinel identity (`dev_auth_info`, `user_id =
///   "dev-insecure"`). A per-client limit keyed on that one sentinel
///   degenerates to a *single shared bucket for the entire process*:
///   meaningless (it cannot distinguish clients) and actively harmful —
///   a local frontend viewport that polls the backend continuously alone
///   would exhaust its budget and drive the whole API to 429 with no
///   recovery. Bypassing it here is consistent with the dev-insecure
///   posture already disabling the auth gates this layer sits beside; the
///   posture is loud (warn-on-every-boot in [`AuthPosture::from_env`])
///   and local-only, so no additional warning is emitted here.
pub async fn rate_limit_middleware(
    State(layer): State<AuthLayerState>,
    request: Request,
    next: Next,
) -> Result<Response, AuthError> {
    // Dev-insecure posture: auth is disabled and every request is the
    // same sentinel, so the per-client limit is one shared bucket. Skip
    // it (see the doc comment). The strict posture below is unaffected.
    if layer.posture == AuthPosture::InsecureDevBypass {
        return Ok(next.run(request).await);
    }

    // Get client identifier (user ID or IP)
    let client_id = if let Some(auth_info) = request.extensions().get::<AuthInfo>() {
        auth_info.user_id.clone()
    } else {
        // Use IP address for unauthenticated requests
        request
            .headers()
            .get("x-forwarded-for")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("unknown")
            .to_string()
    };

    let class = classify_request(&request);
    let (label, max_requests, window_secs) = class.budget();
    let bucket_key = format!("{client_id}|{label}");

    // Check rate limit against this class's own bucket.
    match layer.auth_manager.check_rate_limit_budget(
        &bucket_key,
        max_requests,
        chrono::Duration::seconds(window_secs),
    ) {
        Ok(_) => Ok(next.run(request).await),
        Err(_) => Err(AuthError {
            error: "Rate limit exceeded".to_string(),
            code: "RATE_LIMIT_EXCEEDED".to_string(),
            status: 429,
        }),
    }
}

/// Extract auth info from request
pub fn get_auth_info(request: &Request) -> Option<&AuthInfo> {
    request.extensions().get::<AuthInfo>()
}

/// Implement FromRequestParts for AuthInfo to allow it as a handler parameter.
///
/// The global `auth_middleware` is the canonical injector: under
/// `AuthPosture::Required` it has already validated a credential and
/// inserted the `AuthInfo`; under `AuthPosture::InsecureDevBypass` it
/// inserted the permissive dev identity. This extractor therefore reads
/// the extension the middleware placed. If the extension is absent — a
/// handler reached without passing the front door — it fails closed with
/// 401 rather than fabricating an identity, so a routing mistake cannot
/// silently grant access.
impl<S> axum::extract::FromRequestParts<S> for AuthInfo
where
    S: Send + Sync,
{
    type Rejection = AuthError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        if let Some(info) = parts.extensions.get::<AuthInfo>().cloned() {
            return Ok(info);
        }
        Err(AuthError {
            error: "Authentication required".to_string(),
            code: "AUTH_REQUIRED".to_string(),
            status: 401,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_auth_middleware() {
        // Test implementation
    }

    /// THE discriminating regression test for `validate_api_key`'s
    /// decode alphabet. Every writer in this codebase mints/persists
    /// permission strings in PascalCase (`get_user_permission_strings`,
    /// `provision_api_key_handler`, the goose ACP agent-key mint in
    /// `goose_acp.rs`, the SQL round-trip in `session-manager`'s
    /// `database.rs`), but this function's decoder used to match a
    /// snake_case alphabet ("create_geometry", …) that no writer ever
    /// produced — so `filter_map` fell through to `None` on every
    /// string and any API-key-authenticated request carried an EMPTY
    /// permission set no matter what it was provisioned with. This
    /// mints a key exactly the way production does and decodes it
    /// exactly the way `auth_middleware` does on every request.
    #[tokio::test]
    async fn api_key_permissions_survive_the_mint_and_validate_round_trip() {
        let auth_manager = AuthManager::new(
            session_manager::AuthConfig::default(),
            "test-secret-not-a-real-jwt-key",
        )
        .expect("AuthManager::new with a default config and no DB must succeed");

        let granted = vec![
            Permission::ViewGeometry,
            Permission::CreateGeometry,
            Permission::ModifyGeometry,
            Permission::ExportGeometry,
            Permission::AddComments,
            Permission::UndoRedo,
        ];
        let (raw_key, _minted) = auth_manager
            .provision_api_key(
                "round-trip-user",
                "test-key",
                granted.iter().map(|p| p.as_str().to_string()).collect(),
                Some(1),
                PrincipalKind::Agent {
                    model: "test:model".to_string(),
                },
            )
            .await
            .expect("provisioning must succeed");

        let (decoded, key_identity) = validate_api_key(&auth_manager, &raw_key)
            .await
            .expect("a freshly minted, unexpired key must validate");
        assert!(
            !key_identity.0.is_empty(),
            "the verified key's id must ride along for downstream attribution"
        );

        let decoded_set: std::collections::HashSet<Permission> =
            decoded.permissions.into_iter().collect();
        let expected_set: std::collections::HashSet<Permission> = granted.into_iter().collect();
        assert_eq!(
            decoded_set, expected_set,
            "every permission minted onto an API key must decode back out \
             through validate_api_key unchanged — a decoder using a \
             different string alphabet than every writer silently empties \
             the permission set, which is exactly the live defect this \
             guards against"
        );
    }

    /// A valid key that has used up its per-key budget is RATE LIMITED,
    /// not invalid: 429 with its own code and the time to wait. It used to
    /// answer 401 "Invalid API key", and the MCP's hint for a 401 told the
    /// agent to replace its key and reconnect -- so a NIST benchmark build
    /// (12-04) stopped dead mid-part on a key that was fine.
    #[tokio::test]
    async fn a_key_over_its_budget_is_rate_limited_not_invalid() {
        let auth_manager = AuthManager::new(
            session_manager::AuthConfig::default(),
            "test-secret-not-a-real-jwt-key",
        )
        .expect("AuthManager::new with a default config and no DB must succeed");
        let (raw_key, minted) = auth_manager
            .provision_api_key(
                "budget-user",
                "budget-key",
                vec![Permission::ViewGeometry.as_str().to_string()],
                Some(1),
                PrincipalKind::Agent {
                    model: "test:model".to_string(),
                },
            )
            .await
            .expect("provisioning must succeed");
        let budget = minted
            .rate_limit
            .as_ref()
            .map(|rl| rl.requests)
            .expect("a minted key carries its per-key budget");

        for _ in 0..budget {
            validate_api_key(&auth_manager, &raw_key)
                .await
                .expect("every request within the budget validates");
        }
        let over = validate_api_key(&auth_manager, &raw_key)
            .await
            .err()
            .expect("the request past the budget is refused");
        assert_eq!(
            over.status, 429,
            "a spent budget is 429, not 401: {}",
            over.error
        );
        assert_eq!(over.code, "API_KEY_RATE_LIMITED");
        assert!(
            over.error.contains("retry in"),
            "the refusal says when to retry: {}",
            over.error
        );

        let bogus = validate_api_key(&auth_manager, "not-a-key-anyone-minted")
            .await
            .err()
            .expect("an unknown key is refused");
        assert_eq!(bogus.status, 401, "an unknown key is still 401");
        assert_eq!(bogus.code, "API_KEY_INVALID");
    }

    /// Permission matrix for `enforce_permission`.
    ///
    /// Since the soft/strict env toggle was removed (authentication is
    /// enforced by default; the only bypass is the whole-process
    /// `AuthPosture::InsecureDevBypass`, which injects a full-permission
    /// identity upstream), `enforce_permission` is an unconditional
    /// scope test. No env mutation, so this is fully deterministic.
    #[test]
    fn enforce_permission_is_an_unconditional_scope_check() {
        let granted = AuthInfo {
            user_id: "alice".into(),
            session_id: None,
            permissions: vec![Permission::ModifyGeometry],
            roles: vec![],
            is_api_key: false,
            principal: PrincipalKind::Human,
            rejected_credential: None,
        };
        let anon = AuthInfo {
            user_id: "anonymous".into(),
            session_id: None,
            permissions: vec![],
            roles: vec![],
            is_api_key: false,
            principal: PrincipalKind::Human,
            rejected_credential: None,
        };

        // Holding the required scope permits.
        assert!(
            enforce_permission(&granted, Permission::ModifyGeometry, "modify_geometry").is_ok()
        );

        // An empty permission list is always rejected — there is no
        // longer a mode in which a scopeless identity passes.
        assert!(
            enforce_permission(&anon, Permission::ModifyGeometry, "modify_geometry").is_err(),
            "an identity holding no permissions must never be admitted to a mutation"
        );

        // Holding one scope does not grant another.
        assert!(
            enforce_permission(&granted, Permission::DeleteGeometry, "delete_geometry").is_err(),
            "holding ModifyGeometry must not grant DeleteGeometry"
        );
    }

    /// The posture default is secure, and the insecure opt-out is
    /// explicit, single-valued, and decoupled from `ROSHERA_DEV_BRIDGE`.
    #[test]
    fn auth_posture_defaults_secure_and_opt_out_is_explicit() {
        // Empty environment → Required.
        assert_eq!(
            AuthPosture::from_env_with(|_| None),
            AuthPosture::Required,
            "a server with no ROSHERA_* variables must enforce authentication"
        );

        // The opt-out fires only on its own variable, set truthy.
        for value in ["1", "true", "TRUE"] {
            assert_eq!(
                AuthPosture::from_env_with(
                    |k| (k == "ROSHERA_DEV_INSECURE").then(|| value.to_string())
                ),
                AuthPosture::InsecureDevBypass,
                "ROSHERA_DEV_INSECURE={value} must select the dev bypass"
            );
        }

        // A merely-present or falsey value is not an opt-out.
        for value in ["0", "false", "", "yes", "no"] {
            assert_eq!(
                AuthPosture::from_env_with(
                    |k| (k == "ROSHERA_DEV_INSECURE").then(|| value.to_string())
                ),
                AuthPosture::Required,
                "ROSHERA_DEV_INSECURE={value:?} must NOT disable authentication"
            );
        }

        // ROSHERA_DEV_BRIDGE mounts a debug viewport; it must not move
        // the auth posture. Overloading it with a bypass is how a bypass
        // ships by accident.
        assert_eq!(
            AuthPosture::from_env_with(|k| (k == "ROSHERA_DEV_BRIDGE").then(|| "1".to_string())),
            AuthPosture::Required,
            "ROSHERA_DEV_BRIDGE must not disable authentication"
        );
    }

    /// The dev bypass's credential is a person's: with no `X-Roshera-Agent`
    /// header the drawing policy reads the caller as a PERSON (the dev
    /// convenience, kept), with one as an agent -- and the boot warning says
    /// so, in words naming the header and the person. Mutation: drop the
    /// policy sentence from INSECURE_DEV_WARNING -> RED.
    #[test]
    fn the_dev_bypass_makes_a_headerless_caller_a_person_and_the_warning_says_so() {
        let dev = dev_auth_info();
        let none = axum::http::HeaderMap::new();
        let person = crate::policy::Principal::of_request(Some(&dev), &none);
        assert_eq!(person.kind, crate::policy::PrincipalType::Human);
        let mut tagged = axum::http::HeaderMap::new();
        tagged.insert("x-roshera-agent", "Claude".parse().expect("header"));
        let agent = crate::policy::Principal::of_request(Some(&dev), &tagged);
        assert_eq!(agent.kind, crate::policy::PrincipalType::Agent);
        for words in [
            "ROSHERA_DEV_INSECURE",
            "X-Roshera-Agent",
            "PERSON",
            "approve",
            "pilot",
            "valid credential",
            "NOT signed in",
            "X-Roshera-Dev-Insecure",
        ] {
            assert!(
                INSECURE_DEV_WARNING.contains(words),
                "the boot warning names '{words}': {INSECURE_DEV_WARNING}"
            );
        }
    }

    // =================================================================
    // TASK #11 — EvalHarness rate-limit exemption (nightly `roshera-eval`
    // sweep). See `RateLimitClass::EvalHarness`, `is_eval_identity`, and
    // `classify_request_with_allowlist` for the production code these
    // tests pin.
    // =================================================================

    /// `ROSHERA_EVAL_IDENTITIES` parses a comma-separated allowlist of
    /// `AuthInfo.user_id` values (mirrors `AuthPosture::from_env_with`'s
    /// env-getter-seam pattern), dropping empty entries from stray or
    /// trailing commas/whitespace, and is empty when unset.
    #[test]
    fn eval_identities_parses_comma_separated_user_ids() {
        assert_eq!(
            eval_identities_from_env_with(|k| (k == "ROSHERA_EVAL_IDENTITIES")
                .then(|| " user_varun-eval , user_ci-nightly ,,".to_string())),
            vec!["user_varun-eval".to_string(), "user_ci-nightly".to_string()],
            "entries are trimmed and empty entries from stray commas are dropped"
        );
        assert!(
            eval_identities_from_env_with(|_| None).is_empty(),
            "an unset ROSHERA_EVAL_IDENTITIES must yield an empty allowlist, not panic or default-allow"
        );
    }

    /// `is_eval_identity` is an exact-match membership test — no
    /// prefix/substring matching that could let
    /// `user_varun-eval-imposter` ride on `user_varun-eval`'s entry, and
    /// an empty allowlist (the out-of-the-box default) admits nobody.
    #[test]
    fn is_eval_identity_is_exact_match_membership() {
        let allowlist = vec!["user_varun-eval".to_string()];
        assert!(is_eval_identity("user_varun-eval", &allowlist));
        assert!(
            !is_eval_identity("user_varun-eval-imposter", &allowlist),
            "membership must be exact, not a prefix match"
        );
        assert!(!is_eval_identity("user_ordinary", &allowlist));
        assert!(
            !is_eval_identity("user_varun-eval", &[]),
            "an empty (unconfigured) allowlist must exempt nobody"
        );
    }

    /// Builds a request the way `auth_middleware` would have left it by
    /// the time `rate_limit_middleware`/`classify_request` runs: headers
    /// as sent by the client, plus (when `auth` is `Some`) the `AuthInfo`
    /// extension the global auth layer already validated and inserted.
    fn mk_request(
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        auth: Option<AuthInfo>,
    ) -> Request {
        let mut builder = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let mut req = builder
            .body(axum::body::Body::empty())
            .expect("request must build");
        if let Some(info) = auth {
            req.extensions_mut().insert(info);
        }
        req
    }

    fn eval_auth(user_id: &str) -> AuthInfo {
        AuthInfo {
            user_id: user_id.to_string(),
            session_id: None,
            permissions: vec![
                Permission::CreateGeometry,
                Permission::ModifyGeometry,
                Permission::ViewGeometry,
            ],
            roles: vec![],
            is_api_key: false,
            principal: PrincipalKind::Human,
            rejected_credential: None,
        }
    }

    /// THE ordering-regression test. `roshera-eval`'s client
    /// (`lib/client.mjs`) sends `X-Roshera-Agent` on every request — the
    /// same header the production MCP server sends. If the `EvalHarness`
    /// check ran AFTER the `X-Roshera-Agent` check in
    /// `classify_request_with_allowlist`, an allowlisted eval identity's
    /// traffic would silently classify as `Agent` (240 req/min) instead
    /// of `EvalHarness` (6000 req/min) — the exemption would be dead
    /// code for the exact traffic it exists to serve. This is the
    /// scenario the task's rate-exemption requirement is FOR.
    #[test]
    fn eval_identity_with_agent_header_classifies_as_eval_harness_not_agent() {
        let allowlist = vec!["user_varun-eval".to_string()];
        let req = mk_request(
            "GET",
            "/api/agent/parts",
            &[("x-roshera-agent", "AgentEvalAlpha")],
            Some(eval_auth("user_varun-eval")),
        );
        assert_eq!(
            classify_request_with_allowlist(&req, &allowlist),
            RateLimitClass::EvalHarness,
            "an allowlisted eval identity's agent-tagged traffic must land in EvalHarness, not Agent"
        );
    }

    /// A non-allowlisted identity sending the same agent-tagged traffic
    /// is unaffected — still `Agent`, exactly as before this exemption
    /// existed. Guards against a broken `is_eval_identity` that admits
    /// everyone.
    #[test]
    fn non_allowlisted_identity_with_agent_header_still_classifies_as_agent() {
        let allowlist = vec!["user_varun-eval".to_string()];
        let req = mk_request(
            "GET",
            "/api/agent/parts",
            &[("x-roshera-agent", "AgentEvalAlpha")],
            Some(eval_auth("user_ordinary")),
        );
        assert_eq!(
            classify_request_with_allowlist(&req, &allowlist),
            RateLimitClass::Agent,
        );
    }

    /// THE header-spoofing-regression test. `rate_limit_middleware`'s own
    /// `client_id` falls back to the client-supplied `X-Forwarded-For`
    /// header for unauthenticated requests. `is_eval_identity` and the
    /// classifier calling it must NEVER read that (or any other
    /// client-supplied) header — only the `AuthInfo` extension
    /// `auth_middleware` already cryptographically validated — or any
    /// caller with no credential at all could mint the eval budget for
    /// free by sending `X-Forwarded-For: <allowlisted-id>`. This is
    /// exactly the pattern the task requires refusing.
    #[test]
    fn unauthenticated_request_with_spoofed_forwarded_for_is_not_eval_harness() {
        let allowlist = vec!["user_varun-eval".to_string()];
        let req = mk_request(
            "POST",
            "/api/geometry",
            &[("x-forwarded-for", "user_varun-eval")],
            None, // no validated AuthInfo -- the unauthenticated case
        );
        assert_eq!(
            classify_request_with_allowlist(&req, &allowlist),
            RateLimitClass::Mutation,
            "a client-supplied X-Forwarded-For matching the allowlist must NOT grant the eval budget"
        );
    }

    /// The app's read-only polls must not drain the Mutation budget. With
    /// the blackboard, timeline history/checkpoints, branches, durability,
    /// documents and sketches classed as mutations, one idle tab spent ~60 of
    /// the 100/min mutation budget on GETs; two tabs exhausted it, and the
    /// user's real actions (create / open a document) came back 429. Writes on
    /// the same paths stay Mutation.
    #[test]
    fn the_apps_read_only_polls_are_poll_class_and_writes_stay_mutation() {
        let polls = [
            "/api/blackboard",
            "/api/timeline/history/00000000-0000-0000-0000-000000000000",
            "/api/timeline/checkpoints",
            "/api/branches",
            "/api/durability/status",
            "/api/documents",
            "/api/document/units",
            "/api/sketch",
            // The sketch workbench reads its sketch after every change.
            "/api/csketch/00000000-0000-0000-0000-000000000000",
            "/api/csketch/00000000-0000-0000-0000-000000000000/dof",
            "/api/csketch/00000000-0000-0000-0000-000000000000/constraints",
        ];
        for path in polls {
            let req = mk_request("GET", path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Poll,
                "GET {path} is a read-only poll"
            );
        }
        for (method, path) in [
            ("POST", "/api/documents"),
            ("POST", "/api/timeline/mould"),
            ("POST", "/api/branches"),
            ("POST", "/api/approvals"),
            (
                "POST",
                "/api/approvals/requests/00000000-0000-0000-0000-000000000000/decision",
            ),
        ] {
            let req = mk_request(method, path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Mutation,
                "{method} {path} changes state and stays Mutation"
            );
        }
        // The approval requests are polled too (2026-12-12).
        let req = mk_request("GET", "/api/approvals/requests", &[], None);
        assert_eq!(
            classify_request_with_allowlist(&req, &[]),
            RateLimitClass::Poll
        );
    }

    /// What a tab writes in the background on the person's behalf -- the
    /// notebook's sync and pointer sharing -- has its own bucket, so it can
    /// never starve the person's edits (2026-12-12: a notebook resync of 341
    /// writes did). An agent's writes to the same paths stay `Agent`, and a
    /// path that merely starts with the same letters is not taken for it.
    #[test]
    fn side_effect_free_previews_are_preview_class() {
        // A tool previews as the value is typed or dragged (debounced, a few
        // a second). Counted as mutations they drained the 100/min budget
        // the real edits need; they change nothing, so they get their own.
        for path in [
            "/api/geometry/preview",
            "/api/geometry/face/extrude/preview",
            "/api/section/preview",
            "/api/sketch/regions/preview",
        ] {
            let req = mk_request("POST", path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Preview,
                "POST {path} is a preview"
            );
        }
        // The commits stay mutations, and a look-alike path is not a preview.
        for path in [
            "/api/geometry/fillet",
            "/api/geometry/face/extrude",
            "/api/geometry/previews",
        ] {
            let req = mk_request("POST", path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Mutation,
                "POST {path} is not a preview"
            );
        }
        // An agent's preview is the agent's.
        let agent = mk_request(
            "POST",
            "/api/geometry/preview",
            &[("x-roshera-agent", "mcp")],
            None,
        );
        assert_eq!(
            classify_request_with_allowlist(&agent, &[]),
            RateLimitClass::Agent
        );
    }

    /// A live sketch drag sends a frame every 40 ms while the button is
    /// down (the app's `DRAG_FRAME_MS`): 1500 a minute. As `Mutation`
    /// (100/min) a few seconds of dragging spent the whole edit budget and
    /// every edit after it came back 429. Only the drag route of a sketch
    /// is taken for one; its neighbours stay edits.
    #[test]
    fn a_sketch_drag_has_its_own_budget() {
        let id = "7d0c3f0e-8a7b-4c1e-9a43-2f5e9b1c6d10";
        let req = mk_request("POST", &format!("/api/csketch/{id}/drag"), &[], None);
        assert_eq!(
            classify_request_with_allowlist(&req, &[]),
            RateLimitClass::Drag
        );
        let (_, per_window, window_s) = RateLimitClass::Drag.budget();
        assert!(
            per_window * 60 / window_s as usize >= 1500,
            "a drag of 25 frames a second fits its budget"
        );
        for path in [
            format!("/api/csketch/{id}/solve"),
            format!("/api/csketch/{id}/drag/again"),
            format!("/api/csketch/not-a-sketch/drag"),
            "/api/csketch/drag".to_string(),
            format!("/api/sketch/{id}/drag"),
        ] {
            let req = mk_request("POST", &path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Mutation,
                "POST {path} is not a sketch drag"
            );
        }
        // An agent's drag is the agent's.
        let agent = mk_request(
            "POST",
            &format!("/api/csketch/{id}/drag"),
            &[("x-roshera-agent", "mcp")],
            None,
        );
        assert_eq!(
            classify_request_with_allowlist(&agent, &[]),
            RateLimitClass::Agent
        );
    }

    #[test]
    fn background_writes_are_ambient_class() {
        for (method, path) in [
            ("POST", "/api/blackboard/entries"),
            ("PATCH", "/api/blackboard/entries/bb-1"),
            ("DELETE", "/api/blackboard/entries/bb-1"),
            ("POST", "/api/blackboard/clear"),
            ("DELETE", "/api/blackboard"),
            ("POST", "/api/agent/user-context"),
        ] {
            let req = mk_request(method, path, &[], None);
            assert_eq!(
                classify_request_with_allowlist(&req, &[]),
                RateLimitClass::Ambient,
                "{method} {path} is a background write"
            );
        }
        let agent = mk_request(
            "POST",
            "/api/blackboard/entries",
            &[("x-roshera-agent", "mcp")],
            None,
        );
        assert_eq!(
            classify_request_with_allowlist(&agent, &[]),
            RateLimitClass::Agent
        );
        let lookalike = mk_request("POST", "/api/blackboards", &[], None);
        assert_eq!(
            classify_request_with_allowlist(&lookalike, &[]),
            RateLimitClass::Mutation
        );
    }

    /// Pins the literal task requirement end-to-end through the real
    /// `AuthManager` rate limiter and the real `RateLimitClass::budget()`
    /// table: an eval-allowlisted identity sustains far more than 100
    /// mutations inside the 1-minute window, while an ordinary identity
    /// on the exact same `Mutation` bucket is still capped at exactly
    /// 100 — unchanged from before this exemption existed.
    ///
    /// This drives `AuthManager::check_rate_limit_budget` directly with
    /// each class's own `(label, max, window)` rather than routing
    /// through `classify_request`'s cached `eval_identities_from_env()`:
    /// that reader is a process-global `OnceLock` (see its doc) and
    /// setting `ROSHERA_EVAL_IDENTITIES` here would leak into every other
    /// test in this binary depending on execution order. The
    /// classification tests above already cover "which class an
    /// identity's request maps to"; this one covers "does that class's
    /// budget actually hold up under load." 150 sequential in-process
    /// calls complete in milliseconds, well inside the 60s window, so
    /// this is a budget-capacity assertion, not a timing-flaky one.
    #[test]
    fn eval_harness_budget_sustains_far_more_than_ordinary_mutation_cap() {
        let auth_manager = AuthManager::new(
            session_manager::AuthConfig::default(),
            "test-secret-not-a-real-jwt-key",
        )
        .expect("AuthManager::new with a default config and no DB must succeed");

        let (eval_label, eval_max, eval_window) = RateLimitClass::EvalHarness.budget();
        let (mut_label, mut_max, mut_window) = RateLimitClass::Mutation.budget();
        assert!(
            eval_max > 100,
            "EvalHarness's budget must exceed the 100/min the task requires sustaining"
        );
        assert_eq!(
            mut_max, 100,
            "Mutation's budget must stay exactly what every non-exempt caller already gets"
        );

        let eval_key = format!("user_varun-eval|{eval_label}");
        let ordinary_key = format!("user_ordinary|{mut_label}");

        for i in 0..150 {
            assert!(
                auth_manager
                    .check_rate_limit_budget(&eval_key, eval_max, chrono::Duration::seconds(eval_window))
                    .is_ok(),
                "eval-allowlisted identity request {i} (> 100/min) must succeed under the EvalHarness budget"
            );
        }

        for i in 0..100 {
            assert!(
                auth_manager
                    .check_rate_limit_budget(
                        &ordinary_key,
                        mut_max,
                        chrono::Duration::seconds(mut_window)
                    )
                    .is_ok(),
                "ordinary identity request {i}, within the 100/min cap, must succeed"
            );
        }
        assert!(
            auth_manager
                .check_rate_limit_budget(&ordinary_key, mut_max, chrono::Duration::seconds(mut_window))
                .is_err(),
            "ordinary identity's 101st request in the same window must be rejected -- Mutation's cap is unchanged"
        );
    }
}
