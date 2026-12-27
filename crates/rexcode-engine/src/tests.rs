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
