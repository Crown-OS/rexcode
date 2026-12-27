use crate::support::{TestResult, compare_metadata, metadata};
use rexcode_test::{FindingKind, Rect};

#[test]
fn identical_captures_pass() -> TestResult {
    let report = compare_metadata(&metadata()?)?;
    assert!(report.passed, "{:?}", report.findings);
    Ok(())
}

#[test]
fn shifted_control_is_detected_beyond_two_logical_pixels() -> TestResult {
    let mut candidate = metadata()?;
    candidate.nodes[1].bounds.x += 2.0;
    assert!(compare_metadata(&candidate)?.passed);

    candidate.nodes[1].bounds.x += 0.5;
    let report = compare_metadata(&candidate)?;
    assert!(!report.passed);
    assert!(report.has(FindingKind::Geometry));
    assert_eq!(report.findings[0].subject.as_deref(), Some("send"));
    Ok(())
}

#[test]
fn missing_and_unexpected_controls_fail() -> TestResult {
    let mut candidate = metadata()?;
    candidate.nodes[1].id = "submit".into();
    candidate.focus_order[1] = "submit".into();
    let report = compare_metadata(&candidate)?;
    assert!(report.has(FindingKind::MissingNode));
    assert!(report.has(FindingKind::UnexpectedNode));
    Ok(())
}

#[test]
fn clipping_by_ancestor_and_text_truncation_fail() -> TestResult {
    let mut candidate = metadata()?;
    candidate.nodes[1].clip = Some(Rect {
        x: 120.0,
        y: 70.0,
        width: 59.0,
        height: 30.0,
    });
    assert!(compare_metadata(&candidate)?.has(FindingKind::Clipped));

    let mut candidate = metadata()?;
    candidate.nodes[1].text_truncated = true;
    assert!(compare_metadata(&candidate)?.has(FindingKind::Clipped));
    Ok(())
}

#[test]
fn clipping_by_viewport_fails_even_within_geometry_tolerance() -> TestResult {
    let mut candidate = metadata()?;
    candidate.nodes[1].bounds.width = 82.0;
    let report = compare_metadata(&candidate)?;
    assert!(report.has(FindingKind::Clipped));
    Ok(())
}

#[test]
fn changed_state_label_and_action_fail() -> TestResult {
    let mut candidate = metadata()?;
    candidate.nodes[1].states.clear();
    candidate.nodes[1].label = "Stop".into();
    candidate.nodes[1].actions.clear();
    let report = compare_metadata(&candidate)?;
    assert!(report.has(FindingKind::States));
    assert!(report.has(FindingKind::Label));
    assert!(report.has(FindingKind::Actions));
    Ok(())
}

#[test]
fn broken_focus_and_focus_order_fail() -> TestResult {
    let mut candidate = metadata()?;
    candidate.focused = None;
    candidate.focus_order.reverse();
    let report = compare_metadata(&candidate)?;
    assert!(report.has(FindingKind::Focus));
    assert!(report.has(FindingKind::FocusOrder));
    Ok(())
}

#[test]
fn incorrect_interaction_outcomes_fail() -> TestResult {
    let mut candidate = metadata()?;
    candidate.interactions[0].focused = Some("composer".into());
    candidate.interactions[1].effects.clear();
    let report = compare_metadata(&candidate)?;
    assert!(report.has(FindingKind::StepFocus));
    assert!(report.has(FindingKind::StepEffects));

    let mut candidate = metadata()?;
    candidate.interactions[0].input = "pointer:click".into();
    assert!(compare_metadata(&candidate)?.has(FindingKind::StepInput));

    candidate.interactions.pop();
    assert!(compare_metadata(&candidate)?.has(FindingKind::StepCount));
    Ok(())
}

#[test]
fn invalid_metadata_is_rejected() -> TestResult {
    let mut duplicate = metadata()?;
    duplicate.nodes[1].id = "composer".into();
    assert!(duplicate.validate().is_err());

    let mut dangling = metadata()?;
    dangling.focused = Some("absent".into());
    assert!(dangling.validate().is_err());

    let mut unscaled = metadata()?;
    unscaled.scale = 0.0;
    assert!(unscaled.validate().is_err());

    let misspelt = crate::support::METADATA.replace("\"actions\"", "\"action\"");
    assert!(serde_json::from_str::<rexcode_test::Metadata>(&misspelt).is_err());
    Ok(())
}
