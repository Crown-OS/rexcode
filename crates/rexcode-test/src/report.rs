use serde::Serialize;

use crate::Similarity;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Reference,
    Candidate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    VisualDifference,
    RegionalDifference,
    ImageDimensions,
    CaptureSize,
    Scale,
    Viewport,
    MissingNode,
    UnexpectedNode,
    Role,
    Label,
    Value,
    Parent,
    States,
    Actions,
    Geometry,
    Clipped,
    Focus,
    FocusOrder,
    StepCount,
    StepInput,
    StepFocus,
    StepEffects,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: FindingKind,
    /// Node identifier or interaction step name, when the finding concerns one.
    pub subject: Option<String>,
    pub detail: String,
}

impl Finding {
    pub(crate) fn new(kind: FindingKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            subject: None,
            detail: detail.into(),
        }
    }

    pub(crate) fn about(kind: FindingKind, subject: &str, detail: impl Into<String>) -> Self {
        Self {
            subject: Some(subject.to_owned()),
            ..Self::new(kind, detail)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub passed: bool,
    /// Absent when the image dimensions differ.
    pub similarity: Option<Similarity>,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn has(&self, kind: FindingKind) -> bool {
        self.findings.iter().any(|finding| finding.kind == kind)
    }
}
