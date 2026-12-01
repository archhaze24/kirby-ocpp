//! `kirby-ocpp ctl`: a command-line client for the HTTP control API of a running emulator,
//! for scripts and CI, and its Model Context Protocol server (`ctl mcp`). It sends the
//! requests of `docs/kirby-ocpp-openapi.json` and prints the answers.
//!
//! Exit codes: 0 success, 1 the API answered with an error status, 2 usage error, 3 the API
//! could not be reached or its answer is unusable, 4 a step ran but did not pass
//! (`"ok":false`).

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
use kirby_ocpp_http::ctl::request::parse_millis;
use kirby_ocpp_http::ctl::{
    ClientOptions, EXIT_NOT_OK, Fail, all_ok, call_deadline, configure_client, fetch, report,
    resolve_token, show, simple,
};
use serde_json::Value;

use self::requests::DEFAULT_STEP_TIMEOUT_MS;

/// Who the client is: the `User-Agent` and the token variable named in messages.
const IDENTITY: ClientIdentity = ClientIdentity {
    user_agent: "kirby-ocpp-ctl",
    version: env!("CARGO_PKG_VERSION"),
    token_env: "KIRBY_OCPP_API_TOKEN",
};

/// Default of `--url`: the default address of `--web`.
const DEFAULT_URL: &str = "http://127.0.0.1:9200";

/// The protocols of the step catalog.
const PROTOCOLS: [&str; 3] = ["ocpp1.6", "ocpp2.0.1", "ocpp2.1"];

/// Command-line client for the HTTP control API of a running `kirby-ocpp`.
///
/// Prints the JSON the API returns (indented on a terminal or with --pretty). The token is
/// read from KIRBY_OCPP_API_TOKEN or --token-file, never from a flag. Station flags and the
/// configuration file do not apply here.
#[derive(Debug, Parser)]
#[command(
    name = "ctl",
    bin_name = "kirby-ocpp ctl",
    disable_help_subcommand = true,
    arg_required_else_help = true,
    after_help = "Examples:\n  \
  kirby-ocpp ctl stations\n  \
  kirby-ocpp ctl step CP-1 '{\"action\":\"plug\",\"connector\":1}'\n  \
  kirby-ocpp ctl step CP-1 --step-file start.json --timeout-ms 60000\n  \
  kirby-ocpp ctl steps ocpp2.0.1\n  \
  kirby-ocpp ctl events --station CP-1 --with-id\n\n\
Exit codes: 0 success, 1 the API answered with an error status (the error body goes to stderr), 2 usage error, 3 connection, TLS, timeout or protocol error, 4 the step ran but did not pass (`ok` is false)."
)]
pub struct CtlCli {
    #[command(flatten)]
    global: Global,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Args)]
struct Global {
    /// Base URL of the API (http:// or https://, no credentials)
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_URL", value_name = "URL",
        default_value = DEFAULT_URL
    )]
    url: String,

    /// File holding the API bearer token (a trailing newline is dropped). The environment
    /// variable KIRBY_OCPP_API_TOKEN is the alternative; both together are a usage error
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_TOKEN_FILE", value_name = "FILE",
        value_parser = non_empty_path
    )]
    token_file: Option<PathBuf>,

    /// PEM file with the CA certificate(s) that sign the API certificate (default: the
    /// system roots); ignored for http://
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_CA_FILE", value_name = "FILE",
        value_parser = non_empty_path
    )]
    ca_file: Option<PathBuf>,

    /// Client certificate chain (PEM) for an API that requires mutual TLS; needs --client-key
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_CLIENT_CERT", value_name = "FILE",
        value_parser = non_empty_path, requires = "client_key"
    )]
    client_cert: Option<PathBuf>,

    /// Private key (PEM) of the client certificate; needs --client-cert
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_CLIENT_KEY", value_name = "FILE",
        value_parser = non_empty_path, requires = "client_cert"
    )]
    client_key: Option<PathBuf>,

    /// Seconds a request may take, connect included (for `step` at least the step timeout
    /// plus 10 s); for `events` only the connect and the answer head
    #[arg(
        long, global = true, env = "KIRBY_OCPP_API_TIMEOUT", value_name = "SECONDS",
        default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    timeout: u64,

    /// Indent the JSON output (automatic on a terminal)
    #[arg(long, global = true)]
    pretty: bool,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Show the API health and the number of stations
    Health,
    /// List the API routes and methods
    Index,
    /// List the stations
    Stations,
    /// Show one station with its live state
    Station {
        /// Station id
        id: String,
    },
    /// Run one scenario step on a station and print its report
    Step {
        /// Station id
        id: String,
        /// The step as a JSON object, for example '{"action":"plug","connector":1}'
        #[arg(
            value_name = "STEP",
            conflicts_with = "step_file",
            required_unless_present = "step_file"
        )]
        step: Option<String>,
        /// File holding the step as JSON; `-` reads standard input
        #[arg(long, value_name = "FILE", value_parser = non_empty_path)]
        step_file: Option<PathBuf>,
        /// How long the step may take, milliseconds (default 30000)
        #[arg(long, value_name = "MS", value_parser = parse_millis)]
        timeout_ms: Option<u32>,
    },
    /// Show the recent events of a station, oldest first
    Log {
        /// Station id
        id: String,
        /// Number of events, 1 to 1000 (default 100)
        #[arg(long, value_name = "COUNT", value_parser = clap::value_parser!(u32).range(1..=1000))]
        limit: Option<u32>,
        /// Only events after this event id (the `next_cursor` or `latest` of an earlier answer)
        #[arg(long, value_name = "ID")]
        since: Option<u64>,
    },
    /// List the steps a station of a protocol accepts, with their keys and an example
    Steps {
        /// Protocol of the station
        #[arg(value_name = "PROTOCOL", value_parser = PROTOCOLS)]
        protocol: String,
    },
    /// Follow the event stream: one JSON line per event, with automatic resume
    Events(EventsArgs),
    /// Serve the API as Model Context Protocol tools on stdin/stdout, for LLM clients
    Mcp,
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
    /// Print `{"id":"...","event":"...","data":{...}}` instead of the bare event object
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

/// The clap command, shared by the real parse and by the help and man pages of `kirby-ocpp`.
pub fn command() -> clap::Command {
    CtlCli::command()
}

/// Runs `kirby-ocpp ctl ...` (the arguments are the process arguments).
pub async fn run() -> ExitCode {
    let mut matches = command()
        .bin_name("kirby-ocpp ctl")
        .try_get_matches_from(std::env::args_os().skip(1))
        .unwrap_or_else(|error| error.exit());
    let cli = CtlCli::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit());
    match execute(&cli).await {
        Ok(code) => ExitCode::from(code),
        Err(fail) => report(fail),
    }
}

/// Largest step accepted (the API refuses request bodies above 1 MiB).
const MAX_STEP: u64 = 1024 * 1024;

/// The step of `ctl step`: the argument or the file, as JSON.
fn read_step(text: Option<&str>, file: Option<&std::path::Path>) -> Result<Value, Fail> {
    use std::io::Read as _;
    let text = match (text, file) {
        (Some(text), _) => text.to_owned(),
        (None, Some(path)) => {
            let mut bytes = Vec::new();
            let read = if path.as_os_str() == "-" {
                std::io::stdin()
                    .lock()
                    .take(MAX_STEP + 1)
                    .read_to_end(&mut bytes)
            } else {
                std::fs::File::open(path)
                    .and_then(|file| file.take(MAX_STEP + 1).read_to_end(&mut bytes))
            };
            read.map_err(|e| {
                Fail::Usage(format!("cannot read the step from {}: {e}", path.display()))
            })?;
            String::from_utf8(bytes)
                .map_err(|_| Fail::Usage(format!("{} is not valid UTF-8", path.display())))?
        }
        (None, None) => return Err(Fail::Usage("give the step or --step-file".to_owned())),
    };
    if text.len() as u64 > MAX_STEP {
        return Err(Fail::Usage("the step is larger than 1 MiB".to_owned()));
    }
    let step: Value = serde_json::from_str(&text)
        .map_err(|e| Fail::Usage(format!("the step is not valid JSON: {e}")))?;
    if !step.is_object() {
        return Err(Fail::Usage(
            "the step must be a JSON object such as {\"action\":\"heartbeat\"}".to_owned(),
        ));
    }
    Ok(step)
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
        Cmd::Step {
            id,
            step,
            step_file,
            timeout_ms,
        } => {
            let body = read_step(step.as_deref(), step_file.as_deref())?;
            let spec = requests::step(id, body, *timeout_ms);
            let deadline = call_deadline(
                client.timeout,
                Some(timeout_ms.unwrap_or(DEFAULT_STEP_TIMEOUT_MS)),
            );
            let reply = fetch(&client, &spec, deadline).await?;
            show(printer, spec.kind, &reply.body)?;
            Ok(if all_ok(&reply.body, false) {
                0
            } else {
                EXIT_NOT_OK
            })
        }
        Cmd::Log { id, limit, since } => {
            simple(&client, printer, requests::log(id, *limit, *since)).await
        }
        Cmd::Steps { protocol } => simple(&client, printer, requests::steps(protocol)).await,
        Cmd::Events(args) => {
            let options = TailOptions {
                path: requests::events(args.station.as_deref()),
                last_event_id: args.last_event_id,
                count: args.count,
                once: args.once,
                with_id: args.with_id,
            };
            let mut emit = |line: &str| out::write_stdout(format!("{line}\n").as_bytes());
            events::tail(&client, &options, &mut emit).await.map(|()| 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_json_objects() {
        assert!(read_step(Some(r#"{"action":"heartbeat"}"#), None).is_ok());
        for bad in ["", "[]", "{", "\"plug\""] {
            assert!(
                matches!(read_step(Some(bad), None), Err(Fail::Usage(_))),
                "{bad}"
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step.json");
        std::fs::write(&path, r#"{"action":"plug","connector":1}"#).unwrap();
        assert_eq!(read_step(None, Some(&path)).unwrap()["action"], "plug");
        assert!(read_step(None, Some(&dir.path().join("missing"))).is_err());
    }

    #[test]
    fn the_command_is_consistent() {
        command().debug_assert();
    }
}
