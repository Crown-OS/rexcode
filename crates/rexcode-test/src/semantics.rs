//! Control presence, attributes, geometry and clipping.

use std::{collections::BTreeMap, fmt::Debug};

use crate::{Finding, FindingKind, Metadata, Node};

/// Rounding allowance for clipping, deliberately tighter than geometry tolerance.
const CLIP_SLACK: f64 = 0.5;
const EDGE_NAMES: [&str; 4] = ["left", "top", "right", "bottom"];

pub(crate) fn compare_nodes(
    reference: &Metadata,
    candidate: &Metadata,
    geometry_tolerance: f64,
    findings: &mut Vec<Finding>,
) {
    let mut remaining: BTreeMap<&str, &Node> = candidate
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();

    for expected in &reference.nodes {
        let Some(actual) = remaining.remove(expected.id.as_str()) else {
            findings.push(Finding::about(
                FindingKind::MissingNode,
                &expected.id,
                format!("{} is missing", expected.role),
            ));
            continue;
        };
        let id = expected.id.as_str();
        check_equal(
            findings,
            FindingKind::Role,
            id,
            &expected.role,
            &actual.role,
        );
        check_equal(
            findings,
            FindingKind::Label,
            id,
            &expected.label,
            &actual.label,
        );
        check_equal(
            findings,
            FindingKind::Value,
            id,
            &expected.value,
            &actual.value,
        );
        check_equal(
            findings,
            FindingKind::Parent,
            id,
            &expected.parent,
            &actual.parent,
        );
        check_equal(
            findings,
            FindingKind::States,
            id,
            &expected.states,
            &actual.states,
        );
        check_equal(
            findings,
            FindingKind::Actions,
            id,
            &expected.actions,
            &actual.actions,
        );
        check_geometry(findings, expected, actual, geometry_tolerance);
        check_clipping(findings, (reference, expected), (candidate, actual));
    }

    for extra in remaining.values() {
        findings.push(Finding::about(
            FindingKind::UnexpectedNode,
            &extra.id,
            format!("{} is not in the reference", extra.role),
        ));
    }
}

fn check_equal<T: PartialEq + Debug>(
    findings: &mut Vec<Finding>,
    kind: FindingKind,
    id: &str,
    expected: &T,
    actual: &T,
) {
    if expected != actual {
        findings.push(Finding::about(
            kind,
            id,
            format!("expected {expected:?}, found {actual:?}"),
        ));
    }
}

fn check_geometry(findings: &mut Vec<Finding>, expected: &Node, actual: &Node, tolerance: f64) {
    let edges = expected
        .bounds
        .edges()
        .into_iter()
        .zip(actual.bounds.edges());
    let moved: Vec<String> = EDGE_NAMES
        .iter()
        .zip(edges)
        .filter(|(_, (before, after))| (after - before).abs() > tolerance)
        .map(|(name, (before, after))| format!("{name} by {:+.2}", after - before))
        .collect();
    if !moved.is_empty() {
        findings.push(Finding::about(
            FindingKind::Geometry,
            &expected.id,
            format!("edges moved: {}", moved.join(", ")),
        ));
    }
}

/// How far the node extends past its visible area on each edge.
fn hidden_extent(metadata: &Metadata, node: &Node) -> [f64; 4] {
    let mut visible = [0.0, 0.0, metadata.viewport.width, metadata.viewport.height];
    if let Some(clip) = node.clip {
        let [left, top, right, bottom] = clip.edges();
        visible = [
            visible[0].max(left),
            visible[1].max(top),
            visible[2].min(right),
            visible[3].min(bottom),
        ];
    }
    let [left, top, right, bottom] = node.bounds.edges();
    [
        (visible[0] - left).max(0.0),
        (visible[1] - top).max(0.0),
        (right - visible[2]).max(0.0),
        (bottom - visible[3]).max(0.0),
    ]
}

/// Reports only clipping that the reference does not also have, such as a row
/// partly scrolled out of a list.
fn check_clipping(
    findings: &mut Vec<Finding>,
    (reference, expected): (&Metadata, &Node),
    (candidate, actual): (&Metadata, &Node),
) {
    let before = hidden_extent(reference, expected);
    let after = hidden_extent(candidate, actual);
    let mut clipped: Vec<String> = EDGE_NAMES
        .iter()
        .zip(before.into_iter().zip(after))
        .filter(|(_, (before, after))| after - before > CLIP_SLACK)
        .map(|(name, (_, after))| format!("{after:.2} hidden at {name}"))
        .collect();
    if actual.text_truncated && !expected.text_truncated {
        clipped.push("text truncated".into());
    }
    if !clipped.is_empty() {
        findings.push(Finding::about(
            FindingKind::Clipped,
            &expected.id,
            clipped.join(", "),
        ));
    }
}
