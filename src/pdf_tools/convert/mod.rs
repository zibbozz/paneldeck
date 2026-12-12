//! Umwandeln (Entscheidung E): Bilder → PDF, Text/Markdown → PDF, PDF → .txt/.md, PDF → Bilder (PNG/JPEG) und
//! eingebettete Bilder herausziehen.

pub mod images_pdf;
pub mod pdf_images;
pub mod pdf_text;
pub mod text_pdf;

/// Papierformat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum PageSize {
    A4,
    A5,
    A3,
    Letter,
    Legal,
}

impl PageSize {
    pub const ALL: [PageSize; 5] = [PageSize::A4, PageSize::A5, PageSize::A3, PageSize::Letter, PageSize::Legal];

    /// Breite × Höhe (Hochformat) in Punkt.
    pub fn points(self) -> (f32, f32) {
        match self {
            PageSize::A4 => (595.28, 841.89),
            PageSize::A5 => (419.53, 595.28),
            PageSize::A3 => (841.89, 1190.55),
            PageSize::Letter => (612.0, 792.0),
            PageSize::Legal => (612.0, 1008.0),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PageSize::A4 => "A4",
            PageSize::A5 => "A5",
            PageSize::A3 => "A3",
            PageSize::Letter => "Letter",
            PageSize::Legal => "Legal",
        }
    }
}
