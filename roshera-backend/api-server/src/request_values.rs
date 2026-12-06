//! Strict reading of numeric request values (A8, 2026-12-06).
//!
//! Handlers used to read coordinates as `a[i].as_f64().unwrap_or(0.0)`: a
//! string, a `null`, a boolean or an object in a coordinate silently became
//! 0, so `"center": ["10", 0, 0]` built at the origin and the response said
//! nothing. These helpers refuse instead, with a typed 400
//! (`invalid_parameter`) that names the exact field and index — the same
//! posture `nurbs_loft` already took for its section points. A default is
//! applied only where the caller OMITS an optional field, and the call site
//! states that default.

use crate::error_catalog::{ApiError, ErrorCode};
use serde_json::{json, Value};

fn refuse(field: &str, what: String) -> ApiError {
    ApiError::new(ErrorCode::InvalidParameter, format!("'{field}' {what}"))
        .with_details(json!({ "parameter": field }))
}

/// One finite number, or a 400 naming `field`.
pub(crate) fn finite_f64(value: &Value, field: &str) -> Result<f64, ApiError> {
    match value.as_f64() {
        Some(x) if x.is_finite() => Ok(x),
        _ => Err(refuse(
            field,
            format!("must be a finite number, got {value}"),
        )),
    }
}

/// Exactly three finite numbers from a JSON array, or a 400 naming the
/// offending element (`field[i]`) or the wrong length.
pub(crate) fn vec3_elements(field: &str, a: &[Value]) -> Result<[f64; 3], ApiError> {
    if a.len() != 3 {
        return Err(refuse(
            field,
            format!("must be an array of 3 numbers, got {} elements", a.len()),
        ));
    }
    Ok([
        finite_f64(&a[0], &format!("{field}[0]"))?,
        finite_f64(&a[1], &format!("{field}[1]"))?,
        finite_f64(&a[2], &format!("{field}[2]"))?,
    ])
}

/// A 3-vector value (an array of three finite numbers), or a 400.
pub(crate) fn vec3_value(value: &Value, field: &str) -> Result<[f64; 3], ApiError> {
    match value.as_array() {
        Some(a) => vec3_elements(field, a),
        None => Err(refuse(
            field,
            format!("must be an array of 3 numbers, got {value}"),
        )),
    }
}

/// An OPTIONAL 3-vector member `key` of `obj`: absent → `default` (the
/// caller's documented default); present — including `null` — must be
/// three finite numbers. `field` is the name used in errors (e.g.
/// `rotation.center` for `key = "center"` inside `rotation`).
pub(crate) fn optional_vec3(
    obj: &Value,
    key: &str,
    field: &str,
    default: [f64; 3],
) -> Result<[f64; 3], ApiError> {
    match obj.get(key) {
        None => Ok(default),
        Some(v) => vec3_value(v, field),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_of(e: &ApiError) -> String {
        e.details
            .as_ref()
            .and_then(|d| d["parameter"].as_str())
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn non_numbers_are_refused_by_name_never_read_as_zero() {
        for bad in [json!("10"), json!(null), json!(true), json!({}), json!([1])] {
            let e = vec3_elements("center", &[json!(1.0), bad.clone(), json!(2.0)])
                .expect_err("a non-number coordinate must be refused");
            assert_eq!(e.code, ErrorCode::InvalidParameter, "{bad}");
            assert_eq!(field_of(&e), "center[1]", "{bad}");
        }
        assert_eq!(
            vec3_elements("v", &[json!(1), json!(-2.5), json!(0)]).ok(),
            Some([1.0, -2.5, 0.0])
        );
    }

    #[test]
    fn wrong_length_and_non_arrays_are_refused() {
        let e = vec3_elements("axis", &[json!(1), json!(2)]).expect_err("2 elements");
        assert_eq!(field_of(&e), "axis");
        let e = vec3_value(&json!("1,2,3"), "axis").expect_err("a string");
        assert_eq!(field_of(&e), "axis");
    }

    #[test]
    fn only_an_absent_optional_takes_its_default() {
        let obj = json!({ "center": null, "other": [1, 2, 3] });
        assert_eq!(
            optional_vec3(&obj, "missing", "missing", [7.0, 8.0, 9.0]).ok(),
            Some([7.0, 8.0, 9.0])
        );
        let e = optional_vec3(&obj, "center", "rotation.center", [0.0; 3])
            .expect_err("an explicit null is not an omission");
        assert_eq!(field_of(&e), "rotation.center");
        assert_eq!(
            optional_vec3(&obj, "other", "other", [0.0; 3]).ok(),
            Some([1.0, 2.0, 3.0])
        );
    }
}
