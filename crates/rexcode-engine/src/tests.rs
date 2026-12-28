use super::*;

#[test]
fn worker_failure_is_recovered_on_its_own_conversation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut engine = Engine::open(dir.path().join("db"), "mock")?;
    let id = "00000000000000000000000000000001".parse()?;
    let conversation = "00000000000000000000000000000002".parse()?;
    let request = CommandEnvelope {
        version: PROTOCOL_VERSION,
        id,
        conversation,
        command: Command::CreateConversation {
            title: "test".into(),
        },
    };
    database(&engine.store)?.submit(request.clone())?;
    let worker = std::thread::spawn(|| anyhow::bail!("write failed"));
    while !worker.is_finished() {
        std::thread::yield_now();
    }
    engine.active.insert(
        conversation,
        Active {
            id,
            cancel: Default::default(),
            worker,
        },
    );
    let other = "00000000000000000000000000000003".parse()?;
    let result = engine.handle(Request::Subscribe {
        version: PROTOCOL_VERSION,
        conversation: other,
        after: Sequence::START,
    })?;
    assert_eq!(result, Response::Replay(Replay::Events(Vec::new())));
    for _ in 0..2 {
        assert!(matches!(
            engine.handle(Request::Submit(request.clone()))?,
            Response::Submitted(Submission::Duplicate(CommandRecord {
                outcome: Some(Outcome::Unresolved { .. }),
                ..
            }))
        ));
    }
    Ok(())
}

#[test]
fn bound_chat_survives_compaction_and_rejects_another_provider() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let mut engine = Engine::open(&path, "claude")?;
    let conversation = "00000000000000000000000000000001".parse()?;
    let binding = ModelBinding {
        provider: "claude".into(),
        model: Some("sonnet".into()),
    };
    let request = Request::Submit(CommandEnvelope {
        version: PROTOCOL_VERSION,
        conversation,
        id: "00000000000000000000000000000002".parse()?,
        command: Command::CreateBoundConversation {
            title: "Example".into(),
            binding: binding.clone(),
        },
    });
    assert!(matches!(
        engine.handle(request.clone())?,
        Response::Submitted(Submission::Accepted(_))
    ));
    database(&engine.store)?.compact(conversation)?;
    drop(engine);
    let mut other = Engine::open(path, "mock")?;
    assert!(matches!(
        other.handle(request)?,
        Response::Submitted(Submission::Duplicate(CommandRecord {
            outcome: Some(Outcome::Succeeded),
            ..
        }))
    ));
    let send = Request::Submit(CommandEnvelope {
        version: PROTOCOL_VERSION,
        conversation,
        id: "00000000000000000000000000000003".parse()?,
        command: Command::SendMessage {
            message_id: "00000000000000000000000000000004".parse()?,
            text: "private".into(),
        },
    });
    other.handle(send.clone())?;
    assert!(matches!(
        other.handle(send)?,
        Response::Submitted(Submission::Duplicate(CommandRecord {
            outcome: Some(Outcome::Failed(_)),
            ..
        }))
    ));
    assert!(other.active.is_empty());
    database(&other.store)?.inspect(conversation, |state| {
        assert_eq!(state.binding(), Some(&binding));
        assert!(state.messages().is_empty());
    })?;
    Ok(())
}

#[test]
fn invalid_binding_never_creates_a_chat() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut engine = Engine::open(dir.path().join("db"), "codex")?;
    let conversation = "00000000000000000000000000000001".parse()?;
    for (provider, model, id) in [
        ("claude", "sonnet", "00000000000000000000000000000002"),
        ("codex", "--help", "00000000000000000000000000000003"),
    ] {
        let request = Request::Submit(CommandEnvelope {
            version: PROTOCOL_VERSION,
            conversation,
            id: id.parse()?,
            command: Command::CreateBoundConversation {
                title: "bad".into(),
                binding: ModelBinding {
                    provider: provider.into(),
                    model: Some(model.into()),
                },
            },
        });
        engine.handle(request.clone())?;
        assert!(matches!(
            engine.handle(request)?,
            Response::Submitted(Submission::Duplicate(CommandRecord {
                outcome: Some(Outcome::Failed(_)),
                ..
            }))
        ));
        database(&engine.store)?.inspect(conversation, |state| assert!(state.title().is_none()))?;
    }
    Ok(())
}
