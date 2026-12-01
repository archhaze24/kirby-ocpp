//! The time-based one-time password of the dynamic QR code, version 1 (OCPP 2.1 part 2,
//! C25 "TOTP algorithm, version 1").
//!
//! HMAC-SHA256 over the 8-byte big-endian number of the time interval
//! (`floor(unix seconds / validity)`), keyed with the shared secret in UTF-8; the last byte
//! of the hash picks an offset, and each character is `base62[hash[(offset + i) % 32] % 62]`.

/// The TOTP v1 of `secret` at `unix_seconds` for intervals of `validity_s` seconds, `length`
/// characters long. `None` for a validity of 0, a time before 1970, or on a target without
/// the HMAC implementation (wasm32).
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn totp_v1(secret: &str, unix_seconds: i64, validity_s: u32, length: usize) -> Option<String> {
    use ring::hmac;

    const BASE62: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    if validity_s == 0 {
        return None;
    }
    let interval = u64::try_from(unix_seconds.div_euclid(i64::from(validity_s))).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, &interval.to_be_bytes());
    let hash = tag.as_ref();
    let offset = usize::from(hash.last()? & 0x0F);
    (0..length)
        .map(|index| {
            let byte = hash.get((offset + index) % hash.len())?;
            BASE62
                .get(usize::from(*byte) % BASE62.len())
                .map(|c| char::from(*c))
        })
        .collect()
}

/// The TOTP v1 needs HMAC-SHA256, which this target does not build: always `None`.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn totp_v1(
    _secret: &str,
    _unix_seconds: i64,
    _validity_s: u32,
    _length: usize,
) -> Option<String> {
    None
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::totp_v1;

    #[test]
    fn the_reference_vectors_hold() {
        assert_eq!(
            totp_v1("mysharedsecret", 1_700_000_000, 30, 8).as_deref(),
            Some("Mrc351Gu")
        );
        assert_eq!(
            totp_v1("mysharedsecret", 1_764_547_200, 30, 8).as_deref(),
            Some("p7glCbch")
        );
    }

    #[test]
    fn the_password_changes_with_the_interval_only() {
        let first = totp_v1("12345678", 1_700_000_010, 30, 8);
        assert_eq!(first, totp_v1("12345678", 1_700_000_019, 30, 8));
        assert_ne!(first, totp_v1("12345678", 1_700_000_040, 30, 8));
    }

    #[test]
    fn length_validity_and_time_are_checked() {
        assert_eq!(
            totp_v1("12345678", 1_700_000_000, 30, 12).unwrap().len(),
            12
        );
        // Longer than the hash: the offset wraps around.
        assert_eq!(
            totp_v1("12345678", 1_700_000_000, 30, 64).unwrap().len(),
            64
        );
        assert_eq!(totp_v1("12345678", 1_700_000_000, 0, 8), None);
        assert_eq!(totp_v1("12345678", -1, 30, 8), None);
    }
}
