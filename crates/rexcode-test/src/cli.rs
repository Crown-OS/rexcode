//! The `rexcode-compare` command line.

use std::{ffi::OsString, io::Write, path::PathBuf};

use crate::{Capture, CompareError, Metadata, RgbaImage, Thresholds, compare};

pub const USAGE: &str = "usage: rexcode-compare \
--reference-image PNG --reference-metadata JSON \
--candidate-image PNG --candidate-metadata JSON \
[--min-ssim 0.99] [--min-region-ssim VALUE] [--geometry-tolerance 2]";

struct Options {
    reference_image: PathBuf,
    reference_metadata: PathBuf,
    candidate_image: PathBuf,
    candidate_metadata: PathBuf,
    thresholds: Thresholds,
}

/// Runs a comparison, writes the JSON report and returns whether it passed.
/// `arguments` excludes the program name.
pub fn run(
    arguments: impl IntoIterator<Item = OsString>,
    output: &mut impl Write,
) -> Result<bool, CompareError> {
    let options = parse(arguments)?;
    let reference_image = RgbaImage::read_png(&options.reference_image)?;
    let reference_metadata = Metadata::read_json(&options.reference_metadata)?;
    let candidate_image = RgbaImage::read_png(&options.candidate_image)?;
    let candidate_metadata = Metadata::read_json(&options.candidate_metadata)?;
    let report = compare(
        Capture {
            image: &reference_image,
            metadata: &reference_metadata,
        },
        Capture {
            image: &candidate_image,
            metadata: &candidate_metadata,
        },
        options.thresholds,
    )?;
    serde_json::to_writer_pretty(&mut *output, &report)
        .map_err(|source| CompareError::Output(source.into()))?;
    writeln!(output).map_err(CompareError::Output)?;
    Ok(report.passed)
}

fn usage(reason: impl std::fmt::Display) -> CompareError {
    CompareError::Usage(format!("{reason}\n{USAGE}"))
}

fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Options, CompareError> {
    let mut arguments = arguments.into_iter();
    let mut reference_image = None;
    let mut reference_metadata = None;
    let mut candidate_image = None;
    let mut candidate_metadata = None;
    let mut thresholds = Thresholds::default();

    while let Some(flag) = arguments.next() {
        let flag = flag.to_string_lossy().into_owned();
        let value = arguments
            .next()
            .ok_or_else(|| usage(format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--reference-image" => reference_image = Some(PathBuf::from(value)),
            "--reference-metadata" => reference_metadata = Some(PathBuf::from(value)),
            "--candidate-image" => candidate_image = Some(PathBuf::from(value)),
            "--candidate-metadata" => candidate_metadata = Some(PathBuf::from(value)),
            "--min-ssim" => thresholds.min_similarity = number(&flag, &value, 1.0)?,
            "--min-region-ssim" => {
                thresholds.min_region_similarity = Some(number(&flag, &value, 1.0)?);
            }
            "--geometry-tolerance" => {
                thresholds.geometry_tolerance = number(&flag, &value, f64::MAX)?;
            }
            _ => return Err(usage(format!("unknown argument {flag}"))),
        }
    }

    let required = |path: Option<PathBuf>, flag: &str| {
        path.ok_or_else(|| usage(format!("{flag} is required")))
    };
    Ok(Options {
        reference_image: required(reference_image, "--reference-image")?,
        reference_metadata: required(reference_metadata, "--reference-metadata")?,
        candidate_image: required(candidate_image, "--candidate-image")?,
        candidate_metadata: required(candidate_metadata, "--candidate-metadata")?,
        thresholds,
    })
}

/// Rejects NaN and out-of-range limits, which would make a check always pass.
fn number(flag: &str, value: &OsString, maximum: f64) -> Result<f64, CompareError> {
    value
        .to_str()
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|parsed| (0.0..=maximum).contains(parsed))
        .ok_or_else(|| usage(format!("{flag} has an invalid value")))
}
