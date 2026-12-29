//! A single operator request that the CSMS splits across several CALLs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::runner::Evidence;
use super::{matcher::json_subset, vars};

const MAX_ITEMS: usize = 1024;

/// One top-level array to join in arrival order, with the expected CALL sizes in any order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualBatch {
    pub field: String,
    pub sizes: Vec<usize>,
}

impl ManualBatch {
    pub(super) fn validate(
        &self,
        pattern: Option<&Value>,
        example: Option<&Value>,
        resolved: bool,
    ) -> Result<(), String> {
        if self.field.trim().is_empty()
            || self.field.contains("${")
            || self.field.starts_with('$')
            || self.field.chars().any(crate::text::is_unsafe_char)
        {
            return Err("`batch.field` must be a nonempty literal field name".to_owned());
        }
        if !(2..=16).contains(&self.sizes.len())
            || self.sizes.iter().any(|n| !(1..=MAX_ITEMS).contains(n))
            || self.sizes.iter().sum::<usize>() > MAX_ITEMS
        {
            return Err(format!(
                "`batch.sizes` needs 2 to 16 positive integers totaling at most {MAX_ITEMS}"
            ));
        }
        if !pattern
            .and_then(Value::as_object)
            .is_some_and(|fields| fields.len() == 1 && fields.contains_key(&self.field))
        {
            return Err(
                "`match` must be a table containing only the field in `batch.field`".to_owned(),
            );
        }
        if let Some(example) = example {
            let field = example.get(&self.field);
            let deferred = !resolved
                && field
                    .and_then(Value::as_str)
                    .and_then(vars::exact_reference)
                    .is_some();
            let total = self.sizes.iter().sum::<usize>();
            if !deferred && field.and_then(Value::as_array).map(Vec::len) != Some(total) {
                return Err(format!(
                    "`example` must contain the unsplit `{}` array with {total} items",
                    vars::clip_text(&self.field)
                ));
            }
        }
        Ok(())
    }
}

pub(super) struct Batch<'a> {
    spec: &'a ManualBatch,
    remaining: Vec<usize>,
    sizes: Vec<usize>,
    items: Vec<Value>,
    evidence: Vec<Value>,
    bytes: usize,
}

impl<'a> Batch<'a> {
    pub(super) fn new(spec: &'a ManualBatch) -> Self {
        Self {
            spec,
            remaining: spec.sizes.clone(),
            sizes: Vec::new(),
            items: Vec::new(),
            evidence: Vec::new(),
            bytes: 0,
        }
    }

    pub(super) fn push(&mut self, mut payload: Value) -> Result<(), String> {
        let Some(Value::Array(items)) = payload.get(&self.spec.field) else {
            return Err(format!(
                "CALL {} needs a `{}` array",
                self.sizes.len() + 1,
                vars::clip_text(&self.spec.field)
            ));
        };
        // Keep the combined array within the same budget as a captured variable.
        self.bytes += serde_json::to_vec(items).map_err(|e| e.to_string())?.len();
        if self.bytes > vars::MAX_SUBSTITUTED_BYTES {
            return Err(format!(
                "the batch arrays exceed {} bytes",
                vars::MAX_SUBSTITUTED_BYTES
            ));
        }
        let size = items.len();
        self.sizes.push(size);
        if self.items.len() + size <= MAX_ITEMS {
            self.items.extend(items.iter().cloned());
            // A sibling field can identify a credential. Redact before discarding it.
            super::redact_payload(&mut payload);
            if let Some(Value::Array(visible)) = payload.get_mut(&self.spec.field) {
                self.evidence.append(visible);
            } else {
                self.evidence.push(Value::from(crate::ocpp::REDACTED));
            }
        }
        let Some(index) = self.remaining.iter().position(|&n| n == size) else {
            return Err(format!(
                "expected batch sizes {:?} in any order, got {:?}",
                self.spec.sizes, self.sizes
            ));
        };
        self.remaining.swap_remove(index);
        Ok(())
    }

    pub(super) fn finish(
        self,
        result: Result<(), String>,
        call: &str,
        pattern: &Value,
        evidence: &mut Evidence,
    ) -> Result<Value, String> {
        let combined = |items| {
            let field = (self.spec.field.clone(), Value::Array(items));
            Value::Object([field].into_iter().collect())
        };
        let payload = combined(self.items);
        let reason = match result {
            Err(reason) => reason,
            Ok(()) if json_subset(pattern, &payload) => return Ok(payload),
            Ok(()) => format!("the combined {call} payload did not satisfy `match`"),
        };
        evidence.expected = Some(serde_json::json!({
            "call": call,
            "direction": "in",
            "batch": self.spec,
            "match": super::redacted(pattern),
        }));
        if !self.sizes.is_empty() {
            let preview = vars::clip_json(&combined(self.evidence));
            evidence.actual = Some(crate::text::escape_unsafe(&preview));
        }
        Err(reason)
    }
}
