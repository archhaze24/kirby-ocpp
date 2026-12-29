//! Resolve annotation locations with the same TOML spans as the scenario and script
//! loaders. An inline table and each iteration of a loop point back to their source.

use serde::Deserialize;
use toml::Spanned;

#[derive(Deserialize)]
struct Source {
    steps: Vec<Spanned<Step>>,
    #[serde(default)]
    cleanup: Vec<Spanned<Step>>,
}

#[derive(Deserialize)]
struct Step {
    action: String,
    count: Option<usize>,
    #[serde(default)]
    steps: Vec<Spanned<Step>>,
}

/// The file can change after the run. Its loop counts must never make this list
/// longer than the report, and an empty loop body cannot be expanded.
fn append(rows: Vec<Spanned<Step>>, out: &mut Vec<usize>, limit: usize) -> Option<()> {
    for row in rows {
        if out.len() >= limit {
            return None;
        }
        let offset = row.span().start;
        let step = row.into_inner();
        if step.action == "repeat" {
            let count = step.count?.checked_sub(1)?;
            let start = out.len();
            append(step.steps, out, limit)?;
            let end = out.len();
            if end == start || (end - start).checked_mul(count)? > limit - end {
                return None;
            }
            for _ in 0..count {
                out.extend_from_within(start..end);
            }
        } else {
            out.push(offset);
        }
    }
    Some(())
}

pub(super) fn step_line(text: &str, index: usize, total: usize) -> Option<usize> {
    let source: Source = toml::from_str(text).ok()?;
    let mut offsets = Vec::new();
    append(source.steps, &mut offsets, total)?;
    append(source.cleanup, &mut offsets, total)?;
    if offsets.len() != total {
        return None;
    }
    Some(crate::scenario::line_col(text, *offsets.get(index)?).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_steps_nested_loops_and_cleanup_keep_their_source_lines() {
        let input = r#"description = """
[[steps]]
"""
steps = [
  {action="repeat", count=2, steps=[
      {action="plug"},
      {action="repeat", count=3, steps=[{action="heartbeat"}]},
  ]},
  {action="unplug"},
]
[[cleanup]]
action = "clear_fault"
"#;
        let lines: Vec<_> = (0..10).map(|i| step_line(input, i, 10).unwrap()).collect();
        assert_eq!(lines, [6, 7, 7, 7, 6, 7, 7, 7, 9, 11]);
        assert_eq!(step_line(input, 0, 9), None);
        assert_eq!(step_line(input, 0, 11), None);
        assert_eq!(step_line(input, 10, 10), None);
    }

    #[test]
    fn changed_or_malformed_files_do_not_expand_past_the_report() {
        for input in [
            "steps = [",
            "steps = [{ action = 'repeat', count = 1000000000, steps=[] }]",
            "steps = [{ action = 'repeat', count = 1000000000, steps=[{action='plug'}] }]",
            "steps = [{ action = 'repeat', count = 0, steps=[{action='plug'}] }]",
        ] {
            assert_eq!(step_line(input, 0, 1), None);
        }
    }
}
