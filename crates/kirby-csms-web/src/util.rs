//! Small browser helpers: storage that may be unavailable, timers, time text, file download.

use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::ui::time::{self, Parts};

fn storage(session: bool) -> Option<web_sys::Storage> {
    let window = web_sys::window()?;
    if session {
        window.session_storage().ok().flatten()
    } else {
        window.local_storage().ok().flatten()
    }
}

/// Reads a stored value; a blocked or empty storage gives `None`.
pub fn stored(session: bool, key: &str) -> Option<String> {
    storage(session)?.get_item(key).ok().flatten()
}

/// Stores a value (`None` removes it); failures are ignored, the UI works without storage.
pub fn store(session: bool, key: &str, value: Option<&str>) {
    let Some(storage) = storage(session) else {
        return;
    };
    let _ = match value {
        Some(value) => storage.set_item(key, value),
        None => storage.remove_item(key),
    };
}

/// Waits `ms` milliseconds.
pub async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(promise).await;
}

/// The current time as `2026-01-31T12:00:00Z` (whole seconds), the form of the timestamp
/// fields.
pub fn now_rfc3339() -> String {
    let iso = String::from(js_sys::Date::new_0().to_iso_string());
    match iso.split_once('.') {
        Some((head, _)) => format!("{head}Z"),
        None => iso,
    }
}

fn parse_date(ts: &str) -> Option<js_sys::Date> {
    let date = js_sys::Date::new(&JsValue::from_str(ts));
    (!date.get_time().is_nan()).then_some(date)
}

fn parts_of(date: &js_sys::Date) -> Parts {
    Parts {
        year: i32::try_from(date.get_full_year()).unwrap_or_default(),
        month: date.get_month() + 1,
        day: date.get_date(),
        hour: date.get_hours(),
        minute: date.get_minutes(),
        second: date.get_seconds(),
    }
}

/// A timestamp by the time rule of the UI (`ui::time`): `HH:MM:SS` for today, `YYYY-MM-DD HH:MM`
/// for other days; the text itself when it is not a date.
pub fn when(ts: &str) -> String {
    parse_date(ts).map_or_else(
        || ts.to_owned(),
        |d| time::short(&parts_of(&d), &parts_of(&js_sys::Date::new_0())),
    )
}

/// How long before `now_ms` (milliseconds since the epoch) `ts` was: `12 s ago`; from a day on
/// the time rule of [`when`].
pub fn age(ts: &str, now_ms: f64) -> String {
    parse_date(ts)
        .and_then(|d| time::ago((now_ms - d.get_time()) / 1000.0))
        .unwrap_or_else(|| when(ts))
}

/// The time rule with milliseconds for today (`HH:MM:SS.mmm`), for log rows where several frames
/// share a second; other days as [`when`].
pub fn when_precise(ts: &str) -> String {
    parse_date(ts).map_or_else(
        || ts.to_owned(),
        |d| {
            let now = js_sys::Date::new_0();
            let short = time::short(&parts_of(&d), &parts_of(&now));
            let today = d.get_full_year() == now.get_full_year()
                && d.get_month() == now.get_month()
                && d.get_date() == now.get_date();
            if today {
                format!("{short}.{:03}", d.get_milliseconds())
            } else {
                short
            }
        },
    )
}

/// Local `YYYY-MM-DD HH:MM:SS` of a timestamp (tooltips); the text itself when it is not a date.
pub fn when_full(ts: &str) -> String {
    parse_date(ts).map_or_else(|| ts.to_owned(), |d| time::full(&parts_of(&d)))
}

/// Local `YYYY-MM-DD HH:MM:SS.mmm` of a timestamp, for the frame detail; the text itself when it
/// is not a date.
pub fn precise(ts: &str) -> String {
    parse_date(ts).map_or_else(
        || ts.to_owned(),
        |d| {
            let millis = d.get_milliseconds();
            format!("{}.{millis:03}", time::full(&parts_of(&d)))
        },
    )
}

/// Gives the browser `text` as a file to save.
pub fn download(name: &str, mime: &str, text: &str) {
    let parts = js_sys::Array::of1(&JsValue::from_str(text));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Some(document) = web_sys::window().and_then(|w| w.document())
        && let Ok(element) = document.create_element("a")
        && let Ok(anchor) = element.dyn_into::<web_sys::HtmlAnchorElement>()
    {
        anchor.set_href(&url);
        anchor.set_download(name);
        anchor.click();
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

/// Whether the screen is as narrow as a phone (the layout where the lists stack).
pub fn is_narrow() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(max-width: 860px)").ok().flatten())
        .is_some_and(|query| query.matches())
}

/// Brings `form` into view on a narrow screen and puts the cursor in its first empty field (or
/// on its submit button when every field has a value).
pub fn focus_form(form: &web_sys::Element) {
    if is_narrow() {
        form.scroll_into_view();
    }
    if let Ok(fields) = form.query_selector_all("input, select, textarea") {
        for index in 0..fields.length() {
            let Some(field) = fields
                .item(index)
                .and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
            else {
                continue;
            };
            let empty = js_sys::Reflect::get(&field, &JsValue::from_str("value"))
                .ok()
                .and_then(|v| v.as_string())
                .is_some_and(|v| v.is_empty());
            let disabled = field.has_attribute("disabled");
            // A field of a closed fold cannot take the focus.
            let folded = field
                .closest("details:not([open])")
                .ok()
                .flatten()
                .is_some();
            if empty && !disabled && !folded {
                let _ = field.focus();
                return;
            }
        }
    }
    if let Ok(Some(button)) = form.query_selector("button[type=submit]:not([disabled])")
        && let Ok(button) = button.dyn_into::<web_sys::HtmlElement>()
    {
        let _ = button.focus();
    }
}

/// Calls `target.method(arg)` by name; the web-sys bindings for the clipboard are unstable APIs.
fn call_method(target: &JsValue, method: &str, arg: &JsValue) -> Option<JsValue> {
    let function = js_sys::Reflect::get(target, &JsValue::from_str(method))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    function.call1(target, arg).ok()
}

/// The old way to copy, for pages the browser does not give the clipboard API (plain HTTP).
fn copy_with_selection(text: &str) -> bool {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let Some(body) = document.body() else {
        return false;
    };
    let Ok(element) = document.create_element("textarea") else {
        return false;
    };
    let Ok(area) = element.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return false;
    };
    area.set_value(text);
    let _ = area.set_attribute("class", "copy-source");
    let _ = area.set_attribute("aria-hidden", "true");
    if body.append_child(&area).is_err() {
        return false;
    }
    area.select();
    let done = call_method(document.as_ref(), "execCommand", &JsValue::from_str("copy"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    area.remove();
    done
}

/// Puts `text` on the clipboard; `false` when the browser refused.
pub async fn copy_text(text: &str) -> bool {
    if let Some(window) = web_sys::window()
        && let Ok(navigator) = js_sys::Reflect::get(&window, &JsValue::from_str("navigator"))
        && let Ok(clipboard) = js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard"))
        && !clipboard.is_undefined()
        && let Some(promise) = call_method(&clipboard, "writeText", &JsValue::from_str(text))
        && let Ok(promise) = promise.dyn_into::<js_sys::Promise>()
        && JsFuture::from(promise).await.is_ok()
    {
        return true;
    }
    copy_with_selection(text)
}

/// Pretty JSON text of a value.
pub fn pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Removes control and bidirectional characters from text that came from a station before it is
/// shown. The text still goes into the page as text, never as HTML; this keeps lookalike and
/// reordering tricks out of ids and names.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}
