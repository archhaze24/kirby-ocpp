//! The building blocks of the `ctl` command-line clients of the control APIs: a small
//! HTTP/1.1 client ([`client`]), what they print ([`out`]), the event-stream reader
//! ([`events`]) and the Model Context Protocol server ([`mcp`]). The commands, flags, routes
//! and tool tables belong to each binary.
//!
//! Exit codes: 0 success, 1 the API answered with an error status, 2 usage error, 3 the API
//! could not be reached or its answer is unusable, 4 the request went through but the
//! operation did not succeed (`"ok":false`).

pub mod client;
pub mod events;
pub mod mcp;
pub mod out;
pub mod request;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::Value;

use self::client::{Client, ClientIdentity, Endpoint, Reply, Request, TlsFiles};
use self::out::{BROKEN_PIPE, Printer, terminal_text};
use self::request::{Kind, Spec};

/// The API answered with an error status.
pub const EXIT_API: u8 = 1;
/// Bad usage or configuration.
pub const EXIT_USAGE: u8 = 2;
/// The API could not be reached, or its answer could not be used.
pub const EXIT_TRANSPORT: u8 = 3;
/// The request reached the API but the operation did not succeed.
pub const EXIT_NOT_OK: u8 = 4;

/// Why a run did not succeed.
#[derive(Debug)]
pub enum Fail {
    Usage(String),
    Transport(String),
    /// The API answered with this status and body.
    Api(u16, Vec<u8>),
    /// The reader of the output went away.
    Pipe,
}

impl Fail {
    /// A failed write of the output: a closed pipe or another error.
    pub fn output(message: String) -> Self {
        if message == BROKEN_PIPE {
            Self::Pipe
        } else {
            Self::Transport(message)
        }
    }
}

/// Prints why the run failed and returns its exit code.
pub fn report(fail: Fail) -> ExitCode {
    match fail {
        Fail::Pipe => ExitCode::SUCCESS,
        Fail::Usage(message) => {
            eprintln!("error: {}", terminal_text(&message));
            ExitCode::from(EXIT_USAGE)
        }
        Fail::Transport(message) => {
            eprintln!("error: {}", terminal_text(&message));
            ExitCode::from(EXIT_TRANSPORT)
        }
        Fail::Api(status, body) => {
            if let Some(text) = out::error_json_text(&body) {
                eprintln!("{text}");
            } else {
                let text = String::from_utf8_lossy(&body);
                let text: String = text.chars().take(200).collect();
                let text = terminal_text(text.trim());
                if text.is_empty() {
                    eprintln!("error: the API answered HTTP {status}");
                } else {
                    eprintln!("error: the API answered HTTP {status}: {text}");
                }
            }
            ExitCode::from(EXIT_API)
        }
    }
}

/// The token: the environment variable `env_name` or the token file, visible ASCII without
/// spaces.
pub fn resolve_token(env_name: &str, token_file: Option<&Path>) -> Result<Option<String>, Fail> {
    let from_env = match std::env::var_os(env_name) {
        None => None,
        Some(value) => Some(
            value
                .into_string()
                .map_err(|_| Fail::Usage(format!("{env_name} is not valid UTF-8")))?,
        ),
    };
    let token = match (from_env, token_file) {
        (Some(_), Some(_)) => {
            return Err(Fail::Usage(format!(
                "{env_name} and --token-file are both set; use one"
            )));
        }
        (Some(token), None) => {
            if token.is_empty() {
                return Err(Fail::Usage(format!("{env_name} is empty")));
            }
            Some(token)
        }
        (None, Some(path)) => {
            Some(crate::key_file::read_key_file(path, "--token-file").map_err(Fail::Usage)?)
        }
        (None, None) => None,
    };
    if let Some(token) = &token
        && !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(Fail::Usage(
            "the API token must be visible ASCII without spaces or control characters".to_owned(),
        ));
    }
    Ok(token)
}

/// Where the client connects and how.
#[derive(Debug)]
pub struct ClientOptions<'a> {
    /// `--url`.
    pub url: &'a str,
    pub token: Option<String>,
    pub tls: TlsFiles,
    /// The default deadline of a request.
    pub timeout: Duration,
    pub identity: ClientIdentity,
    /// A token to remove from messages (the MCP server never echoes it).
    pub redact_token: Option<&'a str>,
}

/// The client for `options`; warns when a token would travel in clear text.
pub fn configure_client(options: ClientOptions<'_>) -> Result<Client, Fail> {
    let redact = |text| mcp::redacted_text(text, options.redact_token);
    let usage = |message| Fail::Usage(redact(message));
    let endpoint = Endpoint::parse(options.url, options.identity.token_env).map_err(usage)?;
    if options.token.is_some() && !endpoint.is_tls() && !endpoint.is_loopback() {
        eprintln!(
            "warning: the token is sent in clear text to {}; use https:// or a tunnel",
            redact(endpoint.display().to_owned())
        );
    }
    Client::new(
        endpoint,
        options.token,
        &options.tls,
        options.timeout,
        options.identity,
    )
    .map_err(usage)
}

/// The deadline of a call: the call's own timeout plus time to travel.
pub fn call_deadline(timeout: Duration, timeout_ms: Option<u32>) -> Duration {
    match timeout_ms {
        Some(ms) => timeout.max(Duration::from_millis(u64::from(ms)) + Duration::from_secs(10)),
        None => timeout,
    }
}

/// Sends a request; an answer outside 2xx is [`Fail::Api`].
pub async fn fetch(client: &Client, spec: &Spec, deadline: Duration) -> Result<Reply, Fail> {
    let body = spec
        .body
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|error| Fail::Usage(error.to_string()))?;
    let request = Request {
        method: spec.method,
        path: &spec.path,
        body: body.as_deref(),
        headers: &[],
    };
    let reply = client
        .send(&request, deadline)
        .await
        .map_err(Fail::Transport)?;
    if (200..300).contains(&reply.head.status) {
        Ok(reply)
    } else {
        Err(Fail::Api(reply.head.status, reply.body))
    }
}

/// Prints an answer body of the given kind.
pub fn show(printer: Printer, kind: Kind, body: &[u8]) -> Result<(), Fail> {
    match kind {
        Kind::Json => printer.json(body).map_err(Fail::output),
        Kind::Text => printer.text(body).map_err(Fail::output),
    }
}

/// Fetches and prints a request; the exit code is 0.
pub async fn simple(client: &Client, printer: Printer, spec: Spec) -> Result<u8, Fail> {
    let reply = fetch(client, &spec, client.timeout).await?;
    show(printer, spec.kind, &reply.body)?;
    Ok(0)
}

/// Whether every answer reached `ok: true`: the answer itself, or with `bulk` each entry of
/// its `results`.
pub fn all_ok(body: &[u8], bulk: bool) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let ok = |value: &Value| value.get("ok") == Some(&Value::Bool(true));
    if bulk {
        value
            .get("results")
            .and_then(Value::as_array)
            .is_some_and(|results| results.iter().all(ok))
    } else {
        ok(&value)
    }
}

#[cfg(unix)]
fn private_options() -> std::fs::OpenOptions {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options
}

#[cfg(not(unix))]
fn private_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    options
}

/// Writes `bytes` to `path` as a new file that only the user can read (0600 on Unix): a
/// temporary file in the same directory is renamed over the target, so an existing file never
/// keeps its old mode. A symbolic link at `path` is refused.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err("the path is a symbolic link; name the file itself".to_owned());
    }
    let name = path
        .file_name()
        .ok_or_else(|| "the path names no file".to_owned())?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(temp_name);
    let mut file = private_options()
        .open(&temp)
        .map_err(|error| error.to_string())?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map(|()| drop(file))
        .and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_temporary_file_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.csv");
        let temp = dir
            .path()
            .join(format!(".export.csv.{}.tmp", std::process::id()));
        std::fs::write(&temp, "keep").unwrap();
        assert!(write_private(&path, b"replacement").is_err());
        assert_eq!(std::fs::read_to_string(&temp).unwrap(), "keep");
        assert!(!path.exists());
    }

    #[test]
    fn call_deadlines_leave_time_to_travel() {
        let base = Duration::from_secs(60);
        assert_eq!(call_deadline(base, None), base);
        assert_eq!(call_deadline(base, Some(1000)), base);
        assert_eq!(call_deadline(base, Some(120_000)), Duration::from_secs(130));
    }

    #[test]
    fn ok_is_read_from_the_answer_or_every_result() {
        assert!(all_ok(br#"{"ok":true}"#, false));
        assert!(!all_ok(br#"{"ok":false}"#, false));
        assert!(!all_ok(b"not json", false));
        assert!(all_ok(br#"{"results":[{"ok":true}]}"#, true));
        assert!(!all_ok(br#"{"results":[{"ok":true},{"ok":false}]}"#, true));
    }
}
