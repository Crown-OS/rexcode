//! Structural similarity with an 11x11 Gaussian window (sigma 1.5).
//!
//! Alpha-premultiplied red, green, blue and alpha are scored separately and the
//! lowest channel wins, so a colour change with equal luminance is not hidden.

use serde::Serialize;

use crate::RgbaImage;

const WINDOW: usize = 11;
const SIGMA: f64 = 1.5;
const TILE: usize = 64;
const CHANNELS: usize = 4;
const ALPHA: usize = 3;
const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Similarity {
    /// Mean structural similarity of the weakest channel.
    pub score: f64,
    /// The least similar tile, to direct review to a local difference.
    pub worst_region: Region,
}

/// A rectangle in image pixels, not logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub score: f64,
}

#[derive(Clone, Copy, Default)]
struct Moments {
    first: f64,
    second: f64,
    first_squared: f64,
    second_squared: f64,
    product: f64,
}

impl Moments {
    fn add_samples(&mut self, weight: f64, first: f64, second: f64) {
        self.first += weight * first;
        self.second += weight * second;
        self.first_squared += weight * (first * first);
        self.second_squared += weight * (second * second);
        self.product += weight * (first * second);
    }

    fn add_weighted(&mut self, weight: f64, other: &Self) {
        self.first += weight * other.first;
        self.second += weight * other.second;
        self.first_squared += weight * other.first_squared;
        self.second_squared += weight * other.second_squared;
        self.product += weight * other.product;
    }

    fn similarity(&self) -> f64 {
        let first_variance = self.first_squared - self.first * self.first;
        let second_variance = self.second_squared - self.second * self.second;
        let covariance = self.product - self.first * self.second;
        ((2.0 * (self.first * self.second) + C1) * (2.0 * covariance + C2))
            / ((self.first * self.first + self.second * self.second + C1)
                * (first_variance + second_variance + C2))
    }
}

#[derive(Clone, Copy, Default)]
struct Tile {
    sums: [f64; CHANNELS],
    windows: u64,
}

impl Tile {
    fn score(&self) -> f64 {
        self.sums
            .iter()
            .map(|sum| sum / self.windows as f64)
            .fold(f64::INFINITY, f64::min)
    }
}

fn gaussian_weights(length: usize) -> Vec<f64> {
    let center = (length - 1) as f64 / 2.0;
    let raw: Vec<f64> = (0..length)
        .map(|index| (-(index as f64 - center).powi(2) / (2.0 * SIGMA * SIGMA)).exp())
        .collect();
    let total: f64 = raw.iter().sum();
    raw.into_iter().map(|weight| weight / total).collect()
}

fn sample(pixel: &[u8], channel: usize) -> f64 {
    if channel == ALPHA {
        f64::from(pixel[ALPHA])
    } else {
        f64::from(pixel[channel]) * f64::from(pixel[ALPHA]) / 255.0
    }
}

/// Returns `None` when the images have different dimensions.
pub fn structural_similarity(reference: &RgbaImage, candidate: &RgbaImage) -> Option<Similarity> {
    if reference.width() != candidate.width() || reference.height() != candidate.height() {
        return None;
    }
    let width = reference.width() as usize;
    let height = reference.height() as usize;
    let horizontal = gaussian_weights(width.min(WINDOW));
    let vertical = gaussian_weights(height.min(WINDOW));
    let windows_across = width - horizontal.len() + 1;
    let windows_down = height - vertical.len() + 1;
    let tiles_across = windows_across.div_ceil(TILE);
    let mut tiles = vec![Tile::default(); tiles_across * windows_down.div_ceil(TILE)];
    let mut columns = vec![Moments::default(); width];

    for top in 0..windows_down {
        for channel in 0..CHANNELS {
            columns.fill(Moments::default());
            for (offset, &weight) in vertical.iter().enumerate() {
                let pixels = reference
                    .row(top + offset)
                    .as_chunks::<CHANNELS>()
                    .0
                    .iter()
                    .zip(candidate.row(top + offset).as_chunks::<CHANNELS>().0.iter());
                for (column, (first, second)) in columns.iter_mut().zip(pixels) {
                    column.add_samples(weight, sample(first, channel), sample(second, channel));
                }
            }
            for (left, span) in columns.windows(horizontal.len()).enumerate() {
                let mut window = Moments::default();
                for (column, &weight) in span.iter().zip(&horizontal) {
                    window.add_weighted(weight, column);
                }
                let tile = &mut tiles[top / TILE * tiles_across + left / TILE];
                tile.sums[channel] += window.similarity();
                if channel == 0 {
                    tile.windows += 1;
                }
            }
        }
    }

    let total_windows = (windows_across * windows_down) as f64;
    let score = (0..CHANNELS)
        .map(|channel| tiles.iter().map(|tile| tile.sums[channel]).sum::<f64>() / total_windows)
        .fold(f64::INFINITY, f64::min);
    let (index, worst) = tiles
        .iter()
        .enumerate()
        .min_by(|(_, first), (_, second)| first.score().total_cmp(&second.score()))?;
    let x = index % tiles_across * TILE;
    let y = index / tiles_across * TILE;
    Some(Similarity {
        score,
        worst_region: Region {
            x: x as u32,
            y: y as u32,
            width: (TILE + horizontal.len() - 1).min(width - x) as u32,
            height: (TILE + vertical.len() - 1).min(height - y) as u32,
            score: worst.score(),
        },
    })
}
