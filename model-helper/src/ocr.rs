//! Reads the text of a photo with two small models by PaddleOCR: one finds the lines, and the other
//! reads them. They run in Rust, so a photo from anyone isn't given to C++ code.

use std::path::Path;

use image::{imageops, RgbImage};
use rten::{Model, RunOptions, ThreadPool};
use rten_tensor::prelude::*;
use rten_tensor::NdTensor;

use crate::Result;

/// The longest side of the photo when lines are looked for.
const FIND_SIDE: u32 = 1280;
/// How sure the first model must be that a pixel is text, and on average that a line is.
const PIXEL_LIMIT: f32 = 0.3;
const LINE_LIMIT: f32 = 0.6;
/// The model marks only the middle of a line. It is made this much larger, of its height.
const GROW: f32 = 0.55;
const MAX_LINES: usize = 200;
const LINE_HEIGHT: u32 = 48;
const MAX_LINE_WIDTH: u32 = 1600;
/// Lines read with less confidence than this are left out.
const TEXT_LIMIT: f32 = 0.6;
/// The characters that the second model knows, in its order.
const CHARACTERS: &str = include_str!("latin.txt");

pub struct Reader {
    finder: Model,
    reader: Model,
    threads: std::sync::Arc<ThreadPool>,
    /// What the classes of the second model mean, after the first one, which is no character.
    characters: Vec<&'static str>,
}

/// A line of text in the photo.
#[derive(Debug, Clone, Copy)]
struct Line {
    x: f32,
    y: f32,
    /// The direction of the text.
    cos: f32,
    sin: f32,
    half_width: f32,
    half_height: f32,
}

impl Reader {
    pub fn new(finder: &Path, reader: &Path, threads: usize) -> Result<Self> {
        Ok(Self {
            finder: Model::load_file(finder)?,
            reader: Model::load_file(reader)?,
            threads: std::sync::Arc::new(ThreadPool::with_num_threads(threads)),
            characters: CHARACTERS.lines().chain([" "]).collect(),
        })
    }

    /// The text of the photo, one row of it on each line.
    pub fn read(&self, photo: &RgbImage) -> Result<String> {
        let mut read = Vec::new();
        for line in self.find_lines(photo)? {
            if let Some(text) = self.read_line(photo, &line)? {
                read.push((line, text));
            }
        }
        Ok(rows(read))
    }

    fn run(&self, model: &Model, input: NdTensor<f32, 4>) -> Result<rten::Value> {
        let options = RunOptions::default().with_thread_pool(Some(self.threads.clone()));
        Ok(model.run_one(input.view().into(), Some(options))?)
    }

    fn find_lines(&self, photo: &RgbImage) -> Result<Vec<Line>> {
        let scale = FIND_SIDE as f32 / photo.width().max(photo.height()) as f32;
        let side = |n: u32| ((n as f32 * scale / 32.0).round() as u32).max(1) * 32;
        let (width, height) = (side(photo.width()), side(photo.height()));
        let small = imageops::resize(photo, width, height, imageops::FilterType::Triangle);
        // Blue first
        let (mean, deviation) = ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
        let input = NdTensor::from_fn([1, 3, height as usize, width as usize], |[_, c, y, x]| {
            let value = f32::from(small.get_pixel(x as u32, y as u32)[2 - c]) / 255.0;
            (value - mean[c]) / deviation[c]
        });
        let map: NdTensor<f32, 4> = self.run(&self.finder, input)?.try_into()?;
        if map.shape() != [1, 1, height as usize, width as usize] {
            return Err("unexpected output of the OCR model".into());
        }
        let map = map.to_vec();
        let (to_x, to_y) = (
            photo.width() as f32 / width as f32,
            photo.height() as f32 / height as f32,
        );
        let mut lines = lines(&map, width as usize);
        lines.truncate(MAX_LINES);
        for line in &mut lines {
            // The two scales differ only by rounding.
            line.x *= to_x;
            line.y *= to_y;
            line.half_width *= to_x;
            line.half_height *= to_y;
        }
        Ok(lines)
    }

    fn read_line(&self, photo: &RgbImage, line: &Line) -> Result<Option<String>> {
        let scale = 2.0 * line.half_height / LINE_HEIGHT as f32;
        let width = (2.0 * line.half_width / scale).round() as u32;
        let width = width.clamp(16, MAX_LINE_WIDTH);
        let across = 2.0 * line.half_width / width as f32;
        let mut cut = RgbImage::new(width, LINE_HEIGHT);
        for (x, y, pixel) in cut.enumerate_pixels_mut() {
            let (u, v) = (
                (x as f32 + 0.5) * across - line.half_width,
                (y as f32 + 0.5) * scale - line.half_height,
            );
            let at = (
                line.x + u * line.cos - v * line.sin,
                line.y + u * line.sin + v * line.cos,
            );
            if let Some(p) = imageops::interpolate_bilinear(photo, at.0, at.1) {
                *pixel = p;
            }
        }
        let input = NdTensor::from_fn(
            [1, 3, LINE_HEIGHT as usize, width as usize],
            |[_, c, y, x]| f32::from(cut.get_pixel(x as u32, y as u32)[2 - c]) / 127.5 - 1.0,
        );
        let output: NdTensor<f32, 3> = self.run(&self.reader, input)?.try_into()?;
        let [_, _, classes] = output.shape();
        if classes != self.characters.len() + 1 {
            return Err("unexpected output of the OCR model".into());
        }
        let (mut text, mut sure, mut count, mut last) = (String::new(), 0.0, 0, 0);
        for step in output.to_vec().chunks(classes) {
            let best = (0..).zip(step).max_by(|a, b| a.1.total_cmp(b.1));
            let (class, probability) = best.ok_or("no output")?;
            if class != 0 && class != last {
                text += self.characters[class - 1];
                sure += probability;
                count += 1;
            }
            last = class;
        }
        let text = text.trim();
        Ok(
            (count > 0 && sure / count as f32 >= TEXT_LIMIT && !text.is_empty())
                .then(|| text.to_string()),
        )
    }
}

/// The lines in the map of how probably each pixel is text.
fn lines(map: &[f32], width: usize) -> Vec<Line> {
    let mut seen = vec![false; map.len()];
    let mut found = Vec::new();
    for start in 0..map.len() {
        if seen[start] || map[start] <= PIXEL_LIMIT {
            continue;
        }
        // All pixels that touch each other
        seen[start] = true;
        let mut pixels = vec![start];
        let mut next = 0;
        while next < pixels.len() {
            let at = pixels[next];
            next += 1;
            let x = at % width;
            let near = [
                (x > 0).then(|| at - 1),
                (x + 1 < width).then_some(at + 1),
                at.checked_sub(width),
                Some(at + width).filter(|n| *n < map.len()),
            ];
            for n in near.into_iter().flatten() {
                if !seen[n] && map[n] > PIXEL_LIMIT {
                    seen[n] = true;
                    pixels.push(n);
                }
            }
        }
        let count = pixels.len() as f32;
        let sure = pixels.iter().map(|p| map[*p]).sum::<f32>() / count;
        if pixels.len() < 12 || sure < LINE_LIMIT {
            continue;
        }
        found.push(line(&pixels, width));
    }
    found
}

/// The smallest box around the pixels in the direction they are in.
fn line(pixels: &[usize], width: usize) -> Line {
    let points = || (pixels.iter()).map(|p| ((p % width) as f32 + 0.5, (p / width) as f32 + 0.5));
    let count = pixels.len() as f32;
    let (sum_x, sum_y) = points().fold((0.0, 0.0), |s, p| (s.0 + p.0, s.1 + p.1));
    let (x, y) = (sum_x / count, sum_y / count);
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for p in points() {
        let (dx, dy) = (p.0 - x, p.1 - y);
        xx += dx * dx;
        xy += dx * dy;
        yy += dy * dy;
    }
    // The direction of a short word isn't clear. It is taken for level.
    let angle: f32 = if xx > 9.0 * yy { xy.atan2(xx) } else { 0.0 };
    let (sin, cos) = angle.sin_cos();
    let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
    for p in points() {
        let (dx, dy) = (p.0 - x, p.1 - y);
        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
        low = (low.0.min(u - 0.5), low.1.min(v - 0.5));
        high = (high.0.max(u + 0.5), high.1.max(v + 0.5));
    }
    let (u, v) = ((low.0 + high.0) / 2.0, (low.1 + high.1) / 2.0);
    let (half_width, half_height) = ((high.0 - low.0) / 2.0, (high.1 - low.1) / 2.0);
    let grow = half_height * 2.0 * GROW;
    Line {
        x: x + u * cos - v * sin,
        y: y + u * sin + v * cos,
        cos,
        sin,
        half_width: half_width + grow,
        half_height: half_height + grow,
    }
}

/// The texts from top to bottom. Those side by side, such as a product and its price, are on one row.
fn rows(mut read: Vec<(Line, String)>) -> String {
    // The tilt of the photo, from the widest line
    let (cos, sin) = (read.iter())
        .max_by(|a, b| a.0.half_width.total_cmp(&b.0.half_width))
        .map_or((1.0, 0.0), |(l, _)| (l.cos, l.sin));
    let level = |l: &Line| l.y * cos - l.x * sin;
    read.sort_by(|a, b| level(&a.0).total_cmp(&level(&b.0)));
    let mut rows: Vec<Vec<(Line, String)>> = Vec::new();
    for item in read {
        match rows.last_mut() {
            Some(row)
                if level(&item.0) - level(&row[0].0)
                    < 0.8 * row[0].0.half_height.min(item.0.half_height) =>
            {
                row.push(item)
            }
            _ => rows.push(vec![item]),
        }
    }
    let texts = rows.into_iter().map(|mut row| {
        row.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
        let texts: Vec<String> = row.into_iter().map(|(_, text)| text).collect();
        texts.join(" ")
    });
    texts.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 200;

    /// A map with these boxes of text: x, y, width, height, and how much it goes down for each pixel.
    fn map(boxes: &[(usize, usize, usize, usize, f32)], probability: f32) -> Vec<f32> {
        let mut map = vec![0.0; WIDTH * 100];
        for (x, y, width, height, slope) in boxes {
            for (i, j) in (0..*width).flat_map(|i| (0..*height).map(move |j| (i, j))) {
                let down = (i as f32 * slope) as usize;
                map[(y + j + down) * WIDTH + x + i] = probability;
            }
        }
        map
    }

    #[test]
    fn lines_are_found_without_the_noise() {
        let found = lines(
            &map(&[(10, 20, 60, 6, 0.0), (150, 50, 3, 3, 0.0)], 0.9),
            WIDTH,
        );
        assert_eq!(found.len(), 1);
        let l = found[0];
        assert_eq!((l.x, l.y, l.cos), (40.0, 23.0, 1.0));
        let grow = 6.0 * GROW;
        assert!(
            (l.half_width - 30.0 - grow).abs() < 0.01 && (l.half_height - 3.0 - grow).abs() < 0.01
        );
        // Not sure enough
        assert!(lines(&map(&[(10, 20, 60, 6, 0.0)], 0.5), WIDTH).is_empty());
        // To the last pixel
        assert_eq!(lines(&map(&[(140, 94, 60, 6, 0.0)], 0.9), WIDTH).len(), 1);
    }

    #[test]
    fn a_product_and_its_price_are_on_one_row() {
        for slope in [0.0, 0.1] {
            let down = |x: usize| (x as f32 * slope) as usize;
            let boxes = [
                (110, 10 + down(100), 30, 6, slope),
                (10, 10, 80, 6, slope),
                (10, 30, 80, 6, slope),
            ];
            let read = boxes
                .iter()
                .zip(["1,90", "Pulla", "Kahvi"])
                .map(|(b, text)| {
                    let line = lines(&map(&[*b], 0.9), WIDTH)[0];
                    assert!((line.sin.atan2(line.cos) - slope.atan()).abs() < 0.03);
                    (line, text.to_string())
                });
            assert_eq!(rows(read.collect()), "Pulla 1,90\nKahvi");
        }
        assert_eq!(rows(Vec::new()), "");
    }
}
