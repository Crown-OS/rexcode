use crate::support::{Block, COMPOSER, SEND, TestResult, metadata, render, screen};
use rexcode_test::{
    Capture, FindingKind, Report, RgbaImage, Thresholds, compare, structural_similarity,
};

fn compare_images(candidate: &RgbaImage) -> Result<Report, Box<dyn std::error::Error>> {
    let reference = screen()?;
    let metadata = metadata()?;
    Ok(compare(
        Capture {
            image: &reference,
            metadata: &metadata,
        },
        Capture {
            image: candidate,
            metadata: &metadata,
        },
        Thresholds::default(),
    )?)
}

#[test]
fn identical_images_score_one() -> TestResult {
    let image = screen()?;
    let similarity = structural_similarity(&image, &image).ok_or("dimensions differ")?;
    assert!((similarity.score - 1.0).abs() < 1e-9);
    assert!((similarity.worst_region.score - 1.0).abs() < 1e-9);
    Ok(())
}

#[test]
fn shifted_control_fails_visually() -> TestResult {
    let shifted = Block { left: 126, ..SEND };
    let report = compare_images(&render(&[COMPOSER, shifted], 1)?)?;
    assert!(report.has(FindingKind::VisualDifference));
    Ok(())
}

#[test]
fn missing_control_fails_visually() -> TestResult {
    let report = compare_images(&render(&[COMPOSER], 1)?)?;
    assert!(report.has(FindingKind::VisualDifference));
    Ok(())
}

#[test]
fn colour_change_is_detected() -> TestResult {
    let recolored = Block {
        color: [40, 150, 90, 255],
        ..SEND
    };
    let report = compare_images(&render(&[COMPOSER, recolored], 1)?)?;
    assert!(report.has(FindingKind::VisualDifference));
    Ok(())
}

#[test]
fn optional_region_limit_catches_a_small_local_difference() -> TestResult {
    let speck = Block {
        left: 40,
        top: 30,
        width: 2,
        height: 2,
        color: [255, 255, 255, 255],
    };
    let reference = screen()?;
    let candidate = render(&[COMPOSER, SEND, speck], 1)?;
    let metadata = metadata()?;
    let report = compare(
        Capture {
            image: &reference,
            metadata: &metadata,
        },
        Capture {
            image: &candidate,
            metadata: &metadata,
        },
        Thresholds {
            min_similarity: 0.0,
            min_region_similarity: Some(0.999),
            ..Thresholds::default()
        },
    )?;
    assert!(report.has(FindingKind::RegionalDifference));
    Ok(())
}

#[test]
fn matching_two_times_scale_passes() -> TestResult {
    let image = render(&[COMPOSER, SEND], 2)?;
    let mut metadata = metadata()?;
    metadata.scale = 2.0;
    let capture = Capture {
        image: &image,
        metadata: &metadata,
    };
    let report = compare(capture, capture, Thresholds::default())?;
    assert!(report.passed, "{:?}", report.findings);
    Ok(())
}

#[test]
fn wrong_scale_fails() -> TestResult {
    let reference = screen()?;
    let doubled = render(&[COMPOSER, SEND], 2)?;
    let expected = metadata()?;
    let mut actual = metadata()?;
    actual.scale = 2.0;
    let report = compare(
        Capture {
            image: &reference,
            metadata: &expected,
        },
        Capture {
            image: &doubled,
            metadata: &actual,
        },
        Thresholds::default(),
    )?;
    assert!(report.has(FindingKind::Scale));
    assert!(report.has(FindingKind::ImageDimensions));
    assert!(report.similarity.is_none());

    // Metadata that claims a scale the pixels were not rendered at.
    let report = compare(
        Capture {
            image: &reference,
            metadata: &expected,
        },
        Capture {
            image: &reference,
            metadata: &actual,
        },
        Thresholds::default(),
    )?;
    assert!(report.has(FindingKind::CaptureSize));
    Ok(())
}

#[test]
fn images_smaller_than_the_window_are_compared() -> TestResult {
    let black = RgbaImage::from_rgba(2, 2, [0, 0, 0, 255].repeat(4))?;
    let white = RgbaImage::from_rgba(2, 2, [255; 16].to_vec())?;
    let similarity = structural_similarity(&black, &white).ok_or("dimensions differ")?;
    assert!(similarity.score < 0.1);
    Ok(())
}
