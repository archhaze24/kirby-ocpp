//! Serving embedded static assets with same-origin security headers.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// What a page of the UI may load and talk to: its own origin only. `'wasm-unsafe-eval'`
/// allows compiling the WebAssembly module and nothing else.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'";

/// The two paths that always serve the start page.
const PAGES: [&str; 2] = ["/", "/index.html"];

/// The content type of a served file, by extension.
fn content_type(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// Embedded web files and the fallback start page served when no index was built.
#[derive(Clone, Copy)]
pub struct WebAssets {
    embedded: &'static [(&'static str, &'static [u8])],
    fallback: &'static [u8],
}

impl std::fmt::Debug for WebAssets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebAssets")
            .field("asset_count", &self.embedded.len())
            .finish_non_exhaustive()
    }
}

impl WebAssets {
    /// Uses the given served paths and file contents, plus the fallback HTML start page.
    pub const fn new(
        embedded: &'static [(&'static str, &'static [u8])],
        fallback: &'static [u8],
    ) -> Self {
        Self { embedded, fallback }
    }

    /// The embedded content of `path` (`/` and `/index.html` fall back to the built-in page).
    fn lookup(self, path: &str) -> Option<(&'static str, &'static [u8])> {
        let embedded = |wanted: &str| {
            self.embedded
                .iter()
                .find(|(served, _)| *served == wanted)
                .map(|(served, body)| (content_type(served), *body))
        };
        if PAGES.contains(&path) {
            return embedded("/index.html").or(Some((content_type("index.html"), self.fallback)));
        }
        embedded(path)
    }

    /// Every path of the web UI.
    pub fn paths(self) -> impl Iterator<Item = &'static str> {
        PAGES.into_iter().chain(
            self.embedded
                .iter()
                .map(|(served, _)| *served)
                .filter(|served| !PAGES.contains(served)),
        )
    }

    /// Whether `path` is a page or file of the web UI.
    pub fn is_asset(self, path: &str) -> bool {
        self.paths().any(|known| known == path)
    }

    /// Serves the asset at `path`, or returns `404` when the path is unknown.
    pub fn serve(self, path: &str) -> Response {
        let Some((content_type, body)) = self.lookup(path) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
                (
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CONTENT_SECURITY_POLICY),
                ),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
                (
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("no-referrer"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            body,
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_follow_the_extension() {
        for (path, expected) in [
            ("/index.html", "text/html; charset=utf-8"),
            ("/boot.js", "text/javascript; charset=utf-8"),
            ("/app_bg.wasm", "application/wasm"),
            ("/style.css", "text/css; charset=utf-8"),
            ("/favicon.svg", "image/svg+xml"),
            ("/manifest.json", "application/json"),
            ("/Upper.WASM", "application/wasm"),
            ("/dir.d/data.bin", "application/octet-stream"),
            ("/no-extension", "application/octet-stream"),
        ] {
            assert_eq!(content_type(path), expected, "{path}");
        }
    }

    #[test]
    fn the_start_page_exists_with_or_without_a_build() {
        for assets in [
            WebAssets::new(&[], b"fallback"),
            WebAssets::new(&[("/index.html", b"built")], b"fallback"),
        ] {
            for path in PAGES {
                let (content_type, body) = assets.lookup(path).expect("start page");
                assert_eq!(content_type, "text/html; charset=utf-8");
                assert_ne!(body, b"");
            }
            assert!(assets.lookup("/no/such/file").is_none());
        }
    }
}
