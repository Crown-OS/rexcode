//! Maps Claude Code stream JSON lines to normalized events.
//!
//! Unknown message types are ignored. Any sign of an available or used tool is
//! rejected, since this adapter runs with tools disabled.

use std::collections::HashSet;

use serde_json::Value;

use crate::{AgentError, AgentEvent, Usage};

#[derive(Debug, Default)]
pub(super) struct Decoded {
    pub events: Vec<AgentEvent>,
    /// Set by the final `result` message.
    pub result: Option<Result<(), String>>,
}

#[derive(Debug, Default)]
pub(super) struct Decoder {
    current_message: Option<String>,
    /// Messages whose text already arrived as partial deltas.
    streamed_messages: HashSet<String>,
    emitted_text: bool,
}

impl Decoder {
    pub fn decode(&mut self, line: &str) -> Result<Decoded, AgentError> {
        let mut decoded = Decoded::default();
        if line.trim().is_empty() {
            return Ok(decoded);
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| AgentError::Protocol(format!("not JSON: {error}")))?;
        let Some(kind) = value["type"].as_str() else {
            return Err(AgentError::Protocol("message without a type".to_owned()));
        };
        match kind {
            "system" if value["subtype"] == "init" => self.init(&value, &mut decoded)?,
            "stream_event" => self.stream_event(&value["event"], &mut decoded)?,
            "assistant" => self.assistant(&value, &mut decoded)?,
            "result" => self.result(&value, &mut decoded),
            _ => {}
        }
        Ok(decoded)
    }

    fn init(&self, value: &Value, decoded: &mut Decoded) -> Result<(), AgentError> {
        if value["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
        {
            return Err(tools_enabled());
        }
        decoded.events.push(AgentEvent::Started {
            session_id: value["session_id"].as_str().map(str::to_owned),
            model: value["model"].as_str().map(str::to_owned),
        });
        Ok(())
    }

    fn stream_event(&mut self, event: &Value, decoded: &mut Decoded) -> Result<(), AgentError> {
        match event["type"].as_str() {
            Some("message_start") => {
                self.current_message = event["message"]["id"].as_str().map(str::to_owned);
            }
            Some("content_block_start") if is_tool_use(&event["content_block"]) => {
                return Err(tools_enabled());
            }
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                if let Some(id) = &self.current_message {
                    self.streamed_messages.insert(id.clone());
                }
                self.text(&event["delta"]["text"], decoded);
            }
            _ => {}
        }
        Ok(())
    }

    fn assistant(&mut self, value: &Value, decoded: &mut Decoded) -> Result<(), AgentError> {
        let message = &value["message"];
        let Some(blocks) = message["content"].as_array() else {
            return Ok(());
        };
        if blocks.iter().any(is_tool_use) {
            return Err(tools_enabled());
        }
        // API errors arrive as synthetic replies; `result` reports them.
        if !value["error"].is_null() {
            return Ok(());
        }
        let already_streamed = match message["id"].as_str() {
            Some(id) => self.streamed_messages.contains(id),
            None => self.emitted_text,
        };
        if !already_streamed {
            for block in blocks.iter().filter(|block| block["type"] == "text") {
                self.text(&block["text"], decoded);
            }
        }
        Ok(())
    }

    fn result(&mut self, value: &Value, decoded: &mut Decoded) {
        let succeeded = value["subtype"] == "success" && value["is_error"] != true;
        if succeeded && !self.emitted_text {
            self.text(&value["result"], decoded);
        }
        if let Some(usage) = usage(value) {
            decoded.events.push(AgentEvent::Usage(usage));
        }
        decoded.result = Some(if succeeded {
            Ok(())
        } else {
            Err(failure_message(value))
        });
    }

    fn text(&mut self, text: &Value, decoded: &mut Decoded) {
        if let Some(text) = text.as_str().filter(|text| !text.is_empty()) {
            self.emitted_text = true;
            decoded.events.push(AgentEvent::TextDelta(text.to_owned()));
        }
    }
}

fn is_tool_use(block: &Value) -> bool {
    block["type"]
        .as_str()
        .is_some_and(|kind| kind.ends_with("tool_use"))
}

fn tools_enabled() -> AgentError {
    AgentError::Protocol("provider offered or used a tool while tools are disabled".to_owned())
}

fn usage(value: &Value) -> Option<Usage> {
    let tokens = &value["usage"];
    let usage = Usage {
        input_tokens: tokens["input_tokens"].as_u64(),
        output_tokens: tokens["output_tokens"].as_u64(),
        cache_read_tokens: tokens["cache_read_input_tokens"].as_u64(),
        cache_write_tokens: tokens["cache_creation_input_tokens"].as_u64(),
        cost_micro_usd: value["total_cost_usd"]
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
            .map(|cost| (cost * 1_000_000.0).round() as u64),
    };
    (usage != Usage::default()).then_some(usage)
}

fn failure_message(value: &Value) -> String {
    if let Some(text) = value["result"].as_str().filter(|text| !text.is_empty()) {
        return text.to_owned();
    }
    let errors: Vec<&str> = value["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if errors.is_empty() {
        value["subtype"]
            .as_str()
            .unwrap_or("unspecified error")
            .to_owned()
    } else {
        errors.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(lines: &[&str]) -> Result<Decoded, AgentError> {
        let mut decoder = Decoder::default();
        let mut total = Decoded::default();
        for line in lines {
            let decoded = decoder.decode(line)?;
            total.events.extend(decoded.events);
            total.result = decoded.result.or(total.result);
        }
        Ok(total)
    }

    fn delta(text: &str) -> AgentEvent {
        AgentEvent::TextDelta(text.to_owned())
    }

    #[test]
    fn partial_text_is_not_repeated() -> anyhow::Result<()> {
        let decoded = decode_all(&[
            r#"{"type":"system","subtype":"init","session_id":"s","model":"m","tools":[]}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"a"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hidden"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"lo"}}}"#,
            r#"{"type":"assistant","message":{"id":"a","content":[{"type":"text","text":"Hello"}]}}"#,
            r#"{"type":"rate_limit_event"}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello","total_cost_usd":0.0025,"usage":{"input_tokens":3,"output_tokens":0}}"#,
        ])?;

        assert_eq!(
            decoded.events,
            vec![
                AgentEvent::Started {
                    session_id: Some("s".to_owned()),
                    model: Some("m".to_owned()),
                },
                delta("Hel"),
                delta("lo"),
                AgentEvent::Usage(Usage {
                    input_tokens: Some(3),
                    output_tokens: Some(0),
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    cost_micro_usd: Some(2500),
                }),
            ]
        );
        assert_eq!(decoded.result, Some(Ok(())));
        Ok(())
    }

    #[test]
    fn complete_messages_work_without_partial_events() -> anyhow::Result<()> {
        let decoded = decode_all(&[
            r#"{"type":"assistant","message":{"id":"a","content":[{"type":"text","text":"Hi"}]}}"#,
            r#"{"type":"result","subtype":"success","result":"Hi"}"#,
        ])?;
        assert_eq!(decoded.events, vec![delta("Hi")]);
        Ok(())
    }

    #[test]
    fn result_text_is_a_fallback() -> anyhow::Result<()> {
        let decoded = decode_all(&[r#"{"type":"result","subtype":"success","result":"Only"}"#])?;
        assert_eq!(decoded.events, vec![delta("Only")]);
        Ok(())
    }

    #[test]
    fn error_results_fail_without_streaming_the_error() -> anyhow::Result<()> {
        let decoded = decode_all(&[
            r#"{"type":"assistant","error":"authentication_failed","message":{"id":"a","content":[{"type":"text","text":"Please log in"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Please log in"}"#,
        ])?;
        assert!(decoded.events.is_empty());
        assert_eq!(decoded.result, Some(Err("Please log in".to_owned())));

        let decoded = decode_all(&[
            r#"{"type":"result","subtype":"error_during_execution","errors":["a","b"]}"#,
        ])?;
        assert_eq!(decoded.result, Some(Err("a; b".to_owned())));
        Ok(())
    }

    #[test]
    fn tools_and_malformed_output_are_rejected() {
        for line in [
            r#"{"type":"system","subtype":"init","tools":["Bash"]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"server_tool_use"}}}"#,
            r#"{"no_type":true}"#,
            "not json",
        ] {
            assert!(
                matches!(decode_all(&[line]), Err(AgentError::Protocol(_))),
                "accepted {line}"
            );
        }
    }
}
