use std::collections::HashSet;
use std::io;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::Error;
use crate::transport::Transport;

/// Newest first; the first entry is the one requested.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_TIMEOUT: Duration = Duration::from_secs(600);
const CANCEL_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_OUTGOING_BYTES: usize = 1024 * 1024;
/// Room left in an outgoing call for everything except its arguments.
const ENVELOPE_BYTES: usize = 4096;
const MAX_UNRELATED_MESSAGES: usize = 1024;
const MAX_PAGES: usize = 64;
const MAX_TOOLS: usize = 1024;
const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 256;
const MAX_ERROR_CHARS: usize = 2048;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Deadline for the handshake, the whole tool listing, or one call.
    /// Capped at ten minutes.
    pub timeout: Duration,
    /// Largest message accepted from the server.
    pub max_message_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            max_message_bytes: 4 * 1024 * 1024,
        }
    }
}

/// A discovered tool. Only discovery creates one.
#[derive(Debug, Clone)]
pub struct Tool {
    definition: Value,
    name: String,
}

impl Tool {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> Option<&str> {
        self.definition.get("description").and_then(Value::as_str)
    }

    /// The complete definition as the server sent it.
    pub fn definition(&self) -> &Value {
        &self.definition
    }
}

/// What an approver is asked to allow: exactly what will be sent.
#[derive(Debug)]
pub struct CallRequest<'a> {
    /// The command that started the server.
    pub server: &'a str,
    pub tool: &'a Tool,
    pub arguments: &'a Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Deny,
}

#[derive(Debug, Clone)]
pub struct CallOutcome {
    /// The tool ran and reported a failure.
    pub is_error: bool,
    /// The complete `tools/call` result.
    pub result: Value,
}

pub struct Client {
    transport: Transport,
    server: String,
    timeout: Duration,
    next_id: u64,
    has_tools: bool,
    broken: bool,
}

impl Client {
    /// Starts a server and completes the MCP handshake.
    pub fn connect(command: Command, limits: Limits) -> Result<Self, Error> {
        let server = format!("{command:?}");
        let mut client = Self {
            transport: Transport::spawn(command, limits.max_message_bytes)?,
            server,
            timeout: limits.timeout.min(MAX_TIMEOUT),
            next_id: 1,
            has_tools: false,
            broken: false,
        };
        let deadline = client.deadline();
        let result = client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSIONS[0],
                "capabilities": {},
                "clientInfo": {"name": "rexcode-mcp", "version": env!("CARGO_PKG_VERSION")},
            }),
            deadline,
        )?;
        let version = result.get("protocolVersion").and_then(Value::as_str);
        if !version.is_some_and(|version| PROTOCOL_VERSIONS.contains(&version)) {
            return Err(Error::Protocol("unsupported protocol version"));
        }
        client.has_tools = result
            .pointer("/capabilities/tools")
            .is_some_and(Value::is_object);
        client.send(
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            deadline,
        )?;
        Ok(client)
    }

    /// Lists every tool, following pagination.
    pub fn list_tools(&mut self) -> Result<Vec<Tool>, Error> {
        let mut tools = Vec::new();
        if !self.has_tools {
            return Ok(tools);
        }
        let deadline = self.deadline();
        let start = self.transport.received();
        let mut names = HashSet::new();
        let mut cursor = None;
        for _ in 0..MAX_PAGES {
            let params = cursor.map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let mut page = self.request("tools/list", params, deadline)?;
            if self.transport.received() - start > MAX_LIST_BYTES {
                return Err(Error::TooLarge);
            }
            let Some(Value::Array(definitions)) = page.get_mut("tools").map(Value::take) else {
                return Err(Error::Protocol("tool list is missing"));
            };
            if definitions.len() > MAX_TOOLS - tools.len() {
                return Err(Error::TooLarge);
            }
            for definition in definitions {
                let tool = parse_tool(definition)?;
                // Duplicates would make an approval ambiguous.
                if !names.insert(tool.name.clone()) {
                    return Err(Error::Protocol("duplicate tool name"));
                }
                tools.push(tool);
            }
            match page.get_mut("nextCursor").map(Value::take) {
                None | Some(Value::Null) => return Ok(tools),
                Some(Value::String(next)) => cursor = Some(next),
                Some(_) => return Err(Error::Protocol("cursor is not a string")),
            }
        }
        Err(Error::TooLarge)
    }

    /// Calls a tool once, only if `approve` allows this particular call.
    ///
    /// Time spent in `approve` does not count against the call's deadline.
    pub fn call_tool(
        &mut self,
        tool: &Tool,
        arguments: &Map<String, Value>,
        approve: impl FnOnce(&CallRequest<'_>) -> io::Result<Decision>,
    ) -> Result<CallOutcome, Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        // Refused before anyone is asked to approve something unsendable.
        let size = serde_json::to_vec(arguments)
            .map_err(|error| Error::Io(error.into()))?
            .len();
        if size > MAX_OUTGOING_BYTES - ENVELOPE_BYTES {
            return Err(Error::TooLarge);
        }
        let request = CallRequest {
            server: &self.server,
            tool,
            arguments,
        };
        if approve(&request).map_err(Error::Approval)? != Decision::Approve {
            return Err(Error::Denied);
        }
        let params = json!({"name": tool.name, "arguments": arguments});
        let deadline = self.deadline();
        match self.request("tools/call", params, deadline) {
            Ok(result) => parse_outcome(result),
            Err(error @ Error::Server { .. }) => Err(error),
            Err(error) => Err(Error::Unresolved(Box::new(error))),
        }
    }

    fn deadline(&self) -> Instant {
        Instant::now() + self.timeout
    }

    fn send(&mut self, message: &Value, deadline: Instant) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(message).map_err(|error| Error::Io(error.into()))?;
        if bytes.len() > MAX_OUTGOING_BYTES {
            return Err(Error::TooLarge);
        }
        bytes.push(b'\n');
        self.transport.send(&bytes, deadline)
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value, Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let result = self
            .send(&message, deadline)
            .and_then(|()| self.response(id, deadline));
        if let Err(error) = &result
            && !matches!(error, Error::Server { .. })
        {
            // A late or partial message would desynchronise the stream.
            self.broken = true;
            // The handshake must not be cancelled.
            if matches!(error, Error::Timeout) && method != "initialize" {
                let cancel = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": {"requestId": id, "reason": "timed out"},
                });
                // Best effort: the timeout is the failure worth reporting.
                let _ = self.send(&cancel, Instant::now() + CANCEL_TIMEOUT);
            }
        }
        result
    }

    /// Reads until the response to `id`, serving the server's own messages.
    fn response(&mut self, id: u64, deadline: Instant) -> Result<Value, Error> {
        for _ in 0..MAX_UNRELATED_MESSAGES {
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            let line = self.transport.receive(deadline)?;
            let Ok(Value::Object(mut message)) = serde_json::from_slice(&line) else {
                return Err(Error::Protocol("message is not a JSON object"));
            };
            if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err(Error::Protocol("message is not JSON-RPC 2.0"));
            }
            if let Some(method) = message.get("method") {
                // Notifications have no ID and need no answer.
                if let Some(request_id) = message.get("id") {
                    let reply = if method == "ping" {
                        json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
                    } else {
                        json!({
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "error": {"code": -32601, "message": "method not supported"},
                        })
                    };
                    self.send(&reply, deadline)?;
                }
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                return Err(Error::Protocol("response to an unknown request"));
            }
            if let Some(error) = message.get("error") {
                let code = error.get("code").and_then(Value::as_i64);
                let text = error.get("message").and_then(Value::as_str);
                let (Some(code), Some(text)) = (code, text) else {
                    return Err(Error::Protocol("malformed error response"));
                };
                return Err(Error::Server {
                    code,
                    message: text.chars().take(MAX_ERROR_CHARS).collect(),
                });
            }
            return message
                .remove("result")
                .ok_or(Error::Protocol("response has no result"));
        }
        Err(Error::Protocol("too many unrelated messages"))
    }
}

fn parse_tool(definition: Value) -> Result<Tool, Error> {
    let name = definition
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty() && name.len() <= MAX_NAME_BYTES)
        .ok_or(Error::Protocol("invalid tool name"))?
        .to_owned();
    if !definition.get("inputSchema").is_some_and(Value::is_object) {
        return Err(Error::Protocol("tool has no input schema"));
    }
    Ok(Tool { definition, name })
}

/// An unreadable result leaves the call's effect unknown.
fn parse_outcome(result: Value) -> Result<CallOutcome, Error> {
    let is_error = match result.get("isError") {
        None => Some(false),
        Some(flag) => flag.as_bool(),
    };
    match is_error {
        Some(is_error) if result.get("content").is_some_and(Value::is_array) => {
            Ok(CallOutcome { is_error, result })
        }
        _ => Err(Error::Unresolved(Box::new(Error::Protocol(
            "malformed tool result",
        )))),
    }
}
