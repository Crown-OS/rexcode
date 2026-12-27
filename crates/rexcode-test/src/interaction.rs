//! Focus and recorded interaction outcomes.

use crate::{Finding, FindingKind, Metadata};

pub(crate) fn compare_interactions(
    reference: &Metadata,
    candidate: &Metadata,
    findings: &mut Vec<Finding>,
) {
    if reference.focused != candidate.focused {
        findings.push(Finding::new(
            FindingKind::Focus,
            format!(
                "expected {:?}, found {:?}",
                reference.focused, candidate.focused
            ),
        ));
    }
    if reference.focus_order != candidate.focus_order {
        findings.push(Finding::new(
            FindingKind::FocusOrder,
            format!(
                "expected {:?}, found {:?}",
                reference.focus_order, candidate.focus_order
            ),
        ));
    }
    if reference.interactions.len() != candidate.interactions.len() {
        findings.push(Finding::new(
            FindingKind::StepCount,
            format!(
                "expected {} steps, found {}",
                reference.interactions.len(),
                candidate.interactions.len()
            ),
        ));
    }
    for (expected, actual) in reference.interactions.iter().zip(&candidate.interactions) {
        let name = expected.name.as_str();
        if (&expected.name, &expected.input, &expected.target)
            != (&actual.name, &actual.input, &actual.target)
        {
            findings.push(Finding::about(
                FindingKind::StepInput,
                name,
                format!(
                    "expected {} on {:?}, found {} ({}) on {:?}",
                    expected.input, expected.target, actual.input, actual.name, actual.target
                ),
            ));
        }
        if expected.focused != actual.focused {
            findings.push(Finding::about(
                FindingKind::StepFocus,
                name,
                format!(
                    "expected {:?}, found {:?}",
                    expected.focused, actual.focused
                ),
            ));
        }
        if expected.effects != actual.effects {
            findings.push(Finding::about(
                FindingKind::StepEffects,
                name,
                format!(
                    "expected {:?}, found {:?}",
                    expected.effects, actual.effects
                ),
            ));
        }
    }
}
