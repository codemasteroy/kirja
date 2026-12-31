//! Draws a page of a PDF receipt for an AI assistant.
//!
//! A PDF can come from anyone, and a small one can take any amount of time, memory and stack to draw.
//! So the server starts itself again as a helper that draws one page and ends, within limits. If the
//! helper fails, the assistant gets an error and the server goes on.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::{DynamicImage, RgbImage};
use serde::{Deserialize, Serialize};

use crate::memory_limit::limit_memory;
use crate::receipt_image::{shown_part, Area, ReceiptImage, MAX_SIDE};

/// The first argument of the helper. The page and the area follow, and the PDF is in its stdin.
const HELPER_ARG: &str = "mcp-pdf-page";
const MAX_TIME: Duration = Duration::from_secs(20);
/// Pages nested in each other are drawn recursively.
const STACK_BYTES: usize = 64 * 1024 * 1024;
/// The most pixels drawn. The whole page is drawn even if only a part of it is shown.
const MAX_PIXELS: f32 = 32_000_000.0;
/// The longest side drawn. The renderer panics close to `u16::MAX`.
const MAX_DRAWN_SIDE: f32 = 65_000.0;

/// The first line of the helper's stdout. After `Page` comes the JPEG.
#[derive(Serialize, Deserialize)]
enum Answer {
    Page {
        pages: usize,
        incomplete: bool,
        width: u32,
        height: u32,
        full_width: u32,
        full_height: u32,
    },
    Error(String),
}

pub(crate) struct PdfPage {
    pub image: ReceiptImage,
    /// How many pages the PDF has.
    pub pages: usize,
    /// Something on the page could not be read, and is missing or wrong in the image.
    pub incomplete: bool,
}

/// The part of a page in `area`. `helper` is a program that calls
/// [`run_pdf_page_helper`].
pub(crate) fn pdf_page(helper: &Path, content: &[u8], page: u32, area: Area) -> Result<PdfPage> {
    let mut command = Command::new(helper);
    command
        .arg(HELPER_ARG)
        .args([page, area.left, area.top, area.right, area.bottom].map(|n| n.to_string()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().context(
        "the PDF cannot be shown, because kirja could not be started again; restart the assistant",
    )?;
    if let Some(mut stdin) = child.stdin.take() {
        // The helper reads everything before it answers. If it ended, the answer below is missing.
        let _ = stdin.write_all(content);
    }
    let output = child.wait_with_output()?;

    let line_end = output.stdout.iter().position(|b| *b == b'\n');
    let (line, jpeg) = output.stdout.split_at(line_end.unwrap_or(0));
    match serde_json::from_slice(line) {
        Ok(Answer::Page {
            pages,
            incomplete,
            width,
            height,
            full_width,
            full_height,
        }) if output.status.success() => Ok(PdfPage {
            image: ReceiptImage {
                jpeg: jpeg[1..].to_vec(),
                width,
                height,
                full_width,
                full_height,
            },
            pages,
            incomplete,
        }),
        Ok(Answer::Error(message)) => bail!(message),
        _ => bail!("the PDF is damaged or too complex to show; ask the user for the details"),
    }
}

/// Draw a page of a PDF if this process was started for that, and tell whether it was. A program that
/// calls [`crate::run_stdio_server`] must call this first, because the server starts it again.
pub fn run_pdf_page_helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != HELPER_ARG) {
        return false;
    }
    limit_memory();
    std::thread::spawn(|| {
        std::thread::sleep(MAX_TIME);
        std::process::exit(1);
    });
    let numbers: Vec<u32> = args.filter_map(|n| n.to_str()?.parse().ok()).collect();
    let drawing = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || answer(&numbers));
    // After a panic there is no answer, which is an error to the server.
    if let Ok(Ok(Ok(answer))) = drawing.map(|thread| thread.join()) {
        let _ = io::stdout().write_all(&answer);
    }
    true
}

fn answer(numbers: &[u32]) -> Result<Vec<u8>> {
    let &[page, left, top, right, bottom] = numbers else {
        bail!("wrong arguments");
    };
    let area = Area {
        left,
        top,
        right,
        bottom,
    };
    let mut content = Vec::new();
    io::stdin().read_to_end(&mut content)?;
    let (answer, jpeg) = match draw(content, page, area) {
        Ok(PdfPage {
            image,
            pages,
            incomplete,
        }) => (
            Answer::Page {
                pages,
                incomplete,
                width: image.width,
                height: image.height,
                full_width: image.full_width,
                full_height: image.full_height,
            },
            image.jpeg,
        ),
        Err(e) => (Answer::Error(e.to_string()), Vec::new()),
    };
    let mut out = serde_json::to_vec(&answer)?;
    out.push(b'\n');
    out.extend(jpeg);
    Ok(out)
}

fn draw(content: Vec<u8>, page: u32, area: Area) -> Result<PdfPage> {
    let pdf = Pdf::new(content).map_err(|e| match e {
        LoadPdfError::Decryption(_) => {
            anyhow!("the PDF needs a password; ask the user for the details")
        }
        LoadPdfError::Invalid => anyhow!("the PDF is damaged and cannot be shown"),
    })?;
    let pages = pdf.pages().len();
    let Some(page) = (page as usize)
        .checked_sub(1)
        .and_then(|page| pdf.pages().get(page))
    else {
        bail!("the PDF has no page {page}; it has {pages}");
    };

    let (width, height) = page.render_dimensions();
    let side = |length: f32, from: u32, to: u32| length * (to.saturating_sub(from)) as f32 / 100.0;
    let shown = side(width, area.left, area.right).max(side(height, area.top, area.bottom));
    // The part gets the most pixels that can be sent, if the whole page is not too large then.
    let scale = (MAX_SIDE as f32 / shown)
        .min((MAX_PIXELS / width / height).sqrt())
        .min(MAX_DRAWN_SIDE / width.max(height));
    if !(width > 0.0 && height > 0.0 && scale.is_finite() && scale > 0.0) {
        bail!("the page has no size and cannot be shown");
    }
    // The size of the picture is rounded down when drawn. The extra tenth of a pixel keeps it at the
    // nearest whole number, and at least 1.
    let fitted = |length: f32| ((length * scale).round().max(1.0) + 0.1) / length;
    let size = PixmapSettings {
        x_scale: fitted(width),
        y_scale: fitted(height),
        bg_color: WHITE,
    };
    let incomplete = Arc::new(AtomicBool::new(false));
    let (unread, unknown) = (incomplete.clone(), incomplete.clone());
    let interpreter = InterpreterSettings {
        warning_sink: Arc::new(move |warning| {
            // An unticked box in a form often has no picture, and nothing is missing then.
            if !matches!(warning, InterpreterWarning::UnresolvedAnnotationAppearance) {
                unread.store(true, Relaxed);
            }
        }),
        // Tables for text in some fonts, mostly East Asian ones, that are not in the PDF.
        cmap_resolver: Arc::new(move |_| {
            unknown.store(true, Relaxed);
            None
        }),
        ..Default::default()
    };
    let drawn = hayro::render(
        page,
        &RenderCache::new(),
        &interpreter,
        &RenderSettings::default(),
        &size,
    );
    // The background is opaque, so there is no transparency to undo.
    let rgb = drawn.data().iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let image = RgbImage::from_raw(drawn.width().into(), drawn.height().into(), rgb)
        .context("the page was not drawn")?;
    drop(drawn);
    Ok(PdfPage {
        image: shown_part(DynamicImage::ImageRgb8(image), area)?,
        pages,
        incomplete: incomplete.load(Relaxed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Area = Area {
        left: 0,
        top: 0,
        right: 100,
        bottom: 100,
    };

    /// A PDF with an empty page and then one that is red above blue.
    fn two_pages(media_box: &str) -> Vec<u8> {
        pdf(
            media_box,
            "1 0 0 rg 0 200 300 200 re f 0 0 1 rg 0 0 300 200 re f",
        )
    }

    /// A PDF with an empty page and then one with `drawing`, which can use the damaged image `I` and
    /// the font `F` that needs a table from outside.
    fn pdf(media_box: &str, drawing: &str) -> Vec<u8> {
        format!(
            "%PDF-1.4\n\
             1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
             2 0 obj <</Type/Pages/Count 2/Kids[3 0 R 4 0 R]/MediaBox[{media_box}]>> endobj\n\
             3 0 obj <</Type/Page/Parent 2 0 R>> endobj\n\
             4 0 obj <</Type/Page/Parent 2 0 R/Contents 5 0 R/Resources<<\
             /XObject<</I 6 0 R>>/Font<</F 7 0 R>>>>>> endobj\n\
             5 0 obj <</Length {}>> stream\n{drawing}\nendstream endobj\n\
             6 0 obj <</Type/XObject/Subtype/Image/Width 9/Height 9/ColorSpace/DeviceGray\
             /BitsPerComponent 8/Filter/DCTDecode/Length 4>> stream\njunk\nendstream endobj\n\
             7 0 obj <</Type/Font/Subtype/Type0/BaseFont/X/Encoding/UniGB-UCS2-H\
             /DescendantFonts[<</Type/Font/Subtype/CIDFontType0/BaseFont/X\
             /CIDSystemInfo<</Registry(Adobe)/Ordering(GB1)/Supplement 2>>>>]>> endobj\n\
             trailer <</Root 1 0 R>>\n%%EOF\n",
            drawing.len()
        )
        .into_bytes()
    }

    fn pixels(image: &ReceiptImage) -> RgbImage {
        image::load_from_memory(&image.jpeg).unwrap().to_rgb8()
    }

    #[test]
    fn a_page_and_a_part_of_it_are_drawn() {
        let page = draw(two_pages("0 0 300 400"), 1, WHOLE).unwrap();
        assert!(!page.incomplete);
        let (first, pages) = (page.image, page.pages);
        assert_eq!((pages, first.width, first.height), (2, 1500, 2000));
        assert!(pixels(&first).pixels().all(|p| p.0 == [255; 3]));

        let second = draw(two_pages("0 0 300 400"), 2, WHOLE).unwrap();
        assert!(!second.incomplete);
        let drawn = pixels(&second.image);
        assert!(drawn.get_pixel(700, 100)[0] > 200 && drawn.get_pixel(700, 1900)[2] > 200);

        let bottom = Area { top: 50, ..WHOLE };
        let part = draw(two_pages("0 0 300 400"), 2, bottom).unwrap().image;
        // The part is drawn larger, not only cut out.
        assert_eq!((part.width, part.height), (2000, 1334));
        let mut drawn = pixels(&part);
        // The colours mix at the edge.
        let below = image::imageops::crop(&mut drawn, 0, 10, 2000, 1300).to_image();
        assert!(below.pixels().all(|p| p[0] < 60 && p[2] > 200));
    }

    #[test]
    fn what_cannot_be_read_on_a_page_is_told() {
        for drawing in [
            "300 0 0 400 0 0 cm /I Do",
            "BT /F 20 Tf 9 9 Td <4E004E8C> Tj ET",
        ] {
            let page = draw(pdf("0 0 300 400", drawing), 2, WHOLE).unwrap();
            assert!(page.incomplete, "{drawing}");
        }
    }

    #[test]
    fn an_unticked_box_is_not_missing() {
        let page = String::from_utf8(pdf("0 0 300 400", "")).unwrap().replace(
            "/Contents 5 0 R",
            "/Contents 5 0 R/Annots[<</Type/Annot/Subtype/Widget/FT/Btn/Rect[9 9 20 20]\
             /AS/Off/AP<</N<</Yes 5 0 R>>>>>>]",
        );
        assert!(page.contains("/AS/Off"));
        assert!(!draw(page.into_bytes(), 2, WHOLE).unwrap().incomplete);
    }

    #[test]
    fn a_page_of_any_size_fits() {
        for media_box in [
            "0 0 1 1000000",
            "0 0 9000000 2",
            "0 0 0.001 0.001",
            "0 0 0 0",
        ] {
            for bottom in [1, 100] {
                let area = Area { bottom, ..WHOLE };
                let image = draw(two_pages(media_box), 1, area).unwrap().image;
                assert!(image.width.max(image.height) <= MAX_SIDE, "{media_box}");
            }
        }
    }

    #[test]
    fn missing_pages_and_damaged_files_are_errors() {
        for page in [0, 3, u32::MAX] {
            let error = draw(two_pages("0 0 300 400"), page, WHOLE).err().unwrap();
            assert!(error.to_string().contains("it has 2"), "{error}");
        }
        for bad in [&b""[..], b"%PDF-1.4\n%%EOF\n", b"junk"] {
            assert!(draw(bad.to_vec(), 1, WHOLE).is_err());
        }
    }
}
