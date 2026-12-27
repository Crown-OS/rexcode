use std::{collections::BTreeSet, fs, path::Path};

use serde::Deserialize;

use crate::CompareError;

const SUPPORTED_VERSION: u32 = 1;

/// Semantic description of one capture. All geometry is in logical pixels.
///
/// Unknown fields are rejected so that a misspelt key cannot silently disable a
/// check.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub version: u32,
    pub viewport: Viewport,
    pub scale: f64,
    pub nodes: Vec<Node>,
    pub focused: Option<String>,
    pub focus_order: Vec<String>,
    pub interactions: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    /// Stable identifier shared by the reference and candidate fixtures.
    pub id: String,
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub bounds: Rect,
    /// Area that ancestors allow the node to paint into, when narrower than the viewport.
    #[serde(default)]
    pub clip: Option<Rect>,
    #[serde(default)]
    pub text_truncated: bool,
    /// Active states such as `enabled`, `selected`, `hovered` or `loading`.
    #[serde(default)]
    pub states: BTreeSet<String>,
    #[serde(default)]
    pub actions: BTreeSet<String>,
}

/// One performed input and what was observed afterwards.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: String,
    pub input: String,
    #[serde(default)]
    pub target: Option<String>,
    pub focused: Option<String>,
    pub effects: Vec<String>,
}

impl Metadata {
    pub fn read_json(path: &Path) -> Result<Self, CompareError> {
        let text = fs::read_to_string(path).map_err(|source| CompareError::Io {
            path: path.to_owned(),
            source,
        })?;
        let metadata: Self = serde_json::from_str(&text).map_err(|source| CompareError::Json {
            path: path.to_owned(),
            source,
        })?;
        metadata.validate()?;
        Ok(metadata)
    }

    pub fn validate(&self) -> Result<(), CompareError> {
        let invalid = |reason: String| Err(CompareError::InvalidMetadata(reason));
        if self.version != SUPPORTED_VERSION {
            return invalid(format!("unsupported version {}", self.version));
        }
        let positive = |number: f64| number.is_finite() && number > 0.0;
        if !positive(self.scale) {
            return invalid("scale must be positive".into());
        }
        if !positive(self.viewport.width) || !positive(self.viewport.height) {
            return invalid("viewport must be positive".into());
        }
        if self.nodes.is_empty() {
            return invalid("nodes must not be empty".into());
        }
        let mut ids = BTreeSet::new();
        for node in &self.nodes {
            if !ids.insert(node.id.as_str()) {
                return invalid(format!("duplicate node id {}", node.id));
            }
            if !node.bounds.is_valid() || node.clip.is_some_and(|clip| !clip.is_valid()) {
                return invalid(format!("node {} has an invalid rectangle", node.id));
            }
        }
        if let Some(focused) = &self.focused
            && !ids.contains(focused.as_str())
        {
            return invalid(format!("focused node {focused} does not exist"));
        }
        let mut ordered = BTreeSet::new();
        for id in &self.focus_order {
            if !ids.contains(id.as_str()) || !ordered.insert(id.as_str()) {
                return invalid(format!("focus order entry {id} is unknown or repeated"));
            }
        }
        Ok(())
    }
}

impl Rect {
    fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|number| number.is_finite())
            && self.width >= 0.0
            && self.height >= 0.0
    }

    /// Left, top, right and bottom.
    pub(crate) fn edges(&self) -> [f64; 4] {
        [self.x, self.y, self.x + self.width, self.y + self.height]
    }
}
