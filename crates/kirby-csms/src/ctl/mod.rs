//! `kirby-csms ctl`: a command-line client for the HTTP control API, for scripts and CI. It
//! sends the requests of `docs/kirby-csms-openapi.json` and prints the answers.
//!
//! Exit codes: 0 success, 1 the API answered with an error status, 2 usage error, 3 the API
//! could not be reached or its answer is unusable, 4 a call went through the API but the
//! station did not answer it (`"ok":false`).

mod mcp;
mod requests;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use kirby_ocpp_http::ctl::client::{Client, ClientIdentity, TlsFiles};
use kirby_ocpp_http::ctl::events::{self, TailOptions};
use kirby_ocpp_http::ctl::out::{self, Printer};
use kirby_ocpp_http::ctl::{
    ClientOptions, EXIT_NOT_OK, Fail, all_ok, call_deadline, configure_client, fetch, report,
    resolve_token, show, simple, write_private,
};
use serde_json::Value;

use self::requests::{
    FaultInput, HistoryFilter, PayloadArgs, Spec, TransactionFilter, parse_millis,
};

/// Who the client is: the `User-Agent` and the token variable named in messages.
const IDENTITY: ClientIdentity = ClientIdentity {
    user_agent: "kirby-csms-ctl",
    version: env!("CARGO_PKG_VERSION"),
    token_env: "KIRBY_CSMS_API_TOKEN",
};

/// Default of `--url`: the example address of the documentation.
const DEFAULT_URL: &str = "http://127.0.0.1:9100";

/// Command-line client for the HTTP control API of a running `kirby-csms`.
///
/// Prints the JSON the API returns, indented on a terminal or with --pretty. The token comes
/// from KIRBY_CSMS_API_TOKEN or --token-file, never from a flag. Server flags and the
/// configuration file do not apply here.
#[derive(Debug, Parser)]
#[command(
    name = "ctl",
    bin_name = "kirby-csms ctl",
    disable_help_subcommand = true,
    arg_required_else_help = true,
    after_help = "Examples:\n  \
  kirby-csms ctl stations\n  \
  kirby-csms ctl call CP-1 Reset --payload '{\"type\":\"Soft\"}'\n  \
  kirby-csms ctl bulk 'CP-*' GetConfiguration\n  \
  kirby-csms ctl export history CP-1 --as csv --output history.csv\n  \
  kirby-csms ctl events --station CP-1 --with-id\n\n\
Exit codes: 0 success, 1 the API answered with an error status (the error body goes to stderr), 2 usage error, 3 connection, TLS, timeout or protocol error, 4 a call was delivered but the station did not answer it (`ok` is false)."
)]
pub struct CtlCli {
    #[command(flatten)]
    global: Global,
    #[command(subcommand)]
    command: Cmd,
}

/// The connection options of every command, under their own help heading.
#[derive(Debug, Args)]
#[command(next_help_heading = "Connection options")]
struct Global {
    /// Base URL of the API: http:// or https://, no credentials
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_URL", value_name = "URL",
        default_value = DEFAULT_URL
    )]
    url: String,

    /// File holding the API bearer token (trailing newline dropped)
    ///
    /// The alternative is the environment variable KIRBY_CSMS_API_TOKEN; both together are a
    /// usage error.
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_TOKEN_FILE", value_name = "FILE",
        value_parser = non_empty_path
    )]
    token_file: Option<PathBuf>,

    /// CA certificate(s) (PEM) that sign the API certificate; ignored for http:// [default:
    /// the system roots]
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_CA_FILE", value_name = "FILE",
        value_parser = non_empty_path
    )]
    ca_file: Option<PathBuf>,

    /// Client certificate chain (PEM) for an API that requires mutual TLS; needs --client-key
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_CLIENT_CERT", value_name = "FILE",
        value_parser = non_empty_path, requires = "client_key"
    )]
    client_cert: Option<PathBuf>,

    /// Private key (PEM) of --client-cert
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_CLIENT_KEY", value_name = "FILE",
        value_parser = non_empty_path, requires = "client_cert"
    )]
    client_key: Option<PathBuf>,

    /// How long a request may take, connect included, 1 to 86400
    ///
    /// For `call` and `bulk` the limit is at least --timeout-ms plus 10 s. For `events` it
    /// covers the connect and the answer head only.
    #[arg(
        long, global = true, env = "KIRBY_CSMS_API_TIMEOUT", value_name = "SECONDS",
        default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    timeout: u64,

    /// Indent the JSON output (always on a terminal)
    #[arg(long, global = true)]
    pretty: bool,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Show the API health and the number of known stations
    Health,
    /// List the API routes and methods
    Index,
    /// List the known stations
    Stations,
    /// Show one station with its state
    Station {
        /// Station id
        id: String,
    },
    /// Forget a disconnected station
    Forget {
        /// Station id
        id: String,
    },
    /// Send one CALL to a station and print the outcome; exit code 4 if it fails
    Call {
        /// Station id
        id: String,
        /// OCPP action, such as Reset
        action: String,
        #[command(flatten)]
        payload: PayloadArgs,
        /// How long the call may wait for the answer, 1 to 86400000 [default: the server's
        /// --call-timeout]
        #[arg(long, value_name = "MS", value_parser = parse_millis)]
        timeout_ms: Option<u32>,
    },
    /// Send one CALL to every known station that matches a glob (at most 64); exit code 4 if one
    /// fails or none matches
    Bulk {
        /// Station id pattern: `*` matches any characters, `?` one character
        pattern: String,
        /// OCPP action, such as Reset
        action: String,
        #[command(flatten)]
        payload: PayloadArgs,
        /// Only stations that negotiated this subprotocol, such as ocpp1.6
        #[arg(long, value_name = "NAME")]
        only_protocol: Option<String>,
        /// How long each call may wait for its answer, 1 to 86400000 [default: the server's
        /// --call-timeout]
        #[arg(long, value_name = "MS", value_parser = parse_millis)]
        timeout_ms: Option<u32>,
    },
    /// Show the frames the server holds for a station, oldest first
    History {
        /// Station id
        id: String,
        #[command(flatten)]
        filter: HistoryFilter,
    },
    /// List the transactions the server tracks
    Transactions {
        #[command(flatten)]
        filter: TransactionFilter,
    },
    /// List, set and clear response rules
    #[command(subcommand)]
    Rules(RulesCmd),
    /// List, inject and remove faults
    #[command(subcommand)]
    Faults(FaultsCmd),
    /// Print the metrics (Prometheus text format)
    Metrics,
    /// Follow the event stream: one JSON line per event, with automatic resume
    Events(EventsArgs),
    /// Serve the API as Model Context Protocol tools on stdin/stdout, for LLM clients
    Mcp,
    /// Write a history or a transaction list as CSV or NDJSON
    #[command(subcommand)]
    Export(ExportCmd),
}

#[derive(Debug, Subcommand)]
enum RulesCmd {
    /// List the rules: the global ones, or those of one station
    List {
        /// Show the rules of this station
        #[arg(long, value_name = "ID")]
        station: Option<String>,
    },
    /// Show one station rule
    Show {
        /// Action of the rule
        action: String,
        /// Station id
        #[arg(long, value_name = "ID")]
        station: String,
    },
    /// Set the fixed CALLRESULT payload for an action
    Set {
        /// Action of the rule, such as Heartbeat
        action: String,
        /// Apply the rule to this station only [default: every station]
        #[arg(long, value_name = "ID")]
        station: Option<String>,
        /// Apply the rule only to stations that negotiated this subprotocol
        #[arg(long, value_name = "NAME")]
        only_protocol: Option<String>,
        #[command(flatten)]
        payload: PayloadArgs,
    },
    /// Remove a rule; the default answer applies again
    Clear {
        /// Action of the rule
        action: String,
        /// Remove the rule of this station [default: the global rule]
        #[arg(long, value_name = "ID")]
        station: Option<String>,
        /// Remove the global rule limited to this subprotocol
        #[arg(long, value_name = "NAME", conflicts_with = "station")]
        only_protocol: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum FaultsCmd {
    /// List the stored faults
    List,
    /// Inject a fault: the next CALLs of an action get a wrong answer
    Add {
        /// Action to disturb
        action: String,
        /// What happens; result sends a regular answer, such as a boot answered Pending once
        #[arg(long, value_name = "KIND", value_parser = ["call_error", "silence", "close", "invalid_payload", "result"])]
        kind: String,
        /// Number of CALLs to disturb, 1 to 1000000 [default: 1]
        #[arg(long, value_name = "COUNT", value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        times: Option<u32>,
        /// Limit the fault to this station [default: every station]
        #[arg(long, value_name = "ID")]
        station: Option<String>,
        /// Limit the fault to stations that negotiated this subprotocol
        #[arg(long, value_name = "NAME")]
        only_protocol: Option<String>,
        /// The CALLRESULT sent for kinds invalid_payload and result
        #[command(flatten)]
        payload: PayloadArgs,
    },
    /// Remove one fault by its id
    Remove {
        /// Fault id, for example f1
        id: String,
    },
    /// Remove every fault
    Clear,
}

#[derive(Debug, Subcommand)]
enum ExportCmd {
    /// Export the history of a station
    History {
        /// Station id
        id: String,
        #[command(flatten)]
        filter: HistoryFilter,
        /// Output format
        #[arg(long = "as", value_name = "FORMAT", default_value = "ndjson", value_parser = ["ndjson", "csv"])]
        format: String,
        /// Write to this file instead of stdout (mode 0600 on unix)
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Export the transactions
    Transactions {
        #[command(flatten)]
        filter: TransactionFilter,
        /// Output format
        #[arg(long = "as", value_name = "FORMAT", default_value = "csv", value_parser = ["csv", "json"])]
        format: String,
        /// Write to this file instead of stdout (mode 0600 on unix)
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
struct EventsArgs {
    /// Only the events of this station (and the notes of the stream)
    #[arg(long, value_name = "ID")]
    station: Option<String>,
    /// Resume after this event id (the `id` of an earlier event, see --with-id)
    #[arg(long, value_name = "ID")]
    last_event_id: Option<u64>,
    /// Stop with exit code 0 after this many events
    #[arg(long, value_name = "COUNT", value_parser = clap::value_parser!(u64).range(1..))]
    count: Option<u64>,
    /// Do not reconnect: stop when the stream ends or breaks
    #[arg(long)]
    once: bool,
    /// Print {"id":"...","event":"...","data":{...}} instead of the bare event object
    #[arg(long)]
    with_id: bool,
}

fn non_empty_path(value: &str) -> Result<PathBuf, String> {
    if value.is_empty() {
        Err("must not be empty".to_owned())
    } else {
        Ok(PathBuf::from(value))
    }
}

/// The clap command, shared by the real parse and by the help and man pages of `kirby-csms`.
pub fn command() -> clap::Command {
    CtlCli::command()
}

/// Runs `kirby-csms ctl ...` (the arguments are the process arguments).
pub async fn run() -> ExitCode {
    let mut matches = command()
        .bin_name("kirby-csms ctl")
        .try_get_matches_from(std::env::args_os().skip(1))
        .unwrap_or_else(|error| error.exit());
    let cli = CtlCli::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit());
    match execute(&cli).await {
        Ok(code) => ExitCode::from(code),
        Err(fail) => report(fail),
    }
}

fn read_payload(payload: &PayloadArgs) -> Result<Option<Value>, Fail> {
    payload.read().map_err(Fail::Usage)
}

/// Whether a bulk answer holds no result at all (the pattern matched no station).
fn no_results(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("results")
                .and_then(Value::as_array)
                .map(Vec::is_empty)
        })
        == Some(true)
}

/// The exit code of a bulk answer: 4 when a result is not ok or no station matched.
fn bulk_exit(body: &[u8]) -> u8 {
    if no_results(body) {
        eprintln!("no station matched the pattern");
        EXIT_NOT_OK
    } else if all_ok(body, true) {
        0
    } else {
        EXIT_NOT_OK
    }
}

/// Prints an export, or writes it to a file once the whole answer has arrived.
async fn export(
    client: &Client,
    printer: Printer,
    spec: Spec,
    output: Option<&std::path::Path>,
) -> Result<u8, Fail> {
    let reply = fetch(client, &spec, client.timeout).await?;
    if reply.head.header("x-truncated") == Some("true") {
        eprintln!("warning: more transactions matched than --limit; the list is truncated");
    }
    match output {
        Some(path) => {
            write_private(path, &reply.body).map_err(|error| {
                Fail::Transport(format!("cannot write {}: {error}", path.display()))
            })?;
        }
        None => show(printer, spec.kind, &reply.body)?,
    }
    Ok(0)
}

fn client(global: &Global, token: Option<String>, secret: Option<&str>) -> Result<Client, Fail> {
    configure_client(ClientOptions {
        url: &global.url,
        token,
        tls: TlsFiles {
            ca: global.ca_file.clone(),
            cert: global.client_cert.clone(),
            key: global.client_key.clone(),
        },
        timeout: Duration::from_secs(global.timeout),
        identity: IDENTITY,
        redact_token: secret,
    })
}

async fn execute(cli: &CtlCli) -> Result<u8, Fail> {
    let global = &cli.global;
    let token = resolve_token(IDENTITY.token_env, global.token_file.as_deref())?;
    let secret = if matches!(cli.command, Cmd::Mcp) {
        token.clone()
    } else {
        None
    };
    let client = client(global, token, secret.as_deref())?;
    let terminal = std::io::stdout().is_terminal();
    let printer = Printer {
        pretty: global.pretty || terminal,
        terminal,
    };
    match &cli.command {
        Cmd::Mcp => mcp::serve(client, secret.as_deref()).await,
        Cmd::Health => simple(&client, printer, requests::health()).await,
        Cmd::Index => simple(&client, printer, requests::index()).await,
        Cmd::Stations => simple(&client, printer, requests::stations()).await,
        Cmd::Station { id } => simple(&client, printer, requests::station(id)).await,
        Cmd::Forget { id } => simple(&client, printer, requests::forget(id)).await,
        Cmd::Call {
            id,
            action,
            payload,
            timeout_ms,
        } => {
            let spec = requests::call(id, action, read_payload(payload)?, *timeout_ms);
            let deadline = call_deadline(client.timeout, *timeout_ms);
            let reply = fetch(&client, &spec, deadline).await?;
            show(printer, spec.kind, &reply.body)?;
            Ok(if all_ok(&reply.body, false) {
                0
            } else {
                EXIT_NOT_OK
            })
        }
        Cmd::Bulk {
            pattern,
            action,
            payload,
            only_protocol,
            timeout_ms,
        } => {
            let spec = requests::bulk(
                pattern,
                action,
                read_payload(payload)?,
                only_protocol.as_deref(),
                *timeout_ms,
            );
            let deadline = call_deadline(client.timeout, *timeout_ms);
            let reply = fetch(&client, &spec, deadline).await?;
            show(printer, spec.kind, &reply.body)?;
            Ok(bulk_exit(&reply.body))
        }
        Cmd::History { id, filter } => {
            simple(&client, printer, requests::history(id, filter, None)).await
        }
        Cmd::Transactions { filter } => {
            simple(&client, printer, requests::transactions(filter, None)).await
        }
        Cmd::Rules(rules) => rules_command(&client, printer, rules).await,
        Cmd::Faults(faults) => faults_command(&client, printer, faults).await,
        Cmd::Metrics => simple(&client, printer, requests::metrics()).await,
        Cmd::Events(args) => {
            let options = TailOptions {
                path: requests::events(args.station.as_deref()),
                last_event_id: args.last_event_id,
                count: args.count,
                once: args.once,
                with_id: args.with_id,
                types: Vec::new(),
            };
            let mut emit = |line: &str| out::write_stdout(format!("{line}\n").as_bytes());
            events::tail(&client, &options, &mut emit).await.map(|()| 0)
        }
        Cmd::Export(ExportCmd::History {
            id,
            filter,
            format,
            output,
        }) => {
            let spec = requests::history(id, filter, Some(format));
            export(&client, printer, spec, output.as_deref()).await
        }
        Cmd::Export(ExportCmd::Transactions {
            filter,
            format,
            output,
        }) => {
            let spec = requests::transactions(filter, Some(format));
            export(&client, printer, spec, output.as_deref()).await
        }
    }
}

async fn rules_command(client: &Client, printer: Printer, rules: &RulesCmd) -> Result<u8, Fail> {
    let spec = match rules {
        RulesCmd::List { station } => requests::rules_list(station.as_deref()),
        RulesCmd::Show { action, station } => requests::rule_show(station, action),
        RulesCmd::Set {
            action,
            station,
            only_protocol,
            payload,
        } => {
            let payload = read_payload(payload)?.ok_or_else(|| {
                Fail::Usage("rules set needs --payload or --payload-file".to_owned())
            })?;
            requests::rule_set(
                action,
                station.as_deref(),
                only_protocol.as_deref(),
                payload,
            )
        }
        RulesCmd::Clear {
            action,
            station,
            only_protocol,
        } => requests::rule_clear(action, station.as_deref(), only_protocol.as_deref()),
    };
    simple(client, printer, spec).await
}

async fn faults_command(client: &Client, printer: Printer, faults: &FaultsCmd) -> Result<u8, Fail> {
    let spec = match faults {
        FaultsCmd::List => requests::faults_list(),
        FaultsCmd::Add {
            action,
            kind,
            times,
            station,
            only_protocol,
            payload,
        } => {
            let payload = read_payload(payload)?;
            if matches!(kind.as_str(), "invalid_payload" | "result") && payload.is_none() {
                return Err(Fail::Usage(format!(
                    "--kind {kind} needs --payload or --payload-file"
                )));
            }
            requests::fault_add(FaultInput {
                action,
                kind,
                payload,
                times: *times,
                station: station.as_deref(),
                protocol: only_protocol.as_deref(),
            })
        }
        FaultsCmd::Remove { id } => requests::fault_remove(id),
        FaultsCmd::Clear => requests::faults_clear(),
    };
    simple(client, printer, spec).await
}

#[cfg(test)]
mod help_tests {
    use super::command;

    #[test]
    fn command_help_puts_the_connection_options_last() {
        let mut root = command();
        root.build();
        let faults = root.find_subcommand_mut("faults").unwrap();
        let add = faults.find_subcommand_mut("add").unwrap();
        let help = add.render_help().to_string();
        let own = help.find("--only-protocol").unwrap();
        let heading = help.find("Connection options:").unwrap();
        let url = help.find("--url <URL>").unwrap();
        assert!(own < heading && heading < url, "{help}");
    }
}
