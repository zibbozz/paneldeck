//! Textblöcke in PNG-Dateien (#483): Paneldeck schreibt in jedes erzeugte Bild den A1111-kompatiblen Block `parameters`
//! (Infotext) und den Block `paneldeck` mit allen Parametern als JSON. Gelesen werden `tEXt`, `iTXt` (unkomprimiert und
//! komprimiert) und `zTXt` – so übernimmt ein hineingezogenes Bild seine Parameter, auch aus A1111. Die Bilddaten selbst
//! bleiben unverändert (nur Blöcke vor `IEND` werden ergänzt bzw. ersetzt).

pub const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// Name des A1111-Blocks.
pub const KEY_PARAMETERS: &str = "parameters";
/// Name des eigenen JSON-Blocks.
pub const KEY_PANELDECK: &str = "paneldeck";
/// Größter Textblock, der gelesen wird.
const MAX_TEXT: usize = 4 << 20;

/// CRC-32 (ISO-HDLC, wie PNG sie verlangt).
pub fn crc32(parts: &[&[u8]]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for p in parts {
        for b in *p {
            c = t[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

/// Ein Block: Art und Daten (Stelle im Puffer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub kind: [u8; 4],
    /// Beginn des ganzen Blocks (Länge) im Puffer.
    pub start: usize,
    /// Ende (nach der Prüfsumme).
    pub end: usize,
    pub data: std::ops::Range<usize>,
}

/// Blöcke einer PNG-Datei (ohne Prüfung der Prüfsummen; `None` = keine PNG oder kaputt).
pub fn chunks(png: &[u8]) -> Option<Vec<Chunk>> {
    if png.len() < 8 || png[..8] != SIGNATURE {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 8;
    while i + 12 <= png.len() {
        let len = u32::from_be_bytes(png[i..i + 4].try_into().ok()?) as usize;
        let kind: [u8; 4] = png[i + 4..i + 8].try_into().ok()?;
        let data = i + 8..i.checked_add(8)?.checked_add(len)?;
        let end = data.end.checked_add(4)?;
        if end > png.len() {
            return None;
        }
        out.push(Chunk { kind, start: i, end, data });
        i = end;
        if &kind == b"IEND" {
            return Some(out);
        }
    }
    None
}

/// Breite und Höhe aus `IHDR`.
pub fn size(png: &[u8]) -> Option<(u32, u32)> {
    let c = chunks(png)?.into_iter().next().filter(|c| &c.kind == b"IHDR")?;
    let d = &png[c.data];
    (d.len() >= 8).then(|| (u32::from_be_bytes(d[0..4].try_into().unwrap_or_default()), u32::from_be_bytes(d[4..8].try_into().unwrap_or_default())))
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, MAX_TEXT).ok()
}

/// Alle Textblöcke als (Schlüssel, Text). Latin-1 in `tEXt`/`zTXt` wird richtig gewandelt, `iTXt` ist UTF-8.
pub fn texts(png: &[u8]) -> Vec<(String, String)> {
    let Some(cs) = chunks(png) else { return Vec::new() };
    let latin1 = |b: &[u8]| b.iter().map(|&c| c as char).collect::<String>();
    let mut out = Vec::new();
    for c in cs {
        let d = &png[c.data.clone()];
        if d.len() > MAX_TEXT {
            continue;
        }
        let Some(z) = d.iter().position(|&b| b == 0) else { continue };
        let key = latin1(&d[..z]);
        let rest = &d[z + 1..];
        let text = match &c.kind {
            b"tEXt" => Some(latin1(rest)),
            b"zTXt" => rest.split_first().and_then(|(_, comp)| inflate(comp)).map(|v| latin1(&v)),
            b"iTXt" => {
                // Kompressions-Flag, Methode, Sprache\0, übersetzter Schlüssel\0, Text
                if rest.len() < 2 {
                    None
                } else {
                    let flag = rest[0];
                    let r = &rest[2..];
                    let l1 = r.iter().position(|&b| b == 0);
                    let r = l1.map(|i| &r[i + 1..]);
                    let r = r.and_then(|r| r.iter().position(|&b| b == 0).map(|i| &r[i + 1..]));
                    r.and_then(|t| if flag == 1 { inflate(t) } else { Some(t.to_vec()) }).map(|v| String::from_utf8_lossy(&v).into_owned())
                }
            }
            _ => None,
        };
        if let Some(t) = text {
            out.push((key, t));
        }
    }
    out
}

/// Text eines Schlüssels (der erste).
pub fn text(png: &[u8], key: &str) -> Option<String> {
    texts(png).into_iter().find(|(k, _)| k == key).map(|(_, t)| t)
}

fn chunk_bytes(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(data.len() + 12);
    v.extend((data.len() as u32).to_be_bytes());
    v.extend(kind);
    v.extend(data);
    v.extend(crc32(&[kind, data]).to_be_bytes());
    v
}

/// Textblock bauen: `tEXt`, wenn der Text reines Latin-1 ohne Nullzeichen ist, sonst `iTXt` (UTF-8, unkomprimiert).
pub fn text_chunk(key: &str, text: &str) -> Vec<u8> {
    let key: String = key.chars().filter(|c| (*c as u32) < 256 && *c != '\0').take(79).collect();
    let mut d: Vec<u8> = key.chars().map(|c| c as u8).collect();
    d.push(0);
    if text.chars().all(|c| (c as u32) < 256 && c != '\0') {
        d.extend(text.chars().map(|c| c as u8));
        chunk_bytes(b"tEXt", &d)
    } else {
        d.extend([0, 0, 0, 0]); // keine Kompression, Methode 0, keine Sprache, kein übersetzter Schlüssel
        d.extend(text.replace('\0', "").as_bytes());
        chunk_bytes(b"iTXt", &d)
    }
}

/// Textblöcke setzen: vorhandene mit denselben Schlüsseln entfernen, die neuen vor `IEND` einfügen.
pub fn with_texts(png: &[u8], items: &[(&str, &str)]) -> Option<Vec<u8>> {
    let cs = chunks(png)?;
    let mut out = Vec::with_capacity(png.len() + items.iter().map(|(_, t)| t.len() + 32).sum::<usize>());
    out.extend(SIGNATURE);
    for c in &cs {
        let is_text = matches!(&c.kind, b"tEXt" | b"iTXt" | b"zTXt");
        if is_text {
            let d = &png[c.data.clone()];
            let key = d.iter().position(|&b| b == 0).map(|z| d[..z].iter().map(|&b| b as char).collect::<String>()).unwrap_or_default();
            if items.iter().any(|(k, _)| *k == key) {
                continue;
            }
        }
        if &c.kind == b"IEND" {
            for (k, t) in items {
                out.extend(text_chunk(k, t));
            }
        }
        out.extend(&png[c.start..c.end]);
    }
    Some(out)
}

/// Alle Textblöcke (`tEXt`, `iTXt`, `zTXt`) entfernen („Ohne Metadaten exportieren“); Bilddaten bleiben unverändert.
pub fn without_texts(png: &[u8]) -> Option<Vec<u8>> {
    let cs = chunks(png)?;
    let mut out = Vec::with_capacity(png.len());
    out.extend(SIGNATURE);
    for c in &cs {
        if !matches!(&c.kind, b"tEXt" | b"iTXt" | b"zTXt") {
            out.extend(&png[c.start..c.end]);
        }
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Kleine echte PNG (2×1, RGB) über die `image`-Crate.
    pub(crate) fn tiny_png() -> Vec<u8> {
        let img = image::RgbImage::from_raw(2, 1, vec![255, 0, 0, 0, 0, 255]).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn crc_matches_the_png_reference() {
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }

    #[test]
    fn text_blocks_are_written_replaced_and_read_back() {
        let png = tiny_png();
        assert_eq!(size(&png), Some((2, 1)));
        let a = with_texts(&png, &[(KEY_PARAMETERS, "a cat\nSteps: 20"), (KEY_PANELDECK, "{\"prompt\":\"Katze – ü 猫\"}")]).unwrap();
        assert_eq!(text(&a, KEY_PARAMETERS).as_deref(), Some("a cat\nSteps: 20"));
        assert_eq!(text(&a, KEY_PANELDECK).as_deref(), Some("{\"prompt\":\"Katze – ü 猫\"}"), "UTF-8 über iTXt");
        // ersetzen statt doppeln
        let b = with_texts(&a, &[(KEY_PARAMETERS, "dog")]).unwrap();
        let t = texts(&b);
        assert_eq!(t.iter().filter(|(k, _)| k == KEY_PARAMETERS).count(), 1);
        assert_eq!(text(&b, KEY_PARAMETERS).as_deref(), Some("dog"));
        assert!(text(&b, KEY_PANELDECK).is_some(), "andere bleiben");
        // die Datei bleibt ein gültiges Bild mit gültigen Prüfsummen
        let img = image::load_from_memory(&b).unwrap();
        assert_eq!((img.width(), img.height()), (2, 1));
        for c in chunks(&b).unwrap() {
            let crc = u32::from_be_bytes(b[c.end - 4..c.end].try_into().unwrap());
            assert_eq!(crc, crc32(&[&c.kind, &b[c.data.clone()]]), "{:?}", std::str::from_utf8(&c.kind));
        }
        let bare = without_texts(&b).unwrap();
        assert!(texts(&bare).is_empty());
        assert_eq!(image::load_from_memory(&bare).unwrap().width(), 2);
        assert!(chunks(b"not a png").is_none());
        assert!(chunks(&b[..b.len() - 5]).is_none(), "abgeschnitten");
    }

    #[test]
    fn compressed_text_blocks_from_other_programs_are_read() {
        let png = tiny_png();
        let comp = miniz_oxide::deflate::compress_to_vec_zlib(b"from zTXt", 6);
        let mut z = b"parameters\0\0".to_vec();
        z.extend(&comp);
        let mut i = b"Comment\0\x01\0en\0\0".to_vec();
        i.extend(miniz_oxide::deflate::compress_to_vec_zlib("ünïcode".as_bytes(), 6));
        let cs = chunks(&png).unwrap();
        let iend = cs.last().unwrap().start;
        let mut out = png[..iend].to_vec();
        out.extend(chunk_bytes(b"zTXt", &z));
        out.extend(chunk_bytes(b"iTXt", &i));
        out.extend(&png[iend..]);
        assert_eq!(text(&out, "parameters").as_deref(), Some("from zTXt"));
        assert_eq!(text(&out, "Comment").as_deref(), Some("ünïcode"));
    }
}
