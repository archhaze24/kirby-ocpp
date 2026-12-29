//! Command-line interface. Precedence is CLI flag > environment variable (`KIRBY_CSMS_*`) >
//! default; booleans accept only `true/false/t/f/yes/no/y/n/on/off/1/0` (any case), like `kirby-ocpp`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::builder::BoolishValueParser;
use clap::{ArgAction, Parser};
use kirby_csms_core::{CsmsConfig, SecurityProfile, SigningCa, SubprotocolPolicy, TransactionIds};

/// Terminal OCPP 1.6J, 2.0.1 and 2.1 central system (CSMS) for charge point firmware
/// development and load tests.
///
/// Accepts any number of stations on ws(s)://HOST:PORT/<any prefix>/<station id>. It opens the
/// terminal UI on a terminal; headless, it prints events and reads JSON-line commands on stdin.
/// With --script it runs a TOML script against the stations that connect and exits with its
/// verdict.
///
/// Settings come from flags, then environment variables, then the --config file, then
/// defaults.
#[derive(Debug, Parser)]
#[command(
    name = "kirby-csms",
    version,
    about,
    group(clap::ArgGroup::new("run_input").args(["script", "replay"])),
    group(
        clap::ArgGroup::new("api_on")
            .args(["api_listen", "web"])
            .multiple(true)
    ),
    after_help = "Examples:\n  \
  kirby-csms --listen 0.0.0.0:9000\n  \
  kirby-csms --listen 127.0.0.1:0 --json --subprotocol omit\n  \
  kirby-csms --tls-cert cert.pem --tls-key key.pem\n  \
  kirby-csms --script suite.toml --junit junit.xml --timeout 120\n  \
  kirby-csms --script checks/ --var station=CP-1 --tag smoke --report suite.json\n  \
  kirby-csms --replay session.jsonl --timeout 300\n  \
  echo '{\"station\":\"CP-1\",\"action\":\"Reset\",\"payload\":{\"type\":\"Soft\"}}' | kirby-csms\n  \
  kirby-csms ctl stations   (control a running server through its HTTP API)\n\n\
Exit codes: 0 success or clean shutdown, 1 failure (a failed or timed-out script or replay, a runtime error), 2 usage or configuration error, 130 script or replay interrupted by SIGINT."
)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a CLI struct mirrors its flags one to one"
)]
pub struct Cli {
    /// Address to listen on; port 0 picks a free port (the real address is printed first)
    #[arg(
        long,
        env = "KIRBY_CSMS_LISTEN",
        value_name = "ADDR",
        default_value = "0.0.0.0:9000",
        value_parser = listen_addr
    )]
    pub listen: SocketAddr,

    /// Serve the local HTTP control API on this address; port 0 picks a free port
    ///
    /// Off by default. A non-loopback address needs a token (--api-token or --api-token-file)
    /// and --api-tls-cert.
    #[arg(
        long,
        env = "KIRBY_CSMS_API_LISTEN",
        value_name = "ADDR",
        value_parser = api_listen_addr
    )]
    pub api_listen: Option<SocketAddr>,

    /// Serve the web UI on the API listener (127.0.0.1:9100 without --api-listen)
    #[arg(
        long, env = "KIRBY_CSMS_WEB", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub web: bool,

    /// Bearer token the API requires (visible in ps: prefer --api-token-file or the
    /// environment variable); needs --api-listen or --web
    #[arg(
        long, env = "KIRBY_CSMS_API_TOKEN", value_name = "TOKEN", hide_env_values = true,
        value_parser = non_empty_secret, requires = "api_on", conflicts_with = "api_token_file"
    )]
    pub api_token: Option<String>,

    /// File holding the API bearer token (read once, trailing newline dropped); needs
    /// --api-listen or --web
    #[arg(
        long, env = "KIRBY_CSMS_API_TOKEN_FILE", value_name = "FILE", value_parser = non_empty_path,
        requires = "api_on"
    )]
    pub api_token_file: Option<PathBuf>,

    /// Server certificate chain (PEM) that makes the API serve HTTPS; needs --api-tls-key
    ///
    /// Also needs --api-listen or --web. A non-loopback --api-listen needs it.
    #[arg(
        long, env = "KIRBY_CSMS_API_TLS_CERT", value_name = "FILE", value_parser = non_empty_path,
        requires = "api_tls_key", requires = "api_on"
    )]
    pub api_tls_cert: Option<PathBuf>,

    /// Private key (PEM) of --api-tls-cert
    #[arg(
        long, env = "KIRBY_CSMS_API_TLS_KEY", value_name = "FILE", value_parser = non_empty_path,
        requires = "api_tls_cert"
    )]
    pub api_tls_key: Option<PathBuf>,

    /// CA certificate(s) (PEM) that every API client certificate must chain to (mutual TLS);
    /// needs --api-tls-cert
    #[arg(
        long, env = "KIRBY_CSMS_API_TLS_CLIENT_CA", value_name = "FILE",
        value_parser = non_empty_path, requires = "api_tls_cert"
    )]
    pub api_tls_client_ca: Option<PathBuf>,

    /// Server certificate chain (PEM) for wss://; needs --tls-key
    #[arg(long, env = "KIRBY_CSMS_TLS_CERT", value_name = "FILE", value_parser = non_empty_path, requires = "tls_key")]
    pub tls_cert: Option<PathBuf>,

    /// Private key (PEM) of --tls-cert
    #[arg(long, env = "KIRBY_CSMS_TLS_KEY", value_name = "FILE", value_parser = non_empty_path, requires = "tls_cert")]
    pub tls_key: Option<PathBuf>,

    /// CA certificate(s) (PEM) that every station client certificate must chain to (mutual
    /// TLS); needs --tls-cert
    #[arg(long, env = "KIRBY_CSMS_TLS_CLIENT_CA", value_name = "FILE", value_parser = non_empty_path, requires = "tls_cert")]
    pub tls_client_ca: Option<PathBuf>,

    /// Relay every station to this CSMS (ws:// or wss://); not with --replay
    ///
    /// The station id is appended as the last path segment unless the URL already ends with
    /// it. Response rules, faults and own commands still apply.
    // Parsed by `parse_upstream` rather than by clap, so that a rejected value (which may hold a
    // password) is never echoed in an error message.
    #[arg(
        id = "upstream",
        long = "upstream",
        env = "KIRBY_CSMS_UPSTREAM",
        value_name = "URL",
        hide_env_values = true,
        conflicts_with = "replay"
    )]
    upstream_raw: Option<String>,

    /// The parsed `--upstream`.
    #[arg(skip)]
    pub upstream: Option<url::Url>,

    /// CA certificate(s) (PEM) for a wss:// upstream; replaces the system roots
    #[arg(
        long, env = "KIRBY_CSMS_UPSTREAM_CA", value_name = "FILE", value_parser = non_empty_path,
        requires = "upstream"
    )]
    pub upstream_ca: Option<PathBuf>,

    /// Client certificate chain (PEM) presented to a wss:// upstream; needs --upstream-key
    #[arg(
        long, env = "KIRBY_CSMS_UPSTREAM_CERT", value_name = "FILE",
        value_parser = non_empty_path, requires = "upstream_key", requires = "upstream"
    )]
    pub upstream_cert: Option<PathBuf>,

    /// Private key (PEM) of --upstream-cert
    #[arg(
        long, env = "KIRBY_CSMS_UPSTREAM_KEY", value_name = "FILE", value_parser = non_empty_path,
        requires = "upstream_cert"
    )]
    pub upstream_key: Option<PathBuf>,

    /// Security profile: 0 none, 1 Basic Auth, 2 Basic Auth and TLS, 3 TLS with client
    /// certificates
    ///
    /// With profile 3 the CN of the client certificate must equal the station id.
    #[arg(
        long, env = "KIRBY_CSMS_SECURITY_PROFILE", value_name = "0..3",
        default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=3)
    )]
    pub security_profile: u8,

    /// Basic Auth key of one station as ID=KEY; repeatable
    ///
    /// The station sends its id as the user name and the key as the password. The variable
    /// KIRBY_CSMS_AUTH_KEY holds several entries separated by `;` and is used only when no
    /// --auth-key is given. A flag value is visible in ps: prefer the variable or
    /// --auth-keys-file.
    // Parsed by `apply_env_auth_keys` rather than by clap, so that a rejected value is never
    // echoed in an error message.
    #[arg(long = "auth-key", value_name = "ID=KEY", hide_env_values = true)]
    auth_key_raw: Vec<String>,

    /// The parsed `--auth-key` (or `KIRBY_CSMS_AUTH_KEY`) entries.
    #[arg(skip)]
    pub auth_keys: Vec<(String, String)>,

    /// File of Basic Auth keys, one ID=KEY per line; blank lines and # comments are skipped
    ///
    /// A warning is printed when the file is readable by group or others (unix).
    #[arg(long, env = "KIRBY_CSMS_AUTH_KEYS_FILE", value_name = "FILE", value_parser = non_empty_path)]
    pub auth_keys_file: Option<PathBuf>,

    /// Basic Auth key for stations without an ID=KEY entry
    #[arg(
        long, env = "KIRBY_CSMS_DEFAULT_AUTH_KEY", value_name = "KEY",
        hide_env_values = true, value_parser = non_empty_secret,
        conflicts_with = "default_auth_key_file"
    )]
    pub default_auth_key: Option<String>,

    /// File holding the default Basic Auth key (read once, trailing newline dropped)
    ///
    /// A warning is printed when the file is readable by group or others (unix).
    #[arg(long, env = "KIRBY_CSMS_DEFAULT_AUTH_KEY_FILE", value_name = "FILE", value_parser = non_empty_path)]
    pub default_auth_key_file: Option<PathBuf>,

    /// CA certificate (PEM) that signs station CSRs; needs --signing-ca-key
    ///
    /// Every SignCertificate answered Accepted gets a CertificateSigned with the leaf and this
    /// certificate.
    #[arg(
        long, env = "KIRBY_CSMS_SIGNING_CA_CERT", value_name = "FILE",
        value_parser = non_empty_path, requires = "signing_ca_key"
    )]
    pub signing_ca_cert: Option<PathBuf>,

    /// Private key (PEM) of --signing-ca-cert
    ///
    /// Unencrypted PKCS#8 (BEGIN PRIVATE KEY). A warning is printed when the file is readable
    /// by group or others (unix).
    #[arg(
        long, env = "KIRBY_CSMS_SIGNING_CA_KEY", value_name = "FILE",
        value_parser = non_empty_path, requires = "signing_ca_cert"
    )]
    pub signing_ca_key: Option<PathBuf>,

    /// WebSocket subprotocol policy: require:NAME, require:A,B, select:NAME, omit or reject
    ///
    /// require:NAME refuses clients that do not offer NAME. require:A,B selects the first name
    /// the client offers that is on the list and refuses the client if it offers none.
    /// select:NAME always selects NAME, omit selects nothing, reject refuses every upgrade. The
    /// default serves OCPP 1.6, 2.0.1 and 2.1; a client that offers several gets the one it
    /// lists first.
    #[arg(
        long, env = "KIRBY_CSMS_SUBPROTOCOL", value_name = "POLICY",
        default_value = "require:ocpp1.6,ocpp2.0.1,ocpp2.1", value_parser = parse_policy
    )]
    pub subprotocol: SubprotocolPolicy,

    /// OCPP 1.6 StartTransaction ids: fixed:ID (every transaction gets ID) or incrementing:FIRST
    #[arg(
        long, env = "KIRBY_CSMS_TRANSACTION_IDS", value_name = "POLICY",
        default_value = "fixed:123", value_parser = parse_transaction_ids
    )]
    pub transaction_ids: TransactionIds,

    /// Heartbeat interval sent in the BootNotification answer
    #[arg(
        long, env = "KIRBY_CSMS_HEARTBEAT_INTERVAL", value_name = "SECONDS",
        default_value_t = 300, value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub heartbeat_interval: u32,

    /// Frames kept per station; 0 keeps none
    #[arg(
        long,
        env = "KIRBY_CSMS_HISTORY_CAP",
        value_name = "COUNT",
        default_value_t = 1000
    )]
    pub history_cap: usize,

    /// Show AuthorizationKey values in frame logs and history instead of ***
    #[arg(
        long, env = "KIRBY_CSMS_SHOW_SECRETS", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub show_secrets: bool,

    /// Validate inbound CALLs against the schemas of the session's protocol; an invalid one
    /// gets a CALLERROR
    ///
    /// A scripted fault on the same action still wins; unknown actions are not checked. On
    /// OCPP 2.1 sessions it also validates station SENDs and CALLRESULTs to CSMS calls.
    #[arg(
        long, env = "KIRBY_CSMS_VALIDATE_INBOUND", value_name = "BOOL", default_value_t = true,
        action = ArgAction::Set, value_parser = BoolishValueParser::new()
    )]
    pub validate_inbound: bool,

    /// WebSocket ping interval per station; 0 disables the watchdog
    #[arg(
        long,
        env = "KIRBY_CSMS_PING_INTERVAL",
        value_name = "SECONDS",
        default_value_t = 30
    )]
    pub ping_interval: u32,

    /// Drop a station that sends nothing this long after a ping
    ///
    /// A non-zero --ping-interval below this value is a usage error.
    #[arg(
        long, env = "KIRBY_CSMS_PONG_TIMEOUT", value_name = "SECONDS",
        default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub pong_timeout: u32,

    /// Stopped transactions kept per station; 0 keeps none
    #[arg(
        long,
        env = "KIRBY_CSMS_TRANSACTION_HISTORY_CAP",
        value_name = "COUNT",
        default_value_t = 100
    )]
    pub transaction_history_cap: usize,

    /// How long a command to a station may wait for its answer, 1 to 86400
    #[arg(
        long, env = "KIRBY_CSMS_CALL_TIMEOUT", value_name = "SECONDS",
        default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    pub call_timeout: u64,

    /// One JSON object per line
    #[arg(
        long, env = "KIRBY_CSMS_JSON", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub json: bool,

    /// Also append every event as a JSON line to this file
    #[arg(long, env = "KIRBY_CSMS_LOG_FILE", value_name = "PATH", value_parser = non_empty_path)]
    pub log_file: Option<PathBuf>,

    /// Record all station frames to this JSON-lines file, secrets redacted
    ///
    /// An existing file is an error without --record-overwrite.
    #[arg(long, value_name = "PATH", value_parser = non_empty_path)]
    pub record: Option<PathBuf>,

    /// Replace the --record file when it exists
    #[arg(long, requires = "record")]
    pub record_overwrite: bool,

    /// Read JSON-line commands from stdin, also on a terminal
    ///
    /// Automatic when stdin is not a terminal and there is no --script or --replay.
    #[arg(
        long, env = "KIRBY_CSMS_STDIN", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub stdin: bool,

    /// Never start the terminal UI; print events to stdout
    ///
    /// Automatic when stdout or stdin is not a terminal, and with --json, --script, --replay
    /// or --stdin.
    #[arg(
        long, env = "KIRBY_CSMS_NO_TUI", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub no_tui: bool,

    /// Color of the terminal UI; without color it marks states with text
    #[arg(
        long,
        env = "KIRBY_CSMS_COLOR",
        value_name = "WHEN",
        value_enum,
        default_value = "auto"
    )]
    pub color: ColorChoice,

    /// Clock in front of event lines in the terminal UI and human output; --json keeps its own
    /// timestamps
    #[arg(
        long,
        env = "KIRBY_CSMS_TIME",
        value_name = "ZONE",
        value_enum,
        default_value = "utc"
    )]
    pub time: TimeChoice,

    /// Run this TOML script against the connecting stations, print the report and exit
    ///
    /// A directory (every `*.toml` directly inside, sorted by name), a repeated --script or a
    /// selection, --fail-fast or CI output flag runs a suite: the scripts one after another
    /// against the same stations, with one suite report.
    #[arg(long, env = "KIRBY_CSMS_SCRIPT", value_name = "PATH", value_parser = non_empty_path)]
    pub script: Vec<PathBuf>,

    /// Send the CSMS CALLs of a --record recording to the connecting stations, then exit;
    /// excludes --script
    #[arg(long, value_name = "FILE", value_parser = non_empty_path)]
    pub replay: Option<PathBuf>,

    /// Write the script report as JSON to this file (a suite: the suite summary); needs
    /// --script
    #[arg(long, value_name = "PATH", value_parser = non_empty_path, requires = "script")]
    pub report: Option<PathBuf>,

    /// Write the script report as JUnit XML to this file (a suite: one test suite per
    /// script); needs --script
    #[arg(long, value_name = "PATH", value_parser = non_empty_path, requires = "script")]
    pub junit: Option<PathBuf>,

    /// Set a script variable: ${NAME} becomes VALUE; repeatable, needs --script
    ///
    /// Overrides [vars]; true, false and numbers keep their type, unless the [vars] default
    /// is a string: then the value stays text as written.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = script_var, requires = "script")]
    pub vars: Vec<(String, serde_json::Value, String)>,

    /// Fail the script or the replay after this long, 1 to 86400; per script in a suite
    #[arg(
        long, value_name = "SECONDS", default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(1..=86_400), requires = "run_input"
    )]
    pub timeout: u64,

    /// Run a shell command for each manual_action step in a script
    ///
    /// Read one JSON line from stdin with type, schema, scenario, station, step, text,
    /// call, example and timeout_ms. The KIRBY_CSMS_ACTION_* variables use the suffixes
    /// SCENARIO, STATION, STEP, TEXT, CALL and EXAMPLE. A nonzero exit fails the step.
    /// If CALL is empty, exit 0 to confirm. Otherwise the station must also send the CALL.
    /// See "Manual actions" in docs/scenarios.md.
    #[arg(long, value_name = "COMMAND", value_parser = non_empty_text, requires = "script")]
    pub on_manual_action: Option<String>,

    /// Stop a suite after the first failed script; the rest are reported as SKIP
    #[arg(long, requires = "script")]
    pub fail_fast: bool,

    /// Run only scripts whose name matches this glob (`*`, `?`); repeatable, any match
    /// selects
    #[arg(long, value_name = "GLOB", value_parser = non_empty_text, requires = "script")]
    pub filter: Vec<String>,

    /// Leave out scripts whose name matches this glob, after --filter; repeatable
    #[arg(long, value_name = "GLOB", value_parser = non_empty_text, requires = "script")]
    pub skip: Vec<String>,

    /// Run only scripts that carry this tag; repeatable, a script needs every given tag
    #[arg(long, value_name = "TAG", value_parser = non_empty_text, requires = "script")]
    pub tag: Vec<String>,

    /// Leave out scripts that carry this tag; repeatable, any given tag leaves one out
    #[arg(long, value_name = "TAG", value_parser = non_empty_text, requires = "script")]
    pub skip_tag: Vec<String>,

    /// Print a GitHub Actions ::error command for every failed script of a suite (not with
    /// --json)
    #[arg(long, requires = "script")]
    pub github_annotations: bool,

    /// Write a Markdown summary table of a suite to this file
    ///
    /// The table is also appended to the file named by $GITHUB_STEP_SUMMARY when that variable
    /// is set, with or without this flag.
    #[arg(long, value_name = "PATH", value_parser = non_empty_path, requires = "script")]
    pub summary_md: Option<PathBuf>,

    /// Print third-party license notices and exit
    #[arg(long)]
    pub licenses: bool,

    /// Read settings from this TOML file; flags and environment variables win over it
    #[arg(
        long, env = "KIRBY_CSMS_CONFIG", value_name = "FILE", value_parser = non_empty_path
    )]
    pub config: Option<PathBuf>,

    /// Apply the [profile.NAME] tables of the configuration file; needs --config
    #[arg(long, env = "KIRBY_CSMS_PROFILE", value_name = "NAME", value_parser = non_empty_text)]
    pub profile: Option<String>,

    /// Print the effective configuration and exit: JSON, or with =toml a file for --config
    #[arg(
        long, value_name = "FORMAT", value_enum, num_args = 0..=1, require_equals = true,
        default_missing_value = "json", conflicts_with = "check_config"
    )]
    pub print_config: Option<PrintFormat>,

    /// Validate the configuration file, the profile and every flag, then exit (0 valid, 2
    /// invalid); never binds a port
    #[arg(long)]
    pub check_config: bool,

    /// Station and rule blocks of the configuration file (not a flag).
    #[arg(skip)]
    pub blocks: crate::settings::Blocks,
}

/// `--print-config` formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PrintFormat {
    /// The effective settings as JSON.
    Json,
    /// A configuration file that `--config` accepts.
    Toml,
}

/// `--color` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorChoice {
    /// Color unless `NO_COLOR` is set and non-empty.
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

impl ColorChoice {
    /// Whether the terminal UI draws without color.
    #[must_use]
    pub fn monochrome(self, no_color: bool) -> bool {
        match self {
            Self::Always => false,
            Self::Never => true,
            Self::Auto => no_color,
        }
    }

    /// The name used on the command line and in the configuration file.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

/// `--time` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum TimeChoice {
    /// UTC (the default).
    Utc,
    /// The time zone of this machine.
    Local,
    /// No timestamp.
    None,
}

impl TimeChoice {
    /// The mode the output layers use.
    #[must_use]
    pub fn mode(self) -> kirby_ocpp_core::timefmt::TimeMode {
        use kirby_ocpp_core::timefmt::TimeMode;
        match self {
            Self::Utc => TimeMode::Utc,
            Self::Local => TimeMode::Local,
            Self::None => TimeMode::None,
        }
    }
}

/// The command with the `--help` headings that name the tables of the configuration file.
pub fn command() -> clap::Command {
    use clap::CommandFactory;
    // `ctl` is parsed on its own (see `main`); it is registered here for `--help` and the man
    // pages only.
    let mut command = Cli::command()
        .disable_help_subcommand(true)
        .subcommand(crate::ctl::command());
    for (heading, ids) in HEADINGS {
        for id in *ids {
            command = command.mut_arg(*id, |arg| arg.help_heading(*heading));
        }
    }
    command
}

/// `--help` headings: the heading of a group of flags and the ids of its arguments.
const HEADINGS: &[(&str, &[&str])] = &[
    ("Listener", &["listen", "subprotocol"]),
    (
        "API",
        &[
            "api_listen",
            "web",
            "api_token",
            "api_token_file",
            "api_tls_cert",
            "api_tls_key",
            "api_tls_client_ca",
        ],
    ),
    ("TLS", &["tls_cert", "tls_key", "tls_client_ca"]),
    (
        "Relay",
        &["upstream", "upstream_ca", "upstream_cert", "upstream_key"],
    ),
    (
        "Security",
        &[
            "security_profile",
            "auth_key_raw",
            "auth_keys_file",
            "default_auth_key",
            "default_auth_key_file",
            "signing_ca_cert",
            "signing_ca_key",
            "show_secrets",
        ],
    ),
    (
        "Behavior",
        &[
            "transaction_ids",
            "heartbeat_interval",
            "validate_inbound",
            "ping_interval",
            "pong_timeout",
            "call_timeout",
            "history_cap",
            "transaction_history_cap",
        ],
    ),
    (
        "Output",
        &[
            "json",
            "log_file",
            "record",
            "record_overwrite",
            "stdin",
            "no_tui",
            "color",
            "time",
            "licenses",
        ],
    ),
    (
        "Script and replay",
        &[
            "script",
            "replay",
            "report",
            "junit",
            "vars",
            "timeout",
            "on_manual_action",
            "fail_fast",
            "filter",
            "skip",
            "tag",
            "skip_tag",
            "github_annotations",
            "summary_md",
        ],
    ),
    (
        "Configuration",
        &["config", "profile", "print_config", "check_config"],
    ),
];

impl Cli {
    /// Parses the process arguments, with the configuration file applied when `--config` is
    /// given; exits on `--help`, `--version` and usage errors.
    pub fn parse_args() -> Self {
        use clap::FromArgMatches;
        let (mut matches, blocks) = crate::settings::parse_matches(std::env::args_os().collect());
        if let Some(name) = matches.subcommand_name() {
            eprintln!("error: `{name}` must be the first argument: kirby-csms {name} [OPTIONS]");
            std::process::exit(2);
        }
        let mut cli = Self::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit());
        cli.blocks = blocks;
        cli
    }

    /// Whether any source names an authorization key: the flags, the keys file, the default
    /// key (or its file) or a `[[station]]` block of the configuration file.
    fn has_auth_key_source(&self) -> bool {
        !self.auth_keys.is_empty()
            || !self.auth_key_raw.is_empty()
            || self.auth_keys_file.is_some()
            || self.default_auth_key.is_some()
            || self.default_auth_key_file.is_some()
            || self
                .blocks
                .stations
                .iter()
                .any(|station| station.auth_key_file.is_some())
    }

    /// Replaces `--default-auth-key-file` by the key it holds. The error names the file,
    /// never the key.
    pub fn load_default_key_file(&mut self) -> Result<(), String> {
        if let Some(path) = &self.default_auth_key_file {
            let key = read_key_file(
                path,
                &self.source_name("security.default_auth_key_file", "--default-auth-key-file"),
            )?;
            self.default_auth_key = Some(key);
        }
        Ok(())
    }
}

impl Cli {
    /// Reads `--signing-ca-cert` and `--signing-ca-key` (the key like other key files, with
    /// the permission warning). Errors name the file and the setting, never key material.
    pub fn load_signing_ca(&self) -> Result<Option<Arc<SigningCa>>, String> {
        let (Some(cert_path), Some(key_path)) = (&self.signing_ca_cert, &self.signing_ca_key)
        else {
            return Ok(None);
        };
        let cert_name = self.source_name("security.signing_ca_cert", "--signing-ca-cert");
        let cert = std::fs::read_to_string(cert_path)
            .map_err(|e| format!("{cert_name}: cannot read {}: {e}", cert_path.display()))?;
        let key = read_key_file(
            key_path,
            &self.source_name("security.signing_ca_key", "--signing-ca-key"),
        )?;
        let ca = SigningCa::from_pem(&cert, &key).map_err(|e| e.to_string())?;
        Ok(Some(Arc::new(ca)))
    }

    /// How an error names a setting: the configuration file key when the value came from the
    /// file, the flag otherwise.
    fn source_name(&self, key_path: &str, flag: &str) -> String {
        if self.blocks.file_keys.iter().any(|key| key == key_path) {
            format!("`{key_path}`")
        } else {
            flag.to_owned()
        }
    }
}

/// Reads a file that holds one key: a trailing line end is dropped, an empty key is an error.
pub use kirby_ocpp_http::key_file::{read_key_file, warn_if_shared};

fn non_empty_text(value: &str) -> Result<String, String> {
    if value.is_empty() {
        Err("must not be empty".to_owned())
    } else {
        Ok(value.to_owned())
    }
}

/// Parses a `--var` argument.
fn script_var(text: &str) -> Result<(String, serde_json::Value, String), String> {
    kirby_ocpp_core::scenario::vars::parse_assignment_text(text)
}

/// Where the API listens with `--web` and no `--api-listen`.
pub const DEFAULT_WEB_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 9100);

impl Cli {
    /// The address of the API listener: `--api-listen`, else [`DEFAULT_WEB_LISTEN`] with
    /// `--web`, else none (the API is off).
    pub fn api_addr(&self) -> Option<SocketAddr> {
        self.api_listen.or(self.web.then_some(DEFAULT_WEB_LISTEN))
    }

    /// The API token (`--api-token`, or the content of `--api-token-file`), checked against
    /// the listen address: a non-loopback address needs a token and TLS.
    pub fn api_token(&self) -> Result<Option<String>, String> {
        if self.api_addr().is_none()
            && (self.api_token.is_some()
                || self.api_token_file.is_some()
                || self.api_tls_cert.is_some())
        {
            return Err(
                "--api-token, --api-token-file and --api-tls-cert need --api-listen or --web"
                    .to_owned(),
            );
        }
        let token = if let Some(path) = &self.api_token_file {
            Some(read_key_file(
                path,
                &self.source_name("api.api_token_file", "--api-token-file"),
            )?)
        } else {
            self.api_token.clone()
        };
        if let Some(token) = &token
            && !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(
                "the API token must be visible ASCII without spaces or control characters"
                    .to_owned(),
            );
        }
        if let Some(addr) = self.api_addr()
            && !addr.ip().is_loopback()
        {
            if token.is_none() {
                return Err(format!(
                    "--api-listen {addr} is not a loopback address: set --api-token or --api-token-file"
                ));
            }
            if self.api_tls_cert.is_none() {
                return Err(format!(
                    "--api-listen {addr} is not a loopback address: the token would travel in \
                     clear text; set --api-tls-cert and --api-tls-key, or listen on a loopback \
                     address"
                ));
            }
        }
        Ok(token)
    }

    /// Whether the terminal UI should be tried: only for an interactive run.
    pub fn wants_tui(&self, stdin_is_terminal: bool, stdout_is_terminal: bool) -> bool {
        !self.no_tui
            && !self.json
            && !self.stdin
            && self.script.is_empty()
            && self.replay.is_none()
            && stdin_is_terminal
            && stdout_is_terminal
    }

    /// Whether `--script` runs a suite: a directory, several paths, or a flag that only a
    /// suite uses. One file without those flags runs on its own, with the report of one
    /// script.
    pub fn is_suite(&self) -> bool {
        match self.script.as_slice() {
            [] => false,
            [path] => {
                path.is_dir()
                    || self.fail_fast
                    || self.github_annotations
                    || self.summary_md.is_some()
                    || !self.filter.is_empty()
                    || !self.skip.is_empty()
                    || !self.tag.is_empty()
                    || !self.skip_tag.is_empty()
            }
            _ => true,
        }
    }

    /// The engine configuration (TLS is added by the caller).
    pub fn csms_config(&self) -> CsmsConfig {
        let mut config = CsmsConfig::new(self.listen);
        config.subprotocol = self.subprotocol.clone();
        config.transaction_ids = self.transaction_ids;
        config.heartbeat_interval = self.heartbeat_interval;
        config.history_cap = self.history_cap;
        config.show_secrets = self.show_secrets;
        config.validate_inbound = self.validate_inbound;
        config.ping_interval = Duration::from_secs(u64::from(self.ping_interval));
        config.pong_timeout = Duration::from_secs(u64::from(self.pong_timeout));
        config.transaction_history_cap = self.transaction_history_cap;
        config.call_timeout = Duration::from_secs(self.call_timeout);
        config.security.profile =
            SecurityProfile::from_number(self.security_profile).unwrap_or_default();
        config.security.keys.extend(self.auth_keys.iter().cloned());
        config
            .security
            .default_key
            .clone_from(&self.default_auth_key);
        config
    }

    /// Takes the keys from `KIRBY_CSMS_AUTH_KEY` (`ID=KEY;ID=KEY`) unless `--auth-key` was given.
    ///
    /// Also parses the raw `--auth-key` values. Errors name the flag or variable, never the value.
    pub fn apply_env_auth_keys(&mut self, env: Option<&str>) -> Result<(), String> {
        for raw in std::mem::take(&mut self.auth_key_raw) {
            let pair = parse_auth_key(&raw).map_err(|e| format!("--auth-key: {e}"))?;
            self.auth_keys.push(pair);
        }
        if !self.auth_keys.is_empty() {
            return reject_duplicates(&self.auth_keys, "--auth-key");
        }
        let Some(text) = env else {
            return Ok(());
        };
        for part in text.split(';').filter(|part| !part.is_empty()) {
            let pair = parse_auth_key(part).map_err(|e| format!("KIRBY_CSMS_AUTH_KEY: {e}"))?;
            self.auth_keys.push(pair);
        }
        reject_duplicates(&self.auth_keys, "KIRBY_CSMS_AUTH_KEY")
    }

    /// With profile 1 or 2 some key must exist once every source is loaded.
    pub fn require_keys(&self, config: &CsmsConfig) -> Result<(), String> {
        let profile = self.security_profile;
        if matches!(profile, 1 | 2)
            && config.security.keys.is_empty()
            && config.security.default_key.is_none()
        {
            return Err(format!(
                "--security-profile {profile} has no authorization key: no ID=KEY entry in \
                 --auth-key, --auth-keys-file or KIRBY_CSMS_AUTH_KEY, and no --default-auth-key"
            ));
        }
        Ok(())
    }

    /// Parses `--upstream` into [`Cli::upstream`]. Errors name the source, never the value.
    pub fn parse_upstream(&mut self) -> Result<(), String> {
        let Some(raw) = self.upstream_raw.as_deref() else {
            return Ok(());
        };
        let url = upstream_url(raw)
            .map_err(|e| format!("{}: {e}", self.source_name("relay.upstream", "--upstream")))?;
        self.upstream = Some(url);
        Ok(())
    }

    /// Checks the combination of the security and upstream TLS flags (the engine checks TLS
    /// itself).
    pub fn validate_security(&self) -> Result<(), String> {
        let upstream_tls = self.upstream_ca.is_some() || self.upstream_cert.is_some();
        if upstream_tls
            && self
                .upstream
                .as_ref()
                .is_some_and(|url| url.scheme() != "wss")
        {
            return Err(
                "--upstream-ca, --upstream-cert and --upstream-key need a wss:// --upstream"
                    .to_owned(),
            );
        }
        if self.ping_interval != 0 && self.ping_interval < self.pong_timeout {
            return Err(format!(
                "--ping-interval {} must not be less than --pong-timeout {} (or 0 to disable)",
                self.ping_interval, self.pong_timeout
            ));
        }
        let profile = self.security_profile;
        let tls = self.tls_cert.is_some();
        if profile >= 2 && !tls {
            return Err(format!(
                "--security-profile {profile} needs --tls-cert and --tls-key"
            ));
        }
        if profile == 3 && self.tls_client_ca.is_none() {
            return Err("--security-profile 3 needs --tls-client-ca".to_owned());
        }
        if profile != 3 && self.tls_client_ca.is_some() {
            return Err("--tls-client-ca is only used with --security-profile 3".to_owned());
        }
        let has_keys = self.has_auth_key_source();
        if matches!(profile, 1 | 2) && !has_keys {
            return Err(format!(
                "--security-profile {profile} needs --auth-key, --auth-keys-file, \
                 --default-auth-key, --default-auth-key-file or a [[station]] block with auth_key_file"
            ));
        }
        if !matches!(profile, 1 | 2) && has_keys {
            return Err(
                "authorization keys are only used with --security-profile 1 or 2".to_owned(),
            );
        }
        Ok(())
    }
}

/// Splits `ID=KEY` at the first `=`.
fn parse_auth_key(value: &str) -> Result<(String, String), String> {
    match value.split_once('=') {
        Some((id, key)) if !id.is_empty() && !key.is_empty() => Ok((id.to_owned(), key.to_owned())),
        _ => Err("expected ID=KEY with a non-empty id and key".to_owned()),
    }
}

/// Refuses the same station id twice in one source. Names the id (sanitised), never the key.
fn reject_duplicates(keys: &[(String, String)], source: &str) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    match keys.iter().find(|(id, _)| !seen.insert(id.as_str())) {
        Some((id, _)) => Err(format!(
            "{source}: duplicate station id `{}`",
            crate::headless::sanitize(id)
        )),
        None => Ok(()),
    }
}

/// Largest `--auth-keys-file` that is read, in bytes.
pub const AUTH_KEYS_FILE_MAX: u64 = 1024 * 1024;

/// Parses the contents of an `--auth-keys-file`. A leading UTF-8 BOM is ignored; leading
/// spaces and the line end are dropped but trailing spaces belong to the key. Errors name
/// the line, never the key.
pub fn parse_auth_keys_text(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut keys: Vec<(String, String)> = Vec::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_start().trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let pair = parse_auth_key(line).map_err(|e| format!("line {}: {e}", number + 1))?;
        if keys.iter().any(|(id, _)| *id == pair.0) {
            return Err(format!(
                "line {}: duplicate station id `{}`",
                number + 1,
                crate::headless::sanitize(&pair.0)
            ));
        }
        keys.push(pair);
    }
    Ok(keys)
}

fn non_empty_secret(value: &str) -> Result<String, String> {
    if value.is_empty() {
        Err("must not be empty".to_owned())
    } else {
        Ok(value.to_owned())
    }
}

fn parse_policy(value: &str) -> Result<SubprotocolPolicy, String> {
    let (kind, name) = match value.split_once(':') {
        Some((kind, name)) => (kind, Some(name)),
        None => (value, None),
    };
    let token = |name: &str| {
        if kirby_ocpp_core::config::is_http_token(name) {
            Ok(name.to_owned())
        } else {
            Err(format!(
                "subprotocol name `{}` is not an RFC 6455 token (letters, digits and !#$%&'*+-.^_`|~ only)",
                name.escape_debug()
            ))
        }
    };
    let named = |name: Option<&str>| match name {
        Some(name) if !name.is_empty() => token(name),
        _ => Err(format!(
            "`{kind}` needs a protocol name, e.g. {kind}:ocpp1.6"
        )),
    };
    match kind {
        "require" if name.is_some_and(|name| name.contains(',')) => {
            let mut listed: Vec<String> = Vec::new();
            for part in name.unwrap_or_default().split(',') {
                let part = part.trim();
                if part.is_empty() {
                    return Err(
                        "`require` takes non-empty names, e.g. require:ocpp1.6,ocpp2.0.1"
                            .to_owned(),
                    );
                }
                let part = token(part)?;
                if !listed.contains(&part) {
                    listed.push(part);
                }
            }
            Ok(match <[String; 1]>::try_from(listed) {
                Ok([only]) => SubprotocolPolicy::Require(only),
                Err(several) => SubprotocolPolicy::RequireAny(several),
            })
        }
        "require" => named(name).map(SubprotocolPolicy::Require),
        "select" => named(name).map(SubprotocolPolicy::Select),
        "omit" | "reject" if name.is_some() => Err(format!("`{kind}` takes no value")),
        "omit" => Ok(SubprotocolPolicy::Omit),
        "reject" => Ok(SubprotocolPolicy::Reject),
        _ => Err("expected require:NAME[,NAME...], select:NAME, omit or reject".to_owned()),
    }
}

fn parse_transaction_ids(value: &str) -> Result<TransactionIds, String> {
    let bad = || "expected fixed:ID or incrementing:FIRST (integers)".to_owned();
    let (kind, number) = value.split_once(':').ok_or_else(bad)?;
    let number: i32 = number.parse().map_err(|_| bad())?;
    match kind {
        "fixed" => Ok(TransactionIds::Fixed(number)),
        "incrementing" => Ok(TransactionIds::Incrementing(number)),
        _ => Err(bad()),
    }
}

/// Parses `--upstream`: a ws:// or wss:// URL with a host and no credentials (each station's
/// own `Authorization` header is passed on instead).
fn upstream_url(value: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(value).map_err(|e| format!("not a valid URL ({e})"))?;
    if !matches!(url.scheme(), "ws" | "wss") {
        return Err("must start with ws:// or wss://".to_owned());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("has no host".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "must not contain a user name or password: each station's own Authorization header \
             is passed on"
                .to_owned(),
        );
    }
    Ok(url)
}

/// Warnings for subprotocol names of the policy that name no OCPP version this server serves:
/// such a session is handled as OCPP 1.6 (a typo such as `ocpp2.2` is still a valid token).
pub fn subprotocol_warnings(policy: &SubprotocolPolicy) -> Vec<String> {
    let names: Vec<&str> = match policy {
        SubprotocolPolicy::Require(name) | SubprotocolPolicy::Select(name) => vec![name.as_str()],
        SubprotocolPolicy::RequireAny(names) => names.iter().map(String::as_str).collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .filter(|name| {
            !kirby_ocpp_core::ocpp::Protocol::from_token(name)
                .is_some_and(kirby_ocpp_core::ocpp::Protocol::is_csms_implemented)
        })
        .map(|name| {
            format!(
                "subprotocol {} is not an OCPP version this server knows; its sessions are handled as OCPP 1.6",
                name.escape_debug()
            )
        })
        .collect()
}

/// The URL a station is relayed to, for display: `--upstream` with `<station id>` appended.
pub fn upstream_example(url: &url::Url) -> String {
    let base = &url[..url::Position::AfterPath];
    let rest = &url[url::Position::AfterPath..];
    format!("{}/<station id>{rest}", base.trim_end_matches('/'))
}

/// `--listen`: `HOST:PORT`; a port alone or a host name gets an example.
fn listen_addr(value: &str) -> Result<SocketAddr, String> {
    socket_addr(value, "0.0.0.0", 9000)
}

/// `--api-listen`: as [`listen_addr`], with a loopback example.
fn api_listen_addr(value: &str) -> Result<SocketAddr, String> {
    socket_addr(value, "127.0.0.1", 9100)
}

fn socket_addr(value: &str, host: &str, default_port: u16) -> Result<SocketAddr, String> {
    value.parse().map_err(|_| {
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            format!("give HOST:PORT, for example {host}:{value}")
        } else {
            let port = value
                .rsplit_once(':')
                .and_then(|(_, port)| port.parse::<u16>().ok())
                .unwrap_or(default_port);
            format!(
                "give HOST:PORT with an IP address, for example 127.0.0.1:{port} or [::1]:{port}"
            )
        }
    })
}

fn non_empty_path(value: &str) -> Result<PathBuf, String> {
    if value.is_empty() {
        Err("must not be empty".to_owned())
    } else {
        Ok(PathBuf::from(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_ui_only_for_interactive_runs() {
        let cli = |args: &[&str]| {
            Cli::parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
        };
        assert!(cli(&[]).wants_tui(true, true));
        assert!(!cli(&[]).wants_tui(false, true));
        assert!(!cli(&[]).wants_tui(true, false));
        assert!(!cli(&["--no-tui"]).wants_tui(true, true));
        assert!(!cli(&["--json"]).wants_tui(true, true));
        assert!(!cli(&["--stdin"]).wants_tui(true, true));
        assert!(!cli(&["--script", "s.toml"]).wants_tui(true, true));
    }

    #[test]
    fn a_suite_needs_a_directory_several_paths_or_a_suite_flag() {
        let cli = |args: &[&str]| {
            Cli::parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let dir = dir.path().to_str().expect("utf-8 path");
        assert!(!cli(&[]).is_suite());
        assert!(!cli(&["--script", "s.toml"]).is_suite());
        assert!(!cli(&["--script", "s.toml", "--var", "a=1", "--timeout", "5"]).is_suite());
        assert!(!cli(&["--script", "s.toml", "--on-manual-action", "true"]).is_suite());
        assert!(cli(&["--script", dir]).is_suite());
        assert!(cli(&["--script", "a.toml", "--script", "b.toml"]).is_suite());
        for flag in [
            &["--filter", "x"][..],
            &["--skip", "x"],
            &["--tag", "x"],
            &["--skip-tag", "x"],
            &["--fail-fast"],
            &["--github-annotations"],
            &["--summary-md", "s.md"],
        ] {
            let mut args = vec!["--script", "s.toml"];
            args.extend_from_slice(flag);
            assert!(cli(&args).is_suite(), "{flag:?}");
        }
    }

    #[test]
    fn web_listens_on_the_default_address_unless_api_listen_is_given() {
        let cli = |args: &[&str]| {
            Cli::parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
        };
        assert_eq!(cli(&[]).api_addr(), None);
        assert_eq!(
            cli(&["--web"]).api_addr(),
            Some("127.0.0.1:9100".parse().unwrap())
        );
        assert_eq!(
            cli(&["--web", "--api-listen", "127.0.0.1:9200"]).api_addr(),
            Some("127.0.0.1:9200".parse().unwrap())
        );
        assert_eq!(
            cli(&["--api-listen", "127.0.0.1:9200"]).api_addr(),
            Some("127.0.0.1:9200".parse().unwrap())
        );
        // A token or certificate has a listener to belong to with `--web`.
        assert!(
            Cli::try_parse_from(["kirby-csms", "--web", "--api-token", "x"])
                .is_ok_and(|cli| cli.api_token().is_ok())
        );
        assert!(Cli::try_parse_from(["kirby-csms", "--api-token", "x"]).is_err());
    }

    #[test]
    fn durations_are_bounded() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
        };
        let huge = "18446744073709551615";
        assert!(parse(&["--script", "s.toml", "--timeout", huge]).is_err());
        assert!(parse(&["--script", "s.toml", "--timeout", "86401"]).is_err());
        assert!(parse(&["--script", "s.toml", "--timeout", "86400"]).is_ok());
        assert!(parse(&["--call-timeout", huge]).is_err());
    }

    #[test]
    fn listen_slips_get_an_example() {
        let error = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
                .map(|_| ())
                .unwrap_err()
                .to_string()
        };
        let port = error(&["--listen", "9000"]);
        assert!(
            port.contains("give HOST:PORT, for example 0.0.0.0:9000"),
            "{port}"
        );
        let api = error(&["--api-listen", "9341"]);
        assert!(
            api.contains("give HOST:PORT, for example 127.0.0.1:9341"),
            "{api}"
        );
        let name = error(&["--listen", "localhost:9000"]);
        assert!(
            name.contains("with an IP address, for example 127.0.0.1:9000 or [::1]:9000"),
            "{name}"
        );
        let api_name = error(&["--api-listen", "localhost"]);
        assert!(
            api_name.contains("127.0.0.1:9100 or [::1]:9100"),
            "{api_name}"
        );
        assert_eq!(listen_addr("[::1]:9000"), Ok("[::1]:9000".parse().unwrap()));
    }

    #[test]
    fn auth_key_parsing() {
        assert_eq!(
            parse_auth_key("CP-1=a=b"),
            Ok(("CP-1".to_owned(), "a=b".to_owned()))
        );
        assert!(parse_auth_key("CP-1").is_err());
        assert!(parse_auth_key("=k").is_err());
        assert!(parse_auth_key("CP-1=").is_err());
        let text = "# keys\n\nA=1\n  B=2  \n";
        assert_eq!(
            parse_auth_keys_text(text),
            Ok(vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "2  ".to_owned())
            ]),
            "leading spaces go, trailing spaces belong to the key"
        );
        assert_eq!(
            parse_auth_keys_text("\u{feff}A=1\r\nB=k \r\n"),
            Ok(vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "k ".to_owned())
            ]),
            "a BOM and CRLF line ends are not part of the values"
        );
        let error = parse_auth_keys_text("A=1\nsecretlooking").unwrap_err();
        assert!(error.starts_with("line 2:") && !error.contains("secretlooking"));
    }

    #[test]
    fn env_keys_are_split_and_lose_to_flags() {
        let mut cli = Cli::parse_from(["kirby-csms"]);
        cli.apply_env_auth_keys(Some("A=1;B=x=y;")).unwrap();
        assert_eq!(cli.auth_keys.len(), 2);
        assert_eq!(cli.auth_keys[1], ("B".to_owned(), "x=y".to_owned()));
        let mut cli = Cli::parse_from(["kirby-csms", "--auth-key", "C=3;4"]);
        cli.apply_env_auth_keys(Some("A=1")).unwrap();
        assert_eq!(cli.auth_keys, [("C".to_owned(), "3;4".to_owned())]);
        let mut cli = Cli::parse_from(["kirby-csms"]);
        assert!(cli.apply_env_auth_keys(Some("nokey")).is_err());
    }

    #[test]
    fn bad_and_duplicate_keys_never_echo_the_key() {
        let mut cli = Cli::parse_from(["kirby-csms", "--auth-key", "hunter2"]);
        let error = cli.apply_env_auth_keys(None).unwrap_err();
        assert!(
            error.starts_with("--auth-key") && !error.contains("hunter2"),
            "{error}"
        );
        let mut cli = Cli::parse_from(["kirby-csms", "--auth-key", "A=s1", "--auth-key", "A=s2"]);
        let error = cli.apply_env_auth_keys(None).unwrap_err();
        assert!(error.contains("`A`") && !error.contains("s1") && !error.contains("s2"));
        let mut cli = Cli::parse_from(["kirby-csms"]);
        assert!(cli.apply_env_auth_keys(Some("A=1;A=2")).is_err());
        let error = parse_auth_keys_text("A=s1\nB=2\nA=s2").unwrap_err();
        assert!(error.starts_with("line 3:") && error.contains("`A`") && !error.contains("s2"));
        let error = parse_auth_keys_text("bad\u{1b}id=1\nbad\u{1b}id=2").unwrap_err();
        assert!(!error.contains('\u{1b}'));
    }

    #[test]
    fn profile_one_needs_a_loaded_key() {
        let cli = Cli::parse_from(["kirby-csms", "--security-profile", "1"]);
        let mut config = cli.csms_config();
        assert!(cli.require_keys(&config).is_err());
        config.security.default_key = Some("k".to_owned());
        assert!(cli.require_keys(&config).is_ok());
        let cli = Cli::parse_from(["kirby-csms"]);
        assert!(cli.require_keys(&cli.csms_config()).is_ok());
    }

    #[test]
    fn security_flag_combinations() {
        let check = |args: &[&str]| {
            Cli::parse_from(std::iter::once("kirby-csms").chain(args.iter().copied()))
                .validate_security()
        };
        assert!(check(&[]).is_ok());
        assert!(check(&["--ping-interval", "5", "--pong-timeout", "10"]).is_err());
        assert!(check(&["--ping-interval", "10", "--pong-timeout", "10"]).is_ok());
        assert!(check(&["--ping-interval", "0", "--pong-timeout", "10"]).is_ok());
        assert!(check(&["--security-profile", "1", "--auth-key", "A=k"]).is_ok());
        assert!(check(&["--security-profile", "1"]).is_err());
        assert!(check(&["--auth-key", "A=k"]).is_err());
        assert!(check(&["--security-profile", "2", "--default-auth-key", "k"]).is_err());
        assert!(
            check(&[
                "--security-profile",
                "2",
                "--default-auth-key",
                "k",
                "--tls-cert",
                "c",
                "--tls-key",
                "k"
            ])
            .is_ok()
        );
        assert!(
            check(&[
                "--security-profile",
                "3",
                "--tls-cert",
                "c",
                "--tls-key",
                "k"
            ])
            .is_err()
        );
        assert!(
            check(&[
                "--security-profile",
                "3",
                "--tls-cert",
                "c",
                "--tls-key",
                "k",
                "--tls-client-ca",
                "ca"
            ])
            .is_ok()
        );
        assert!(check(&["--tls-cert", "c", "--tls-key", "k", "--tls-client-ca", "ca"]).is_err());
    }

    #[test]
    fn default_policy_serves_every_protocol() {
        let cli = Cli::parse_from(["kirby-csms"]);
        assert_eq!(
            cli.subprotocol,
            SubprotocolPolicy::RequireAny(vec![
                "ocpp1.6".to_owned(),
                "ocpp2.0.1".to_owned(),
                "ocpp2.1".to_owned()
            ])
        );
        assert_eq!(
            parse_policy("require:ocpp1.6,ocpp2.0.1,ocpp2.1"),
            Ok(cli.subprotocol)
        );
    }

    #[test]
    fn policies() {
        assert_eq!(
            parse_policy("require:ocpp1.6"),
            Ok(SubprotocolPolicy::Require("ocpp1.6".to_owned()))
        );
        assert_eq!(parse_policy("omit"), Ok(SubprotocolPolicy::Omit));
        assert!(parse_policy("require").is_err());
        assert!(parse_policy("omit:x").is_err());
        assert!(parse_policy("nope").is_err());
    }

    #[test]
    fn require_takes_a_list_of_names() {
        let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(
            parse_policy("require:ocpp1.6,ocpp2.0.1"),
            Ok(SubprotocolPolicy::RequireAny(names(&[
                "ocpp1.6",
                "ocpp2.0.1"
            ])))
        );
        assert_eq!(
            parse_policy("require: ocpp2.1 , ocpp1.6"),
            Ok(SubprotocolPolicy::RequireAny(names(&[
                "ocpp2.1", "ocpp1.6"
            ])))
        );
        // A list that names one protocol is the single-name policy.
        assert_eq!(
            parse_policy("require:ocpp1.6,ocpp1.6"),
            Ok(SubprotocolPolicy::Require("ocpp1.6".to_owned()))
        );
        for bad in [
            "require:,",
            "require:ocpp1.6,",
            "require:,ocpp1.6",
            "require:ocpp1.6,,ocpp2.1",
            "require:a, ,b",
            "require:",
        ] {
            assert!(parse_policy(bad).is_err(), "{bad}");
        }
        assert!(parse_policy("select:a").is_ok());
        for bad in [
            "select:a,b",
            "select:ocpp 1.6",
            "select:a\"b",
            "select:ocpp1.6\r\nX: y",
            "select:ocpp1.6é",
            "require:ocpp 1.6",
            "require:ocpp1.6,a b",
            "require:ocpp1.6\tx",
        ] {
            let error = parse_policy(bad).unwrap_err();
            assert!(error.contains("RFC 6455 token"), "{bad}: {error}");
        }
    }

    #[test]
    fn transaction_ids() {
        assert_eq!(
            parse_transaction_ids("fixed:7"),
            Ok(TransactionIds::Fixed(7))
        );
        assert_eq!(
            parse_transaction_ids("incrementing:100"),
            Ok(TransactionIds::Incrementing(100))
        );
        assert!(parse_transaction_ids("fixed").is_err());
        assert!(parse_transaction_ids("fixed:x").is_err());
    }

    /// Every non-hidden command with its man page file name, subcommands included.
    fn pages(command: &clap::Command, out: &mut Vec<(String, clap::Command)>) {
        out.push((
            clap_mangen::Man::new(command.clone()).get_filename(),
            command.clone(),
        ));
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            pages(sub, out);
        }
    }

    /// Writes the man pages to `$KIRBY_CSMS_MAN_DIR` when it is set (the release workflow does
    /// this) and checks that every visible flag and subcommand (`ctl` and its commands
    /// included) appears in its page.
    #[test]
    fn man_page_lists_every_flag() {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = std::env::var_os("KIRBY_CSMS_MAN_DIR")
            .map_or_else(|| temp.path().to_path_buf(), PathBuf::from);
        std::fs::create_dir_all(&dir).expect("man dir");
        clap_mangen::generate_to(command(), &dir).expect("generate man page");
        let mut root = command();
        root.build();
        let mut all = Vec::new();
        pages(&root, &mut all);
        assert!(
            all.iter().any(|(file, _)| file == "kirby-csms-ctl-call.1"),
            "ctl pages expected: {:?}",
            all.iter().map(|(file, _)| file).collect::<Vec<_>>()
        );
        let mut flags = 0;
        for (file, cmd) in all {
            let text = std::fs::read_to_string(dir.join(&file)).expect("page exists");
            for arg in cmd.get_arguments().filter(|arg| !arg.is_hide_set()) {
                if let Some(long) = arg.get_long() {
                    let flag = format!("\\-\\-{}", long.replace('-', "\\-"));
                    assert!(text.contains(&flag), "{file} misses --{long}");
                    flags += 1;
                }
            }
            for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
                assert!(
                    text.contains(sub.get_name()),
                    "{file} misses {}",
                    sub.get_name()
                );
            }
        }
        assert!(flags > 10, "flags expected");
    }
}
