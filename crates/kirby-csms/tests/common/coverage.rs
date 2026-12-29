//! The Part 6 coverage pages, shared by `csms_checks.rs` (`docs/csms-coverage.md`) and
//! `station_checks.rs` (`docs/station-coverage.md`): the test case list of one side, the
//! reasons for cases without a check and the generated page.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One side of Part 6: the CSMS test cases or the charging-station test cases.
pub struct Side {
    /// Directory under `conformance/` with `test-cases.toml`, `coverage.toml` and the checks.
    pub dir: &'static str,
    /// Suffix of every test case id of the side (`_CSMS`, `_CS`).
    pub suffix: &'static str,
    /// The side in messages: `CSMS`, `charging-station`.
    pub label: &'static str,
    /// The generated page under `docs/`.
    pub page: &'static str,
    /// The start of the page, up to and including the header of the summary table.
    pub intro: &'static str,
    /// The environment variable that makes the page test rewrite the page.
    pub update_env: &'static str,
    /// The test binary that holds the page test.
    pub test_binary: &'static str,
}

/// One test case of `conformance/<side>/test-cases.toml`.
pub struct TestCase {
    pub id: String,
    pub title: String,
    pub editions: Vec<String>,
    pub use_cases: Vec<String>,
    pub requirements: Vec<String>,
}

/// Test case id -> the check files that follow it, as (`2.0.1` or `2.1`, path under the
/// side's directory).
pub type Checked = BTreeMap<String, Vec<(&'static str, String)>>;

impl Side {
    /// `conformance/<dir>/<path>`.
    pub fn path(&self, path: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance")
            .join(self.dir)
            .join(path)
    }
}

fn table(path: &Path) -> toml::Table {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} is readable: {e}", path.display()))
        .parse()
        .unwrap_or_else(|e| panic!("{} parses: {e}", path.display()))
}

pub fn strings(value: &toml::Value, key: &str, id: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(toml::Value::as_array)
        .unwrap_or_else(|| panic!("{id}: `{key}` is a list"))
        .iter()
        .map(|item| {
            item.as_str()
                .unwrap_or_else(|| panic!("{id}: `{key}` holds strings"))
                .to_owned()
        })
        .collect()
}

/// `TC_K_100_CSMS` -> (`K`, 100), the order of the page.
pub fn case_order(id: &str) -> (char, u32) {
    let mut parts = id.split('_');
    let block = parts.nth(1).and_then(|b| b.chars().next()).unwrap_or('?');
    let number = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    (block, number)
}

/// The test cases of `side`, in page order.
pub fn test_cases(side: &Side) -> Vec<TestCase> {
    let mut cases: Vec<TestCase> = table(&side.path("test-cases.toml"))
        .iter()
        .map(|(id, value)| {
            assert!(
                id.starts_with("TC_") && id.ends_with(side.suffix) && case_order(id).1 > 0,
                "{id} is a {} test case id",
                side.label
            );
            let editions = strings(value, "editions", id);
            assert!(
                !editions.is_empty() && editions.iter().all(|e| e == "2.0.1" || e == "2.1"),
                "{id}: {editions:?}"
            );
            TestCase {
                id: id.clone(),
                title: value
                    .get("title")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_else(|| panic!("{id} has a title"))
                    .to_owned(),
                editions,
                use_cases: strings(value, "use_cases", id),
                requirements: strings(value, "requirements", id),
            }
        })
        .collect();
    cases.sort_by_key(|case| case_order(&case.id));
    cases
}

/// Test case id -> why it has no check, from `conformance/<side>/coverage.toml`.
pub fn not_checked(side: &Side) -> BTreeMap<String, String> {
    let table = table(&side.path("coverage.toml"));
    assert_eq!(
        table.keys().collect::<Vec<_>>(),
        ["not_checked"],
        "coverage.toml"
    );
    let mut reasons = BTreeMap::new();
    for group in table["not_checked"].as_array().expect("a list of groups") {
        let reason = group["reason"].as_str().expect("a reason").to_owned();
        assert!(
            !reason.ends_with('.'),
            "{reason}: no full stop, the page adds one"
        );
        for id in strings(group, "cases", &reason) {
            assert!(
                reasons.insert(id.clone(), reason.clone()).is_none(),
                "{id} is listed twice in coverage.toml"
            );
        }
    }
    reasons
}

pub const BLOCKS: [(char, &str); 19] = [
    ('A', "Security"),
    ('B', "Provisioning"),
    ('C', "Authorization"),
    ('D', "Local authorization list management"),
    ('E', "Transactions"),
    ('F', "Remote control"),
    ('G', "Availability"),
    ('H', "Reservation"),
    ('I', "Tariff and cost"),
    ('J', "Meter values"),
    ('K', "Smart charging"),
    ('L', "Firmware management"),
    ('M', "ISO 15118 certificate management"),
    ('N', "Diagnostics"),
    ('O', "Display message"),
    ('P', "Data transfer"),
    ('Q', "Bidirectional power transfer"),
    ('R', "DER control"),
    ('S', "Battery swapping"),
];

/// Checks that the checks, the test case list and `coverage.toml` agree: every check follows
/// a test case of its edition and carries its title (`description` reads the description of
/// a check file), and a case is either checked or has a reason, never both.
pub fn check_consistency(
    side: &Side,
    cases: &[TestCase],
    checked: &Checked,
    reasons: &BTreeMap<String, String>,
    description: impl Fn(&str) -> String,
) {
    compare_references(side, cases);
    let by_id: BTreeMap<&str, &TestCase> =
        cases.iter().map(|case| (case.id.as_str(), case)).collect();
    for (id, files) in checked {
        let case = by_id
            .get(id.as_str())
            .unwrap_or_else(|| panic!("{id} is not a Part 6 {} test case", side.label));
        for (version, file) in files {
            assert!(
                case.editions.iter().any(|e| e == version),
                "{file}: {id} is not in the {version} Part 6"
            );
            assert_eq!(description(file), case.title, "{file}: the title");
        }
        assert!(
            !reasons.contains_key(id),
            "{id} is checked: drop it from coverage.toml"
        );
    }
    for id in reasons.keys() {
        assert!(
            by_id.contains_key(id.as_str()),
            "coverage.toml: {id} is not a test case"
        );
    }
}

/// The text of the side's coverage page.
pub fn coverage_page(
    side: &Side,
    cases: &[TestCase],
    checked: &Checked,
    reasons: &BTreeMap<String, String>,
) -> String {
    use std::fmt::Write as _;
    let in_edition = |case: &TestCase, version: &str| case.editions.iter().any(|e| e == version);
    let is_checked = |case: &TestCase, version: &str| {
        checked
            .get(&case.id)
            .is_some_and(|files| files.iter().any(|(v, _)| *v == version))
    };
    let mut page = String::from(side.intro);
    let count = |block: Option<char>, version: &str, only_checked: bool| {
        cases
            .iter()
            .filter(|case| block.is_none_or(|b| case_order(&case.id).0 == b))
            .filter(|case| in_edition(case, version))
            .filter(|case| !only_checked || is_checked(case, version))
            .count()
    };
    for (block, name) in BLOCKS {
        let _ = writeln!(
            page,
            "| [{block} {name}](#{anchor}) | {} | {} | {} | {} |",
            count(Some(block), "2.0.1", false),
            count(Some(block), "2.0.1", true),
            count(Some(block), "2.1", false),
            count(Some(block), "2.1", true),
            anchor = format!("{block} {name}").to_lowercase().replace(' ', "-"),
        );
    }
    let _ = writeln!(
        page,
        "| All | {} | {} | {} | {} |",
        count(None, "2.0.1", false),
        count(None, "2.0.1", true),
        count(None, "2.1", false),
        count(None, "2.1", true),
    );
    for (block, name) in BLOCKS {
        let _ = write!(
            page,
            "\n## {block} {name}\n\n| Test case | Title | Requirements | Check |\n| --- | --- | --- | --- |\n"
        );
        for case in cases.iter().filter(|c| case_order(&c.id).0 == block) {
            let refs = if case.requirements.is_empty() {
                if case.use_cases.is_empty() {
                    "none named".to_owned()
                } else {
                    format!("use case {}", case.use_cases.join(", "))
                }
            } else {
                case.requirements.join(", ")
            };
            let check = match (checked.get(&case.id), reasons.get(&case.id)) {
                (Some(files), _) => files
                    .iter()
                    .map(|(version, file)| {
                        format!("[{version}](../conformance/{}/{file})", side.dir)
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                (None, Some(reason)) => format!("Not checked: {reason}."),
                (None, None) => "Not checked yet".to_owned(),
            };
            // C_127 appears in both indexes, but its prerequisites exist only in 2.1.
            let check = if case.id == "TC_C_127_CS" && !is_checked(case, "2.0.1") {
                format!("{check}. OCPP 2.0.1 lacks SetDefaultTariff and NotifyWebPaymentStarted.")
            } else {
                check
            };
            let only = if in_edition(case, "2.0.1") {
                ""
            } else {
                " (2.1 only)"
            };
            let _ = writeln!(
                page,
                "| `{}`{only} | {} | {refs} | {check} |",
                case.id, case.title
            );
        }
    }
    page
}

/// Keep the report lookup in the published core crate in sync with the Part 6 index.
fn compare_references(side: &Side, cases: &[TestCase]) {
    use std::fmt::Write as _;
    let mut index = String::new();
    for case in cases {
        writeln!(
            index,
            "{}|{}|{}|{}",
            case.id,
            case.editions.join(","),
            case.use_cases.join(","),
            case.requirements.join(",")
        )
        .unwrap();
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kirby-ocpp-core/src/scenario/references")
        .join(format!("{}.txt", side.dir));
    compare_file(side, &path, &index);
}

/// Fails when `docs/<page>` differs from `page`; with the side's update variable set it
/// rewrites the file instead.
pub fn compare_page(side: &Side, page: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(side.page);
    compare_file(side, &path, page);
}

fn compare_file(side: &Side, path: &Path, expected: &str) {
    let current = std::fs::read_to_string(path).unwrap_or_default();
    if current.replace("\r\n", "\n") != expected {
        if std::env::var_os(side.update_env).is_some() {
            std::fs::write(path, expected).unwrap();
            return;
        }
        panic!(
            "{} is out of date: run `{}=1 cargo test -p kirby-csms --test {} coverage`",
            path.display(),
            side.update_env,
            side.test_binary
        );
    }
}
