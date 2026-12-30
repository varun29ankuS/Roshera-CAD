//! What a fillet request asks for besides its radius: the shape of its section,
//! how far along the faces it reaches, how its corners close, and one ball over
//! the face between two others.
//!
//! ```json
//! { "edges": [12], "reach": 2.0, "section": "conic", "rho": 0.6 }
//! { "edges": [12], "radius": 2.0, "section": "curvature_continuous", "center_radius": 1.5 }
//! { "edges": [12, 13, 14], "radius": 1.0, "setback": 3.0 }
//! { "faces": [4, 7], "radius": 3.0 }
//! { "faces": [4, 5, 7] }
//! ```
//!
//! `reach` stands in for `radius`; `faces` for `edges`. Three faces and no radius
//! are a full round of the middle one.

use crate::error_catalog::{ApiError, ErrorCode};
use crate::fillet_payload::MAX_BLEND_DIMENSION;
use geometry_engine::operations::fillet::FilletOptions;
use geometry_engine::operations::section_round::Section;
use geometry_engine::operations::strip_round::Bridge;
use geometry_engine::primitives::face::FaceId;
use serde_json::{Map, Value};

/// The keys this module reads.
const KEYS: [&str; 6] = [
    "section",
    "rho",
    "center_radius",
    "reach",
    "setback",
    "faces",
];

/// The shape a fillet request asks for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilletShape {
    pub section: Section,
    pub reach: Option<f64>,
    pub setback: Option<f64>,
    pub bridge: Bridge,
    /// The faces of a `bridge`: the two it rests on, the one between them in the
    /// middle if it is named.
    pub faces: Vec<FaceId>,
    /// What the request said, for the answer and the broadcast.
    pub said: Map<String, Value>,
}

fn invalid(message: String) -> ApiError {
    ApiError::new(ErrorCode::InvalidParameter, message)
}

fn given<'v>(payload: &'v Value, key: &str) -> Option<&'v Value> {
    payload.get(key).filter(|v| !v.is_null())
}

fn length(payload: &Value, key: &str) -> Result<Option<f64>, ApiError> {
    let Some(v) = given(payload, key) else {
        return Ok(None);
    };
    match v.as_f64() {
        Some(x) if x > 0.0 && x <= MAX_BLEND_DIMENSION => Ok(Some(x)),
        _ => Err(invalid(format!(
            "'{key}' must be a number above 0 and at most {MAX_BLEND_DIMENSION}, got {v}"
        ))),
    }
}

impl FilletShape {
    /// Reads the shape of a request, and refuses what cannot go together.
    pub fn read(payload: &Value) -> Result<Self, ApiError> {
        let name = match given(payload, "section") {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| invalid(format!("'section' must be a string, got {v}")))?,
            ),
        };
        let rho = match given(payload, "rho") {
            None => None,
            Some(v) => Some(
                v.as_f64()
                    .ok_or_else(|| invalid(format!("'rho' must be a number, got {v}")))?,
            ),
        };
        let center = length(payload, "center_radius")?;
        let section = Section::from_parts(name, rho, center).map_err(invalid)?;
        let reach = length(payload, "reach")?;
        let setback = length(payload, "setback")?;
        let sized = ["radius", "radii", "per_edge_overrides"]
            .into_iter()
            .find(|k| given(payload, k).is_some());
        if let (Some(_), Some(other)) = (reach, sized) {
            return Err(invalid(format!(
                "'reach' sets the size, and so does '{other}': give one"
            )));
        }
        let (mut bridge, mut faces) = (Bridge::None, Vec::new());
        if let Some(v) = given(payload, "faces") {
            let ids: Option<Vec<FaceId>> = v.as_array().and_then(|a| {
                a.iter()
                    .map(|f| f.as_u64().and_then(|f| FaceId::try_from(f).ok()))
                    .collect()
            });
            faces = ids
                .filter(|f| f.len() == 2 || f.len() == 3)
                .ok_or_else(|| {
                    invalid(format!(
                        "'faces' must be the ids of the two faces to round between, or of those \
                         with the one between them in the middle, got {v}"
                    ))
                })?;
            if given(payload, "edges").is_some() {
                return Err(invalid(
                    "'faces' rounds over the face between them, 'edges' along edges: give one"
                        .to_string(),
                ));
            }
            bridge =
                match (sized, faces.len()) {
                    (Some("radius"), _) => Bridge::Ball,
                    (None, 3) => Bridge::Full,
                    (None, _) => return Err(invalid(
                        "a round between two faces needs a 'radius'; without one, name the face \
                         between them too for a full round"
                            .to_string(),
                    )),
                    (Some(other), _) => {
                        return Err(invalid(format!(
                            "a round between faces is one ball: give 'radius', not '{other}'"
                        )))
                    }
                };
        }
        let said = KEYS
            .into_iter()
            .filter_map(|k| Some((k.to_string(), given(payload, k)?.clone())))
            .collect();
        Ok(FilletShape {
            section,
            reach,
            setback,
            bridge,
            faces,
            said,
        })
    }

    /// The radius a request without one is read with: what it asks for sets the
    /// true one.
    pub fn stand_in(&self) -> Option<f64> {
        self.reach.or((self.bridge == Bridge::Full).then_some(1.0))
    }

    /// `options` with this shape.
    pub fn on(&self, options: FilletOptions) -> FilletOptions {
        FilletOptions {
            section: self.section,
            reach: self.reach,
            setback: self.setback,
            bridge: self.bridge,
            ..options
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(v: Value) -> Result<FilletShape, String> {
        FilletShape::read(&v).map_err(|e| format!("{e:?}"))
    }

    #[test]
    fn a_plain_request_is_the_ball() {
        let plain = read(json!({"edges": [1], "radius": 2.0})).expect("plain");
        assert_eq!(plain, FilletShape::default());
        assert_eq!(plain.stand_in(), None);
    }

    #[test]
    fn each_shape_is_read() {
        let conic = json!({"edges": [1], "reach": 2.0, "section": "conic", "rho": 0.6});
        let conic = read(conic).expect("conic");
        assert_eq!(conic.section, Section::Conic { rho: 0.6 });
        assert_eq!((conic.reach, conic.stand_in()), (Some(2.0), Some(2.0)));
        assert_eq!(conic.said.len(), 3);
        let ball = read(json!({"faces": [4, 7], "radius": 3.0})).expect("ball");
        assert_eq!((ball.bridge, ball.faces), (Bridge::Ball, vec![4, 7]));
        let full = read(json!({"faces": [4, 5, 7]})).expect("full");
        assert_eq!((full.bridge, full.stand_in()), (Bridge::Full, Some(1.0)));
        let corner = read(json!({"edges": [1], "radius": 1.0, "setback": 3.0}));
        assert_eq!(corner.expect("corner").setback, Some(3.0));
    }

    #[test]
    fn what_cannot_go_together_is_refused() {
        for (v, why) in [
            (json!({"section": "conic"}), "rho"),
            (json!({"section": "oval"}), "oval"),
            (json!({"rho": 0.5}), "conic"),
            (json!({"reach": 1.0, "radius": 1.0}), "give one"),
            (json!({"reach": -1.0}), "reach"),
            (json!({"setback": "x"}), "setback"),
            (json!({"faces": [1, 2]}), "radius"),
            (json!({"faces": [1], "radius": 1.0}), "faces"),
            (json!({"faces": [1, 2], "radii": [1.0]}), "one ball"),
            (
                json!({"faces": [1, 2], "radius": 1.0, "edges": [3]}),
                "give one",
            ),
        ] {
            let said = read(v.clone()).expect_err("refused");
            assert!(said.contains(why), "{v}: {said}");
        }
    }
}
