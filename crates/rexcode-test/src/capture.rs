use std::{fs::File, io::BufReader, path::Path};

use crate::CompareError;

/// Upper bound on decoded size, checked before the pixel buffer is allocated.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const BYTES_PER_PIXEL: usize = 4;

/// A decoded capture with eight-bit, straight-alpha RGBA pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, CompareError> {
        let expected = checked_byte_length(width, height)?;
        if pixels.len() != expected {
            return Err(CompareError::InvalidImage(format!(
                "{width}x{height} needs {expected} bytes, found {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn read_png(path: &Path) -> Result<Self, CompareError> {
        let file = File::open(path).map_err(|source| CompareError::Io {
            path: path.to_owned(),
            source,
        })?;
        let png_error = |source| CompareError::Png {
            path: path.to_owned(),
            source,
        };
        let mut decoder = png::Decoder::new(BufReader::new(file));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(png_error)?;
        checked_byte_length(reader.info().width, reader.info().height)?;
        let mut buffer = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buffer).map_err(png_error)?;
        buffer.truncate(frame.buffer_size());
        let pixels = match frame.color_type {
            png::ColorType::Rgba => buffer,
            png::ColorType::Rgb => buffer
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], u8::MAX])
                .collect(),
            png::ColorType::GrayscaleAlpha => buffer
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            png::ColorType::Grayscale => buffer
                .iter()
                .flat_map(|&gray| [gray, gray, gray, u8::MAX])
                .collect(),
            png::ColorType::Indexed => {
                return Err(CompareError::InvalidImage(
                    "indexed pixels were not expanded".into(),
                ));
            }
        };
        Self::from_rgba(frame.width, frame.height, pixels)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn row(&self, y: usize) -> &[u8] {
        let stride = self.width as usize * BYTES_PER_PIXEL;
        &self.pixels[y * stride..(y + 1) * stride]
    }
}

fn checked_byte_length(width: u32, height: u32) -> Result<usize, CompareError> {
    let count = u64::from(width) * u64::from(height);
    if count == 0 || count > MAX_PIXELS {
        return Err(CompareError::InvalidImage(format!(
            "unsupported dimensions {width}x{height}"
        )));
    }
    Ok(count as usize * BYTES_PER_PIXEL)
}
