//! The path encoding of a [`RequestedField`], and its resolution to the
//! claims it names in a JSON credential (OID4VP 1.0 §7.1).
//!
//! A path is its DCQL claims path pointer with each component
//! base64url-encoded (array indices as their decimal string) and joined by
//! commas. A `null` component, which selects every element of an array, is
//! [`WILDCARD_SEGMENT`]. Apps treat paths as opaque strings: they pass back
//! the paths of [`RequestedField`]s as the selected fields.
//!
//! [`RequestedField`]: super::permission_request::RequestedField

use base64::{engine::general_purpose::URL_SAFE, Engine as _};
use openid4vp::core::dcql_query::DcqlCredentialClaimsQueryPath as PathComponent;
use serde_json::Value as Json;
use ssi::JsonPointerBuf;

/// Marks a `null` claims path component. `*` is not a base64url character,
/// so it cannot be mistaken for an encoded component.
const WILDCARD_SEGMENT: &str = "*";

/// Encode a claims path pointer as a requested field path.
pub(crate) fn encode_field_path(path: &[PathComponent]) -> String {
    path.iter()
        .map(|component| match component {
            PathComponent::String(key) => URL_SAFE.encode(key),
            PathComponent::Integer(index) => URL_SAFE.encode(index.to_string()),
            PathComponent::Null => WILDCARD_SEGMENT.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// A component of a decoded requested field path. An array index is not
/// told apart from an object key once encoded, so both decode to `Key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FieldPathComponent {
    Key(String),
    Wildcard,
}

/// Why a requested field path could not be decoded.
#[derive(Debug, thiserror::Error)]
#[error("invalid requested field path component {0:?}")]
pub(crate) struct FieldPathError(String);

/// Decode a requested field path, as produced by [`encode_field_path`].
pub(crate) fn decode_field_path(field: &str) -> Result<Vec<FieldPathComponent>, FieldPathError> {
    field
        .split(',')
        .map(|segment| {
            if segment == WILDCARD_SEGMENT {
                return Ok(FieldPathComponent::Wildcard);
            }
            URL_SAFE
                .decode(segment)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(FieldPathComponent::Key)
                .ok_or_else(|| FieldPathError(segment.to_owned()))
        })
        .collect()
}

/// The JSON pointers (RFC 6901) of every claim a decoded requested field
/// path selects in `credential`, with wildcards expanded to each array
/// index. Elements lacking the rest of the path drop out, as in §7.1.1.
pub(crate) fn field_pointers(
    credential: &Json,
    path: &[FieldPathComponent],
) -> Vec<JsonPointerBuf> {
    let mut selected: Vec<(&Json, String)> = vec![(credential, String::new())];

    for component in path {
        selected = selected
            .into_iter()
            .flat_map(|(element, pointer)| -> Vec<(&Json, String)> {
                match (component, element) {
                    (FieldPathComponent::Key(key), Json::Object(object)) => object
                        .get(key)
                        .map(|child| (child, push_pointer(&pointer, key)))
                        .into_iter()
                        .collect(),
                    (FieldPathComponent::Key(index), Json::Array(items)) => index
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| items.get(i))
                        .map(|child| (child, push_pointer(&pointer, index)))
                        .into_iter()
                        .collect(),
                    (FieldPathComponent::Wildcard, Json::Array(items)) => items
                        .iter()
                        .enumerate()
                        .map(|(i, child)| (child, push_pointer(&pointer, &i.to_string())))
                        .collect(),
                    _ => vec![],
                }
            })
            .collect();
    }

    selected
        .into_iter()
        .filter_map(|(_, pointer)| JsonPointerBuf::new(pointer).ok())
        .collect()
}

/// Append a reference token to a JSON pointer, escaping it (RFC 6901 §3).
fn push_pointer(pointer: &str, token: &str) -> String {
    format!("{pointer}/{}", token.replace('~', "~0").replace('/', "~1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path(value: Json) -> Vec<PathComponent> {
        serde_json::from_value(value).unwrap()
    }

    fn pointers(credential: &Json, path: &[FieldPathComponent]) -> Vec<String> {
        field_pointers(credential, path)
            .into_iter()
            .map(|pointer| pointer.to_string())
            .collect()
    }

    #[test]
    fn paths_without_null_keep_their_encoding() {
        assert_eq!(
            encode_field_path(&path(json!(["address", "street_address"]))),
            format!(
                "{},{}",
                URL_SAFE.encode("address"),
                URL_SAFE.encode("street_address")
            )
        );
        assert_eq!(
            encode_field_path(&path(json!(["degrees", 1]))),
            format!("{},{}", URL_SAFE.encode("degrees"), URL_SAFE.encode("1"))
        );
    }

    #[test]
    fn field_paths_keep_null_components() {
        let decoded =
            decode_field_path(&encode_field_path(&path(json!(["degrees", null, "type"])))).unwrap();
        assert_eq!(
            decoded,
            vec![
                FieldPathComponent::Key("degrees".into()),
                FieldPathComponent::Wildcard,
                FieldPathComponent::Key("type".into()),
            ]
        );

        let credential = json!({
            "degrees": [
                { "type": "Bachelor of Science" },
                { "university": "University of Betelgeuse" },
                { "type": "Master of Science" }
            ]
        });
        assert_eq!(
            pointers(&credential, &decoded),
            ["/degrees/0/type", "/degrees/2/type"]
        );
    }

    #[test]
    fn field_pointers_resolve_indices_and_escape_keys() {
        let credential = json!({ "a/b": { "c~d": ["x", "y"] } });
        let decoded =
            decode_field_path(&encode_field_path(&path(json!(["a/b", "c~d", 1])))).unwrap();
        assert_eq!(pointers(&credential, &decoded), ["/a~1b/c~0d/1"]);

        let missing = decode_field_path(&encode_field_path(&path(json!(["nope"])))).unwrap();
        assert!(pointers(&credential, &missing).is_empty());
    }

    #[test]
    fn invalid_segments_are_refused() {
        assert!(decode_field_path("not base64!").is_err());
    }
}
