//! Protocol state for one run, free of any I/O.
//!
//! App Server messages are JSON-RPC without the `jsonrpc` field, one per line.
//! Unknown notifications are ignored.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::{AgentError, AgentEvent, Usage};

const INITIALIZE_ID: u64 = 1;
const THREAD_ID: u64 = 2;
const TURN_ID: u64 = 3;
const INTERRUPT_ID: u64 = 4;
const METHOD_NOT_FOUND: i64 = -32601;

#[derive(Debug, Default)]
pub(super) struct Step {
    /// Messages to send to the server, in order.
    pub outgoing: Vec<Value>,
    pub events: Vec<AgentEvent>,
    /// Set when the turn ends.
    pub result: Option<Result<(), String>>,
}

#[derive(Debug)]
pub(super) struct Session {
    prompt: String,
    model: Option<String>,
    /// Id of the request whose response drives the next step.
    awaiting: Option<u64>,
    thread: Option<String>,
    turn: Option<String>,
    /// Agent messages whose text already arrived as deltas.
    streamed_items: HashSet<String>,
    usage: Option<Usage>,
    last_error: Option<String>,
}

impl Session {
    pub fn new(prompt: &str, model: Option<&str>) -> Self {
        Self {
            prompt: prompt.to_owned(),
            model: model.map(str::to_owned),
            awaiting: Some(INITIALIZE_ID),
            thread: None,
            turn: None,
            streamed_items: HashSet::new(),
            usage: None,
            last_error: None,
        }
    }

    /// The first message of the handshake.
    pub fn initialize(&self) -> Value {
        json!({
            "id": INITIALIZE_ID,
            "method": "initialize",
            "params": {"clientInfo": {
                "name": "rexcode",
                "title": "Rexcode",
                "version": env!("CARGO_PKG_VERSION"),
            }},
        })
    }

    /// `None` until the server has named both the thread and the turn.
    pub fn interrupt(&self) -> Option<Value> {
        Some(json!({
            "id": INTERRUPT_ID,
            "method": "turn/interrupt",
            "params": {"threadId": self.thread.as_ref()?, "turnId": self.turn.as_ref()?},
        }))
    }

    /// The latest error the server announced, for runs that end without a result.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn decode(&mut self, line: &str) -> Result<Step, AgentError> {
        let mut step = Step::default();
        if line.trim().is_empty() {
            return Ok(step);
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| AgentError::Protocol(format!("not JSON: {error}")))?;
        let id = value.get("id");
        match (value["method"].as_str(), id) {
            (Some(method), Some(id)) => step.outgoing.push(refusal(method, id)),
            (Some(method), None) => self.notification(method, &value["params"], &mut step)?,
            (None, Some(id)) => self.response(id, &value, &mut step)?,
            (None, None) => {
                return Err(AgentError::Protocol(
                    "message without a method or id".to_owned(),
                ));
            }
        }
        Ok(step)
    }

    fn response(&mut self, id: &Value, value: &Value, step: &mut Step) -> Result<(), AgentError> {
        let Some(id) = id.as_u64().filter(|id| self.awaiting == Some(*id)) else {
            return Ok(());
        };
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(AgentError::Failed(message_of(error)));
        }
        let Some(result) = value.get("result") else {
            return Err(AgentError::Protocol(
                "response without a result or error".to_owned(),
            ));
        };
        match id {
            INITIALIZE_ID => {
                step.outgoing.push(json!({"method": "initialized"}));
                let mut start = json!({
                    "id": THREAD_ID,
                    "method": "thread/start",
                    "params": {
                        "approvalPolicy": "untrusted",
                        "sandbox": "read-only",
                        "ephemeral": true,
                    },
                });
                if let Some(model) = self.model.take() {
                    start["params"]["model"] = Value::String(model);
                }
                step.outgoing.push(start);
                self.awaiting = Some(THREAD_ID);
            }
            THREAD_ID => {
                let thread = required_id(&result["thread"], "thread")?;
                step.events.push(AgentEvent::Started {
                    session_id: Some(thread.clone()),
                    model: result["model"].as_str().map(str::to_owned),
                });
                step.outgoing.push(json!({
                    "id": TURN_ID,
                    "method": "turn/start",
                    "params": {
                        "threadId": thread,
                        "input": [{"type": "text", "text": std::mem::take(&mut self.prompt)}],
                    },
                }));
                self.thread = Some(thread);
                self.awaiting = Some(TURN_ID);
            }
            _ => {
                self.turn = Some(required_id(&result["turn"], "turn")?);
                self.awaiting = None;
            }
        }
        Ok(())
    }

    fn notification(
        &mut self,
        method: &str,
        params: &Value,
        step: &mut Step,
    ) -> Result<(), AgentError> {
        // Nothing about a turn is expected before one has been requested, and
        // other threads (such as sub-agents) are not part of the reply.
        let Some(thread) = &self.thread else {
            return Ok(());
        };
        if params["threadId"].as_str().is_some_and(|id| id != thread) {
            return Ok(());
        }
        match method {
            "turn/started" => {
                if let Some(id) = params["turn"]["id"].as_str() {
                    self.turn = Some(id.to_owned());
                }
            }
            "item/agentMessage/delta" => {
                if let Some(id) = params["itemId"].as_str() {
                    self.streamed_items.insert(id.to_owned());
                }
                push_text(&params["delta"], step);
            }
            "item/completed" => {
                let item = &params["item"];
                let streamed = item["id"]
                    .as_str()
                    .is_some_and(|id| self.streamed_items.contains(id));
                if item["type"] == "agentMessage" && !streamed {
                    push_text(&item["text"], step);
                }
            }
            "thread/tokenUsage/updated" => {
                // The thread is new, so its total covers exactly this run.
                self.usage = usage(&params["tokenUsage"]["total"]);
            }
            "error" => self.last_error = Some(message_of(&params["error"])),
            "turn/completed" => self.completed(&params["turn"], step)?,
            _ => {}
        }
        Ok(())
    }

    fn completed(&mut self, turn: &Value, step: &mut Step) -> Result<(), AgentError> {
        let result = match turn["status"].as_str() {
            Some("completed") => Ok(()),
            Some("interrupted") => Err("turn interrupted".to_owned()),
            Some("failed") => Err(if turn["error"].is_null() {
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "unspecified error".to_owned())
            } else {
                message_of(&turn["error"])
            }),
            _ => {
                return Err(AgentError::Protocol(
                    "turn completed without a final status".to_owned(),
                ));
            }
        };
        step.events.extend(self.usage.take().map(AgentEvent::Usage));
        step.result = Some(result);
        Ok(())
    }
}

/// Answers a request from the server without granting anything.
fn refusal(method: &str, id: &Value) -> Value {
    let result = match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"decision": "decline"})
        }
        "execCommandApproval" | "applyPatchApproval" => json!({"decision": "denied"}),
        "item/permissions/requestApproval" => json!({"permissions": {}, "scope": "turn"}),
        "mcpServer/elicitation/request" => json!({"action": "decline"}),
        _ => {
            return json!({
                "id": id,
                "error": {"code": METHOD_NOT_FOUND, "message": "not supported by this client"},
            });
        }
    };
    json!({"id": id, "result": result})
}

fn required_id(value: &Value, what: &str) -> Result<String, AgentError> {
    value["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| AgentError::Protocol(format!("response without a {what} id")))
}

fn message_of(error: &Value) -> String {
    error["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .unwrap_or("unspecified error")
        .to_owned()
}

fn push_text(text: &Value, step: &mut Step) {
    if let Some(text) = text.as_str().filter(|text| !text.is_empty()) {
        step.events.push(AgentEvent::TextDelta(text.to_owned()));
    }
}

/// Codex counts cached tokens as part of the input; [`Usage`] keeps them apart.
fn usage(total: &Value) -> Option<Usage> {
    let cached = total["cachedInputTokens"].as_u64();
    let usage = Usage {
        input_tokens: total["inputTokens"]
            .as_u64()
            .map(|input| input.saturating_sub(cached.unwrap_or(0))),
        output_tokens: total["outputTokens"].as_u64(),
        cache_read_tokens: cached,
        cache_write_tokens: None,
        cost_micro_usd: None,
    };
    (usage != Usage::default()).then_some(usage)
}

#[test]
fn model_selection_preserves_read_only_thread_options() -> anyhow::Result<()> {
    for name in [None, Some("unit-model")] {
        let mut session = Session::new("hello", name);
        let step = session.decode(r#"{"id":1,"result":{}}"#)?;
        let params = &step.outgoing[1]["params"];
        assert_eq!(params.get("model"), name.map(Value::from).as_ref());
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(params["approvalPolicy"], "untrusted");
    }
    Ok(())
}
