use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{bail, Result};
use ciborium::Value as Cbor;
use isomdl::definitions::{
    device_request::NameSpace, helpers::NonEmptyMap, issuer_signed::IssuerSignedItemBytes,
};
use itertools::Itertools;
use openid4vp::core::dcql_query::{
    DcqlCredentialClaimsQuery, DcqlCredentialClaimsQueryPath, DcqlCredentialQuery, DcqlQuery,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::credential::mdoc::{Mdoc, MdocValidityStatus};

#[derive(Debug, Clone, uniffi::Object)]
/// A viable match for the credential request.
pub struct RequestMatch180137 {
    pub credential_id: Uuid,
    pub field_map: FieldMap,
    pub requested_fields: Vec<RequestedField180137>,
    /// Requested elements the credential does not hold, keyed by namespace.
    pub missing_fields: BTreeMap<String, BTreeSet<String>>,
    pub validity_status: MdocValidityStatus,
}

uniffi::custom_newtype!(FieldId180137, String);
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, PartialOrd, Ord, Eq)]
/// Opaque field identifier for internal API mappings.
pub struct FieldId180137(pub String);

#[derive(Debug, Clone, uniffi::Record)]
pub struct RequestedField180137 {
    pub id: FieldId180137,
    pub displayable_name: String,
    pub displayable_value: Option<String>,
    pub selectively_disclosable: bool,
    pub intent_to_retain: bool,
    pub required: bool,
    pub purpose: Option<String>,
}

pub type FieldMap = BTreeMap<FieldId180137, (NameSpace, IssuerSignedItemBytes)>;

#[uniffi::export]
impl RequestMatch180137 {
    pub fn credential_id(&self) -> Uuid {
        self.credential_id
    }

    pub fn requested_fields(&self) -> Vec<RequestedField180137> {
        self.requested_fields.clone()
    }

    pub fn validity_status(&self) -> MdocValidityStatus {
        self.validity_status
    }
}

pub fn parse_request<'l, C>(dcql_query: &DcqlQuery, credentials: C) -> Vec<Arc<RequestMatch180137>>
where
    C: Iterator<Item = &'l Mdoc>,
{
    tracing::debug!("processing request: {:#?}", dcql_query);

    let credential_queries = dcql_query.credentials();
    let credential_query = match credential_queries {
        [] => {
            tracing::warn!("DCQL query contained no credential queries");
            return vec![];
        }
        [credential_query] => credential_query,
        [credential_query, ..] => {
            tracing::warn!("only handling the first credential query");
            credential_query
        }
    };

    credentials
        .filter_map(
            |credential| match find_match(credential_query, credential) {
                Ok(m) => Some(Arc::new(m)),
                Err(e) => {
                    tracing::info!("credential did not match: {e}");
                    None
                }
            },
        )
        .collect()
}

/// Find the match between a DCQL credential query and a credential.
pub fn find_match(
    credential_query: &DcqlCredentialQuery,
    credential: &Mdoc,
) -> Result<RequestMatch180137> {
    let mdoc = credential.document();

    // Check doctype if specified in meta
    if let Some(doc_type) = credential_query
        .meta()
        .get("doctype_value")
        .and_then(|value| value.as_str())
    {
        if doc_type != mdoc.mso.doc_type {
            bail!("the request was not for an mDL: {}", doc_type)
        }
    }

    let mut age_over_mapping = calculate_age_over_mapping(&mdoc.namespaces);

    let mut field_map = FieldMap::new();

    let elements_map: BTreeMap<String, BTreeMap<String, FieldId180137>> = mdoc
        .namespaces
        .iter()
        .map(|(namespace, elements)| {
            (
                namespace.clone(),
                elements
                    .iter()
                    .flat_map(|(element_identifier, element_value)| {
                        let field_id = FieldId180137(Uuid::new_v4().to_string());
                        field_map
                            .insert(field_id.clone(), (namespace.clone(), element_value.clone()));
                        [(element_identifier.clone(), field_id.clone())]
                            .into_iter()
                            .chain(
                                // If there are other age attestations that this element
                                // should respond to, insert virtual elements for each
                                // of those mappings.
                                if namespace == "org.iso.18013.5.1" {
                                    age_over_mapping.remove(element_identifier)
                                } else {
                                    None
                                }
                                .into_iter()
                                .flat_map(|virtual_element_ids| virtual_element_ids.into_iter())
                                .map(move |virtual_element_id| {
                                    (virtual_element_id, field_id.clone())
                                }),
                            )
                    })
                    .collect(),
            )
        })
        .collect();

    ensure_requested_values(credential_query, &elements_map, &field_map)?;

    let mut requested_fields = BTreeMap::new();
    let mut missing_fields = BTreeMap::new();

    'fields: for field in credential_query
        .claims()
        .into_iter()
        .flat_map(|queries| queries.iter())
    {
        let Some(DcqlCredentialClaimsQueryPath::String(namespace)) = field.path().first() else {
            tracing::warn!(
                "no valid namespace provided in query: {:?}",
                field.path().first()
            );
            continue 'fields;
        };
        let Some(DcqlCredentialClaimsQueryPath::String(element_identifier)) = field.path().get(1)
        else {
            tracing::warn!(
                "no valid element identifier provided in query: {:?}",
                field.path().get(1)
            );
            continue 'fields;
        };
        let Some(field_id) = elements_map
            .get(namespace)
            .and_then(|elements| elements.get(element_identifier))
        else {
            missing_fields
                .entry(namespace.clone())
                .or_insert_with(BTreeSet::new)
                .insert(element_identifier.clone());
            continue 'fields;
        };
        let displayable_value = field_map
            .get(field_id)
            .and_then(|value| cbor_to_string(&value.1.as_ref().element_value));

        // Snake case to sentence case.
        let displayable_name = element_identifier
            .split("_")
            .map(|s| {
                let Some(first_letter) = s.chars().next() else {
                    return s.to_string();
                };
                format!("{}{}", first_letter.to_uppercase(), &s[1..])
            })
            .join(" ");

        requested_fields.insert(
            field_id.0.clone(),
            RequestedField180137 {
                id: field_id.clone(),
                displayable_name,
                displayable_value,
                selectively_disclosable: true,
                intent_to_retain: field.intent_to_retain().unwrap_or(false),
                required: true,
                purpose: None,
            },
        );
    }

    let mut seen_age_over_attestations = 0;
    let requested_fields = requested_fields
        .into_values()
        // According to the rules in ISO/IEC 18013-5 Section 7.2.5, don't respond with more
        // than 2 age over attestations.
        .filter(|field| {
            if field.displayable_name.starts_with("age_over_") {
                seen_age_over_attestations += 1;
                seen_age_over_attestations < 3
            } else {
                true
            }
        })
        .collect();

    Ok(RequestMatch180137 {
        credential_id: credential.id(),
        field_map,
        requested_fields,
        missing_fields,
        validity_status: credential.validity_status(),
    })
}

pub(crate) fn ensure_requested_values(
    credential_query: &DcqlCredentialQuery,
    elements_map: &BTreeMap<String, BTreeMap<String, FieldId180137>>,
    field_map: &FieldMap,
) -> Result<()> {
    let missing_or_matching = |claim: &DcqlCredentialClaimsQuery| {
        claim
            .namespace()
            .zip(claim.element_identifier())
            .and_then(|(namespace, element)| elements_map.get(namespace)?.get(element))
            .and_then(|field_id| field_map.get(field_id))
            .is_none_or(|(_, item)| {
                claim.matches_values(|expected| expected.matches_cbor(&item.as_ref().element_value))
            })
    };

    if !credential_query.satisfies_claims(missing_or_matching) {
        bail!("the credential does not satisfy the claim values or claim sets of the query")
    }

    Ok(())
}

pub fn cbor_to_string(cbor: &Cbor) -> Option<String> {
    cbor_to_string_inner(cbor, 3)
}

fn cbor_to_string_inner(cbor: &Cbor, allowed_depth: u8) -> Option<String> {
    if allowed_depth == 0 {
        return None;
    }

    match cbor {
        Cbor::Text(t) => Some(t.clone()),
        Cbor::Integer(integer) => Some(<i128>::from(integer.to_owned()).to_string()),
        Cbor::Float(float) => Some(float.to_string()),
        Cbor::Bool(b) => Some(b.to_string()),
        Cbor::Tag(_, value) => cbor_to_string_inner(value.as_ref(), allowed_depth - 1),
        _ => None,
    }
}

fn age_from_str(s: &str) -> Option<u8> {
    let mut chars = s.chars();
    let first = match chars.next() {
        Some(d @ '0'..='9') => d,
        _ => return None,
    };
    match chars.next() {
        Some(_d @ '0'..='9') => (),
        _ => return None,
    };
    if chars.next().is_some() {
        return None;
    }

    if first == '0' {
        s[1..].parse().ok()
    } else {
        s.parse().ok()
    }
}

pub fn calculate_age_over_mapping(
    namespaces: &NonEmptyMap<String, NonEmptyMap<String, IssuerSignedItemBytes>>,
) -> BTreeMap<String, Vec<String>> {
    let mut age_over_x_elements: Vec<(u8, bool)> = namespaces
        .iter()
        .filter(|(ns, _)| *ns == "org.iso.18013.5.1")
        .flat_map(|(_, elems)| elems.iter())
        .filter_map(|(id, elem)| {
            id.strip_prefix("age_over_")
                .and_then(age_from_str)
                .zip(elem.as_ref().element_value.as_bool())
        })
        .collect();

    age_over_x_elements.sort_by_key(|a| a.0);

    // Transform this mapping from (requested_age -> responded_age) into
    // (responded_age -> requested_age[]]) so that virtual elements for every possible requested_age
    // can be constructed.
    reverse_mapping(age_over_x_elements)
        .into_iter()
        .map(|(request, response)| {
            (
                format!("age_over_{request:02}"),
                format!("age_over_{response:02}"),
            )
        })
        .fold(BTreeMap::new(), |mut acc, (request, response)| {
            if let Some(arr) = acc.get_mut(&response) {
                arr.push(request);
            } else {
                acc.insert(response, vec![request]);
            }
            acc
        })
}

/// Create a reverse mapping of age_over attestation responses, where the key is the requested
/// age and the value is the responding age.
///
/// For example, if we had "age_over_18: true", "age_over_21: true", "age_over_30: false" and
/// "age_over_60: false", then we would want to construct the following mapping:
///
/// 0..=18 -> 18 (requests for age over 0-18 are responded with age_over_18: true)
/// 19..=21 -> 21 (requests for age over 19-21 are responded with age_over_21: true)
/// 22..=29 -> None (requests for age over 22-29 have no response)
/// 30..=59 -> 30 (requests for age over 30-59 are responded with age_over_30: false)
/// 60..=99 -> 30 (requests for age over 30-59 are responded with age_over_30: false)
///
/// This follows the rules defined in ISO/IEC 18013-5 Section 7.2.5.
fn reverse_mapping(age_over_x_elements: Vec<(u8, bool)>) -> BTreeMap<u8, u8> {
    let mut reverse_mapping = BTreeMap::<u8, u8>::new();

    // Starting with the lowest age_over_XX: false claims.
    //
    // Using the above example, before the first iteration the mapping will be:
    // 0..=99 -> None
    //
    // After the first iteration, the mapping will be:
    // 0..=29 -> None
    // 30..=99 -> 30
    //
    // After the second and final iteration, the mapping will be:
    // 0..=29 -> None
    // 30..=59 -> 30
    // 60..=99 -> 60
    for age in age_over_x_elements
        .iter()
        .filter_map(|(age, b)| if !b { Some(age) } else { None })
    {
        for xx in *age..=99 {
            reverse_mapping.insert(xx, *age);
        }
    }

    // Starting with the highest age_over_XX: true claims.
    //
    // Using the above example, before the first iteration the mapping will be:
    // 0..=29 -> None
    // 30..=59 -> 30
    // 60..=99 -> 60
    //
    // After the first iteration, the mapping will be:
    // 0..=21 -> 21
    // 22..=29 -> None
    // 30..=59 -> 30
    // 60..=99 -> 60
    //
    // After the second and final iteration, the mapping will be:
    // 0..=18 -> 18
    // 19..=21 -> 21
    // 22..=29 -> None
    // 30..=59 -> 30
    // 60..=99 -> 60
    for age in age_over_x_elements
        .iter()
        .rev()
        .filter_map(|(age, b)| if *b { Some(age) } else { None })
    {
        for xx in 0..=*age {
            reverse_mapping.insert(xx, *age);
        }
    }

    reverse_mapping
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use openid4vp::core::dcql_query::DcqlQuery;
    use rstest::rstest;
    use serde_json::json;

    use crate::crypto::{KeyAlias, RustTestKeyManager};

    use super::{parse_request, reverse_mapping};

    #[rstest]
    #[case::valid("tests/examples/18013_7_dcql_query.json", 0)]
    #[case::missing("tests/examples/18013_7_dcql_query_age_over_25.json", 1)]
    #[tokio::test]
    async fn mdl_matches_dcql_query(#[case] filepath: &str, #[case] missing_fields: usize) {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias("".to_string());

        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();

        let credentials =
            vec![crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap()];

        let dcql_query: DcqlQuery =
            serde_json::from_reader(std::fs::File::open(filepath).unwrap()).unwrap();

        let request = parse_request(&dcql_query, credentials.iter());

        assert_eq!(request.len(), 1);

        let request = &request[0];
        assert_eq!(request.requested_fields.len(), 12 - missing_fields);
        assert_eq!(request.missing_fields.len(), missing_fields);
    }

    #[rstest]
    #[case::same_value("age_over_18", json!([true]), true)]
    #[case::other_value("age_over_60", json!([true]), false)]
    #[case::nearest_age_same_value("age_over_20", json!([true]), true)]
    #[case::nearest_age_other_value("age_over_65", json!([true]), false)]
    #[case::missing_element("age_over_30", json!([true]), true)]
    #[tokio::test]
    async fn mdl_matches_only_the_requested_values(
        #[case] element: &str,
        #[case] values: serde_json::Value,
        #[case] matches: bool,
    ) {
        let dcql_query = json!({ "credentials": [{
            "id": "mDL",
            "format": "mso_mdoc",
            "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
            "claims": [{ "path": ["org.iso.18013.5.1", element], "values": values }]
        }] });

        assert_eq!(match_count(dcql_query).await, usize::from(matches));
    }

    #[tokio::test]
    async fn extra_path_components_do_not_skip_the_value_check() {
        let dcql_query = json!({ "credentials": [{
            "id": "mDL",
            "format": "mso_mdoc",
            "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
            "claims": [{ "path": ["org.iso.18013.5.1", "age_over_60", "x"], "values": [true] }]
        }] });

        assert_eq!(match_count(dcql_query).await, 0);
    }

    #[tokio::test]
    async fn another_claim_set_can_match_when_one_has_the_wrong_value() {
        let dcql_query = json!({ "credentials": [{
            "id": "mDL",
            "format": "mso_mdoc",
            "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
            "claims": [
                { "id": "age", "path": ["org.iso.18013.5.1", "age_over_60"], "values": [true] },
                { "id": "name", "path": ["org.iso.18013.5.1", "given_name"] }
            ],
            "claim_sets": [["age"], ["name"]]
        }] });

        assert_eq!(match_count(dcql_query).await, 1);
    }

    async fn match_count(dcql_query: serde_json::Value) -> usize {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias("".to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let credential = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();
        let dcql_query: DcqlQuery = serde_json::from_value(dcql_query).unwrap();

        parse_request(&dcql_query, [&credential].into_iter()).len()
    }

    #[test]
    fn age_attestation_mapping() {
        let reverse_mapping =
            reverse_mapping(vec![(18, true), (21, true), (30, false), (60, false)]);
        assert_eq!(reverse_mapping.len(), 92);

        reverse_mapping
            .into_iter()
            .for_each(|(request, response)| match request {
                0..=18 => assert_eq!(response, 18),
                19..=21 => assert_eq!(response, 21),
                30..=59 => assert_eq!(response, 30),
                60..=99 => assert_eq!(response, 60),
                _ => panic!("unexpected value"),
            })
    }
}
