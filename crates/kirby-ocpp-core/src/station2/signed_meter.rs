//! Signed readings of the simulated meters (J01.FR.21 and J02.FR.21).
//!
//! `SignedMeterJSON-v1` encodes a JSON object with two Base64 strings. `payload` holds
//! the exact UTF-8 bytes of one reading and `signature` holds its DER ECDSA signature.
//! The OCPP `signedMeterData` field carries the entire object in Base64.

use crate::ocpp::Protocol;
use crate::ocpp::v2::types::MeterValue;

/// One ephemeral key per EVSE and one for the main meter, created on first use.
#[derive(Default)]
pub(super) struct MeterSigners {
    #[cfg(not(target_arch = "wasm32"))]
    keys: std::sync::Mutex<std::collections::BTreeMap<u32, rcgen::KeyPair>>,
    #[cfg(not(target_arch = "wasm32"))]
    v21: bool,
}

impl std::fmt::Debug for MeterSigners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeterSigners").finish_non_exhaustive()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl MeterSigners {
    pub(super) fn new(protocol: Protocol) -> Self {
        Self {
            v21: protocol == Protocol::V21,
            ..Self::default()
        }
    }

    /// Keep previously signed samples intact, including those restored after a restart.
    /// On failure the entire meter value stays unchanged.
    pub(super) fn sign(&self, evse: u32, meter: &mut MeterValue) -> Result<(), &'static str> {
        use std::collections::btree_map::Entry;

        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData};

        use crate::config::MAX_EVSES_V201;
        use crate::ocpp::v2::types::SignedMeterValue;

        if evse > MAX_EVSES_V201 {
            return Err("meter EVSE id is out of range");
        }
        let mut unsigned = meter
            .sampled_value
            .iter_mut()
            .filter(|sample| sample.signed_meter_value.is_none())
            .peekable();
        if unsigned.peek().is_none() {
            return Ok(());
        }
        let mut keys = self.keys.lock().map_err(|_| "meter keys unavailable")?;
        let key = match keys.entry(evse) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
                    .map_err(|_| "cannot generate meter key")?,
            ),
        };
        // J02.FR.23 recommends a format marker in 2.1. In 2.0.1 the key is plain Base64.
        let (prefix, limit) = if self.v21 {
            ("oca:base64:asn1:", 32_768)
        } else {
            ("", 2_500)
        };
        let public_key = format!("{prefix}{}", STANDARD.encode(key.subject_public_key_info()));
        let mut pending = Vec::new();
        for sample in unsigned {
            let signed_meter_data = signed_data(key, evse, meter.timestamp, sample)?;
            if signed_meter_data.len() > limit {
                return Err("signed meter reading exceeds the OCPP size limit");
            }
            pending.push((&mut sample.signed_meter_value, signed_meter_data));
        }
        for (slot, signed_meter_data) in pending {
            *slot = Some(SignedMeterValue {
                signed_meter_data,
                signing_method: Some("ECDSA-secp256r1-SHA256".to_owned()),
                encoding_method: "SignedMeterJSON-v1".to_owned(),
                public_key: Some(public_key.clone()),
                custom_data: None,
            });
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn signed_data(
    key: &rcgen::KeyPair,
    evse: u32,
    timestamp: chrono::DateTime<chrono::Utc>,
    sample: &crate::ocpp::v2::types::SampledValue,
) -> Result<String, &'static str> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use rcgen::SigningKey;
    use serde::Serialize;

    use crate::ocpp::v2::types::{SampledValue, helpers};

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Reading<'a> {
        evse_id: u32,
        #[serde(with = "helpers::ts")]
        timestamp: chrono::DateTime<chrono::Utc>,
        sampled_value: &'a SampledValue,
    }

    #[derive(Serialize)]
    struct Envelope {
        payload: String,
        signature: String,
    }

    let payload = serde_json::to_vec(&Reading {
        evse_id: evse,
        timestamp,
        sampled_value: sample,
    })
    .map_err(|_| "cannot encode meter reading")?;
    let signature = key
        .sign(&payload)
        .map_err(|_| "cannot sign meter reading")?;
    let envelope = serde_json::to_vec(&Envelope {
        payload: STANDARD.encode(payload),
        signature: STANDARD.encode(signature),
    })
    .map_err(|_| "cannot encode signed meter reading")?;
    Ok(STANDARD.encode(envelope))
}

#[cfg(target_arch = "wasm32")]
impl MeterSigners {
    pub(super) fn new(_protocol: Protocol) -> Self {
        Self::default()
    }

    #[allow(
        clippy::unused_self,
        reason = "same method as on native meters, without a key store"
    )]
    pub(super) fn sign(&self, _evse: u32, _meter: &mut MeterValue) -> Result<(), &'static str> {
        Err("meter signing is unavailable on wasm32")
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
    use serde_json::{Value, json};
    use x509_parser::prelude::{FromDer, SubjectPublicKeyInfo};

    use super::{MeterSigners, MeterValue, Protocol};
    use crate::config::MAX_EVSES_V201;
    use crate::ocpp::schema::SchemaRegistry;

    fn meter() -> MeterValue {
        serde_json::from_value(json!({
            "timestamp": "2026-03-01T04:05:06.789123+02:00",
            "sampledValue": [
                {"context": "Sample.Clock", "value": 1234, "measurand": "Energy.Active.Import.Register"},
                {"context": "Sample.Clock", "value": 225.5, "measurand": "Voltage",
                 "unitOfMeasure": {"unit": "V"}, "phase": "L1", "location": "Outlet"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn each_reading_verifies_with_its_wire_key_and_matches_the_wire_value() {
        for protocol in [Protocol::V201, Protocol::V21] {
            let mut value = meter();
            let original = value.clone();
            MeterSigners::new(protocol).sign(2, &mut value).unwrap();
            let request = json!({"evseId": 2, "meterValue": [value]});
            SchemaRegistry::for_protocol(protocol)
                .unwrap()
                .validate_request("MeterValues", &request)
                .unwrap();
            let wire = &request["meterValue"][0];
            assert_eq!(wire["timestamp"], "2026-03-01T02:05:06.789Z");
            let samples = wire["sampledValue"].as_array().unwrap();
            assert_eq!(samples.len(), original.sampled_value.len());
            for (sample, unsigned) in samples.iter().zip(&original.sampled_value) {
                let signed = &sample["signedMeterValue"];
                assert_eq!(signed["signingMethod"], "ECDSA-secp256r1-SHA256");
                assert_eq!(signed["encodingMethod"], "SignedMeterJSON-v1");
                let mut key = signed["publicKey"].as_str().unwrap();
                if protocol == Protocol::V21 {
                    key = key.strip_prefix("oca:base64:asn1:").unwrap();
                }
                let der = STANDARD.decode(key).unwrap();
                let (rest, spki) = SubjectPublicKeyInfo::from_der(&der).unwrap();
                assert_eq!(rest, b"");
                let verifier = UnparsedPublicKey::new(
                    &ECDSA_P256_SHA256_ASN1,
                    spki.subject_public_key.data.as_ref(),
                );
                let data = STANDARD
                    .decode(signed["signedMeterData"].as_str().unwrap())
                    .unwrap();
                let envelope: Value = serde_json::from_slice(&data).unwrap();
                let mut payload = STANDARD
                    .decode(envelope["payload"].as_str().unwrap())
                    .unwrap();
                let signature = STANDARD
                    .decode(envelope["signature"].as_str().unwrap())
                    .unwrap();
                verifier.verify(&payload, &signature).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&payload).unwrap(),
                    json!({"evseId": 2, "timestamp": wire["timestamp"], "sampledValue": unsigned})
                );
                // Even a change that preserves the JSON value invalidates the signature.
                payload.push(b' ');
                assert!(verifier.verify(&payload, &signature).is_err());
            }
        }
    }

    #[test]
    fn keys_belong_to_one_meter_and_one_station_run() {
        let signers = MeterSigners::default();
        let key = |signers: &MeterSigners, evse| {
            let mut value = meter();
            signers.sign(evse, &mut value).unwrap();
            let wire = serde_json::to_value(value).unwrap();
            wire["sampledValue"][0]["signedMeterValue"]["publicKey"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let first = key(&signers, 1);
        assert_eq!(first, key(&signers, 1));
        assert_ne!(first, key(&signers, 0));
        assert_ne!(first, key(&signers, MAX_EVSES_V201));
        assert_ne!(first, key(&MeterSigners::default(), 1));
        assert!(signers.sign(MAX_EVSES_V201 + 1, &mut meter()).is_err());
    }

    #[test]
    fn a_restored_signature_survives_signing_the_remaining_sample() {
        let mut value = meter();
        let extra = value.sampled_value.pop().unwrap();
        MeterSigners::default().sign(1, &mut value).unwrap();
        let signed = value.sampled_value[0].clone();
        value.sampled_value.push(extra);
        MeterSigners::default().sign(1, &mut value).unwrap();
        assert_eq!(value.sampled_value[0], signed);
        assert!(value.sampled_value[1].signed_meter_value.is_some());
    }

    #[test]
    fn an_oversized_reading_leaves_the_entire_sample_unchanged() {
        let mut value = meter();
        value.sampled_value[1].custom_data = Some(
            serde_json::from_value(json!({
                "vendorId": "test", "padding": "x".repeat(2000)
            }))
            .unwrap(),
        );
        let before = value.clone();
        assert!(
            MeterSigners::new(Protocol::V201)
                .sign(1, &mut value)
                .is_err()
        );
        assert_eq!(value, before);
        MeterSigners::new(Protocol::V21)
            .sign(1, &mut value)
            .unwrap();
    }
}
