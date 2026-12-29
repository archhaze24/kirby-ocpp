//! The OCPP 2.0.1 payload layer.
//!
//! [`types`] holds the shared structures and enumerations, [`messages`] the
//! typed requests, responses and action markers. Both are independent of the
//! OCPP 1.6 definitions in [`crate::ocpp::types`] and [`crate::ocpp::messages`],
//! even where names overlap.
//!
//! The markers implement the same [`Action`](crate::ocpp::action::Action),
//! [`OutboundAction`](crate::ocpp::action::OutboundAction) and
//! [`InboundAction`](crate::ocpp::action::InboundAction) traits as the 1.6
//! ones. Direction is relative to the charge station, also when the CSMS
//! sends the message.
//!
//! The 2.0.1 JSON schemas, not these structs, define validity. A payload is
//! validated as raw JSON first and decoded afterwards, so decoding is
//! deliberately lenient: unknown fields outside `customData` are not rejected
//! here. Actions without a typed payload are carried as raw JSON.

pub mod messages;
pub mod raw;
pub mod registry;
pub mod types;

pub use raw::{NotAnObject, RawAction, RawValidationError};
pub use registry::{ActionDirection, ActionInfo};

/// A00.FR.205 and A00.FR.304 allow a station to set its upper limit from 40 to 64.
pub(crate) const MIN_PASSWORD_CHARS: i32 = 16;
pub(crate) const MAX_PASSWORD_CHARS: i32 = 64;

pub(crate) fn basic_auth_password_length_ok(value: &str) -> bool {
    let length = i32::try_from(value.chars().count()).unwrap_or(i32::MAX);
    (MIN_PASSWORD_CHARS..=MAX_PASSWORD_CHARS).contains(&length)
}

/// Whether `value` uses the OCPP 2.x `passwordString` alphabet and has 16 to 64 characters.
#[must_use]
pub fn is_basic_auth_password(value: &str) -> bool {
    basic_auth_password_length_ok(value)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"*-_=:+|@.".contains(&b))
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Fixture checks shared by the payload tests.

    use std::collections::BTreeSet;

    use jsonschema::Validator;
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    use super::types::WireEnum;
    use crate::ocpp::action::Action;

    fn load(file: &str) -> Value {
        let path = format!("{}/schemas/ocpp201/{file}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn validator(file: &str) -> Validator {
        jsonschema::draft6::options()
            .should_validate_formats(true)
            .build(&load(file))
            .unwrap()
    }

    /// Asserts that `fixture`, valid for the 2.0.1 schema `file`, is also valid for the 2.1
    /// schema of the same name: a 2.0.1-shaped payload must stay acceptable in 2.1.
    fn assert_valid_in_v21(file: &str, fixture: &Value) {
        let path = format!("{}/schemas/ocpp21/{file}", env!("CARGO_MANIFEST_DIR"));
        let schema: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let errors: Vec<String> = jsonschema::draft6::options()
            .should_validate_formats(true)
            .build(&schema)
            .unwrap()
            .iter_errors(fixture)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{file}: invalid in 2.1: {errors:?}");
    }

    /// Asserts that `fixture` validates against `file` (2.0.1, and the 2.1 file of the same
    /// name), decodes into `T` and encodes back to exactly the same JSON.
    pub(crate) fn check_roundtrip<T>(file: &str, fixture: &Value)
    where
        T: Serialize + DeserializeOwned,
    {
        let errors: Vec<String> = validator(file)
            .iter_errors(fixture)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{file}: fixture invalid: {errors:?}");
        assert_valid_in_v21(file, fixture);
        let typed: T = serde_json::from_value(fixture.clone())
            .unwrap_or_else(|e| panic!("{file}: decode failed: {e}"));
        let back = serde_json::to_value(&typed).unwrap();
        assert_eq!(&back, fixture, "{file}: roundtrip changed the payload");
        let errors: Vec<String> = validator(file)
            .iter_errors(&back)
            .map(|e| e.to_string())
            .collect();
        assert!(
            errors.is_empty(),
            "{file}: encoded payload invalid: {errors:?}"
        );
    }

    /// Roundtrips one request and one response fixture of action `A`.
    pub(crate) fn check_action<A: Action>(request: &Value, response: &Value) {
        check_roundtrip::<A::Req>(&format!("{}Request.json", A::NAME), request);
        check_roundtrip::<A::Res>(&format!("{}Response.json", A::NAME), response);
    }

    /// The values of enum definition `def` in the `version` (`ocpp201` or `ocpp21`) schema
    /// `file`.
    fn schema_enum(version: &str, file: &str, def: &str) -> BTreeSet<String> {
        let path = format!("{}/schemas/{version}/{file}", env!("CARGO_MANIFEST_DIR"));
        let schema: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        schema["definitions"][def]["enum"]
            .as_array()
            .unwrap_or_else(|| panic!("{version}/{file}: no enum {def}"))
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    /// Asserts that `E` lists exactly the values of definition `def` in the 2.1 schema `file`,
    /// which holds every value of the 2.0.1 one.
    pub(crate) fn check_enum<E: WireEnum + Serialize>(file: &str, def: &str) {
        let v201 = schema_enum("ocpp201", file, def);
        let expected = schema_enum("ocpp21", file, def);
        assert!(
            v201.is_subset(&expected),
            "{file}#{def}: 2.1 dropped a value"
        );
        let actual: BTreeSet<String> = E::ALL.iter().map(|v| v.as_str().to_owned()).collect();
        assert_eq!(actual, expected, "{file}#{def}");
        assert_eq!(
            E::ALL.len(),
            expected.len(),
            "{file}#{def}: duplicate variant"
        );
        for value in E::ALL {
            assert_eq!(
                serde_json::to_value(value).unwrap(),
                Value::String(value.as_str().to_owned()),
                "{file}#{def}: serde name differs from as_str"
            );
        }
    }
}
