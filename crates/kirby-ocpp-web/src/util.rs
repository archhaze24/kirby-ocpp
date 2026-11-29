//! Small browser helpers: storage that may be unavailable, timers, time text, the clipboard.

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

/// The current time as an ISO 8601 text (`2026-01-31T12:00:00.000Z`).
pub fn now_iso() -> String {
    String::from(js_sys::Date::new_0().to_iso_string())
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

/// Removes control and bidirectional characters from text that came from a station or a CSMS
/// before it is shown. The text still goes into the page as text, never as HTML; this keeps
/// lookalike and reordering tricks out of ids and names.
pub fn clean(text: &str) -> String {
    text.chars().map(replace_unsafe).collect()
}

/// [`clean`] for text of several lines: line breaks and tabs stay.
pub fn clean_text(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\n' | '\t') {
                c
            } else {
                replace_unsafe(c)
            }
        })
        .collect()
}

fn replace_unsafe(c: char) -> char {
    if c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    {
        '\u{fffd}'
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_and_direction_characters_are_replaced() {
        assert_eq!(clean("a\u{7}b\u{202e}c\nd"), "a\u{fffd}b\u{fffd}c\u{fffd}d");
        assert_eq!(clean("plain text é"), "plain text é");
    }

    #[test]
    fn several_lines_keep_their_breaks_and_tabs() {
        assert_eq!(
            clean_text("a\n\tb\u{7}c\u{202e}"),
            "a\n\tb\u{fffd}c\u{fffd}"
        );
    }
}
