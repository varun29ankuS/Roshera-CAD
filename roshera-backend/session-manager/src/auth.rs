//! Authentication and security features for session management
//!
//! This module provides JWT-based authentication, API key management,
//! and security features for the CAD system.

use crate::database::{DatabasePersistence, RevokedTokenRecord};
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use chrono::{DateTime, Duration, Utc};
use dashmap::{mapref::entry::Entry, DashMap};
use hmac::{Hmac, Mac};
use jwt::{SignWithKey, VerifyWithKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shared_types::SessionError;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

/// The reserved `aud` value that marks a credential as a refresh token.
///
/// Access tokens and refresh tokens are signed with the same HMAC key and
/// share a claim shape; the audience is the ONLY thing that distinguishes
/// them on the wire. That makes this literal load-bearing, so it is named
/// once and referenced from all three sites that depend on it: minting
/// ([`AuthManager::create_token`]), the access gate
/// ([`AuthManager::verify_token`]), and the refresh gate
/// (`AuthManager::decode_refresh_token`, used by
/// [`AuthManager::rotate_refresh_token`]).
const REFRESH_AUDIENCE: &str = "refresh";

/// The kind of principal a credential was minted for.
///
/// This is the claim `author_from_auth_info`
/// (`api-server/src/handlers/timeline.rs`) needed and did not have: a
/// human/agent distinction that is minted once, at credential-issue
/// time, by whoever authorizes the credential — never inferred later
/// from transport shape (`is_api_key`, bearer vs. header, …), which
/// tells you nothing about who is holding the credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrincipalKind {
    /// No principal-kind claim was present on the credential.
    /// Credentials minted before this claim existed deserialize here.
    /// Callers MUST treat this as "unknown", never as "human".
    #[default]
    Unspecified,
    /// A human operator.
    Human,
    /// An autonomous agent. `model` is REQUIRED because
    /// `Author::AIAgent` carries a model and inventing one would be
    /// exactly the fabrication this type exists to prevent.
    Agent { model: String },
}

/// Authentication token claims
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenClaims {
    /// User ID
    pub sub: String,
    /// Token ID
    pub jti: String,
    /// Issued at
    pub iat: i64,
    /// Expiration
    pub exp: i64,
    /// Not before
    pub nbf: i64,
    /// Issuer
    pub iss: String,
    /// Audience
    pub aud: Vec<String>,
    /// User email
    pub email: Option<String>,
    /// User roles
    pub roles: Vec<String>,
    /// Custom claims
    pub custom: serde_json::Value,
    /// The principal-kind claim (see [`PrincipalKind`]). `serde(default)`
    /// is load-bearing: a JWT signed before this claim existed must
    /// still verify — it lands on `PrincipalKind::Unspecified` rather
    /// than failing deserialization, which would silently invalidate
    /// every live token the moment this field shipped.
    #[serde(default)]
    pub principal: PrincipalKind,
}

/// API key information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKey {
    /// Key ID
    pub id: String,
    /// Key name
    pub name: String,
    /// Hashed key value
    pub key_hash: String,
    /// Key prefix (for display)
    pub prefix: String,
    /// Owner user ID
    pub user_id: String,
    /// Permissions
    pub permissions: Vec<String>,
    /// Rate limit
    pub rate_limit: Option<RateLimit>,
    /// Created at
    pub created_at: DateTime<Utc>,
    /// Last used
    pub last_used: Option<DateTime<Utc>>,
    /// Expires at
    pub expires_at: Option<DateTime<Utc>>,
    /// Is active
    pub active: bool,
    /// The principal-kind claim (see [`PrincipalKind`]), minted once at
    /// provisioning time. `serde(default)` matters for the same reason
    /// it matters on [`TokenClaims`]: a row persisted before this field
    /// existed must still deserialize, landing on
    /// `PrincipalKind::Unspecified` rather than failing to load.
    #[serde(default)]
    pub principal: PrincipalKind,
}

/// Rate limiting configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimit {
    /// Requests per window
    pub requests: u32,
    /// Window duration in seconds
    pub window_seconds: u64,
}

/// Session token
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionToken {
    /// Token ID
    pub id: String,
    /// User ID
    pub user_id: String,
    /// Token value
    pub token: String,
    /// Refresh token
    pub refresh_token: Option<String>,
    /// Created at
    pub created_at: DateTime<Utc>,
    /// Expires at
    pub expires_at: DateTime<Utc>,
    /// Last activity
    pub last_activity: DateTime<Utc>,
    /// IP address
    pub ip_address: Option<String>,
    /// User agent
    pub user_agent: Option<String>,
}

/// Two-factor authentication info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoFactorAuth {
    /// User ID
    pub user_id: String,
    /// Secret key (encrypted)
    pub secret: String,
    /// Backup codes (hashed)
    pub backup_codes: Vec<String>,
    /// Is enabled
    pub enabled: bool,
    /// Last used
    pub last_used: Option<DateTime<Utc>>,
}

/// Security event types
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SecurityEvent {
    /// Login attempt
    LoginAttempt {
        user_id: String,
        success: bool,
        ip: Option<String>,
        user_agent: Option<String>,
    },
    /// Token created
    TokenCreated {
        user_id: String,
        token_id: String,
        token_type: String,
    },
    /// Token revoked
    TokenRevoked {
        user_id: String,
        token_id: String,
        reason: String,
    },
    /// Permission changed
    PermissionChanged {
        user_id: String,
        changed_by: String,
        changes: serde_json::Value,
    },
    /// Suspicious activity
    SuspiciousActivity {
        user_id: Option<String>,
        activity_type: String,
        details: String,
    },
    /// API key created
    ApiKeyCreated { user_id: String, key_id: String },
    /// API key revoked
    ApiKeyRevoked {
        user_id: String,
        key_id: String,
        reason: String,
    },
}

/// Domain separator for [`refresh_jti_for`], so the derived id can never
/// coincide with a hash of the same bytes taken for any other purpose.
const REFRESH_JTI_DOMAIN: &[u8] = b"roshera/refresh-jti/v1\0";

/// The `jti` of the refresh token minted alongside the access token whose
/// `jti` is `access_jti`.
///
/// Logout holds only the ACCESS token, yet must revoke the refresh token
/// minted with it, or "log out" ends one hour of access and leaves seven
/// days of renewal rights. That access → refresh edge used to be an
/// in-memory map, and a map dies with the process: after a restart, logging
/// out with a still-valid access token left its refresh token alive (Task
/// 72). Persisting the map would put a database write on every login, and
/// would still miss tokens another instance minted. Deriving the edge
/// needs neither — every instance, before and after any restart, computes
/// the same refresh `jti` from the access `jti` it is handed.
///
/// A `jti` is an identifier, not a secret: knowing one grants nothing,
/// because every token is still checked against the signing key.
fn refresh_jti_for(access_jti: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(REFRESH_JTI_DOMAIN);
    hasher.update(access_jti.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Authentication manager
pub struct AuthManager {
    /// JWT signing key
    jwt_secret: Arc<HmacSha256>,
    /// Active tokens
    tokens: Arc<DashMap<String, SessionToken>>,
    /// API keys
    api_keys: Arc<DashMap<String, ApiKey>>,
    /// Two-factor auth data
    two_factor: Arc<DashMap<String, TwoFactorAuth>>,
    /// Security events
    security_events: Arc<DashMap<String, Vec<SecurityEvent>>>,
    /// Revoked token `jti` → when it was revoked.
    ///
    /// The in-process single point of truth for "is this token revoked?",
    /// and — through [`DashMap::entry`] — for "has this refresh token been
    /// spent?". When a durable store is attached every entry is written
    /// through to it first (see [`AuthManager::revoke_token`] and
    /// [`AuthManager::rotate_refresh_token`]) and the list is restored from
    /// it at boot ([`AuthManager::load_persisted_revocations`]), so a
    /// restart no longer empties it.
    ///
    /// The refresh token minted with an access token is reached through
    /// [`refresh_jti_for`], not through a stored link.
    revoked_tokens: Arc<DashMap<String, DateTime<Utc>>>,
    /// Failed login attempts
    failed_attempts: Arc<DashMap<String, Vec<DateTime<Utc>>>>,
    /// Rate limiting tracking
    rate_limits: Arc<DashMap<String, Vec<DateTime<Utc>>>>,
    /// Durable API-key store (auth Slice 3, task #42). Set exactly once at
    /// boot via [`AuthManager::attach_api_key_store`] before the server
    /// serves traffic. When present, [`AuthManager::provision_api_key`]
    /// write-throughs every minted key and [`AuthManager::load_persisted_api_keys`]
    /// rehydrates them on startup, so provisioned keys survive a restart
    /// instead of dying with the in-memory `api_keys` map. When absent
    /// (unit tests, no database, or `ROSHERA_DURABILITY=off`) the manager
    /// is purely in-memory, exactly as before this slice.
    ///
    /// Token revocations ride the same store (Task 72): with it attached,
    /// logout and refresh rotation record their revocations durably before
    /// reporting success, and [`AuthManager::load_persisted_revocations`]
    /// restores them at boot.
    durable_store: OnceLock<Arc<dyn DatabasePersistence>>,
    /// Configuration
    config: AuthConfig,
}

/// Authentication configuration
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// JWT issuer
    pub issuer: String,
    /// JWT audience
    pub audience: Vec<String>,
    /// Token expiration in seconds (absolute lifetime from issuance).
    pub token_expiry_seconds: i64,
    /// Refresh token expiration in seconds.
    pub refresh_expiry_seconds: i64,
    /// Idle timeout in seconds (AUDIT-H8). A token whose `last_activity`
    /// is older than this is rejected by `verify_token` even when the
    /// JWT `exp` claim has not yet elapsed, and the cached session-
    /// token entry is dropped so a subsequent activity probe cannot
    /// silently revive it. The default of 30 minutes mirrors the
    /// industry-standard idle-session policy for web sessions; tune
    /// via `ROSHERA_IDLE_TIMEOUT_SECONDS` at the api-server boundary
    /// when an operator needs a different policy. Set to `0` to
    /// disable idle enforcement entirely (the absolute JWT `exp`
    /// gate still applies).
    pub idle_timeout_seconds: i64,
    /// Maximum failed login attempts
    pub max_failed_attempts: u32,
    /// Lockout duration in seconds
    pub lockout_duration_seconds: i64,
    /// Require 2FA for sensitive operations
    pub require_2fa_for_sensitive: bool,
    /// API key prefix
    pub api_key_prefix: String,
    /// Password requirements
    pub password_requirements: PasswordRequirements,
    /// The per-API-key request budget per hour, overriding the budget
    /// each key was minted with (1000/h, AUDIT-H9). `None` keeps every
    /// key's own budget. An operator raises it where agents do long
    /// builds against a local server: one complex part takes several
    /// hundred tool calls, each one or more requests.
    pub api_key_requests_per_hour: Option<u32>,
}

/// Password requirements
#[derive(Debug, Clone)]
pub struct PasswordRequirements {
    /// Minimum length
    pub min_length: usize,
    /// Require uppercase
    pub require_uppercase: bool,
    /// Require lowercase
    pub require_lowercase: bool,
    /// Require numbers
    pub require_numbers: bool,
    /// Require special characters
    pub require_special: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            issuer: "roshera-cad".to_string(),
            audience: vec!["roshera-api".to_string()],
            token_expiry_seconds: 3600,     // 1 hour
            refresh_expiry_seconds: 604800, // 7 days
            idle_timeout_seconds: 1800,     // 30 minutes (AUDIT-H8)
            max_failed_attempts: 5,
            lockout_duration_seconds: 900, // 15 minutes
            require_2fa_for_sensitive: true,
            api_key_prefix: "rosh_".to_string(),
            password_requirements: PasswordRequirements {
                min_length: 8,
                require_uppercase: true,
                require_lowercase: true,
                require_numbers: true,
                require_special: true,
            },
            api_key_requests_per_hour: None,
        }
    }
}

impl AuthConfig {
    /// Build [`AuthConfig`] by reading the documented `ROSHERA_*`
    /// environment variables, falling back to [`AuthConfig::default`]
    /// for any unset or unparseable value (AUDIT-M5).
    ///
    /// # Environment variables
    ///
    /// | Variable                              | Field                                       | Default          |
    /// |---------------------------------------|---------------------------------------------|------------------|
    /// | `ROSHERA_AUTH_ISSUER`                 | `issuer`                                    | `"roshera-cad"`  |
    /// | `ROSHERA_AUTH_AUDIENCE` (comma-list)  | `audience`                                  | `["roshera-api"]`|
    /// | `ROSHERA_TOKEN_EXPIRY_SECONDS`        | `token_expiry_seconds`                      | `3600`           |
    /// | `ROSHERA_REFRESH_EXPIRY_SECONDS`      | `refresh_expiry_seconds`                    | `604800`         |
    /// | `ROSHERA_IDLE_TIMEOUT_SECONDS`        | `idle_timeout_seconds`                      | `1800`           |
    /// | `ROSHERA_MAX_FAILED_ATTEMPTS`         | `max_failed_attempts`                       | `5`              |
    /// | `ROSHERA_LOCKOUT_DURATION_SECONDS`    | `lockout_duration_seconds`                  | `900`            |
    /// | `ROSHERA_REQUIRE_2FA_SENSITIVE`       | `require_2fa_for_sensitive`                 | `true`           |
    /// | `ROSHERA_API_KEY_PREFIX`              | `api_key_prefix`                            | `"rosh_"`        |
    /// | `ROSHERA_PASSWORD_MIN_LENGTH`         | `password_requirements.min_length`          | `8`              |
    /// | `ROSHERA_PASSWORD_REQUIRE_UPPERCASE`  | `password_requirements.require_uppercase`   | `true`           |
    /// | `ROSHERA_PASSWORD_REQUIRE_LOWERCASE`  | `password_requirements.require_lowercase`   | `true`           |
    /// | `ROSHERA_PASSWORD_REQUIRE_NUMBERS`    | `password_requirements.require_numbers`     | `true`           |
    /// | `ROSHERA_PASSWORD_REQUIRE_SPECIAL`    | `password_requirements.require_special`     | `true`           |
    /// | `ROSHERA_API_KEY_REQUESTS_PER_HOUR`   | `api_key_requests_per_hour` (0 = unset)     | unset (per key)  |
    ///
    /// Booleans parse `"true"`/`"false"`/`"1"`/`"0"`/`"yes"`/`"no"`
    /// case-insensitively. Anything else falls back to the default.
    /// Integer fields fall back to the default on parse failure rather
    /// than panicking — startup must succeed even with a typoed env.
    pub fn from_env() -> Self {
        Self::from_env_with(|k| std::env::var(k).ok())
    }

    /// Testing seam for [`AuthConfig::from_env`]. Caller supplies the
    /// environment-getter closure so tests can drive deterministic
    /// values without racing on real-process env mutation.
    pub(crate) fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let default = Self::default();
        Self {
            issuer: env_string(&get, "ROSHERA_AUTH_ISSUER", default.issuer),
            audience: env_csv(&get, "ROSHERA_AUTH_AUDIENCE", default.audience),
            token_expiry_seconds: env_i64(
                &get,
                "ROSHERA_TOKEN_EXPIRY_SECONDS",
                default.token_expiry_seconds,
            ),
            refresh_expiry_seconds: env_i64(
                &get,
                "ROSHERA_REFRESH_EXPIRY_SECONDS",
                default.refresh_expiry_seconds,
            ),
            idle_timeout_seconds: env_i64(
                &get,
                "ROSHERA_IDLE_TIMEOUT_SECONDS",
                default.idle_timeout_seconds,
            ),
            max_failed_attempts: env_u32(
                &get,
                "ROSHERA_MAX_FAILED_ATTEMPTS",
                default.max_failed_attempts,
            ),
            lockout_duration_seconds: env_i64(
                &get,
                "ROSHERA_LOCKOUT_DURATION_SECONDS",
                default.lockout_duration_seconds,
            ),
            require_2fa_for_sensitive: env_bool(
                &get,
                "ROSHERA_REQUIRE_2FA_SENSITIVE",
                default.require_2fa_for_sensitive,
            ),
            api_key_prefix: env_string(&get, "ROSHERA_API_KEY_PREFIX", default.api_key_prefix),
            password_requirements: PasswordRequirements {
                min_length: env_usize(
                    &get,
                    "ROSHERA_PASSWORD_MIN_LENGTH",
                    default.password_requirements.min_length,
                ),
                require_uppercase: env_bool(
                    &get,
                    "ROSHERA_PASSWORD_REQUIRE_UPPERCASE",
                    default.password_requirements.require_uppercase,
                ),
                require_lowercase: env_bool(
                    &get,
                    "ROSHERA_PASSWORD_REQUIRE_LOWERCASE",
                    default.password_requirements.require_lowercase,
                ),
                require_numbers: env_bool(
                    &get,
                    "ROSHERA_PASSWORD_REQUIRE_NUMBERS",
                    default.password_requirements.require_numbers,
                ),
                require_special: env_bool(
                    &get,
                    "ROSHERA_PASSWORD_REQUIRE_SPECIAL",
                    default.password_requirements.require_special,
                ),
            },
            api_key_requests_per_hour: match env_u32(&get, "ROSHERA_API_KEY_REQUESTS_PER_HOUR", 0) {
                0 => default.api_key_requests_per_hour,
                n => Some(n),
            },
        }
    }
}

fn env_string<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: String) -> String {
    get(var).filter(|s| !s.is_empty()).unwrap_or(default)
}

fn env_csv<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: Vec<String>) -> Vec<String> {
    match get(var) {
        Some(raw) => {
            let parsed: Vec<String> = raw
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            if parsed.is_empty() {
                default
            } else {
                parsed
            }
        }
        None => default,
    }
}

fn env_i64<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: i64) -> i64 {
    get(var).and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn env_u32<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: u32) -> u32 {
    get(var).and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn env_usize<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: usize) -> usize {
    get(var).and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn env_bool<F: Fn(&str) -> Option<String>>(get: &F, var: &str, default: bool) -> bool {
    get(var)
        .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        })
        .unwrap_or(default)
}

impl AuthManager {
    /// Create new auth manager.
    ///
    /// Returns `SessionError::InvalidInput` if `jwt_secret` is empty
    /// or otherwise rejected by the HMAC-SHA256 key constructor. Up
    /// until now this case panicked at startup with `expect("Invalid
    /// JWT secret")`; making it a typed error lets the API server
    /// surface a configuration problem to the operator instead of
    /// crashing the process.
    pub fn new(config: AuthConfig, jwt_secret: &str) -> Result<Self, SessionError> {
        if jwt_secret.is_empty() {
            return Err(SessionError::InvalidInput {
                field: "jwt_secret must not be empty".to_string(),
            });
        }
        let jwt_secret = HmacSha256::new_from_slice(jwt_secret.as_bytes()).map_err(|e| {
            SessionError::InvalidInput {
                field: format!("jwt_secret rejected by HMAC-SHA256: {e}"),
            }
        })?;

        Ok(Self {
            jwt_secret: Arc::new(jwt_secret),
            tokens: Arc::new(DashMap::new()),
            api_keys: Arc::new(DashMap::new()),
            two_factor: Arc::new(DashMap::new()),
            security_events: Arc::new(DashMap::new()),
            revoked_tokens: Arc::new(DashMap::new()),
            failed_attempts: Arc::new(DashMap::new()),
            rate_limits: Arc::new(DashMap::new()),
            durable_store: OnceLock::new(),
            config,
        })
    }

    /// Hash password using Argon2
    pub fn hash_password(&self, password: &str) -> Result<String, SessionError> {
        // Validate password
        self.validate_password(password)?;

        let salt = SaltString::generate(&mut OsRng);
        let argon2 = Argon2::default();

        let password_hash = argon2
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to hash password: {}", e),
            })?
            .to_string();

        Ok(password_hash)
    }

    /// Verify password
    pub fn verify_password(&self, password: &str, hash: &str) -> Result<bool, SessionError> {
        let parsed_hash = PasswordHash::new(hash).map_err(|e| SessionError::PersistenceError {
            reason: format!("Invalid password hash: {}", e),
        })?;

        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed_hash)
            .is_ok())
    }

    /// Validate password against requirements
    fn validate_password(&self, password: &str) -> Result<(), SessionError> {
        let req = &self.config.password_requirements;

        if password.len() < req.min_length {
            return Err(SessionError::InvalidInput {
                field: format!("Password must be at least {} characters", req.min_length),
            });
        }

        if req.require_uppercase && !password.chars().any(|c| c.is_uppercase()) {
            return Err(SessionError::InvalidInput {
                field: "Password must contain uppercase letter".to_string(),
            });
        }

        if req.require_lowercase && !password.chars().any(|c| c.is_lowercase()) {
            return Err(SessionError::InvalidInput {
                field: "Password must contain lowercase letter".to_string(),
            });
        }

        if req.require_numbers && !password.chars().any(|c| c.is_numeric()) {
            return Err(SessionError::InvalidInput {
                field: "Password must contain number".to_string(),
            });
        }

        if req.require_special && !password.chars().any(|c| !c.is_alphanumeric()) {
            return Err(SessionError::InvalidInput {
                field: "Password must contain special character".to_string(),
            });
        }

        Ok(())
    }

    /// Create JWT token
    ///
    /// `principal` is minted once, here, by the caller that authorizes
    /// the credential (the login handler for a human, a future agent-
    /// provisioning path for an agent) — never inferred later from the
    /// token's shape. It is stamped on BOTH the access-token claims and
    /// the refresh-token claims: a refreshed credential that lost its
    /// principal would silently decay an agent's credential back to
    /// `Unspecified` on every renewal, which is the same fabrication-by-
    /// omission this type exists to prevent.
    pub fn create_token(
        &self,
        user_id: &str,
        email: Option<String>,
        roles: Vec<String>,
        principal: PrincipalKind,
    ) -> Result<SessionToken, SessionError> {
        let session_token = self.mint_token(user_id, email, roles, principal)?;
        self.record_issued(&session_token);
        Ok(session_token)
    }

    /// Sign a fresh access + refresh pair WITHOUT recording it anywhere.
    ///
    /// Split out of [`AuthManager::create_token`] for
    /// [`AuthManager::rotate_refresh_token`], which must mint the new pair
    /// before it spends the presented token (so a failed mint never costs
    /// the caller a working credential) yet must leave no trace of a pair it
    /// then declines to hand out because it lost the race to spend that
    /// token.
    fn mint_token(
        &self,
        user_id: &str,
        email: Option<String>,
        roles: Vec<String>,
        principal: PrincipalKind,
    ) -> Result<SessionToken, SessionError> {
        let now = Utc::now();
        let token_id = Uuid::new_v4().to_string();

        let claims = TokenClaims {
            sub: user_id.to_string(),
            jti: token_id.clone(),
            iat: now.timestamp(),
            exp: (now + Duration::seconds(self.config.token_expiry_seconds)).timestamp(),
            nbf: now.timestamp(),
            iss: self.config.issuer.clone(),
            aud: self.config.audience.clone(),
            email: email.clone(),
            roles: roles.clone(),
            custom: serde_json::Value::Object(serde_json::Map::new()),
            principal: principal.clone(),
        };

        let token = claims.sign_with_key(&*self.jwt_secret).map_err(|e| {
            SessionError::PersistenceError {
                reason: format!("Failed to create token: {}", e),
            }
        })?;

        // Create refresh token. Carries the SAME principal, email and
        // roles as the access token — `rotate_refresh_token` builds the
        // next access token out of these claims, so whatever is missing
        // here is missing from the credential after the first renewal.
        //
        // `email: None, roles: vec![]` is what it used to say, and the
        // consequence was silent: an operator holding
        // `["engineer", "reviewer"]` came back from their first renewal
        // authenticated but anonymous — the token still verified, it just
        // no longer said who it was or what it could do.
        //
        // This is also why the identity is carried in the token rather
        // than looked up at rotation time: the mint site is the one place
        // that has been TOLD the identity by whoever authorized the
        // credential. Re-deriving it later would be inventing it.
        //
        // No new exposure: a JWT payload is base64, not encrypted, but the
        // access token minted in the same breath already carries these
        // exact claims to the same holder.
        //
        // The refresh `jti` is DERIVED from the access `jti` (see
        // `refresh_jti_for`): that is the edge logout walks, and it has to
        // hold in every process that will ever see the access token.
        let refresh_claims = TokenClaims {
            sub: user_id.to_string(),
            jti: refresh_jti_for(&token_id),
            iat: now.timestamp(),
            exp: (now + Duration::seconds(self.config.refresh_expiry_seconds)).timestamp(),
            nbf: now.timestamp(),
            iss: self.config.issuer.clone(),
            aud: vec![REFRESH_AUDIENCE.to_string()],
            email,
            roles,
            custom: serde_json::json!({ "parent_jti": token_id }),
            principal,
        };

        let refresh_token = refresh_claims
            .sign_with_key(&*self.jwt_secret)
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create refresh token: {}", e),
            })?;

        Ok(SessionToken {
            id: token_id,
            user_id: user_id.to_string(),
            token,
            refresh_token: Some(refresh_token),
            created_at: now,
            expires_at: now + Duration::seconds(self.config.token_expiry_seconds),
            last_activity: now,
            ip_address: None,
            user_agent: None,
        })
    }

    /// Record a minted pair as issued: cache it for the idle-timeout clock
    /// and log its creation. The second half of
    /// [`AuthManager::create_token`].
    fn record_issued(&self, session_token: &SessionToken) {
        self.tokens
            .insert(session_token.id.clone(), session_token.clone());
        self.log_security_event(SecurityEvent::TokenCreated {
            user_id: session_token.user_id.clone(),
            token_id: session_token.id.clone(),
            token_type: "access".to_string(),
        });
    }

    /// When a revocation recorded at `revoked_at` may be forgotten.
    ///
    /// A revocation must outlive the credential it revokes, so the horizon
    /// is DERIVED from the lifetimes this manager actually mints — never a
    /// literal. `max` over both lifetimes: nothing forces an operator to
    /// configure the refresh token as the longer-lived of the two, and the
    /// horizon must cover whichever credential outlives the other. Clamped
    /// at zero so a nonsensical negative config cannot put the horizon in
    /// the past and forget every revocation on the spot.
    ///
    /// [`AuthManager::cleanup_expired`] prunes the in-memory list on this
    /// horizon, and the durable rows carry `revoked_at` + this horizon as
    /// their expiry, so the two forget a revocation at the same moment.
    fn revocation_horizon(&self) -> Duration {
        Duration::seconds(
            self.config
                .refresh_expiry_seconds
                .max(self.config.token_expiry_seconds)
                .max(0),
        )
    }

    /// Write `jtis` through to the durable store, all or nothing, when one
    /// is attached. Returns one flag per `jti` (`true` when this call
    /// recorded it, `false` when it was already on file), or `None` when no
    /// store is attached and the manager is purely in-memory.
    ///
    /// Each row expires at `revoked_at` + [`AuthManager::revocation_horizon`]
    /// — the moment `cleanup_expired` would forget it in memory — or at
    /// `expiry_floor_ms` when that is later. The floor is the revoked
    /// credential's own `exp` when the caller knows it (rotation does), so
    /// a row can never lapse before its token does, even if the configured
    /// lifetimes were shortened after the token was minted.
    async fn persist_revocations(
        &self,
        jtis: &[&str],
        revoked_at: DateTime<Utc>,
        expiry_floor_ms: Option<i64>,
    ) -> Result<Option<Vec<bool>>, SessionError> {
        let store = match self.durable_store.get() {
            Some(store) => store,
            None => return Ok(None),
        };
        let horizon_ms = (revoked_at + self.revocation_horizon()).timestamp_millis();
        let expires_at_ms = expiry_floor_ms.map_or(horizon_ms, |floor| floor.max(horizon_ms));
        let records: Vec<RevokedTokenRecord> = jtis
            .iter()
            .map(|jti| RevokedTokenRecord {
                jti: (*jti).to_string(),
                revoked_at_ms: revoked_at.timestamp_millis(),
                expires_at_ms,
            })
            .collect();
        store.record_token_revocations(&records).await.map(Some)
    }

    /// Verify JWT token.
    ///
    /// Checks (in order):
    ///
    /// 1. JWT signature against the server's secret.
    /// 2. **Audience** — see [`AuthManager::audience_admits_access`].
    ///    Checked immediately after the signature, before anything
    ///    reads or mutates `self.tokens`: a credential that is not for
    ///    this audience must not be able to bump a `last_activity`
    ///    timestamp or evict a cache entry on its way to being refused.
    /// 3. `revoked_tokens` (AUDIT-C9).
    /// 4. Absolute expiry from the JWT `exp` claim.
    /// 5. **Idle timeout** (AUDIT-H8). When `idle_timeout_seconds > 0`
    ///    and a cached `SessionToken` exists for this `jti`, reject
    ///    the token if `last_activity` is older than the configured
    ///    idle window and drop the cached entry so it cannot be
    ///    silently re-armed by a later probe. The JWT itself remains
    ///    structurally valid until its `exp` elapses, which is why
    ///    the cached drop is the load-bearing step here — without
    ///    it, an attacker who captured the token could still use it
    ///    after a re-issue if the `tokens` map was repopulated by
    ///    any path that didn't go through `create_token`. No
    ///    `SessionToken` entry (e.g. the manager was restarted but
    ///    the JWT is still within `exp`) falls through to absolute-
    ///    expiry enforcement only.
    pub fn verify_token(&self, token: &str) -> Result<TokenClaims, SessionError> {
        let claims: TokenClaims = token
            .verify_with_key(&*self.jwt_secret)
            .map_err(|_e| SessionError::AccessDenied)?;

        if !self.audience_admits_access(&claims.aud) {
            return Err(SessionError::AccessDenied);
        }

        // Check if token is revoked
        if self.revoked_tokens.contains_key(&claims.jti) {
            return Err(SessionError::AccessDenied);
        }

        // Verify expiration (absolute lifetime)
        let now_ts = Utc::now().timestamp();
        if claims.exp < now_ts {
            return Err(SessionError::Expired { id: claims.jti });
        }

        // AUDIT-H8: idle-timeout enforcement. `idle_timeout_seconds == 0`
        // is the documented opt-out for operators that intentionally
        // run with long-lived tokens (e.g. an automation key that
        // makes a single call per day). All other values enforce.
        let idle_budget = self.config.idle_timeout_seconds;
        let now = Utc::now();
        if idle_budget > 0 {
            // Cache the decision so we can drop the entry *after*
            // releasing the read guard. DashMap's `get_mut` would
            // upgrade the lock; we need the simpler split to avoid
            // holding it across the remove.
            let stale = self
                .tokens
                .get(&claims.jti)
                .map(|entry| (now - entry.last_activity).num_seconds() > idle_budget)
                .unwrap_or(false);
            if stale {
                self.tokens.remove(&claims.jti);
                return Err(SessionError::Expired { id: claims.jti });
            }
        }

        // Update last activity
        if let Some(mut session_token) = self.tokens.get_mut(&claims.jti) {
            session_token.last_activity = now;
        }

        Ok(claims)
    }

    /// Does this `aud` claim admit a credential to the ACCESS path?
    ///
    /// Deliberately one expression carrying both rules, because they are
    /// one decision:
    ///
    /// 1. The token must name an audience this server serves — RFC 7519
    ///    §4.1.3 admits a token when the recipient identifies itself with
    ///    ANY value in `aud`, so this is an intersection with
    ///    `config.audience`, not equality. A token minted by this key for
    ///    a different service is refused.
    /// 2. The token must not carry [`REFRESH_AUDIENCE`], whatever the
    ///    operator put in `ROSHERA_AUTH_AUDIENCE`. Rule 1 alone would let
    ///    an operator who listed `refresh` in that env var re-open the
    ///    hole from configuration; a refresh token is admitted by
    ///    [`AuthManager::rotate_refresh_token`] and by nothing else, and
    ///    that is not the operator's to negotiate.
    ///
    /// The `jwt` crate this module signs with (`jwt 0.16`) verifies the
    /// signature and deserializes the claims; it validates no registered
    /// claim, which is why `exp` is checked by hand below and `aud` is
    /// checked here. There is no `Validation`-style configuration object
    /// to hand the audience to — this predicate is that configuration.
    fn audience_admits_access(&self, aud: &[String]) -> bool {
        aud.iter()
            .any(|a| self.config.audience.iter().any(|served| served == a))
            && !aud.iter().any(|a| a == REFRESH_AUDIENCE)
    }

    /// The refresh gate's first two checks: signature, then audience.
    ///
    /// `aud` must be exactly `[`[`REFRESH_AUDIENCE`]`]`, so an access token
    /// presented at `/api/auth/refresh` is refused rather than rolled
    /// forward into a fresh hour of access indefinitely. This is the only
    /// function that admits a refresh credential, and it admits nothing
    /// else; [`AuthManager::rotate_refresh_token`] is its production caller.
    ///
    /// Revocation is deliberately NOT checked here: for rotation the
    /// revocation check IS the atomic claim, and a separate `contains_key`
    /// ahead of it would be a check-then-act of its own.
    ///
    /// No idle-timeout check and no `last_activity` write, unlike
    /// [`AuthManager::verify_token`]: a refresh token has no
    /// `SessionToken` entry of its own (only the access `jti` is cached),
    /// so there is no activity clock to consult or advance. Its
    /// revocation is reached from the access `jti` through
    /// [`refresh_jti_for`], which [`AuthManager::revoke_token`] walks.
    fn decode_refresh_token(&self, token: &str) -> Result<TokenClaims, SessionError> {
        let claims: TokenClaims = token
            .verify_with_key(&*self.jwt_secret)
            .map_err(|_e| SessionError::AccessDenied)?;

        if !matches!(claims.aud.as_slice(), [only] if only == REFRESH_AUDIENCE) {
            return Err(SessionError::AccessDenied);
        }

        Ok(claims)
    }

    /// The absolute-expiry check of the refresh gate.
    fn refresh_unexpired(claims: TokenClaims) -> Result<TokenClaims, SessionError> {
        if claims.exp < Utc::now().timestamp() {
            return Err(SessionError::Expired { id: claims.jti });
        }
        Ok(claims)
    }

    /// Exchange a refresh token for a fresh access + refresh pair,
    /// retiring the presented one. This is the whole of the refresh path
    /// (`api-server/src/handlers/auth.rs::refresh_token`).
    ///
    /// **Refresh is single-use.** Two things depend on that, and both were
    /// broken while the exchange left the presented token alive:
    ///
    /// - *Logout could not reach the client's token.* Revocation is linked
    ///   access → refresh, so a renewal that minted A2/R2 while the client
    ///   kept R1 meant logging out revoked a refresh token nobody held and
    ///   left R1 valid for its remaining days. From the second hour of any
    ///   session onward, "log out" ended access and not renewal.
    /// - *A captured refresh token was replayable.* It could be spent over
    ///   and over for a new hour of access each time, outliving the session
    ///   it was taken from.
    ///
    /// The new pair is minted BEFORE the old token is retired: if minting
    /// fails, the caller still holds a working refresh token rather than
    /// having spent it on nothing.
    ///
    /// The `email` and `roles` forwarded are the REFRESH claims' own, and
    /// `create_token` now stamps them there identically to the access
    /// token — so renewal carries a whole identity forward. While those
    /// fields were minted `None`/empty, this forwarding emptied the
    /// credential at the first renewal: still authenticated, no longer
    /// saying who it was.
    ///
    /// The identity comes from the token rather than from a user-store
    /// lookup because the mint site is the one place that was TOLD it by
    /// whoever authorized the credential. The cost is honest and worth
    /// naming: a role revoked mid-session is not observed until the
    /// refresh token itself expires, since nothing re-reads the store.
    ///
    /// **Exactly one exchange of a token succeeds** (Task 72). Verifying and
    /// then retiring used to be check-then-insert, so two concurrent
    /// refreshes presenting the same token both passed the check and both
    /// came back with a fresh pair. Spending is now one atomic claim, in two
    /// places:
    ///
    /// - *In process*, [`DashMap::entry`] on `revoked_tokens` is the single
    ///   point of truth: the first claimant inserts, every later one finds
    ///   the slot occupied and is refused [`SessionError::AccessDenied`]
    ///   without touching the store.
    /// - *Across instances* sharing a database, each has its own in-memory
    ///   list, so the store arbitrates: the claim is written insert-if-absent
    ///   on the `jti` primary key, and an instance told the row was already
    ///   there lost the race to another instance and is refused the same
    ///   way.
    ///
    /// **A spend that is not durable is not a spend.** If the store cannot
    /// record it, the in-memory claim is withdrawn and the store's error is
    /// returned: the caller still holds a working token and may retry, and a
    /// restart cannot resurrect a token this method reported spent.
    ///
    /// A loser is refused, but the token family is NOT revoked: nothing links
    /// a refresh token to its descendants, and a client that double-submits
    /// one renewal would be logged out by it.
    pub async fn rotate_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<SessionToken, SessionError> {
        // Signature, audience and expiry here; revocation is the claim below.
        let claims = Self::refresh_unexpired(self.decode_refresh_token(refresh_token)?)?;

        // Mint first, record nothing yet: a failed mint leaves the presented
        // token unspent, and a pair minted by a claimant that then loses is
        // simply dropped — never cached, logged, or handed out.
        let rotated = self.mint_token(&claims.sub, claims.email, claims.roles, claims.principal)?;

        // Claim the token in process. The entry guard is released at the end
        // of this statement, before any await.
        let spent_at = Utc::now();
        let claimed = match self.revoked_tokens.entry(claims.jti.clone()) {
            Entry::Occupied(_) => false,
            Entry::Vacant(slot) => {
                slot.insert(spent_at);
                true
            }
        };
        if !claimed {
            return Err(SessionError::AccessDenied);
        }

        // Claim it durably — the only claim another instance can see.
        match self
            .persist_revocations(
                &[claims.jti.as_str()],
                spent_at,
                Some(claims.exp.saturating_mul(1000)),
            )
            .await
        {
            Ok(None) => {}
            Ok(Some(written)) if written.as_slice() == [true] => {}
            // Another instance spent it first. The in-memory entry stays: it
            // is true.
            Ok(Some(_)) => return Err(SessionError::AccessDenied),
            Err(e) => {
                // Withdraw only OUR claim. A logout that revoked this token
                // meanwhile wrote its own timestamp over it and keeps it.
                self.revoked_tokens
                    .remove_if(&claims.jti, |_, at| *at == spent_at);
                return Err(e);
            }
        }

        self.record_issued(&rotated);
        self.log_security_event(SecurityEvent::TokenRevoked {
            user_id: claims.sub.clone(),
            token_id: claims.jti.clone(),
            reason: "refresh_token_rotated".to_string(),
        });

        Ok(rotated)
    }

    /// Revoke a token, and with it the refresh token minted alongside it.
    ///
    /// `token_id` is an access `jti` — that is what logout has in hand.
    /// The refresh token minted with it is revoked in the same call, via
    /// [`refresh_jti_for`]: leaving it alive would mean "log out" ended one
    /// hour of access while the seven-day right to mint fresh access tokens
    /// survived.
    ///
    /// **Durable before done** (Task 72). With a store attached, both
    /// revocations are written through to it — together, all or nothing —
    /// BEFORE anything changes in memory. If that write fails the error is
    /// returned and nothing has changed: both tokens are still valid, and
    /// the caller must not be told it logged out. A logout that held only in
    /// memory would silently un-do itself at the next restart.
    ///
    /// **Reach across instances.** The refresh token is refused on EVERY
    /// instance sharing the store at once, because each rotation claims its
    /// token through the store. The ACCESS token is refused at once only on
    /// this instance; [`AuthManager::verify_token`] reads memory alone, so
    /// another instance may keep honouring it for at most
    /// `token_expiry_seconds` (3600 s by default) or until its next boot
    /// restores the row, whichever comes first.
    ///
    /// Both revocations are logged. Two credentials stopped being valid,
    /// and an audit log that recorded one of them would be understating
    /// what happened.
    pub async fn revoke_token(
        &self,
        token_id: &str,
        reason: &str,
        revoked_by: &str,
    ) -> Result<(), SessionError> {
        let now = Utc::now();
        let refresh_jti = refresh_jti_for(token_id);

        // Already-revoked is fine here (the flags are not consulted): a
        // repeated logout revokes nothing new and is not an error.
        self.persist_revocations(&[token_id, refresh_jti.as_str()], now, None)
            .await?;

        self.revoked_tokens.insert(token_id.to_string(), now);
        self.revoked_tokens.insert(refresh_jti.clone(), now);
        self.tokens.remove(token_id);

        self.log_security_event(SecurityEvent::TokenRevoked {
            user_id: revoked_by.to_string(),
            token_id: token_id.to_string(),
            reason: reason.to_string(),
        });
        self.log_security_event(SecurityEvent::TokenRevoked {
            user_id: revoked_by.to_string(),
            token_id: refresh_jti,
            reason: format!("{} (refresh token of {})", reason, token_id),
        });

        Ok(())
    }

    /// Restore the durable revocation list into memory at boot (Task 72).
    ///
    /// Call once, after [`AuthManager::attach_api_key_store`] and before the
    /// server serves traffic. Rows whose credential can no longer verify on
    /// its own are pruned from the store first and never loaded. Returns the
    /// number of revocations restored; `Ok(0)` when no store is attached.
    ///
    /// A failure here must stop the boot, not be logged past: serving with
    /// an empty list would silently un-do every logout and re-arm every
    /// spent refresh token. A failed PRUNE is only housekeeping — the load
    /// filters on expiry itself — so it is logged and the load proceeds.
    pub async fn load_persisted_revocations(&self) -> Result<usize, SessionError> {
        let store = match self.durable_store.get() {
            Some(store) => store,
            None => return Ok(0),
        };
        let now_ms = Utc::now().timestamp_millis();
        if let Err(e) = store.prune_token_revocations(now_ms).await {
            tracing::warn!(
                target: "auth",
                error = %e,
                "auth: could not prune lapsed token revocations; loading the live ones regardless"
            );
        }
        let rows = store.load_token_revocations(now_ms).await?;
        let restored = rows.len();
        for row in rows {
            let revoked_at =
                DateTime::<Utc>::from_timestamp_millis(row.revoked_at_ms).ok_or_else(|| {
                    SessionError::PersistenceError {
                        reason: format!(
                            "revoked_tokens row for {} has an unrepresentable revoked_at ({} ms)",
                            row.jti, row.revoked_at_ms
                        ),
                    }
                })?;
            self.revoked_tokens
                .entry(row.jti)
                .and_modify(|at| {
                    if revoked_at > *at {
                        *at = revoked_at;
                    }
                })
                .or_insert(revoked_at);
        }
        Ok(restored)
    }

    /// Create API key
    ///
    /// `principal` is minted at provisioning time by the caller that
    /// authorizes the key (e.g. the self-service provisioning route
    /// forwards the requesting credential's own `PrincipalKind`) — never
    /// guessed here from the fact that this is an API key. Both
    /// `is_api_key` (transport) and `principal` (identity) can vary
    /// independently: an agent may authenticate with a JWT, and a human
    /// may authenticate with an API key.
    pub fn create_api_key(
        &self,
        user_id: &str,
        name: &str,
        permissions: Vec<String>,
        expires_in_days: Option<i64>,
        principal: PrincipalKind,
    ) -> Result<(String, ApiKey), SessionError> {
        let key_id = Uuid::new_v4().to_string();
        let raw_key = format!("{}{}", self.config.api_key_prefix, Uuid::new_v4());

        // Hash the key
        let mut hasher = Sha256::new();
        hasher.update(raw_key.as_bytes());
        let key_hash = format!("{:x}", hasher.finalize());

        let now = Utc::now();
        let expires_at = expires_in_days.map(|days| now + Duration::days(days));

        let api_key = ApiKey {
            id: key_id.clone(),
            name: name.to_string(),
            key_hash,
            prefix: raw_key[..8].to_string(),
            user_id: user_id.to_string(),
            permissions,
            rate_limit: Some(RateLimit {
                requests: 1000,
                window_seconds: 3600,
            }),
            created_at: now,
            last_used: None,
            expires_at,
            active: true,
            principal,
        };

        self.api_keys.insert(key_id.clone(), api_key.clone());

        self.log_security_event(SecurityEvent::ApiKeyCreated {
            user_id: user_id.to_string(),
            key_id,
        });

        Ok((raw_key, api_key))
    }

    /// Attach the durable API-key store (auth Slice 3, task #42).
    ///
    /// Set-once: the store is wired at boot, before the server serves
    /// traffic, so a `&self` setter backed by [`OnceLock`] is correct — no
    /// interior `RwLock` is needed for a value that never changes after
    /// startup. A second attach is a boot-wiring bug (two stores would
    /// disagree on what is durable); it is logged and ignored rather than
    /// panicking, since the lint policy denies `panic!` and a startup
    /// misconfiguration must not take the process down.
    pub fn attach_api_key_store(&self, store: Arc<dyn DatabasePersistence>) {
        if self.durable_store.set(store).is_err() {
            tracing::warn!(
                target: "auth",
                "attach_api_key_store called twice — keeping the first store, ignoring the second"
            );
        }
    }

    /// Provision a new API key and, when a durable store is attached,
    /// persist it before returning so it survives a restart (Slice 3).
    ///
    /// This is the durable counterpart of [`create_api_key`](Self::create_api_key):
    /// it mints the key in memory, then write-throughs the (already hashed)
    /// record to the store. If the persist fails the in-memory entry is
    /// rolled back and the error returned, so a key handed back to a caller
    /// is ALWAYS durable — never a phantom that would vanish on the next
    /// boot. Only the SHA-256 `key_hash` is persisted; the raw secret is
    /// returned to the caller exactly once and never stored, matching
    /// `create_api_key`.
    ///
    /// With no store attached the behaviour is identical to
    /// `create_api_key` (in-memory only), so tests and scratch instances
    /// are unaffected.
    pub async fn provision_api_key(
        &self,
        user_id: &str,
        name: &str,
        permissions: Vec<String>,
        expires_in_days: Option<i64>,
        principal: PrincipalKind,
    ) -> Result<(String, ApiKey), SessionError> {
        let (raw_key, api_key) =
            self.create_api_key(user_id, name, permissions, expires_in_days, principal)?;

        if let Some(store) = self.durable_store.get() {
            if let Err(e) = store.save_api_key(&api_key).await {
                // Roll back the in-memory insert: a key that could not be
                // persisted must not be honoured, or it would work until the
                // next restart and then silently disappear — precisely the
                // Slice-3 defect. Fail loud instead.
                self.api_keys.remove(&api_key.id);
                return Err(e);
            }
        }

        Ok((raw_key, api_key))
    }

    /// Reinstate a persisted key into the in-memory map WITHOUT
    /// re-persisting it (boot-restore only; mirrors the timeline's
    /// `rehydrate_*` pattern). Keyed by the key id, exactly as
    /// [`create_api_key`](Self::create_api_key) inserts.
    pub fn restore_api_key(&self, api_key: ApiKey) {
        self.api_keys.insert(api_key.id.clone(), api_key);
    }

    /// Load every persisted API key into memory at boot (Slice 3). Returns
    /// the number of keys restored. A no-op returning `Ok(0)` when no store
    /// is attached, so callers can invoke it unconditionally. The restored
    /// keys carry their real `active` flag, so a revoked key stays denied
    /// after a restart.
    pub async fn load_persisted_api_keys(&self) -> Result<usize, SessionError> {
        let store = match self.durable_store.get() {
            Some(store) => store,
            None => return Ok(0),
        };
        let keys = store.load_all_api_keys().await?;
        let restored = keys.len();
        for key in keys {
            self.restore_api_key(key);
        }
        Ok(restored)
    }

    /// List every API key owned by `user_id`, oldest first (all states,
    /// including revoked — the owner sees their full key inventory).
    /// Callers exposing this over a wire must project away `key_hash`;
    /// the full record is returned so internal callers keep the
    /// expiry/active detail.
    pub fn list_api_keys(&self, user_id: &str) -> Vec<ApiKey> {
        let mut keys: Vec<ApiKey> = self
            .api_keys
            .iter()
            .filter(|entry| entry.value().user_id == user_id)
            .map(|entry| entry.value().clone())
            .collect();
        keys.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        keys
    }

    /// Revoke `key_id` owned by `user_id`, durably (Slice 5).
    ///
    /// Ownership is enforced here, not at the route: a key that does not
    /// exist and a key owned by someone else both return
    /// [`SessionError::AccessDenied`], so a caller cannot probe which key
    /// ids exist.
    ///
    /// Durability mirrors [`provision_api_key`](Self::provision_api_key)'s
    /// fail-loud contract in reverse: the in-memory flip happens first
    /// (the very next `verify_api_key` must refuse), then the write-through.
    /// If the persist fails the in-memory flip is rolled back and the error
    /// returned — a revocation this method reports as done can never
    /// silently resurrect on the next boot.
    pub async fn revoke_api_key(&self, user_id: &str, key_id: &str) -> Result<(), SessionError> {
        // Flip under a short-lived guard, released before any await.
        let revoked = {
            let mut entry = self
                .api_keys
                .get_mut(key_id)
                .ok_or(SessionError::AccessDenied)?;
            if entry.value().user_id != user_id {
                return Err(SessionError::AccessDenied);
            }
            entry.value_mut().active = false;
            entry.value().clone()
        };

        if let Some(store) = self.durable_store.get() {
            if let Err(e) = store.save_api_key(&revoked).await {
                if let Some(mut entry) = self.api_keys.get_mut(key_id) {
                    entry.value_mut().active = true;
                }
                return Err(e);
            }
        }

        Ok(())
    }

    /// Verify API key
    pub fn verify_api_key(&self, raw_key: &str) -> Result<ApiKey, SessionError> {
        // Hash the provided key
        let mut hasher = Sha256::new();
        hasher.update(raw_key.as_bytes());
        let key_hash = format!("{:x}", hasher.finalize());

        // Resolve the matching key's id, then DROP the iterator before any
        // further access to `api_keys`. DashMap locks per shard: the matched
        // key lives in the very shard the iterator is holding, so a nested
        // `get_mut` on it (to stamp `last_used`) blocks that shard against
        // itself and hangs forever. Find-then-mutate with non-overlapping
        // guards avoids the re-entrant deadlock.
        let key_id = {
            let mut found = None;
            for entry in self.api_keys.iter() {
                if entry.value().key_hash == key_hash {
                    found = Some(entry.key().clone());
                    break;
                }
            }
            found.ok_or(SessionError::AccessDenied)?
        };

        // Read + clone under a short-lived guard, released at block end.
        let mut api_key = {
            let entry = self
                .api_keys
                .get(&key_id)
                .ok_or(SessionError::AccessDenied)?;
            entry.value().clone()
        };

        // Check if active
        if !api_key.active {
            return Err(SessionError::AccessDenied);
        }

        // Check expiration
        if let Some(expires_at) = api_key.expires_at {
            if expires_at < Utc::now() {
                return Err(SessionError::Expired {
                    id: api_key.id.clone(),
                });
            }
        }

        // AUDIT-H9: enforce the per-key configured rate limit *before*
        // marking the key as used. If the window is exhausted, reject
        // without recording last_used or bumping the request counter —
        // otherwise a hammering caller could keep extending the window out
        // from under itself. The check is keyed by the API key's UUID, so
        // it scopes per credential, not per client IP. (It touches the
        // separate `rate_limits` map, never `api_keys`, so it is free of
        // the deadlock noted above.)
        self.enforce_api_key_rate_limit(&api_key)?;

        // Update last used under its own guard (no iterator held).
        let now = Utc::now();
        if let Some(mut key) = self.api_keys.get_mut(&key_id) {
            key.last_used = Some(now);
        }
        api_key.last_used = Some(now);

        Ok(api_key)
    }

    /// Record login attempt
    pub fn record_login_attempt(
        &self,
        user_id: &str,
        success: bool,
        ip: Option<String>,
        user_agent: Option<String>,
    ) -> Result<(), SessionError> {
        self.log_security_event(SecurityEvent::LoginAttempt {
            user_id: user_id.to_string(),
            success,
            ip: ip.clone(),
            user_agent,
        });

        if !success {
            // Track failed attempts
            let mut attempts = self
                .failed_attempts
                .entry(user_id.to_string())
                .or_insert_with(Vec::new);

            let now = Utc::now();
            attempts.push(now);

            // Remove old attempts
            let cutoff = now - Duration::seconds(self.config.lockout_duration_seconds);
            attempts.retain(|&t| t > cutoff);

            // Check lockout
            if attempts.len() >= self.config.max_failed_attempts as usize {
                return Err(SessionError::ConflictError {
                    details: format!(
                        "Account locked due to {} failed login attempts",
                        attempts.len()
                    ),
                });
            }
        } else {
            // Clear failed attempts on success
            self.failed_attempts.remove(user_id);
        }

        Ok(())
    }

    /// Check if user is locked out
    pub fn is_locked_out(&self, user_id: &str) -> bool {
        if let Some(attempts) = self.failed_attempts.get(user_id) {
            let now = Utc::now();
            let cutoff = now - Duration::seconds(self.config.lockout_duration_seconds);
            let recent_attempts: Vec<_> = attempts.iter().filter(|&&t| t > cutoff).collect();

            recent_attempts.len() >= self.config.max_failed_attempts as usize
        } else {
            false
        }
    }

    /// Enable 2FA for user
    pub fn enable_2fa(&self, user_id: &str) -> Result<(String, Vec<String>), SessionError> {
        // Generate secret
        let secret = base32::encode(
            base32::Alphabet::RFC4648 { padding: false },
            Uuid::new_v4().as_bytes(),
        );

        // Generate backup codes
        let backup_codes: Vec<String> = (0..8)
            .map(|_| {
                let code = format!("{:08}", rand::random::<u32>() % 100_000_000);
                code
            })
            .collect();

        // Hash backup codes
        let hashed_codes: Vec<String> = backup_codes
            .iter()
            .map(|code| {
                let mut hasher = Sha256::new();
                hasher.update(code.as_bytes());
                format!("{:x}", hasher.finalize())
            })
            .collect();

        let two_factor = TwoFactorAuth {
            user_id: user_id.to_string(),
            secret: secret.clone(),
            backup_codes: hashed_codes,
            enabled: true,
            last_used: None,
        };

        self.two_factor.insert(user_id.to_string(), two_factor);

        Ok((secret, backup_codes))
    }

    /// Verify 2FA code
    pub fn verify_2fa(&self, user_id: &str, code: &str) -> Result<bool, SessionError> {
        use totp_lite::{totp, Sha1};

        let two_factor = self
            .two_factor
            .get(user_id)
            .ok_or_else(|| SessionError::NotFound {
                id: user_id.to_string(),
            })?;

        if !two_factor.enabled {
            return Ok(true); // 2FA not enabled
        }

        // Check if it's a backup code
        let mut hasher = Sha256::new();
        hasher.update(code.as_bytes());
        let code_hash = format!("{:x}", hasher.finalize());

        if two_factor.backup_codes.contains(&code_hash) {
            // Remove used backup code
            drop(two_factor);
            if let Some(mut two_factor) = self.two_factor.get_mut(user_id) {
                two_factor.backup_codes.retain(|h| h != &code_hash);
                two_factor.last_used = Some(Utc::now());
            }
            return Ok(true);
        }

        // Verify TOTP code. Fall back to `0` if the wall clock is pre-UNIX_EPOCH;
        // this merely causes the TOTP window to mismatch rather than panicking.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let expected = totp::<Sha1>(&two_factor.secret.as_bytes(), now / 30);

        if code == expected {
            drop(two_factor);
            if let Some(mut two_factor) = self.two_factor.get_mut(user_id) {
                two_factor.last_used = Some(Utc::now());
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Log security event
    fn log_security_event(&self, event: SecurityEvent) {
        let user_id = match &event {
            SecurityEvent::LoginAttempt { user_id, .. } => user_id.clone(),
            SecurityEvent::TokenCreated { user_id, .. } => user_id.clone(),
            SecurityEvent::TokenRevoked { user_id, .. } => user_id.clone(),
            SecurityEvent::PermissionChanged { user_id, .. } => user_id.clone(),
            SecurityEvent::SuspiciousActivity { user_id, .. } => {
                user_id.clone().unwrap_or_else(|| "unknown".to_string())
            }
            SecurityEvent::ApiKeyCreated { user_id, .. } => user_id.clone(),
            SecurityEvent::ApiKeyRevoked { user_id, .. } => user_id.clone(),
        };

        self.security_events
            .entry(user_id)
            .or_insert_with(Vec::new)
            .push(event);
    }

    /// Get security events for user
    pub fn get_security_events(&self, user_id: &str, limit: Option<usize>) -> Vec<SecurityEvent> {
        self.security_events
            .get(user_id)
            .map(|events| {
                let events = events.value();
                if let Some(limit) = limit {
                    events.iter().rev().take(limit).cloned().collect()
                } else {
                    events.clone()
                }
            })
            .unwrap_or_default()
    }

    /// Clean up expired tokens
    pub async fn cleanup_expired(&self) {
        let now = Utc::now();

        // Remove expired tokens
        self.tokens.retain(|_, token| token.expires_at > now);

        // Remove old revoked tokens.
        //
        // The horizon is `revocation_horizon()`, derived from the lifetimes
        // this manager actually mints. It was `Duration::days(7)`, which
        // matched the *default* refresh lifetime exactly and was
        // therefore right by coincidence rather than by construction:
        // `refresh_expiry_seconds` is operator-configurable
        // (`ROSHERA_REFRESH_EXPIRY_SECONDS`), and at the 14 days that env
        // var is documented to accept, a revoked refresh token had its
        // revocation pruned on day 8 and began verifying again — a logout
        // that silently un-did itself six days later.
        let cutoff = now - self.revocation_horizon();
        self.revoked_tokens
            .retain(|_, revoked_at| *revoked_at > cutoff);

        // Remove old failed attempts
        let attempt_cutoff = now - Duration::seconds(self.config.lockout_duration_seconds);
        for mut entry in self.failed_attempts.iter_mut() {
            entry.value_mut().retain(|&t| t > attempt_cutoff);
        }
        self.failed_attempts
            .retain(|_, attempts| !attempts.is_empty());
    }

    /// Enforce the per-API-key rate limit configured on `api_key`.
    ///
    /// Sliding-window counter over `rate_limit.window_seconds`, sharing
    /// the `rate_limits` DashMap with the IP-scoped
    /// [`check_rate_limit`](Self::check_rate_limit). Bucket key is the
    /// API key's UUID, which cannot collide with IP-style client IDs
    /// in practice (UUIDs are not valid `IpAddr` strings).
    ///
    /// The prune + count + decide + record sequence runs inside a
    /// single `DashMap::entry` write guard, eliminating the TOCTOU
    /// window between "check count" and "record request" that the
    /// legacy `check_rate_limit` path carries.
    ///
    /// When `api_key.rate_limit` is `None` (legacy persisted keys
    /// minted before AUDIT-H9), the limit is treated as unbounded
    /// and the method returns `Ok(())` without recording. Keys
    /// produced by [`create_api_key`](Self::create_api_key) always
    /// receive the 1000 req/h default, so this branch is dead in
    /// production after a key rotation.
    fn enforce_api_key_rate_limit(&self, api_key: &ApiKey) -> Result<(), SessionError> {
        let rate_limit = match self.api_key_budget(api_key.rate_limit.as_ref()) {
            Some(rl) => rl,
            None => return Ok(()),
        };
        let max_requests = rate_limit.requests as usize;
        let window = Duration::seconds(rate_limit.window_seconds as i64);
        let now = Utc::now();
        let cutoff = now - window;

        let mut bucket = self
            .rate_limits
            .entry(api_key.id.clone())
            .or_insert_with(Vec::new);
        bucket.retain(|&t| t > cutoff);
        if bucket.len() >= max_requests {
            return Err(SessionError::RateLimitExceeded);
        }
        bucket.push(now);
        Ok(())
    }

    /// The budget a key is held to: the operator's
    /// [`AuthConfig::api_key_requests_per_hour`] when set, else the
    /// key's own minted budget.
    fn api_key_budget(&self, own: Option<&RateLimit>) -> Option<RateLimit> {
        match self.config.api_key_requests_per_hour {
            Some(requests) => Some(RateLimit {
                requests,
                window_seconds: 3600,
            }),
            None => own.cloned(),
        }
    }

    /// The per-key budget of `raw_key` and how long until its next request
    /// fits: `(requests, window_seconds, retry_after_seconds)`.
    ///
    /// Read-only (it records nothing), for the refusal a caller gets after
    /// [`verify_api_key`](Self::verify_api_key) returned
    /// `RateLimitExceeded`: the window slides, so the wait is until the
    /// oldest request still counted leaves it. `None` when the key is
    /// unknown or carries no budget.
    pub fn api_key_rate_limit_retry(&self, raw_key: &str) -> Option<(u32, u64, i64)> {
        let mut hasher = Sha256::new();
        hasher.update(raw_key.as_bytes());
        let key_hash = format!("{:x}", hasher.finalize());
        let (key_id, rate_limit) = {
            let mut found = None;
            for entry in self.api_keys.iter() {
                if entry.value().key_hash == key_hash {
                    found = Some((entry.key().clone(), entry.value().rate_limit.clone()));
                    break;
                }
            }
            found?
        };
        let rate_limit = self.api_key_budget(rate_limit.as_ref())?;
        let window = Duration::seconds(rate_limit.window_seconds as i64);
        let now = Utc::now();
        let oldest = self
            .rate_limits
            .get(&key_id)
            .and_then(|bucket| bucket.iter().filter(|&&t| t > now - window).min().copied());
        let retry = oldest
            .map(|t| (t + window - now).num_seconds() + 1)
            .unwrap_or(0)
            .max(0);
        Some((rate_limit.requests, rate_limit.window_seconds, retry))
    }

    /// Check rate limit for a client (legacy 100 req/min single bucket).
    ///
    /// Kept for callers that have not been migrated to a per-class
    /// budget (and to pin `rate_limiter_is_layered_and_throttles_a_flooding_client`,
    /// which asserts this exact 100/min figure). New call sites — in
    /// particular `api-server`'s `rate_limit_middleware`, which keys one
    /// bucket per request class to stop the viewport's poll traffic from
    /// starving unrelated low-frequency actions — should call
    /// [`check_rate_limit_budget`](Self::check_rate_limit_budget) with an
    /// explicit `(bucket_key, max_requests, window)` instead of relying
    /// on this fixed figure.
    pub fn check_rate_limit(&self, client_id: &str) -> Result<(), SessionError> {
        self.check_rate_limit_budget(client_id, 100, Duration::minutes(1))
    }

    /// Sliding-window rate limit over an arbitrary bucket key, with a
    /// caller-supplied request budget and window.
    ///
    /// This is [`check_rate_limit`](Self::check_rate_limit)'s original
    /// sliding-window logic generalized so callers can run several
    /// independent buckets — e.g. one per request class — over the same
    /// `rate_limits` map without colliding, by folding the class into
    /// `bucket_key` (`"{client_id}|{class}"`). Each distinct `bucket_key`
    /// gets its own independent window; `max_requests`/`window` are not
    /// persisted per key, so the caller must pass the same figures for a
    /// given class on every call (the middleware does, via `const` tables).
    pub fn check_rate_limit_budget(
        &self,
        bucket_key: &str,
        max_requests: usize,
        window: Duration,
    ) -> Result<(), SessionError> {
        let now = Utc::now();
        let cutoff = now - window;

        let mut request_count = 0;
        if let Some(requests) = self.rate_limits.get(bucket_key) {
            request_count = requests
                .iter()
                .filter(|&&req_time| req_time > cutoff)
                .count();
        }

        if request_count >= max_requests {
            return Err(SessionError::RateLimitExceeded);
        }

        // Record this request
        self.rate_limits
            .entry(bucket_key.to_string())
            .or_insert_with(Vec::new)
            .push(now);

        // Clean up old entries periodically
        if let Some(mut requests) = self.rate_limits.get_mut(bucket_key) {
            requests.retain(|&req_time| req_time > cutoff);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl AuthManager {
        /// Check a refresh token WITHOUT spending it: signature → audience →
        /// revocation → absolute expiry. Test-only.
        ///
        /// Production never asks "is this refresh token valid?" without also
        /// spending it: the one production path that accepts a refresh
        /// credential is [`AuthManager::rotate_refresh_token`], whose atomic
        /// claim is its revocation check. A public non-spending check would be
        /// a capability wired to nothing, so this exists only for the unit
        /// tests in this module, as the oracle for "is it revoked in memory?".
        pub(crate) fn verify_refresh_token(
            &self,
            token: &str,
        ) -> Result<TokenClaims, SessionError> {
            let claims = self.decode_refresh_token(token)?;

            if self.revoked_tokens.contains_key(&claims.jti) {
                return Err(SessionError::AccessDenied);
            }

            Self::refresh_unexpired(claims)
        }
    }

    #[test]
    fn test_password_hashing() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let password = "StrongP@ssw0rd!";
        let hash = auth.hash_password(password).unwrap();

        assert!(auth.verify_password(password, &hash).unwrap());
        assert!(!auth.verify_password("wrong-password", &hash).unwrap());
    }

    #[tokio::test]
    async fn test_jwt_tokens() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let token = auth
            .create_token(
                "user123",
                Some("user@example.com".to_string()),
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();

        let claims = auth.verify_token(&token.token).unwrap();
        assert_eq!(claims.sub, "user123");
        assert_eq!(claims.email, Some("user@example.com".to_string()));

        // Revoke token
        auth.revoke_token(&token.id, "test", "admin")
            .await
            .expect("an in-memory revocation cannot fail");

        // Should fail now
        assert!(auth.verify_token(&token.token).is_err());
    }

    #[test]
    fn test_api_keys() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let (raw_key, api_key) = auth
            .create_api_key(
                "user123",
                "Test Key",
                vec!["read".to_string(), "write".to_string()],
                Some(30),
                PrincipalKind::Human,
            )
            .unwrap();

        assert!(raw_key.starts_with("rosh_"));

        let verified = auth.verify_api_key(&raw_key).unwrap();
        assert_eq!(verified.id, api_key.id);
        assert_eq!(verified.permissions, vec!["read", "write"]);
    }

    /// AUDIT-H8: a token whose `last_activity` is older than the
    /// configured idle window must be rejected with `Expired` and
    /// the cached entry dropped.
    #[test]
    fn verify_token_rejects_idle_session() {
        let mut config = AuthConfig::default();
        config.idle_timeout_seconds = 60; // 1 minute
        let auth = AuthManager::new(config, "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-idle",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();

        // Sanity: a fresh token verifies.
        assert!(auth.verify_token(&session_token.token).is_ok());

        // Rewind the cached `last_activity` past the idle window.
        // Direct field access works because tests live in a child
        // module of the same file.
        {
            let mut entry = auth
                .tokens
                .get_mut(&session_token.id)
                .expect("token must be cached after create_token");
            entry.last_activity = Utc::now() - chrono::Duration::seconds(120);
        }

        // Second verify must reject (Expired) and remove the cached
        // entry so a future probe cannot silently re-arm it.
        match auth.verify_token(&session_token.token) {
            Err(SessionError::Expired { .. }) => {}
            other => panic!("expected SessionError::Expired, got {:?}", other),
        }
        assert!(
            !auth.tokens.contains_key(&session_token.id),
            "idle-expired tokens must be dropped from the cache",
        );
    }

    /// AUDIT: a refresh token is signed with the same HMAC key as the
    /// access token it accompanies, and differs from it only by its
    /// `aud` claim. Until `verify_token` checked `aud`, a refresh token
    /// presented as `Authorization: Bearer …` authenticated every
    /// request for its full seven-day lifetime — a 7-day access token
    /// handed to the client on every login.
    #[test]
    fn refresh_token_is_rejected_as_an_access_token() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-aud",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let refresh_token = session_token
            .refresh_token
            .expect("create_token must always mint a refresh token");

        match auth.verify_token(&refresh_token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "a refresh token must never verify as an access token, got {:?}",
                other
            ),
        }
    }

    /// The audience gate is a check against the CONFIGURED audience,
    /// not merely a "is this the refresh marker" test. A token minted
    /// for a different service — same signing key, different `aud` —
    /// must not authenticate here either.
    #[test]
    fn token_for_a_foreign_audience_is_rejected() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let now = Utc::now();

        let foreign = TokenClaims {
            sub: "user-foreign".to_string(),
            jti: Uuid::new_v4().to_string(),
            iat: now.timestamp(),
            exp: (now + Duration::seconds(3600)).timestamp(),
            nbf: now.timestamp(),
            iss: AuthConfig::default().issuer,
            aud: vec!["some-other-service".to_string()],
            email: None,
            roles: vec!["user".to_string()],
            custom: serde_json::Value::Object(serde_json::Map::new()),
            principal: PrincipalKind::Human,
        };
        let token = foreign
            .sign_with_key(&*auth.jwt_secret)
            .expect("foreign-audience claims must sign");

        match auth.verify_token(&token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "a token minted for another audience must not authenticate here, got {:?}",
                other
            ),
        }
    }

    /// The refresh path is the ONLY path that accepts a refresh token,
    /// and it accepts NOTHING ELSE. An access token walked in through
    /// `/api/auth/refresh` would let a stolen one-hour credential be
    /// rolled forward indefinitely.
    #[test]
    fn access_token_is_rejected_by_refresh_path() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-refresh-path",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();

        match auth.verify_refresh_token(&session_token.token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "the refresh path must reject an access token, got {:?}",
                other
            ),
        }
    }

    /// Logout revokes the access `jti` — the only id the logout handler
    /// (`api-server/src/handlers/auth.rs`) has in hand. Revoking it must
    /// also revoke the refresh token minted with it, or logging out
    /// leaves the caller holding a credential that mints fresh access
    /// tokens for another seven days.
    #[tokio::test]
    async fn logout_revokes_the_refresh_token() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-logout",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let refresh_token = session_token
            .refresh_token
            .clone()
            .expect("create_token must always mint a refresh token");

        assert!(
            auth.verify_refresh_token(&refresh_token).is_ok(),
            "sanity: the refresh token must be usable before logout",
        );

        // Exactly what `handlers::auth::logout` does: revoke the access jti.
        auth.revoke_token(&session_token.id, "user_logout", "user-logout")
            .await
            .expect("an in-memory revocation cannot fail");

        match auth.verify_refresh_token(&refresh_token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "logout must revoke the refresh token alongside its access token, got {:?}",
                other
            ),
        }
    }

    /// Rule 2 of `audience_admits_access` — the unconditional refusal of
    /// [`REFRESH_AUDIENCE`] — needs a hostile config to be observable at
    /// all. Under the default config rule 1 already refuses a refresh
    /// token (`"refresh"` is not in `["roshera-api"]`), so every other
    /// test in this module passes on rule 1 alone and deleting rule 2
    /// leaves them all green. This is the only test that can see it:
    /// an operator who lists `refresh` in `ROSHERA_AUTH_AUDIENCE`
    /// satisfies rule 1, and must STILL not be able to turn a refresh
    /// token into an access token by configuration.
    #[test]
    fn refresh_audience_is_refused_even_when_an_operator_configures_it() {
        let config = AuthConfig {
            audience: vec!["roshera-api".to_string(), REFRESH_AUDIENCE.to_string()],
            ..Default::default()
        };
        let auth = AuthManager::new(config, "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-hostile-aud",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let refresh_token = session_token
            .refresh_token
            .expect("create_token must always mint a refresh token");

        match auth.verify_token(&refresh_token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "listing `refresh` in the configured audience must not make a \
                 refresh token usable as an access token, got {:?}",
                other
            ),
        }
    }

    /// Renewal must not empty the identity it renews.
    ///
    /// `create_token` minted refresh claims with `email: None` and
    /// `roles: vec![]`, and the refresh path builds the new access token
    /// out of those claims — so an operator holding
    /// `["engineer", "reviewer"]` came back from their first renewal with
    /// no email and NO ROLES AT ALL. The credential still authenticated;
    /// it just stopped saying who it was. Nothing failed loudly, which is
    /// exactly why it survived: the token verifies, and the identity it
    /// carries is simply blank.
    #[tokio::test]
    async fn rotated_access_token_keeps_email_and_roles() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let email = Some("engineer@example.com".to_string());
        let roles = vec!["engineer".to_string(), "reviewer".to_string()];

        let first = auth
            .create_token(
                "user-identity",
                email.clone(),
                roles.clone(),
                PrincipalKind::Human,
            )
            .unwrap();
        let r1 = first
            .refresh_token
            .clone()
            .expect("create_token must always mint a refresh token");

        let rotated = auth
            .rotate_refresh_token(&r1)
            .await
            .expect("a valid refresh token must rotate");
        let claims = auth
            .verify_token(&rotated.token)
            .expect("the rotated access token must verify");

        assert_eq!(
            claims.email, email,
            "renewal must not drop the credential's email",
        );
        assert_eq!(
            claims.roles, roles,
            "renewal must not empty the credential's roles",
        );
    }

    /// The client keeps whatever refresh token it was last given. Before
    /// rotation the refresh endpoint returned a new ACCESS token and no
    /// new refresh token, so after the first renewal the client held R1
    /// while the server had linked logout-revocation to R2 — and logging
    /// out revoked a token nobody had, leaving R1 alive for its whole
    /// seven days. Every session older than one access-token lifetime was
    /// in that state.
    #[tokio::test]
    async fn logout_after_a_refresh_revokes_the_token_the_client_actually_holds() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let first = auth
            .create_token(
                "user-rotate",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let r1 = first
            .refresh_token
            .clone()
            .expect("create_token must always mint a refresh token");

        // The access token lapses and the client renews — exactly what
        // `handlers::auth::refresh_token` does.
        let second = auth
            .rotate_refresh_token(&r1)
            .await
            .expect("a valid refresh token must rotate");
        let r2 = second
            .refresh_token
            .clone()
            .expect("rotation must hand back a replacement refresh token");

        // The client logs out with the access token it now holds.
        auth.revoke_token(&second.id, "user_logout", "user-rotate")
            .await
            .expect("an in-memory revocation cannot fail");

        // R2 is the token the client ACTUALLY holds after renewing, and it
        // is the assertion with teeth: only `revoke_token`'s A2 → R2 link
        // walk can kill it. Assert it FIRST so the test's purpose cannot be
        // mistaken for R1's.
        match auth.verify_refresh_token(&r2) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "logout must revoke the refresh token the client holds after \
                 renewing, got {:?}",
                other
            ),
        }

        // R1 too, for completeness. This one is weak on its own: rotation
        // already retired R1, so it would pass even if the link walk were
        // deleted outright — which is precisely why it cannot be the only
        // assertion here.
        match auth.verify_refresh_token(&r1) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "after logout no refresh token the client ever held may still \
                 verify, got {:?}",
                other
            ),
        }
    }

    /// Refresh is single-use. A refresh token that survived its own
    /// exchange would let a captured one be replayed for the rest of its
    /// lifetime, minting a fresh hour of access each time — the stolen
    /// credential outliving the session it was stolen from.
    #[tokio::test]
    async fn a_refresh_token_cannot_be_spent_twice() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();

        let first = auth
            .create_token(
                "user-replay",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let r1 = first
            .refresh_token
            .clone()
            .expect("create_token must always mint a refresh token");

        let second = auth
            .rotate_refresh_token(&r1)
            .await
            .expect("the first exchange must succeed");
        assert!(
            second.refresh_token.is_some(),
            "rotation must hand back a replacement refresh token, or the \
             client is left unable to renew",
        );

        match auth.rotate_refresh_token(&r1).await {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "a refresh token must not be spendable a second time, got {:?}",
                other.map(|t| t.id)
            ),
        }
    }

    /// A revocation must outlive the credential it revokes.
    ///
    /// `cleanup_expired` prunes `revoked_tokens` on a retention horizon.
    /// While that horizon was the literal `Duration::days(7)` it matched
    /// the *default* refresh lifetime exactly — right by coincidence, not
    /// by construction. `refresh_expiry_seconds` is operator-configurable
    /// (`ROSHERA_REFRESH_EXPIRY_SECONDS`, and
    /// `from_env_with_overrides_every_field` in this very module drives it
    /// to 14 days), so at 14 days a revoked refresh token had its
    /// revocation pruned out from under it on day 8 and started verifying
    /// again — a logout that silently un-did itself, six days late.
    ///
    /// Elapsed time is simulated by rewinding the stored revocation
    /// timestamps, the same idiom `verify_token_rejects_idle_session`
    /// uses on `last_activity`: this module has no clock seam, and
    /// sleeping for eight days is not a test.
    #[tokio::test]
    async fn revocation_outlives_a_longer_than_default_refresh_token() {
        let config = AuthConfig {
            // Exactly what ROSHERA_REFRESH_EXPIRY_SECONDS=1209600 produces.
            refresh_expiry_seconds: 1_209_600, // 14 days
            ..Default::default()
        };
        let auth = AuthManager::new(config, "test-secret").unwrap();

        let session_token = auth
            .create_token(
                "user-retention",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();
        let refresh_token = session_token
            .refresh_token
            .clone()
            .expect("create_token must always mint a refresh token");

        auth.revoke_token(&session_token.id, "user_logout", "user-retention")
            .await
            .expect("an in-memory revocation cannot fail");
        assert!(
            auth.verify_refresh_token(&refresh_token).is_err(),
            "sanity: the refresh token must be revoked the moment logout runs",
        );

        // Eight days pass. The refresh token is still six days from its
        // own expiry, so its revocation must still be on file.
        let eight_days_ago = Utc::now() - Duration::days(8);
        for mut entry in auth.revoked_tokens.iter_mut() {
            *entry.value_mut() = eight_days_ago;
        }

        auth.cleanup_expired().await;

        match auth.verify_refresh_token(&refresh_token) {
            Err(SessionError::AccessDenied) => {}
            other => panic!(
                "a revoked refresh token must stay revoked for its whole configured life, got {:?}",
                other
            ),
        }
    }

    /// AUDIT-H8: `idle_timeout_seconds == 0` is the documented opt-out;
    /// verify_token must not enforce the idle check when disabled.
    #[test]
    fn verify_token_idle_timeout_disabled_when_zero() {
        let mut config = AuthConfig::default();
        config.idle_timeout_seconds = 0;
        let auth = AuthManager::new(config, "test-secret").unwrap();
        let session_token = auth
            .create_token(
                "user-noidle",
                None,
                vec!["user".to_string()],
                PrincipalKind::Human,
            )
            .unwrap();

        // Push last_activity far into the past; opt-out must still accept.
        {
            let mut entry = auth
                .tokens
                .get_mut(&session_token.id)
                .expect("token must be cached after create_token");
            entry.last_activity = Utc::now() - chrono::Duration::days(7);
        }

        assert!(
            auth.verify_token(&session_token.token).is_ok(),
            "idle_timeout_seconds == 0 must disable idle enforcement entirely",
        );
    }

    /// AUDIT-H9: verify_api_key must consult the per-key rate limit
    /// and reject once the configured window's request budget is
    /// exhausted. The default limit minted by create_api_key is
    /// 1000 req/h — too high to drive in a unit test — so we
    /// mutate the cached key's rate_limit down to a tiny budget
    /// before hammering verify.
    #[test]
    fn verify_api_key_enforces_rate_limit_when_window_exhausted() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let (raw_key, api_key) = auth
            .create_api_key(
                "user-rate",
                "rate-test",
                vec!["read".to_string()],
                None,
                PrincipalKind::Human,
            )
            .unwrap();

        // Shrink the budget to 3 requests per hour so the test can
        // exhaust it deterministically. Direct DashMap mutation is
        // fine here because tests share the module privacy boundary.
        {
            let mut entry = auth
                .api_keys
                .get_mut(&api_key.id)
                .expect("api key cached after create_api_key");
            entry.rate_limit = Some(RateLimit {
                requests: 3,
                window_seconds: 3600,
            });
        }

        for i in 0..3 {
            auth.verify_api_key(&raw_key)
                .unwrap_or_else(|e| panic!("verify {} should pass within budget: {:?}", i, e));
        }

        match auth.verify_api_key(&raw_key) {
            Err(SessionError::RateLimitExceeded) => {}
            other => panic!(
                "fourth verify must trip the rate limit, got {:?}",
                other.map(|_| "Ok")
            ),
        }
    }

    /// AUDIT-H9: a request that trips the rate limit must not be
    /// recorded in the bucket, otherwise a hammering caller could
    /// keep pushing the window edge forward and never recover.
    #[test]
    fn verify_api_key_rate_limit_rejection_does_not_record_request() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let (raw_key, api_key) = auth
            .create_api_key(
                "user-rate-2",
                "rate-test",
                vec!["read".to_string()],
                None,
                PrincipalKind::Human,
            )
            .unwrap();
        {
            let mut entry = auth.api_keys.get_mut(&api_key.id).unwrap();
            entry.rate_limit = Some(RateLimit {
                requests: 1,
                window_seconds: 3600,
            });
        }

        auth.verify_api_key(&raw_key).expect("first verify passes");

        // Now exhaust the budget. The rejected attempt must not
        // bump the bucket count beyond the configured maximum.
        assert!(matches!(
            auth.verify_api_key(&raw_key),
            Err(SessionError::RateLimitExceeded)
        ));

        let bucket_len = auth
            .rate_limits
            .get(&api_key.id)
            .map(|b| b.len())
            .unwrap_or(0);
        assert_eq!(
            bucket_len, 1,
            "rejected requests must not be recorded; bucket should still hold only the successful call"
        );
    }

    /// AUDIT-H9: when a key has no rate_limit configured (legacy
    /// persisted keys minted before this audit), verify_api_key
    /// must continue to accept requests indefinitely. The default
    /// from create_api_key always populates rate_limit, so this
    /// path exists purely for backward-compatible loading.
    #[test]
    fn verify_api_key_no_limit_when_rate_limit_none() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let (raw_key, api_key) = auth
            .create_api_key(
                "user-rate-3",
                "rate-test",
                vec!["read".to_string()],
                None,
                PrincipalKind::Human,
            )
            .unwrap();
        {
            let mut entry = auth.api_keys.get_mut(&api_key.id).unwrap();
            entry.rate_limit = None;
        }

        // Hammer it — none should fail.
        for i in 0..50 {
            auth.verify_api_key(&raw_key)
                .unwrap_or_else(|e| panic!("verify {} must pass with no rate limit: {:?}", i, e));
        }
    }

    #[test]
    fn test_lockout() {
        let mut config = AuthConfig::default();
        config.max_failed_attempts = 3;
        config.lockout_duration_seconds = 60;

        let auth = AuthManager::new(config, "test-secret").unwrap();

        // Record failed attempts
        for _ in 0..3 {
            auth.record_login_attempt("user123", false, None, None).ok();
        }

        // Should be locked out
        assert!(auth.is_locked_out("user123"));

        // Next attempt should fail
        let result = auth.record_login_attempt("user123", false, None, None);
        assert!(result.is_err());

        // Successful login clears attempts
        auth.record_login_attempt("user123", true, None, None)
            .unwrap();
        assert!(!auth.is_locked_out("user123"));
    }

    /// AUDIT-M5 contract: with an empty environment, every field of
    /// `from_env_with` matches `AuthConfig::default()`. Catches a
    /// regression where a new field is added to `AuthConfig` but the
    /// env mapping forgets to read it (would silently produce a
    /// `Default::default()` value at runtime — fine in this test, but
    /// the test exists to force the author to add an override case
    /// below as well).
    #[test]
    fn from_env_with_empty_environment_matches_default() {
        let cfg = AuthConfig::from_env_with(|_| None);
        let default = AuthConfig::default();
        assert_eq!(cfg.issuer, default.issuer);
        assert_eq!(cfg.audience, default.audience);
        assert_eq!(cfg.token_expiry_seconds, default.token_expiry_seconds);
        assert_eq!(cfg.refresh_expiry_seconds, default.refresh_expiry_seconds);
        assert_eq!(cfg.idle_timeout_seconds, default.idle_timeout_seconds);
        assert_eq!(cfg.max_failed_attempts, default.max_failed_attempts);
        assert_eq!(
            cfg.lockout_duration_seconds,
            default.lockout_duration_seconds
        );
        assert_eq!(
            cfg.require_2fa_for_sensitive,
            default.require_2fa_for_sensitive
        );
        assert_eq!(cfg.api_key_prefix, default.api_key_prefix);
        assert_eq!(
            cfg.password_requirements.min_length,
            default.password_requirements.min_length
        );
        assert_eq!(
            cfg.password_requirements.require_uppercase,
            default.password_requirements.require_uppercase
        );
        assert_eq!(
            cfg.password_requirements.require_lowercase,
            default.password_requirements.require_lowercase
        );
        assert_eq!(
            cfg.password_requirements.require_numbers,
            default.password_requirements.require_numbers
        );
        assert_eq!(
            cfg.password_requirements.require_special,
            default.password_requirements.require_special
        );
    }

    /// AUDIT-M5: every `ROSHERA_*` knob round-trips through
    /// `from_env_with` to the corresponding `AuthConfig` field. The
    /// closure supplies a `HashMap`-backed fake env so we never touch
    /// the real process environment (the canonical Rust env-test race
    /// hazard).
    #[test]
    fn from_env_with_overrides_every_field() {
        use std::collections::HashMap;
        let mut env = HashMap::new();
        env.insert("ROSHERA_AUTH_ISSUER", "test-issuer");
        env.insert("ROSHERA_AUTH_AUDIENCE", "api-a, api-b , api-c");
        env.insert("ROSHERA_TOKEN_EXPIRY_SECONDS", "7200");
        env.insert("ROSHERA_REFRESH_EXPIRY_SECONDS", "1209600");
        env.insert("ROSHERA_IDLE_TIMEOUT_SECONDS", "900");
        env.insert("ROSHERA_MAX_FAILED_ATTEMPTS", "10");
        env.insert("ROSHERA_LOCKOUT_DURATION_SECONDS", "600");
        env.insert("ROSHERA_REQUIRE_2FA_SENSITIVE", "true");
        env.insert("ROSHERA_API_KEY_PREFIX", "tst_");
        env.insert("ROSHERA_PASSWORD_MIN_LENGTH", "12");
        env.insert("ROSHERA_PASSWORD_REQUIRE_UPPERCASE", "false");
        env.insert("ROSHERA_PASSWORD_REQUIRE_LOWERCASE", "1");
        env.insert("ROSHERA_PASSWORD_REQUIRE_NUMBERS", "no");
        env.insert("ROSHERA_PASSWORD_REQUIRE_SPECIAL", "yes");

        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));

        assert_eq!(cfg.issuer, "test-issuer");
        assert_eq!(cfg.audience, vec!["api-a", "api-b", "api-c"]);
        assert_eq!(cfg.token_expiry_seconds, 7200);
        assert_eq!(cfg.refresh_expiry_seconds, 1_209_600);
        assert_eq!(cfg.idle_timeout_seconds, 900);
        assert_eq!(cfg.max_failed_attempts, 10);
        assert_eq!(cfg.lockout_duration_seconds, 600);
        assert!(cfg.require_2fa_for_sensitive);
        assert_eq!(cfg.api_key_prefix, "tst_");
        assert_eq!(cfg.password_requirements.min_length, 12);
        assert!(!cfg.password_requirements.require_uppercase);
        assert!(cfg.password_requirements.require_lowercase);
        assert!(!cfg.password_requirements.require_numbers);
        assert!(cfg.password_requirements.require_special);
    }

    /// AUDIT-M5: unparseable values fall back to the default field
    /// rather than panicking at startup. A typoed env var must not
    /// take the server down.
    #[test]
    fn from_env_with_unparseable_values_fall_back_to_default() {
        use std::collections::HashMap;
        let mut env = HashMap::new();
        env.insert("ROSHERA_TOKEN_EXPIRY_SECONDS", "not-a-number");
        env.insert("ROSHERA_MAX_FAILED_ATTEMPTS", "-7");
        env.insert("ROSHERA_REQUIRE_2FA_SENSITIVE", "maybe");
        env.insert("ROSHERA_PASSWORD_MIN_LENGTH", "");

        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        let default = AuthConfig::default();
        assert_eq!(cfg.token_expiry_seconds, default.token_expiry_seconds);
        assert_eq!(cfg.max_failed_attempts, default.max_failed_attempts);
        assert_eq!(
            cfg.require_2fa_for_sensitive,
            default.require_2fa_for_sensitive
        );
        assert_eq!(
            cfg.password_requirements.min_length,
            default.password_requirements.min_length
        );
    }

    /// AUDIT-M5: empty CSV / whitespace-only entries are pruned, and
    /// a CSV that yields zero non-empty entries falls back to the
    /// default audience list (rather than silently shipping an empty
    /// audience claim).
    #[test]
    fn from_env_with_audience_csv_handles_edge_cases() {
        use std::collections::HashMap;
        let mut env = HashMap::new();
        env.insert("ROSHERA_AUTH_AUDIENCE", " , , ,,");
        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        // All entries pruned → fallback to default.
        assert_eq!(cfg.audience, AuthConfig::default().audience);

        let mut env = HashMap::new();
        env.insert("ROSHERA_AUTH_AUDIENCE", "  one  ,,  two  ");
        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(cfg.audience, vec!["one", "two"]);
    }

    /// The operator's per-key budget replaces the budget a key was minted
    /// with, in both directions -- and unset (or 0) keeps the key's own.
    #[tokio::test]
    async fn the_operator_budget_overrides_every_key_budget() {
        use std::collections::HashMap;
        assert_eq!(
            AuthConfig::from_env_with(|_| None).api_key_requests_per_hour,
            None
        );
        let mut env = HashMap::new();
        env.insert("ROSHERA_API_KEY_REQUESTS_PER_HOUR", "0");
        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(cfg.api_key_requests_per_hour, None, "0 means unset");

        env.insert("ROSHERA_API_KEY_REQUESTS_PER_HOUR", "3");
        let cfg = AuthConfig::from_env_with(|k| env.get(k).map(|s| s.to_string()));
        assert_eq!(cfg.api_key_requests_per_hour, Some(3));
        let auth = AuthManager::new(cfg, "test-secret").unwrap();
        let (raw, minted) = auth
            .provision_api_key("budget-user", "k", vec![], Some(1), PrincipalKind::Human)
            .await
            .unwrap();
        assert!(minted.rate_limit.as_ref().is_some_and(|rl| rl.requests > 3));
        for _ in 0..3 {
            auth.verify_api_key(&raw).unwrap();
        }
        assert!(
            matches!(
                auth.verify_api_key(&raw),
                Err(SessionError::RateLimitExceeded)
            ),
            "the 4th request in the hour is over the operator's budget of 3"
        );
        let (requests, window, retry) = auth.api_key_rate_limit_retry(&raw).unwrap();
        assert_eq!((requests, window), (3, 3600));
        assert!(
            retry > 3500 && retry <= 3601,
            "retry when the oldest request ages out: {retry}"
        );
    }

    /// A legacy claims payload with no `principal` field at all — the
    /// exact shape a JWT signed before `PrincipalKind` existed would
    /// have — must still verify successfully and land on
    /// `PrincipalKind::Unspecified`. This is the backward-compatibility
    /// guarantee `#[serde(default)]` on `TokenClaims::principal` exists
    /// to provide; without it every live token in the field would fail
    /// to deserialize the moment this claim shipped.
    #[test]
    fn legacy_jwt_without_principal_claim_still_verifies() {
        use serde::Serialize;

        /// Mirrors `TokenClaims` field-for-field MINUS `principal`, so
        /// signing it produces exactly the JSON shape a pre-AUTHORSHIP-A2
        /// token would carry.
        #[derive(Serialize)]
        struct LegacyClaimsNoPrincipal {
            sub: String,
            jti: String,
            iat: i64,
            exp: i64,
            nbf: i64,
            iss: String,
            aud: Vec<String>,
            email: Option<String>,
            roles: Vec<String>,
            custom: serde_json::Value,
        }

        let auth = AuthManager::new(AuthConfig::default(), "legacy-secret").unwrap();
        let now = Utc::now();
        let legacy = LegacyClaimsNoPrincipal {
            sub: "legacy-user".to_string(),
            jti: Uuid::new_v4().to_string(),
            iat: now.timestamp(),
            exp: (now + Duration::seconds(3600)).timestamp(),
            nbf: now.timestamp(),
            iss: AuthConfig::default().issuer,
            aud: AuthConfig::default().audience,
            email: None,
            roles: vec!["user".to_string()],
            custom: serde_json::Value::Object(serde_json::Map::new()),
        };

        let token = legacy
            .sign_with_key(&*auth.jwt_secret)
            .expect("legacy claims must sign");

        let claims = auth
            .verify_token(&token)
            .expect("a JWT with no principal claim must still verify");
        assert_eq!(
            claims.principal,
            PrincipalKind::Unspecified,
            "a credential with no principal claim must land on Unspecified, never a guess"
        );
    }

    /// AUTHORSHIP-A2 step-3 subtlety: the refresh token minted alongside
    /// an agent access token must carry the SAME `PrincipalKind::Agent`,
    /// not `Unspecified`. If the refresh claims silently dropped the
    /// principal, an agent's credential would decay to an unknown
    /// principal on every renewal — invisible until the next author is
    /// minted from it.
    #[test]
    fn refresh_preserves_agent_principal() {
        let auth = AuthManager::new(AuthConfig::default(), "test-secret").unwrap();
        let principal = PrincipalKind::Agent {
            model: "claude-opus-5".to_string(),
        };

        let session_token = auth
            .create_token(
                "agent-refresh-user",
                None,
                vec!["agent".to_string()],
                principal.clone(),
            )
            .unwrap();

        let refresh_token = session_token
            .refresh_token
            .expect("create_token must always mint a refresh token");

        // Verified through the refresh path, which is now the only path
        // that accepts a refresh token at all.
        let refresh_claims = auth
            .verify_refresh_token(&refresh_token)
            .expect("the freshly minted refresh token must verify");

        assert_eq!(
            refresh_claims.principal, principal,
            "the refresh token must carry the SAME Agent principal as the access token"
        );
    }
}
