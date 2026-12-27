//! `SHELL_BASED_SURFACE_MODEL` (ISO 10303-42): a part stored as skins, not
//! as a solid.
//!
//! `SHELL_BASED_SURFACE_MODEL('label', (#shell, …))`, the item of a
//! `MANIFOLD_SURFACE_SHAPE_REPRESENTATION`. A `CLOSED_SHELL` among them
//! bounds a volume, so it is read as the solid it encloses, exactly as a
//! `MANIFOLD_SOLID_BREP` of that shell would be (and certified like one: a
//! skin that does not close is reported unsound). An `OPEN_SHELL` bounds
//! nothing: it stays a shell and the report says it is no part of a solid.
//!
//! Root phase, so every solid the file states outright is already built: a
//! closed shell one of them owns is that solid, not a second copy.

use ruststep::ast::Record;

use geometry_engine::primitives::shell::ShellType;
use geometry_engine::primitives::solid::Solid;

use crate::formats::step::{
    context::ImportContext,
    diagnostics::{Severity, Warning},
    dispatch::{EntityDispatch, EntityHandler, HandlerOutcome, Phase},
    registry::EntityRegistry,
};

use super::super::tier1::params;
use super::super::tier1::topology::resolve_shell;

const SHELL_BASED_SURFACE_MODEL: &str = "SHELL_BASED_SURFACE_MODEL";

/// `SHELL_BASED_SURFACE_MODEL('label', (#shell, …))`.
struct ShellBasedSurfaceModelHandler;
/// Static binding consumed by [`register`].
static SHELL_BASED_SURFACE_MODEL_HANDLER: ShellBasedSurfaceModelHandler =
    ShellBasedSurfaceModelHandler;

impl EntityHandler for ShellBasedSurfaceModelHandler {
    fn names(&self) -> &'static [&'static str] {
        &[SHELL_BASED_SURFACE_MODEL]
    }
    fn phase(&self) -> Phase {
        Phase::Root
    }
    fn handle(
        &self,
        instance: u64,
        record: &Record,
        registry: &EntityRegistry,
        dispatch: &EntityDispatch,
        ctx: &mut ImportContext<'_>,
    ) -> HandlerOutcome {
        let refs = params::record_fields(&record.parameter, SHELL_BASED_SURFACE_MODEL, instance)
            .and_then(|fields| match fields.get(1) {
                Some(list) => params::as_entity_ref_list(
                    list,
                    SHELL_BASED_SURFACE_MODEL,
                    instance,
                    "sbsm_boundary",
                ),
                None => Ok(Vec::new()),
            });
        let refs = match refs {
            Ok(r) => r,
            Err(e) => {
                ctx.report.push_warning(e.into_warning());
                return HandlerOutcome::Failed {
                    message: "bad shell list".into(),
                };
            }
        };

        let mut solids = Vec::new();
        let mut open = Vec::new();
        let mut lost = Vec::new();
        for shell_ref in refs {
            let Some(shell_id) = resolve_shell(shell_ref, registry, dispatch, ctx) else {
                lost.push(format!("#{shell_ref}"));
                continue;
            };
            let Some(shell) = ctx.model.shells.get(shell_id) else {
                lost.push(format!("#{shell_ref}"));
                continue;
            };
            if shell.shell_type != ShellType::Closed {
                open.push(format!("#{shell_ref} ({} faces)", shell.faces.len()));
                continue;
            }
            let owner = ctx.model.solids.iter().find_map(|(id, s)| {
                (s.outer_shell == shell_id || s.inner_shells.contains(&shell_id)).then_some(id)
            });
            solids.push(match owner {
                Some(id) => id,
                None => ctx.model.solids.add(Solid::new(0, shell_id)),
            });
        }

        let mut say = |severity, message| {
            ctx.report.push_warning(Warning {
                severity,
                entity: SHELL_BASED_SURFACE_MODEL.into(),
                instance: Some(instance),
                message,
            })
        };
        if !solids.is_empty() {
            say(
                Severity::Info,
                format!(
                    "the file stores surfaces, not a solid; {} closed skin(s) read as the solid \
                     each encloses",
                    solids.len()
                ),
            );
        }
        if !open.is_empty() {
            say(
                Severity::Warn,
                format!(
                    "{} open surface(s) bound no volume and are no part of any solid: {}",
                    open.len(),
                    open.join(", ")
                ),
            );
        }
        if !lost.is_empty() {
            say(
                Severity::Warn,
                format!("shell(s) {} unresolved; dropped", lost.join(", ")),
            );
        }
        ctx.caches.surface_model_solids.insert(instance, solids);
        HandlerOutcome::Resolved
    }
}

/// Register the surface-model handler.
pub fn register(dispatch: &mut EntityDispatch) {
    dispatch.register(&SHELL_BASED_SURFACE_MODEL_HANDLER);
}
