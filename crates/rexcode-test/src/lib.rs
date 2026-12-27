//! Comparison of a reference UI capture against a candidate capture.
//!
//! A capture is a PNG plus JSON semantic [`Metadata`]. Pixels are scored with
//! structural similarity; controls, geometry, clipping, focus and recorded
//! interactions are compared from the metadata. See the crate README.

mod capture;
pub mod cli;
mod compare;
mod error;
mod interaction;
mod metadata;
mod report;
mod semantics;
mod ssim;

pub use capture::RgbaImage;
pub use compare::{Capture, Thresholds, compare};
pub use error::CompareError;
pub use metadata::{Metadata, Node, Rect, Step, Viewport};
pub use report::{Finding, FindingKind, Report, Side};
pub use ssim::{Region, Similarity, structural_similarity};
