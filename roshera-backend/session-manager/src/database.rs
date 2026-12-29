//! Database persistence layer for session management
//!
//! Provides PostgreSQL and SQLite support for persistent storage of sessions,
//! users, permissions, and timeline data.

use crate::auth::{ApiKey, PrincipalKind, SessionToken};
use crate::permissions::{Permission, Role, UserPermissions};

/// A persisted authorization cell that could not be decoded.
///
/// Authorization state has no honest default: there is no role that is
/// safely "less than" every other role (`Custom(_)` carries no role-derived
/// permissions at all, `Commenter` carries two, `Viewer` four — see
/// `permissions::PermissionManager::role_has_permission`), and an empty
/// denial set is not a restriction but a blanket un-deny, because
/// `check_permission` consults denials before anything else. So a row this
/// module cannot read is refused, never approximated.
#[derive(Debug, thiserror::Error)]
enum PermissionDecodeError {
    /// The `role` cell held a string outside the canonical alphabet.
    #[error("unrecognised role string in the persisted `role` cell: {0:?}")]
    UnknownRole(String),

    /// A permission-list cell held a string outside the canonical alphabet.
    #[error("unrecognised permission string {permission:?} in the persisted `{field}` cell")]
    UnknownPermission {
        /// Name of the column the string came from.
        field: &'static str,
        /// The string that is not a `Permission`.
        permission: String,
    },

    /// A JSON permission-list cell did not decode as a set of permissions.
    #[error("malformed `{field}` cell: {reason}")]
    MalformedPermissionCell {
        /// Name of the column that failed to decode.
        field: &'static str,
        /// The underlying serde failure.
        reason: String,
    },

    /// A column could not be read out of the row at all.
    #[error("unreadable `{field}` cell: {reason}")]
    UnreadableCell {
        /// Name of the column that could not be read.
        field: &'static str,
        /// The underlying sqlx decode failure.
        reason: String,
    },
}

impl From<PermissionDecodeError> for SessionError {
    fn from(err: PermissionDecodeError) -> Self {
        SessionError::PersistenceError {
            reason: format!("Failed to decode persisted permissions: {}", err),
        }
    }
}

/// Parse a role string (the Debug representation of `Role`) back into the enum.
///
/// An unrecognised string is a typed decode error
/// ([`PermissionDecodeError::UnknownRole`]) that every caller propagates — it
/// is NEVER silently mapped to a role. There is no fail-closed default to map
/// it to: `Viewer` is not the floor of this lattice (`Commenter` grants two
/// permissions and `Custom(_)` none, both strictly fewer than `Viewer`'s
/// four), so substituting `Viewer` for an unreadable cell ESCALATES the
/// principal on reload. A malformed `Custom(<n>)` discriminant is an error for
/// the same reason.
fn role_from_str(s: &str) -> Result<Role, PermissionDecodeError> {
    Ok(match s {
        "Owner" => Role::Owner,
        "Editor" => Role::Editor,
        "Viewer" => Role::Viewer,
        "Commenter" => Role::Commenter,
        // Custom(u32) is encoded by Debug as "Custom(<n>)" — recognise that
        // shape and recover the discriminant.
        other => {
            let discriminant = other
                .strip_prefix("Custom(")
                .and_then(|rest| rest.strip_suffix(")"))
                .and_then(|rest| rest.parse::<u32>().ok())
                .ok_or_else(|| PermissionDecodeError::UnknownRole(other.to_string()))?;
            Role::Custom(discriminant)
        }
    })
}

/// Parse a permission string (the canonical PascalCase wire form) back
/// into the enum, returning `None` for anything outside that alphabet.
///
/// A thin wrapper over [`Permission::from_str`] — the single canonical codec —
/// so this module never carries its own copy of the variant list to drift out
/// of sync with it. What a caller does with the `None` is the caller's policy,
/// and the two policies in this module are deliberately different:
/// [`decode_permission_strings`] turns it into a typed error (used for
/// `denied_permissions`, where dropping an element GRANTS what was denied),
/// while the `explicit_permissions` readers still `filter_map` it away
/// (dropping a grant only ever removes access).
fn permission_from_str(s: &str) -> Option<Permission> {
    Permission::from_str(s)
}

/// Decode a `TEXT[]` permission cell (the PostgreSQL encoding) into the set.
///
/// Every element must be in the canonical alphabet; an unknown string is a
/// typed error rather than a dropped element. Used for `denied_permissions`,
/// where a dropped element is a silently lifted denial.
fn decode_permission_strings<S: AsRef<str>>(
    field: &'static str,
    cells: &[S],
) -> Result<std::collections::HashSet<Permission>, PermissionDecodeError> {
    cells
        .iter()
        .map(|s| {
            permission_from_str(s.as_ref()).ok_or_else(|| {
                PermissionDecodeError::UnknownPermission {
                    field,
                    permission: s.as_ref().to_string(),
                }
            })
        })
        .collect()
}

/// Read one column out of a `permissions` row, on either backend.
///
/// `sqlx::Row::get` PANICS on a cell it cannot decode — that is its documented
/// contract, and it unwinds inside the library before any decoder in this
/// module runs, so a single corrupt cell kills the request rather than
/// returning a refusal. The workspace denies panics in production code and a
/// hidden library panic is the same defect, so every cell in the permission
/// readers goes through `try_get` and an unreadable one becomes a typed error
/// naming the column.
///
/// Generic over the row type on purpose: `PostgresDatabase` and
/// `SqliteDatabase` implement the SAME `DatabasePersistence` methods, so they
/// must not have different panic contracts for them. One helper means the two
/// impls cannot drift apart on this again.
fn row_cell<'r, R, T>(row: &'r R, field: &'static str) -> Result<T, PermissionDecodeError>
where
    R: Row,
    T: sqlx::Decode<'r, <R as Row>::Database> + sqlx::Type<<R as Row>::Database>,
    &'static str: sqlx::ColumnIndex<R>,
{
    row.try_get(field)
        .map_err(|e| PermissionDecodeError::UnreadableCell {
            field,
            reason: e.to_string(),
        })
}

/// Decode a JSON permission cell (the SQLite encoding) into the set.
///
/// A cell that does not deserialize as a set of `Permission` is a typed error,
/// never an empty set — an empty `denied_permissions` set is not the
/// conservative reading of an unreadable cell, it is "nothing is denied".
fn decode_permission_json(
    field: &'static str,
    cell: serde_json::Value,
) -> Result<std::collections::HashSet<Permission>, PermissionDecodeError> {
    serde_json::from_value(cell).map_err(|e| PermissionDecodeError::MalformedPermissionCell {
        field,
        reason: e.to_string(),
    })
}

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json;
use sha2::Digest;
use shared_types::{CADObject, GeometryId, SessionError, SessionState};
use sqlx::{
    migrate::MigrateDatabase,
    postgres::{PgPool, PgPoolOptions},
    sqlite::{SqlitePool, SqlitePoolOptions},
    Row,
};
use std::sync::Arc;
use tracing::info;
use uuid::Uuid;

/// Converts a Unix timestamp (seconds since epoch) to a `DateTime<Utc>`.
///
/// Returns the UNIX epoch if `seconds` falls outside the representable range
/// (approximately year -262,144 to +262,143). This keeps database binding
/// sites infallible for audit-only fields without hiding configuration bugs,
/// which would still be visible as a 1970-01-01 row rather than a panic.
fn timestamp_to_datetime(seconds: i64) -> DateTime<Utc> {
    // `DateTime::<Utc>::default()` IS the UNIX epoch, so the fallback needs no
    // fallible construction at all.
    DateTime::<Utc>::from_timestamp(seconds, 0).unwrap_or_default()
}

/// Database backend type
#[derive(Debug, Clone, Copy)]
pub enum DatabaseType {
    /// PostgreSQL database
    PostgreSQL,
    /// SQLite database
    SQLite,
}

/// Database configuration
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// Database type
    pub db_type: DatabaseType,
    /// Connection URL
    pub url: String,
    /// Maximum connections
    pub max_connections: u32,
    /// Connection timeout in seconds
    pub connect_timeout: u64,
    /// Enable migrations
    pub run_migrations: bool,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            db_type: DatabaseType::SQLite,
            url: "sqlite://roshera.db".to_string(),
            max_connections: 10,
            connect_timeout: 30,
            run_migrations: true,
        }
    }
}

/// Database persistence trait
#[async_trait]
pub trait DatabasePersistence: Send + Sync {
    // Session operations
    async fn save_session(&self, session: &SessionState) -> Result<(), SessionError>;
    async fn load_session(&self, session_id: &str) -> Result<SessionState, SessionError>;
    async fn delete_session(&self, session_id: &str) -> Result<(), SessionError>;
    async fn list_sessions(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<SessionMetadata>, SessionError>;

    // Object operations
    async fn save_object(&self, session_id: &str, object: &CADObject) -> Result<(), SessionError>;
    async fn load_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<CADObject, SessionError>;
    async fn delete_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<(), SessionError>;
    async fn list_objects(&self, session_id: &str) -> Result<Vec<ObjectMetadata>, SessionError>;

    // User operations
    async fn save_user(&self, user: &UserData) -> Result<(), SessionError>;
    async fn load_user(&self, user_id: &str) -> Result<UserData, SessionError>;
    async fn load_user_by_email(&self, email: &str) -> Result<UserData, SessionError>;
    /// Whether anybody has an account here.
    async fn has_users(&self) -> Result<bool, SessionError>;
    async fn update_user(&self, user: &UserData) -> Result<(), SessionError>;

    // Permission operations
    async fn save_permissions(
        &self,
        session_id: &str,
        permissions: &UserPermissions,
    ) -> Result<(), SessionError>;
    async fn load_permissions(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<UserPermissions, SessionError>;
    async fn list_permissions(
        &self,
        session_id: &str,
    ) -> Result<Vec<UserPermissions>, SessionError>;

    // Auth operations
    async fn save_token(&self, token: &SessionToken) -> Result<(), SessionError>;
    async fn load_token(&self, token_id: &str) -> Result<SessionToken, SessionError>;
    async fn delete_token(&self, token_id: &str) -> Result<(), SessionError>;
    async fn save_api_key(&self, api_key: &ApiKey) -> Result<(), SessionError>;
    async fn load_api_key(&self, key_id: &str) -> Result<ApiKey, SessionError>;
    async fn delete_api_key(&self, key_id: &str) -> Result<(), SessionError>;
    /// Load every persisted API key, ordered by `created_at` ASC for a
    /// deterministic restore. This is the auth boot-restore read path
    /// (Slice 3): [`crate::auth::AuthManager::load_persisted_api_keys`]
    /// rehydrates the in-memory key set from it on startup. The mapping is
    /// FAITHFUL to every field — in particular `active`, so a revoked key
    /// stays revoked across a restart rather than silently reviving.
    async fn load_all_api_keys(&self) -> Result<Vec<ApiKey>, SessionError>;

    /// Durable token revocation (Task 72): record every revocation in
    /// `revocations` in ONE transaction, each as insert-if-absent on `jti`.
    ///
    /// Returns one flag per input record, in order: `true` when THIS call
    /// wrote the row, `false` when that `jti` was already on file (the
    /// existing row is left exactly as it was). That flag is how two server
    /// instances sharing a database agree on which of them spent a refresh
    /// token: the primary key admits exactly one writer.
    ///
    /// All or nothing: on `Err` none of this call's rows is stored, so a
    /// logout that revokes an access token and its refresh token together
    /// can never land half-done.
    async fn record_token_revocations(
        &self,
        revocations: &[RevokedTokenRecord],
    ) -> Result<Vec<bool>, SessionError>;
    /// Every recorded revocation whose `expires_at_ms` is strictly after
    /// `now_ms` — the boot-restore read path
    /// ([`crate::auth::AuthManager::load_persisted_revocations`]).
    async fn load_token_revocations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<RevokedTokenRecord>, SessionError>;
    /// Delete every revocation whose `expires_at_ms` is at or before
    /// `now_ms` (its credential can no longer verify on its own); returns
    /// the number of rows deleted.
    async fn prune_token_revocations(&self, now_ms: i64) -> Result<u64, SessionError>;

    /// Append one entry to a document's audit log. Insert only: answers
    /// `false`, leaving the stored entry exactly as it was, when that
    /// `(document_id, seq)` is already taken. There is deliberately no update
    /// or delete: the audit log outlives undo, truncate and clear.
    async fn append_audit_entry(&self, entry: &AuditEntryRecord) -> Result<bool, SessionError>;
    /// Every audit entry of a document, by `seq` ascending.
    async fn load_audit_entries(
        &self,
        document_id: &str,
    ) -> Result<Vec<AuditEntryRecord>, SessionError>;

    // Timeline operations
    async fn save_timeline_event(
        &self,
        session_id: &str,
        event: &TimelineEventData,
    ) -> Result<(), SessionError>;
    async fn load_timeline_events(
        &self,
        session_id: &str,
        start: i64,
        end: i64,
    ) -> Result<Vec<TimelineEventData>, SessionError>;
    async fn get_event_count(&self, session_id: &str) -> Result<i64, SessionError>;
    /// Load the entire persisted event log for a document, ordered by
    /// `sequence_number` ASC (the stable replay order — never `timestamp`).
    /// This is the durability boot-replay read path.
    async fn load_all_timeline_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<TimelineEventData>, SessionError>;

    // Durability: branch metadata (fork points) so non-`main` branches survive
    // a restart. `timeline_events.branch_id` already remembers which branch an
    // event belongs to; these persist the branch RECORD itself.
    async fn save_branch(&self, branch: &BranchRecord) -> Result<(), SessionError>;
    async fn load_branches(&self, session_id: &str) -> Result<Vec<BranchRecord>, SessionError>;

    /// Durability: a new operation discarded a redo tail (operations that
    /// were undone and could still be redone). In ONE transaction: delete the
    /// `timeline_events` rows of document `session_id` at `purged_sequences`
    /// (events no branch history references any more), upsert every record
    /// in `branches` exactly as [`save_branch`](Self::save_branch) does (the
    /// branch records that now say what their histories lost), and insert
    /// `event` — the operation that discarded the tail — exactly as
    /// [`save_timeline_event`](Self::save_timeline_event) does, under
    /// `session_id`. All of it lands or none of it does: on `Err` the store
    /// still holds the document as it was before the operation.
    async fn discard_redo_tail(
        &self,
        session_id: &str,
        purged_sequences: &[i64],
        branches: &[BranchRecord],
        event: &TimelineEventData,
    ) -> Result<(), SessionError>;

    // Durability: named checkpoints (declared design intents). The event log
    // survived a restart while the checkpoints labelling it did not — the
    // named-intent layer was the LEAST durable part of an event-sourced
    // system, which is backwards. Upsert on (session_id, checkpoint_id) so a
    // re-persist of the same checkpoint is idempotent.
    async fn save_checkpoint(&self, checkpoint: &CheckpointRecord) -> Result<(), SessionError>;
    /// Every persisted checkpoint for a document, oldest first (by rowid /
    /// insertion via the `created_at` column) — the boot-restore read path.
    async fn load_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<CheckpointRecord>, SessionError>;

    // Blackboard notebooks: the reasoning record the Blackboard panel exists
    // to keep. One row per (document, scope) holding the notebook's full
    // state (lines + event log + id counter) as an opaque JSON blob — the
    // write-through worker upserts the latest snapshot, boot hydration reads
    // them all back. Whole-row upsert keeps ordering trivially correct: the
    // last write for a scope IS the notebook.
    async fn save_blackboard_notebook(&self, notebook: &NotebookRecord)
        -> Result<(), SessionError>;
    /// Every persisted notebook for a document — the boot-hydration read path.
    async fn load_blackboard_notebooks(
        &self,
        session_id: &str,
    ) -> Result<Vec<NotebookRecord>, SessionError>;

    // Documents: the registry of scoping keys under which timeline events
    // and branch records are persisted (task "Roshera has no New"). A
    // document's actual data (its `timeline_events` / `durable_branches`
    // rows) is keyed by `DocumentRecord.id` exactly as `session_id` already
    // is — this registry is only the human-facing catalog (id, name,
    // created_at) so `GET /api/documents` has something to list. Upsert on
    // conflict so re-registering the default document at boot is idempotent.
    async fn save_document(&self, document: &DocumentRecord) -> Result<(), SessionError>;
    /// All registered documents, oldest first.
    async fn load_documents(&self) -> Result<Vec<DocumentRecord>, SessionError>;
    /// Delete a document's registry row AND every row scoped under its id
    /// (`timeline_events`, `durable_branches`) in ONE transaction — the
    /// registry row and its data are removed together, or neither is; a
    /// document that lists but cannot open (or vice versa) is worse than
    /// one that stays. This is the unconditional data-layer primitive —
    /// the active/last/default refusals live at the HTTP handler, not
    /// here, so this method has no opinion about which document it is
    /// asked to delete.
    async fn delete_document(&self, id: &str) -> Result<(), SessionError>;
    /// Remember which document the server has open, so a restart reopens it
    /// (as CAD tools do) instead of falling back to the fixed default --
    /// which moved everyone, and every connected agent, to a different
    /// document after each restart.
    async fn save_open_document(&self, id: &str) -> Result<(), SessionError>;
    /// The document the server last had open; `None` when none was recorded
    /// (a database from before this was kept).
    async fn load_open_document(&self) -> Result<Option<String>, SessionError>;
    // Import blobs: the exact bytes of every file imported into a document,
    // content-addressed by their sha256 (lowercase hex). An import is recorded
    // in the timeline as a step that NAMES its blob; replaying the step
    // re-runs the import from these bytes, so the parts come back exactly.
    // Keyed by (document, sha256): a document's blobs are removed with it by
    // `delete_document`. Saving the same (document, sha256) twice is a no-op —
    // content addressing makes the two byte strings identical.
    async fn save_import_blob(&self, blob: &ImportBlobRecord) -> Result<(), SessionError>;
    /// The stored blob `sha256` of document `session_id`, or `None` when that
    /// document holds no such blob. The caller re-verifies the digest.
    async fn load_import_blob(
        &self,
        session_id: &str,
        sha256: &str,
    ) -> Result<Option<ImportBlobRecord>, SessionError>;
}

/// The exact bytes of one imported file, stored with the document it was
/// imported into (see [`DatabasePersistence::save_import_blob`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportBlobRecord {
    pub session_id: String,
    /// Lowercase-hex sha256 of `bytes` — the address the timeline names.
    pub sha256: String,
    pub bytes: Vec<u8>,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
}

/// Session metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub created_at: DateTime<Utc>,
    pub modified_at: DateTime<Utc>,
    pub object_count: i32,
    pub user_count: i32,
    pub is_public: bool,
}

/// Object metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectMetadata {
    pub id: GeometryId,
    pub name: Option<String>,
    pub object_type: String,
    pub created_at: DateTime<Utc>,
    pub modified_at: DateTime<Utc>,
    pub created_by: String,
    pub locked_by: Option<String>,
}

/// User data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserData {
    pub id: String,
    pub email: String,
    pub name: String,
    pub password_hash: String,
    pub created_at: DateTime<Utc>,
    pub last_login: Option<DateTime<Utc>>,
    pub is_active: bool,
    pub is_verified: bool,
    pub profile: serde_json::Value,
}

/// Timeline event data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEventData {
    pub id: String,
    pub session_id: String,
    pub event_type: String,
    pub user_id: String,
    pub timestamp: DateTime<Utc>,
    pub data: serde_json::Value,
    pub branch_id: Option<String>,
    /// Monotonic, stable ordering key inside a document (the timeline's burned
    /// `sequence_number`). Durability replay orders by THIS, never by
    /// `timestamp` — two events created inside the same millisecond would
    /// otherwise replay out of order and rebuild the wrong model.
    pub sequence_number: i64,
}

/// A persisted branch record — the branch metadata (fork point, parent, name,
/// lifecycle state) durability needs to recreate a non-`main` branch on boot.
/// The full [`timeline_engine::Branch`] is not serialized; the fields here are
/// exactly what a boot-time `rehydrate_branch` reconstructs, plus an opaque
/// `data` blob for forward-compatible extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchRecord {
    pub session_id: String,
    pub branch_id: String,
    pub parent_branch_id: Option<String>,
    pub fork_sequence: i64,
    pub name: String,
    pub data: serde_json::Value,
}

/// A persisted named checkpoint (declared design intent). The full
/// `timeline_engine::Checkpoint` is stored losslessly in `data` (this crate
/// does not depend on timeline-engine, so the blob stays opaque here, exactly
/// as `BranchRecord.data` does); the scalar columns are for scoping
/// (`session_id`), identity (`checkpoint_id`), and reporting (`branch_id`,
/// `created_at`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub session_id: String,
    pub checkpoint_id: String,
    pub branch_id: String,
    /// Milliseconds since the Unix epoch — restore ordering only; the
    /// authoritative timestamp lives inside `data`.
    pub created_at: i64,
    pub data: serde_json::Value,
}

/// A persisted Blackboard notebook: one (document, scope) pair's full state —
/// ordered lines, append-only event log, and the id counter — as an opaque
/// JSON blob owned by the api-server's `blackboard` module. `scope_key` is
/// the scope's canonical string (`document` / `part:<solid_id>` /
/// `assembly:<uuid>`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotebookRecord {
    pub session_id: String,
    pub scope_key: String,
    /// Milliseconds since the Unix epoch of the last write.
    pub updated_at: i64,
    pub data: serde_json::Value,
}

/// A registered document — the human-facing catalog entry for a scoping key
/// (`id`) under which `timeline_events` / `durable_branches` rows live. `id`
/// is opaque to the schema (it is just the `session_id` column value every
/// other durability table already keys on); this table exists solely so
/// "New" has something to create and "Open" has something to list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentRecord {
    pub id: String,
    pub name: String,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    /// Display string for the creating principal (human username, agent id,
    /// or `"system"` for the pre-durability document self-healed into the
    /// registry at boot). Not parsed back into an `Author` — provenance for
    /// the document's actual events lives in the events themselves.
    pub created_by: String,
}

/// One durable token revocation — a row of `revoked_tokens` (Task 72).
///
/// Both timestamps are milliseconds since the Unix epoch, stored as a plain
/// 64-bit integer in BOTH backends, so SQLite and PostgreSQL cannot disagree
/// about how a time is encoded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokedTokenRecord {
    /// `jti` of the revoked credential (an access or a refresh token).
    pub jti: String,
    /// When it was revoked.
    pub revoked_at_ms: i64,
    /// When the row may be forgotten: no earlier than the moment the revoked
    /// credential stops verifying on its own `exp`. Until then, forgetting
    /// the row would bring the credential back to life.
    pub expires_at_ms: i64,
}

/// Decode a `revoked_tokens` row. Generic over the backend so SQLite and
/// PostgreSQL read the row through ONE mapping; an unreadable cell is a typed
/// error, never a default — a revocation read back as something else is a
/// revocation lost.
fn row_to_revoked_token<R>(row: &R) -> Result<RevokedTokenRecord, SessionError>
where
    R: Row,
    for<'r> String: sqlx::Decode<'r, <R as Row>::Database>,
    String: sqlx::Type<<R as Row>::Database>,
    for<'r> i64: sqlx::Decode<'r, <R as Row>::Database>,
    i64: sqlx::Type<<R as Row>::Database>,
    &'static str: sqlx::ColumnIndex<R>,
{
    let unreadable = |field: &str, e: sqlx::Error| SessionError::PersistenceError {
        reason: format!("Failed to decode revoked_tokens.{field}: {e}"),
    };
    Ok(RevokedTokenRecord {
        jti: row.try_get("jti").map_err(|e| unreadable("jti", e))?,
        revoked_at_ms: row
            .try_get("revoked_at")
            .map_err(|e| unreadable("revoked_at", e))?,
        expires_at_ms: row
            .try_get("expires_at")
            .map_err(|e| unreadable("expires_at", e))?,
    })
}

/// The `revoked_tokens` table, identical in both backends: `jti` is the
/// primary key, which is what makes insert-if-absent an atomic "was this
/// token already revoked?" across every instance sharing the database.
const CREATE_REVOKED_TOKENS_TABLE: &str = concat!(
    "CREATE TABLE IF NOT EXISTS revoked_tokens (",
    "jti VARCHAR(255) PRIMARY KEY, ",
    "revoked_at BIGINT NOT NULL, ",
    "expires_at BIGINT NOT NULL",
    ")"
);

/// Index for the boot-time prune and load, both of which filter on expiry.
const CREATE_REVOKED_TOKENS_EXPIRES_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS idx_revoked_tokens_expires ON revoked_tokens(expires_at)";

/// One entry of a document's audit log -- a row of `audit_log`.
///
/// The audit log holds who asked, who decided and what a person's approval
/// let through: approval requests, grants, refusals, uses, policy refusals
/// and waivers. It is kept apart from the design history on purpose: undo,
/// truncate and clear rewrite the design history, and must never rewrite
/// this. Rows are only ever inserted; there is no update or delete.
///
/// Each entry is chained to the one before it: `hash` is the SHA-256 of
/// `prev_hash` and the entry's own fields, so a changed or missing entry
/// breaks every hash after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntryRecord {
    /// The document the entry belongs to (the `session_id` scoping key the
    /// design history persists under).
    pub document_id: String,
    /// Position in the document's log, from 0, with no gaps.
    pub seq: i64,
    /// When it was recorded, in milliseconds since the Unix epoch.
    pub at_ms: i64,
    /// The entry kind, e.g. `approval.granted` or `policy.denied`.
    pub kind: String,
    /// The entry's parameters, as the JSON text that was hashed.
    pub payload: String,
    /// The previous entry's `hash`; 64 zeros for the first entry.
    pub prev_hash: String,
    /// This entry's hash, lowercase hex.
    pub hash: String,
}

/// Decode an `audit_log` row through ONE mapping for both backends; an
/// unreadable cell is a typed error, never a default.
fn row_to_audit_entry<R>(row: &R) -> Result<AuditEntryRecord, SessionError>
where
    R: Row,
    for<'r> String: sqlx::Decode<'r, <R as Row>::Database>,
    String: sqlx::Type<<R as Row>::Database>,
    for<'r> i64: sqlx::Decode<'r, <R as Row>::Database>,
    i64: sqlx::Type<<R as Row>::Database>,
    &'static str: sqlx::ColumnIndex<R>,
{
    let unreadable = |field: &str, e: sqlx::Error| SessionError::PersistenceError {
        reason: format!("Failed to decode audit_log.{field}: {e}"),
    };
    Ok(AuditEntryRecord {
        document_id: row
            .try_get("document_id")
            .map_err(|e| unreadable("document_id", e))?,
        seq: row.try_get("seq").map_err(|e| unreadable("seq", e))?,
        at_ms: row.try_get("at_ms").map_err(|e| unreadable("at_ms", e))?,
        kind: row.try_get("kind").map_err(|e| unreadable("kind", e))?,
        payload: row
            .try_get("payload")
            .map_err(|e| unreadable("payload", e))?,
        prev_hash: row
            .try_get("prev_hash")
            .map_err(|e| unreadable("prev_hash", e))?,
        hash: row.try_get("hash").map_err(|e| unreadable("hash", e))?,
    })
}

/// The `audit_log` table, identical in both backends. `(document_id, seq)` is
/// the primary key, so two writers can never both take one position of a
/// document's log: the second insert is refused, not merged.
const CREATE_AUDIT_LOG_TABLE: &str = concat!(
    "CREATE TABLE IF NOT EXISTS audit_log (",
    "document_id VARCHAR(255) NOT NULL, ",
    "seq BIGINT NOT NULL, ",
    "at_ms BIGINT NOT NULL, ",
    "kind VARCHAR(255) NOT NULL, ",
    "payload TEXT NOT NULL, ",
    "prev_hash VARCHAR(64) NOT NULL, ",
    "hash VARCHAR(64) NOT NULL, ",
    "PRIMARY KEY (document_id, seq)",
    ")"
);

/// PostgreSQL implementation
pub struct PostgresDatabase {
    pool: PgPool,
}

impl PostgresDatabase {
    pub async fn new(config: &DatabaseConfig) -> Result<Self, SessionError> {
        // Create database if it doesn't exist
        if !sqlx::Postgres::database_exists(&config.url)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to check database existence: {}", e),
            })?
        {
            sqlx::Postgres::create_database(&config.url)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to create database: {}", e),
                })?;
        }

        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections)
            .acquire_timeout(std::time::Duration::from_secs(config.connect_timeout))
            .connect(&config.url)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to connect to PostgreSQL: {}", e),
            })?;

        let db = Self { pool };

        if config.run_migrations {
            db.run_migrations().await?;
        }

        Ok(db)
    }

    async fn run_migrations(&self) -> Result<(), SessionError> {
        // Create users table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS users (
                id VARCHAR(255) PRIMARY KEY,
                email VARCHAR(255) UNIQUE NOT NULL,
                name VARCHAR(255) NOT NULL,
                password_hash TEXT NOT NULL,
                created_at TIMESTAMPTZ NOT NULL,
                last_login TIMESTAMPTZ,
                is_active BOOLEAN NOT NULL DEFAULT true,
                is_verified BOOLEAN NOT NULL DEFAULT false,
                profile JSONB NOT NULL DEFAULT '{}'::jsonb
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create users table: {}", e),
        })?;

        // Create sessions table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS sessions (
                id VARCHAR(255) PRIMARY KEY,
                name VARCHAR(255) NOT NULL,
                owner VARCHAR(255) NOT NULL REFERENCES users(id),
                created_at TIMESTAMPTZ NOT NULL,
                modified_at TIMESTAMPTZ NOT NULL,
                is_public BOOLEAN NOT NULL DEFAULT false,
                settings JSONB NOT NULL DEFAULT '{}'::jsonb,
                metadata JSONB NOT NULL DEFAULT '{}'::jsonb
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create sessions table: {}", e),
        })?;

        // Create objects table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS objects (
                id VARCHAR(255) NOT NULL,
                session_id VARCHAR(255) NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                name VARCHAR(255),
                object_type VARCHAR(50) NOT NULL,
                data JSONB NOT NULL,
                created_at TIMESTAMPTZ NOT NULL,
                modified_at TIMESTAMPTZ NOT NULL,
                created_by VARCHAR(255) NOT NULL REFERENCES users(id),
                locked_by VARCHAR(255) REFERENCES users(id),
                PRIMARY KEY (id, session_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create objects table: {}", e),
        })?;

        // Create permissions table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS permissions (
                session_id VARCHAR(255) NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                user_id VARCHAR(255) NOT NULL REFERENCES users(id),
                role VARCHAR(50) NOT NULL,
                explicit_permissions TEXT[],
                denied_permissions TEXT[],
                updated_at TIMESTAMPTZ NOT NULL,
                granted_by VARCHAR(255) NOT NULL REFERENCES users(id),
                PRIMARY KEY (session_id, user_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create permissions table: {}", e),
        })?;

        // Create tokens table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS tokens (
                id VARCHAR(255) PRIMARY KEY,
                user_id VARCHAR(255) NOT NULL REFERENCES users(id),
                token_hash VARCHAR(255) NOT NULL,
                refresh_token_hash VARCHAR(255),
                created_at TIMESTAMPTZ NOT NULL,
                expires_at TIMESTAMPTZ NOT NULL,
                last_activity TIMESTAMPTZ NOT NULL,
                ip_address VARCHAR(45),
                user_agent TEXT
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create tokens table: {}", e),
        })?;

        // Create api_keys table.
        //
        // Durability/auth note (Slice 3, task #42): this table is intentionally
        // FK-FREE on `user_id`. The pre-Slice-3 schema declared
        // `user_id ... REFERENCES users(id)`, which made it impossible to
        // persist an API key unless a matching `users` row existed first — but
        // Roshera's primary client is an AGENT authenticating by API key, not a
        // registered human user, so an agent key legitimately has no `users`
        // row. This mirrors exactly the FK removal the durability work applied
        // to `timeline_events` for the same reason. `user_id` remains an
        // attribution/index column; referential integrity for keys is not
        // enforced at the database layer.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS api_keys (
                id VARCHAR(255) PRIMARY KEY,
                name VARCHAR(255) NOT NULL,
                key_hash VARCHAR(255) NOT NULL,
                prefix VARCHAR(20) NOT NULL,
                user_id VARCHAR(255) NOT NULL,
                permissions TEXT[],
                rate_limit JSONB,
                created_at TIMESTAMPTZ NOT NULL,
                last_used TIMESTAMPTZ,
                expires_at TIMESTAMPTZ,
                active BOOLEAN NOT NULL DEFAULT true,
                principal TEXT
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create api_keys table: {}", e),
        })?;

        // Idempotent migration for a pre-Slice-3 silo whose api_keys table was
        // created with the blocking `user_id` foreign key: drop it so agent
        // keys (no `users` row) can be persisted. Default-named and
        // `IF EXISTS`, so this is a no-op on a freshly-created FK-free table.
        sqlx::query("ALTER TABLE api_keys DROP CONSTRAINT IF EXISTS api_keys_user_id_fkey")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to drop api_keys user_id FK: {}", e),
            })?;

        // AUTHORSHIP-A2: idempotent migration for a pre-existing silo whose
        // api_keys table predates the `principal` claim. Nullable TEXT
        // (not a NOT NULL default) so a row written before this column
        // existed reads back `NULL` → `PrincipalKind::Unspecified` in
        // `row_to_api_key_pg`, never a fabricated `Human` default.
        sqlx::query("ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS principal TEXT")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to add api_keys.principal column: {}", e),
            })?;

        // Create timeline_events table (without INDEX inside CREATE TABLE).
        //
        // Durability note: the event log is the persisted source of truth, so
        // this table is intentionally FK-FREE. The pre-durability schema
        // referenced `sessions(id)` and `users(id)`; those FKs made it
        // impossible to persist a kernel event unless a matching session AND
        // user row existed first — but the live geometry recording path
        // (`Author::System` onto branch `main`) opens neither. Removing the FKs
        // lets an event be written the instant the kernel emits it. The
        // `sequence_number` column is the stable replay-ordering key.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS timeline_events (
                id VARCHAR(255) PRIMARY KEY,
                session_id VARCHAR(255) NOT NULL,
                event_type VARCHAR(255) NOT NULL,
                user_id VARCHAR(255) NOT NULL,
                timestamp TIMESTAMPTZ NOT NULL,
                data JSONB NOT NULL,
                branch_id VARCHAR(255),
                sequence_number BIGINT NOT NULL DEFAULT 0
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create timeline_events table: {}", e),
        })?;

        // Idempotent migrations for a database created by a PRE-durability
        // build (the live silo already ran the old CREATE TABLE): add the
        // ordering column and drop the two blocking foreign keys. All three
        // are `IF [NOT] EXISTS` / default-name based, so they are no-ops on a
        // freshly-created table and safe to run on every boot.
        for stmt in [
            "ALTER TABLE timeline_events ADD COLUMN IF NOT EXISTS sequence_number BIGINT NOT NULL DEFAULT 0",
            "ALTER TABLE timeline_events DROP CONSTRAINT IF EXISTS timeline_events_session_id_fkey",
            "ALTER TABLE timeline_events DROP CONSTRAINT IF EXISTS timeline_events_user_id_fkey",
            // Pre-durability schema declared event_type VARCHAR(50); widen it so
            // no recorded kind can overflow the column on an existing silo.
            "ALTER TABLE timeline_events ALTER COLUMN event_type TYPE VARCHAR(255)",
        ] {
            sqlx::query(stmt).execute(&self.pool).await.map_err(|e| {
                SessionError::PersistenceError {
                    reason: format!("Failed timeline_events migration ({stmt}): {}", e),
                }
            })?;
        }

        // Durability: branch metadata (fork points). Recreated on boot so
        // non-`main` branches survive a restart.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS durable_branches (
                session_id VARCHAR(255) NOT NULL,
                branch_id VARCHAR(255) NOT NULL,
                parent_branch_id VARCHAR(255),
                fork_sequence BIGINT NOT NULL DEFAULT 0,
                name VARCHAR(255) NOT NULL,
                data JSONB NOT NULL,
                PRIMARY KEY (session_id, branch_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create durable_branches table: {}", e),
        })?;

        // Durability: named checkpoints (declared design intents). Additive,
        // idempotent, destroys nothing — `IF NOT EXISTS` only.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS durable_checkpoints (
                session_id VARCHAR(255) NOT NULL,
                checkpoint_id VARCHAR(255) NOT NULL,
                branch_id VARCHAR(255) NOT NULL,
                created_at BIGINT NOT NULL DEFAULT 0,
                data JSONB NOT NULL,
                PRIMARY KEY (session_id, checkpoint_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create durable_checkpoints table: {}", e),
        })?;

        // Blackboard notebooks: one row per (document, scope), whole-notebook
        // JSON blob. Additive, idempotent, destroys nothing.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS blackboard_notebooks (
                session_id VARCHAR(255) NOT NULL,
                scope_key VARCHAR(512) NOT NULL,
                updated_at BIGINT NOT NULL DEFAULT 0,
                data JSONB NOT NULL,
                PRIMARY KEY (session_id, scope_key)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create blackboard_notebooks table: {}", e),
        })?;

        // Document registry ("Roshera has no New"): the catalog `POST
        // /api/documents` writes to and `GET /api/documents` lists. FK-free
        // like `timeline_events`, for the same reason — `id` is a bare
        // scoping key, not a row in `sessions`.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS documents (
                id VARCHAR(255) PRIMARY KEY,
                name VARCHAR(255) NOT NULL,
                created_at BIGINT NOT NULL,
                created_by VARCHAR(255) NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create documents table: {}", e),
        })?;

        // Server settings that survive a restart (the open document).
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS server_settings (
                key VARCHAR(255) PRIMARY KEY,
                value TEXT NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create server_settings table: {}", e),
        })?;
        // Import blobs: the exact bytes of each imported file, addressed by
        // sha256, scoped by document (see `save_import_blob`).
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS import_blobs (
                session_id VARCHAR(255) NOT NULL,
                sha256 VARCHAR(64) NOT NULL,
                bytes BYTEA NOT NULL,
                created_at BIGINT NOT NULL,
                PRIMARY KEY (session_id, sha256)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create import_blobs table: {}", e),
        })?;

        // Durable token revocations (Task 72) — same DDL as SQLite.
        sqlx::query(CREATE_REVOKED_TOKENS_TABLE)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create revoked_tokens table: {}", e),
            })?;
        sqlx::query(CREATE_REVOKED_TOKENS_EXPIRES_INDEX)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create revoked_tokens expiry index: {}", e),
            })?;

        // The audit log -- same DDL as SQLite.
        sqlx::query(CREATE_AUDIT_LOG_TABLE)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create audit_log table: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_timeline_session_seq ON timeline_events(session_id, sequence_number)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create timeline seq index: {}", e),
            })?;

        // Create indexes
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_timeline_session_time ON timeline_events(session_id, timestamp)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create timeline index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_objects_session ON objects(session_id)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create objects session index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_objects_created_by ON objects(created_by)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create objects created_by index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_permissions_user ON permissions(user_id)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create permissions user index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_tokens_user ON tokens(user_id)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create tokens user index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_tokens_expires ON tokens(expires_at)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create tokens expires index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create api_keys user index: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_api_keys_hash ON api_keys(key_hash)")
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create api_keys hash index: {}", e),
            })?;

        info!("PostgreSQL migrations completed");
        Ok(())
    }
}

#[async_trait]
impl DatabasePersistence for PostgresDatabase {
    async fn save_session(&self, session: &SessionState) -> Result<(), SessionError> {
        let settings_json = serde_json::to_value(&session.settings).map_err(|e| {
            SessionError::PersistenceError {
                reason: format!("Failed to serialize settings: {}", e),
            }
        })?;

        let metadata_json = serde_json::to_value(&session.metadata).map_err(|e| {
            SessionError::PersistenceError {
                reason: format!("Failed to serialize metadata: {}", e),
            }
        })?;

        sqlx::query(
            r#"
            INSERT INTO sessions (id, name, owner, created_at, modified_at, is_public, settings, metadata)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (id) DO UPDATE SET
                name = EXCLUDED.name,
                modified_at = EXCLUDED.modified_at,
                is_public = EXCLUDED.is_public,
                settings = EXCLUDED.settings,
                metadata = EXCLUDED.metadata
            "#
        )
        .bind(session.id.to_string())
        .bind(&session.name)
        .bind(&session.owner_id)
        .bind(timestamp_to_datetime(session.created_at as i64))
        .bind(timestamp_to_datetime(session.modified_at as i64))
        .bind(false) // is_public
        .bind(settings_json)
        .bind(metadata_json)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save session: {}", e),
        })?;

        Ok(())
    }

    async fn load_session(&self, session_id: &str) -> Result<SessionState, SessionError> {
        let row = sqlx::query("SELECT * FROM sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: session_id.to_string(),
            })?;

        let id: String = row.get("id");
        let name: String = row.get("name");
        let owner: String = row.get("owner");
        let created_at: DateTime<Utc> = row.get("created_at");
        let modified_at: DateTime<Utc> = row.get("modified_at");
        let settings_json: serde_json::Value = row.get("settings");
        let metadata_json: serde_json::Value = row.get("metadata");

        let settings =
            serde_json::from_value(settings_json).map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to deserialize settings: {}", e),
            })?;

        let metadata =
            serde_json::from_value(metadata_json).map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to deserialize metadata: {}", e),
            })?;

        let parsed_id = Uuid::parse_str(&id).map_err(|e| SessionError::PersistenceError {
            reason: format!("Invalid UUID stored for session {}: {}", id, e),
        })?;
        Ok(SessionState {
            id: parsed_id,
            name,
            owner_id: owner,
            objects: std::collections::HashMap::new(), // Load separately
            history: std::collections::VecDeque::new(), // Load from timeline
            history_index: 0,
            created_at: created_at.timestamp() as u64,
            modified_at: modified_at.timestamp() as u64,
            active_users: Vec::new(), // Load from permissions
            settings,
            metadata,
            sketch_planes: std::collections::HashMap::new(), // Load separately if needed
            active_sketch_plane: None,
            orientation_cube: shared_types::session::OrientationCubeState::default(),
            sketch_state: shared_types::session::SketchState::default(),
        })
    }

    async fn delete_session(&self, session_id: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM sessions WHERE id = $1")
            .bind(session_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete session: {}", e),
            })?;

        Ok(())
    }

    async fn list_sessions(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<SessionMetadata>, SessionError> {
        let query = if let Some(user_id) = user_id {
            sqlx::query(
                r#"
                SELECT s.*, 
                    COUNT(DISTINCT o.id) as object_count,
                    COUNT(DISTINCT p.user_id) as user_count
                FROM sessions s
                LEFT JOIN objects o ON o.session_id = s.id
                LEFT JOIN permissions p ON p.session_id = s.id
                WHERE s.owner = $1 OR p.user_id = $1
                GROUP BY s.id
                "#,
            )
            .bind(user_id)
        } else {
            sqlx::query(
                r#"
                SELECT s.*, 
                    COUNT(DISTINCT o.id) as object_count,
                    COUNT(DISTINCT p.user_id) as user_count
                FROM sessions s
                LEFT JOIN objects o ON o.session_id = s.id
                LEFT JOIN permissions p ON p.session_id = s.id
                GROUP BY s.id
                "#,
            )
        };

        let rows =
            query
                .fetch_all(&self.pool)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to list sessions: {}", e),
                })?;

        let sessions = rows
            .into_iter()
            .map(|row| SessionMetadata {
                id: row.get("id"),
                name: row.get("name"),
                owner: row.get("owner"),
                created_at: row.get("created_at"),
                modified_at: row.get("modified_at"),
                object_count: row.get("object_count"),
                user_count: row.get("user_count"),
                is_public: row.get("is_public"),
            })
            .collect();

        Ok(sessions)
    }

    async fn save_object(&self, session_id: &str, object: &CADObject) -> Result<(), SessionError> {
        let data = serde_json::to_value(object).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to serialize object: {}", e),
        })?;

        // The `CADObject` schema does not carry a dedicated `created_by`
        // field; producers (command_processor::create_primitive,
        // AI-driven import paths) record the originating user inside the
        // object's `metadata` map under the `"created_by"` key when that
        // identity is available. We honour that convention here so the
        // SQL column reflects the real creator when known and falls back
        // to `"system"` for objects produced by internal subsystems
        // (timeline replay, default-scene seeding) that have no human
        // attribution. The fallback is structural — adding a typed field
        // to `CADObject` is tracked separately as a public-API change.
        let created_by = object
            .metadata
            .get("created_by")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "system".to_string());

        sqlx::query(
            r#"
            INSERT INTO objects (id, session_id, name, object_type, data, created_at, modified_at, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (id, session_id) DO UPDATE SET
                name = EXCLUDED.name,
                data = EXCLUDED.data,
                modified_at = EXCLUDED.modified_at
            "#
        )
        .bind(object.id.to_string())
        .bind(session_id)
        .bind(&object.name)
        .bind("unknown") // Object type would be determined from mesh or other properties
        .bind(data)
        .bind(timestamp_to_datetime(object.created_at as i64))
        .bind(timestamp_to_datetime(object.modified_at as i64))
        .bind(created_by)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save object: {}", e),
        })?;

        Ok(())
    }

    async fn load_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<CADObject, SessionError> {
        let row = sqlx::query("SELECT data FROM objects WHERE id = $1 AND session_id = $2")
            .bind(&object_id.0)
            .bind(session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: object_id.0.to_string(),
            })?;

        let data: serde_json::Value = row.get("data");
        let object = serde_json::from_value(data).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to deserialize object: {}", e),
        })?;

        Ok(object)
    }

    async fn delete_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM objects WHERE id = $1 AND session_id = $2")
            .bind(&object_id.0)
            .bind(session_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete object: {}", e),
            })?;

        Ok(())
    }

    async fn list_objects(&self, session_id: &str) -> Result<Vec<ObjectMetadata>, SessionError> {
        let rows =
            sqlx::query("SELECT * FROM objects WHERE session_id = $1 ORDER BY created_at DESC")
                .bind(session_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to list objects: {}", e),
                })?;

        let objects = rows
            .into_iter()
            .map(|row| ObjectMetadata {
                id: GeometryId(
                    uuid::Uuid::parse_str(&row.get::<String, _>("id"))
                        .unwrap_or_else(|_| uuid::Uuid::new_v4()),
                ),
                name: row.get("name"),
                object_type: row.get("object_type"),
                created_at: row.get("created_at"),
                modified_at: row.get("modified_at"),
                created_by: row.get("created_by"),
                locked_by: row.get("locked_by"),
            })
            .collect();

        Ok(objects)
    }

    async fn save_user(&self, user: &UserData) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO users (id, email, name, password_hash, created_at, last_login, is_active, is_verified, profile)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#
        )
        .bind(&user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(user.created_at)
        .bind(user.last_login)
        .bind(user.is_active)
        .bind(user.is_verified)
        .bind(&user.profile)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save user: {}", e),
        })?;

        Ok(())
    }

    async fn load_user(&self, user_id: &str) -> Result<UserData, SessionError> {
        let row = sqlx::query("SELECT * FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: user_id.to_string(),
            })?;

        Ok(UserData {
            id: row.get("id"),
            email: row.get("email"),
            name: row.get("name"),
            password_hash: row.get("password_hash"),
            created_at: row.get("created_at"),
            last_login: row.get("last_login"),
            is_active: row.get("is_active"),
            is_verified: row.get("is_verified"),
            profile: row.get("profile"),
        })
    }

    async fn load_user_by_email(&self, email: &str) -> Result<UserData, SessionError> {
        let row = sqlx::query("SELECT * FROM users WHERE email = $1")
            .bind(email)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: email.to_string(),
            })?;

        Ok(UserData {
            id: row.get("id"),
            email: row.get("email"),
            name: row.get("name"),
            password_hash: row.get("password_hash"),
            created_at: row.get("created_at"),
            last_login: row.get("last_login"),
            is_active: row.get("is_active"),
            is_verified: row.get("is_verified"),
            profile: row.get("profile"),
        })
    }

    async fn has_users(&self) -> Result<bool, SessionError> {
        sqlx::query("SELECT id FROM users LIMIT 1")
            .fetch_optional(&self.pool)
            .await
            .map(|row| row.is_some())
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to look for accounts: {}", e),
            })
    }

    async fn update_user(&self, user: &UserData) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            UPDATE users SET
                email = $2,
                name = $3,
                password_hash = $4,
                last_login = $5,
                is_active = $6,
                is_verified = $7,
                profile = $8
            WHERE id = $1
            "#,
        )
        .bind(&user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(user.last_login)
        .bind(user.is_active)
        .bind(user.is_verified)
        .bind(&user.profile)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to update user: {}", e),
        })?;

        Ok(())
    }

    async fn save_permissions(
        &self,
        session_id: &str,
        permissions: &UserPermissions,
    ) -> Result<(), SessionError> {
        // Written via the canonical codec (`Permission::as_str`), not
        // `format!("{:?}", p)` — the reader (`permission_from_str`,
        // just above) decodes through the same codec's `from_str`, so
        // writer and reader can never drift out of sync with each other
        // the way a hand-maintained Debug-vs-match pair could.
        let explicit_perms: Vec<String> = permissions
            .explicit_permissions
            .iter()
            .map(|p| p.as_str().to_string())
            .collect();

        let denied_perms: Vec<String> = permissions
            .denied_permissions
            .iter()
            .map(|p| p.as_str().to_string())
            .collect();

        sqlx::query(
            r#"
            INSERT INTO permissions (session_id, user_id, role, explicit_permissions, denied_permissions, updated_at, granted_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT (session_id, user_id) DO UPDATE SET
                role = EXCLUDED.role,
                explicit_permissions = EXCLUDED.explicit_permissions,
                denied_permissions = EXCLUDED.denied_permissions,
                updated_at = EXCLUDED.updated_at,
                granted_by = EXCLUDED.granted_by
            "#
        )
        .bind(session_id)
        .bind(&permissions.user_id)
        .bind(format!("{:?}", permissions.role))
        .bind(explicit_perms.as_slice())
        .bind(denied_perms.as_slice())
        .bind(permissions.updated_at)
        .bind(&permissions.granted_by)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save permissions: {}", e),
        })?;

        Ok(())
    }

    async fn load_permissions(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<UserPermissions, SessionError> {
        let row = sqlx::query("SELECT * FROM permissions WHERE session_id = $1 AND user_id = $2")
            .bind(session_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: format!("{}/{}", session_id, user_id),
            })?;

        // Parse role and permission arrays back into the strongly-typed enums.
        // The on-disk encoding is whatever `format!("{:?}", ...)` produces in
        // `save_permissions` above, so the decoder here mirrors the Debug
        // representation of the enums in `permissions.rs`.
        let role_str: String = row_cell(&row, "role")?;
        let role = role_from_str(&role_str)?;

        let explicit_perms: Vec<String> = row_cell(&row, "explicit_permissions")?;
        let denied_perms: Vec<String> = row_cell(&row, "denied_permissions")?;

        let explicit_permissions = explicit_perms
            .iter()
            .filter_map(|s| permission_from_str(s))
            .collect();
        // Denials decode strictly: a dropped element here is a lifted denial,
        // and `check_permission` reads denials before anything else.
        let denied_permissions = decode_permission_strings("denied_permissions", &denied_perms)?;

        Ok(UserPermissions {
            user_id: row_cell(&row, "user_id")?,
            role,
            explicit_permissions,
            denied_permissions,
            updated_at: row_cell(&row, "updated_at")?,
            granted_by: row_cell(&row, "granted_by")?,
        })
    }

    async fn list_permissions(
        &self,
        session_id: &str,
    ) -> Result<Vec<UserPermissions>, SessionError> {
        let rows = sqlx::query("SELECT * FROM permissions WHERE session_id = $1")
            .bind(session_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to list permissions: {}", e),
            })?;

        let permissions = rows
            .into_iter()
            .map(|row| -> Result<UserPermissions, SessionError> {
                let role_str: String = row_cell(&row, "role")?;
                let role = role_from_str(&role_str)?;

                let explicit_perms: Vec<String> = row_cell(&row, "explicit_permissions")?;
                let denied_perms: Vec<String> = row_cell(&row, "denied_permissions")?;

                let explicit_permissions = explicit_perms
                    .into_iter()
                    .filter_map(|p| permission_from_str(&p))
                    .collect();

                let denied_permissions =
                    decode_permission_strings("denied_permissions", &denied_perms)?;

                Ok(UserPermissions {
                    user_id: row_cell(&row, "user_id")?,
                    role,
                    explicit_permissions,
                    denied_permissions,
                    updated_at: row_cell(&row, "updated_at")?,
                    granted_by: row_cell(&row, "granted_by")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(permissions)
    }

    async fn save_token(&self, token: &SessionToken) -> Result<(), SessionError> {
        // Hash tokens before storing
        let mut hasher = sha2::Sha256::new();
        hasher.update(token.token.as_bytes());
        let token_hash = format!("{:x}", hasher.finalize());

        let refresh_hash = token.refresh_token.as_ref().map(|rt| {
            let mut hasher = sha2::Sha256::new();
            hasher.update(rt.as_bytes());
            format!("{:x}", hasher.finalize())
        });

        sqlx::query(
            r#"
            INSERT INTO tokens (id, user_id, token_hash, refresh_token_hash, created_at, expires_at, last_activity, ip_address, user_agent)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#
        )
        .bind(&token.id)
        .bind(&token.user_id)
        .bind(token_hash)
        .bind(refresh_hash)
        .bind(token.created_at)
        .bind(token.expires_at)
        .bind(token.last_activity)
        .bind(&token.ip_address)
        .bind(&token.user_agent)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save token: {}", e),
        })?;

        Ok(())
    }

    async fn load_token(&self, token_id: &str) -> Result<SessionToken, SessionError> {
        let row = sqlx::query("SELECT * FROM tokens WHERE id = $1")
            .bind(token_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: token_id.to_string(),
            })?;

        Ok(SessionToken {
            id: row.get("id"),
            user_id: row.get("user_id"),
            token: String::new(), // We don't store the actual token
            refresh_token: None,  // We don't store the actual refresh token
            created_at: row.get("created_at"),
            expires_at: row.get("expires_at"),
            last_activity: row.get("last_activity"),
            ip_address: row.get("ip_address"),
            user_agent: row.get("user_agent"),
        })
    }

    async fn delete_token(&self, token_id: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM tokens WHERE id = $1")
            .bind(token_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete token: {}", e),
            })?;

        Ok(())
    }

    async fn save_api_key(&self, api_key: &ApiKey) -> Result<(), SessionError> {
        let permissions: Vec<String> = api_key.permissions.clone();
        let rate_limit = serde_json::to_value(&api_key.rate_limit).map_err(|e| {
            SessionError::PersistenceError {
                reason: format!("Failed to serialize rate limit: {}", e),
            }
        })?;
        // AUTHORSHIP-A2: stored as a plain JSON-string TEXT column, not
        // JSONB — this table already mixes JSONB (`rate_limit`) with a
        // TEXT column of serialized JSON here to keep the migration a
        // single additive `ADD COLUMN`, matching the design's nullable-
        // TEXT contract exactly (see `row_to_api_key_pg`'s read side).
        let principal = serde_json::to_string(&api_key.principal).map_err(|e| {
            SessionError::PersistenceError {
                reason: format!("Failed to serialize principal: {}", e),
            }
        })?;

        sqlx::query(
            r#"
            INSERT INTO api_keys (id, name, key_hash, prefix, user_id, permissions, rate_limit, created_at, last_used, expires_at, active, principal)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            ON CONFLICT (id) DO UPDATE SET
                name = EXCLUDED.name,
                key_hash = EXCLUDED.key_hash,
                prefix = EXCLUDED.prefix,
                user_id = EXCLUDED.user_id,
                permissions = EXCLUDED.permissions,
                rate_limit = EXCLUDED.rate_limit,
                created_at = EXCLUDED.created_at,
                last_used = EXCLUDED.last_used,
                expires_at = EXCLUDED.expires_at,
                active = EXCLUDED.active,
                principal = EXCLUDED.principal
            "#
        )
        .bind(&api_key.id)
        .bind(&api_key.name)
        .bind(&api_key.key_hash)
        .bind(&api_key.prefix)
        .bind(&api_key.user_id)
        .bind(permissions.as_slice())
        .bind(rate_limit)
        .bind(api_key.created_at)
        .bind(api_key.last_used)
        .bind(api_key.expires_at)
        .bind(api_key.active)
        .bind(principal)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save API key: {}", e),
        })?;

        Ok(())
    }

    async fn load_api_key(&self, key_id: &str) -> Result<ApiKey, SessionError> {
        let row = sqlx::query("SELECT * FROM api_keys WHERE id = $1")
            .bind(key_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: key_id.to_string(),
            })?;

        Ok(row_to_api_key_pg(row))
    }

    async fn delete_api_key(&self, key_id: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM api_keys WHERE id = $1")
            .bind(key_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete API key: {}", e),
            })?;

        Ok(())
    }

    async fn load_all_api_keys(&self) -> Result<Vec<ApiKey>, SessionError> {
        let rows = sqlx::query("SELECT * FROM api_keys ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load all API keys: {}", e),
            })?;

        Ok(rows.into_iter().map(row_to_api_key_pg).collect())
    }

    async fn record_token_revocations(
        &self,
        revocations: &[RevokedTokenRecord],
    ) -> Result<Vec<bool>, SessionError> {
        let fail = |stage: &str, e: sqlx::Error| SessionError::PersistenceError {
            reason: format!("Failed to record token revocations ({stage}): {e}"),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| fail("begin transaction", e))?;
        let mut written = Vec::with_capacity(revocations.len());
        for revocation in revocations {
            let result = sqlx::query(concat!(
                "INSERT INTO revoked_tokens (jti, revoked_at, expires_at) ",
                "VALUES ($1, $2, $3) ON CONFLICT (jti) DO NOTHING"
            ))
            .bind(&revocation.jti)
            .bind(revocation.revoked_at_ms)
            .bind(revocation.expires_at_ms)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("insert", e))?;
            written.push(result.rows_affected() == 1);
        }
        tx.commit().await.map_err(|e| fail("commit", e))?;
        Ok(written)
    }

    async fn load_token_revocations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<RevokedTokenRecord>, SessionError> {
        let rows = sqlx::query(concat!(
            "SELECT jti, revoked_at, expires_at FROM revoked_tokens ",
            "WHERE expires_at > $1 ORDER BY revoked_at ASC"
        ))
        .bind(now_ms)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load token revocations: {}", e),
        })?;
        rows.iter().map(row_to_revoked_token).collect()
    }

    async fn prune_token_revocations(&self, now_ms: i64) -> Result<u64, SessionError> {
        let result = sqlx::query("DELETE FROM revoked_tokens WHERE expires_at <= $1")
            .bind(now_ms)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to prune token revocations: {}", e),
            })?;
        Ok(result.rows_affected())
    }

    async fn append_audit_entry(&self, entry: &AuditEntryRecord) -> Result<bool, SessionError> {
        let result = sqlx::query(concat!(
            "INSERT INTO audit_log (document_id, seq, at_ms, kind, payload, prev_hash, hash) ",
            "VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (document_id, seq) DO NOTHING"
        ))
        .bind(&entry.document_id)
        .bind(entry.seq)
        .bind(entry.at_ms)
        .bind(&entry.kind)
        .bind(&entry.payload)
        .bind(&entry.prev_hash)
        .bind(&entry.hash)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to append to audit_log: {}", e),
        })?;
        Ok(result.rows_affected() == 1)
    }

    async fn load_audit_entries(
        &self,
        document_id: &str,
    ) -> Result<Vec<AuditEntryRecord>, SessionError> {
        let rows = sqlx::query(concat!(
            "SELECT document_id, seq, at_ms, kind, payload, prev_hash, hash FROM audit_log ",
            "WHERE document_id = $1 ORDER BY seq ASC"
        ))
        .bind(document_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load audit_log: {}", e),
        })?;
        rows.iter().map(row_to_audit_entry).collect()
    }

    async fn save_timeline_event(
        &self,
        session_id: &str,
        event: &TimelineEventData,
    ) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO timeline_events (id, session_id, event_type, user_id, timestamp, data, branch_id, sequence_number)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#
        )
        .bind(&event.id)
        .bind(session_id)
        .bind(&event.event_type)
        .bind(&event.user_id)
        .bind(event.timestamp)
        .bind(&event.data)
        .bind(&event.branch_id)
        .bind(event.sequence_number)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save timeline event: {}", e),
        })?;

        Ok(())
    }

    async fn load_timeline_events(
        &self,
        session_id: &str,
        start: i64,
        end: i64,
    ) -> Result<Vec<TimelineEventData>, SessionError> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM timeline_events
            WHERE session_id = $1
                AND timestamp >= $2
                AND timestamp <= $3
            ORDER BY sequence_number ASC
            "#,
        )
        .bind(session_id)
        .bind(timestamp_to_datetime(start))
        .bind(timestamp_to_datetime(end))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load timeline events: {}", e),
        })?;

        let events = rows.into_iter().map(row_to_timeline_event_pg).collect();

        Ok(events)
    }

    async fn get_event_count(&self, session_id: &str) -> Result<i64, SessionError> {
        let row =
            sqlx::query("SELECT COUNT(*) as count FROM timeline_events WHERE session_id = $1")
                .bind(session_id)
                .fetch_one(&self.pool)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to count events: {}", e),
                })?;

        Ok(row.get("count"))
    }

    async fn load_all_timeline_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<TimelineEventData>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM timeline_events WHERE session_id = $1 ORDER BY sequence_number ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load all timeline events: {}", e),
        })?;

        Ok(rows.into_iter().map(row_to_timeline_event_pg).collect())
    }

    async fn save_branch(&self, branch: &BranchRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO durable_branches (session_id, branch_id, parent_branch_id, fork_sequence, name, data)
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (session_id, branch_id) DO UPDATE
                SET parent_branch_id = EXCLUDED.parent_branch_id,
                    fork_sequence = EXCLUDED.fork_sequence,
                    name = EXCLUDED.name,
                    data = EXCLUDED.data
            "#,
        )
        .bind(&branch.session_id)
        .bind(&branch.branch_id)
        .bind(&branch.parent_branch_id)
        .bind(branch.fork_sequence)
        .bind(&branch.name)
        .bind(&branch.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save branch: {}", e),
        })?;
        Ok(())
    }

    async fn load_branches(&self, session_id: &str) -> Result<Vec<BranchRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM durable_branches WHERE session_id = $1 ORDER BY fork_sequence ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load branches: {}", e),
        })?;
        Ok(rows.into_iter().map(row_to_branch_record).collect())
    }

    async fn discard_redo_tail(
        &self,
        session_id: &str,
        purged_sequences: &[i64],
        branches: &[BranchRecord],
        event: &TimelineEventData,
    ) -> Result<(), SessionError> {
        let fail = |stage: &str, e: sqlx::Error| SessionError::PersistenceError {
            reason: format!("Failed to discard the redo tail ({stage}): {e}"),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| fail("begin transaction", e))?;
        for sequence in purged_sequences {
            sqlx::query(
                "DELETE FROM timeline_events WHERE session_id = $1 AND sequence_number = $2",
            )
            .bind(session_id)
            .bind(sequence)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("delete discarded event", e))?;
        }
        for branch in branches {
            sqlx::query(
                r#"
                INSERT INTO durable_branches (session_id, branch_id, parent_branch_id, fork_sequence, name, data)
                VALUES ($1, $2, $3, $4, $5, $6)
                ON CONFLICT (session_id, branch_id) DO UPDATE
                    SET parent_branch_id = EXCLUDED.parent_branch_id,
                        fork_sequence = EXCLUDED.fork_sequence,
                        name = EXCLUDED.name,
                        data = EXCLUDED.data
                "#,
            )
            .bind(&branch.session_id)
            .bind(&branch.branch_id)
            .bind(&branch.parent_branch_id)
            .bind(branch.fork_sequence)
            .bind(&branch.name)
            .bind(&branch.data)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("save branch", e))?;
        }
        sqlx::query(
            r#"
            INSERT INTO timeline_events (id, session_id, event_type, user_id, timestamp, data, branch_id, sequence_number)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(&event.id)
        .bind(session_id)
        .bind(&event.event_type)
        .bind(&event.user_id)
        .bind(event.timestamp)
        .bind(&event.data)
        .bind(&event.branch_id)
        .bind(event.sequence_number)
        .execute(&mut *tx)
        .await
        .map_err(|e| fail("save timeline event", e))?;
        tx.commit().await.map_err(|e| fail("commit", e))?;
        Ok(())
    }

    async fn save_checkpoint(&self, checkpoint: &CheckpointRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO durable_checkpoints (session_id, checkpoint_id, branch_id, created_at, data)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (session_id, checkpoint_id) DO UPDATE
                SET branch_id = EXCLUDED.branch_id,
                    created_at = EXCLUDED.created_at,
                    data = EXCLUDED.data
            "#,
        )
        .bind(&checkpoint.session_id)
        .bind(&checkpoint.checkpoint_id)
        .bind(&checkpoint.branch_id)
        .bind(checkpoint.created_at)
        .bind(&checkpoint.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save checkpoint: {}", e),
        })?;
        Ok(())
    }

    async fn load_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<CheckpointRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM durable_checkpoints WHERE session_id = $1 ORDER BY created_at ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load checkpoints: {}", e),
        })?;
        Ok(rows.into_iter().map(row_to_checkpoint_record_pg).collect())
    }

    async fn save_blackboard_notebook(
        &self,
        notebook: &NotebookRecord,
    ) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO blackboard_notebooks (session_id, scope_key, updated_at, data)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (session_id, scope_key) DO UPDATE
                SET updated_at = EXCLUDED.updated_at,
                    data = EXCLUDED.data
            "#,
        )
        .bind(&notebook.session_id)
        .bind(&notebook.scope_key)
        .bind(notebook.updated_at)
        .bind(&notebook.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save blackboard notebook: {}", e),
        })?;
        Ok(())
    }

    async fn load_blackboard_notebooks(
        &self,
        session_id: &str,
    ) -> Result<Vec<NotebookRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM blackboard_notebooks WHERE session_id = $1 ORDER BY scope_key ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load blackboard notebooks: {}", e),
        })?;
        Ok(rows.into_iter().map(row_to_notebook_record_pg).collect())
    }

    async fn save_document(&self, document: &DocumentRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO documents (id, name, created_at, created_by)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (id) DO UPDATE
                SET name = EXCLUDED.name
            "#,
        )
        .bind(&document.id)
        .bind(&document.name)
        .bind(document.created_at)
        .bind(&document.created_by)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save document: {}", e),
        })?;
        Ok(())
    }

    async fn load_documents(&self) -> Result<Vec<DocumentRecord>, SessionError> {
        let rows = sqlx::query("SELECT * FROM documents ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load documents: {}", e),
            })?;
        Ok(rows.into_iter().map(row_to_document_record_pg).collect())
    }

    async fn save_open_document(&self, id: &str) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO server_settings (key, value) VALUES ('open_document', $1)
            ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value
            "#,
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save the open document: {}", e),
        })?;
        Ok(())
    }

    async fn load_open_document(&self) -> Result<Option<String>, SessionError> {
        let row = sqlx::query("SELECT value FROM server_settings WHERE key = 'open_document'")
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load the open document: {}", e),
            })?;
        row.map(|r| {
            sqlx::Row::try_get::<String, _>(&r, "value").map_err(|e| {
                SessionError::PersistenceError {
                    reason: format!("Failed to read the open document: {}", e),
                }
            })
        })
        .transpose()
    }
    async fn delete_document(&self, id: &str) -> Result<(), SessionError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to begin document delete transaction: {}", e),
            })?;

        sqlx::query("DELETE FROM timeline_events WHERE session_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete timeline_events for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM durable_branches WHERE session_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete durable_branches for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM durable_checkpoints WHERE session_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete durable_checkpoints for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM blackboard_notebooks WHERE session_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete blackboard_notebooks for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM import_blobs WHERE session_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete import_blobs for document '{id}': {}", e),
            })?;

        sqlx::query("DELETE FROM documents WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete document row '{id}': {}", e),
            })?;

        tx.commit()
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to commit document delete transaction: {}", e),
            })?;
        Ok(())
    }

    async fn save_import_blob(&self, blob: &ImportBlobRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO import_blobs (session_id, sha256, bytes, created_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (session_id, sha256) DO NOTHING
            "#,
        )
        .bind(&blob.session_id)
        .bind(&blob.sha256)
        .bind(&blob.bytes)
        .bind(blob.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save import blob {}: {}", blob.sha256, e),
        })?;
        Ok(())
    }

    async fn load_import_blob(
        &self,
        session_id: &str,
        sha256: &str,
    ) -> Result<Option<ImportBlobRecord>, SessionError> {
        let row = sqlx::query(
            "SELECT session_id, sha256, bytes, created_at FROM import_blobs \
             WHERE session_id = $1 AND sha256 = $2",
        )
        .bind(session_id)
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load import blob {sha256}: {}", e),
        })?;
        row.map(|r| row_to_import_blob(&r)).transpose()
    }
}

/// Decode an `import_blobs` row. Generic over the backend, like
/// [`row_to_revoked_token`]: an unreadable cell is a typed error, never a
/// default — a blob read back as something else is an import lost.
fn row_to_import_blob<R>(row: &R) -> Result<ImportBlobRecord, SessionError>
where
    R: Row,
    for<'r> String: sqlx::Decode<'r, <R as Row>::Database>,
    String: sqlx::Type<<R as Row>::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, <R as Row>::Database>,
    Vec<u8>: sqlx::Type<<R as Row>::Database>,
    for<'r> i64: sqlx::Decode<'r, <R as Row>::Database>,
    i64: sqlx::Type<<R as Row>::Database>,
    &'static str: sqlx::ColumnIndex<R>,
{
    let unreadable = |field: &str, e: sqlx::Error| SessionError::PersistenceError {
        reason: format!("Failed to decode import_blobs.{field}: {e}"),
    };
    Ok(ImportBlobRecord {
        session_id: row
            .try_get("session_id")
            .map_err(|e| unreadable("session_id", e))?,
        sha256: row.try_get("sha256").map_err(|e| unreadable("sha256", e))?,
        bytes: row.try_get("bytes").map_err(|e| unreadable("bytes", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| unreadable("created_at", e))?,
    })
}

/// Map a `documents` row into a [`DocumentRecord`] (PostgreSQL).
fn row_to_document_record_pg(row: sqlx::postgres::PgRow) -> DocumentRecord {
    DocumentRecord {
        id: row.get("id"),
        name: row.get("name"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
    }
}

/// Map a `timeline_events` row into a [`TimelineEventData`]. Shared by the
/// range and load-all read paths so the column list stays in one place.
fn row_to_timeline_event_pg(row: sqlx::postgres::PgRow) -> TimelineEventData {
    TimelineEventData {
        id: row.get("id"),
        session_id: row.get("session_id"),
        event_type: row.get("event_type"),
        user_id: row.get("user_id"),
        timestamp: row.get("timestamp"),
        data: row.get("data"),
        branch_id: row.get("branch_id"),
        sequence_number: row.get("sequence_number"),
    }
}

/// Map an `api_keys` row into an [`ApiKey`] (PostgreSQL). Shared by the
/// single-key and load-all read paths so the column mapping stays in one
/// place and is faithful to every field (`prefix`, `rate_limit`, `active`).
fn row_to_api_key_pg(row: sqlx::postgres::PgRow) -> ApiKey {
    let permissions: Vec<String> = row.get("permissions");
    let rate_limit_json: serde_json::Value = row.get("rate_limit");
    let rate_limit = serde_json::from_value(rate_limit_json).ok();
    // AUTHORSHIP-A2: a NULL column (row written before `principal`
    // existed) or an unparseable value both map to `Unspecified` — NEVER
    // to `Human`. Defaulting an unknown principal to human would be
    // exactly the fabrication this claim exists to prevent.
    let principal = row
        .get::<Option<String>, _>("principal")
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(PrincipalKind::Unspecified);
    ApiKey {
        id: row.get("id"),
        name: row.get("name"),
        key_hash: row.get("key_hash"),
        prefix: row.get("prefix"),
        user_id: row.get("user_id"),
        permissions,
        rate_limit,
        created_at: row.get("created_at"),
        last_used: row.get("last_used"),
        expires_at: row.get("expires_at"),
        active: row.get("active"),
        principal,
    }
}

/// Map a `durable_checkpoints` row into a [`CheckpointRecord`] (PostgreSQL).
fn row_to_checkpoint_record_pg(row: sqlx::postgres::PgRow) -> CheckpointRecord {
    CheckpointRecord {
        session_id: row.get("session_id"),
        checkpoint_id: row.get("checkpoint_id"),
        branch_id: row.get("branch_id"),
        created_at: row.get("created_at"),
        data: row.get("data"),
    }
}

/// Map a `blackboard_notebooks` row into a [`NotebookRecord`] (PostgreSQL).
fn row_to_notebook_record_pg(row: sqlx::postgres::PgRow) -> NotebookRecord {
    NotebookRecord {
        session_id: row.get("session_id"),
        scope_key: row.get("scope_key"),
        updated_at: row.get("updated_at"),
        data: row.get("data"),
    }
}

/// Map a `durable_branches` row into a [`BranchRecord`].
fn row_to_branch_record(row: sqlx::postgres::PgRow) -> BranchRecord {
    BranchRecord {
        session_id: row.get("session_id"),
        branch_id: row.get("branch_id"),
        parent_branch_id: row.get("parent_branch_id"),
        fork_sequence: row.get("fork_sequence"),
        name: row.get("name"),
        data: row.get("data"),
    }
}

/// SQLite implementation (simplified version)
pub struct SqliteDatabase {
    pool: SqlitePool,
}

impl SqliteDatabase {
    pub async fn new(config: &DatabaseConfig) -> Result<Self, SessionError> {
        let pool = SqlitePoolOptions::new()
            .max_connections(config.max_connections)
            .connect(&config.url)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to connect to SQLite: {}", e),
            })?;

        let db = Self { pool };

        if config.run_migrations {
            db.run_migrations().await?;
        }

        Ok(db)
    }

    async fn run_migrations(&self) -> Result<(), SessionError> {
        // Create sessions table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                name TEXT,
                owner TEXT NOT NULL,
                created_at DATETIME NOT NULL,
                modified_at DATETIME NOT NULL,
                is_public BOOLEAN NOT NULL DEFAULT FALSE,
                data JSON NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create sessions table: {}", e),
        })?;

        // Create objects table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS objects (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                name TEXT,
                object_type TEXT NOT NULL,
                data JSON NOT NULL,
                created_at DATETIME NOT NULL,
                modified_at DATETIME NOT NULL,
                created_by TEXT NOT NULL,
                locked_by TEXT,
                FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create objects table: {}", e),
        })?;

        // Create users table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                email TEXT UNIQUE NOT NULL,
                name TEXT NOT NULL,
                password_hash TEXT NOT NULL,
                created_at DATETIME NOT NULL,
                last_login DATETIME,
                is_active BOOLEAN NOT NULL DEFAULT TRUE,
                is_verified BOOLEAN NOT NULL DEFAULT FALSE,
                profile JSON
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create users table: {}", e),
        })?;

        // Create permissions table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS permissions (
                session_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                role TEXT NOT NULL,
                explicit_permissions JSON,
                denied_permissions JSON,
                granted_by TEXT NOT NULL,
                updated_at DATETIME NOT NULL,
                PRIMARY KEY (session_id, user_id),
                FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create permissions table: {}", e),
        })?;

        // Create tokens table
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS tokens (
                id TEXT PRIMARY KEY,
                token_hash TEXT UNIQUE NOT NULL,
                user_id TEXT NOT NULL,
                refresh_hash TEXT,
                created_at DATETIME NOT NULL,
                expires_at DATETIME NOT NULL,
                last_activity DATETIME NOT NULL,
                ip_address TEXT,
                user_agent TEXT,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create tokens table: {}", e),
        })?;

        // Create api_keys table. FK-free on `user_id` by design (see the
        // PostgreSQL arm's note): an agent key authenticates without a
        // registered `users` row, so a `REFERENCES users(id)` constraint would
        // block persistence — the same reason `timeline_events` is FK-free.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS api_keys (
                id TEXT PRIMARY KEY,
                key_hash TEXT UNIQUE NOT NULL,
                prefix TEXT NOT NULL,
                user_id TEXT NOT NULL,
                name TEXT NOT NULL,
                permissions JSON,
                rate_limit JSON,
                created_at DATETIME NOT NULL,
                expires_at DATETIME,
                last_used DATETIME,
                active BOOLEAN NOT NULL DEFAULT 1,
                principal TEXT
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create api_keys table: {}", e),
        })?;

        // AUTHORSHIP-A2: idempotent additive migration for a pre-existing
        // SQLite file whose api_keys table predates the `principal`
        // column. SQLite has no `ADD COLUMN IF NOT EXISTS`; this file's
        // established precedent (see the `timeline_events.sequence_number`
        // migration below) is to issue the bare `ALTER TABLE ADD COLUMN`
        // and swallow the error via `.ok()` — a duplicate-column error is
        // the only failure mode on a column that already exists, so
        // tolerating it is equivalent to a existence check without a
        // second round-trip through `PRAGMA table_info`. Nullable, not a
        // NOT NULL default, so a pre-existing row reads back `NULL` →
        // `PrincipalKind::Unspecified`, never a fabricated `Human`.
        sqlx::query("ALTER TABLE api_keys ADD COLUMN principal TEXT")
            .execute(&self.pool)
            .await
            .ok();

        // Create timeline_events table. FK-free by design (see the PostgreSQL
        // arm's note): durability persists a kernel event the instant it is
        // emitted, before any session/user row exists. `sequence_number` is
        // the stable replay-ordering key.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS timeline_events (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                user_id TEXT NOT NULL,
                timestamp DATETIME NOT NULL,
                data JSON NOT NULL,
                branch_id TEXT,
                sequence_number INTEGER NOT NULL DEFAULT 0
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create timeline_events table: {}", e),
        })?;

        // Idempotent additive migration for a pre-durability SQLite file. SQLite
        // cannot drop a FK via ALTER, but a fresh durability DB (and every test
        // DB) is created by the FK-free CREATE above; this only backfills the
        // ordering column on an older file. A duplicate-column error means the
        // column already exists — swallowed via `.ok()`.
        sqlx::query(
            "ALTER TABLE timeline_events ADD COLUMN sequence_number INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&self.pool)
        .await
        .ok();

        // Durability: branch metadata (fork points).
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS durable_branches (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                parent_branch_id TEXT,
                fork_sequence INTEGER NOT NULL DEFAULT 0,
                name TEXT NOT NULL,
                data JSON NOT NULL,
                PRIMARY KEY (session_id, branch_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create durable_branches table: {}", e),
        })?;

        // Durability: named checkpoints — SQLite twin of the PostgreSQL
        // `durable_checkpoints` table above. Additive, idempotent.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS durable_checkpoints (
                session_id TEXT NOT NULL,
                checkpoint_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                created_at INTEGER NOT NULL DEFAULT 0,
                data JSON NOT NULL,
                PRIMARY KEY (session_id, checkpoint_id)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create durable_checkpoints table: {}", e),
        })?;

        // Blackboard notebooks — SQLite twin of the PostgreSQL
        // `blackboard_notebooks` table above. Additive, idempotent.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS blackboard_notebooks (
                session_id TEXT NOT NULL,
                scope_key TEXT NOT NULL,
                updated_at INTEGER NOT NULL DEFAULT 0,
                data JSON NOT NULL,
                PRIMARY KEY (session_id, scope_key)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create blackboard_notebooks table: {}", e),
        })?;

        // Document registry ("Roshera has no New") — SQLite twin of the
        // PostgreSQL `documents` table above.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                created_by TEXT NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create documents table: {}", e),
        })?;

        // Server settings that survive a restart (the open document).
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS server_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create server_settings table: {}", e),
        })?;
        // Import blobs — SQLite twin of the PostgreSQL `import_blobs` table.
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS import_blobs (
                session_id TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                bytes BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (session_id, sha256)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to create import_blobs table: {}", e),
        })?;

        // Durable token revocations (Task 72) — same DDL as PostgreSQL. The
        // index is propagated, not `.ok()`-ed like the ones below: a
        // revocation store that half-migrated is not one to serve logouts on.
        sqlx::query(CREATE_REVOKED_TOKENS_TABLE)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create revoked_tokens table: {}", e),
            })?;
        sqlx::query(CREATE_REVOKED_TOKENS_EXPIRES_INDEX)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create revoked_tokens expiry index: {}", e),
            })?;

        // The audit log -- same DDL as PostgreSQL; propagated, not `.ok()`-ed:
        // an approval record that cannot be stored is not one to decide on.
        sqlx::query(CREATE_AUDIT_LOG_TABLE)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to create audit_log table: {}", e),
            })?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_timeline_events_seq ON timeline_events(session_id, sequence_number)")
            .execute(&self.pool)
            .await
            .ok();

        // Create indices for performance
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_objects_session ON objects(session_id)")
            .execute(&self.pool)
            .await
            .ok();

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_permissions_user ON permissions(user_id)")
            .execute(&self.pool)
            .await
            .ok();

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_tokens_user ON tokens(user_id)")
            .execute(&self.pool)
            .await
            .ok();

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id)")
            .execute(&self.pool)
            .await
            .ok();

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_timeline_events_session ON timeline_events(session_id, timestamp)")
            .execute(&self.pool)
            .await
            .ok();

        info!("SQLite migrations completed successfully");
        Ok(())
    }
}

// SQLite implementation of DatabasePersistence trait
#[async_trait]
impl DatabasePersistence for SqliteDatabase {
    async fn save_session(&self, session: &SessionState) -> Result<(), SessionError> {
        let data = serde_json::to_value(session).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to serialize session: {}", e),
        })?;

        sqlx::query(
            r#"
            INSERT INTO sessions (id, name, owner, created_at, modified_at, is_public, data)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                modified_at = excluded.modified_at,
                data = excluded.data
            "#,
        )
        .bind(session.id.to_string())
        .bind(&session.name)
        .bind(
            session
                .active_users
                .first()
                .map(|u| &u.id)
                .unwrap_or(&"system".to_string()),
        )
        .bind(timestamp_to_datetime(session.created_at as i64))
        .bind(timestamp_to_datetime(session.modified_at as i64))
        .bind(false) // Default to private
        .bind(data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save session: {}", e),
        })?;

        Ok(())
    }

    async fn load_session(&self, session_id: &str) -> Result<SessionState, SessionError> {
        let row = sqlx::query("SELECT data FROM sessions WHERE id = ?1")
            .bind(session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: session_id.to_string(),
            })?;

        let data: serde_json::Value = row.get("data");
        let session = serde_json::from_value(data).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to deserialize session: {}", e),
        })?;

        Ok(session)
    }

    async fn delete_session(&self, session_id: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?1")
            .bind(session_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete session: {}", e),
            })?;

        Ok(())
    }

    async fn list_sessions(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<SessionMetadata>, SessionError> {
        let rows = if let Some(user_id) = user_id {
            // Get sessions where user is owner or has permissions
            sqlx::query(
                r#"
                SELECT DISTINCT s.*, 
                    (SELECT COUNT(*) FROM objects WHERE session_id = s.id) as object_count,
                    (SELECT COUNT(DISTINCT user_id) FROM permissions WHERE session_id = s.id) + 1 as user_count
                FROM sessions s
                LEFT JOIN permissions p ON p.session_id = s.id
                WHERE s.owner = ?1 OR p.user_id = ?1
                ORDER BY s.created_at DESC
                "#
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
        } else {
            // Get all public sessions
            sqlx::query(
                r#"
                SELECT s.*, 
                    (SELECT COUNT(*) FROM objects WHERE session_id = s.id) as object_count,
                    (SELECT COUNT(DISTINCT user_id) FROM permissions WHERE session_id = s.id) + 1 as user_count
                FROM sessions s
                WHERE s.is_public = TRUE
                ORDER BY s.created_at DESC
                "#
            )
            .fetch_all(&self.pool)
            .await
        }
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to list sessions: {}", e),
        })?;

        let sessions = rows
            .into_iter()
            .map(|row| SessionMetadata {
                id: row.get::<String, _>("id"),
                name: row.get("name"),
                owner: row.get("owner"),
                created_at: row.get("created_at"),
                modified_at: row.get("modified_at"),
                object_count: row.get::<i32, _>("object_count"),
                user_count: row.get::<i32, _>("user_count"),
                is_public: row.get("is_public"),
            })
            .collect();

        Ok(sessions)
    }

    async fn save_object(&self, session_id: &str, object: &CADObject) -> Result<(), SessionError> {
        let data = serde_json::to_value(object).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to serialize object: {}", e),
        })?;

        sqlx::query(
            r#"
            INSERT INTO objects (id, session_id, name, object_type, data, created_at, modified_at, created_by)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                data = excluded.data,
                modified_at = excluded.modified_at
            "#
        )
        .bind(object.id.to_string())
        .bind(session_id)
        .bind(&object.name)
        .bind("unknown") // Object type would be determined from mesh or other properties
        .bind(data)
        .bind(timestamp_to_datetime(object.created_at as i64))
        .bind(timestamp_to_datetime(object.modified_at as i64))
        .bind("system")
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save object: {}", e),
        })?;

        Ok(())
    }

    async fn load_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<CADObject, SessionError> {
        let row = sqlx::query("SELECT data FROM objects WHERE id = ?1 AND session_id = ?2")
            .bind(&object_id.0)
            .bind(session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: object_id.0.to_string(),
            })?;

        let data: serde_json::Value = row.get("data");
        let object = serde_json::from_value(data).map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to deserialize object: {}", e),
        })?;

        Ok(object)
    }

    async fn delete_object(
        &self,
        session_id: &str,
        object_id: &GeometryId,
    ) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM objects WHERE id = ?1 AND session_id = ?2")
            .bind(&object_id.0)
            .bind(session_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete object: {}", e),
            })?;

        Ok(())
    }

    async fn list_objects(&self, session_id: &str) -> Result<Vec<ObjectMetadata>, SessionError> {
        let rows =
            sqlx::query("SELECT * FROM objects WHERE session_id = ?1 ORDER BY created_at DESC")
                .bind(session_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to list objects: {}", e),
                })?;

        let objects = rows
            .into_iter()
            .map(|row| ObjectMetadata {
                id: GeometryId(
                    uuid::Uuid::parse_str(&row.get::<String, _>("id"))
                        .unwrap_or_else(|_| uuid::Uuid::new_v4()),
                ),
                name: row.get("name"),
                object_type: row.get("object_type"),
                created_at: row.get("created_at"),
                modified_at: row.get("modified_at"),
                created_by: row.get("created_by"),
                locked_by: row.get("locked_by"),
            })
            .collect();

        Ok(objects)
    }

    async fn save_user(&self, user: &UserData) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO users (id, email, name, password_hash, created_at, last_login, is_active, is_verified, profile)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(id) DO UPDATE SET
                email = excluded.email,
                name = excluded.name,
                password_hash = excluded.password_hash,
                last_login = excluded.last_login,
                is_active = excluded.is_active,
                is_verified = excluded.is_verified,
                profile = excluded.profile
            "#
        )
        .bind(&user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(user.created_at)
        .bind(user.last_login)
        .bind(user.is_active)
        .bind(user.is_verified)
        .bind(&user.profile)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save user: {}", e),
        })?;

        Ok(())
    }

    async fn load_user(&self, user_id: &str) -> Result<UserData, SessionError> {
        let row = sqlx::query("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: user_id.to_string(),
            })?;

        Ok(UserData {
            id: row.get("id"),
            email: row.get("email"),
            name: row.get("name"),
            password_hash: row.get("password_hash"),
            created_at: row.get("created_at"),
            last_login: row.get("last_login"),
            is_active: row.get("is_active"),
            is_verified: row.get("is_verified"),
            profile: row.get("profile"),
        })
    }

    async fn load_user_by_email(&self, email: &str) -> Result<UserData, SessionError> {
        let row = sqlx::query("SELECT * FROM users WHERE email = ?1")
            .bind(email)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: email.to_string(),
            })?;

        Ok(UserData {
            id: row.get("id"),
            email: row.get("email"),
            name: row.get("name"),
            password_hash: row.get("password_hash"),
            created_at: row.get("created_at"),
            last_login: row.get("last_login"),
            is_active: row.get("is_active"),
            is_verified: row.get("is_verified"),
            profile: row.get("profile"),
        })
    }

    async fn has_users(&self) -> Result<bool, SessionError> {
        sqlx::query("SELECT id FROM users LIMIT 1")
            .fetch_optional(&self.pool)
            .await
            .map(|row| row.is_some())
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to look for accounts: {}", e),
            })
    }

    async fn update_user(&self, user: &UserData) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            UPDATE users SET
                email = ?2,
                name = ?3,
                password_hash = ?4,
                last_login = ?5,
                is_active = ?6,
                is_verified = ?7,
                profile = ?8
            WHERE id = ?1
            "#,
        )
        .bind(&user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(user.last_login)
        .bind(user.is_active)
        .bind(user.is_verified)
        .bind(&user.profile)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to update user: {}", e),
        })?;

        Ok(())
    }

    async fn save_permissions(
        &self,
        session_id: &str,
        permissions: &UserPermissions,
    ) -> Result<(), SessionError> {
        let explicit_perms_json =
            serde_json::to_value(&permissions.explicit_permissions).map_err(|e| {
                SessionError::PersistenceError {
                    reason: format!("Failed to serialize explicit permissions: {}", e),
                }
            })?;

        let denied_perms_json =
            serde_json::to_value(&permissions.denied_permissions).map_err(|e| {
                SessionError::PersistenceError {
                    reason: format!("Failed to serialize denied permissions: {}", e),
                }
            })?;

        sqlx::query(
            r#"
            INSERT INTO permissions (session_id, user_id, role, explicit_permissions, denied_permissions, granted_by, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(session_id, user_id) DO UPDATE SET
                role = excluded.role,
                explicit_permissions = excluded.explicit_permissions,
                denied_permissions = excluded.denied_permissions,
                granted_by = excluded.granted_by,
                updated_at = excluded.updated_at
            "#
        )
        .bind(session_id)
        .bind(&permissions.user_id)
        .bind(format!("{:?}", permissions.role))
        .bind(explicit_perms_json)
        .bind(denied_perms_json)
        .bind(&permissions.granted_by)
        .bind(permissions.updated_at)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save permissions: {}", e),
        })?;

        Ok(())
    }

    async fn load_permissions(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<UserPermissions, SessionError> {
        let row = sqlx::query("SELECT * FROM permissions WHERE session_id = ?1 AND user_id = ?2")
            .bind(session_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: format!("{}/{}", session_id, user_id),
            })?;

        let role_str: String = row_cell(&row, "role")?;
        let role = role_from_str(&role_str)?;

        let explicit_perms_json: serde_json::Value = row_cell(&row, "explicit_permissions")?;
        let denied_perms_json: serde_json::Value = row_cell(&row, "denied_permissions")?;

        let explicit_permissions = serde_json::from_value(explicit_perms_json)
            .unwrap_or_else(|_| std::collections::HashSet::new());

        // Denials decode strictly: an empty set is not the conservative
        // reading of an unreadable cell, it is "nothing is denied".
        let denied_permissions = decode_permission_json("denied_permissions", denied_perms_json)?;

        Ok(UserPermissions {
            user_id: row_cell(&row, "user_id")?,
            role,
            explicit_permissions,
            denied_permissions,
            updated_at: row_cell(&row, "updated_at")?,
            granted_by: row_cell(&row, "granted_by")?,
        })
    }

    async fn list_permissions(
        &self,
        session_id: &str,
    ) -> Result<Vec<UserPermissions>, SessionError> {
        let rows = sqlx::query("SELECT * FROM permissions WHERE session_id = ?1")
            .bind(session_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to list permissions: {}", e),
            })?;

        let permissions = rows
            .into_iter()
            .map(|row| -> Result<UserPermissions, SessionError> {
                let role_str: String = row_cell(&row, "role")?;
                let role = role_from_str(&role_str)?;

                let explicit_perms_json: serde_json::Value =
                    row_cell(&row, "explicit_permissions")?;
                let denied_perms_json: serde_json::Value = row_cell(&row, "denied_permissions")?;

                let explicit_permissions = serde_json::from_value(explicit_perms_json)
                    .unwrap_or_else(|_| std::collections::HashSet::new());

                let denied_permissions =
                    decode_permission_json("denied_permissions", denied_perms_json)?;

                Ok(UserPermissions {
                    user_id: row_cell(&row, "user_id")?,
                    role,
                    explicit_permissions,
                    denied_permissions,
                    updated_at: row_cell(&row, "updated_at")?,
                    granted_by: row_cell(&row, "granted_by")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(permissions)
    }

    async fn save_token(&self, token: &SessionToken) -> Result<(), SessionError> {
        // Hash tokens before storing
        let mut hasher = sha2::Sha256::new();
        hasher.update(token.token.as_bytes());
        let token_hash = format!("{:x}", hasher.finalize());

        let refresh_hash = token.refresh_token.as_ref().map(|rt| {
            let mut hasher = sha2::Sha256::new();
            hasher.update(rt.as_bytes());
            format!("{:x}", hasher.finalize())
        });

        sqlx::query(
            r#"
            INSERT INTO tokens (id, token_hash, user_id, refresh_hash, created_at, expires_at, last_activity, ip_address, user_agent)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            "#
        )
        .bind(&token.id)
        .bind(token_hash)
        .bind(&token.user_id)
        .bind(refresh_hash)
        .bind(token.created_at)
        .bind(token.expires_at)
        .bind(token.last_activity)
        .bind(&token.ip_address)
        .bind(&token.user_agent)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save token: {}", e),
        })?;

        Ok(())
    }

    async fn load_token(&self, token_hash: &str) -> Result<SessionToken, SessionError> {
        let row = sqlx::query("SELECT * FROM tokens WHERE token_hash = ?1")
            .bind(token_hash)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: "token".to_string(),
            })?;

        Ok(SessionToken {
            id: row.get("id"),
            user_id: row.get("user_id"),
            token: String::new(), // We don't store the actual token
            refresh_token: None,  // We don't store the actual refresh token
            created_at: row.get("created_at"),
            expires_at: row.get("expires_at"),
            last_activity: row.get("last_activity"),
            ip_address: row.get("ip_address"),
            user_agent: row.get("user_agent"),
        })
    }

    async fn delete_token(&self, token_hash: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM tokens WHERE token_hash = ?1")
            .bind(token_hash)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete token: {}", e),
            })?;

        Ok(())
    }

    async fn save_api_key(&self, key: &ApiKey) -> Result<(), SessionError> {
        let permissions_json =
            serde_json::to_value(&key.permissions).map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to serialize permissions: {}", e),
            })?;

        let rate_limit_json =
            serde_json::to_value(&key.rate_limit).map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to serialize rate limit: {}", e),
            })?;

        // AUTHORSHIP-A2: nullable TEXT holding the serialized PrincipalKind
        // (see the CREATE TABLE / migration comment above).
        let principal =
            serde_json::to_string(&key.principal).map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to serialize principal: {}", e),
            })?;

        sqlx::query(
            r#"
            INSERT INTO api_keys (id, key_hash, prefix, user_id, name, permissions, rate_limit, created_at, expires_at, last_used, active, principal)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                key_hash = excluded.key_hash,
                prefix = excluded.prefix,
                user_id = excluded.user_id,
                name = excluded.name,
                permissions = excluded.permissions,
                rate_limit = excluded.rate_limit,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at,
                last_used = excluded.last_used,
                active = excluded.active,
                principal = excluded.principal
            "#
        )
        .bind(&key.id)
        .bind(&key.key_hash)
        .bind(&key.prefix)
        .bind(&key.user_id)
        .bind(&key.name)
        .bind(permissions_json)
        .bind(rate_limit_json)
        .bind(key.created_at)
        .bind(key.expires_at)
        .bind(key.last_used)
        .bind(key.active)
        .bind(principal)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save API key: {}", e),
        })?;

        Ok(())
    }

    async fn load_api_key(&self, key_hash: &str) -> Result<ApiKey, SessionError> {
        let row = sqlx::query("SELECT * FROM api_keys WHERE key_hash = ?1")
            .bind(key_hash)
            .fetch_one(&self.pool)
            .await
            .map_err(|_e| SessionError::NotFound {
                id: "api_key".to_string(),
            })?;

        let permissions_json: serde_json::Value = row.get("permissions");
        let permissions = serde_json::from_value(permissions_json).unwrap_or_else(|_| vec![]);
        // AUTHORSHIP-A2: NULL or unparseable → Unspecified, never Human.
        let principal = row
            .get::<Option<String>, _>("principal")
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(PrincipalKind::Unspecified);

        Ok(ApiKey {
            id: row.get("id"),
            name: row.get("name"),
            key_hash: row.get("key_hash"),
            prefix: String::new(), // Would need to be stored or regenerated
            user_id: row.get("user_id"),
            permissions,
            rate_limit: None, // Not stored in SQLite version
            created_at: row.get("created_at"),
            last_used: row.get("last_used"),
            expires_at: row.get("expires_at"),
            active: true, // Default to active
            principal,
        })
    }

    async fn delete_api_key(&self, key_id: &str) -> Result<(), SessionError> {
        sqlx::query("DELETE FROM api_keys WHERE id = ?1")
            .bind(key_id)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete API key: {}", e),
            })?;

        Ok(())
    }

    async fn load_all_api_keys(&self) -> Result<Vec<ApiKey>, SessionError> {
        // Unlike the legacy single-key `load_api_key` above (which drops
        // `prefix`/`rate_limit` and hardcodes `active = true`), the boot
        // restore path MUST be faithful: a key persisted with `active =
        // false` has to come back denied, and the per-key `rate_limit`
        // has to survive so AUDIT-H9 enforcement is unchanged after a
        // restart. `row_to_api_key_sqlite` reads every column.
        let rows = sqlx::query("SELECT * FROM api_keys ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load all API keys: {}", e),
            })?;

        Ok(rows.into_iter().map(row_to_api_key_sqlite).collect())
    }

    async fn record_token_revocations(
        &self,
        revocations: &[RevokedTokenRecord],
    ) -> Result<Vec<bool>, SessionError> {
        let fail = |stage: &str, e: sqlx::Error| SessionError::PersistenceError {
            reason: format!("Failed to record token revocations ({stage}): {e}"),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| fail("begin transaction", e))?;
        let mut written = Vec::with_capacity(revocations.len());
        for revocation in revocations {
            let result = sqlx::query(concat!(
                "INSERT INTO revoked_tokens (jti, revoked_at, expires_at) ",
                "VALUES (?1, ?2, ?3) ON CONFLICT (jti) DO NOTHING"
            ))
            .bind(&revocation.jti)
            .bind(revocation.revoked_at_ms)
            .bind(revocation.expires_at_ms)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("insert", e))?;
            written.push(result.rows_affected() == 1);
        }
        tx.commit().await.map_err(|e| fail("commit", e))?;
        Ok(written)
    }

    async fn load_token_revocations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<RevokedTokenRecord>, SessionError> {
        let rows = sqlx::query(concat!(
            "SELECT jti, revoked_at, expires_at FROM revoked_tokens ",
            "WHERE expires_at > ?1 ORDER BY revoked_at ASC"
        ))
        .bind(now_ms)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load token revocations: {}", e),
        })?;
        rows.iter().map(row_to_revoked_token).collect()
    }

    async fn prune_token_revocations(&self, now_ms: i64) -> Result<u64, SessionError> {
        let result = sqlx::query("DELETE FROM revoked_tokens WHERE expires_at <= ?1")
            .bind(now_ms)
            .execute(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to prune token revocations: {}", e),
            })?;
        Ok(result.rows_affected())
    }

    async fn append_audit_entry(&self, entry: &AuditEntryRecord) -> Result<bool, SessionError> {
        let result = sqlx::query(concat!(
            "INSERT INTO audit_log (document_id, seq, at_ms, kind, payload, prev_hash, hash) ",
            "VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (document_id, seq) DO NOTHING"
        ))
        .bind(&entry.document_id)
        .bind(entry.seq)
        .bind(entry.at_ms)
        .bind(&entry.kind)
        .bind(&entry.payload)
        .bind(&entry.prev_hash)
        .bind(&entry.hash)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to append to audit_log: {}", e),
        })?;
        Ok(result.rows_affected() == 1)
    }

    async fn load_audit_entries(
        &self,
        document_id: &str,
    ) -> Result<Vec<AuditEntryRecord>, SessionError> {
        let rows = sqlx::query(concat!(
            "SELECT document_id, seq, at_ms, kind, payload, prev_hash, hash FROM audit_log ",
            "WHERE document_id = ?1 ORDER BY seq ASC"
        ))
        .bind(document_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load audit_log: {}", e),
        })?;
        rows.iter().map(row_to_audit_entry).collect()
    }

    async fn save_timeline_event(
        &self,
        _session_id: &str,
        event: &TimelineEventData,
    ) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO timeline_events (id, session_id, event_type, user_id, timestamp, data, branch_id, sequence_number)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#
        )
        .bind(&event.id)
        .bind(&event.session_id)
        .bind(&event.event_type)
        .bind(&event.user_id)
        .bind(event.timestamp)
        .bind(&event.data)
        .bind(&event.branch_id)
        .bind(event.sequence_number)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save timeline event: {}", e),
        })?;

        Ok(())
    }

    async fn load_timeline_events(
        &self,
        session_id: &str,
        start: i64,
        end: i64,
    ) -> Result<Vec<TimelineEventData>, SessionError> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM timeline_events
            WHERE session_id = ?1
            AND timestamp >= ?2
            AND timestamp <= ?3
            ORDER BY sequence_number ASC
            "#,
        )
        .bind(session_id)
        .bind(timestamp_to_datetime(start))
        .bind(timestamp_to_datetime(end))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load timeline events: {}", e),
        })?;

        let events = rows.into_iter().map(row_to_timeline_event_sqlite).collect();

        Ok(events)
    }

    async fn get_event_count(&self, session_id: &str) -> Result<i64, SessionError> {
        let row =
            sqlx::query("SELECT COUNT(*) as count FROM timeline_events WHERE session_id = ?1")
                .bind(session_id)
                .fetch_one(&self.pool)
                .await
                .map_err(|e| SessionError::PersistenceError {
                    reason: format!("Failed to count timeline events: {}", e),
                })?;

        Ok(row.get("count"))
    }

    async fn load_all_timeline_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<TimelineEventData>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM timeline_events WHERE session_id = ?1 ORDER BY sequence_number ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load all timeline events: {}", e),
        })?;

        Ok(rows.into_iter().map(row_to_timeline_event_sqlite).collect())
    }

    async fn save_branch(&self, branch: &BranchRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO durable_branches (session_id, branch_id, parent_branch_id, fork_sequence, name, data)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT (session_id, branch_id) DO UPDATE
                SET parent_branch_id = excluded.parent_branch_id,
                    fork_sequence = excluded.fork_sequence,
                    name = excluded.name,
                    data = excluded.data
            "#,
        )
        .bind(&branch.session_id)
        .bind(&branch.branch_id)
        .bind(&branch.parent_branch_id)
        .bind(branch.fork_sequence)
        .bind(&branch.name)
        .bind(&branch.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save branch: {}", e),
        })?;
        Ok(())
    }

    async fn load_branches(&self, session_id: &str) -> Result<Vec<BranchRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM durable_branches WHERE session_id = ?1 ORDER BY fork_sequence ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load branches: {}", e),
        })?;
        Ok(rows.into_iter().map(sqlite_row_to_branch_record).collect())
    }

    async fn discard_redo_tail(
        &self,
        session_id: &str,
        purged_sequences: &[i64],
        branches: &[BranchRecord],
        event: &TimelineEventData,
    ) -> Result<(), SessionError> {
        let fail = |stage: &str, e: sqlx::Error| SessionError::PersistenceError {
            reason: format!("Failed to discard the redo tail ({stage}): {e}"),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| fail("begin transaction", e))?;
        for sequence in purged_sequences {
            sqlx::query(
                "DELETE FROM timeline_events WHERE session_id = ?1 AND sequence_number = ?2",
            )
            .bind(session_id)
            .bind(sequence)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("delete discarded event", e))?;
        }
        for branch in branches {
            sqlx::query(
                r#"
                INSERT INTO durable_branches (session_id, branch_id, parent_branch_id, fork_sequence, name, data)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT (session_id, branch_id) DO UPDATE
                    SET parent_branch_id = excluded.parent_branch_id,
                        fork_sequence = excluded.fork_sequence,
                        name = excluded.name,
                        data = excluded.data
                "#,
            )
            .bind(&branch.session_id)
            .bind(&branch.branch_id)
            .bind(&branch.parent_branch_id)
            .bind(branch.fork_sequence)
            .bind(&branch.name)
            .bind(&branch.data)
            .execute(&mut *tx)
            .await
            .map_err(|e| fail("save branch", e))?;
        }
        sqlx::query(
            r#"
            INSERT INTO timeline_events (id, session_id, event_type, user_id, timestamp, data, branch_id, sequence_number)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
        )
        .bind(&event.id)
        .bind(session_id)
        .bind(&event.event_type)
        .bind(&event.user_id)
        .bind(event.timestamp)
        .bind(&event.data)
        .bind(&event.branch_id)
        .bind(event.sequence_number)
        .execute(&mut *tx)
        .await
        .map_err(|e| fail("save timeline event", e))?;
        tx.commit().await.map_err(|e| fail("commit", e))?;
        Ok(())
    }

    async fn save_checkpoint(&self, checkpoint: &CheckpointRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO durable_checkpoints (session_id, checkpoint_id, branch_id, created_at, data)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT (session_id, checkpoint_id) DO UPDATE
                SET branch_id = excluded.branch_id,
                    created_at = excluded.created_at,
                    data = excluded.data
            "#,
        )
        .bind(&checkpoint.session_id)
        .bind(&checkpoint.checkpoint_id)
        .bind(&checkpoint.branch_id)
        .bind(checkpoint.created_at)
        .bind(&checkpoint.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save checkpoint: {}", e),
        })?;
        Ok(())
    }

    async fn load_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<CheckpointRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM durable_checkpoints WHERE session_id = ?1 ORDER BY created_at ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load checkpoints: {}", e),
        })?;
        Ok(rows
            .into_iter()
            .map(sqlite_row_to_checkpoint_record)
            .collect())
    }

    async fn save_blackboard_notebook(
        &self,
        notebook: &NotebookRecord,
    ) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO blackboard_notebooks (session_id, scope_key, updated_at, data)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT (session_id, scope_key) DO UPDATE
                SET updated_at = excluded.updated_at,
                    data = excluded.data
            "#,
        )
        .bind(&notebook.session_id)
        .bind(&notebook.scope_key)
        .bind(notebook.updated_at)
        .bind(&notebook.data)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save blackboard notebook: {}", e),
        })?;
        Ok(())
    }

    async fn load_blackboard_notebooks(
        &self,
        session_id: &str,
    ) -> Result<Vec<NotebookRecord>, SessionError> {
        let rows = sqlx::query(
            "SELECT * FROM blackboard_notebooks WHERE session_id = ?1 ORDER BY scope_key ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load blackboard notebooks: {}", e),
        })?;
        Ok(rows
            .into_iter()
            .map(sqlite_row_to_notebook_record)
            .collect())
    }

    async fn save_document(&self, document: &DocumentRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO documents (id, name, created_at, created_by)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT (id) DO UPDATE
                SET name = excluded.name
            "#,
        )
        .bind(&document.id)
        .bind(&document.name)
        .bind(document.created_at)
        .bind(&document.created_by)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save document: {}", e),
        })?;
        Ok(())
    }

    async fn load_documents(&self) -> Result<Vec<DocumentRecord>, SessionError> {
        let rows = sqlx::query("SELECT * FROM documents ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load documents: {}", e),
            })?;
        Ok(rows
            .into_iter()
            .map(row_to_document_record_sqlite)
            .collect())
    }

    async fn save_open_document(&self, id: &str) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO server_settings (key, value) VALUES ('open_document', ?1)
            ON CONFLICT (key) DO UPDATE SET value = excluded.value
            "#,
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save the open document: {}", e),
        })?;
        Ok(())
    }

    async fn load_open_document(&self) -> Result<Option<String>, SessionError> {
        let row = sqlx::query("SELECT value FROM server_settings WHERE key = 'open_document'")
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to load the open document: {}", e),
            })?;
        row.map(|r| {
            sqlx::Row::try_get::<String, _>(&r, "value").map_err(|e| {
                SessionError::PersistenceError {
                    reason: format!("Failed to read the open document: {}", e),
                }
            })
        })
        .transpose()
    }
    async fn delete_document(&self, id: &str) -> Result<(), SessionError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to begin document delete transaction: {}", e),
            })?;

        sqlx::query("DELETE FROM timeline_events WHERE session_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete timeline_events for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM durable_branches WHERE session_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete durable_branches for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM durable_checkpoints WHERE session_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete durable_checkpoints for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM blackboard_notebooks WHERE session_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!(
                    "Failed to delete blackboard_notebooks for document '{id}': {}",
                    e
                ),
            })?;

        sqlx::query("DELETE FROM import_blobs WHERE session_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete import_blobs for document '{id}': {}", e),
            })?;

        sqlx::query("DELETE FROM documents WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to delete document row '{id}': {}", e),
            })?;

        tx.commit()
            .await
            .map_err(|e| SessionError::PersistenceError {
                reason: format!("Failed to commit document delete transaction: {}", e),
            })?;
        Ok(())
    }

    async fn save_import_blob(&self, blob: &ImportBlobRecord) -> Result<(), SessionError> {
        sqlx::query(
            r#"
            INSERT INTO import_blobs (session_id, sha256, bytes, created_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT (session_id, sha256) DO NOTHING
            "#,
        )
        .bind(&blob.session_id)
        .bind(&blob.sha256)
        .bind(&blob.bytes)
        .bind(blob.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to save import blob {}: {}", blob.sha256, e),
        })?;
        Ok(())
    }

    async fn load_import_blob(
        &self,
        session_id: &str,
        sha256: &str,
    ) -> Result<Option<ImportBlobRecord>, SessionError> {
        let row = sqlx::query(
            "SELECT session_id, sha256, bytes, created_at FROM import_blobs \
             WHERE session_id = ?1 AND sha256 = ?2",
        )
        .bind(session_id)
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| SessionError::PersistenceError {
            reason: format!("Failed to load import blob {sha256}: {}", e),
        })?;
        row.map(|r| row_to_import_blob(&r)).transpose()
    }
}

/// Map a `documents` row into a [`DocumentRecord`] (SQLite).
fn row_to_document_record_sqlite(row: sqlx::sqlite::SqliteRow) -> DocumentRecord {
    DocumentRecord {
        id: row.get("id"),
        name: row.get("name"),
        created_at: row.get("created_at"),
        created_by: row.get("created_by"),
    }
}

/// Map a SQLite `timeline_events` row into a [`TimelineEventData`].
fn row_to_timeline_event_sqlite(row: sqlx::sqlite::SqliteRow) -> TimelineEventData {
    TimelineEventData {
        id: row.get("id"),
        session_id: row.get("session_id"),
        event_type: row.get("event_type"),
        user_id: row.get("user_id"),
        timestamp: row.get("timestamp"),
        data: row.get("data"),
        branch_id: row.get("branch_id"),
        sequence_number: row.get("sequence_number"),
    }
}

/// Map a SQLite `api_keys` row into a fully-populated [`ApiKey`]. Used by the
/// durability boot-restore path (`load_all_api_keys`); unlike `load_api_key`
/// it preserves `prefix`, `rate_limit`, and the real `active` flag.
fn row_to_api_key_sqlite(row: sqlx::sqlite::SqliteRow) -> ApiKey {
    let permissions_json: serde_json::Value = row.get("permissions");
    let permissions = serde_json::from_value(permissions_json).unwrap_or_default();
    let rate_limit_json: serde_json::Value = row.get("rate_limit");
    let rate_limit = serde_json::from_value(rate_limit_json).ok().flatten();
    // AUTHORSHIP-A2: NULL (pre-existing row) or unparseable → Unspecified,
    // never Human — see the CREATE TABLE / migration comment above.
    let principal = row
        .get::<Option<String>, _>("principal")
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(PrincipalKind::Unspecified);
    ApiKey {
        id: row.get("id"),
        name: row.get("name"),
        key_hash: row.get("key_hash"),
        prefix: row.get("prefix"),
        user_id: row.get("user_id"),
        permissions,
        rate_limit,
        created_at: row.get("created_at"),
        last_used: row.get("last_used"),
        expires_at: row.get("expires_at"),
        active: row.get("active"),
        principal,
    }
}

/// Map a SQLite `durable_branches` row into a [`BranchRecord`].
fn sqlite_row_to_branch_record(row: sqlx::sqlite::SqliteRow) -> BranchRecord {
    BranchRecord {
        session_id: row.get("session_id"),
        branch_id: row.get("branch_id"),
        parent_branch_id: row.get("parent_branch_id"),
        fork_sequence: row.get("fork_sequence"),
        name: row.get("name"),
        data: row.get("data"),
    }
}

/// Map a `durable_checkpoints` row into a [`CheckpointRecord`] (SQLite).
fn sqlite_row_to_checkpoint_record(row: sqlx::sqlite::SqliteRow) -> CheckpointRecord {
    CheckpointRecord {
        session_id: row.get("session_id"),
        checkpoint_id: row.get("checkpoint_id"),
        branch_id: row.get("branch_id"),
        created_at: row.get("created_at"),
        data: row.get("data"),
    }
}

/// Map a `blackboard_notebooks` row into a [`NotebookRecord`] (SQLite).
fn sqlite_row_to_notebook_record(row: sqlx::sqlite::SqliteRow) -> NotebookRecord {
    NotebookRecord {
        session_id: row.get("session_id"),
        scope_key: row.get("scope_key"),
        updated_at: row.get("updated_at"),
        data: row.get("data"),
    }
}

/// Create database instance based on config
pub async fn create_database(
    config: &DatabaseConfig,
) -> Result<Arc<dyn DatabasePersistence>, SessionError> {
    match config.db_type {
        DatabaseType::PostgreSQL => {
            let db = PostgresDatabase::new(config).await?;
            Ok(Arc::new(db))
        }
        DatabaseType::SQLite => {
            let db = SqliteDatabase::new(config).await?;
            Ok(Arc::new(db) as Arc<dyn DatabasePersistence>)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_database_operations() {
        // Tests would go here
    }

    // ---------------------------------------------------------------------
    // Role / denial decode round-trips.
    //
    // The persistence layer writes `format!("{:?}", role)` and reads it back
    // through a decoder. Three inline decoders in this file recognised only
    // Owner/Editor/Viewer and fell through to `Role::Viewer`, so a persisted
    // `Commenter` (2 role permissions) or `Custom(n)` (0) came back as a
    // `Viewer` (4) — a reload ESCALATED privilege. The denial decoders were
    // the mirror image: an undecodable `denied_permissions` cell collapsed to
    // an empty set, and `PermissionManager::check_permission` consults denials
    // FIRST, so a corrupt cell silently un-denied everything.
    //
    // These exercise the SQLite backend end to end (file-backed, `tempfile`,
    // zero live infrastructure — the same fixture shape as
    // `tests/api_key_persistence.rs`). The PostgreSQL sites decode through the
    // same shared functions, unit-tested directly below.
    // ---------------------------------------------------------------------

    /// Open (creating if absent) a file-backed SQLite database with migrations
    /// run. A FILE, not `sqlite::memory:`, because an in-memory SQLite database
    /// is per-connection and the pool holds several.
    async fn open_sqlite(path: &str) -> SqliteDatabase {
        let cfg = DatabaseConfig {
            db_type: DatabaseType::SQLite,
            url: format!("sqlite://{path}?mode=rwc"),
            max_connections: 4,
            connect_timeout: 5,
            run_migrations: true,
        };
        SqliteDatabase::new(&cfg)
            .await
            .expect("file-backed sqlite must initialise")
    }

    /// `permissions` carries foreign keys onto `sessions` and `users`, and
    /// sqlx enables `PRAGMA foreign_keys` by default — the parent rows must
    /// exist before a permission row can be written.
    async fn seed_parents(db: &SqliteDatabase, session_id: &str, user_id: &str) {
        let now = Utc::now();
        sqlx::query(
            "INSERT INTO sessions (id, name, owner, created_at, modified_at, is_public, data) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(session_id)
        .bind("decode-fixture")
        .bind(user_id)
        .bind(now)
        .bind(now)
        .bind(false)
        .bind(serde_json::json!({}))
        .execute(&db.pool)
        .await
        .expect("seed session row");

        sqlx::query(
            "INSERT INTO users (id, email, name, password_hash, created_at, is_active, is_verified) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(user_id)
        .bind(format!("{user_id}@example.test"))
        .bind(user_id)
        .bind("not-a-real-hash")
        .bind(now)
        .bind(true)
        .bind(true)
        .execute(&db.pool)
        .await
        .expect("seed user row");
    }

    fn fixture_permissions(user_id: &str, role: Role) -> UserPermissions {
        UserPermissions {
            user_id: user_id.to_string(),
            role,
            explicit_permissions: std::collections::HashSet::new(),
            denied_permissions: std::collections::HashSet::new(),
            updated_at: Utc::now(),
            granted_by: "fixture".to_string(),
        }
    }

    /// A temp directory plus the forward-slash path SQLite wants on Windows.
    fn temp_db_path(name: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name).to_string_lossy().replace('\\', "/");
        (dir, path)
    }

    /// `Role::Custom(7)` has NO role-derived permissions. Decoding it as
    /// `Viewer` on reload hands the principal four it never had.
    #[tokio::test]
    async fn persisted_custom_role_round_trips() {
        let (_dir, path) = temp_db_path("custom_role.db");
        let db = open_sqlite(&path).await;
        seed_parents(&db, "sess-custom", "user-custom").await;

        db.save_permissions(
            "sess-custom",
            &fixture_permissions("user-custom", Role::Custom(7)),
        )
        .await
        .expect("save must succeed");

        let loaded = db
            .load_permissions("sess-custom", "user-custom")
            .await
            .expect("load must succeed");
        assert_eq!(
            loaded.role,
            Role::Custom(7),
            "load_permissions must decode the persisted Custom(7), not substitute a role"
        );

        let listed = db
            .list_permissions("sess-custom")
            .await
            .expect("list must succeed");
        let row = listed
            .iter()
            .find(|p| p.user_id == "user-custom")
            .expect("the persisted row must be listed");
        assert_eq!(
            row.role,
            Role::Custom(7),
            "list_permissions must decode the persisted Custom(7), not substitute a role"
        );
    }

    /// `Role::Commenter` grants 2 permissions; `Viewer` grants 4. Decoding a
    /// persisted Commenter as Viewer is an escalation on every reload.
    #[tokio::test]
    async fn persisted_commenter_round_trips() {
        let (_dir, path) = temp_db_path("commenter_role.db");
        let db = open_sqlite(&path).await;
        seed_parents(&db, "sess-commenter", "user-commenter").await;

        db.save_permissions(
            "sess-commenter",
            &fixture_permissions("user-commenter", Role::Commenter),
        )
        .await
        .expect("save must succeed");

        let loaded = db
            .load_permissions("sess-commenter", "user-commenter")
            .await
            .expect("load must succeed");
        assert_eq!(
            loaded.role,
            Role::Commenter,
            "load_permissions must decode the persisted Commenter, not widen it to Viewer"
        );

        let listed = db
            .list_permissions("sess-commenter")
            .await
            .expect("list must succeed");
        let row = listed
            .iter()
            .find(|p| p.user_id == "user-commenter")
            .expect("the persisted row must be listed");
        assert_eq!(
            row.role,
            Role::Commenter,
            "list_permissions must decode the persisted Commenter, not widen it to Viewer"
        );
    }

    /// A `denied_permissions` cell that does not decode must REFUSE, never
    /// yield an empty denial set: `check_permission` reads denials first, so
    /// an empty set is a blanket un-deny.
    #[tokio::test]
    async fn malformed_denied_permissions_is_an_error_not_empty() {
        let (_dir, path) = temp_db_path("malformed_denials.db");
        let db = open_sqlite(&path).await;
        seed_parents(&db, "sess-denials", "user-denials").await;

        let mut perms = fixture_permissions("user-denials", Role::Editor);
        perms.denied_permissions.insert(Permission::DeleteGeometry);
        db.save_permissions("sess-denials", &perms)
            .await
            .expect("save must succeed");

        // Valid JSON of the wrong shape — an unknown permission string. This
        // is what a schema drift or a hand-edited row looks like; it must not
        // be quietly normalised into "nothing is denied".
        sqlx::query(
            "UPDATE permissions SET denied_permissions = ?1 \
             WHERE session_id = ?2 AND user_id = ?3",
        )
        .bind(serde_json::json!(["NotAPermission"]))
        .bind("sess-denials")
        .bind("user-denials")
        .execute(&db.pool)
        .await
        .expect("corrupt the denial cell");

        let loaded = db.load_permissions("sess-denials", "user-denials").await;
        match loaded {
            Ok(p) => panic!(
                "load_permissions accepted a malformed denial cell and returned {} denials \
                 (fail-open); it must return a typed decode error",
                p.denied_permissions.len()
            ),
            Err(SessionError::PersistenceError { reason }) => {
                assert!(
                    reason.contains("denied_permissions"),
                    "the error must name the cell it could not decode, got: {reason}"
                );
            }
            Err(other) => panic!("expected a PersistenceError decode failure, got: {other:?}"),
        }

        let listed = db.list_permissions("sess-denials").await;
        match listed {
            Ok(rows) => panic!(
                "list_permissions accepted a malformed denial cell and returned {} row(s) \
                 (fail-open); it must return a typed decode error",
                rows.len()
            ),
            Err(SessionError::PersistenceError { reason }) => {
                assert!(
                    reason.contains("denied_permissions"),
                    "the error must name the cell it could not decode, got: {reason}"
                );
            }
            Err(other) => panic!("expected a PersistenceError decode failure, got: {other:?}"),
        }
    }

    /// A cell that is not JSON AT ALL never reaches the decoders: `sqlx::Row::get`
    /// panics on an undecodable cell by contract, so the request dies inside the
    /// library. The workspace denies panics in production code and a hidden
    /// library panic is the same defect - every cell must be read with `try_get`
    /// and refuse with a typed error naming the column.
    #[tokio::test]
    async fn non_json_denied_permissions_cell_is_an_error_not_a_panic() {
        let (_dir, path) = temp_db_path("non_json_denials.db");
        let db = open_sqlite(&path).await;
        seed_parents(&db, "sess-nonjson", "user-nonjson").await;

        let mut perms = fixture_permissions("user-nonjson", Role::Editor);
        perms.denied_permissions.insert(Permission::DeleteGeometry);
        db.save_permissions("sess-nonjson", &perms)
            .await
            .expect("save must succeed");

        // Not valid JSON in any shape - what a truncated write or a hand-edited
        // row looks like. `serde_json::Value` cannot decode it at all.
        sqlx::query(
            "UPDATE permissions SET denied_permissions = ?1 \
             WHERE session_id = ?2 AND user_id = ?3",
        )
        .bind("this is not json")
        .bind("sess-nonjson")
        .bind("user-nonjson")
        .execute(&db.pool)
        .await
        .expect("write a non-JSON denial cell");

        match db.load_permissions("sess-nonjson", "user-nonjson").await {
            Ok(p) => panic!(
                "load_permissions returned Ok with {} denial(s) from an unreadable cell",
                p.denied_permissions.len()
            ),
            Err(SessionError::PersistenceError { reason }) => {
                assert!(
                    reason.contains("denied_permissions"),
                    "the error must name the unreadable column, got: {reason}"
                );
            }
            Err(other) => panic!("expected a PersistenceError, got: {other:?}"),
        }

        match db.list_permissions("sess-nonjson").await {
            Ok(rows) => panic!(
                "list_permissions returned Ok with {} row(s) from an unreadable cell",
                rows.len()
            ),
            Err(SessionError::PersistenceError { reason }) => {
                assert!(
                    reason.contains("denied_permissions"),
                    "the error must name the unreadable column, got: {reason}"
                );
            }
            Err(other) => panic!("expected a PersistenceError, got: {other:?}"),
        }
    }

    // ---------------------------------------------------------------------
    // The shared decoders, unit-tested directly. The PostgreSQL persistence
    // paths cannot be exercised without a live server, and they decode
    // through exactly these functions.
    // ---------------------------------------------------------------------

    /// There is no safe default role to substitute: `Viewer` is not the floor
    /// of the lattice, so an unreadable `role` cell must refuse.
    #[test]
    fn unknown_role_string_is_a_decode_error() {
        for cell in [
            "Superuser",
            "",
            "viewer",
            "Custom(",
            "Custom(abc)",
            "Custom(-1)",
        ] {
            match role_from_str(cell) {
                Ok(role) => panic!(
                    "role_from_str({cell:?}) invented {role:?}; an unrecognised role cell must be \
                     a typed decode error, never a substituted role"
                ),
                Err(PermissionDecodeError::UnknownRole(reported)) => {
                    assert_eq!(reported, cell, "the error must quote the offending cell");
                }
                Err(other) => panic!("expected UnknownRole for {cell:?}, got: {other:?}"),
            }
        }

        // The canonical alphabet still decodes, including the two roles the
        // inline decoders never recognised.
        assert_eq!(role_from_str("Owner").expect("Owner decodes"), Role::Owner);
        assert_eq!(
            role_from_str("Editor").expect("Editor decodes"),
            Role::Editor
        );
        assert_eq!(
            role_from_str("Viewer").expect("Viewer decodes"),
            Role::Viewer
        );
        assert_eq!(
            role_from_str("Commenter").expect("Commenter decodes"),
            Role::Commenter
        );
        assert_eq!(
            role_from_str("Custom(7)").expect("Custom(7) decodes"),
            Role::Custom(7)
        );
    }

    /// The PostgreSQL `TEXT[]` denial cell: an element outside the canonical
    /// alphabet is an error, not a dropped denial.
    #[test]
    fn unknown_permission_string_in_a_denial_cell_is_a_decode_error() {
        let good = vec!["DeleteGeometry".to_string(), "ModifyGeometry".to_string()];
        let decoded =
            decode_permission_strings("denied_permissions", &good).expect("canonical cell decodes");
        assert_eq!(decoded.len(), 2);
        assert!(decoded.contains(&Permission::DeleteGeometry));

        let bad = vec!["DeleteGeometry".to_string(), "NotAPermission".to_string()];
        match decode_permission_strings("denied_permissions", &bad) {
            Ok(set) => panic!(
                "an unknown denial string was dropped, leaving {} denial(s); dropping a denial \
                 GRANTS the permission it was denying",
                set.len()
            ),
            Err(PermissionDecodeError::UnknownPermission { field, permission }) => {
                assert_eq!(field, "denied_permissions");
                assert_eq!(permission, "NotAPermission");
            }
            Err(other) => panic!("expected UnknownPermission, got: {other:?}"),
        }
    }

    /// The SQLite JSON denial cell: an undecodable cell is an error, not an
    /// empty set.
    #[test]
    fn malformed_json_denial_cell_is_a_decode_error() {
        let good =
            decode_permission_json("denied_permissions", serde_json::json!(["DeleteGeometry"]))
                .expect("canonical cell decodes");
        assert_eq!(good.len(), 1);

        match decode_permission_json("denied_permissions", serde_json::json!({ "a": 1 })) {
            Ok(set) => panic!(
                "a malformed denial cell decoded to {} denial(s) instead of refusing",
                set.len()
            ),
            Err(PermissionDecodeError::MalformedPermissionCell { field, .. }) => {
                assert_eq!(field, "denied_permissions");
            }
            Err(other) => panic!("expected MalformedPermissionCell, got: {other:?}"),
        }
    }

    /// Call-site gate: no decoder in this file may reconstruct the defect by
    /// re-inlining a role match with a catch-all `Viewer` arm. Scans the source
    /// rather than the behaviour because the two PostgreSQL sites have no
    /// reachable test database.
    ///
    /// Narrow by construction, and named for what it actually checks: it
    /// matches ONE literal, so a fail-open of a different SHAPE (say
    /// `.unwrap_or(Role::Viewer)`) walks straight past it — demonstrated by
    /// MUTATION 2 in this task's report. The general property is carried by
    /// [`unknown_role_string_is_a_decode_error`], not by this gate.
    #[test]
    fn no_catch_all_viewer_arm_is_reinlined() {
        let source = include_str!("database.rs");
        // Assembled from fragments so this assertion's own text is not a hit.
        let catch_all = concat!("_ => ", "Role::Viewer,");
        assert!(
            !source.contains(catch_all),
            "a catch-all `{catch_all}` arm is back in database.rs: an unreadable role cell must \
             reach role_from_str and become a typed decode error, not a substituted Viewer"
        );
    }

    fn fixture_event(id: &str, sequence: i64) -> TimelineEventData {
        TimelineEventData {
            id: id.to_string(),
            session_id: "doc-tail".to_string(),
            event_type: "create_box_3d".to_string(),
            user_id: "system".to_string(),
            timestamp: Utc::now(),
            data: serde_json::json!({ "seq": sequence }),
            branch_id: Some("main-branch".to_string()),
            sequence_number: sequence,
        }
    }

    fn fixture_branch() -> BranchRecord {
        BranchRecord {
            session_id: "doc-tail".to_string(),
            branch_id: "main-branch".to_string(),
            parent_branch_id: None,
            fork_sequence: 0,
            name: "main".to_string(),
            data: serde_json::json!({ "discarded_sequences": [1] }),
        }
    }

    async fn sequences(db: &SqliteDatabase) -> Vec<i64> {
        db.load_all_timeline_events("doc-tail")
            .await
            .expect("load must succeed")
            .into_iter()
            .map(|row| row.sequence_number)
            .collect()
    }

    /// Task 104: a redo-tail discard is ONE transaction. When its last write
    /// (the new event) fails, the delete and the branch upsert before it are
    /// rolled back: the store still holds the document as it was.
    #[tokio::test]
    async fn discard_redo_tail_is_all_or_nothing() {
        let (_dir, path) = temp_db_path("discard_tail.db");
        let db = open_sqlite(&path).await;
        db.save_timeline_event("doc-tail", &fixture_event("e0", 0))
            .await
            .expect("seed e0");
        db.save_timeline_event("doc-tail", &fixture_event("e1", 1))
            .await
            .expect("seed e1");

        // The new event reuses e0's primary key, so its insert fails LAST.
        let refused = db
            .discard_redo_tail(
                "doc-tail",
                &[1],
                &[fixture_branch()],
                &fixture_event("e0", 2),
            )
            .await;
        assert!(refused.is_err(), "a duplicate event id must fail the write");
        assert_eq!(
            sequences(&db).await,
            vec![0, 1],
            "the discarded row must still be there: the delete rolled back"
        );
        assert!(
            db.load_branches("doc-tail").await.expect("load").is_empty(),
            "the branch upsert must have rolled back too"
        );

        db.discard_redo_tail(
            "doc-tail",
            &[1],
            &[fixture_branch()],
            &fixture_event("e2", 2),
        )
        .await
        .expect("the discard must succeed");
        assert_eq!(sequences(&db).await, vec![0, 2], "e1 gone, e2 landed");
        let branches = db.load_branches("doc-tail").await.expect("load");
        assert_eq!(branches.len(), 1);
        assert_eq!(
            branches[0].data,
            serde_json::json!({ "discarded_sequences": [1] })
        );
    }
}
