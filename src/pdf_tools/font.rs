//! Eingebettete TrueType-Schriften für erzeugte PDFs (Text/Markdown → PDF, OCR-Textebene).
//!
//! Mitgeliefert und ohnehin im Programm (über eframe `default_fonts`, Crate `epaint_default_fonts`): **Ubuntu Light**
//! (Fließtext, Ubuntu Font Licence) und **Hack** (Code, MIT/Bitstream Vera). Eingebettet wird als Type0/CIDFontType2
//! mit `Identity-H` und nur den benutzten Glyphen (Teilmenge über `subsetter`), dazu eine `ToUnicode`-Tabelle, damit
//! Kopieren und Suchen im Ergebnis den richtigen Text liefern.

use super::{Result, ToolError};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use std::collections::BTreeMap;

/// Welche mitgelieferte Schrift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// Proportionale Schrift (Ubuntu Light).
    Sans,
    /// Festbreitenschrift (Hack).
    Mono,
}

impl Face {
    fn data(self) -> &'static [u8] {
        match self {
            Face::Sans => epaint_default_fonts::UBUNTU_LIGHT,
            Face::Mono => epaint_default_fonts::HACK_REGULAR,
        }
    }

    fn base_name(self) -> &'static str {
        match self {
            Face::Sans => "Ubuntu-Light",
            Face::Mono => "Hack-Regular",
        }
    }
}

/// Eine Schrift während des Erzeugens: merkt sich benutzte Glyphen, ihre Breiten und ihren Text.
pub struct PdfFont {
    face: Face,
    ttf: ttf_parser::Face<'static>,
    upem: f32,
    remap: subsetter::GlyphRemapper,
    /// Neue Glyphennummer → Breite in 1/1000 em.
    widths: BTreeMap<u16, u32>,
    /// Neue Glyphennummer → Text (für `ToUnicode`).
    unicode: BTreeMap<u16, String>,
    /// Zeichen, die die Schrift nicht hat (als „?“ gesetzt).
    missing: usize,
    fallback: u16,
}

impl PdfFont {
    pub fn new(face: Face) -> Self {
        let ttf = ttf_parser::Face::parse(face.data(), 0).expect("bundled font parses");
        let upem = ttf.units_per_em() as f32;
        let fallback = ttf.glyph_index('?').map(|g| g.0).unwrap_or(0);
        PdfFont { face, ttf, upem, remap: subsetter::GlyphRemapper::new(), widths: BTreeMap::new(), unicode: BTreeMap::new(), missing: 0, fallback }
    }

    /// Glyphe für ein Zeichen (Tabulator/Steuerzeichen → Leerzeichen; fehlt sie: „?“).
    fn glyph(&self, c: char) -> (u16, bool) {
        let c = if c == '\t' || c.is_control() { ' ' } else { c };
        match self.ttf.glyph_index(c) {
            Some(g) => (g.0, true),
            None => (self.fallback, false),
        }
    }

    fn advance(&self, gid: u16) -> f32 {
        self.ttf.glyph_hor_advance(ttf_parser::GlyphId(gid)).unwrap_or(0) as f32 / self.upem
    }

    /// Breite eines Textes in Punkt bei Schriftgröße `size`.
    pub fn width(&self, text: &str, size: f32) -> f32 {
        text.chars().map(|c| self.advance(self.glyph(c).0)).sum::<f32>() * size
    }

    /// Oberlänge (positiv) in Punkt.
    pub fn ascent(&self, size: f32) -> f32 {
        self.ttf.ascender() as f32 / self.upem * size
    }

    /// Unterlänge (negativ) in Punkt.
    pub fn descent(&self, size: f32) -> f32 {
        self.ttf.descender() as f32 / self.upem * size
    }

    /// Text als Folge 2-Byte-Codes (neue Glyphennummern) für einen Hex-String; merkt benutzte Glyphen.
    pub fn encode(&mut self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len() * 2);
        for c in text.chars() {
            let (old, found) = self.glyph(c);
            if !found {
                self.missing += 1;
            }
            let new = self.remap.remap(old);
            if !self.widths.contains_key(&new) {
                self.widths.insert(new, (self.advance(old) * 1000.0).round() as u32);
            }
            if found || old == self.fallback {
                let shown = if c == '\t' || c.is_control() { ' ' } else if found { c } else { '?' };
                self.unicode.entry(new).or_insert_with(|| shown.to_string());
            }
            out.extend_from_slice(&new.to_be_bytes());
        }
        out
    }

    /// Wie viele Zeichen fehlten (als „?“ gesetzt).
    pub fn missing(&self) -> usize {
        self.missing
    }

    /// Wurde die Schrift benutzt?
    pub fn used(&self) -> bool {
        !self.widths.is_empty()
    }

    /// Schrift einbetten; liefert das Type0-Schriftwörterbuch.
    pub fn embed(&self, doc: &mut Document) -> Result<ObjectId> {
        let data = subsetter::subset(self.face.data(), 0, &self.remap).map_err(|e| ToolError(format!("font subset: {e:?}")))?;
        let tag = subset_tag(&self.widths);
        let name = format!("{tag}+{}", self.face.base_name());
        let s = 1000.0 / self.upem;
        let bb = self.ttf.global_bounding_box();
        let bbox: Vec<Object> = [bb.x_min, bb.y_min, bb.x_max, bb.y_max].iter().map(|&v| Object::Integer((v as f32 * s).round() as i64)).collect();
        let cap = self.ttf.capital_height().unwrap_or(self.ttf.ascender());
        let mut file = Stream::new(dictionary! { "Length1" => data.len() as i64 }, data);
        let _ = file.compress();
        let file_id = doc.add_object(file);
        let fd = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => Object::Name(name.clone().into_bytes()),
            "Flags" => 4,
            "FontBBox" => bbox,
            "ItalicAngle" => 0,
            "Ascent" => (self.ttf.ascender() as f32 * s).round() as i64,
            "Descent" => (self.ttf.descender() as f32 * s).round() as i64,
            "CapHeight" => (cap as f32 * s).round() as i64,
            "StemV" => 80,
            "FontFile2" => file_id,
        });
        // Breiten: die neuen Nummern sind lückenlos ab 0.
        let n = self.remap.num_gids();
        let ws: Vec<Object> = (0..n).map(|g| Object::Integer(*self.widths.get(&g).unwrap_or(&0) as i64)).collect();
        let cid = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => Object::Name(name.clone().into_bytes()),
            "CIDSystemInfo" => dictionary! { "Registry" => Object::string_literal("Adobe"), "Ordering" => Object::string_literal("Identity"), "Supplement" => 0 },
            "FontDescriptor" => fd,
            "DW" => 1000,
            "W" => vec![Object::Integer(0), Object::Array(ws)],
            "CIDToGIDMap" => "Identity",
        });
        let mut tu = Stream::new(dictionary! {}, to_unicode_cmap(&self.unicode).into_bytes());
        let _ = tu.compress();
        let tu_id = doc.add_object(tu);
        Ok(doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(name.into_bytes()),
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![Object::Reference(cid)],
            "ToUnicode" => tu_id,
        }))
    }
}

/// Sechs Großbuchstaben als Kennung der Teilmenge (aus den benutzten Glyphen, stabil).
fn subset_tag(widths: &BTreeMap<u16, u32>) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for (g, w) in widths {
        for b in g.to_le_bytes().iter().chain(w.to_le_bytes().iter()) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    (0..6).map(|i| (b'A' + ((h >> (i * 5)) % 26) as u8) as char).collect()
}

/// `ToUnicode`-CMap: Code (2 Byte) → UTF-16BE.
pub fn to_unicode_cmap(map: &BTreeMap<u16, String>) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<(&u16, &String)> = map.iter().collect();
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (g, text) in chunk {
            let hex: String = text.encode_utf16().map(|u| format!("{u:04X}")).collect();
            s.push_str(&format!("<{g:04X}> <{hex}>\n"));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

/// Bytes als Hex-String-Operand `<…>` für Inhaltsströme.
pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2 + 2);
    s.push('<');
    for b in bytes {
        s.push_str(&format!("{b:02X}"));
    }
    s.push('>');
    s
}
