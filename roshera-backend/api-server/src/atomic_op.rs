//! Every modelling route is all or nothing.
//!
//! A route that changes the model used to change the LIVE model step by step
//! (make the solid, place it, record it, mesh it) and could answer an error
//! after any of them: the box that failed to be placed stayed at the origin,
//! the cutter of a refused cut stayed beside the part, the first of two
//! fillets stayed rounded, a revolve with no mesh stayed on the timeline.
//! CADGenBench run 101 ended with 28 bodies its agent could not clear.
//!
//! Here the whole operation -- the kernel calls, the checks, the display mesh
//! -- runs on a copy of the model while the model's write lock is held. The
//! copy becomes the live model only when all of it succeeded; its timeline
//! records, uuid mapping and name land with it, under the same lock and with
//! no `await` in between, so a request dropped by its client cannot stop
//! half-way either. On any error, or a panic in the kernel, the copy is
//! dropped and the live model, the timeline and the registry were never
//! touched.
//!
//! The copy is the kernel's own [`ModelSnapshot`], the one
//! [`crate::bounded_exec`] runs booleans on; the records are held by the same
//! [`SwapGatedRecorder`]. The difference is the lock: a boolean may run for a
//! minute, so it computes off the lock and refuses the swap if the model
//! moved; the operations here are short, so they keep the lock and can never
//! lose a race.

use std::sync::Arc;

use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation};
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::tessellation::{tessellate_solid, TessellationParams, TriangleMesh};
use uuid::Uuid;

use crate::bounded_exec::{land, ModelHandle, SwapGatedRecorder};
use crate::error_catalog::ApiError;
use crate::AppState;

/// Run `op` on a copy of the model and make the copy the live model only if
/// it succeeds. `commit` runs under the same lock, on the model as it now is:
/// everything outside the model that belongs to the change (uuid mapping,
/// consolidated records, registries) goes there.
pub(crate) async fn atomic_model_op<T, E: From<ApiError>>(
    model_handle: &ModelHandle,
    op: impl FnOnce(&mut BRepModel) -> Result<T, E>,
    commit: impl FnOnce(&T, &BRepModel),
) -> Result<T, E> {
    let mut live = model_handle.write().await;
    let gated = live
        .recorder
        .clone()
        .map(|recorder| Arc::new(SwapGatedRecorder::new(recorder)));
    let mut copy = BRepModel::new();
    ModelSnapshot::take(&live).restore(&mut copy);
    copy.attach_recorder(
        gated
            .as_ref()
            .map(|g| Arc::clone(g) as Arc<dyn OperationRecorder>),
    );
    let value = op(&mut copy)?;
    #[cfg(test)]
    fault::check()?;
    land(&mut live, copy, gated.as_deref());
    commit(&value, &live);
    Ok(value)
}

/// A solid's display mesh, or the typed refusal of a solid that has none.
pub(crate) fn display_mesh(
    model: &BRepModel,
    solid_id: SolidId,
) -> Result<(TriangleMesh, u64), ApiError> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| ApiError::solid_not_found(solid_id))?;
    let started = std::time::Instant::now();
    let mesh = tessellate_solid(solid, model, &TessellationParams::default());
    let elapsed = started.elapsed().as_millis() as u64;
    if mesh.triangles.is_empty() {
        return Err(ApiError::tessellation_empty(solid_id, mesh.vertices.len()));
    }
    Ok((mesh, elapsed))
}

/// Run `op` with the records its kernel calls make discarded: the caller
/// records one self-contained step for the whole build instead.
pub(crate) fn without_inner_records<T>(
    model: &mut BRepModel,
    op: impl FnOnce(&mut BRepModel) -> T,
) -> T {
    let recorder = model.recorder.clone();
    let _suppressed = recorder
        .as_deref()
        .map(crate::csketch::RecorderSuppressGuard::new);
    op(model)
}

/// What [`create_solid`] built.
pub(crate) struct NewSolid<X> {
    pub id: SolidId,
    pub mesh: TriangleMesh,
    pub tessellation_ms: u64,
    /// The public uuid it is registered under.
    pub uuid: Uuid,
    /// The name written on the solid, when it has one.
    pub name: Option<String>,
    /// What the build answered beside the solid.
    pub extra: X,
}

/// What a [`create_solid`] build hands back.
pub(crate) struct Build<X> {
    pub id: SolidId,
    /// The one consolidated step of a build whose inner records are
    /// discarded ([`without_inner_records`]); `None` when the kernel's own
    /// records are the history.
    pub record: Option<RecordedOperation>,
    pub extra: X,
}

impl Build<()> {
    /// A build the kernel recorded itself.
    pub(crate) fn recorded(id: SolidId) -> Self {
        Build {
            id,
            record: None,
            extra: (),
        }
    }
}

/// Make one new solid, all or nothing: build it, mesh it, and only then
/// record it, map it to a fresh uuid and name it. `name` is the name a person
/// or agent chose, or a generated one the route has always written; `None`
/// leaves the solid unnamed.
pub(crate) async fn create_solid<X>(
    state: &AppState,
    model_handle: &ModelHandle,
    name: impl FnOnce(SolidId) -> Option<String>,
    build: impl FnOnce(&mut BRepModel) -> Result<Build<X>, ApiError>,
) -> Result<NewSolid<X>, ApiError> {
    let uuid = Uuid::new_v4();
    let (new, _) = atomic_model_op(
        model_handle,
        |model| {
            let Build {
                id,
                mut record,
                extra,
            } = build(model)?;
            if let Some(record) = record.as_mut() {
                model.stamp_allocation(record);
            }
            let (mesh, tessellation_ms) = display_mesh(model, id)?;
            let name = name(id);
            if let (Some(name), Some(solid)) = (&name, model.solids.get_mut(id)) {
                solid.name = Some(name.clone());
            }
            let new = NewSolid {
                id,
                mesh,
                tessellation_ms,
                uuid,
                name,
                extra,
            };
            Ok::<_, ApiError>((new, record))
        },
        |(new, record), model| {
            if let Some(record) = record {
                if let Err(e) = state.timeline_recorder.record(record.clone()) {
                    tracing::warn!(kind = %record.kind, error = %e, "step not recorded");
                }
            }
            state.register_id_mapping_in(model_handle, uuid, new.id);
            if let Some(name) = &new.name {
                crate::record_set_name(state, model.allocation_space, new.id, name);
            }
        },
    )
    .await?;
    Ok(new)
}

/// What [`modify_solid`] left: the solid's id (the kernel may have given it a
/// new one), its mesh, and what the operation answered.
pub(crate) struct Modified<X> {
    pub id: SolidId,
    pub mesh: TriangleMesh,
    pub tessellation_ms: u64,
    pub extra: X,
}

/// Change one solid in place, all or nothing. The part keeps its uuid: when
/// the kernel gave the result a new id, the uuid is re-pointed under the same
/// lock, so no request ever finds it naming a solid that is gone.
pub(crate) async fn modify_solid<X>(
    state: &AppState,
    model_handle: &ModelHandle,
    uuid: Uuid,
    op: impl FnOnce(&mut BRepModel) -> Result<(SolidId, X), ApiError>,
) -> Result<Modified<X>, ApiError> {
    atomic_model_op(
        model_handle,
        |model| {
            let (id, extra) = op(model)?;
            let (mesh, tessellation_ms) = display_mesh(model, id)?;
            Ok(Modified {
                id,
                mesh,
                tessellation_ms,
                extra,
            })
        },
        |done, _| {
            if state.get_local_id(&uuid) != Some(done.id) {
                state.unregister_id_mapping(&uuid);
                state.register_id_mapping_in(model_handle, uuid, done.id);
            }
        },
    )
    .await
}

/// Test-only: fail an operation at its last moment, when everything it does
/// has been done to the copy. One test drives every modelling route through
/// it and checks that nothing is left (`failed_ops_tests`).
#[cfg(test)]
pub(crate) mod fault {
    use crate::error_catalog::{ApiError, ErrorCode};

    tokio::task_local! {
        /// Set for a request whose operation must fail; counts the times it
        /// did, so a route that never came through here is caught.
        pub(crate) static FAIL_AT_COMMIT: std::sync::Arc<std::sync::atomic::AtomicUsize>;
    }

    /// The label of an import whose certification task must fail: an import
    /// finishes on a task of its own, where the task-local above is not seen.
    pub(crate) const FAILING_IMPORT: &str = "import-that-cannot-be-certified";

    pub(crate) async fn fail_import(label: Option<&str>) -> Result<(), tokio::task::JoinError> {
        if label != Some(FAILING_IMPORT) {
            return Ok(());
        }
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        task.await
    }

    pub(super) const MESSAGE: &str = "injected failure before commit";

    pub(crate) fn check() -> Result<(), ApiError> {
        match FAIL_AT_COMMIT.try_with(|n| n.fetch_add(1, std::sync::atomic::Ordering::SeqCst)) {
            Ok(_) => Err(ApiError::new(ErrorCode::KernelError, MESSAGE)),
            Err(_) => Ok(()),
        }
    }
}
