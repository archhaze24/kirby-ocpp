//! A JSON value as a tree of `<details>` elements: keyboard friendly, no script needed to fold
//! them. The tree keeps what the reader opened while the value changes underneath it.

use std::collections::HashMap;

use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsValue;

use crate::ui::CopyButton;
use crate::util::{clean, pretty};

/// Entries of an object or an array drawn at most; the rest is counted.
const CHILD_CAP: usize = 300;

/// How nodes the reader has not touched start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fold {
    /// The first level is open.
    Auto,
    All(bool),
}

#[derive(Debug, Default)]
struct Opened {
    toggled: HashMap<String, bool>,
}

fn is_open(opened: &Opened, fold: Fold, path: &str, depth: usize) -> bool {
    opened.toggled.get(path).copied().unwrap_or(match fold {
        Fold::Auto => depth == 0,
        Fold::All(open) => open,
    })
}

/// `3 keys`, `1 key`, `0 items` for a container.
pub fn size_text(value: &Value) -> String {
    let (count, one, many) = match value {
        Value::Object(map) => (map.len(), "key", "keys"),
        Value::Array(list) => (list.len(), "item", "items"),
        _ => return String::new(),
    };
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The class of a leaf by its JSON type.
pub fn leaf_class(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "tv-string",
        Value::Number(_) => "tv-number",
        Value::Bool(_) => "tv-bool",
        _ => "tv-null",
    }
}

/// The text of a leaf: strings in quotes, the rest as JSON.
pub fn leaf_text(value: &Value) -> String {
    match value {
        Value::String(text) => format!("\"{}\"", clean(text)),
        other => other.to_string(),
    }
}

fn node(
    key: Option<&str>,
    value: &Value,
    path: &str,
    depth: usize,
    opened: StoredValue<Opened>,
    fold: Fold,
) -> AnyView {
    let label = key.map(clean);
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => Vec::new(),
    };
    if children.is_empty() {
        let text = match value {
            Value::Object(_) => "{}".to_owned(),
            Value::Array(_) => "[]".to_owned(),
            other => leaf_text(other),
        };
        let class = match value {
            Value::Object(_) | Value::Array(_) => "tv-null",
            other => leaf_class(other),
        };
        return view! {
            <div class="tleaf">
                {label.map(|k| view! { <span class="tk">{k}</span> })}
                <span class=format!("tv {class}")>{text}</span>
            </div>
        }
        .into_any();
    }
    let hidden = children.len().saturating_sub(CHILD_CAP);
    let open = opened.with_value(|o| is_open(o, fold, path, depth));
    let own_path = path.to_owned();
    let rendered = children
        .into_iter()
        .take(CHILD_CAP)
        .map(|(k, v)| {
            let child_path = format!("{path}/{}", k.replace('/', "~1"));
            node(Some(&k), v, &child_path, depth + 1, opened, fold)
        })
        .collect_view();
    view! {
        <details
            class="tnode"
            open=open
            on:toggle=move |event| {
                let now_open = event
                    .target()
                    .and_then(|target| js_sys::Reflect::get(&target, &JsValue::from_str("open")).ok())
                    .and_then(|open| open.as_bool())
                    .unwrap_or(false);
                opened.update_value(|o| {
                    o.toggled.insert(own_path.clone(), now_open);
                });
            }
        >
            <summary>
                {label.map(|k| view! { <span class="tk">{k}</span> })}
                <span class="tmeta">{size_text(value)}</span>
            </summary>
            <div class="tchildren">
                {rendered}
                {(hidden > 0).then(|| view! { <p class="muted tmore">{format!("… and {hidden} more not shown")}</p> })}
            </div>
        </details>
    }
    .into_any()
}

/// The tree of `value`, with buttons that fold everything and a copy of the JSON.
#[component]
pub fn Tree(value: Memo<Value>) -> impl IntoView {
    let opened = StoredValue::new(Opened::default());
    let fold = RwSignal::new(Fold::Auto);
    let all = move |open: bool| {
        opened.update_value(|o| o.toggled.clear());
        fold.set(Fold::All(open));
    };
    view! {
        <div class="tree-box">
            <div class="toolbar">
                <button class="button small" type="button" on:click=move |_| all(true)>"Expand all"</button>
                <button class="button small" type="button" on:click=move |_| all(false)>"Collapse all"</button>
                <CopyButton text=Signal::derive(move || pretty(&value.get())) label="Copy JSON" title="Copy the state as JSON"/>
            </div>
            <div class="tree">
                {move || {
                    let fold = fold.get();
                    value.with(|v| node(None, v, "", 0, opened, fold))
                }}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn containers_are_counted_and_leaves_are_typed() {
        assert_eq!(size_text(&json!({"a": 1, "b": 2})), "2 keys");
        assert_eq!(size_text(&json!({"a": 1})), "1 key");
        assert_eq!(size_text(&json!([1, 2, 3])), "3 items");
        assert_eq!(size_text(&json!([])), "0 items");
        assert_eq!(size_text(&json!(1)), "");
        assert_eq!(leaf_class(&json!("x")), "tv-string");
        assert_eq!(leaf_class(&json!(1.5)), "tv-number");
        assert_eq!(leaf_class(&json!(false)), "tv-bool");
        assert_eq!(leaf_class(&Value::Null), "tv-null");
    }

    #[test]
    fn strings_are_quoted_and_cleaned() {
        assert_eq!(leaf_text(&json!("a b")), "\"a b\"");
        assert_eq!(leaf_text(&json!("a\u{202e}b")), "\"a\u{fffd}b\"");
        assert_eq!(leaf_text(&json!(12)), "12");
        assert_eq!(leaf_text(&Value::Null), "null");
    }

    #[test]
    fn untouched_nodes_follow_the_fold_and_touched_ones_keep_their_choice() {
        let mut opened = Opened::default();
        assert!(is_open(&opened, Fold::Auto, "", 0));
        assert!(!is_open(&opened, Fold::Auto, "/a", 1));
        assert!(is_open(&opened, Fold::All(true), "/a", 5));
        assert!(!is_open(&opened, Fold::All(false), "", 0));
        opened.toggled.insert("/a".to_owned(), true);
        assert!(is_open(&opened, Fold::Auto, "/a", 1));
        opened.toggled.insert("".to_owned(), false);
        assert!(!is_open(&opened, Fold::Auto, "", 0));
    }
}
