//! Embedded web UI bundle and the page served when the bundle is absent.

use kirby_ocpp_http::web::WebAssets;

/// The files of `web/dist/`: served path (with the leading `/`) and content, sorted by path.
static EMBEDDED: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

/// The page of a binary built without `web/dist/`.
const NOT_BUILT: &str = "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
<title>Web UI not built</title>\n</head>\n<body>\n<h1>Web UI not built</h1>\n\
<p>This binary was built without the web UI. To include it, run <code>trunk build --release</code> \
in <code>crates/kirby-csms-web</code>, then build <code>kirby-csms</code> again.</p>\n\
<p>The HTTP API at <code>/v1</code> works without it.</p>\n</body>\n</html>\n";

pub(super) const ASSETS: WebAssets = WebAssets::new(EMBEDDED, NOT_BUILT.as_bytes());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_paths_are_absolute_unique_and_outside_the_api() {
        let mut seen = std::collections::HashSet::new();
        for path in ASSETS.paths() {
            assert!(path.starts_with('/'), "{path}");
            assert!(!path.starts_with("/v1"), "{path}");
            assert!(seen.insert(path), "{path} twice");
            assert!(ASSETS.is_asset(path));
        }
        assert!(!ASSETS.is_asset("/v1/health"));
    }
}
