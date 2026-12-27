use std::time::Duration;

use rexcode_agents::{
    AgentError, AgentEvent, CancelToken, MockEnding, MockProvider, PromptRequest, Provider,
    RunControl, Usage, run,
};

fn collect(
    provider: &MockProvider,
    control: &RunControl,
) -> (Vec<AgentEvent>, Result<(), AgentError>) {
    let mut events = Vec::new();
    let outcome = provider.run(&PromptRequest::new("two words"), control, &mut |event| {
        events.push(event);
        Ok(())
    });
    (events, outcome)
}

#[test]
fn public_run_streams_a_deterministic_reply() -> anyhow::Result<()> {
    let mut first = Vec::new();
    run("mock", "héllo 世界", |text| {
        first.push(text.to_owned());
        Ok(())
    })?;
    let mut second = Vec::new();
    run("mock", "héllo 世界", |text| {
        second.push(text.to_owned());
        Ok(())
    })?;

    assert_eq!(first, second);
    assert!(first.len() > 1);
    assert_eq!(first.concat(), "Mock reply: héllo 世界");
    Ok(())
}

#[test]
fn public_run_rejects_bad_input() {
    for (provider, prompt) in [("other", "hello"), ("mock", "  "), ("claude", "")] {
        assert!(run(provider, prompt, |_| Ok(())).is_err());
    }
}

#[test]
fn public_run_returns_the_receiver_error_unchanged() {
    let mut calls = 0;
    let outcome = run("mock", "hello", |_| {
        calls += 1;
        Err(anyhow::anyhow!("window closed"))
    });
    assert_eq!(calls, 1);
    assert!(outcome.is_err_and(|error| error.to_string() == "window closed"));
}

#[test]
fn usage_follows_the_reply() {
    let (events, outcome) = collect(&MockProvider::default(), &RunControl::default());
    assert!(outcome.is_ok());
    assert_eq!(
        events.last(),
        Some(&AgentEvent::Usage(Usage {
            input_tokens: Some(2),
            output_tokens: Some(4),
            ..Usage::default()
        }))
    );
}

#[test]
fn scripted_failure_keeps_partial_text_and_usage() {
    let provider = MockProvider {
        chunks: Some(vec!["partial".to_owned()]),
        ending: MockEnding::Fail("rate limited".to_owned()),
    };
    let (events, outcome) = collect(&provider, &RunControl::default());
    assert!(matches!(outcome, Err(AgentError::Failed(message)) if message == "rate limited"));
    assert!(events.contains(&AgentEvent::TextDelta("partial".to_owned())));
    assert!(matches!(events.last(), Some(AgentEvent::Usage(_))));
}

#[test]
fn cancel_during_a_reply_stops_further_events() {
    let control = RunControl::default();
    let cancel: CancelToken = control.cancel.clone();
    let mut deltas = 0;
    let outcome = MockProvider::default().run(
        &PromptRequest::new("one two three"),
        &control,
        &mut |event| {
            if matches!(event, AgentEvent::TextDelta(_)) {
                deltas += 1;
                cancel.cancel();
            }
            Ok(())
        },
    );
    assert!(matches!(outcome, Err(AgentError::Cancelled)));
    assert_eq!(deltas, 1);
}

#[test]
fn silent_run_times_out() {
    let provider = MockProvider {
        ending: MockEnding::Hang,
        ..MockProvider::default()
    };
    let control = RunControl {
        timeout: Duration::from_millis(30),
        ..RunControl::default()
    };
    let (_, outcome) = collect(&provider, &control);
    assert!(matches!(outcome, Err(AgentError::TimedOut)));
}
