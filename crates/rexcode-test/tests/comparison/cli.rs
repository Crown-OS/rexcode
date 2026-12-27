use std::{
    error::Error,
    ffi::OsString,
    fs::{self, File},
    io::BufWriter,
    path::{Path, PathBuf},
};

use crate::support::{HEIGHT, METADATA, TestResult, WIDTH};
use rexcode_test::{CompareError, RgbaImage, cli};

/// A temporary directory removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("rexcode-test-{name}-{}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Cleanup is best effort and must not hide the test result.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_png(path: &Path, color: png::ColorType, pixel: &[u8]) -> TestResult {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), WIDTH, HEIGHT);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&pixel.repeat((WIDTH * HEIGHT) as usize))?;
    writer.finish()?;
    Ok(())
}

fn arguments(reference: &Path, candidate: &Path, metadata: &Path) -> Vec<OsString> {
    [
        ("--reference-image", reference),
        ("--reference-metadata", metadata),
        ("--candidate-image", candidate),
        ("--candidate-metadata", metadata),
    ]
    .into_iter()
    .flat_map(|(flag, path)| [OsString::from(flag), path.into()])
    .collect()
}

#[test]
fn png_and_json_inputs_produce_a_json_report() -> TestResult {
    let scratch = Scratch::new("report")?;
    let rgb = scratch.0.join("rgb.png");
    let white = scratch.0.join("white.png");
    let metadata = scratch.0.join("metadata.json");
    write_png(&rgb, png::ColorType::Rgb, &[0, 0, 0])?;
    write_png(&white, png::ColorType::Grayscale, &[255])?;
    fs::write(&metadata, METADATA)?;

    let mut output = Vec::new();
    assert!(cli::run(arguments(&rgb, &rgb, &metadata), &mut output)?);
    let report: serde_json::Value = serde_json::from_slice(&output)?;
    assert_eq!(report["passed"], true);

    output.clear();
    assert!(!cli::run(arguments(&rgb, &white, &metadata), &mut output)?);
    let report: serde_json::Value = serde_json::from_slice(&output)?;
    assert_eq!(report["findings"][0]["kind"], "visual_difference");
    Ok(())
}

#[test]
fn equivalent_png_color_types_decode_identically() -> TestResult {
    let scratch = Scratch::new("decode")?;
    let gray = scratch.0.join("gray.png");
    let rgba = scratch.0.join("rgba.png");
    write_png(&gray, png::ColorType::GrayscaleAlpha, &[80, 255])?;
    write_png(&rgba, png::ColorType::Rgba, &[80, 80, 80, 255])?;
    assert_eq!(RgbaImage::read_png(&gray)?, RgbaImage::read_png(&rgba)?);
    Ok(())
}

#[test]
fn bad_arguments_and_inputs_are_errors() -> Result<(), Box<dyn Error>> {
    let mut output = Vec::new();
    let missing = cli::run(Vec::new(), &mut output);
    assert!(matches!(missing, Err(CompareError::Usage(_))));

    let invalid = cli::run(["--min-ssim", "NaN"].map(OsString::from), &mut output);
    assert!(matches!(invalid, Err(CompareError::Usage(_))));

    let absent = Path::new("/nonexistent/capture.png");
    let unreadable = cli::run(arguments(absent, absent, absent), &mut output);
    assert!(matches!(unreadable, Err(CompareError::Io { .. })));
    assert!(output.is_empty());
    Ok(())
}
