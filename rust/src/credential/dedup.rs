//! Rules for finding duplicate credentials in a wallet.
//!
//! A wallet often receives a credential for something it already holds: a
//! renewed license, a reissued registration. This module decides which stored
//! credentials an incoming one duplicates, and what the wallet should do with
//! them. It does no storage and no I/O. The wallet passes in its rules as data,
//! applies the returned [`DedupPlan`] to its own storage, and owns any user
//! interface.
//!
//! Matching works on claims, not on formats: a rule such as "registration,
//! keyed by VIN" matches the credential whether it arrives as a JWT VC, an
//! SD-JWT VC or an mdoc.
//!
//! Flow:
//! 1. When a credential is saved, the wallet calls [`dedup_key`] and stores the
//!    returned key next to the credential, so later planning decrypts nothing.
//! 2. When a new credential arrives, the wallet calls [`plan_dedup`] with the
//!    stored keys, then carries out [`DedupPlan::action`] on
//!    [`DedupPlan::matches`].
//!
//! Keys are SHA-256 digests, so the stored index holds no claim values such as
//! a VIN or a document number.

use std::{collections::HashMap, sync::Arc};

use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{CredentialFormat, ParsedCredential, ParsedCredentialInner};

/// What happens to stored credentials that an incoming credential duplicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum DedupAction {
    /// Keep every copy.
    KeepAll,
    /// Hide the older copies from use, but keep them recoverable.
    Archive,
    /// Delete the older copies. Wallets should delete them in the same
    /// transaction as the save, so a failed save never loses them.
    Delete,
    /// Let the user decide. Wallets should not block the save on the answer:
    /// save, archive the older copies, then ask.
    Ask,
}

/// How a claim value is normalised before keys are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DedupKeyNormalization {
    /// Compare values exactly as issued.
    Exact,
    /// Trim surrounding whitespace and compare in upper case.
    TrimUppercase,
}

impl DedupKeyNormalization {
    /// The normalised value, or `None` when it is empty after normalisation.
    fn apply(self, raw: &str) -> Option<String> {
        let value = match self {
            Self::Exact => raw.to_string(),
            Self::TrimUppercase => raw.trim().to_uppercase(),
        };
        (!value.is_empty()).then_some(value)
    }
}

/// A rule that says when two credentials are the same.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DedupRule {
    /// Stable name for the rule. Stored with each key and used to look up the
    /// user's preferred action.
    pub id: String,
    /// The rule applies to a credential with any of these types: a W3C VC
    /// type (excluding `VerifiableCredential`), an SD-JWT VC `vct` or an mdoc
    /// doctype.
    pub credential_types: Vec<String>,
    /// Restrict the rule to these formats. `None` applies it to every format.
    pub formats: Option<Vec<CredentialFormat>>,
    /// The claims that identify the credential. Each path is a list of object
    /// keys or array indexes into the credential's claims, as in a DCQL claims
    /// path: `["credentialSubject", "vehicleIdentificationNumber"]`, or
    /// `[namespace, element]` for an mdoc. Several paths form a composite key.
    /// An empty list means one credential per wallet for this rule.
    pub key_claim_paths: Vec<Vec<String>>,
    pub normalization: DedupKeyNormalization,
    pub default_action: DedupAction,
    /// The actions a user preference may choose instead of `default_action`.
    pub allowed_actions: Vec<DedupAction>,
}

impl DedupRule {
    /// The user's preference if this rule allows it, otherwise the default.
    pub fn action_for(&self, user_preference: Option<DedupAction>) -> DedupAction {
        match user_preference {
            Some(action) if self.allowed_actions.contains(&action) => action,
            _ => self.default_action,
        }
    }

    fn applies_to(&self, credential: &ParsedCredential) -> bool {
        if let Some(formats) = &self.formats {
            if !formats.contains(&credential.format()) {
                return false;
            }
        }
        let types = type_values(credential);
        self.credential_types.iter().any(|t| types.contains(t))
    }

    /// The credential's key under this rule, or `None` when any key claim is
    /// missing, empty or not a scalar. A credential without a key is always
    /// kept and never replaces anything.
    fn key_for(&self, credential: &ParsedCredential) -> Option<DedupKey> {
        let mut hasher = Sha256::new();
        hasher.update(self.id.as_bytes());
        for path in &self.key_claim_paths {
            let raw = claim_value(credential, path)?;
            let value = self.normalization.apply(&raw)?;
            // Separator so ["AB", "C"] and ["A", "BC"] hash differently.
            hasher.update([0x1f]);
            hasher.update(value.as_bytes());
        }
        Some(DedupKey {
            rule_id: self.id.clone(),
            key: hex::encode(hasher.finalize()),
        })
    }
}

/// A credential's identity under one rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct DedupKey {
    pub rule_id: String,
    /// Hex SHA-256 digest of the rule id and the normalised key claims.
    pub key: String,
}

/// A stored credential and its key, as the wallet recorded it at save time.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DedupIndexEntry {
    pub credential_id: Uuid,
    pub key: DedupKey,
}

/// The outcome of matching an incoming credential against the wallet.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DedupPlan {
    /// The rule that applied, or `None` when no rule covers this credential.
    pub rule_id: Option<String>,
    /// The incoming credential's key, to store with it once it is saved.
    pub key: Option<DedupKey>,
    /// The action for `matches`. [`DedupAction::KeepAll`] when no rule applied.
    pub action: DedupAction,
    /// Stored credentials the incoming one duplicates.
    pub matches: Vec<Uuid>,
}

/// The credential's key under the first rule that applies to it, or `None`
/// when no rule applies or the credential has no key.
#[uniffi::export]
pub fn dedup_key(credential: Arc<ParsedCredential>, rules: Vec<DedupRule>) -> Option<DedupKey> {
    rules
        .iter()
        .find(|rule| rule.applies_to(&credential))
        .and_then(|rule| rule.key_for(&credential))
}

/// Find the stored credentials that `incoming` duplicates.
///
/// The first rule in `rules` that applies to `incoming` is used, so put more
/// specific rules first. `user_preferences` maps a rule id to the action the
/// user chose. A preference the rule does not allow is ignored.
///
/// `existing` should leave out credentials saved in the same issuance as
/// `incoming`, such as one credential issued in two formats, or they will
/// match each other.
#[uniffi::export]
pub fn plan_dedup(
    incoming: Arc<ParsedCredential>,
    existing: Vec<DedupIndexEntry>,
    rules: Vec<DedupRule>,
    user_preferences: HashMap<String, DedupAction>,
) -> DedupPlan {
    let Some(rule) = rules.iter().find(|rule| rule.applies_to(&incoming)) else {
        return DedupPlan {
            rule_id: None,
            key: None,
            action: DedupAction::KeepAll,
            matches: vec![],
        };
    };

    let action = rule.action_for(user_preferences.get(&rule.id).copied());
    let key = rule.key_for(&incoming);
    let incoming_id = incoming.id();
    let matches = match &key {
        Some(key) => existing
            .iter()
            .filter(|entry| entry.credential_id != incoming_id && &entry.key == key)
            .map(|entry| entry.credential_id)
            .collect(),
        None => vec![],
    };

    DedupPlan {
        rule_id: Some(rule.id.clone()),
        key,
        action,
        matches,
    }
}

/// The type values a rule can match: each W3C VC type, or the single `vct` or
/// doctype.
fn type_values(credential: &ParsedCredential) -> Vec<String> {
    let crate::CredentialType(joined) = credential.r#type();
    match &credential.inner {
        ParsedCredentialInner::JwtVcJson(_)
        | ParsedCredentialInner::JwtVcJsonLd(_)
        | ParsedCredentialInner::LdpVc(_)
        | ParsedCredentialInner::VCDM2SdJwt(_) => joined.split('+').map(String::from).collect(),
        _ => vec![joined],
    }
}

/// The scalar value at `path`, as a string.
fn claim_value(credential: &ParsedCredential, path: &[String]) -> Option<String> {
    let value = match &credential.inner {
        ParsedCredentialInner::MsoMdoc(mdoc) => {
            let [namespace, element] = path else {
                return None;
            };
            mdoc.element_json(namespace, element)?
        }
        _ => {
            let claims = credential.claims_json()?;
            let mut current = claims.as_ref();
            for segment in path {
                current = match current {
                    Value::Object(map) => map.get(segment)?,
                    Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
                    _ => return None,
                };
            }
            current.clone()
        }
    };

    match value {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::json_vc::JsonVc;
    use crate::crypto::{KeyAlias, RustTestKeyManager};

    const VIN_PATH: [&str; 3] = [
        "credentialSubject",
        "vehicle",
        "vehicleIdentificationNumber",
    ];

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|s| s.to_string()).collect()
    }

    fn title_rule() -> DedupRule {
        DedupRule {
            id: "vehicle_title".into(),
            credential_types: vec!["VehicleTitleCredential".into()],
            formats: None,
            key_claim_paths: vec![path(&VIN_PATH)],
            normalization: DedupKeyNormalization::TrimUppercase,
            default_action: DedupAction::Archive,
            allowed_actions: vec![DedupAction::Archive, DedupAction::Ask],
        }
    }

    /// The example vehicle title, with its VIN and types replaced.
    fn title(vin: Option<&str>, types: &[&str]) -> Arc<ParsedCredential> {
        let mut json: Value =
            serde_json::from_str(include_str!("../../tests/examples/vehicle_title.json")).unwrap();
        let vehicle = &mut json["credentialSubject"]["vehicle"];
        match vin {
            Some(vin) => vehicle["vehicleIdentificationNumber"] = Value::from(vin),
            None => {
                vehicle
                    .as_object_mut()
                    .unwrap()
                    .remove("vehicleIdentificationNumber");
            }
        }
        let mut all_types = vec!["VerifiableCredential"];
        all_types.extend_from_slice(types);
        json["type"] = Value::from(all_types);
        ParsedCredential::new_ldp_vc(JsonVc::new_from_json(json.to_string()).unwrap())
    }

    fn vehicle_title(vin: &str) -> Arc<ParsedCredential> {
        title(Some(vin), &["VehicleTitleCredential"])
    }

    fn index(credential: &Arc<ParsedCredential>, rules: &[DedupRule]) -> DedupIndexEntry {
        DedupIndexEntry {
            credential_id: credential.id(),
            key: dedup_key(credential.clone(), rules.to_vec()).unwrap(),
        }
    }

    fn plan(
        incoming: &Arc<ParsedCredential>,
        existing: Vec<DedupIndexEntry>,
        rules: &[DedupRule],
    ) -> DedupPlan {
        plan_dedup(incoming.clone(), existing, rules.to_vec(), HashMap::new())
    }

    #[test]
    fn matches_same_key_after_normalisation() {
        let rules = [title_rule()];
        let old = vehicle_title(" 4y1sl65848z411439 ");
        let other = vehicle_title("1HGCM82633A004352");
        let incoming = vehicle_title("4Y1SL65848Z411439");

        let result = plan(
            &incoming,
            vec![index(&old, &rules), index(&other, &rules)],
            &rules,
        );

        assert_eq!(result.rule_id.as_deref(), Some("vehicle_title"));
        assert_eq!(result.action, DedupAction::Archive);
        assert_eq!(result.matches, vec![old.id()]);
        assert_eq!(result.key, Some(index(&old, &rules).key));
    }

    #[test]
    fn key_holds_no_claim_value() {
        let key = dedup_key(vehicle_title("4Y1SL65848Z411439"), vec![title_rule()]).unwrap();
        assert_eq!(key.key.len(), 64);
        assert!(!key.key.to_uppercase().contains("4Y1SL65848Z411439"));
    }

    #[test]
    fn exact_normalisation_keeps_case() {
        let mut rule = title_rule();
        rule.normalization = DedupKeyNormalization::Exact;
        let rules = [rule];
        let old = vehicle_title("4y1sl65848z411439");
        let incoming = vehicle_title("4Y1SL65848Z411439");

        assert!(plan(&incoming, vec![index(&old, &rules)], &rules)
            .matches
            .is_empty());
    }

    #[test]
    fn never_matches_itself() {
        let rules = [title_rule()];
        let incoming = vehicle_title("4Y1SL65848Z411439");
        assert!(plan(&incoming, vec![index(&incoming, &rules)], &rules)
            .matches
            .is_empty());
    }

    #[test]
    fn missing_or_empty_key_claim_means_no_key() {
        let rules = [title_rule()];
        let old = vehicle_title("4Y1SL65848Z411439");

        for incoming in [
            title(None, &["VehicleTitleCredential"]),
            vehicle_title("   "),
        ] {
            assert_eq!(dedup_key(incoming.clone(), rules.to_vec()), None);
            let result = plan(&incoming, vec![index(&old, &rules)], &rules);
            assert_eq!(result.rule_id.as_deref(), Some("vehicle_title"));
            assert_eq!(result.key, None);
            assert!(result.matches.is_empty());
        }
    }

    #[test]
    fn no_rule_keeps_all() {
        let incoming = title(Some("4Y1SL65848Z411439"), &["SomethingElse"]);
        let result = plan(&incoming, vec![], &[title_rule()]);
        assert_eq!(
            result,
            DedupPlan {
                rule_id: None,
                key: None,
                action: DedupAction::KeepAll,
                matches: vec![],
            }
        );
    }

    #[test]
    fn first_applicable_rule_wins() {
        // A credential carrying a generic and a specific type: the specific
        // rule listed first decides.
        let specific = DedupRule {
            id: "vehicle_registration".into(),
            credential_types: vec!["VehicleRegistrationCredential".into()],
            ..title_rule()
        };
        let generic = DedupRule {
            id: "vehicle".into(),
            credential_types: vec!["VehicleCredential".into()],
            ..title_rule()
        };
        let incoming = title(
            Some("4Y1SL65848Z411439"),
            &["VehicleCredential", "VehicleRegistrationCredential"],
        );

        let result = plan(&incoming, vec![], &[specific, generic]);
        assert_eq!(result.rule_id.as_deref(), Some("vehicle_registration"));
    }

    #[test]
    fn keys_from_different_rules_never_match() {
        let registration = DedupRule {
            id: "vehicle_registration".into(),
            credential_types: vec!["VehicleRegistrationCredential".into()],
            ..title_rule()
        };
        let rules = [title_rule(), registration];
        let old = title(
            Some("4Y1SL65848Z411439"),
            &["VehicleRegistrationCredential"],
        );
        let incoming = vehicle_title("4Y1SL65848Z411439");

        assert!(plan(&incoming, vec![index(&old, &rules)], &rules)
            .matches
            .is_empty());
    }

    #[test]
    fn format_filter_excludes_other_formats() {
        let rule = DedupRule {
            formats: Some(vec![CredentialFormat::MsoMdoc]),
            ..title_rule()
        };
        assert_eq!(plan(&vehicle_title("A"), vec![], &[rule]).rule_id, None);
    }

    #[test]
    fn empty_key_paths_mean_one_per_wallet() {
        let rule = DedupRule {
            key_claim_paths: vec![],
            default_action: DedupAction::Delete,
            allowed_actions: vec![DedupAction::Delete],
            ..title_rule()
        };
        let rules = [rule];
        let a = vehicle_title("AAA");
        let b = vehicle_title("BBB");
        let incoming = vehicle_title("CCC");

        let result = plan(
            &incoming,
            vec![index(&a, &rules), index(&b, &rules)],
            &rules,
        );
        assert_eq!(result.matches, vec![a.id(), b.id()]);
        assert_eq!(result.action, DedupAction::Delete);
    }

    #[test]
    fn composite_key_needs_every_claim() {
        let rule = DedupRule {
            key_claim_paths: vec![
                path(&VIN_PATH),
                path(&["credentialSubject", "vehicle", "vehicleModelDate"]),
            ],
            ..title_rule()
        };
        let rules = [rule];
        let old = vehicle_title("4Y1SL65848Z411439");
        let incoming = vehicle_title("4Y1SL65848Z411439");
        assert_eq!(
            plan(&incoming, vec![index(&old, &rules)], &rules).matches,
            vec![old.id()]
        );

        let missing = DedupRule {
            key_claim_paths: vec![path(&VIN_PATH), path(&["credentialSubject", "nope"])],
            ..title_rule()
        };
        assert_eq!(dedup_key(incoming, vec![missing]), None);
    }

    #[test]
    fn array_index_paths_resolve() {
        let rule = DedupRule {
            key_claim_paths: vec![path(&["type", "1"])],
            ..title_rule()
        };
        assert!(dedup_key(vehicle_title("A"), vec![rule]).is_some());
    }

    #[test]
    fn user_preference_applies_only_when_allowed() {
        let rules = [title_rule()];
        let incoming = vehicle_title("A");
        let prefs = |action| HashMap::from([("vehicle_title".to_string(), action)]);

        let allowed = plan_dedup(
            incoming.clone(),
            vec![],
            rules.to_vec(),
            prefs(DedupAction::Ask),
        );
        assert_eq!(allowed.action, DedupAction::Ask);

        let refused = plan_dedup(incoming, vec![], rules.to_vec(), prefs(DedupAction::Delete));
        assert_eq!(refused.action, DedupAction::Archive);
    }

    #[tokio::test]
    async fn mdoc_keys_come_from_namespace_and_element() {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdoc = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();
        let credential = ParsedCredential::new_mso_mdoc(Arc::new(mdoc));

        let rule = DedupRule {
            id: "mdl".into(),
            credential_types: vec!["org.iso.18013.5.1.mDL".into()],
            formats: None,
            key_claim_paths: vec![path(&["org.iso.18013.5.1", "document_number"])],
            normalization: DedupKeyNormalization::TrimUppercase,
            default_action: DedupAction::Delete,
            allowed_actions: vec![DedupAction::Delete],
        };
        assert!(dedup_key(credential.clone(), vec![rule.clone()]).is_some());

        let wrong_shape = DedupRule {
            key_claim_paths: vec![path(&["org.iso.18013.5.1"])],
            ..rule
        };
        assert_eq!(dedup_key(credential, vec![wrong_shape]), None);
    }
}
