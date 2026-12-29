//! Command-line interface.
//!
//! Mirrors the options of the TypeScript CLI (`src/cli.ts`, README) and fixes its
//! config bugs: precedence is **CLI flag > environment variable > default** (in the
//! TS CLI commander always supplied defaults, so the `OCPP_*` fallbacks were dead
//! code), and booleans are parsed strictly: only `true/false/t/f/yes/no/y/n/on/off/1/0` (any case)
//! are accepted (any other text is an error, whereas `z.coerce.boolean()` made every
//! non-empty string `true`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use clap::builder::BoolishValueParser;
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use kirby_ocpp_core::config::{
    EvConfig, EvControlMode, EvIso15118, ReconnectConfig, StationHardware, TlsConfig, defaults,
};
use kirby_ocpp_core::fleet::{FleetSpec, MAX_COUNT};
use kirby_ocpp_core::ids::ConnectorId;
use kirby_ocpp_core::ocpp::Protocol;
use kirby_ocpp_core::station::ResponseRule;
use kirby_ocpp_core::{AuthorizationKeyEncoding, StationConfig};

/// Terminal OCPP 1.6J, 2.0.1 and 2.1 charge point emulator for CSMS testing.
///
/// Without a subcommand it opens the terminal UI. With --no-tui or --json, or when stdout is
/// not a terminal, it connects and logs events to stdout until interrupted. --protocol picks
/// the OCPP version.
///
/// Settings come from flags, then environment variables, then the --config file, then
/// defaults.
#[derive(Parser)]
#[command(
    name = "kirby-ocpp",
    version,
    about,
    after_help = "Examples:\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp --id CP-001\n  \
  kirby-ocpp --url wss://csms.example/ocpp --tls-ca ca.pem --connectors 2\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp run --scenario charge-session\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp --id 'CP-{n:03}' --count 10 --no-tui\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp suite --all-builtins --junit junit.xml\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp --record session.jsonl\n  \
  kirby-ocpp --url ws://localhost:9000/ocpp replay session.jsonl --no-delay\n  \
  kirby-ocpp scenarios list\n\n\
Exit codes: 0 success, 1 failure (a failed step, a lost connection, a runtime error), 2 usage or configuration error, 130 `run`, `replay` or `suite` interrupted by SIGINT."
)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a CLI struct mirrors its flags one to one"
)]
pub struct Cli {
    /// CSMS WebSocket URL, such as ws://localhost:9000/ocpp
    ///
    /// ws:// or wss://. The station id is appended as the last path segment unless the URL
    /// already ends with it.
    #[arg(
        help_heading = "Connection",
        global = true,
        short,
        long,
        env = "OCPP_URL",
        value_name = "URL",
        hide_env_values = true
    )]
    pub url: Option<String>,

    /// Use the URL password as the initial BasicAuthPassword for one local OCPP 2.x station
    ///
    /// Use a disposable password and a loopback IP address. The URL username must match --id.
    /// Requires --no-persist unless running a scenario or a suite with one job. Cannot be
    /// combined with --show-secrets. Later connections use the password set by the CSMS.
    #[arg(help_heading = "Connection", global = true,
        long, env = "OCPP_BOOTSTRAP_BASIC_AUTH", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub bootstrap_basic_auth: bool,

    /// Station id
    ///
    /// With --count above 1 it is the id template unless --id-template is given.
    #[arg(help_heading = "Identity", global = true,
        short, long, env = "OCPP_CHARGE_POINT_ID", value_name = "ID",
        default_value = defaults::CHARGE_POINT_ID, value_parser = non_empty
    )]
    pub id: String,

    /// BootNotification vendor (at most 20 characters, 50 with OCPP 2.x)
    #[arg(help_heading = "Identity", global = true,
        long, env = "OCPP_VENDOR", value_name = "VENDOR",
        default_value = defaults::VENDOR, value_parser = non_empty
    )]
    pub vendor: String,

    /// BootNotification model (at most 20 characters)
    #[arg(help_heading = "Identity", global = true,
        long, env = "OCPP_MODEL", value_name = "MODEL",
        default_value = defaults::MODEL, value_parser = non_empty
    )]
    pub model: String,

    /// BootNotification serial number (at most 25 characters)
    #[arg(help_heading = "Identity", global = true, long, env = "OCPP_SERIAL", value_name = "SERIAL", value_parser = non_empty)]
    pub serial: Option<String>,

    /// BootNotification firmware version (at most 50 characters)
    #[arg(help_heading = "Identity", global = true,
        long = "firmware-version", env = "OCPP_FIRMWARE_VERSION", value_name = "VERSION",
        value_parser = non_empty
    )]
    pub firmware_version: Option<String>,

    /// Initial connector id
    #[arg(help_heading = "Station", global = true,
        short, long, value_name = "ID", default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub connector: u32,

    /// Number of connectors; raised to --connector if smaller
    ///
    /// With OCPP 2.x it is the number of EVSEs, each with one connector, at most 64.
    #[arg(help_heading = "Station", global = true,
        long, value_name = "COUNT", default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub connectors: u32,

    /// Allow the CSMS to reset one EVSE at a time (OCPP 2.x)
    #[arg(help_heading = "Station", global = true,
        long, env = "OCPP_EVSE_RESET", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub evse_reset: bool,

    /// Fit each EVSE with a Type 2 socket and a removable cable (OCPP 2.x)
    #[arg(help_heading = "Station", global = true,
        long, env = "OCPP_DETACHABLE_CABLE", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub detachable_cable: bool,

    /// Select the optional OCPP 2.x capabilities to advertise and support
    ///
    /// The basic profile accepts limits in amperes only and requires an EVSE for
    /// reservations. See docs/configuration.md for the full list of restrictions.
    #[arg(help_heading = "Station", global = true, long, env = "OCPP_STATION_PROFILE",
        value_name = "PROFILE", default_value = "full", value_parser = ["full", "basic"]
    )]
    pub station_profile: String,

    /// Fallback heartbeat interval; the interval of the BootNotification answer wins
    #[arg(help_heading = "Station", global = true,
        long, value_name = "SECONDS", default_value_t = defaults::HEARTBEAT_INTERVAL_SECS,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub heartbeat: u32,

    /// Nominal charging power per connector; charging profiles can only lower it
    #[arg(help_heading = "Station", global = true,
        long, value_name = "WATTS", default_value_t = defaults::NOMINAL_POWER_W,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub nominal_power_w: u32,

    /// Voltage per phase
    #[arg(help_heading = "Station", global = true,
        long, value_name = "VOLTS", default_value_t = defaults::VOLTAGE_V,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub voltage_v: u32,

    /// Number of phases, 1 to 3
    #[arg(help_heading = "Station", global = true,
        long, value_name = "COUNT", default_value_t = defaults::PHASES,
        value_parser = clap::value_parser!(u8).range(1..=3)
    )]
    pub phases: u8,

    /// Simulate an EV battery of this capacity on every connector (at least 1000); the other
    /// --ev-* flags need it
    ///
    /// SoC follows the delivered energy, power tapers above 80% and charging suspends at
    /// --ev-target-soc.
    #[arg(help_heading = "EV", global = true,
        long, value_name = "WH", value_parser = clap::value_parser!(u32).range(1000..)
    )]
    pub ev_battery_wh: Option<u32>,

    /// SoC at the start of each transaction, 0 to 100 [default: 20]
    #[arg(help_heading = "EV", global = true,
        long, value_name = "PERCENT", value_parser = clap::value_parser!(u8).range(0..=100),
    )]
    pub ev_soc: Option<u8>,

    /// SoC at which the EV stops charging, above --ev-soc [default: 100]
    #[arg(help_heading = "EV", global = true,
        long, value_name = "PERCENT", value_parser = clap::value_parser!(u8).range(1..=100),
    )]
    pub ev_target_soc: Option<u8>,

    /// Most power the EV accepts [default: --nominal-power-w]
    #[arg(help_heading = "EV", global = true,
        long, value_name = "WATTS", value_parser = clap::value_parser!(u32).range(1..),
    )]
    pub ev_max_power_w: Option<u32>,

    /// ISO 15118 version of the EV on OCPP 2.x [default: none]
    ///
    /// With 2 or 20 the EV sends its charging needs while ISO15118Ctrlr.Enabled is true.
    #[arg(
        help_heading = "EV",
        global = true,
        long,
        value_name = "VERSION",
        value_enum
    )]
    pub ev_iso15118: Option<EvIsoChoice>,

    /// ISO 15118-20 control mode the EV asks for (OCPP 2.1) [default: scheduled]
    #[arg(
        help_heading = "EV",
        global = true,
        long,
        value_name = "MODE",
        value_enum
    )]
    pub ev_control_mode: Option<EvControlChoice>,

    /// Seconds from the charging needs to the departure the ISO 15118 EV announces
    #[arg(help_heading = "EV", global = true,
        long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..),
    )]
    pub ev_departure_s: Option<u32>,

    /// Most power the EV can give back; makes the ISO 15118-20 EV bidirectional
    #[arg(help_heading = "EV", global = true,
        long, value_name = "WATTS", value_parser = clap::value_parser!(u32).range(1..),
    )]
    pub ev_max_discharge_w: Option<u32>,

    /// Lowest SoC the EV accepts, at most --ev-soc [default: 0]
    #[arg(help_heading = "EV", global = true,
        long, value_name = "PERCENT", value_parser = clap::value_parser!(u8).range(0..=100),
    )]
    pub ev_min_soc: Option<u8>,

    /// Number of stations in one process, 1 to 1000; above 1 the id needs a placeholder such
    /// as CP-{n:03}
    #[arg(help_heading = "Fleet", global = true,
        long, env = "OCPP_COUNT", value_name = "COUNT", default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_COUNT))
    )]
    pub count: u32,

    /// Station id template, such as CP-{n:03} [default: the --id value]
    #[arg(help_heading = "Fleet", global = true, long, env = "OCPP_ID_TEMPLATE", value_name = "TEMPLATE", value_parser = non_empty)]
    pub id_template: Option<String>,

    /// Index of the first station: the number its id placeholder gets
    #[arg(
        help_heading = "Fleet",
        global = true,
        long,
        env = "OCPP_FIRST_INDEX",
        value_name = "INDEX",
        default_value_t = 1
    )]
    pub first_index: u32,

    /// Delay between starting two stations
    #[arg(
        help_heading = "Fleet",
        global = true,
        long,
        env = "OCPP_STAGGER_MS",
        value_name = "MILLISECONDS",
        default_value_t = 0
    )]
    pub stagger_ms: u64,

    /// Do not load or save station state
    #[arg(help_heading = "Station", global = true,
        long, env = "KIRBY_OCPP_NO_PERSIST", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub no_persist: bool,

    /// Directory for persisted station state [default: ~/.kirby-ocpp/stations]
    #[arg(help_heading = "Station", global = true, long, env = "KIRBY_OCPP_STATE_DIR", value_name = "PATH", value_parser = non_empty_path)]
    pub state_dir: Option<PathBuf>,

    /// OCPP version the station speaks (also 1.6, 2.0.1, 2.1)
    ///
    /// When neither this flag, OCPP_PROTOCOL nor the configuration file sets it, `run` takes
    /// the version from the scenario file's ocpp_version.
    #[arg(
        help_heading = "Connection",
        global = true,
        long,
        env = "OCPP_PROTOCOL",
        value_name = "PROTOCOL",
        value_enum,
        default_value = "ocpp1.6"
    )]
    pub protocol: ProtocolChoice,

    /// WebSocket subprotocol to offer [default: the token of --protocol]
    ///
    /// Another value is offered as given and prints a note on stderr; the messages still
    /// follow --protocol.
    #[arg(help_heading = "Connection", global = true,
        long, env = "OCPP_WS_SUBPROTOCOL", value_name = "PROTOCOL", value_parser = non_empty
    )]
    pub ws_subprotocol: Option<String>,

    /// WebSocket ping interval; 0 disables pings
    #[arg(help_heading = "Connection", global = true,
        long, env = "OCPP_WS_PING_INTERVAL", value_name = "SECONDS",
        default_value_t = defaults::WS_PING_INTERVAL_SECS
    )]
    pub ws_ping: u32,

    /// Reconnect automatically after an unexpected disconnect
    #[arg(help_heading = "Reconnect", global = true,
        long, env = "OCPP_RECONNECT", value_name = "BOOL", default_value_t = true,
        action = ArgAction::Set, value_parser = bool_word(), ignore_case = true
    )]
    pub reconnect: bool,

    /// Turn reconnect off; wins over --reconnect and OCPP_RECONNECT
    #[arg(help_heading = "Reconnect", global = true, long)]
    pub no_reconnect: bool,

    /// Initial reconnect backoff
    #[arg(help_heading = "Reconnect", global = true,
        long, env = "OCPP_RECONNECT_INITIAL_MS", value_name = "MILLISECONDS",
        default_value_t = defaults::RECONNECT_INITIAL_MS
    )]
    pub reconnect_initial_ms: u64,

    /// Maximum reconnect backoff
    #[arg(help_heading = "Reconnect", global = true,
        long, env = "OCPP_RECONNECT_MAX_MS", value_name = "MILLISECONDS",
        default_value_t = defaults::RECONNECT_MAX_MS
    )]
    pub reconnect_max_ms: u64,

    /// Maximum reconnect attempts; 0 is unlimited
    #[arg(
        help_heading = "Reconnect",
        global = true,
        long,
        env = "OCPP_RECONNECT_MAX_ATTEMPTS",
        value_name = "ATTEMPTS",
        default_value_t = 0
    )]
    pub reconnect_max_attempts: u32,

    /// CALL response timeout, 1 to 86400000
    #[arg(help_heading = "Connection", global = true,
        long, env = "OCPP_CALL_TIMEOUT_MS", value_name = "MILLISECONDS",
        default_value_t = defaults::CALL_TIMEOUT_MS,
        value_parser = clap::value_parser!(u64).range(1..=86_400_000)
    )]
    pub call_timeout_ms: u64,

    /// CA bundle (PEM) for wss:// [default: the system roots]
    #[arg(help_heading = "TLS", global = true, long, env = "OCPP_TLS_CA_FILE", value_name = "PATH", value_parser = non_empty_path)]
    pub tls_ca: Option<PathBuf>,

    /// Client certificate for mutual TLS; needs --tls-key
    #[arg(help_heading = "TLS", global = true, long, env = "OCPP_TLS_CERT_FILE", value_name = "PATH", value_parser = non_empty_path)]
    pub tls_cert: Option<PathBuf>,

    /// Client private key for mutual TLS; needs --tls-cert
    #[arg(help_heading = "TLS", global = true, long, env = "OCPP_TLS_KEY_FILE", value_name = "PATH", value_parser = non_empty_path)]
    pub tls_key: Option<PathBuf>,

    /// Server name for SNI and certificate verification [default: the URL host]
    #[arg(help_heading = "TLS", global = true, long, env = "OCPP_TLS_SERVER_NAME", value_name = "NAME", value_parser = non_empty)]
    pub tls_server_name: Option<String>,

    /// Disable certificate verification (local or self-signed testing only)
    #[arg(help_heading = "TLS", global = true,
        long, env = "OCPP_TLS_SKIP_VERIFY", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub tls_skip_verify: bool,

    /// Turn on AdditionalRootCertificateCheck (read-only 1.6 key, 2.x SecurityCtrlr variable):
    /// a new CSMS root must be signed by the installed one
    #[arg(help_heading = "TLS", global = true,
        long, env = "OCPP_ADDITIONAL_ROOT_CERTIFICATE_CHECK", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub additional_root_certificate_check: bool,

    /// OCPP 1.6 only: go back to the previous SecurityProfile when a newly set one cannot
    /// connect
    ///
    /// The fallback happens after 3 connection failures that the profile causes (HTTP 401 or
    /// 403, or a TLS alert that rejects the client certificate) before the new profile ever
    /// connected.
    #[arg(help_heading = "TLS", global = true,
        long, env = "OCPP_SECURITY_PROFILE_FALLBACK", value_name = "BOOL", default_value_t = true,
        action = ArgAction::Set, value_parser = bool_word(), ignore_case = true
    )]
    pub security_profile_fallback: bool,

    /// OCPP 1.6 only: how the AuthorizationKey becomes the Basic Auth password
    ///
    /// literal sends the key text. hex sends the bytes of the hexadecimal key, as OCPP-J 1.6
    /// section 6.2.2 defines, and makes the key accept only hex digits. It never applies to a
    /// password in the URL.
    #[arg(
        help_heading = "TLS",
        global = true,
        long,
        env = "OCPP_AUTHORIZATION_KEY_ENCODING",
        value_name = "ENCODING",
        value_enum,
        default_value = "literal"
    )]
    pub authorization_key_encoding: KeyEncodingChoice,

    /// OCPP 1.6 only: answer a CSMS command wrongly on purpose, ACTION=BEHAVIOR[*COUNT];
    /// repeatable
    #[arg(
        help_heading = "Faults",
        global = true,
        long = "rule",
        env = "KIRBY_OCPP_RULES",
        value_name = "ACTION=BEHAVIOR",
        value_delimiter = ';',
        value_parser = parse_rule,
        long_help = "OCPP 1.6 only: answer a CSMS command wrongly on purpose, to test the CSMS \
against a misbehaving charge point. Form: ACTION=BEHAVIOR[*COUNT]; *COUNT limits the rule to \
that many CALLs.\n\n\
BEHAVIOR is one of: reject (the action's own rejection status, else CALLERROR NotSupported), \
delay:MS (handle normally, reply MS ms later), error:CODE[:TEXT] (CALLERROR with an OCPP-J \
error code), drop (close the connection without replying), ignore (never reply).\n\n\
Repeat the flag or separate rules with `;` (also in KIRBY_OCPP_RULES); a rule must not contain \
`;`. Example: --rule Reset=reject --rule GetConfiguration=delay:5000 \
--rule ChangeConfiguration=error:InternalError*3"
    )]
    pub rule: Vec<ResponseRule>,

    /// Show AuthorizationKey values in frame logs instead of ***
    #[arg(help_heading = "Output", global = true,
        long, env = "OCPP_SHOW_SECRETS", action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub show_secrets: bool,

    /// Serve the local HTTP control API on this address; port 0 picks a free port
    ///
    /// Off by default. A non-loopback address needs a token (--api-token or --api-token-file)
    /// and --api-tls-cert.
    #[arg(
        help_heading = "API",
        long,
        env = "OCPP_API_LISTEN",
        value_name = "ADDR",
        value_parser = listen_addr
    )]
    pub api_listen: Option<SocketAddr>,

    /// Serve the web UI on the API listener (127.0.0.1:9200 without --api-listen)
    #[arg(
        help_heading = "API",
        long,
        env = "OCPP_WEB",
        action = ArgAction::SetTrue,
        value_parser = BoolishValueParser::new()
    )]
    pub web: bool,

    /// Bearer token the API requires (visible in ps: prefer --api-token-file or the
    /// environment variable); needs --api-listen or --web
    #[arg(help_heading = "API", long, env = "OCPP_API_TOKEN", value_name = "TOKEN", hide_env_values = true, value_parser = non_empty)]
    pub api_token: Option<String>,

    /// File holding the API bearer token (read once, trailing newline dropped); needs
    /// --api-listen or --web
    #[arg(help_heading = "API", long, env = "OCPP_API_TOKEN_FILE", value_name = "FILE", value_parser = non_empty_path)]
    pub api_token_file: Option<PathBuf>,

    /// Server certificate chain (PEM) that makes the API serve HTTPS; needs --api-tls-key
    ///
    /// Also needs --api-listen or --web. A non-loopback --api-listen needs it.
    #[arg(help_heading = "API", long, env = "OCPP_API_TLS_CERT", value_name = "FILE", value_parser = non_empty_path)]
    pub api_tls_cert: Option<PathBuf>,

    /// Private key (PEM) of --api-tls-cert
    #[arg(help_heading = "API", long, env = "OCPP_API_TLS_KEY", value_name = "FILE", value_parser = non_empty_path)]
    pub api_tls_key: Option<PathBuf>,

    /// CA certificate(s) (PEM) that every API client certificate must chain to (mutual TLS);
    /// needs --api-tls-cert
    #[arg(help_heading = "API", long, env = "OCPP_API_TLS_CLIENT_CA", value_name = "FILE", value_parser = non_empty_path)]
    pub api_tls_client_ca: Option<PathBuf>,

    /// Read settings from this TOML file; flags and environment variables win over it
    #[arg(
        help_heading = "Configuration",
        global = true,
        long,
        env = "KIRBY_OCPP_CONFIG",
        value_name = "FILE",
        value_parser = non_empty_path
    )]
    pub config: Option<PathBuf>,

    /// Apply the [profile.NAME] tables of the configuration file; needs --config
    #[arg(
        help_heading = "Configuration",
        global = true,
        long,
        env = "KIRBY_OCPP_PROFILE",
        value_name = "NAME",
        value_parser = non_empty
    )]
    pub profile: Option<String>,

    /// Print the effective configuration and exit: JSON, or with =toml a file for --config
    #[arg(
        help_heading = "Output",
        global = true,
        long,
        value_name = "FORMAT",
        value_enum,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "json"
    )]
    pub print_config: Option<PrintFormat>,

    /// Never start the terminal UI; log to stdout (automatic when stdout is not a terminal)
    #[arg(help_heading = "Output", global = true, long)]
    pub no_tui: bool,

    /// One JSON object per line (events and the `run` report); never opens the terminal UI
    #[arg(help_heading = "Output", global = true, long)]
    pub json: bool,

    /// Also append the event log to this file, also with the terminal UI
    #[arg(help_heading = "Output", global = true, long, value_name = "PATH", value_parser = non_empty_path)]
    pub log_file: Option<PathBuf>,

    /// Record every frame and command to this JSON-lines file, secrets redacted
    ///
    /// Works with the terminal UI, headless mode, `run` and `replay`; not with `suite`, `check`
    /// or a fleet. An existing file is an error without --record-overwrite.
    #[arg(help_heading = "Output", global = true, long, value_name = "PATH", value_parser = non_empty_path)]
    pub record: Option<PathBuf>,

    /// Replace the --record file when it exists
    #[arg(help_heading = "Output", global = true, long, requires = "record")]
    pub record_overwrite: bool,

    /// `run` and `suite`: also print the event and frame lines
    #[arg(
        help_heading = "Output",
        global = true,
        short,
        long,
        conflicts_with = "quiet"
    )]
    pub verbose: bool,

    /// `run` and `suite`: print only errors and the final verdict line
    #[arg(help_heading = "Output", global = true, short, long)]
    pub quiet: bool,

    /// Color PASS, FAIL and warnings in human output and the terminal UI
    #[arg(
        help_heading = "Output",
        global = true,
        long,
        value_name = "WHEN",
        value_enum,
        default_value = "auto"
    )]
    pub color: ColorChoice,

    /// Clock in front of event and frame lines in the terminal UI and human output; --json
    /// keeps its own timestamps
    #[arg(
        help_heading = "Output",
        global = true,
        long,
        env = "KIRBY_OCPP_TIME",
        value_name = "ZONE",
        value_enum,
        default_value = "utc"
    )]
    pub time: TimeChoice,

    /// Print third-party license notices and exit
    #[arg(help_heading = "Output", long)]
    pub licenses: bool,

    #[command(subcommand)]
    pub command: Option<Cmd>,

    /// Whether the id came from `--id`, `OCPP_CHARGE_POINT_ID` or a configuration file
    /// rather than the default (`state` needs to know).
    #[arg(skip)]
    pub id_explicit: bool,

    /// Names of the 1.6-only flags that came from the command line, an environment variable or
    /// a configuration file (they are refused with OCPP 2.x).
    #[arg(skip)]
    pub v16_only_given: Vec<&'static str>,

    /// Whether the protocol came from `--protocol`, `OCPP_PROTOCOL` or a configuration file
    /// rather than the default (`run` then takes it from the scenario file).
    #[arg(skip)]
    pub protocol_explicit: bool,

    /// Whether `--state-dir` itself was typed on the command line (not only
    /// `KIRBY_OCPP_STATE_DIR` or a configuration file).
    #[arg(skip)]
    pub state_dir_flag: bool,
}

/// Flags that exist for OCPP 1.6 only, with their argument ids.
/// Where the API listens with `--web` and no `--api-listen`.
pub const DEFAULT_WEB_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 9200);

const V16_ONLY_FLAGS: &[(&str, &str)] = &[
    ("rule", "--rule"),
    ("authorization_key_encoding", "--authorization-key-encoding"),
    ("security_profile_fallback", "--security-profile-fallback"),
];

/// `--protocol` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProtocolChoice {
    /// OCPP 1.6J (the default).
    #[value(name = "ocpp1.6", alias = "1.6")]
    V16,
    /// OCPP 2.0.1.
    #[value(name = "ocpp2.0.1", alias = "2.0.1")]
    V201,
    /// OCPP 2.1.
    #[value(name = "ocpp2.1", alias = "2.1")]
    V21,
}

impl ProtocolChoice {
    /// The core protocol.
    #[must_use]
    pub fn protocol(self) -> Protocol {
        match self {
            Self::V16 => Protocol::V16,
            Self::V201 => Protocol::V201,
            Self::V21 => Protocol::V21,
        }
    }

    /// The choice for a core protocol.
    #[must_use]
    pub fn of(protocol: Protocol) -> Self {
        match protocol {
            Protocol::V201 => Self::V201,
            Protocol::V21 => Self::V21,
            _ => Self::V16,
        }
    }
}

/// `--ev-iso15118` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EvIsoChoice {
    /// No ISO 15118 (the default).
    None,
    /// ISO 15118-2.
    #[value(name = "2")]
    Iso2,
    /// ISO 15118-20.
    #[value(name = "20")]
    Iso20,
}

impl EvIsoChoice {
    /// The core setting.
    #[must_use]
    pub fn setting(self) -> EvIso15118 {
        match self {
            Self::None => EvIso15118::None,
            Self::Iso2 => EvIso15118::Iso2,
            Self::Iso20 => EvIso15118::Iso20,
        }
    }
}

/// `--ev-control-mode` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EvControlChoice {
    /// Scheduled control (the default).
    Scheduled,
    /// Dynamic control.
    Dynamic,
}

impl EvControlChoice {
    /// The core setting.
    #[must_use]
    pub fn setting(self) -> EvControlMode {
        match self {
            Self::Scheduled => EvControlMode::Scheduled,
            Self::Dynamic => EvControlMode::Dynamic,
        }
    }
}

/// `--print-config` formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PrintFormat {
    /// The station configuration as JSON.
    Json,
    /// A configuration file that `--config` accepts.
    Toml,
}

/// `--authorization-key-encoding` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KeyEncodingChoice {
    /// The key text is the password (the default).
    Literal,
    /// The password is the bytes the hexadecimal key encodes.
    Hex,
}

impl KeyEncodingChoice {
    /// The setting the station uses.
    #[must_use]
    pub fn encoding(self) -> AuthorizationKeyEncoding {
        match self {
            Self::Literal => AuthorizationKeyEncoding::Literal,
            Self::Hex => AuthorizationKeyEncoding::Hex,
        }
    }
}

/// `--time` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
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

/// `--color` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    /// Only when stdout is a terminal and `NO_COLOR` is not set.
    Auto,
    /// Always, even in a pipe.
    Always,
    /// Never.
    Never,
}

/// Subcommands. Without one, the UI (or the headless logger) runs.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Connect, run one scenario and print the report; exit code 1 if a step fails
    Run(RunArgs),
    /// Send the CALLs of a recording to the CSMS again; exit code 1 if one fails
    Replay(ReplayArgs),
    /// Run several scenarios, each on a fresh station; exit code 1 if one fails
    Suite(SuiteArgs),
    /// Check the way to the CSMS step by step (DNS, TCP, TLS, WebSocket, BootNotification);
    /// exit code 1 if a step fails
    Check(CheckArgs),
    /// Locate, show or delete the persisted state of a station
    State {
        #[command(subcommand)]
        action: StateCmd,
    },
    /// List, show, validate and convert scenarios
    Scenarios {
        #[command(subcommand)]
        action: ScenariosCmd,
    },
    /// Print the version, git commit, build date, target and supported protocols
    Version,
    /// Print a shell completion script to stdout
    Completions {
        /// Shell to generate the script for
        #[arg(value_enum, value_name = "SHELL")]
        shell: clap_complete::Shell,
    },
}

/// Arguments of `check`; the connection flags are the global ones.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Give up after this long in total, 1 to 3600; one connection step gets at most 10 s
    #[arg(
        help_heading = "Check",
        long, value_name = "SECONDS", default_value_t = 30,
        value_parser = clap::value_parser!(u64).range(1..=3_600)
    )]
    pub timeout: u64,
}

/// What `state` does. The station is the global `--id`; the directory is `--state-dir`.
#[derive(Debug, Subcommand)]
pub enum StateCmd {
    /// Print the state directory, or with --id the state file of that station
    Path,
    /// Print what the state of station --id holds; secrets are never read or printed
    Show,
    /// Delete the state file, secrets file and backups of station --id
    Reset {
        /// Delete without asking (required when stdin is not a terminal)
        #[arg(help_heading = "State", short = 'y', long)]
        yes: bool,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Scenario: a built-in name (see `scenarios list`) or a TOML file
    #[arg(help_heading = "Scenarios", long, value_name = "FILE|NAME")]
    pub scenario: String,

    /// Write the report as JSON to this file
    #[arg(help_heading = "Scenarios", long, value_name = "PATH", value_parser = non_empty_path)]
    pub report: Option<PathBuf>,

    /// Write a JUnit XML report to this file (a fleet: one test suite per station)
    #[arg(help_heading = "Scenarios", long, value_name = "PATH", value_parser = non_empty_path)]
    pub junit: Option<PathBuf>,

    /// Read and write the station state file; a `run` is ephemeral by default
    #[arg(help_heading = "Scenarios", long, conflicts_with = "no_persist")]
    pub persist: bool,

    /// Fail after this long, connecting included, 1 to 86400
    #[arg(
        help_heading = "Scenarios",
        long, value_name = "SECONDS", default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    pub timeout: u64,

    /// Replace the idTag of the scenario's authorize, start_tx and stop_tx steps
    #[arg(help_heading = "Scenarios", long, value_name = "IDTAG", value_parser = non_empty)]
    pub id_tag: Option<String>,

    /// Set a scenario variable: ${NAME} becomes VALUE; repeatable
    ///
    /// Overrides [vars]; true, false and numbers keep their type. station_id and index are
    /// built in and cannot be set.
    #[arg(help_heading = "Scenarios", long = "var", value_name = "NAME=VALUE", value_parser = scenario_var)]
    pub vars: Vec<ScenarioVar>,

    /// Run this shell command for every manual_action step instead of waiting for an operator
    ///
    /// The command gets the step's manual_action JSON line on stdin and KIRBY_OCPP_ACTION_*
    /// variables; it makes the central system send the command. Exiting non-zero fails the
    /// step. A single station only.
    #[arg(help_heading = "Scenarios", long, value_name = "COMMAND", value_parser = non_empty)]
    pub on_manual_action: Option<String>,
}

/// A parsed `--var`: name, typed value and the value as written.
pub type ScenarioVar = (String, serde_json::Value, String);

/// Arguments of `replay`; the connection flags are the global ones.
#[derive(Debug, Args)]
pub struct ReplayArgs {
    /// Emulator recording written by --record
    #[arg(required = true, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
    pub recording: PathBuf,

    /// Time scale of the recorded pauses, 0.01 to 1000: 2 is twice as fast, 0.5 half as fast
    #[arg(
        help_heading = "Replay", long, value_name = "FACTOR", default_value = "1",
        value_parser = speed_factor, conflicts_with = "no_delay"
    )]
    pub speed: f64,

    /// Send the CALLs back to back, without the recorded pauses
    #[arg(help_heading = "Replay", long)]
    pub no_delay: bool,

    /// Write the report as JSON to this file
    #[arg(help_heading = "Replay", long, value_name = "PATH", value_parser = non_empty_path)]
    pub report: Option<PathBuf>,

    /// Write a JUnit XML report to this file
    #[arg(help_heading = "Replay", long, value_name = "PATH", value_parser = non_empty_path)]
    pub junit: Option<PathBuf>,

    /// Fail after this long, connecting and the recorded pauses included, 1 to 86400
    #[arg(
        help_heading = "Replay",
        long, value_name = "SECONDS", default_value_t = 600,
        value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    pub timeout: u64,
}

/// Parses `--speed`.
fn speed_factor(text: &str) -> Result<f64, String> {
    let factor: f64 = text
        .parse()
        .map_err(|_| format!("`{text}` is not a number"))?;
    if factor.is_finite() && (0.01..=1000.0).contains(&factor) {
        Ok(factor)
    } else {
        Err("must be between 0.01 and 1000".to_owned())
    }
}

#[derive(Debug, Args)]
pub struct SuiteArgs {
    /// Scenario file, directory (every `*.toml` directly inside, sorted by name) or built-in
    /// name (see `scenarios list`)
    #[arg(value_name = "SOURCE")]
    pub sources: Vec<String>,

    /// Also run every built-in scenario except `finish-session`, which needs a transaction left
    /// by an earlier run
    #[arg(help_heading = "Scenarios", long)]
    pub all_builtins: bool,

    /// Write the suite summary as JSON to this file
    #[arg(help_heading = "Scenarios", long, value_name = "PATH", value_parser = non_empty_path)]
    pub report: Option<PathBuf>,

    /// Write a JUnit XML report to this file (one test suite per scenario)
    #[arg(help_heading = "Scenarios", long, value_name = "PATH", value_parser = non_empty_path)]
    pub junit: Option<PathBuf>,

    /// Fail a scenario after this long, connecting included, 1 to 86400
    #[arg(
        help_heading = "Scenarios",
        long, value_name = "SECONDS", default_value_t = 60,
        value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    pub timeout: u64,

    /// Stop after the first failed scenario; the rest are reported as SKIP
    #[arg(help_heading = "Scenarios", long)]
    pub fail_fast: bool,

    /// Set a scenario variable for every scenario, as `run --var`; repeatable
    #[arg(help_heading = "Scenarios", long = "var", value_name = "NAME=VALUE", value_parser = scenario_var)]
    pub vars: Vec<ScenarioVar>,

    /// Run this shell command for every manual_action step instead of waiting for an operator,
    /// as `run --on-manual-action`
    #[arg(help_heading = "Scenarios", long, value_name = "COMMAND", value_parser = non_empty)]
    pub on_manual_action: Option<String>,

    /// Run only scenarios whose name matches this glob (`*`, `?`); repeatable, any match selects
    #[arg(help_heading = "Selection", long, value_name = "GLOB", value_parser = non_empty)]
    pub filter: Vec<String>,

    /// Leave out scenarios whose name matches this glob, after --filter; repeatable
    #[arg(help_heading = "Selection", long, value_name = "GLOB", value_parser = non_empty)]
    pub skip: Vec<String>,

    /// Run only scenarios that carry this tag; repeatable, a scenario needs every given tag
    #[arg(help_heading = "Selection", long, value_name = "TAG", value_parser = non_empty)]
    pub tag: Vec<String>,

    /// Leave out scenarios that carry this tag; repeatable, any given tag leaves one out
    #[arg(help_heading = "Selection", long, value_name = "TAG", value_parser = non_empty)]
    pub skip_tag: Vec<String>,

    /// Run a failed scenario again up to N times, 0 to 10, each on a fresh station
    ///
    /// A scenario that passes after a failure is reported as flaky and counts as passed.
    #[arg(
        help_heading = "Scenarios",
        long, value_name = "N", default_value_t = 0,
        value_parser = clap::value_parser!(u32).range(0..=10)
    )]
    pub retries: u32,

    /// Run up to N scenarios at the same time, 1 to 16
    ///
    /// Slot 2 and up append -2, -3, ... to the station id. Reports keep the order of the
    /// selection.
    #[arg(
        help_heading = "Scenarios",
        long, value_name = "N", default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..=16)
    )]
    pub jobs: u32,

    /// Print a GitHub Actions ::error or ::warning command for every failed or flaky scenario
    /// (not with --json)
    #[arg(help_heading = "CI output", long)]
    pub github_annotations: bool,

    /// Write a Markdown summary table to this file
    ///
    /// The table is also appended to the file named by $GITHUB_STEP_SUMMARY when that variable
    /// is set, with or without this flag.
    #[arg(help_heading = "CI output", long, value_name = "PATH", value_parser = non_empty_path)]
    pub summary_md: Option<PathBuf>,
}

impl SuiteArgs {
    /// The arguments of a suite over `sources` with every option at its default.
    pub fn for_sources(sources: Vec<String>) -> Self {
        Self {
            sources,
            all_builtins: false,
            report: None,
            junit: None,
            timeout: 60,
            fail_fast: false,
            vars: Vec::new(),
            on_manual_action: None,
            filter: Vec::new(),
            skip: Vec::new(),
            tag: Vec::new(),
            skip_tag: Vec::new(),
            retries: 0,
            jobs: 1,
            github_annotations: false,
            summary_md: None,
        }
    }
}

/// Parses a `--var` argument.
fn scenario_var(text: &str) -> Result<ScenarioVar, String> {
    let (name, value, written) = kirby_ocpp_core::scenario::vars::parse_assignment_text(text)?;
    if kirby_ocpp_core::scenario::vars::is_builtin(&name) {
        return Err(format!("`{name}` is a built-in variable and cannot be set"));
    }
    Ok((name, value, written))
}

#[derive(Debug, Subcommand)]
pub enum ScenariosCmd {
    /// List the built-in scenarios
    List,
    /// Print a built-in scenario as TOML
    Show {
        /// Built-in scenario name
        name: String,
    },
    /// Check scenarios without connecting; exit code 2 if one is invalid
    Validate {
        /// Scenario file, directory (every `*.toml` directly inside) or built-in name
        #[arg(required = true, value_name = "FILE|DIR|NAME", value_hint = clap::ValueHint::AnyPath)]
        paths: Vec<String>,
    },
    /// Convert a --record recording into a scenario file; what has no step is listed as a warning
    FromRecording {
        /// Emulator recording written by --record
        #[arg(value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        recording: PathBuf,
        /// Write the scenario to this file instead of stdout; an existing file needs --overwrite
        #[arg(short, long, value_name = "PATH", value_parser = non_empty_path)]
        output: Option<PathBuf>,
        /// Replace the --output file when it exists
        #[arg(long, requires = "output")]
        overwrite: bool,
    },
}

/// Shown at the end of the help of `run`, `replay`, `suite` and `check`.
const STATION_FLAGS_NOTE: &str = "Station flags may also stand before the subcommand. The API flags of `kirby-ocpp --help` do not apply here.";

/// Subcommands that never connect: their help hides the global station flags.
/// The flags still parse there, so existing command lines keep working.
/// Each entry lists the global flags that stay visible.
const OFFLINE_SUBCOMMANDS: &[(&str, &[&str])] = &[
    ("scenarios", &[]),
    ("completions", &[]),
    ("version", &["json"]),
    ("state", &["id", "state_dir", "json"]),
];

/// Redefines the global arguments `hidden` on `command` and its nested subcommands as
/// hidden copies. (Clap propagates globals only while parsing, so `mut_arg` cannot reach
/// them; a copy defined up front wins over the propagated one and parses identically.)
fn hide_global_args(mut command: clap::Command, hidden: &[clap::Arg]) -> clap::Command {
    for arg in hidden {
        // An argument of the command's own with the same id wins (clap skips the global).
        if command
            .get_arguments()
            .any(|own| own.get_id() == arg.get_id())
        {
            continue;
        }
        command = command.arg(arg.clone().hide(true));
    }
    let nested: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    for name in nested {
        command = command.mut_subcommand(name, |sub| hide_global_args(sub, hidden));
    }
    command
}

/// The clap command with per-subcommand help tuned: `run` and `suite` point at the
/// top-level help for the station flags; offline subcommands do not list them. `ctl` is
/// parsed on its own (see `main`); it is registered here for `--help` and the man pages.
pub fn command() -> clap::Command {
    use clap::CommandFactory;
    let mut command = Cli::command();
    let globals: Vec<clap::Arg> = command
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .cloned()
        .collect();
    // The station flags mean nothing to `ctl`. Its own `--url` (same id) keeps clap from
    // propagating the station one.
    let ctl_hidden: Vec<clap::Arg> = globals
        .iter()
        .filter(|arg| arg.get_id() != "url")
        .cloned()
        .collect();
    command = command.subcommand(hide_global_args(crate::ctl::command(), &ctl_hidden));
    for name in ["run", "replay", "suite", "check"] {
        command = command.mut_subcommand(name, |sub| {
            let mut sub = sub.after_help(STATION_FLAGS_NOTE);
            if matches!(name, "replay" | "check")
                && let Some(arg) = globals
                    .iter()
                    .find(|arg| arg.get_id() == "bootstrap_basic_auth")
            {
                sub = sub.arg(arg.clone().hide(true));
            }
            sub
        });
    }
    for (name, keep) in OFFLINE_SUBCOMMANDS {
        let hidden: Vec<clap::Arg> = globals
            .iter()
            .filter(|arg| !keep.contains(&arg.get_id().as_str()))
            .cloned()
            .collect();
        command = command.mut_subcommand(*name, |sub| hide_global_args(sub, &hidden));
    }
    // `version` keeps `--json` with a help text of its own (the global one talks about
    // events and reports).
    if let Some(json) = globals.iter().find(|arg| arg.get_id() == "json") {
        let json = json
            .clone()
            .help("Print the version details as one JSON object")
            .long_help("Print the version details as one JSON object");
        command = command.mut_subcommand("version", |sub| sub.arg(json));
    }
    // The same for `state`: its flags `--id` and `--json` mean something else there.
    let on_state = [(
        "Station id (required by show and reset)",
        "Print the result as one JSON object",
    )];
    for (id_help, json_help) in on_state {
        let id = globals.iter().find(|arg| arg.get_id() == "id").cloned();
        let json = globals.iter().find(|arg| arg.get_id() == "json").cloned();
        if let (Some(id), Some(json)) = (id, json) {
            let id = id.help(id_help).long_help(id_help).hide_default_value(true);
            let json = json.help(json_help).long_help(json_help);
            command = command.mut_subcommand("state", |state| state.arg(id).arg(json));
        }
    }
    for (name, id_help, json_help) in STATE_HELP {
        let id = globals.iter().find(|arg| arg.get_id() == "id").cloned();
        let json = globals.iter().find(|arg| arg.get_id() == "json").cloned();
        if let (Some(id), Some(json)) = (id, json) {
            let id = id
                .help(*id_help)
                .long_help(*id_help)
                .hide_default_value(true);
            let json = json.help(*json_help).long_help(*json_help);
            command = command.mut_subcommand("state", |state| {
                state.mut_subcommand(*name, |sub| sub.arg(id).arg(json))
            });
        }
    }
    command
}

/// Help texts of `--id` and `--json` under `state path`, `state show` and `state reset`.
const STATE_HELP: &[(&str, &str, &str)] = &[
    (
        "path",
        "Station id: print the state file of this station instead of the directory",
        "Print the paths as one JSON object",
    ),
    (
        "show",
        "Station id (required)",
        "Print the state as one JSON object",
    ),
    (
        "reset",
        "Station id (required)",
        "Print the outcome as one JSON object",
    ),
];

/// The command shell completion is generated from. `clap_complete` offers hidden flags and
/// every global flag under every subcommand, so here the station flags are plain (non-global)
/// arguments of the root, `run` and `suite` only; `version` keeps `--json`. Never used to parse.
pub fn completion_command() -> clap::Command {
    use clap::CommandFactory;
    let mut command = Cli::command();
    let globals: Vec<clap::Arg> = command
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .cloned()
        .collect();
    for arg in &globals {
        command = command.mut_arg(arg.get_id().clone(), |arg| arg.global(false));
    }
    for name in ["run", "replay", "suite", "check"] {
        command = command.mut_subcommand(name, |sub| {
            globals
                .iter()
                .filter(|arg| {
                    arg.get_id() != "bootstrap_basic_auth" || matches!(name, "run" | "suite")
                })
                .fold(sub, |sub, arg| sub.arg(arg.clone().global(false)))
        });
    }
    for (name, _, _) in STATE_HELP {
        command = command.mut_subcommand("state", |state| {
            state.mut_subcommand(*name, |sub| {
                globals
                    .iter()
                    .filter(|arg| ["id", "state_dir", "json"].contains(&arg.get_id().as_str()))
                    .fold(sub, |sub, arg| sub.arg(arg.clone().global(false)))
            })
        });
    }
    if let Some(json) = globals.iter().find(|arg| arg.get_id() == "json") {
        command = command.mut_subcommand("version", |sub| sub.arg(json.clone().global(false)));
    }
    command.subcommand(crate::ctl::command())
}

impl std::fmt::Debug for Cli {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The URL and API settings can contain credentials.
        f.debug_struct("Cli")
            .field("protocol", &self.protocol)
            .field("bootstrap_basic_auth", &self.bootstrap_basic_auth)
            .finish_non_exhaustive()
    }
}

impl Cli {
    /// Parses the process arguments with the tuned command; exits on `--help`,
    /// `--version` and usage errors like `Parser::parse`.
    pub fn parse_args() -> Self {
        use clap::FromArgMatches;
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        let state_dir_flag = names_flag(&args, "--state-dir");
        let mut matches = crate::settings::parse_matches(args);
        if matches.subcommand_name() == Some("ctl") {
            eprintln!(
                "error: `ctl` must be the first argument (kirby-ocpp ctl ...); station flags do not apply to it"
            );
            std::process::exit(i32::from(crate::EXIT_USAGE));
        }
        let id_explicit = matches!(
            matches.value_source("id"),
            Some(clap::parser::ValueSource::CommandLine | clap::parser::ValueSource::EnvVariable)
        );
        let v16_only_given = V16_ONLY_FLAGS
            .iter()
            .filter(|(id, _)| {
                matches!(
                    matches.value_source(id),
                    Some(
                        clap::parser::ValueSource::CommandLine
                            | clap::parser::ValueSource::EnvVariable
                    )
                )
            })
            .map(|(_, flag)| *flag)
            .collect();
        let protocol_explicit = matches!(
            matches.value_source("protocol"),
            Some(clap::parser::ValueSource::CommandLine | clap::parser::ValueSource::EnvVariable)
        );
        let mut cli = Self::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit());
        cli.id_explicit = id_explicit;
        cli.v16_only_given = v16_only_given;
        cli.protocol_explicit = protocol_explicit;
        cli.state_dir_flag = state_dir_flag;
        cli
    }

    /// Whether any API setting was given on the command line, in the environment or in a file.
    pub fn has_api_settings(&self) -> bool {
        self.api_listen.is_some()
            || self.web
            || self.api_token.is_some()
            || self.api_token_file.is_some()
            || self.api_tls_cert.is_some()
            || self.api_tls_key.is_some()
            || self.api_tls_client_ca.is_some()
    }

    /// Only a single live station can take over the URL password.
    pub fn validate_bootstrap_command(&self) -> Result<(), &'static str> {
        if !self.bootstrap_basic_auth {
            return Ok(());
        }
        if self.licenses || !matches!(self.command, None | Some(Cmd::Run(_) | Cmd::Suite(_))) {
            return Err("--bootstrap-basic-auth is available only in station mode, run and suite");
        }
        if self.count > 1 {
            return Err("--bootstrap-basic-auth requires --count 1");
        }
        if matches!(&self.command, Some(Cmd::Suite(args)) if args.jobs > 1) {
            return Err("--bootstrap-basic-auth requires --jobs 1");
        }
        Ok(())
    }

    /// The address of the API listener: `--api-listen`, else [`DEFAULT_WEB_LISTEN`] with
    /// `--web`, else none (the API is off).
    pub fn api_addr(&self) -> Option<SocketAddr> {
        self.api_listen.or(self.web.then_some(DEFAULT_WEB_LISTEN))
    }

    /// Checks dependencies between API flags without opening files.
    pub fn validate_api_flags(&self) -> Result<(), String> {
        if self.api_addr().is_none() && self.has_api_settings() {
            return Err(
                "--api-token, --api-token-file and --api-tls-cert need --api-listen or --web"
                    .to_owned(),
            );
        }
        if self.api_token.is_some() && self.api_token_file.is_some() {
            return Err("--api-token cannot be used with --api-token-file".to_owned());
        }
        if self.api_tls_cert.is_some() && self.api_tls_key.is_none() {
            return Err("--api-tls-cert needs --api-tls-key".to_owned());
        }
        if (self.api_tls_key.is_some() || self.api_tls_client_ca.is_some())
            && self.api_tls_cert.is_none()
        {
            let flag = if self.api_tls_key.is_some() {
                "--api-tls-key"
            } else {
                "--api-tls-client-ca"
            };
            return Err(format!("{flag} needs --api-tls-cert"));
        }
        Ok(())
    }

    /// Checks API authentication and reads its optional token once.
    pub fn api_token(&self) -> Result<Option<String>, String> {
        let token = if let Some(path) = &self.api_token_file {
            Some(read_key_file(path, "--api-token-file")?)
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
        if let Some(addr) = self.api_listen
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

    /// The effective settings as a configuration file (`--print-config=toml`): every
    /// setting that has a value, paths absolute, the URL without its password, no secrets.
    #[allow(clippy::too_many_lines, reason = "one line per setting")]
    pub fn config_toml(&self) -> String {
        use crate::settings::{SCHEMA, absolute_text};
        use kirby_ocpp_core::config_file::{Value, render_with_protocol, strip_url_password};
        let text = |value: &str| Value::Text(value.to_owned());
        let int = |value: u64| Value::Integer(i64::try_from(value).unwrap_or(i64::MAX));
        let path = |value: &Path| Value::Text(absolute_text(value));
        let mut comments =
            vec!["Effective kirby-ocpp configuration; valid input for --config.".to_owned()];
        let mut values: Vec<(&str, Value)> = Vec::new();
        if let Some(url) = &self.url {
            let shown = if self.bootstrap_basic_auth {
                kirby_ocpp_core::config::redact_url_userinfo(url)
            } else {
                strip_url_password(url)
            };
            if shown != *url {
                comments.push(
                    "The URL password is not printed; pass the URL through --url or OCPP_URL."
                        .to_owned(),
                );
            }
            values.push(("url", Value::Text(shown)));
        }
        values.push((
            "bootstrap_basic_auth",
            Value::Bool(self.bootstrap_basic_auth),
        ));
        let protocol = self.protocol.protocol();
        values.push((
            "ws_subprotocol",
            text(self.ws_subprotocol.as_deref().unwrap_or(protocol.token())),
        ));
        values.push(("ws_ping", int(u64::from(self.ws_ping))));
        values.push(("call_timeout_ms", int(self.call_timeout_ms)));
        values.push(("id", text(&self.id)));
        values.push(("vendor", text(&self.vendor)));
        values.push(("model", text(&self.model)));
        if let Some(serial) = &self.serial {
            values.push(("serial", text(serial)));
        }
        if let Some(version) = &self.firmware_version {
            values.push(("firmware_version", text(version)));
        }
        values.push(("connector", int(u64::from(self.connector))));
        values.push(("connectors", int(u64::from(self.connectors))));
        values.push(("heartbeat", int(u64::from(self.heartbeat))));
        values.push(("nominal_power_w", int(u64::from(self.nominal_power_w))));
        values.push(("voltage_v", int(u64::from(self.voltage_v))));
        values.push(("phases", int(u64::from(self.phases))));
        if protocol != Protocol::V16 {
            values.push(("station_profile", text(&self.station_profile)));
            values.push(("evse_reset", Value::Bool(self.evse_reset)));
            values.push(("detachable_cable", Value::Bool(self.detachable_cable)));
        }
        if let Some(battery_wh) = self.ev_battery_wh {
            values.push(("ev_battery_wh", int(u64::from(battery_wh))));
        }
        if let Some(soc) = self.ev_soc {
            values.push(("ev_soc", int(u64::from(soc))));
        }
        if let Some(soc) = self.ev_target_soc {
            values.push(("ev_target_soc", int(u64::from(soc))));
        }
        if let Some(watts) = self.ev_max_power_w {
            values.push(("ev_max_power_w", int(u64::from(watts))));
        }
        let choice =
            |value: Option<clap::builder::PossibleValue>| value.map(|value| text(value.get_name()));
        if let Some(iso) = choice(self.ev_iso15118.and_then(|v| v.to_possible_value())) {
            values.push(("ev_iso15118", iso));
        }
        if let Some(mode) = choice(self.ev_control_mode.and_then(|v| v.to_possible_value())) {
            values.push(("ev_control_mode", mode));
        }
        if let Some(seconds) = self.ev_departure_s {
            values.push(("ev_departure_s", int(u64::from(seconds))));
        }
        if let Some(watts) = self.ev_max_discharge_w {
            values.push(("ev_max_discharge_w", int(u64::from(watts))));
        }
        if let Some(soc) = self.ev_min_soc {
            values.push(("ev_min_soc", int(u64::from(soc))));
        }
        values.push((
            "no_persist",
            Value::Bool(self.no_persist || self.bootstrap_basic_auth),
        ));
        if let Some(dir) = &self.state_dir {
            values.push(("state_dir", path(dir)));
        }
        for (key, file) in [
            ("tls_ca", &self.tls_ca),
            ("tls_cert", &self.tls_cert),
            ("tls_key", &self.tls_key),
        ] {
            if let Some(file) = file {
                values.push((key, path(file)));
            }
        }
        if let Some(name) = &self.tls_server_name {
            values.push(("tls_server_name", text(name)));
        }
        values.push(("tls_skip_verify", Value::Bool(self.tls_skip_verify)));
        if let Some(addr) = self.api_listen {
            values.push(("api_listen", text(&addr.to_string())));
        }
        if self.web {
            values.push(("web", Value::Bool(true)));
        }
        for (key, file) in [
            ("api_token_file", &self.api_token_file),
            ("api_tls_cert", &self.api_tls_cert),
            ("api_tls_key", &self.api_tls_key),
            ("api_tls_client_ca", &self.api_tls_client_ca),
        ] {
            if let Some(file) = file {
                values.push((key, path(file)));
            }
        }
        values.push((
            "additional_root_certificate_check",
            Value::Bool(self.additional_root_certificate_check),
        ));
        // The 1.6-only settings stay out of a 2.x file: --config would refuse them.
        let v16 = protocol == Protocol::V16;
        if v16 {
            values.push((
                "security_profile_fallback",
                Value::Bool(self.security_profile_fallback),
            ));
            values.push((
                "authorization_key_encoding",
                text(self.authorization_key_encoding.encoding().name()),
            ));
        }
        values.push(("reconnect", Value::Bool(self.reconnect)));
        values.push(("no_reconnect", Value::Bool(self.no_reconnect)));
        values.push(("reconnect_initial_ms", int(self.reconnect_initial_ms)));
        values.push(("reconnect_max_ms", int(self.reconnect_max_ms)));
        values.push((
            "reconnect_max_attempts",
            int(u64::from(self.reconnect_max_attempts)),
        ));
        values.push(("count", int(u64::from(self.count))));
        if let Some(template) = &self.id_template {
            values.push(("id_template", text(template)));
        }
        values.push(("first_index", int(u64::from(self.first_index))));
        values.push(("stagger_ms", int(self.stagger_ms)));
        if v16 {
            values.push((
                "rule",
                Value::List(self.rule.iter().map(ToString::to_string).collect()),
            ));
        }
        values.push(("show_secrets", Value::Bool(self.show_secrets)));
        values.push(("no_tui", Value::Bool(self.no_tui)));
        values.push(("json", Value::Bool(self.json)));
        if let Some(file) = &self.log_file {
            values.push(("log_file", path(file)));
        }
        values.push(("verbose", Value::Bool(self.verbose)));
        values.push(("quiet", Value::Bool(self.quiet)));
        let color = self
            .color
            .to_possible_value()
            .map_or_else(|| "auto".to_owned(), |value| value.get_name().to_owned());
        values.push(("color", text(&color)));
        values.push(("time", text(self.time.mode().name())));
        render_with_protocol(&SCHEMA, protocol.token(), &values, &comments)
    }

    /// The fleet this command line describes: the id template (`--id-template`, else
    /// `--id`), the first index, the count and the stagger.
    pub fn fleet_spec(&self) -> FleetSpec {
        FleetSpec {
            id_template: self.id_template.clone().unwrap_or_else(|| self.id.clone()),
            first_index: self.first_index,
            count: self.count,
            stagger_ms: self.stagger_ms,
        }
    }

    /// The EV flags given that only apply with `--ev-battery-wh`.
    fn ev_companions(&self) -> Vec<&'static str> {
        [
            ("--ev-soc", self.ev_soc.is_some()),
            ("--ev-target-soc", self.ev_target_soc.is_some()),
            ("--ev-max-power-w", self.ev_max_power_w.is_some()),
            ("--ev-iso15118", self.ev_iso15118.is_some()),
            ("--ev-control-mode", self.ev_control_mode.is_some()),
            ("--ev-departure-s", self.ev_departure_s.is_some()),
            ("--ev-max-discharge-w", self.ev_max_discharge_w.is_some()),
            ("--ev-min-soc", self.ev_min_soc.is_some()),
        ]
        .into_iter()
        .filter_map(|(flag, given)| given.then_some(flag))
        .collect()
    }

    /// The EV model of `--ev-battery-wh` and its companions, with the SoC range checked here
    /// so that the error names the flags.
    fn ev_config(&self) -> Result<Option<EvConfig>, String> {
        let Some(battery_wh) = self.ev_battery_wh else {
            return match self.ev_companions().first() {
                Some(flag) => Err(format!(
                    "{flag} needs --ev-battery-wh, the capacity of the simulated EV battery \
                     (for example --ev-battery-wh 60000)"
                )),
                None => Ok(None),
            };
        };
        let mut ev = EvConfig::new(battery_wh);
        ev.initial_soc = self.ev_soc.unwrap_or(ev.initial_soc);
        ev.target_soc = self.ev_target_soc.unwrap_or(ev.target_soc);
        ev.max_power_w = self.ev_max_power_w;
        if ev.target_soc <= ev.initial_soc {
            return Err(format!(
                "--ev-target-soc {} must be above --ev-soc {}",
                ev.target_soc, ev.initial_soc
            ));
        }
        ev.iso15118 = self.ev_iso15118.map_or(ev.iso15118, EvIsoChoice::setting);
        ev.control_mode = self
            .ev_control_mode
            .map_or(ev.control_mode, EvControlChoice::setting);
        ev.departure_s = self.ev_departure_s;
        ev.max_discharge_w = self.ev_max_discharge_w;
        ev.min_soc = self.ev_min_soc.unwrap_or(ev.min_soc);
        if ev.min_soc > ev.initial_soc {
            return Err(format!(
                "--ev-min-soc {} must be at most --ev-soc {}",
                ev.min_soc, ev.initial_soc
            ));
        }
        Ok(Some(ev))
    }

    /// Maps the parsed options onto the core configuration (not yet validated).
    ///
    /// # Errors
    /// The URL is the only option without a default; its absence is reported with
    /// both ways to set it, which clap's generic "required argument" error does not do.
    pub fn into_config(self) -> Result<StationConfig, String> {
        let ev = self.ev_config()?;
        let url = self.url.ok_or_else(|| {
            "the Central System URL is required: use --url or set OCPP_URL, for example \
             `kirby-ocpp --url ws://localhost:9000/ocpp`; for a local peer to connect to, run \
             `kirby-csms --listen 127.0.0.1:9000`"
                .to_owned()
        })?;
        let protocol = self.protocol.protocol();
        let ws_subprotocol = self
            .ws_subprotocol
            .unwrap_or_else(|| protocol.token().to_owned());
        Ok(StationConfig {
            url,
            bootstrap_basic_auth: self.bootstrap_basic_auth,
            charge_point_id: self.id,
            vendor: self.vendor,
            model: self.model,
            serial_number: self.serial,
            firmware_version: self.firmware_version,
            initial_connector: ConnectorId::new(self.connector),
            connector_count: self.connectors,
            heartbeat_interval_secs: self.heartbeat,
            ws_subprotocol,
            ws_ping_interval_secs: self.ws_ping,
            reconnect: ReconnectConfig {
                enabled: self.reconnect && !self.no_reconnect,
                initial_delay_ms: self.reconnect_initial_ms,
                max_delay_ms: self.reconnect_max_ms,
                max_attempts: self.reconnect_max_attempts,
            },
            call_timeout_ms: self.call_timeout_ms,
            tls: TlsConfig {
                ca_file: self.tls_ca,
                cert_file: self.tls_cert,
                key_file: self.tls_key,
                server_name: self.tls_server_name,
                skip_verify: self.tls_skip_verify,
                ..TlsConfig::default()
            },
            persist: !self.no_persist,
            state_dir: self.state_dir,
            nominal_power_w: self.nominal_power_w,
            ev,
            voltage_v: self.voltage_v,
            phases: self.phases,
            hardware: StationHardware {
                basic_profile: self.station_profile == "basic",
                evse_reset: self.evse_reset,
                detachable_cable: self.detachable_cable,
            },
            response_rules: self.rule,
            show_secrets: self.show_secrets,
            additional_root_certificate_check: self.additional_root_certificate_check,
            security_profile_fallback: self.security_profile_fallback,
            authorization_key_encoding: self.authorization_key_encoding.encoding(),
            protocol,
        })
    }
}

use kirby_ocpp_http::key_file::read_key_file;

fn parse_rule(value: &str) -> Result<ResponseRule, String> {
    value
        .parse()
        .map_err(|error: kirby_ocpp_core::station::response_rules::RuleError| error.to_string())
}

fn non_empty(value: &str) -> Result<String, String> {
    if value.is_empty() {
        Err("must not be empty".to_owned())
    } else {
        Ok(value.to_owned())
    }
}

fn non_empty_path(value: &str) -> Result<PathBuf, String> {
    non_empty(value).map(PathBuf::from)
}

/// The words of a BOOL flag: those `BoolishValueParser` accepts, listed in the help and in
/// the error of a wrong value.
fn bool_word() -> impl clap::builder::TypedValueParser<Value = bool> {
    use clap::builder::{PossibleValue, PossibleValuesParser, TypedValueParser as _};
    PossibleValuesParser::new([
        PossibleValue::new("true").alias("t"),
        PossibleValue::new("false").alias("f"),
        PossibleValue::new("yes").alias("y"),
        PossibleValue::new("no").alias("n"),
        PossibleValue::new("on"),
        PossibleValue::new("off"),
        PossibleValue::new("1"),
        PossibleValue::new("0"),
    ])
    .map(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "true" | "t" | "yes" | "y" | "on" | "1"
        )
    })
}

/// A listen address `HOST:PORT`; a port alone or a bad address gets an example.
fn listen_addr(value: &str) -> Result<SocketAddr, String> {
    value.parse().map_err(|_| {
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            format!("give HOST:PORT, for example 127.0.0.1:{value}")
        } else {
            "give HOST:PORT with an IP address, for example 127.0.0.1:9200 or [::1]:9200".to_owned()
        }
    })
}

/// Whether the command line names `flag` (`--flag VALUE` or `--flag=VALUE`) before `--`.
fn names_flag(args: &[std::ffi::OsString], flag: &str) -> bool {
    args.iter()
        .skip(1)
        .take_while(|arg| *arg != "--")
        .filter_map(|arg| arg.to_str())
        .any(|arg| {
            arg.strip_prefix(flag)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
        })
}

#[cfg(test)]
mod flag_tests {
    use super::*;

    #[test]
    fn names_flag_sees_both_spellings_before_the_separator() {
        let args =
            |list: &[&str]| -> Vec<std::ffi::OsString> { list.iter().map(Into::into).collect() };
        let flag = "--state-dir";
        assert!(names_flag(&args(&["k", flag, "d", "run"]), flag));
        assert!(names_flag(&args(&["k", "--state-dir=d"]), flag));
        assert!(!names_flag(&args(&["k", "--state-dirs", "d"]), flag));
        assert!(!names_flag(&args(&["k", "--", flag]), flag));
        assert!(!names_flag(&args(&["--state-dir"]), "--state-dir"));
    }

    #[test]
    fn bool_words_and_listen_addresses() {
        use clap::Parser as _;
        let parse = |args: &[&str]| {
            let mut all = vec!["kirby-ocpp", "--url", "ws://h/x"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all)
        };
        for (word, on) in [("YES", true), ("off", false), ("t", true), ("0", false)] {
            let cli = parse(&["--reconnect", word]).unwrap();
            assert_eq!(cli.reconnect, on, "{word}");
        }
        let error = parse(&["--reconnect", "maybe"]).unwrap_err().to_string();
        assert!(
            error.contains("[possible values: true, false, yes, no, on, off, 1, 0]"),
            "{error}"
        );
        let error = parse(&["--api-listen", "9341"]).unwrap_err().to_string();
        assert!(error.contains("for example 127.0.0.1:9341"), "{error}");
        let error = parse(&["--api-listen", "localhost:1"])
            .unwrap_err()
            .to_string();
        assert!(error.contains("HOST:PORT"), "{error}");
        assert!(parse(&["--api-listen", "[::1]:0"]).is_ok());
    }

    #[test]
    fn protocol_accepts_the_scenario_spelling() {
        for (text, choice) in [
            ("1.6", ProtocolChoice::V16),
            ("2.0.1", ProtocolChoice::V201),
            ("2.1", ProtocolChoice::V21),
            ("ocpp2.1", ProtocolChoice::V21),
        ] {
            assert_eq!(ProtocolChoice::from_str(text, false), Ok(choice), "{text}");
        }
    }
}

#[cfg(test)]
mod man_tests {
    use super::command;

    /// Every non-hidden command with its man page file name, flags and subcommands included.
    fn pages(command: &clap::Command, out: &mut Vec<(String, clap::Command)>) {
        out.push((
            clap_mangen::Man::new(command.clone()).get_filename(),
            command.clone(),
        ));
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            pages(sub, out);
        }
    }

    /// Writes the man pages to `$KIRBY_OCPP_MAN_DIR` when it is set (the release workflow does
    /// this) and checks that every visible flag and subcommand appears in its page.
    #[test]
    fn man_pages_list_every_flag() {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = std::env::var_os("KIRBY_OCPP_MAN_DIR")
            .map_or_else(|| temp.path().to_path_buf(), std::path::PathBuf::from);
        std::fs::create_dir_all(&dir).expect("man dir");
        clap_mangen::generate_to(command(), &dir).expect("generate man pages");
        let mut root = command().disable_help_subcommand(true);
        root.build();
        let mut all = Vec::new();
        pages(&root, &mut all);
        assert!(all.len() > 5, "subcommand pages expected");
        for (file, cmd) in all {
            let text = std::fs::read_to_string(dir.join(&file)).expect("page exists");
            for arg in cmd.get_arguments().filter(|arg| !arg.is_hide_set()) {
                if let Some(long) = arg.get_long() {
                    let flag = format!("\\-\\-{}", long.replace('-', "\\-"));
                    assert!(text.contains(&flag), "{file} misses --{long}");
                }
            }
            for sub in cmd.get_subcommands().filter(|sub| !sub.is_hide_set()) {
                // The man page writes a hyphen as `\-`.
                assert!(
                    text.contains(&sub.get_name().replace('-', "\\-")),
                    "{file} misses {}",
                    sub.get_name()
                );
            }
        }
    }
}
