use super::{Active, Database, database};
use anyhow::Result;
use rexcode_agents::{
    AgentError, AgentEvent, ClaudeProvider, MockProvider, PromptRequest, Provider, RunControl,
};
use rexcode_protocol::{CommandId, ConversationId, Event, Failure, Outcome};

pub(super) fn start(
    store: Database,
    conversation: ConversationId,
    id: CommandId,
    provider: String,
    model: Option<String>,
    message_id: rexcode_protocol::MessageId,
    text: String,
) -> Result<Active> {
    let control = RunControl::default();
    let cancel = control.cancel.clone();
    let worker = std::thread::Builder::new()
        .name(format!("turn-{id}"))
        .spawn(move || {
            let mut request = PromptRequest::new(text);
            if provider == "claude" {
                request.working_dir = Some(
                    match database(&store)?.session_directory(conversation, &provider)? {
                        Some(path) => path,
                        None => std::env::current_dir()?,
                    },
                );
            }
            let agent: Box<dyn Provider> = match provider.as_str() {
                "claude" => {
                    let agent = database(&store)?
                        .session(conversation, &provider)?
                        .map(ClaudeProvider::resume)
                        .unwrap_or_default();
                    Box::new(match model {
                        Some(model) => agent.with_model(model)?,
                        None => agent,
                    })
                }
                "acp" => Box::new(rexcode_agents::AcpProvider::default()),
                "codex" => {
                    let agent = rexcode_agents::CodexProvider::default();
                    Box::new(match model {
                        Some(model) => agent.with_model(model)?,
                        None => agent,
                    })
                }
                _ => Box::new(MockProvider::default()),
            };
            let result = agent.run(&request, &control, &mut |event| {
                if let AgentEvent::Started {
                    session_id: Some(ref session),
                    ..
                } = event
                    && let Some(directory) = request.working_dir.as_deref()
                {
                    database(&store)?.remember_session(
                        conversation,
                        &provider,
                        session,
                        directory,
                    )?;
                } else if let AgentEvent::TextDelta(text) = event {
                    database(&store)?.append(
                        conversation,
                        Event::AssistantDelta {
                            message_id,
                            command_id: id,
                            text,
                        },
                    )?;
                }
                Ok(())
            });
            let outcome = match result {
                Ok(()) => Outcome::Succeeded,
                Err(AgentError::Cancelled) => Outcome::Cancelled,
                Err(AgentError::TimedOut | AgentError::Sink(_) | AgentError::Protocol(_)) => {
                    Outcome::Unresolved {
                        reason: "provider result could not be confirmed".into(),
                    }
                }
                Err(error) => Outcome::Failed(Failure {
                    code: "provider".into(),
                    message: error.to_string(),
                }),
            };
            database(&store)?.append(
                conversation,
                Event::OutcomeRecorded {
                    command_id: id,
                    outcome,
                },
            )?;
            Ok(())
        })?;
    Ok(Active { id, cancel, worker })
}
