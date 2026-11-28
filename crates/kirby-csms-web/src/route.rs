//! The address of a screen in the URL hash: `#/` the fleet overview, `#/stations/<id>/<tab>` a
//! station and `#/transactions` the transactions of every station. Pure parsing and formatting;
//! the store keeps the current route and follows `hashchange`.

use std::fmt::Write;

/// The tabs of a station page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Log,
    Commands,
    Rules,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Overview, Tab::Log, Tab::Commands, Tab::Rules];

    /// The path segment of the tab.
    pub fn slug(self) -> &'static str {
        match self {
            Tab::Overview => "overview",
            Tab::Log => "log",
            Tab::Commands => "commands",
            Tab::Rules => "rules",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Log => "Log",
            Tab::Commands => "Commands",
            Tab::Rules => "Rules and faults",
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
    Transactions,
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
            Route::Transactions => "#/transactions".to_owned(),
            Route::Station { id, tab } => {
                format!("#/stations/{}/{}", encode_segment(id), tab.slug())
            }
        }
    }

    /// The route of a hash. Anything that names no screen is the fleet overview; an unknown tab
    /// is the overview tab.
    pub fn parse(hash: &str) -> Route {
        let path = hash.strip_prefix('#').unwrap_or(hash);
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        match (parts.next(), parts.next(), parts.next()) {
            (Some("transactions"), _, _) => Route::Transactions,
            (Some("stations"), Some(id), tab) => {
                let id = decode_segment(id);
                if id.is_empty() {
                    return Route::Fleet;
                }
                Route::Station {
                    id,
                    tab: tab.and_then(Tab::from_slug).unwrap_or(Tab::Overview),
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
    fn fleet_is_the_root_and_the_fallback() {
        assert_eq!(Route::parse(""), Route::Fleet);
        assert_eq!(Route::parse("#"), Route::Fleet);
        assert_eq!(Route::parse("#/"), Route::Fleet);
        assert_eq!(Route::parse("#/nowhere"), Route::Fleet);
        assert_eq!(Route::parse("#/stations"), Route::Fleet);
        assert_eq!(Route::parse("#/stations/"), Route::Fleet);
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
            Route::station("CP-1", Tab::Overview)
        );
        assert_eq!(
            Route::parse("#/stations/CP-1/nope"),
            Route::station("CP-1", Tab::Overview)
        );
        assert_eq!(
            Route::parse("#/stations/CP-1/commands/"),
            Route::station("CP-1", Tab::Commands)
        );
        for tab in Tab::ALL {
            let route = Route::station("CP-1", tab);
            assert_eq!(Route::parse(&route.hash()), route);
        }
    }

    #[test]
    fn transactions_have_their_own_route() {
        assert_eq!(Route::parse("#/transactions"), Route::Transactions);
        assert_eq!(Route::Transactions.hash(), "#/transactions");
    }

    #[test]
    fn ids_are_percent_encoded() {
        let route = Route::station("a/b c#é%", Tab::Rules);
        assert_eq!(route.hash(), "#/stations/a%2Fb%20c%23%C3%A9%25/rules");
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
