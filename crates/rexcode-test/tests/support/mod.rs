//! Synthetic captures: a screen with a composer field and a send button.

use std::error::Error;

use rexcode_test::{Capture, Metadata, Report, RgbaImage, Thresholds, compare};

pub type TestResult = Result<(), Box<dyn Error>>;

pub const WIDTH: u32 = 200;
pub const HEIGHT: u32 = 120;
pub const BACKGROUND: [u8; 4] = [24, 24, 28, 255];

pub const METADATA: &str = r#"{
  "version": 1,
  "viewport": {"width": 200, "height": 120},
  "scale": 1,
  "nodes": [
    {"id": "composer", "role": "textbox", "label": "Message",
     "bounds": {"x": 10, "y": 70, "width": 100, "height": 30},
     "states": ["enabled"], "actions": ["type"]},
    {"id": "send", "role": "button", "label": "Send",
     "bounds": {"x": 120, "y": 70, "width": 60, "height": 30},
     "states": ["enabled"], "actions": ["click"]}
  ],
  "focused": "composer",
  "focus_order": ["composer", "send"],
  "interactions": [
    {"name": "tab", "input": "key:Tab", "focused": "send", "effects": []},
    {"name": "activate", "input": "key:Enter", "target": "send",
     "focused": "composer", "effects": ["message_sent"]}
  ]
}"#;

pub fn metadata() -> Result<Metadata, serde_json::Error> {
    serde_json::from_str(METADATA)
}

/// A solid block in logical pixels.
#[derive(Clone, Copy)]
pub struct Block {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub color: [u8; 4],
}

pub const COMPOSER: Block = Block {
    left: 10,
    top: 70,
    width: 100,
    height: 30,
    color: [60, 60, 70, 255],
};

pub const SEND: Block = Block {
    left: 120,
    top: 70,
    width: 60,
    height: 30,
    color: [220, 90, 40, 255],
};

pub fn render(blocks: &[Block], scale: u32) -> Result<RgbaImage, Box<dyn Error>> {
    let (width, height) = (WIDTH * scale, HEIGHT * scale);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let color = blocks
                .iter()
                .rev()
                .find(|block| {
                    (block.left * scale..(block.left + block.width) * scale).contains(&x)
                        && (block.top * scale..(block.top + block.height) * scale).contains(&y)
                })
                .map_or(BACKGROUND, |block| block.color);
            pixels.extend_from_slice(&color);
        }
    }
    Ok(RgbaImage::from_rgba(width, height, pixels)?)
}

pub fn screen() -> Result<RgbaImage, Box<dyn Error>> {
    render(&[COMPOSER, SEND], 1)
}

/// Compares identical pixels so that only the metadata differs.
pub fn compare_metadata(candidate: &Metadata) -> Result<Report, Box<dyn Error>> {
    let image = screen()?;
    let reference = metadata()?;
    Ok(compare(
        Capture {
            image: &image,
            metadata: &reference,
        },
        Capture {
            image: &image,
            metadata: candidate,
        },
        Thresholds::default(),
    )?)
}
