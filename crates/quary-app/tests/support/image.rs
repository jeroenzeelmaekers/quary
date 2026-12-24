//! Comparing two renders of a scene, with the tolerance `docs/development.md` documents.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// A channel may differ by this much (of 255) before its pixel counts as changed: the GPU
/// antialiases edges a little differently from one Mac to the next.
pub const CHANNEL_TOLERANCE: u8 = 24;
/// The changed pixels a render may have, per million, before it fails: 100 is 0.01 %, about 340
/// pixels of a 2360 × 1440 window, fewer than a single pixel row across it.
pub const CHANGED_PER_MILLION: u64 = 100;

/// An 8-bit RGBA image.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, rgba: [u8; 4]) -> Image {
        Image {
            width,
            height,
            rgba: rgba.repeat((width * height) as usize),
        }
    }

    pub fn pixel_mut(&mut self, x: u32, y: u32) -> &mut [u8] {
        let at = ((y * self.width + x) * 4) as usize;
        &mut self.rgba[at..at + 4]
    }

    pub fn read(path: &Path) -> Result<Image, String> {
        let fail = |e: &dyn fmt::Display| format!("{}: {e}", path.display());
        let file = File::open(path).map_err(|e| fail(&e))?;
        let mut decoder = png::Decoder::new(BufReader::new(file));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| fail(&e))?;
        let size = reader.output_buffer_size().ok_or_else(|| fail(&"too large"))?;
        let mut buf = vec![0; size];
        let info = reader.next_frame(&mut buf).map_err(|e| fail(&e))?;
        buf.truncate(info.buffer_size());
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            png::ColorType::GrayscaleAlpha => buf.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return Err(fail(&"indexed colour was not expanded")),
        };
        Ok(Image {
            width: info.width,
            height: info.height,
            rgba,
        })
    }

    /// Writes the image as a PNG compressed as small as the encoder goes, for references in git.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        let fail = |e: &dyn fmt::Display| format!("{}: {e}", path.display());
        let file = File::create(path).map_err(|e| fail(&e))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header().map_err(|e| fail(&e))?;
        writer.write_image_data(&self.rgba).map_err(|e| fail(&e))?;
        writer.finish().map_err(|e| fail(&e))
    }

    /// Writes the image over `reference` unless the reference there already passes the comparison,
    /// and says whether it wrote. A missing or unreadable reference is written.
    pub fn update(&self, reference: &Path) -> Result<bool, String> {
        if Image::read(reference).is_ok_and(|expected| compare(&expected, self).passes()) {
            return Ok(false);
        }
        self.write(reference).map(|()| true)
    }
}

/// How far a render is from its reference.
#[derive(Debug)]
pub struct Diff {
    pub size: ((u32, u32), (u32, u32)),
    pub changed: u64,
    pub total: u64,
    /// The reference faded, with every changed pixel in red; `None` when the sizes differ.
    pub image: Option<Image>,
}

impl Diff {
    pub fn passes(&self) -> bool {
        self.size.0 == self.size.1 && self.changed * 1_000_000 <= self.total * CHANGED_PER_MILLION
    }
}

impl fmt::Display for Diff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ((w0, h0), (w1, h1)) = self.size;
        if self.size.0 != self.size.1 {
            return write!(f, "the reference is {w0} × {h0}, the render {w1} × {h1}");
        }
        let allowed = self.total * CHANGED_PER_MILLION / 1_000_000;
        write!(f, "{} pixels changed, {allowed} allowed", self.changed)
    }
}

pub fn compare(reference: &Image, actual: &Image) -> Diff {
    let size = ((reference.width, reference.height), (actual.width, actual.height));
    let total = u64::from(reference.width) * u64::from(reference.height);
    if size.0 != size.1 {
        return Diff {
            size,
            changed: total,
            total,
            image: None,
        };
    }
    let mut image = reference.clone();
    let mut changed = 0;
    for (out, (a, b)) in image
        .rgba
        .chunks_mut(4)
        .zip(reference.rgba.chunks(4).zip(actual.rgba.chunks(4)))
    {
        let moved = a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > CHANNEL_TOLERANCE);
        if moved {
            changed += 1;
            out.copy_from_slice(&[255, 0, 0, 255]);
        } else {
            for c in &mut out[..3] {
                *c = 128 + *c / 2;
            }
        }
    }
    Diff {
        size,
        changed,
        total,
        image: Some(image),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: u32 = 2360;
    const HEIGHT: u32 = 1440;

    fn page() -> Image {
        Image::new(WIDTH, HEIGHT, [250, 250, 250, 255])
    }

    #[test]
    fn the_same_render_passes() {
        let diff = compare(&page(), &page());
        assert!(diff.passes());
        assert_eq!(diff.changed, 0);
    }

    #[test]
    fn antialiasing_noise_within_the_channel_tolerance_passes() {
        let mut actual = page();
        for x in 0..WIDTH {
            actual.pixel_mut(x, 7)[1] = 250 - CHANNEL_TOLERANCE;
        }
        assert!(compare(&page(), &actual).passes());
    }

    #[test]
    fn a_one_pixel_row_change_fails_and_is_drawn_red() {
        let mut actual = page();
        for x in 0..WIDTH {
            actual.pixel_mut(x, HEIGHT / 2)[0] = 0;
        }
        let diff = compare(&page(), &actual);
        assert!(!diff.passes(), "{diff}");
        assert_eq!(diff.changed, u64::from(WIDTH));
        let mut image = diff.image.expect("same-size renders have a diff image");
        assert_eq!(image.pixel_mut(0, HEIGHT / 2), [255, 0, 0, 255]);
        assert_eq!(image.pixel_mut(0, 0), [253, 253, 253, 255]);
    }

    #[test]
    fn a_few_stray_pixels_pass() {
        let mut actual = page();
        for x in 0..100 {
            actual.pixel_mut(x * 3, x)[2] = 0;
        }
        assert!(compare(&page(), &actual).passes());
    }

    #[test]
    fn a_render_of_another_size_fails() {
        let diff = compare(&page(), &Image::new(WIDTH, HEIGHT - 2, [250, 250, 250, 255]));
        assert!(!diff.passes());
        assert!(diff.image.is_none());
        assert!(diff.to_string().contains("2360 × 1438"));
    }

    #[test]
    fn an_update_writes_only_references_that_are_missing_broken_or_differ() {
        let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("snapshot-update-{}.png", std::process::id()));
        let bytes = || std::fs::read(&path).expect("the reference is readable");
        let mut noisy = page();
        noisy.pixel_mut(5, 5)[1] = 250 - CHANNEL_TOLERANCE;
        let changed = Image::new(WIDTH, HEIGHT, [0, 0, 0, 255]);

        assert_eq!(page().update(&path), Ok(true), "a new reference is written");
        let first = bytes();
        assert_eq!(page().update(&path), Ok(false));
        assert_eq!(
            noisy.update(&path),
            Ok(false),
            "noise within the tolerance is no change"
        );
        assert_eq!(bytes(), first, "a passing reference keeps its bytes");

        assert_eq!(changed.update(&path), Ok(true));
        assert_eq!(Image::read(&path).as_ref(), Ok(&changed));
        assert_eq!(changed.update(&path), Ok(false), "a second update writes nothing");

        std::fs::write(&path, b"not a png").expect("the temp directory is writable");
        assert_eq!(changed.update(&path), Ok(true), "a broken reference is replaced");
        std::fs::remove_file(&path).expect("the reference can be removed");
    }

    #[test]
    fn an_image_survives_a_write_and_a_read() {
        let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let path = dir.join("snapshot-roundtrip.png");
        let mut image = Image::new(3, 2, [1, 2, 3, 255]);
        image.pixel_mut(2, 1).copy_from_slice(&[9, 8, 7, 128]);
        image.write(&path).expect("the temp directory is writable");
        assert_eq!(Image::read(&path), Ok(image));
    }
}
