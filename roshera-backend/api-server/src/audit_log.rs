//! The document's audit log: who asked, who decided, and what a person's
//! approval let through, kept apart from the design history.
//!
//! Approval requests, grants, refusals and uses, policy refusals and waivers
//! used to be events on the design timeline. The timeline is rewritten by
//! design: an undo followed by any new action discards the undone tail,
//! truncate cuts it, clear empties it. That rewrote the approval record with
//! it (2026-12-01): an undone change took its `approval.used` away, so the
//! same approval could be spent twice, and a clear erased who had approved
//! what. The audit log is never rewritten:
//!
//! - entries are only appended, in one order per document;
//! - each entry is chained to the one before it by SHA-256 (`prev_hash`,
//!   `hash` over the document, position, time, kind and payload), so an
//!   entry changed, removed or reordered after the fact breaks the chain from
//!   that point, and [`AuditLog::verify`] names where;
//! - it persists in the `audit_log` table (both database backends, insert
//!   only) and is loaded with its document by `durability::boot_replay`,
//!   which serves a server boot and a document switch alike;
//! - undo, truncate and clear do not touch it.
//!
//! Appending is synchronous, because the policy decides on synchronous
//! paths: the entry is chained and held in memory at once, and a worker
//! writes it to the database in order. [`AuditLog::flush`] waits for those
//! writes and reports any that failed.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use session_manager::{AuditEntryRecord, DatabasePersistence};

/// The `prev_hash` of a document's first entry.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// One entry of the audit log, as it is held in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    /// Position in the document's log, from 0, with no gaps.
    pub seq: u64,
    /// When it was recorded.
    pub at: DateTime<Utc>,
    /// The entry kind, e.g. `approval.granted` or `policy.denied`.
    pub kind: String,
    /// The entry's parameters.
    pub params: Value,
    /// The JSON text of `params` that was hashed and stored.
    pub payload: String,
    /// The previous entry's hash ([`GENESIS_HASH`] for the first).
    pub prev_hash: String,
    /// This entry's hash.
    pub hash: String,
}

/// The result of checking a document's chain end to end.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ChainCheck {
    /// The document checked.
    pub document_id: String,
    /// Entries in the log.
    pub entries: u64,
    /// Every entry's position, link and hash check out.
    pub intact: bool,
    /// The first entry that does not check out, with the reason.
    pub broken_at: Option<(u64, String)>,
    /// The last entry's hash ([`GENESIS_HASH`] for an empty log).
    pub head: String,
}

/// The SHA-256, as lowercase hex, that chains one entry to the one before.
/// Every field that says what happened is covered, and each is
/// length-prefixed so no two different entries hash the same input.
pub fn entry_hash(
    document_id: &str,
    seq: u64,
    at_ms: i64,
    kind: &str,
    payload: &str,
    prev_hash: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"roshera.audit.v1");
    for field in [
        document_id,
        &seq.to_string(),
        &at_ms.to_string(),
        kind,
        payload,
        prev_hash,
    ] {
        h.update((field.len() as u64).to_le_bytes());
        h.update(field.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Check a document's entries in order: positions run 0, 1, 2 …, each
/// `prev_hash` is the previous entry's `hash` (the genesis hash first), and
/// each `hash` is recomputed from the stored fields.
fn check_chain(document_id: &str, entries: &[AuditEntry]) -> ChainCheck {
    let mut prev = GENESIS_HASH.to_string();
    let mut broken_at = None;
    for (i, e) in entries.iter().enumerate() {
        let expected_seq = i as u64;
        let reason = if e.seq != expected_seq {
            Some(format!(
                "position {} where {expected_seq} was expected",
                e.seq
            ))
        } else if e.prev_hash != prev {
            Some("its link does not match the previous entry's hash".to_string())
        } else if e.hash
            != entry_hash(
                document_id,
                e.seq,
                e.at.timestamp_millis(),
                &e.kind,
                &e.payload,
                &e.prev_hash,
            )
        {
            Some("its hash does not match its contents".to_string())
        } else {
            None
        };
        if let Some(reason) = reason {
            broken_at = Some((e.seq, reason));
            break;
        }
        prev = e.hash.clone();
    }
    ChainCheck {
        document_id: document_id.to_string(),
        entries: entries.len() as u64,
        intact: broken_at.is_none(),
        broken_at,
        head: entries
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string()),
    }
}

/// What the audit log holds for the live document.
struct Live {
    document_id: String,
    entries: Vec<AuditEntry>,
    /// Why the document's stored log could not be read, if it could not:
    /// then nothing is appended (a fresh chain would silently fork the
    /// stored one) and every decision that needs a record is refused.
    unavailable: Option<String>,
}

enum Write {
    Entry(AuditEntryRecord),
    Flush(oneshot::Sender<Vec<String>>),
}

/// The live document's audit log. See the module documentation.
pub struct AuditLog {
    live: Mutex<Live>,
    writer: mpsc::UnboundedSender<Write>,
}

impl AuditLog {
    /// An empty log for `document_id`, persisting into `database` when
    /// durability is on. Starts the writer task, so call it inside a Tokio
    /// runtime.
    pub fn new(database: Arc<dyn DatabasePersistence + Send + Sync>, document_id: &str) -> Self {
        let (writer, mut queue) = mpsc::unbounded_channel::<Write>();
        tokio::spawn(async move {
            let mut failures: Vec<String> = Vec::new();
            while let Some(write) = queue.recv().await {
                match write {
                    Write::Entry(record) => {
                        if !crate::durability::durability_enabled() {
                            continue;
                        }
                        let failure = match database.append_audit_entry(&record).await {
                            Ok(true) => None,
                            Ok(false) => Some(format!(
                                "audit entry {} of document {} was not stored: that position is \
                                 already taken in the database",
                                record.seq, record.document_id
                            )),
                            Err(e) => Some(format!(
                                "audit entry {} of document {} was not stored: {e}",
                                record.seq, record.document_id
                            )),
                        };
                        if let Some(failure) = failure {
                            tracing::error!(target: "audit", "{failure}");
                            failures.push(failure);
                        }
                    }
                    Write::Flush(reply) => {
                        let _ = reply.send(std::mem::take(&mut failures));
                    }
                }
            }
        });
        Self {
            live: Mutex::new(Live {
                document_id: document_id.to_string(),
                entries: Vec::new(),
                unavailable: None,
            }),
            writer,
        }
    }

    fn live(&self) -> std::sync::MutexGuard<'_, Live> {
        // A poisoned lock means a thread panicked while appending; the chain
        // held is still the last consistent one (an append pushes only after
        // computing every field), so serve it rather than refuse every
        // decision from then on.
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Append an entry recorded now. Answers the entry as chained.
    pub fn append(&self, kind: &str, params: Value) -> Result<AuditEntry, String> {
        self.append_at(kind, params, Utc::now())
    }

    /// Append an entry with the time it happened (also used to carry an
    /// older record over unchanged). Times are kept to the millisecond, as
    /// stored.
    pub fn append_at(
        &self,
        kind: &str,
        params: Value,
        at: DateTime<Utc>,
    ) -> Result<AuditEntry, String> {
        let at_ms = at.timestamp_millis();
        let at = Utc
            .timestamp_millis_opt(at_ms)
            .single()
            .ok_or_else(|| format!("the time of a {kind} entry is out of range"))?;
        let payload = serde_json::to_string(&params)
            .map_err(|e| format!("the {kind} entry could not be written as JSON: {e}"))?;
        let mut live = self.live();
        if let Some(why) = &live.unavailable {
            return Err(format!(
                "the audit log of document {} could not be read, so nothing is recorded \
                 until it can: {why}",
                live.document_id
            ));
        }
        let seq = live.entries.len() as u64;
        let prev_hash = live
            .entries
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string());
        let hash = entry_hash(&live.document_id, seq, at_ms, kind, &payload, &prev_hash);
        let entry = AuditEntry {
            seq,
            at,
            kind: kind.to_string(),
            params,
            payload,
            prev_hash,
            hash,
        };
        let record = AuditEntryRecord {
            document_id: live.document_id.clone(),
            seq: i64::try_from(seq)
                .map_err(|_| format!("the audit log of {} is full", live.document_id))?,
            at_ms,
            kind: entry.kind.clone(),
            payload: entry.payload.clone(),
            prev_hash: entry.prev_hash.clone(),
            hash: entry.hash.clone(),
        };
        // Queued under the lock, so the writer receives entries in chain
        // order.
        self.writer
            .send(Write::Entry(record))
            .map_err(|_| "the audit log's writer has stopped; nothing was recorded".to_string())?;
        live.entries.push(entry.clone());
        Ok(entry)
    }

    /// Every entry of the live document, in order.
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.live().entries.clone()
    }

    /// The live document.
    pub fn document_id(&self) -> String {
        self.live().document_id.clone()
    }

    /// Check the live document's chain end to end.
    pub fn verify(&self) -> ChainCheck {
        let live = self.live();
        check_chain(&live.document_id, &live.entries)
    }

    /// Make `document_id` the live document, holding the entries stored for
    /// it (in position order). The entries are held as stored, whatever the
    /// chain check says: a broken chain is reported by [`Self::verify`],
    /// never repaired or dropped here. An entry whose payload is not JSON is
    /// refused, since nothing could be decided from it.
    pub fn open_document(
        &self,
        document_id: &str,
        records: Vec<AuditEntryRecord>,
    ) -> Result<ChainCheck, String> {
        let mut entries = Vec::with_capacity(records.len());
        for r in records {
            let seq = u64::try_from(r.seq)
                .map_err(|_| format!("audit entry with a negative position {}", r.seq))?;
            let at = Utc
                .timestamp_millis_opt(r.at_ms)
                .single()
                .ok_or_else(|| format!("audit entry {seq} has an out-of-range time"))?;
            let params: Value = serde_json::from_str(&r.payload)
                .map_err(|e| format!("audit entry {seq} ({}) is not JSON: {e}", r.kind))?;
            entries.push(AuditEntry {
                seq,
                at,
                kind: r.kind,
                params,
                payload: r.payload,
                prev_hash: r.prev_hash,
                hash: r.hash,
            });
        }
        let check = check_chain(document_id, &entries);
        let mut live = self.live();
        live.document_id = document_id.to_string();
        live.entries = entries;
        live.unavailable = None;
        Ok(check)
    }

    /// Make `document_id` the live document when its stored log could not be
    /// read (`why`): it holds no entries and refuses every append, so no
    /// decision is made without a record and no second chain is started
    /// beside the stored one.
    pub fn open_document_unavailable(&self, document_id: &str, why: &str) {
        let mut live = self.live();
        live.document_id = document_id.to_string();
        live.entries = Vec::new();
        live.unavailable = Some(why.to_string());
    }

    /// Wait until every entry appended so far has been written, and report
    /// the writes that failed since the last flush.
    pub async fn flush(&self) -> Result<(), String> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(Write::Flush(reply))
            .map_err(|_| "the audit log's writer has stopped".to_string())?;
        let failures = answer
            .await
            .map_err(|_| "the audit log's writer stopped before answering".to_string())?;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

/// `GET /api/audit` -- the live document's audit log, oldest first, with the
/// check of its chain: who asked, who decided, what a person's approval let
/// through, and every policy refusal and waiver.
pub async fn get_audit_log(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> axum::Json<Value> {
    let log = &state.audit_log;
    let entries: Vec<Value> = log
        .entries()
        .into_iter()
        .map(|e| {
            serde_json::json!({
                "seq": e.seq,
                "at": e.at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "kind": e.kind,
                "params": e.params,
                "prev_hash": e.prev_hash,
                "hash": e.hash,
            })
        })
        .collect();
    axum::Json(serde_json::json!({
        "document_id": log.document_id(),
        "chain": log.verify(),
        "entries": entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn memory_db() -> Arc<dyn DatabasePersistence + Send + Sync> {
        let config = session_manager::DatabaseConfig {
            db_type: session_manager::DatabaseType::SQLite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            connect_timeout: 5,
            run_migrations: true,
        };
        Arc::new(
            session_manager::SqliteDatabase::new(&config)
                .await
                .expect("sqlite::memory: initialises"),
        )
    }

    /// Entries chain from the genesis hash, each to the one before; the chain
    /// checks intact; changing any stored field of any entry breaks it at
    /// that entry, and a removed entry breaks it at the next.
    #[tokio::test]
    async fn entries_chain_and_any_change_breaks_the_chain() {
        let log = AuditLog::new(memory_db().await, "doc-a");
        let a = log
            .append("approval.requested", json!({"request_id": "r1"}))
            .expect("append");
        let b = log
            .append("approval.granted", json!({"request_id": "r1"}))
            .expect("append");
        assert_eq!(a.seq, 0);
        assert_eq!(a.prev_hash, GENESIS_HASH);
        assert_eq!(b.seq, 1);
        assert_eq!(b.prev_hash, a.hash);
        assert_ne!(a.hash, b.hash);
        let check = log.verify();
        assert!(check.intact, "{check:?}");
        assert_eq!(check.head, b.hash);

        let entries = log.entries();
        let tamper = |f: &dyn Fn(&mut AuditEntry)| {
            let mut changed = entries.clone();
            f(&mut changed[0]);
            check_chain("doc-a", &changed)
        };
        for (what, broken) in [
            ("kind", tamper(&|e| e.kind = "approval.declined".into())),
            (
                "payload",
                tamper(&|e| e.payload = r#"{"request_id":"r2"}"#.into()),
            ),
            (
                "time",
                tamper(&|e| e.at += chrono::Duration::milliseconds(1)),
            ),
            ("hash", tamper(&|e| e.hash = GENESIS_HASH.into())),
        ] {
            assert_eq!(
                broken.broken_at.as_ref().map(|(seq, _)| *seq),
                Some(0),
                "changing the {what} breaks the chain at entry 0: {broken:?}"
            );
        }
        let removed = check_chain("doc-a", &entries[1..]);
        assert!(!removed.intact, "a removed first entry breaks the chain");
        assert!(
            !check_chain("doc-b", &entries).intact,
            "entries moved to another document do not check out"
        );
    }

    /// What the writer stores reloads as the same chain, and the database
    /// refuses a second entry at a position already taken.
    #[tokio::test]
    async fn the_log_persists_and_reloads_as_the_same_chain() {
        let db = memory_db().await;
        let log = AuditLog::new(db.clone(), "doc-a");
        for k in 0..3 {
            log.append("policy.denied", json!({ "n": k }))
                .expect("append");
        }
        log.flush().await.expect("stored");
        let stored = db.load_audit_entries("doc-a").await.expect("load");
        assert_eq!(stored.len(), 3);
        assert!(db
            .load_audit_entries("doc-b")
            .await
            .expect("load")
            .is_empty());

        let reopened = AuditLog::new(db.clone(), "doc-b");
        let check = reopened
            .open_document("doc-a", stored.clone())
            .expect("open");
        assert!(check.intact, "{check:?}");
        assert_eq!(reopened.entries(), log.entries());

        let mut again = stored[1].clone();
        again.payload = r#"{"n":99}"#.to_string();
        assert!(
            !db.append_audit_entry(&again).await.expect("insert"),
            "position 1 is taken: the database keeps the first entry"
        );
        let reloaded = db.load_audit_entries("doc-a").await.expect("load");
        assert_eq!(reloaded, stored, "the stored log is unchanged");
    }
}
