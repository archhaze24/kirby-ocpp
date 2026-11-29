//! The address of a screen in the URL hash: `#/` the station list and `#/stations/<id>/<tab>` a
//! station. Pure parsing and formatting; the store keeps the current route and follows
//! `hashchange`.

use std::fmt::Write;

/// The tabs of a station page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Control,
    Log,
    State,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Control, Tab::Log, Tab::State];

    /// The path segment of the tab.
    pub fn slug(self) -> &'static str {
        match self {
            Tab::Control => "control",
            Tab::Log => "log",
            Tab::State => "state",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tab::Control => "Control",
            Tab::Log => "Log",
            Tab::State => "State",
        }
    }

    fn from_slug(slug: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|tab| tab.slug() == slug)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Fleet,
    Station { id: String, tab: Tab },
}

impl Route {
    pub fn station(id: &str, tab: Tab) -> Route {
        Route::Station {
            id: id.to_owned(),
            tab,
        }
    }

    /// The hash of the route, `#/...`.
    pub fn hash(&self) -> String {
        match self {
            Route::Fleet => "#/".to_owned(),
            Route::Station { id, tab } => {
                format!("#/stations/{}/{}", encode_segment(id), tab.slug())
            }
        }
    }

    /// The route of a hash. Anything that names no screen is the station list; an unknown tab
    /// is the control tab.
    pub fn parse(hash: &str) -> Route {
        let path = hash.strip_prefix('#').unwrap_or(hash);
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        match (parts.next(), parts.next(), parts.next()) {
            (Some("stations"), Some(id), tab) => {
                let id = decode_segment(id);
                if id.is_empty() {
                    return Route::Fleet;
                }
                Route::Station {
                    id,
                    tab: tab.and_then(Tab::from_slug).unwrap_or(Tab::Control),
                }
            }
            _ => Route::Fleet,
        }
    }
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

/// Percent-encodes `text` for one path segment.
pub fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if unreserved(byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Decodes `%XX` sequences; text that is not valid UTF-8 afterwards keeps the replacement
/// character, and a stray `%` stays as it is.
pub fn decode_segment(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            #[allow(clippy::cast_possible_truncation)]
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_station_list_is_the_root_and_the_fallback() {
        for hash in ["", "#", "#/", "#/nowhere", "#/stations", "#/stations/"] {
            assert_eq!(Route::parse(hash), Route::Fleet, "{hash:?}");
        }
        assert_eq!(Route::Fleet.hash(), "#/");
    }

    #[test]
    fn stations_carry_the_tab() {
        assert_eq!(
            Route::parse("#/stations/CP-1/log"),
            Route::station("CP-1", Tab::Log)
        );
        assert_eq!(
            Route::parse("#/stations/CP-1"),
            Route::station("CP-1", Tab::Control)
        );
        assert_eq!(
            Route::parse("#/stations/CP-1/nope"),
            Route::station("CP-1", Tab::Control)
        );
        assert_eq!(
            Route::parse("#/stations/CP-1/state/"),
            Route::station("CP-1", Tab::State)
        );
        for tab in Tab::ALL {
            let route = Route::station("CP-1", tab);
            assert_eq!(Route::parse(&route.hash()), route);
        }
    }

    #[test]
    fn ids_are_percent_encoded() {
        let route = Route::station("a/b c#é%", Tab::State);
        assert_eq!(route.hash(), "#/stations/a%2Fb%20c%23%C3%A9%25/state");
        assert_eq!(Route::parse(&route.hash()), route);
    }

    #[test]
    fn decoding_is_forgiving() {
        assert_eq!(decode_segment("100%"), "100%");
        assert_eq!(decode_segment("%zz"), "%zz");
        assert_eq!(decode_segment("%41%42"), "AB");
        assert_eq!(decode_segment("%FF"), "\u{fffd}");
    }
}
