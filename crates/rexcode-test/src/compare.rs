use crate::{
    CompareError, Finding, FindingKind, Metadata, Report, RgbaImage, Side,
    interaction::compare_interactions, semantics::compare_nodes, structural_similarity,
};

/// Acceptance limits; the defaults follow `plans/parity/README.md`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thresholds {
    pub min_similarity: f64,
    /// Optional limit for the least similar tile. Off by default.
    pub min_region_similarity: Option<f64>,
    /// Logical pixels per element edge.
    pub geometry_tolerance: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            min_similarity: 0.99,
            min_region_similarity: None,
            geometry_tolerance: 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Capture<'a> {
    pub image: &'a RgbaImage,
    pub metadata: &'a Metadata,
}

pub fn compare(
    reference: Capture<'_>,
    candidate: Capture<'_>,
    thresholds: Thresholds,
) -> Result<Report, CompareError> {
    reference.metadata.validate()?;
    candidate.metadata.validate()?;
    let mut findings = Vec::new();

    check_capture_size(reference, Side::Reference, &mut findings);
    check_capture_size(candidate, Side::Candidate, &mut findings);
    let (expected, actual) = (reference.metadata, candidate.metadata);
    if expected.scale != actual.scale {
        findings.push(Finding::new(
            FindingKind::Scale,
            format!("expected {}, found {}", expected.scale, actual.scale),
        ));
    }
    if expected.viewport != actual.viewport {
        findings.push(Finding::new(
            FindingKind::Viewport,
            format!(
                "expected {:?}, found {:?}",
                expected.viewport, actual.viewport
            ),
        ));
    }

    let similarity = structural_similarity(reference.image, candidate.image);
    match similarity {
        None => findings.push(Finding::new(
            FindingKind::ImageDimensions,
            format!(
                "expected {}x{}, found {}x{}",
                reference.image.width(),
                reference.image.height(),
                candidate.image.width(),
                candidate.image.height()
            ),
        )),
        Some(measured) => {
            if measured.score < thresholds.min_similarity {
                findings.push(Finding::new(
                    FindingKind::VisualDifference,
                    format!(
                        "similarity {:.5} is below {}",
                        measured.score, thresholds.min_similarity
                    ),
                ));
            }
            if let Some(limit) = thresholds.min_region_similarity
                && measured.worst_region.score < limit
            {
                findings.push(Finding::new(
                    FindingKind::RegionalDifference,
                    format!(
                        "region similarity {:.5} is below {limit}",
                        measured.worst_region.score
                    ),
                ));
            }
        }
    }

    compare_nodes(
        expected,
        actual,
        thresholds.geometry_tolerance,
        &mut findings,
    );
    compare_interactions(expected, actual, &mut findings);

    Ok(Report {
        passed: findings.is_empty(),
        similarity,
        findings,
    })
}

/// The image must be the viewport rendered at the declared scale.
fn check_capture_size(capture: Capture<'_>, side: Side, findings: &mut Vec<Finding>) {
    let metadata = capture.metadata;
    let width = (metadata.viewport.width * metadata.scale).round();
    let height = (metadata.viewport.height * metadata.scale).round();
    if f64::from(capture.image.width()) != width || f64::from(capture.image.height()) != height {
        findings.push(Finding::new(
            FindingKind::CaptureSize,
            format!(
                "{side:?} image is {}x{}, metadata implies {width}x{height}",
                capture.image.width(),
                capture.image.height()
            ),
        ));
    }
}
