//! OCPP references for installed binaries. The coverage tests verify the 2.x
//! tables against Part 6. The 1.6 checks use their own names and the security
//! extension requirement IDs.

use serde::Serialize;
use std::fmt;

use super::{ScenarioReport, StepReport, vars};
use crate::text::escape_unsafe;

/// Identifiers for the whole test case. A case may list no individual requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestCase {
    pub id: &'static str,
    pub use_cases: Vec<&'static str>,
    pub requirements: Vec<&'static str>,
}

impl TestCase {
    fn lookup(name: &str, version: &str, tags: &[String]) -> Option<Self> {
        let (tag, index) = if version == "1.6" && tags.iter().any(|t| t == "security") {
            let tag = if name.starts_with("station-") {
                "station-check"
            } else {
                "csms-check"
            };
            (tag, include_str!("references/security16.txt"))
        } else if name.ends_with("_CSMS") {
            ("csms-check", include_str!("references/csms.txt"))
        } else if name.ends_with("_CS") {
            ("station-check", include_str!("references/station.txt"))
        } else {
            return None;
        };
        if !tags.iter().any(|t| t == tag) {
            return None;
        }
        let row = index
            .lines()
            .find(|line| line.split('|').next() == Some(name))?;
        let mut fields = row.split('|');
        let id = fields.next()?;
        if !fields.next()?.split(',').any(|v| v == version) {
            return None;
        }
        Some(Self {
            id,
            use_cases: fields.next()?.split_terminator(',').collect(),
            requirements: fields.next()?.split_terminator(',').collect(),
        })
    }
}

impl fmt::Display for TestCase {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.id)?;
        if !self.requirements.is_empty() {
            write!(out, " ({})", self.requirements.join(", "))?;
        } else if !self.use_cases.is_empty() {
            write!(out, " (use case {})", self.use_cases.join(", "))?;
        }
        Ok(())
    }
}

impl ScenarioReport {
    /// Set the protocol of the run and attach the matching test case, if any.
    pub fn set_protocol(&mut self, protocol: crate::ocpp::Protocol, tags: &[String]) {
        protocol.ocpp_version().clone_into(&mut self.ocpp_version);
        self.test_case = TestCase::lookup(&self.scenario, &self.ocpp_version, tags).map(Box::new);
    }
}

impl StepReport {
    /// A compact comparison for terminal output and CI annotations. Only use the
    /// redacted report fields, never the raw answer kept for variable captures.
    #[must_use]
    pub fn comparison(&self) -> String {
        use std::fmt::Write as _;
        let mut text = String::new();
        if let Some(expected) = &self.detail.expected {
            let _ = write!(
                text,
                " | expected {}",
                escape_unsafe(&vars::clip_json(expected))
            );
        }
        if let Some(actual) = &self.detail.actual {
            // Leave room for a 64 character action, a clipped 200 character
            // payload and its original byte count. Bound longer values by size
            // alone, since a reply can contain any suffix.
            let shown = if actual.chars().nth(300).is_some() {
                escape_unsafe(&vars::clip_text(actual))
            } else {
                escape_unsafe(actual)
            };
            let _ = write!(text, " | actual {shown}");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocpp::Protocol;
    use crate::scenario::StepStatus;
    use serde_json::json;

    #[test]
    fn only_a_tagged_check_in_the_right_edition_gets_a_reference() {
        let mut report = ScenarioReport::new("TC_K_109_CS".into(), false, false, vec![], 0);
        let tag = ["station-check".to_owned()];
        report.set_protocol(Protocol::V201, &tag);
        assert!(
            serde_json::to_value(&report)
                .unwrap()
                .get("test_case")
                .is_none()
        );
        report.set_protocol(Protocol::V21, &["csms-check".to_owned()]);
        assert_eq!(report.test_case, None);
        report.set_protocol(Protocol::V21, &tag);
        assert_eq!(
            serde_json::to_value(&report).unwrap()["test_case"],
            json!({"id":"TC_K_109_CS","use_cases":["K01"],"requirements":[]})
        );
        assert_eq!(
            report.test_case.unwrap().to_string(),
            "TC_K_109_CS (use case K01)"
        );

        let case = TestCase::lookup("TC_A_02_CSMS", "2.0.1", &["csms-check".to_owned()]).unwrap();
        assert_eq!(case.to_string(), "TC_A_02_CSMS (A00.FR.204)");
        assert_eq!(TestCase::lookup("TC_K_109_CS", "2.1", &[]), None);
        assert_eq!(TestCase::lookup("TC_K_1090_CS", "2.1", &tag), None);
    }

    #[test]
    fn security_references_in_1_6_keep_the_project_check_name() {
        let tags = ["station-check".to_owned(), "security".to_owned()];
        let name = "station-security-offline-event";
        assert_eq!(TestCase::lookup(name, "2.0.1", &tags), None);
        assert_eq!(TestCase::lookup(name, "1.6", &tags[..1]), None);
        assert_eq!(TestCase::lookup("csms-security-event", "1.6", &tags), None);
        let case = TestCase::lookup(name, "1.6", &tags).unwrap();
        assert_eq!(case.id, name);
        assert_eq!(case.use_cases, ["A04"]);
        assert_eq!(case.requirements, ["A04.FR.01", "A04.FR.02"]);
    }

    #[test]
    fn a_comparison_keeps_report_matchers_redacted() {
        let pattern = json!({"component":{"name":"SecurityCtrlr"}, "variable":{"name":"BasicAuthPassword"},
                             "variableAttribute":{"$contains":[{"value":"credential-marker"}]}});
        let mut step = StepReport::new(
            0,
            "inventory".to_owned(),
            StepStatus::Failed("mismatch".into()),
            0,
        );
        step.detail.expected = Some(crate::scenario::redacted(&pattern));
        let comparison = step.comparison();
        assert!(comparison.contains(crate::ocpp::REDACTED));
        assert!(!comparison.contains("credential-marker"));
    }

    #[test]
    fn a_clipped_answer_keeps_its_original_byte_count() {
        let mut step = StepReport::new(0, "test".into(), StepStatus::Failed("mismatch".into()), 0);
        let answer = "x".repeat(5000);
        let clipped = vars::clip_text(&answer);
        for actual in [format!("{} {clipped}", "a".repeat(64)), clipped] {
            step.detail.actual = Some(actual.clone());
            assert_eq!(step.comparison(), format!(" | actual {actual}"));
        }

        let untrusted = format!("{answer}... (5000 bytes)");
        let bytes = untrusted.len();
        step.detail.actual = Some(untrusted);
        let shown = step.comparison();
        assert!(shown.len() < 300);
        assert!(shown.ends_with(&format!("({bytes} bytes)")));
    }

    #[test]
    fn the_comparison_is_bounded_and_excludes_the_raw_answer() {
        let mut step = StepReport::new(0, "test".into(), StepStatus::Failed("mismatch".into()), 0);
        step.detail.answer = Some(json!({"private":"raw answer"}));
        step.detail.actual = Some(format!("bad\n\u{202e}{}", "x".repeat(1024)));
        step.detail.expected = Some(json!({"status":"Accepted"}));
        let shown = step.comparison();
        assert!(
            shown.contains(r#"expected {"status":"Accepted"}"#),
            "{shown}"
        );
        assert!(shown.contains(r"actual bad\u{000a}\u{202e}"), "{shown}");
        assert!(!shown.contains("raw answer"));
        assert!(shown.len() < 350);
    }
}
