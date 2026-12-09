//! HTTP idempotency for mutating endpoints.
//!
//! Roshera positions itself as an agent runtime for geometry. Agents,
//! unlike interactive humans, retry on every transient failure: dropped
//! WebSocket frames, container restarts, cold caches, even simple
//! "I didn't see a response yet, try again" loops in higher-level
//! planners. Without idempotency, the second `POST /api/geometry`
//! quietly creates a *second* sphere and the model drifts from the
//! agent's mental model in a way that is almost impossible to debug
//! after the fact.
//!
//! This module implements `Idempotency-Key`-scoped response caching for
//! every mutating route, following the IETF draft
//! "draft-ietf-httpapi-idempotency-key-header" with two pragmatic
//! deviations:
//!
//! The header value is a *component* of the cache key, never the key
//! itself: it is a client-chosen opaque string, so the entry is scoped
//! to `(principal, method, path-and-query, header value)` — see
//! [`CacheKey`].
//!
//! 1. **Bodies are fingerprinted, not just keys.** When the same key is
//!    seen twice with a different request body the server replies with
//!    `409 CONFLICT` rather than silently replaying the old response.
//!    This catches the common agent bug where a planner reuses a key
//!    across logically different commands.
//! 2. **5xx responses are not cached.** A transient kernel failure
//!    must be retryable; caching it would lock the agent out of the
//!    operation forever. Definitive answers (2xx, 4xx) are cached.
//!
//! Wiring lives in `main.rs::build_router`; agents see the behaviour
//! without any per-handler code. The cache is in-memory by design —
//! idempotency windows are short (24 h) and the SaaS deployment runs
//! one process per tenant, so distributed coherence is out of scope
//! for this layer. When that changes, swap `IdempotencyStore`'s inner
//! `DashMap` for a Redis-backed store; the public API does not move.

use crate::auth_middleware::AuthInfo;
use crate::error_catalog::{ApiError, ErrorCode};
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Request, State},
    http::{header::HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use dashmap::DashMap;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

/// Header agents send to declare an idempotency window. Per the IETF
/// draft, values are opaque UTF-8 strings up to 255 bytes; we enforce
/// that ceiling to bound the cache key size.
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// Header set on replayed responses so agents can distinguish a
/// re-execution from a fresh one. Required for agent self-debugging:
/// if an agent sees `Idempotency-Replayed: true`, it knows the kernel
/// state already reflects this command and another retry won't move
/// it forward.
pub const IDEMPOTENCY_REPLAYED_HEADER: &str = "idempotency-replayed";

/// Hard cap on a buffered request body. Above this we refuse the
/// request with 413; agents must split large payloads. Set to 4 MiB
/// which is well above any legitimate geometry command.
const MAX_BUFFERED_BODY: usize = 4 * 1024 * 1024;

/// How long a cached response stays addressable. 24 hours mirrors the
/// IETF draft's recommendation and is long enough for any sane agent
/// retry policy without unbounded memory growth.
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Maximum length of an idempotency key value. Defends the DashMap
/// against pathological keys without restricting real-world usage
/// (UUIDs are 36 bytes, request IDs typically <64).
const MAX_KEY_LEN: usize = 255;

/// Hard cap on cached entries. Bounds memory regardless of TTL: lazy
/// per-key eviction only fires when the agent re-fetches that key, but
/// a planner that emits a fresh UUID per command would never re-fetch
/// — without this cap the map grows linearly with command volume
/// until the 24 h TTL window closes. 50_000 entries × ~10 KiB typical
/// JSON response ≈ 500 MiB worst-case footprint, which is the budget
/// the api-server reserves for idempotency state on a single tenant.
/// Tests may construct a smaller store via `with_capacity` to exercise
/// the eviction path quickly.
const DEFAULT_MAX_ENTRIES: usize = 50_000;

/// Fraction of `max_entries` to retain after a forced eviction. When a
/// sweep cannot satisfy the cap by dropping expired entries alone, the
/// oldest entries are evicted until len() ≤ max_entries * RETAIN_NUM /
/// RETAIN_DEN. Trimming 20% (4/5 retention) amortises sweep cost over
/// the next 20% of inserts so the steady-state-at-cap insert path is
/// O(1) amortised even though each individual sweep is O(n log n).
const RETAIN_NUM: usize = 4;
const RETAIN_DEN: usize = 5;

/// Who is retrying. An `Idempotency-Key` is opaque and client-chosen,
/// so two unrelated callers routinely pick the same string; without
/// this component of the key, the second caller reads the first
/// caller's response body verbatim and never reaches the kernel.
///
/// [`Principal::Anonymous`] is a variant rather than a reserved user-id
/// string precisely so it cannot be impersonated: no value of
/// `AuthInfo::user_id` can alias it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Principal {
    /// An authenticated caller, identified by `AuthInfo::user_id`. Two
    /// credentials for the same user (a JWT and an API key) are the
    /// same principal on purpose — a retry that swaps transport is
    /// still the same command from the same caller.
    User(String),
    /// No `AuthInfo` in request extensions. Reachable on routes the
    /// auth layer exempts; those requests share one anonymous scope,
    /// still separated from each other by method and path.
    Anonymous,
}

/// What an `Idempotency-Key` actually names.
///
/// The client key alone is NOT an identity: it is a client-chosen
/// opaque string whose uniqueness is guaranteed only within whatever
/// scope that client had in mind. Keying the cache on it alone lets one
/// request's response answer a completely different request — a key
/// reused across routes replays `POST /api/timeline/checkpoint`'s 201
/// in answer to `POST /api/assemblies/{id}/solve`, and the solve never
/// runs while the agent is told it did.
///
/// The key is therefore the four facts that together identify one
/// command: **who** asked ([`Principal`]), **what** they asked
/// (`method` + `target`), and **which attempt** it is (`client_key`).
///
/// `target` is the request target — `Uri::path_and_query()`, so the
/// query string is **inside** the key. A query parameter changes what a
/// mutating call does (`POST /x?mode=a` is not `POST /x?mode=b`), the
/// route matcher ignores it, and the body fingerprint hashes the body
/// alone and so does not cover it either. Were the query excluded, the
/// cache key would be the only thing that could tell those two calls
/// apart, and it would say they are the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    principal: Principal,
    method: Method,
    target: String,
    client_key: String,
}

/// One cached HTTP response, indexed by [`CacheKey`]. Stored
/// fully materialised (status + headers we care about + body) so a
/// replay is a single map lookup followed by a clone — no async work,
/// no kernel re-entry.
#[derive(Debug, Clone)]
struct CachedResponse {
    /// 64-bit fingerprint of the original request body. Compared on
    /// replay to detect "same key, different body" conflicts.
    request_fingerprint: u64,
    /// Status the original handler returned. Replayed verbatim.
    status: StatusCode,
    /// `Content-Type` header value, if the original response carried
    /// one. Preserved so JSON clients keep parsing JSON.
    content_type: Option<HeaderValue>,
    /// Full response body, already materialised to bytes.
    body: Bytes,
    /// When this entry was inserted; used for TTL eviction. We use
    /// `Instant` rather than `SystemTime` because we only care about
    /// elapsed time, not wall-clock alignment.
    inserted_at: Instant,
}

/// Concurrent, in-memory store of [`CacheKey`] → cached response.
///
/// Cloning is cheap (`Arc<DashMap>`), so a single instance is shared
/// across the whole `AppState`. Eviction is two-tier:
/// 1. **Lazy TTL** on `get`: stale entries are dropped on access.
/// 2. **Bounded sweep** on `insert`: when `len() >= max_entries`, all
///    expired entries are dropped first; if that fails to make room,
///    the oldest entries by `inserted_at` are evicted down to a
///    retention floor (`RETAIN_NUM / RETAIN_DEN` of the cap). The
///    floor amortises sweep cost: each sweep is O(n log n) but only
///    fires once per `(1 - retention) * cap` inserts, giving O(1)
///    amortised steady-state insert cost.
#[derive(Debug)]
pub struct IdempotencyStore {
    entries: DashMap<CacheKey, CachedResponse>,
    max_entries: usize,
    /// Time-to-live for cached entries. Defaults to `CACHE_TTL` in
    /// production; tests use a short value so the sweep path can be
    /// exercised without subtracting a 24 h `Duration` from
    /// `Instant::now()` — that subtraction underflows on Windows,
    /// where the monotonic clock's origin is process start rather
    /// than system boot, so the saturating arithmetic returns `None`
    /// and a stale-marker construction is impossible.
    ttl: Duration,
}

impl Default for IdempotencyStore {
    fn default() -> Self {
        Self {
            entries: DashMap::new(),
            max_entries: DEFAULT_MAX_ENTRIES,
            ttl: CACHE_TTL,
        }
    }
}

impl IdempotencyStore {
    /// Create an empty store with the production cap. Wrapped in `Arc`
    /// by the caller (see `AppState::new` in `main.rs`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty store with a custom entry cap. Used by tests
    /// that want to exercise the eviction path without inserting tens
    /// of thousands of entries.
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_entries,
            ttl: CACHE_TTL,
        }
    }

    /// Test-only constructor: like `with_capacity` but with a tunable
    /// TTL. Allows the eviction tests to mark entries as expired
    /// without backwards-subtracting a 24 h `Duration` from
    /// `Instant::now()`, which underflows the monotonic clock on
    /// Windows.
    #[cfg(test)]
    pub fn with_capacity_and_ttl(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: DashMap::new(),
            max_entries,
            ttl,
        }
    }

    /// Look up a key. Returns the cached entry only if it has not
    /// expired; expired entries are dropped on the way out so the
    /// cache stays bounded under steady-state agent traffic.
    fn get(&self, key: &CacheKey) -> Option<CachedResponse> {
        let now = Instant::now();
        let cached = self.entries.get(key).map(|e| e.value().clone());
        if let Some(ref c) = cached {
            if now.duration_since(c.inserted_at) > self.ttl {
                self.entries.remove(key);
                return None;
            }
        }
        cached
    }

    /// Insert a fresh response. Overwrites any expired entry that
    /// happened to share the key. When the cap is reached this kicks
    /// off a sweep (see `sweep_for_capacity`) so the cache size stays
    /// bounded even when every agent emits a fresh UUID per command.
    fn insert(&self, key: CacheKey, value: CachedResponse) {
        if self.entries.len() >= self.max_entries {
            self.sweep_for_capacity();
        }
        self.entries.insert(key, value);
    }

    /// Bounded sweep used by `insert` when the cap is reached.
    ///
    /// Two passes:
    /// 1. Collect-then-remove every entry past `CACHE_TTL`. If this
    ///    drops `len()` below `max_entries` we stop here.
    /// 2. Otherwise sort the surviving entries by `inserted_at` and
    ///    evict the oldest until `len() <= max_entries * RETAIN_NUM
    ///    / RETAIN_DEN`. The retention floor (default 80%) leaves
    ///    headroom for the next 20% of inserts so we don't sweep on
    ///    every subsequent call.
    ///
    /// Both passes collect keys before mutating to avoid holding a
    /// DashMap iterator across `.remove()` calls (which can deadlock
    /// the per-shard locks on contention).
    fn sweep_for_capacity(&self) {
        let now = Instant::now();
        let expired: Vec<CacheKey> = self
            .entries
            .iter()
            .filter(|e| now.duration_since(e.value().inserted_at) > self.ttl)
            .map(|e| e.key().clone())
            .collect();
        for k in &expired {
            self.entries.remove(k);
        }
        if self.entries.len() < self.max_entries {
            return;
        }

        // Still at cap → force-evict oldest entries down to the
        // retention floor. Saturating arithmetic keeps the floor
        // sensible even if a future caller passes max_entries = 0.
        let floor = self
            .max_entries
            .saturating_mul(RETAIN_NUM)
            .saturating_div(RETAIN_DEN.max(1));
        let mut by_age: Vec<(CacheKey, Instant)> = self
            .entries
            .iter()
            .map(|e| (e.key().clone(), e.value().inserted_at))
            .collect();
        by_age.sort_by_key(|(_, t)| *t);
        let to_drop = by_age.len().saturating_sub(floor);
        for (k, _) in by_age.into_iter().take(to_drop) {
            self.entries.remove(&k);
        }
    }

    /// Number of live entries — exposed for tests and `/health`-style
    /// introspection. Includes expired-but-not-yet-swept entries; in
    /// practice the difference is negligible.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `len() == 0`; required by clippy when `len` is public.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The configured entry cap. Exposed for `/health`-style
    /// introspection so operators can see headroom at a glance.
    pub fn capacity(&self) -> usize {
        self.max_entries
    }
}

/// Compute a stable 64-bit fingerprint of the request body. Used only
/// to detect "same key, different body" conflicts; it is not a
/// cryptographic check, so `DefaultHasher` is sufficient and avoids
/// pulling sha2/blake3 into the workspace for one feature.
fn fingerprint(body: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    body.hash(&mut h);
    h.finish()
}

/// Whether this HTTP method mutates kernel state. GET/HEAD/OPTIONS are
/// pass-throughs — caching their responses here would shadow whatever
/// caching policy the route's handler chose.
fn is_mutating(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// Tower/axum middleware. Mounted via
/// `Router::layer(middleware::from_fn_with_state(...))` in `main.rs`.
///
/// Behavioural contract:
/// - No `Idempotency-Key` header → pass through, no caching.
/// - Non-mutating method → pass through, no caching.
/// - The cache is keyed on [`CacheKey`], not on the header alone: the
///   same header value seen from a different principal, method, path or
///   query string is a different command and MISSES, so it is served
///   fresh rather than answered with an unrelated response.
/// - Key present + cache hit + matching body → replay cached response
///   with `Idempotency-Replayed: true`.
/// - Key present + cache hit + different body → `409 CONFLICT` with
///   a JSON body explaining the mismatch.
/// - Key present + cache miss → run inner handler, cache 2xx/4xx
///   responses, forward the response upstream.
/// - 5xx responses are forwarded but never cached, so transient
///   failures stay retryable.
/// - Body larger than `MAX_BUFFERED_BODY` → `413 PAYLOAD TOO LARGE`.
pub async fn idempotency_layer(
    State(store): State<Arc<IdempotencyStore>>,
    request: Request,
    next: Next,
) -> Response {
    // Only intercept mutating verbs; reads are out of scope.
    if !is_mutating(request.method()) {
        return next.run(request).await;
    }

    // Extract & validate the key. Absent header is allowed — the
    // endpoint is still callable without idempotency, just without
    // protection. Empty / over-long keys are rejected loudly so an
    // agent learns its bug instead of silently bypassing the cache.
    let raw_key = request
        .headers()
        .get(HeaderName::from_static(IDEMPOTENCY_KEY_HEADER))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let client_key = match raw_key {
        None => return next.run(request).await,
        Some(s) if s.is_empty() => {
            return ApiError::new(
                ErrorCode::IdempotencyKeyEmpty,
                "Idempotency-Key header was present but empty",
            )
            .into_response();
        }
        Some(s) if s.len() > MAX_KEY_LEN => {
            return ApiError::new(
                ErrorCode::IdempotencyKeyTooLong,
                format!("Idempotency-Key exceeds {MAX_KEY_LEN} bytes"),
            )
            .into_response();
        }
        Some(s) => s,
    };

    // Scope the client's opaque key to the command it actually names.
    // The auth layer is mounted OUTSIDE this one (`main.rs`: auth ->
    // rate_limit -> idempotency), so on any non-exempt route the
    // `AuthInfo` extension is already present; an exempt route lands on
    // `Principal::Anonymous` and is still separated by method and
    // target. Read before `into_parts()` consumes the request.
    //
    // `path_and_query()` keeps the query string in the key. It is
    // `None` only for a URI carrying no path component at all (the
    // authority form a CONNECT uses, which never reaches an axum
    // route); falling back to `path()` there keeps the key well-formed
    // without inventing a target the request did not carry.
    let uri = request.uri();
    let target = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| uri.path().to_string());
    let key = CacheKey {
        principal: request
            .extensions()
            .get::<AuthInfo>()
            .map(|info| Principal::User(info.user_id.clone()))
            .unwrap_or(Principal::Anonymous),
        method: request.method().clone(),
        target,
        client_key,
    };

    // Buffer the body so we can fingerprint it AND replay it into the
    // inner service. axum 0.7 hands us a streaming body; we collect
    // it once with a hard cap.
    let (parts, body) = request.into_parts();
    let body_bytes = match to_bytes(body, MAX_BUFFERED_BODY).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::new(
                ErrorCode::IdempotencyBodyTooLarge,
                format!(
                    "Request body exceeds the {MAX_BUFFERED_BODY}-byte \
                     limit imposed by the idempotency layer"
                ),
            )
            .into_response();
        }
    };
    let fp = fingerprint(&body_bytes);

    // Cache lookup. Hit path is a single DashMap read + a clone of
    // already-materialised bytes; we do not re-enter the kernel.
    if let Some(cached) = store.get(&key) {
        if cached.request_fingerprint == fp {
            return replay(cached);
        }
        return ApiError::new(
            ErrorCode::IdempotencyKeyReused,
            "Idempotency-Key reused with a different request body. \
             Use a fresh key for a new command.",
        )
        .with_hint("Generate a fresh UUID per logical command.")
        .into_response();
    }

    // Cache miss → reconstruct the request and forward to the inner
    // service. The inner handler sees an unmodified request.
    let request = Request::from_parts(parts, Body::from(body_bytes));
    let response = next.run(request).await;

    // Capture the response so we can both cache it and pass it on.
    // 5xx is forwarded as-is, never cached: agents must be free to
    // retry transient kernel failures.
    if response.status().is_server_error() {
        return response;
    }

    let (resp_parts, resp_body) = response.into_parts();
    let resp_bytes = match to_bytes(resp_body, MAX_BUFFERED_BODY).await {
        Ok(b) => b,
        Err(_) => {
            // Response too large to cache — emit it as-is, but skip
            // caching. Practically only happens for streamed exports.
            return ApiError::new(
                ErrorCode::IdempotencyResponseTooLarge,
                "Response body exceeded idempotency buffer limit",
            )
            .into_response();
        }
    };

    let content_type = resp_parts
        .headers
        .get(axum::http::header::CONTENT_TYPE)
        .cloned();
    store.insert(
        key,
        CachedResponse {
            request_fingerprint: fp,
            status: resp_parts.status,
            content_type,
            body: resp_bytes.clone(),
            inserted_at: Instant::now(),
        },
    );

    Response::from_parts(resp_parts, Body::from(resp_bytes))
}

/// Build the response sent on a cache hit. Status and content-type
/// match the original; the only difference is the
/// `Idempotency-Replayed: true` marker so callers can tell.
fn replay(cached: CachedResponse) -> Response {
    let mut builder = Response::builder().status(cached.status);
    if let Some(ct) = cached.content_type {
        builder = builder.header(axum::http::header::CONTENT_TYPE, ct);
    }
    builder
        .header(
            IDEMPOTENCY_REPLAYED_HEADER,
            HeaderValue::from_static("true"),
        )
        .body(Body::from(cached.body))
        // The builder only fails on programmer errors (invalid header
        // names we control); falling back to a structured 500 is fine.
        .unwrap_or_else(|_| {
            ApiError::new(
                ErrorCode::IdempotencyReplayFailed,
                "Failed to construct cached response",
            )
            .into_response()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_middleware::AuthInfo;
    use axum::{routing::post, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    /// Build a `POST /echo` carrying the `AuthInfo` extension that the
    /// global `auth_middleware` would already have inserted by the time
    /// this layer runs — the auth layer is mounted OUTSIDE idempotency
    /// (`main.rs`: auth -> rate_limit -> idempotency), so on a real
    /// request the extension is always there before we look.
    fn request_as(user_id: &str, key: &'static str, body: &'static str) -> Request {
        request_to(user_id, "/echo", key, body)
    }

    /// `request_as` with an explicit target, so a test can vary the path
    /// or the query string while holding the principal, key and body
    /// fixed.
    fn request_to(user_id: &str, uri: &str, key: &'static str, body: &'static str) -> Request {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(IDEMPOTENCY_KEY_HEADER, key)
            .body(Body::from(body))
            .unwrap();
        req.extensions_mut().insert(AuthInfo {
            user_id: user_id.to_string(),
            session_id: None,
            permissions: vec![],
            roles: vec![],
            is_api_key: false,
            principal: session_manager::PrincipalKind::Human,
            rejected_credential: None,
        });
        req
    }

    /// A cache key for the store-level eviction tests, which exercise
    /// capacity and TTL rather than scoping: one anonymous principal on
    /// one route, varying only the client-supplied key.
    fn cache_key(client_key: &str) -> CacheKey {
        CacheKey {
            principal: Principal::Anonymous,
            method: Method::POST,
            target: "/echo".to_string(),
            client_key: client_key.to_string(),
        }
    }

    /// Counter handler: returns the call count as JSON. Used to prove
    /// the inner handler is (or is not) invoked on replay.
    fn counter_app(store: Arc<IdempotencyStore>, counter: Arc<AtomicUsize>) -> Router {
        async fn handler(
            axum::extract::State(c): axum::extract::State<Arc<AtomicUsize>>,
            body: String,
        ) -> Response {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            let payload = serde_json::json!({ "calls": n, "echo": body });
            (StatusCode::OK, axum::Json(payload)).into_response()
        }

        Router::new()
            .route("/echo", post(handler))
            .with_state(counter)
            .layer(axum::middleware::from_fn_with_state(
                store,
                idempotency_layer,
            ))
    }

    #[tokio::test]
    async fn no_key_passes_through_unchanged() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let r1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/echo")
                    .body(Body::from("a"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r2 = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/echo")
                    .body(Body::from("a"))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(r1.status(), StatusCode::OK);
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "without an Idempotency-Key the inner handler must run every time"
        );
        assert_eq!(store.len(), 0, "store stays empty without a key");
    }

    #[tokio::test]
    async fn same_key_same_body_replays_once() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let mk = |body: &'static str| {
            Request::builder()
                .method(Method::POST)
                .uri("/echo")
                .header(IDEMPOTENCY_KEY_HEADER, "k1")
                .body(Body::from(body))
                .unwrap()
        };

        let r1 = app.clone().oneshot(mk("hello")).await.unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert!(r1.headers().get(IDEMPOTENCY_REPLAYED_HEADER).is_none());

        let r2 = app.oneshot(mk("hello")).await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(
            r2.headers()
                .get(IDEMPOTENCY_REPLAYED_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("true"),
            "second call must be marked as a replay"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "inner handler must run exactly once across two retries"
        );
    }

    /// An idempotency key scopes ONE command on ONE route. Reusing it
    /// on a different path — the exact bug an agent hits when its
    /// planner mints one key per *turn* rather than per *command* —
    /// must miss the cache and execute the second route for real.
    /// Replaying `POST /api/timeline/checkpoint`'s 201 in answer to
    /// `POST /api/assemblies/{id}/solve` would tell the agent the solve
    /// ran when it never did: the kernel lying by omission.
    #[tokio::test]
    async fn different_route_same_key_same_body_must_not_replay() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));

        async fn handler(
            axum::extract::State(c): axum::extract::State<Arc<AtomicUsize>>,
            body: String,
        ) -> Response {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "calls": n, "echo": body })),
            )
                .into_response()
        }

        let app = Router::new()
            .route("/checkpoint", post(handler))
            .route("/solve", post(handler))
            .with_state(counter.clone())
            .layer(axum::middleware::from_fn_with_state(
                store.clone(),
                idempotency_layer,
            ));

        let mk = |uri: &'static str| {
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(IDEMPOTENCY_KEY_HEADER, "k1")
                .body(Body::from("{}"))
                .unwrap()
        };

        let r1 = app.clone().oneshot(mk("/checkpoint")).await.unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = app.oneshot(mk("/solve")).await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert!(
            r2.headers().get(IDEMPOTENCY_REPLAYED_HEADER).is_none(),
            "a key reused on a different path must MISS, not replay the \
             first route's response"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "the second route's handler must actually run"
        );
    }

    /// A query string is part of what a mutating call asks for, so
    /// `POST /echo?mode=a` and `POST /echo?mode=b` are two different
    /// operations even from the same principal with the same body. The
    /// route matcher ignores the query, so both land on one handler and
    /// only the cache key can tell them apart.
    #[tokio::test]
    async fn different_query_same_key_same_body_must_not_replay() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let r1 = app
            .clone()
            .oneshot(request_to("user-a", "/echo?mode=a", "k1", "{}"))
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = app
            .oneshot(request_to("user-a", "/echo?mode=b", "k1", "{}"))
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert!(
            r2.headers().get(IDEMPOTENCY_REPLAYED_HEADER).is_none(),
            "a key reused with a different query string must MISS — the \
             body fingerprint does not cover the query, so nothing else \
             would catch it"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "the second query must execute the handler for real"
        );
    }

    /// The same key from two different principals is two different
    /// commands. Replaying user A's response to user B is both a wrong
    /// answer and a cross-tenant data leak: B reads A's response body
    /// verbatim without ever touching the kernel.
    #[tokio::test]
    async fn different_principal_same_key_must_not_replay() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let r1 = app
            .clone()
            .oneshot(request_as("user-a", "k1", "{}"))
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = app.oneshot(request_as("user-b", "k1", "{}")).await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert!(
            r2.headers().get(IDEMPOTENCY_REPLAYED_HEADER).is_none(),
            "user B must never receive user A's cached response"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "user B's request must execute the handler for real"
        );
    }

    /// Control for the two tests above: scoping the key must not break
    /// the behaviour the layer exists for. Same principal, same route,
    /// same key, same body → exactly one execution and an explicit
    /// replay marker on the second call.
    #[tokio::test]
    async fn same_principal_same_route_same_key_still_replays() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let r1 = app
            .clone()
            .oneshot(request_as("user-a", "k1", "{}"))
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        assert!(r1.headers().get(IDEMPOTENCY_REPLAYED_HEADER).is_none());

        let r2 = app.oneshot(request_as("user-a", "k1", "{}")).await.unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        assert_eq!(
            r2.headers()
                .get(IDEMPOTENCY_REPLAYED_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("true"),
            "an authenticated retry of the same command must still replay"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "the handler must run exactly once for one principal's retry"
        );
    }

    #[tokio::test]
    async fn same_key_different_body_returns_conflict() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store.clone(), counter.clone());

        let mk = |body: &'static str| {
            Request::builder()
                .method(Method::POST)
                .uri("/echo")
                .header(IDEMPOTENCY_KEY_HEADER, "k1")
                .body(Body::from(body))
                .unwrap()
        };

        let r1 = app.clone().oneshot(mk("hello")).await.unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let r2 = app.oneshot(mk("world")).await.unwrap();
        assert_eq!(
            r2.status(),
            StatusCode::CONFLICT,
            "reusing a key with a different body must surface as 409"
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "the conflicting second call must NOT execute the handler"
        );
    }

    #[tokio::test]
    async fn empty_key_is_rejected() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        let app = counter_app(store, counter.clone());

        let req = Request::builder()
            .method(Method::POST)
            .uri("/echo")
            .header(IDEMPOTENCY_KEY_HEADER, "")
            .body(Body::from("x"))
            .unwrap();
        let r = app.oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn get_requests_pass_through_without_caching() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));
        // Reuse the counter handler but mounted at GET to prove the
        // layer skips read methods even when a key is present.
        async fn handler(
            axum::extract::State(c): axum::extract::State<Arc<AtomicUsize>>,
        ) -> Response {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "calls": n })),
            )
                .into_response()
        }
        let app = Router::new()
            .route("/r", axum::routing::get(handler))
            .with_state(counter.clone())
            .layer(axum::middleware::from_fn_with_state(
                store.clone(),
                idempotency_layer,
            ));

        let mk = || {
            Request::builder()
                .method(Method::GET)
                .uri("/r")
                .header(IDEMPOTENCY_KEY_HEADER, "k1")
                .body(Body::empty())
                .unwrap()
        };
        let _ = app.clone().oneshot(mk()).await.unwrap();
        let _ = app.oneshot(mk()).await.unwrap();
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "GET must be invoked every time even with an Idempotency-Key"
        );
        assert_eq!(store.len(), 0);
    }

    /// Verify the `insert`-time cap evicts when the store reaches its
    /// configured ceiling. With a 4-entry cap and 80% retention, the
    /// 5th insert must drop the oldest entries down to 3 (the floor)
    /// before adding the new one — final len() is 4 entries, not 5.
    #[test]
    fn insert_evicts_when_cap_reached() {
        let store = IdempotencyStore::with_capacity(4);
        // Stagger `inserted_at` so the sort in sweep_for_capacity has
        // a deterministic oldest-to-newest ordering. Without the
        // sleep two inserts can land on the same `Instant` tick on
        // fast machines and the eviction order becomes non-
        // deterministic, which would flake the test.
        for i in 0..4 {
            store.insert(
                cache_key(&format!("k{i}")),
                CachedResponse {
                    request_fingerprint: i as u64,
                    status: StatusCode::OK,
                    content_type: None,
                    body: Bytes::new(),
                    inserted_at: Instant::now(),
                },
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(store.len(), 4, "first 4 inserts fit under the cap");

        // 5th insert triggers sweep. No expired entries (TTL=24h),
        // so force-eviction kicks in: floor = 4 * 4/5 = 3 retained,
        // then the new entry brings len back to 4.
        store.insert(
            cache_key("k4"),
            CachedResponse {
                request_fingerprint: 4,
                status: StatusCode::OK,
                content_type: None,
                body: Bytes::new(),
                inserted_at: Instant::now(),
            },
        );
        assert_eq!(
            store.len(),
            4,
            "at cap, sweep retains the floor and admits the new entry"
        );
        assert!(
            store.entries.contains_key(&cache_key("k4")),
            "the just-inserted entry must survive the sweep"
        );
        assert!(
            !store.entries.contains_key(&cache_key("k0")),
            "the oldest entry must be the one evicted"
        );
    }

    /// When the sweep finds enough expired entries to free space, the
    /// force-eviction branch must NOT fire — recently-inserted live
    /// entries should survive even at the cap.
    ///
    /// Originally constructed stale entries by subtracting `CACHE_TTL`
    /// from `Instant::now()`; that path returns `None` on Windows,
    /// where the monotonic clock's origin is process start. The test
    /// now uses a millisecond TTL via `with_capacity_and_ttl` and
    /// busy-sleeps just long enough to push the "stale" entries past
    /// the cutoff, then inserts the "live" entries after the cutoff
    /// has passed.
    #[test]
    fn sweep_prefers_expired_over_oldest() {
        let ttl = Duration::from_millis(10);
        let store = IdempotencyStore::with_capacity_and_ttl(4, ttl);
        // Two entries inserted at "now", which will become stale once
        // we sleep past the TTL.
        for i in 0..2 {
            store.entries.insert(
                cache_key(&format!("stale{i}")),
                CachedResponse {
                    request_fingerprint: i as u64,
                    status: StatusCode::OK,
                    content_type: None,
                    body: Bytes::new(),
                    inserted_at: Instant::now(),
                },
            );
        }
        // Wait past the TTL so the "stale" entries qualify for sweep.
        // Comfortably > TTL to absorb scheduler jitter on Windows.
        std::thread::sleep(ttl * 5);
        // Two live entries inserted after the sleep — these are fresh
        // relative to the now-current `Instant::now()`.
        for i in 0..2 {
            store.entries.insert(
                cache_key(&format!("live{i}")),
                CachedResponse {
                    request_fingerprint: 10 + i as u64,
                    status: StatusCode::OK,
                    content_type: None,
                    body: Bytes::new(),
                    inserted_at: Instant::now(),
                },
            );
        }
        assert_eq!(store.len(), 4);

        // 5th insert: sweep should drop both stale entries, freeing
        // enough room that the force-eviction branch never runs.
        store.insert(
            cache_key("fresh"),
            CachedResponse {
                request_fingerprint: 99,
                status: StatusCode::OK,
                content_type: None,
                body: Bytes::new(),
                inserted_at: Instant::now(),
            },
        );
        assert!(store.entries.contains_key(&cache_key("live0")));
        assert!(store.entries.contains_key(&cache_key("live1")));
        assert!(store.entries.contains_key(&cache_key("fresh")));
        assert!(!store.entries.contains_key(&cache_key("stale0")));
        assert!(!store.entries.contains_key(&cache_key("stale1")));
    }

    #[tokio::test]
    async fn server_errors_are_not_cached() {
        let store = Arc::new(IdempotencyStore::new());
        let counter = Arc::new(AtomicUsize::new(0));

        async fn handler(
            axum::extract::State(c): axum::extract::State<Arc<AtomicUsize>>,
        ) -> Response {
            c.fetch_add(1, Ordering::SeqCst);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({"success": false})),
            )
                .into_response()
        }

        let app = Router::new()
            .route("/fail", post(handler))
            .with_state(counter.clone())
            .layer(axum::middleware::from_fn_with_state(
                store.clone(),
                idempotency_layer,
            ));

        let mk = || {
            Request::builder()
                .method(Method::POST)
                .uri("/fail")
                .header(IDEMPOTENCY_KEY_HEADER, "k1")
                .body(Body::from("x"))
                .unwrap()
        };
        let r1 = app.clone().oneshot(mk()).await.unwrap();
        let r2 = app.oneshot(mk()).await.unwrap();

        assert_eq!(r1.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(r2.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "5xx responses must not be cached so retries can still recover"
        );
        assert_eq!(store.len(), 0);
    }
}
