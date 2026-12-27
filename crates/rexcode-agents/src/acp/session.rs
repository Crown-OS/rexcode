//! The client side of one ACP conversation: `initialize`, `session/new`, then
//! one `session/prompt` turn.

use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::process::{Agent, Received};
use crate::{AgentError, AgentEvent, EventSink, RunControl};

const PROTOCOL_VERSION: u64 = 1;
const INITIALIZE_ID: u64 = 1;
const NEW_SESSION_ID: u64 = 2;
const PROMPT_ID: u64 = 3;
const METHOD_NOT_FOUND: i64 = -32601;
/// How long a stopped turn has to acknowledge `session/cancel`.
const CANCEL_GRACE: Duration = Duration::from_millis(500);
const EXIT_GRACE: Duration = Duration::from_secs(2);

pub(super) fn run(
    command: Command,
    cwd: &str,
    prompt: &str,
    control: &RunControl,
    sink: &mut EventSink<'_>,
) -> Result<(), AgentError> {
    let deadline = control.deadline();
    control.check(deadline)?;
    let mut session = Session {
        agent: Agent::spawn(command)?,
        control,
        deadline,
        id: None,
        prompting: false,
        cancelling: false,
    };
    let outcome = session.converse(cwd, prompt, sink);
    match &outcome {
        Ok(()) => session.agent.finish(EXIT_GRACE, control, deadline),
        Err(AgentError::Cancelled | AgentError::TimedOut | AgentError::Sink(_)) => {
            session.cancel();
        }
        Err(_) => {}
    }
    outcome
}

struct Session<'a> {
    agent: Agent,
    control: &'a RunControl,
    deadline: Option<Instant>,
    id: Option<String>,
    /// A prompt has been sent and not yet answered.
    prompting: bool,
    cancelling: bool,
}

impl Session<'_> {
    fn converse(
        &mut self,
        cwd: &str,
        prompt: &str,
        sink: &mut EventSink<'_>,
    ) -> Result<(), AgentError> {
        let initialized = self.call(
            INITIALIZE_ID,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
            }),
            sink,
        )?;
        if initialized["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
            return Err(protocol("unsupported protocol version"));
        }

        let created = self.call(
            NEW_SESSION_ID,
            "session/new",
            json!({ "cwd": cwd, "mcpServers": [] }),
            sink,
        )?;
        let Some(id) = created["sessionId"].as_str().filter(|id| !id.is_empty()) else {
            return Err(protocol("session/new returned no session id"));
        };
        let id = id.to_owned();
        self.id = Some(id.clone());
        sink(AgentEvent::Started {
            session_id: Some(id.clone()),
            model: None,
        })
        .map_err(AgentError::Sink)?;

        let finished = self.call(
            PROMPT_ID,
            "session/prompt",
            json!({ "sessionId": id, "prompt": [{ "type": "text", "text": prompt }] }),
            sink,
        )?;
        self.prompting = false;
        match finished["stopReason"].as_str() {
            Some("end_turn") => Ok(()),
            Some(reason) => Err(AgentError::Failed(format!(
                "turn stopped before completion: {reason}"
            ))),
            None => Err(protocol("session/prompt returned no stop reason")),
        }
    }

    /// Sends a request and serves the agent until its response arrives.
    fn call(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        sink: &mut EventSink<'_>,
    ) -> Result<Value, AgentError> {
        self.control.check(self.deadline)?;
        self.agent
            .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        self.prompting = id == PROMPT_ID;
        loop {
            self.control.check(self.deadline)?;
            match self.agent.receive()? {
                Received::Idle => {}
                Received::Closed => {
                    return Err(self.agent.exit_error(self.control, self.deadline));
                }
                Received::Line(line) => {
                    if let Some(result) = self.handle(&line, id, sink)? {
                        return Ok(result);
                    }
                }
            }
        }
    }

    /// Returns the result when `line` answers the request `expected`.
    fn handle(
        &mut self,
        line: &str,
        expected: u64,
        sink: &mut EventSink<'_>,
    ) -> Result<Option<Value>, AgentError> {
        if line.trim().is_empty() {
            return Ok(None);
        }
        let mut message: Value =
            serde_json::from_str(line).map_err(|_| protocol("line is not JSON"))?;
        if let Some(method) = message["method"].as_str() {
            match message.get("id") {
                Some(id) => self.answer(method, id, &message["params"])?,
                None if method == "session/update" => self.update(&message["params"], sink)?,
                None => {}
            }
            return Ok(None);
        }
        if let Some(error) = message.get("error") {
            let text = error["message"].as_str().unwrap_or("unspecified error");
            return Err(AgentError::Failed(text.to_owned()));
        }
        if message["id"].as_u64() != Some(expected) {
            return Err(protocol("response to an unknown request"));
        }
        match message.get_mut("result") {
            Some(result) => Ok(Some(result.take())),
            None => Err(protocol("response has no result")),
        }
    }

    /// Replies to a request from the agent. Nothing is ever granted.
    fn answer(&self, method: &str, id: &Value, params: &Value) -> Result<(), AgentError> {
        let reply = if method == "session/request_permission" {
            let rejection = params["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|_| !self.cancelling)
                .find(|option| option["kind"] == "reject_once")
                .and_then(|option| option["optionId"].as_str());
            // Without a one-time rejection on offer, `cancelled` also denies.
            let outcome = match rejection {
                Some(option) => json!({ "outcome": "selected", "optionId": option }),
                None => json!({ "outcome": "cancelled" }),
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": METHOD_NOT_FOUND, "message": "method not supported" },
            })
        };
        self.agent.send(&reply)
    }

    fn update(&self, params: &Value, sink: &mut EventSink<'_>) -> Result<(), AgentError> {
        let update = &params["update"];
        if !self.prompting
            || self.cancelling
            || params["sessionId"].as_str() != self.id.as_deref()
            || update["sessionUpdate"] != "agent_message_chunk"
            || update["content"]["type"] != "text"
        {
            return Ok(());
        }
        let Some(text) = update["content"]["text"].as_str() else {
            return Err(protocol("text content has no text"));
        };
        sink(AgentEvent::TextDelta(text.to_owned())).map_err(AgentError::Sink)
    }

    /// Asks the agent to stop the turn and briefly waits for it to do so. The
    /// run already has its outcome, so failures here are not reported.
    fn cancel(&mut self) {
        let Some(id) = self.id.as_ref().filter(|_| self.prompting) else {
            return;
        };
        let notification =
            json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": id } });
        if self.agent.send(&notification).is_err() {
            return;
        }
        self.cancelling = true;
        let limit = Instant::now() + CANCEL_GRACE;
        while Instant::now() < limit {
            match self.agent.receive() {
                Ok(Received::Idle) => {}
                Ok(Received::Line(line)) => {
                    // Updates are dropped while cancelling, so no event is sent.
                    match self.handle(&line, PROMPT_ID, &mut |_| Ok(())) {
                        Ok(None) => {}
                        Ok(Some(_)) | Err(_) => return,
                    }
                }
                Ok(Received::Closed) | Err(_) => return,
            }
        }
    }
}

fn protocol(message: &str) -> AgentError {
    AgentError::Protocol(message.to_owned())
}
