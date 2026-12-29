//! Tests der Bildansicht (#522): Erkennung, Formate, Animation, ICO-/TIFF-Seiten, HDR, SVG, Speichergrenze, Metadaten.

use super::*;
use std::io::Cursor;

const MEM: u64 = 256 << 20;

fn png_bytes(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(px));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

fn still(l: &Loaded) -> &Pyramid {
    match &l.content {
        Content::Still(p) => &**p,
        _ => panic!("kein Einzelbild"),
    }
}

#[test]
fn sniff_goes_by_content_not_extension() {
    let png = png_bytes(2, 2, [1, 2, 3, 255]);
    assert_eq!(sniff(&png, None), Some(Format::Png));
    // Falsche Endung: der Inhalt entscheidet.
    assert_eq!(sniff(&png, Some(Path::new("x.txt"))), Some(Format::Png));
    assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0], None), Some(Format::Jpeg));
    assert_eq!(sniff(b"GIF89a\x01\x00", None), Some(Format::Gif));
    assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8 ", None), Some(Format::WebP));
    assert_eq!(sniff(b"RIFF\x10\0\0\0WAVEfmt ", None), None, "WAV ist kein Bild");
    assert_eq!(sniff(b"qoif\0\0\0\x01", None), Some(Format::Qoi));
    assert_eq!(sniff(b"II*\0\x08\0\0\0", None), Some(Format::Tiff));
    assert_eq!(sniff(b"#?RADIANCE\nFORMAT", None), Some(Format::Hdr));
    assert_eq!(sniff(&[0x76, 0x2F, 0x31, 0x01, 2, 0, 0, 0], None), Some(Format::Exr));
    assert_eq!(sniff(b"DDS \x7c\0\0\0", None), Some(Format::Dds));
    // Schwache Kennungen brauchen die Endung bzw. einen plausiblen Kopf.
    assert_eq!(sniff(b"BM hallo, das ist nur ein Text", None), None);
    let mut bmp = vec![b'B', b'M'];
    bmp.extend([0u8; 12]);
    bmp.extend(40u32.to_le_bytes());
    assert_eq!(sniff(&bmp, None), Some(Format::Bmp));
    let ico = [0u8, 0, 1, 0, 1, 0, 16, 16];
    assert_eq!(sniff(&ico, Some(Path::new("a.ico"))), Some(Format::Ico));
    assert_eq!(sniff(&ico, Some(Path::new("a.bin"))), None);
    assert_eq!(sniff(b"P6 2 2 255 ", Some(Path::new("a.ppm"))), Some(Format::Pnm));
    assert_eq!(sniff(b"P6 2 2 255 ", Some(Path::new("a.txt"))), None, "Text mit P6 ist kein Bild");
    assert_eq!(sniff(&[0u8; 40], Some(Path::new("a.tga"))), Some(Format::Tga));
    // Textdateien
    assert_eq!(sniff(b"hello world", None), None);
    assert_eq!(sniff(b"", None), None);
}

#[test]
fn sniff_svg_needs_svg_root() {
    assert_eq!(sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>", None), Some(Format::Svg));
    assert_eq!(sniff(b"<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE svg PUBLIC \"x\" \"y\">\n<svg width=\"1\"/>", None), Some(Format::Svg));
    assert_eq!(sniff(b"\xEF\xBB\xBF<svg/>", None), Some(Format::Svg));
    assert_eq!(sniff(b"<html><svg></svg></html>", None), None);
    assert_eq!(sniff(b"<svgfoo/>", None), None);
    assert_eq!(sniff(b"<?xml version=\"1.0\"?><note/>", None), None);
}

#[test]
fn png_opens_with_levels_and_info() {
    let bytes = png_bytes(300, 200, [10, 20, 30, 255]);
    let l = open_bytes(&bytes, None, 0, MEM).unwrap();
    assert_eq!((l.format, l.info.w, l.info.h, l.info.format), (Format::Png, 300, 200, "PNG"));
    assert_eq!(l.info.file_bytes, bytes.len() as u64);
    assert!(l.info.color.contains("RGBA"), "{}", l.info.color);
    let p = still(&l);
    assert_eq!(p.levels[0].rgba[..4], [10, 20, 30, 255]);
    assert!(p.levels.len() >= 2);
}

#[test]
fn broken_unknown_and_too_big() {
    assert_eq!(open_bytes(b"just some text", None, 0, MEM).err(), Some(Error::Unsupported));
    assert!(Error::Unsupported.offer_text());
    let mut broken = png_bytes(8, 8, [0, 0, 0, 255]);
    broken.truncate(40);
    broken.extend([0xAB; 20]);
    let e = open_bytes(&broken, None, 0, MEM).err().unwrap();
    assert!(matches!(e, Error::Broken(_)), "{e:?}");
    assert!(e.offer_text());
    // Speichergrenze: aus der Größe im Kopf, vor dem Dekodieren.
    let big = png_bytes(500, 500, [0, 0, 0, 255]);
    let e = open_bytes(&big, None, 0, 100_000).err().unwrap();
    match e {
        Error::TooBig { need, limit } => assert!(need > limit && limit == 100_000),
        o => panic!("{o:?}"),
    }
    assert!(!Error::TooBig { need: 1, limit: 1 }.offer_text());
    assert!(Error::TooBig { need: 5 << 20, limit: 1 << 20 }.text(crate::state::Lang::De).contains("5 MB"));
}

#[test]
fn gif_animation_has_frames_and_delays() {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame};
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        enc.set_repeat(Repeat::Infinite).unwrap();
        for (i, d) in [0u32, 50, 200].iter().enumerate() {
            let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([i as u8 * 100, 0, 0, 255]));
            enc.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(*d, 1))).unwrap();
        }
    }
    let l = open_bytes(&out, None, 0, MEM).unwrap();
    match &l.content {
        Content::Anim { w, h, frames, truncated } => {
            assert_eq!((*w, *h, frames.len(), *truncated), (4, 3, 3, false));
            // 0 ms gilt wie im Browser als 100 ms; sonst unverändert (GIF zählt in 10 ms).
            assert_eq!(frames[0].delay_ms, 100);
            assert!(frames[2].delay_ms >= 190 && frames[2].delay_ms <= 210, "{}", frames[2].delay_ms);
        }
        _ => panic!("keine Animation"),
    }
    // Ein Einzelbild-GIF ist ein gewöhnliches Bild.
    let mut one = Vec::new();
    image::RgbaImage::from_pixel(3, 3, image::Rgba([0, 0, 255, 255])).write_to(&mut Cursor::new(&mut one), image::ImageFormat::Gif).unwrap();
    assert!(matches!(open_bytes(&one, None, 0, MEM).unwrap().content, Content::Still(_)));
}

#[test]
fn animation_is_cut_at_the_memory_limit() {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame};
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        for i in 0..10u8 {
            let img = image::RgbaImage::from_pixel(50, 50, image::Rgba([i * 10, 0, 0, 255]));
            enc.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(100, 1))).unwrap();
        }
    }
    // Ein Einzelbild = 10 000 Byte; Grenze 100 000 → die Hälfte (50 000) für Einzelbilder = 5.
    let l = open_bytes(&out, None, 0, 100_000).unwrap();
    match &l.content {
        Content::Anim { frames, truncated, .. } => {
            assert!(*truncated && frames.len() < 10 && frames.len() >= 2, "{}", frames.len());
        }
        _ => panic!("keine Animation"),
    }
    assert!(l.info.notes.iter().any(|n| n.contains("abgeschnitten") || n.contains("cut short")));
}

fn ico_with(sizes: &[u32]) -> Vec<u8> {
    let imgs: Vec<Vec<u8>> = sizes.iter().map(|s| png_bytes(*s, *s, [*s as u8, 0, 0, 255])).collect();
    let mut f = vec![0, 0, 1, 0];
    f.extend((sizes.len() as u16).to_le_bytes());
    let mut off = 6 + 16 * sizes.len();
    for (s, d) in sizes.iter().zip(&imgs) {
        f.extend([*s as u8, *s as u8, 0, 0]);
        f.extend(1u16.to_le_bytes());
        f.extend(32u16.to_le_bytes());
        f.extend((d.len() as u32).to_le_bytes());
        f.extend((off as u32).to_le_bytes());
        off += d.len();
    }
    for d in &imgs {
        f.extend(d);
    }
    f
}

#[test]
fn ico_lists_sizes_largest_first_and_opens_each() {
    let ico = ico_with(&[16, 48, 32]);
    let p = Path::new("x.ico");
    let l = open_bytes(&ico, Some(p), 0, MEM).unwrap();
    assert_eq!(l.format, Format::Ico);
    assert_eq!(l.pages.iter().map(|p| (p.w, p.h)).collect::<Vec<_>>(), [(48, 48), (32, 32), (16, 16)]);
    assert_eq!((l.info.w, l.info.h, l.page), (48, 48, 0));
    let l2 = open_bytes(&ico, Some(p), 2, MEM).unwrap();
    assert_eq!((l2.info.w, l2.info.h, l2.page), (16, 16, 2));
    assert_eq!(still(&l2).levels[0].rgba[0], 16);
    // Seite außerhalb: letzte.
    assert_eq!(open_bytes(&ico, Some(p), 99, MEM).unwrap().info.w, 16);
    // Kaputtes Verzeichnis (Eintrag zeigt hinter das Dateiende): ausgelassen, kein Absturz.
    let mut bad = ico.clone();
    bad[6 + 12..6 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(decode::ico_entries(&bad).len(), 2);
}

#[test]
fn tiff_pages_are_listed_and_selectable() {
    use tiff::encoder::{colortype, TiffEncoder};
    let mut buf = Cursor::new(Vec::new());
    {
        let mut enc = TiffEncoder::new(&mut buf).unwrap();
        enc.write_image::<colortype::RGB8>(4, 2, &[200u8; 4 * 2 * 3]).unwrap();
        enc.write_image::<colortype::Gray8>(3, 3, &[7u8; 9]).unwrap();
    }
    let bytes = buf.into_inner();
    let l = open_bytes(&bytes, None, 0, MEM).unwrap();
    assert_eq!(l.format, Format::Tiff);
    assert_eq!((l.info.w, l.info.h, l.pages.len()), (4, 2, 2));
    assert_eq!(still(&l).levels[0].rgba[..4], [200, 200, 200, 255]);
    let l1 = open_bytes(&bytes, None, 1, MEM).unwrap();
    assert_eq!((l1.info.w, l1.info.h, l1.page), (3, 3, 1));
    assert_eq!(still(&l1).levels[0].rgba[..4], [7, 7, 7, 255]);
    // Eine Seite: keine Seitenleiste.
    let mut one = Cursor::new(Vec::new());
    TiffEncoder::new(&mut one).unwrap().write_image::<colortype::RGBA8>(2, 2, &[1u8; 16]).unwrap();
    assert!(open_bytes(&one.into_inner(), None, 0, MEM).unwrap().pages.is_empty());
}

#[test]
fn hdr_is_tonemapped_by_exposure_only_in_the_view() {
    use image::codecs::hdr::HdrEncoder;
    let px = vec![image::Rgb([0.25f32, 0.25, 0.25]); 4 * 4];
    let mut out = Vec::new();
    HdrEncoder::new(&mut out).encode(&px, 4, 4).unwrap();
    let l = open_bytes(&out, None, 0, MEM).unwrap();
    assert_eq!((l.format, l.info.w, l.info.h), (Format::Hdr, 4, 4));
    let Content::Hdr(h) = &l.content else { panic!("kein HDR") };
    let dark = decode::render_hdr(h, 0.0).levels[0].rgba[0];
    let bright = decode::render_hdr(h, 2.0).levels[0].rgba[0];
    assert!(bright > dark, "{dark} {bright}");
    assert_eq!(decode::render_hdr(h, 8.0).levels[0].rgba[..4], [255, 255, 255, 255]);
    // 0,25 · 2⁻⁸ ≈ 0,001 linear → sRGB ≈ 0,0126 → 3
    assert!(decode::render_hdr(h, -8.0).levels[0].rgba[0] <= 4);
}

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 40 20"><rect width="40" height="20" fill="#ff0000"/></svg>"##;

#[test]
fn svg_renders_at_any_scale() {
    let l = open_bytes(SVG.as_bytes(), None, 0, MEM).unwrap();
    assert_eq!((l.format, l.info.w, l.info.h), (Format::Svg, 40, 20));
    let Content::Svg(d) = &l.content else { panic!("kein SVG") };
    let (w, h, rgba, used) = d.render(4.0, 8192, MEM).unwrap();
    assert_eq!((w, h, used), (160, 80, 4.0));
    assert_eq!(rgba[..4], [255, 0, 0, 255]);
    // Gedeckelt durch die größte Seite und den Speicher.
    let (w2, _, _, used2) = d.render(1000.0, 400, MEM).unwrap();
    assert_eq!(w2, 400);
    assert!(used2 < 11.0);
    let (w3, h3, _, _) = d.render(1000.0, 8192, 8 * 1000).unwrap();
    assert!(u64::from(w3) * u64::from(h3) <= 1100, "{w3}x{h3}");
}

#[test]
fn svg_never_loads_files_or_urls() {
    let dir = std::env::temp_dir().join(format!("pd-imgview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret.png"), png_bytes(10, 10, [0, 255, 0, 255])).unwrap();
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10"><image href="secret.png" width="10" height="10"/><image xlink:href="file:///{}" width="10" height="10"/><image href="http://127.0.0.1:9/x.png" width="10" height="10"/></svg>"#,
        dir.join("secret.png").to_string_lossy().replace('\\', "/")
    );
    let path = dir.join("a.svg");
    std::fs::write(&path, &svg).unwrap();
    let l = open(&path, 0, MEM).unwrap();
    let Content::Svg(d) = &l.content else { panic!("kein SVG") };
    let (_, _, rgba, _) = d.render(1.0, 100, MEM).unwrap();
    assert!(rgba.chunks(4).all(|p| p[3] == 0), "nichts darf aus Dateien oder dem Netz erscheinen");
    // Eingebettete data:-Bilder gehen.
    let png = png_bytes(2, 2, [0, 0, 255, 255]);
    let svg2 = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><image href="data:image/png;base64,{}" width="2" height="2"/></svg>"#, crate::mcp::base64(&png));
    let l2 = open_bytes(svg2.as_bytes(), None, 0, MEM).unwrap();
    let Content::Svg(d2) = &l2.content else { panic!("kein SVG") };
    let (_, _, rgba2, _) = d2.render(1.0, 100, MEM).unwrap();
    assert_eq!(rgba2[..4], [0, 0, 255, 255]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broken_svg_is_an_error() {
    let e = open_bytes(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect", None, 0, MEM).err().unwrap();
    assert!(matches!(e, Error::Broken(_)), "{e:?}");
}

#[test]
fn png_text_blocks_are_shown_but_gps_is_separate() {
    let png = png_bytes(2, 2, [0, 0, 0, 255]);
    let tagged = crate::imagegen::png::with_texts(&png, &[("Comment", "hello"), ("parameters", "a cat\nSteps: 20")]).unwrap();
    let l = open_bytes(&tagged, None, 0, MEM).unwrap();
    assert_eq!(l.info.texts[0].0, "parameters", "Bild-KI-Parameter zuerst");
    assert!(l.info.texts[0].1.contains("Steps: 20"));
    assert!(l.info.texts.iter().any(|(k, v)| k == "Comment" && v == "hello"));
    assert!(l.info.gps.is_none());
}

#[test]
fn exif_fields_hide_gps_and_expose_it_separately() {
    // Minimales JPEG mit EXIF (Make + GPS) von Hand bauen.
    fn entry(tag: u16, typ: u16, count: u32, val: [u8; 4]) -> Vec<u8> {
        let mut e = Vec::new();
        e.extend(tag.to_le_bytes());
        e.extend(typ.to_le_bytes());
        e.extend(count.to_le_bytes());
        e.extend(val);
        e
    }
    let mut tiff = b"II*\0\x08\0\0\0".to_vec();
    // IFD0: 2 Einträge (Make ASCII „Acm\0“ inline, GPS-IFD-Zeiger)
    let gps_ifd_off: u32 = 8 + 2 + 2 * 12 + 4;
    tiff.extend(2u16.to_le_bytes());
    tiff.extend(entry(0x010F, 2, 4, *b"Acm\0"));
    tiff.extend(entry(0x8825, 4, 1, gps_ifd_off.to_le_bytes()));
    tiff.extend(0u32.to_le_bytes());
    // GPS-IFD: LatRef „N“, Lat (3 Rational), LonRef „E“, Lon
    let gps_entries = 4u16;
    let data_off = gps_ifd_off + 2 + 12 * u32::from(gps_entries) + 4;
    tiff.extend(gps_entries.to_le_bytes());
    tiff.extend(entry(1, 2, 2, [b'N', 0, 0, 0]));
    tiff.extend(entry(2, 5, 3, data_off.to_le_bytes()));
    tiff.extend(entry(3, 2, 2, [b'E', 0, 0, 0]));
    tiff.extend(entry(4, 5, 3, (data_off + 24).to_le_bytes()));
    tiff.extend(0u32.to_le_bytes());
    for (d, m, s) in [(48u32, 7, 30), (11, 34, 30)] {
        for (n, den) in [(d, 1u32), (m, 1), (s, 1)] {
            tiff.extend(n.to_le_bytes());
            tiff.extend(den.to_le_bytes());
        }
    }
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(&tiff);
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpg.extend(((app1.len() + 2) as u16).to_be_bytes());
    jpg.extend(&app1);
    jpg.extend([0xFF, 0xD9]);
    let (fields, gps) = meta::exif_fields(&jpg);
    assert!(fields.iter().any(|(k, _)| k == "Make"), "{fields:?}");
    assert!(fields.iter().all(|(k, _)| !k.contains("GPS")), "GPS gehört nicht in die Liste: {fields:?}");
    let g = gps.expect("Position");
    assert!(g.starts_with("48.12500, 11.57500"), "{g}");
}

#[test]
fn probe_reads_header_only() {
    let dir = std::env::temp_dir().join(format!("pd-imgprobe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("a.png");
    std::fs::write(&p, png_bytes(33, 22, [1, 2, 3, 255])).unwrap();
    let pr = probe(&p).unwrap();
    assert_eq!((pr.format, pr.width, pr.height), (Format::Png, 33, 22));
    let t = dir.join("a.txt");
    std::fs::write(&t, "hello").unwrap();
    assert_eq!(probe(&t).err(), Some(Error::Unsupported));
    assert_eq!(sniff_path(&t), None);
    assert_eq!(sniff_path(&p), Some(Format::Png));
    assert_eq!(probe(&dir.join("missing.png")).err().map(|e| matches!(e, Error::Io(_))), Some(true));
    let s = dir.join("a.svg");
    std::fs::write(&s, SVG).unwrap();
    let ps = probe(&s).unwrap();
    assert_eq!((ps.format, ps.width), (Format::Svg, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extensions_are_only_a_hint() {
    assert!(has_image_extension(Path::new("a/B.PNG")));
    assert!(has_image_extension(Path::new("x.svg")));
    assert!(!has_image_extension(Path::new("x.rs")));
    assert!(!has_image_extension(Path::new("png")));
}

#[test]
fn default_limit_is_between_bounds() {
    let l = default_memory_limit();
    assert!((128 << 20..=1 << 30).contains(&l), "{l}");
}

#[test]
fn thumbnail_shrinks_but_never_enlarges() {
    let dir = std::env::temp_dir().join(format!("pd-imgthumb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let big = dir.join("big.png");
    std::fs::write(&big, png_bytes(3000, 1000, [1, 2, 3, 255])).unwrap();
    let (w, h, rgba) = thumbnail(&big, 600, MEM).unwrap();
    assert_eq!((w, h), (600, 200));
    assert_eq!(rgba.len(), 600 * 200 * 4);
    assert_eq!(&rgba[..4], &[1, 2, 3, 255]);
    let small = dir.join("small.png");
    std::fs::write(&small, png_bytes(20, 10, [9, 9, 9, 255])).unwrap();
    assert_eq!(thumbnail(&small, 600, MEM).unwrap().0, 20);
    let svg = dir.join("a.svg");
    std::fs::write(&svg, r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>"#).unwrap();
    let (w, h, _) = thumbnail(&svg, 600, MEM).unwrap();
    assert_eq!((w, h), (40, 20));
    let txt = dir.join("t.png");
    std::fs::write(&txt, "kein Bild").unwrap();
    assert_eq!(thumbnail(&txt, 600, MEM).unwrap_err(), Error::Unsupported);
    std::fs::remove_dir_all(&dir).ok();
}
