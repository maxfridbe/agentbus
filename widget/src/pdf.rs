//! PDFs, read and drawn in Rust alone (hayro: no poppler, no outside program), so every platform the panel runs on
//! (Linux, Windows, Android) shows them the same way: a page rendered to a PNG kept in the cache, then shown as a
//! picture is (zoomed, panned, paged).

use std::path::{Path, PathBuf};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use sha2::{Digest, Sha256};

/// Whether a file is a PDF: by its name, or by its first bytes
pub(crate) fn is_pdf(p: &Path) -> bool {
    if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
        return true;
    }
    let mut head = [0u8; 5];
    std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && &head == b"%PDF-"
}

/// How many pages it has (None: not a PDF hayro can read)
pub(crate) fn pages(p: &Path) -> Option<usize> {
    let pdf = Pdf::new(std::fs::read(p).ok()?).ok()?;
    let n = pdf.pages().len();
    (n > 0).then_some(n)
}

/// Where a page drawn at a scale is kept: the cache, by the file's contents
fn cached(p: &Path, page: usize, scale: f64, bytes: &[u8]) -> PathBuf {
    let h: String = Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect();
    crate::home().join(".cache/agents-widget/pdf").join(format!("{h}-p{page}-x{}.png", (scale * 10.0).round() as u32))
}

/// A page (from 0) drawn `scale` times its size in points (1.0: 72 dpi), as a PNG in the cache; kept under 4800 px
/// on its long side. Slow for a big page: call it off the panel's thread.
pub(crate) fn render(p: &Path, page: usize, scale: f64) -> Option<PathBuf> {
    let bytes = std::fs::read(p).ok()?;
    let out = cached(p, page, scale, &bytes);
    if out.exists() {
        return Some(out);
    }
    let pdf = Pdf::new(bytes).ok()?;
    let pages = pdf.pages();
    let pg = pages.get(page)?;
    let (w, h) = pg.render_dimensions();
    let s = scale.min(4800.0 / (w.max(h) as f64).max(1.0)) as f32;
    let cache = RenderCache::new();
    let pix = hayro::render(pg, &cache, &InterpreterSettings::default(), &RenderSettings::default(), &PixmapSettings { x_scale: s, y_scale: s, bg_color: WHITE });
    let png = pix.into_png().ok()?;
    std::fs::create_dir_all(out.parent()?).ok()?;
    let tmp = out.with_extension("part");
    std::fs::write(&tmp, png).ok()?;
    std::fs::rename(&tmp, &out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_page_is_drawn() {
        // a one-page PDF with a filled square, written by hand
        let body = "q 1 0 0 rg 20 20 60 60 re f Q";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offs = vec![];
        for (i, o) in objs.iter().enumerate() {
            offs.push(pdf.len());
            pdf += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let xref = pdf.len();
        pdf += &format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
        for o in offs {
            pdf += &format!("{o:010} 00000 n \n");
        }
        pdf += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1);
        let dir = std::env::temp_dir().join(format!("pdf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("square.pdf");
        std::fs::write(&f, pdf).unwrap();
        assert!(super::is_pdf(&f));
        assert_eq!(super::pages(&f), Some(1));
        let png = super::render(&f, 0, 2.0).expect("rendered");
        let img = image::open(&png).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (200, 200));
        // the square is red, the rest white (y grows down in the picture: the square is low and left)
        assert_eq!(img.get_pixel(100, 100).0[..3], [255, 0, 0]);
        assert_eq!(img.get_pixel(10, 10).0[..3], [255, 255, 255]);
        let _ = std::fs::remove_file(png);
        let _ = std::fs::remove_dir_all(dir);
    }
}
