use std::{collections::VecDeque, ops::Range, sync::Arc};

use gpui::{ContentMask, RenderImage, Window, px};
use image::{Frame, RgbaImage};

use super::{Appearance, BLUE, Mode, band_layers, mix_rgb, progress_color};
use crate::desktop::waveform::{VisibleColumns, WaveArea, WaveAxis, WaveRange, Waveform};

const TILE_COLUMNS: usize = 256;
const OVERVIEW_LIMIT: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape {
    axis: WaveAxis,
    depth: u32,
    inset: u32,
}

impl Shape {
    fn new(area: WaveArea, scale: f32, overview: bool) -> Self {
        let depth = f32::from(area.cross_extent());
        let density = scale.min(256.0 / depth);
        Self {
            axis: area.axis(),
            depth: (depth * density).ceil().max(1.0) as u32,
            inset: if overview {
                (2.0 * density).round().max(1.0) as u32
            } else {
                0
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    track: u64,
    mode: Mode,
    shape: Shape,
    // A pyramid level for detail, or the number of columns for an overview.
    resolution: usize,
}

type Tile = Arc<RenderImage>;

#[derive(Default)]
pub(super) struct RasterCache {
    detail: Option<Key>,
    tiles: Vec<(usize, Tile)>,
    overviews: VecDeque<(Key, Tile)>,
}

impl RasterCache {
    pub(super) fn paint_detail(
        &mut self,
        appearance: &Appearance,
        window: &mut Window,
        area: WaveArea,
        waveform: &Waveform,
        range: WaveRange,
    ) {
        let width = area.time_extent();
        let Some(view) = waveform.visible_columns(range, width) else {
            return;
        };
        let shape = Shape::new(area, window.scale_factor(), false);
        let key = appearance.raster_key(shape, view.level);
        if self.detail != Some(key) {
            self.detail = Some(key);
            for (_, image) in self.tiles.drain(..) {
                let _ = window.drop_image(image);
            }
        }
        let first = view.bins.start / TILE_COLUMNS;
        let end = view.bins.end.div_ceil(TILE_COLUMNS);
        // Keep one neighbor on either side so a drag across a tile boundary can turn back.
        self.tiles.retain(|(index, image)| {
            let keep = (first.saturating_sub(1)..=end).contains(index);
            if !keep {
                let _ = window.drop_image(image.clone());
            }
            keep
        });
        // Tile boundaries are in track time. Scrolling moves the same images across the lane.
        let screen = |time| width * range.screen_fraction(time) as f32;
        let left = screen(0.0).max(px(0.0));
        let right = screen(1.0).min(width);
        if right <= left {
            return;
        }
        let clip = area.region(left, px(0.0), right - left, area.cross_extent());
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            let peaks = waveform.level(view.level);
            for tile in first..end {
                let start = tile * TILE_COLUMNS;
                let end = (start + TILE_COLUMNS).min(peaks.len());
                let image =
                    if let Some((_, image)) = self.tiles.iter().find(|(index, _)| *index == tile) {
                        image.clone()
                    } else {
                        let image = detail_image(appearance, key, &view, start..end, peaks);
                        self.tiles.push((tile, image.clone()));
                        image
                    };
                let x = screen(view.position(start));
                let span = screen(view.position(end)) - x;
                let bounds = area.region(x, px(0.0), span, area.cross_extent());
                let _ = window.paint_image(bounds, bounds, Default::default(), image, 0, false);
            }
        });
    }

    pub(super) fn paint_overview(
        &mut self,
        appearance: &Appearance,
        window: &mut Window,
        area: WaveArea,
        waveform: &Waveform,
        position: f64,
    ) {
        let width = area.time_extent();
        let columns = ((f32::from(width) / 1.5).ceil() as usize).min(waveform.overview_columns());
        if columns == 0 {
            return;
        }
        let shape = Shape::new(area, window.scale_factor(), true);
        let key = appearance.raster_key(shape, columns);
        self.overviews.retain(|(old, image)| {
            let keep = old.track == key.track && old.mode == key.mode;
            if !keep {
                let _ = window.drop_image(image.clone());
            }
            keep
        });
        let image = if let Some((_, image)) = self.overviews.iter().find(|(old, _)| *old == key) {
            image.clone()
        } else {
            if self.overviews.len() == OVERVIEW_LIMIT
                && let Some((_, image)) = self.overviews.pop_front()
            {
                let _ = window.drop_image(image);
            }
            let image = overview_image(appearance, key, waveform);
            self.overviews.push_back((key, image.clone()));
            image
        };
        let bounds = area.region(px(0.0), px(0.0), width, area.cross_extent());
        let played = width * position.clamp(0.0, 1.0) as f32;
        for (frame, start, width) in [(0, px(0.0), played), (1, played, width - played)] {
            if width > px(0.0) {
                let clip = area.region(start, px(0.0), width, area.cross_extent());
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    let _ = window.paint_image(
                        bounds,
                        bounds,
                        Default::default(),
                        image.clone(),
                        frame,
                        false,
                    );
                });
            }
        }
    }
}

impl Appearance {
    fn raster_key(&self, shape: Shape, resolution: usize) -> Key {
        let mode = if self.spectrum.is_some() {
            self.mode
        } else {
            Mode::Blue
        };
        Key {
            track: self.generation,
            mode,
            shape,
            resolution,
        }
    }

    fn raster_column(
        &self,
        raster: &mut Raster,
        column: usize,
        peak: f32,
        sample: impl Fn(&Waveform) -> f32,
    ) {
        match (self.mode, self.spectrum.as_deref()) {
            (Mode::ThreeBand, Some(spectrum)) => {
                for (height, color) in band_layers(spectrum.0.each_ref().map(sample)) {
                    raster.column(column, height, color);
                }
            }
            (Mode::Rgb, Some(spectrum)) => {
                raster.column(column, peak, mix_rgb(spectrum.0.each_ref().map(sample)))
            }
            _ => raster.column(column, peak, BLUE),
        }
    }
}

fn detail_image(
    appearance: &Appearance,
    key: Key,
    view: &VisibleColumns,
    bins: Range<usize>,
    peaks: &[f32],
) -> Tile {
    let mut raster = Raster::new(key.shape, bins.len());
    for (column, bin) in bins.enumerate() {
        let start = view.position(bin);
        let end = view.position(bin + 1);
        appearance.raster_column(&mut raster, column, peaks[bin], |wave| {
            wave.peak(start, end)
        });
    }
    Arc::new(RenderImage::new(vec![raster.frame()]))
}

fn overview_image(appearance: &Appearance, key: Key, waveform: &Waveform) -> Tile {
    let mut raster = Raster::new(key.shape, key.resolution);
    for column in 0..key.resolution {
        let sample = |wave: &Waveform| wave.overview_peak(column, key.resolution);
        appearance.raster_column(&mut raster, column, sample(waveform), sample);
    }
    // Clip the two images at the playhead so progress never invalidates the raster.
    let bright = raster.clone().frame();
    for [blue, green, red, _] in raster.pixels.as_chunks_mut::<4>().0 {
        let color = u32::from_be_bytes([0, *red, *green, *blue]);
        [_, *red, *green, *blue] = progress_color(color, true).to_be_bytes();
    }
    Arc::new(RenderImage::new(vec![bright, raster.frame()]))
}

#[derive(Clone)]
struct Raster {
    shape: Shape,
    columns: usize,
    pixels: Vec<u8>,
}

impl Raster {
    fn new(shape: Shape, columns: usize) -> Self {
        Self {
            shape,
            columns,
            pixels: vec![0; shape.depth as usize * columns * 4],
        }
    }

    fn column(&mut self, column: usize, peak: f32, color: u32) {
        if peak <= 0.0 {
            return;
        }
        let depth = self.shape.depth as f32;
        let (start, end) = if self.shape.inset == 0 {
            let half = depth * (0.44 * peak);
            (depth / 2.0 - half, depth / 2.0 + half)
        } else {
            let inset = self.shape.inset as f32;
            let baseline = depth - inset;
            (baseline - (depth - 2.0 * inset).max(0.0) * peak, baseline)
        };
        // GPUI uploads RenderImage buffers as BGRA.
        let [_, red, green, blue] = color.to_be_bytes();
        let pixel = [blue, green, red, 255];
        for row in start.round() as usize..end.round() as usize {
            let index = match self.shape.axis {
                WaveAxis::Horizontal => row * self.columns + column,
                WaveAxis::Vertical => column * self.shape.depth as usize + row,
            } * 4;
            self.pixels[index..index + 4].copy_from_slice(&pixel);
        }
    }

    fn frame(self) -> Frame {
        let (width, height) = match self.shape.axis {
            WaveAxis::Horizontal => (self.columns as u32, self.shape.depth),
            WaveAxis::Vertical => (self.shape.depth, self.columns as u32),
        };
        Frame::new(
            RgbaImage::from_raw(width, height, self.pixels)
                .expect("waveform raster has exact dimensions"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::wave_colors::WaveColors;

    #[test]
    fn vertical_detail_transposes_the_horizontal_waveform() {
        let paint = |axis| {
            let mut raster = Raster::new(
                Shape {
                    axis,
                    depth: 10,
                    inset: 0,
                },
                3,
            );
            raster.column(1, 0.5, BLUE);
            raster.frame().into_buffer()
        };
        let horizontal = paint(WaveAxis::Horizontal);
        let vertical = paint(WaveAxis::Vertical);
        assert_eq!(horizontal.dimensions(), (3, 10));
        assert_eq!(vertical.dimensions(), (10, 3));
        assert_eq!(horizontal.get_pixel(1, 5).0, [0xf5, 0x9f, 0x57, 255]);
        for (x, y, pixel) in horizontal.enumerate_pixels() {
            assert_eq!(pixel, vertical.get_pixel(y, x));
        }
    }

    #[test]
    fn overview_frames_keep_the_same_silhouette_for_played_and_unplayed_audio() {
        let appearance = WaveColors::default().appearance(Mode::Blue);
        let waveform = Waveform::new(&[1.0; 48], 1, 48);
        let shape = Shape {
            axis: WaveAxis::Horizontal,
            depth: 10,
            inset: 2,
        };
        let image = overview_image(&appearance, appearance.raster_key(shape, 3), &waveform);
        let bright = image.as_bytes(0).unwrap();
        let dim = image.as_bytes(1).unwrap();
        let [_, red, green, blue] = progress_color(BLUE, true).to_be_bytes();
        assert_eq!(&bright[12 * 4..13 * 4], &[0xf5, 0x9f, 0x57, 255]);
        assert_eq!(&dim[12 * 4..13 * 4], &[blue, green, red, 255]);
        assert!(
            bright
                .iter()
                .skip(3)
                .step_by(4)
                .eq(dim.iter().skip(3).step_by(4))
        );
    }
}
