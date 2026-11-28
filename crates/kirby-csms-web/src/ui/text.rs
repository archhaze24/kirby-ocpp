//! Pure text helpers shared by the screens (they run on the host in unit tests).

/// Upper-cases the first letter of a label or summary, so every visible text reads in sentence
/// case. A text that starts with a protocol identifier such as `idTag` or `RemoteStartTransaction`
/// is left alone: that spelling is the name of a field or an action.
pub fn sentence_case(text: &str) -> String {
    let first_word = text.split_whitespace().next().unwrap_or_default();
    if first_word.chars().skip(1).any(char::is_uppercase) {
        return text.to_owned();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A long id cut to its first 8 and last 4 characters (`977a07ed…90ab`); ids of up to 14
/// characters stay whole. The full id belongs in a tooltip and the copy button.
pub fn short_id(id: &str) -> String {
    let count = id.chars().count();
    if count <= 14 {
        return id.to_owned();
    }
    let head: String = id.chars().take(8).collect();
    let tail: String = id.chars().skip(count - 4).collect();
    format!("{head}…{tail}")
}

/// Where a transaction or connector sits: `EVSE 1 / connector 2`, `Connector 2` or `EVSE 1`.
pub fn place(evse: Option<u32>, connector: Option<u32>) -> String {
    match (evse, connector) {
        (Some(evse), Some(connector)) => format!("EVSE {evse} / connector {connector}"),
        (None, Some(connector)) => format!("Connector {connector}"),
        (Some(evse), None) => format!("EVSE {evse}"),
        (None, None) => "-".to_owned(),
    }
}

/// `1 frame`, `2 frames`.
pub fn count_noun(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_case_upper_cases_the_first_letter_only() {
        assert_eq!(
            sentence_case("soft or hard reset of the station"),
            "Soft or hard reset of the station"
        );
        assert_eq!(
            sentence_case("connector (optional)"),
            "Connector (optional)"
        );
        assert_eq!(sentence_case("type"), "Type");
        assert_eq!(sentence_case("Reset"), "Reset");
        assert_eq!(sentence_case(""), "");
    }

    #[test]
    fn sentence_case_keeps_protocol_identifiers() {
        for name in [
            "idTag",
            "remoteStartId",
            "idToken type",
            "RemoteStartTransaction with an idTag",
            "ICCID",
        ] {
            assert_eq!(sentence_case(name), name);
        }
    }

    #[test]
    fn short_id_keeps_short_ids_and_cuts_long_ones() {
        assert_eq!(short_id("12345"), "12345");
        assert_eq!(short_id("12345678901234"), "12345678901234");
        assert_eq!(
            short_id("977a07ed-709c-4c9b-9a01-1234567890ab"),
            "977a07ed…90ab"
        );
        assert_eq!(short_id("ééééééééééééééé"), "éééééééé…éééé");
    }

    #[test]
    fn place_names_what_is_known() {
        assert_eq!(place(Some(1), Some(2)), "EVSE 1 / connector 2");
        assert_eq!(place(None, Some(2)), "Connector 2");
        assert_eq!(place(Some(1), None), "EVSE 1");
        assert_eq!(place(None, None), "-");
    }

    #[test]
    fn count_noun_agrees_with_the_number() {
        assert_eq!(count_noun(1, "frame", "frames"), "1 frame");
        assert_eq!(count_noun(0, "frame", "frames"), "0 frames");
        assert_eq!(count_noun(5, "frame", "frames"), "5 frames");
    }
}
