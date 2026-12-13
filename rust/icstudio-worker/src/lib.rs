//! Versioned, tab-separated control envelopes exchanged with isolated worker
//! processes, plus the worker loop and a process-exchange harness.
//!
//! Envelopes carry the project identity and expected revision on every request
//! so a worker can never act on implicit state. Values are escaped so tabs and
//! newlines cannot forge fields. Rust port of `dev.icstudio.worker`.

use std::io::{BufRead, Write};
use std::path::Path;

/// RPC schema version.
pub const SCHEMA_VERSION: i64 = 1;

/// Exit status for a malformed worker request.
pub const EXIT_MALFORMED_REQUEST: u8 = 64;

/// RPC envelope error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError(pub String);

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RpcError {}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError(message.into())
}

/// A worker request addressed to one project revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub request_id: String,
    pub project_id: String,
    pub expected_revision: u64,
    pub command: String,
    pub payload: String,
}

/// A worker response correlated to a request by identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub request_id: String,
    pub success: bool,
    pub payload: String,
}

impl Request {
    pub fn new(
        request_id: impl Into<String>,
        project_id: impl Into<String>,
        expected_revision: u64,
        command: impl Into<String>,
        payload: impl Into<String>,
    ) -> Result<Self, RpcError> {
        let request = Request {
            request_id: request_id.into(),
            project_id: project_id.into(),
            expected_revision,
            command: command.into(),
            payload: payload.into(),
        };
        validate_identifier("request_id", &request.request_id)?;
        validate_identifier("project_id", &request.project_id)?;
        validate_identifier("command", &request.command)?;
        Ok(request)
    }

    pub fn encode(&self) -> String {
        format!(
            "request\t{SCHEMA_VERSION}\t{}\t{}\t{}\t{}\t{}",
            escape(&self.request_id),
            escape(&self.project_id),
            self.expected_revision,
            escape(&self.command),
            escape(&self.payload)
        )
    }

    pub fn decode(input: &str) -> Result<Self, RpcError> {
        let fields: Vec<&str> = strip_line_end(input).split('\t').collect();
        if fields.len() != 7 || fields[0] != "request" {
            return Err(invalid("invalid worker request envelope"));
        }
        check_version(fields[1])?;
        Request::new(
            unescape(fields[2])?,
            unescape(fields[3])?,
            parse_revision(fields[4])?,
            unescape(fields[5])?,
            unescape(fields[6])?,
        )
    }
}

impl Response {
    pub fn new(
        request_id: impl Into<String>,
        success: bool,
        payload: impl Into<String>,
    ) -> Result<Self, RpcError> {
        let response = Response {
            request_id: request_id.into(),
            success,
            payload: payload.into(),
        };
        validate_identifier("request_id", &response.request_id)?;
        Ok(response)
    }

    pub fn encode(&self) -> String {
        format!(
            "response\t{SCHEMA_VERSION}\t{}\t{}\t{}",
            escape(&self.request_id),
            if self.success { "ok" } else { "error" },
            escape(&self.payload)
        )
    }

    pub fn decode(input: &str) -> Result<Self, RpcError> {
        let fields: Vec<&str> = strip_line_end(input).split('\t').collect();
        if fields.len() != 5 || fields[0] != "response" {
            return Err(invalid("invalid worker response envelope"));
        }
        check_version(fields[1])?;
        let success = match fields[3] {
            "ok" => true,
            "error" => false,
            other => {
                return Err(invalid(format!("invalid worker response status '{other}'")));
            }
        };
        Response::new(unescape(fields[2])?, success, unescape(fields[4])?)
    }
}

fn validate_identifier(kind: &str, value: &str) -> Result<(), RpcError> {
    if value.is_empty() || value.encode_utf16().count() > 256 || value.chars().any(char::is_control)
    {
        return Err(invalid(format!(
            "{kind} must be 1 to 256 printable characters"
        )));
    }
    Ok(())
}

fn check_version(value: &str) -> Result<(), RpcError> {
    let version: i64 = value.parse().map_err(|_| {
        invalid(format!(
            "invalid RPC schema version '{value}': For input string: \"{value}\""
        ))
    })?;
    if version != SCHEMA_VERSION {
        return Err(invalid(format!(
            "unsupported RPC schema version {version}; expected {SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

fn parse_revision(value: &str) -> Result<u64, RpcError> {
    value.parse().map_err(|_| {
        invalid(format!(
            "invalid expected revision '{value}': For input string: \"{value}\""
        ))
    })
}

fn strip_line_end(input: &str) -> &str {
    input.trim_end_matches(['\r', '\n'])
}

fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            other => output.push(other),
        }
    }
    output
}

fn unescape(value: &str) -> Result<String, RpcError> {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match chars.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some(other) => {
                return Err(invalid(format!("unsupported RPC field escape '\\{other}'")));
            }
            None => return Err(invalid("unterminated RPC field escape")),
        }
    }
    Ok(output)
}

/// Runs the worker loop: one request envelope per line, one response per line.
///
/// A malformed envelope returns an error; the caller maps it to
/// [`EXIT_MALFORMED_REQUEST`]. `worker.crash` aborts the process.
pub fn run_worker(input: &mut dyn BufRead, output: &mut dyn Write) -> Result<(), RpcError> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = input
            .read_line(&mut line)
            .map_err(|error| invalid(error.to_string()))?;
        if read == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        let request = Request::decode(&line)?;
        match request.command.as_str() {
            "worker.ping" => {
                let response = Response::new(
                    request.request_id.clone(),
                    true,
                    format!(
                        "project={} revision={} payload={}",
                        request.project_id, request.expected_revision, request.payload
                    ),
                )?;
                writeln!(output, "{}", response.encode())
                    .map_err(|error| invalid(error.to_string()))?;
                output.flush().map_err(|error| invalid(error.to_string()))?;
            }
            "worker.crash" => std::process::abort(),
            other => {
                let response = Response::new(
                    request.request_id.clone(),
                    false,
                    format!("unknown worker command '{other}'"),
                )?;
                writeln!(output, "{}", response.encode())
                    .map_err(|error| invalid(error.to_string()))?;
                output.flush().map_err(|error| invalid(error.to_string()))?;
            }
        }
    }
}

/// Worker binary entry point: serves stdin/stdout, exiting 64 on a malformed envelope.
pub fn main_entry() -> std::process::ExitCode {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    match run_worker(&mut input, &mut output) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("icstudio-worker: {error}");
            std::process::ExitCode::from(EXIT_MALFORMED_REQUEST)
        }
    }
}

/// The worker exit status and the response, if the worker produced one before exiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit_code: Option<i32>,
    pub response: Option<Response>,
}

impl Outcome {
    pub fn crashed(&self) -> bool {
        self.response.is_none()
    }
}

/// Exchanges one request with a fresh worker process at `executable`.
///
/// The child has no access to project state: the request carries the project
/// identity and expected revision, and the parent keeps authoritative state.
pub fn exchange_with(executable: &Path, request: &Request) -> std::io::Result<Outcome> {
    use std::process::Stdio;
    let mut child = std::process::Command::new(executable)
        .arg("--serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        writeln!(stdin, "{}", request.encode())?;
        stdin.flush()?;
    }
    let mut response = None;
    if let Some(stdout) = child.stdout.take() {
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        while reader.read_line(&mut line)? > 0 {
            if !line.trim().is_empty() {
                response = Response::decode(&line).ok();
                break;
            }
            line.clear();
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Outcome {
                exit_code: status.code(),
                response,
            });
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other(
                "worker did not exit within 60 seconds",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Exchanges one request with a fresh copy of the current executable.
pub fn exchange(request: &Request) -> std::io::Result<Outcome> {
    let executable = std::env::current_exe()?;
    exchange_with(&executable, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip_preserves_revision_and_escaped_payload() {
        let request = Request::new(
            "request-1",
            "0123456789abcdef0123456789abcdef",
            42,
            "worker.ping",
            "line one\nline two\tvalue",
        )
        .unwrap();
        let decoded = Request::decode(&request.encode()).unwrap();
        assert_eq!(request, decoded);
        assert_eq!(decoded.expected_revision, 42);
    }

    #[test]
    fn response_round_trip_preserves_error_state() {
        let response = Response::new("request-2", false, "worker rejected input").unwrap();
        let decoded = Response::decode(&response.encode()).unwrap();
        assert_eq!(response, decoded);
        assert!(!decoded.success);
    }

    #[test]
    fn unsupported_versions_are_rejected() {
        let error = Request::decode("request\t999\tr\tp\t0\tworker.ping\t").unwrap_err();
        assert_eq!(error.0, "unsupported RPC schema version 999; expected 1");
    }
}
