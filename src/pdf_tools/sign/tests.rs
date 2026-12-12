//! Tests der digitalen Signatur mit selbst erzeugten Test-Zertifikaten (nur im Speicher, nie im Zertifikatsspeicher).

use std::str::FromStr;
use std::time::Duration;

use der::Encode;
use lopdf::{Dictionary, Document, Object, Stream, StringFormat};
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use x509_cert::time::Validity;

use super::keys::PfxSigner;
use super::*;

/// Selbst signiertes P-256-Zertifikat (DER) und Schlüssel (PKCS#8, DER). `signing`: Schlüsselverwendung
/// „Digitale Signatur“ (Leaf) oder nur Zertifikate signieren (Root-Profil).
pub(crate) fn self_signed_p256(cn: &str, signing: bool) -> (Vec<u8>, Vec<u8>) {
    let mut seed = [7u8; 32];
    for (i, b) in cn.bytes().enumerate() {
        seed[i % 32] ^= b;
    }
    let key = p256::ecdsa::SigningKey::from_bytes(&seed.into()).unwrap();
    let spki = SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap();
    let subject = Name::from_str(&format!("CN={cn},O=Paneldeck Test")).unwrap();
    let profile = if signing {
        Profile::Leaf { issuer: subject.clone(), enable_key_agreement: false, enable_key_encipherment: false }
    } else {
        Profile::Root
    };
    let validity = Validity::from_now(Duration::from_secs(3600 * 24 * 30)).unwrap();
    let b = CertificateBuilder::new(profile, SerialNumber::from(42u32), validity, subject, spki, &key).unwrap();
    let cert = b.build::<p256::ecdsa::DerSignature>().unwrap();
    (cert.to_der().unwrap(), key.to_pkcs8_der().unwrap().as_bytes().to_vec())
}

pub(crate) fn test_pdf(with_empty_field: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let font = doc.add_object({
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"Font".to_vec()));
        d.set("Subtype", Object::Name(b"Type1".to_vec()));
        d.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
        d
    });
    let c = doc.add_object(Stream::new(Dictionary::new(), b"BT /F1 12 Tf 72 700 Td (Vertrag) Tj ET".to_vec()));
    let page = doc.new_object_id();
    let mut pd = Dictionary::new();
    pd.set("Type", Object::Name(b"Page".to_vec()));
    pd.set("Parent", Object::Reference(pages));
    pd.set("MediaBox", Rect::new(0.0, 0.0, 595.0, 842.0).to_pdf());
    pd.set("Contents", Object::Reference(c));
    let mut fonts = Dictionary::new();
    fonts.set("F1", Object::Reference(font));
    let mut res = Dictionary::new();
    res.set("Font", Object::Dictionary(fonts));
    pd.set("Resources", Object::Dictionary(res));
    let mut cat = Dictionary::new();
    cat.set("Type", Object::Name(b"Catalog".to_vec()));
    cat.set("Pages", Object::Reference(pages));
    if with_empty_field {
        let mut f = Dictionary::new();
        f.set("Type", Object::Name(b"Annot".to_vec()));
        f.set("Subtype", Object::Name(b"Widget".to_vec()));
        f.set("FT", Object::Name(b"Sig".to_vec()));
        f.set("T", Object::String(b"Unterschrift".to_vec(), StringFormat::Literal));
        f.set("Rect", Rect::new(300.0, 100.0, 500.0, 160.0).to_pdf());
        f.set("F", Object::Integer(4));
        f.set("P", Object::Reference(page));
        let fid = doc.add_object(f);
        pd.set("Annots", Object::Array(vec![Object::Reference(fid)]));
        let mut af = Dictionary::new();
        af.set("Fields", Object::Array(vec![Object::Reference(fid)]));
        let afid = doc.add_object(af);
        cat.set("AcroForm", Object::Reference(afid));
    }
    doc.objects.insert(page, Object::Dictionary(pd));
    let mut pg = Dictionary::new();
    pg.set("Type", Object::Name(b"Pages".to_vec()));
    pg.set("Count", Object::Integer(1));
    pg.set("Kids", Object::Array(vec![Object::Reference(page)]));
    doc.objects.insert(pages, Object::Dictionary(pg));
    let cid = doc.add_object(cat);
    doc.trailer.set("Root", Object::Reference(cid));
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn trust(cert: &[u8]) -> Trust {
    Trust { roots: vec![cert.to_vec()] }
}

#[test]
fn pfx_load_and_wrong_password() {
    let (cert, key) = self_signed_p256("Erika Musterfrau", true);
    let pfx = p12::PFX::new(&cert, &key, None, "richtig", "test").unwrap().to_der();
    let s = PfxSigner::load(&pfx, "richtig").unwrap();
    assert_eq!(s.certificate_der(), cert.as_slice());
    let e = PfxSigner::load(&pfx, "Verkehrt-42").unwrap_err();
    assert!(matches!(e, SignError::Key(ref m) if (m.contains("Passwort") || m.contains("password")) && !m.contains("Verkehrt-42")));
    assert!(matches!(PfxSigner::load(b"kein pfx", "x"), Err(SignError::Key(_))));
    // Debug-Ausgabe verrät keinen Schlüssel.
    assert!(!format!("{s:?}").contains("Key"));
}

#[test]
fn ecdsa_signs_the_hash_directly() {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    let (cert, key) = self_signed_p256("Prehash", true);
    let s = PfxSigner::from_der(&key, vec![cert]).unwrap();
    let hash = [0x42u8; 32];
    let der_sig = s.sign_hash(&hash).unwrap();
    let sig = p256::ecdsa::Signature::from_der(&der_sig).unwrap();
    let sk = p256::ecdsa::SigningKey::from_pkcs8_der(&key).unwrap();
    sk.verifying_key().verify_prehash(&hash, &sig).unwrap();
}

#[test]
fn sign_invisible_and_verify() {
    let (cert, key) = self_signed_p256("Erika Musterfrau", true);
    let signer = PfxSigner::from_der(&key, vec![cert.clone()]).unwrap();
    let src = test_pdf(false);
    let out = sign(&src, &signer, &SignRequest { reason: Some("Freigabe".into()), ..SignRequest::default() }).unwrap();
    // Original unverändert vorn, Signatur als neuer Stand angehängt.
    assert!(out.starts_with(&src));
    let infos = verify(&out, &trust(&cert)).unwrap();
    assert_eq!(infos.len(), 1, "{infos:?}");
    assert_eq!(infos[0].status, SigStatus::Valid, "{infos:?}");
    assert!(infos[0].covers_whole_document && !infos[0].modified_after);
    assert_eq!(infos[0].field, "Signatur1");
    // Ohne Vertrauensanker: gültig, aber nicht vertrauenswürdig.
    let infos = verify(&out, &Trust::default()).unwrap();
    assert_eq!(infos[0].status, SigStatus::ValidUntrusted);
    // Unsigniertes PDF: keine Signaturen, kein Fehler.
    assert!(verify(&src, &Trust::default()).unwrap().is_empty());
}

#[test]
fn tampering_is_detected() {
    let (cert, key) = self_signed_p256("Erika Musterfrau", true);
    let signer = PfxSigner::from_der(&key, vec![cert.clone()]).unwrap();
    let mut out = sign(&test_pdf(false), &signer, &SignRequest::default()).unwrap();
    let pos = out.windows(7).position(|w| w == b"Vertrag").unwrap();
    out[pos] = b'W';
    let infos = verify(&out, &trust(&cert)).unwrap();
    assert_eq!(infos[0].status, SigStatus::Invalid, "{infos:?}");
}

#[test]
fn visible_with_umlauts_and_image() {
    let (cert, key) = self_signed_p256("Jürgen Größer", true);
    let signer = PfxSigner::from_der(&key, vec![cert.clone()]).unwrap();
    let png = {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]));
        let mut b = std::io::Cursor::new(Vec::new());
        img.write_to(&mut b, image::ImageFormat::Png).unwrap();
        b.into_inner()
    };
    let req = SignRequest {
        appearance: Appearance::Visible { page: 0, rect: Rect::new(72.0, 72.0, 300.0, 140.0) },
        reason: Some("Prüfung".into()),
        location: Some("Köln".into()),
        image: Some(SignImage { data: png, png: true }),
        ..SignRequest::default()
    };
    let out = sign(&test_pdf(false), &signer, &req).unwrap();
    let infos = verify(&out, &trust(&cert)).unwrap();
    assert_eq!(infos[0].status, SigStatus::Valid, "{infos:?}");
    assert_eq!(infos[0].signer.as_deref().map(|s| s.contains("Jürgen")), Some(true), "{infos:?}");
    // Grund mit UTF-8-BOM (PDF 2.0), nicht als PDFDocEncoding verstümmelt.
    let doc = Document::load_mem(&out).unwrap();
    let sig = doc.objects.values().filter_map(|o| o.as_dict().ok()).find(|d| d.get(b"Type").and_then(|t| t.as_name()).ok() == Some(b"Sig")).unwrap();
    assert_eq!(crate::pdf_tools::redact::text::decode_pdf_string(sig.get(b"Reason").unwrap().as_str().unwrap()), "Prüfung");
    let page = doc.get_pages()[&1];
    assert_eq!(doc.get_page_annotations(page).unwrap().len(), 1);
    // Ungültige Angaben.
    let bad = SignRequest { appearance: Appearance::Visible { page: 3, rect: Rect::new(0.0, 0.0, 10.0, 10.0) }, ..SignRequest::default() };
    assert!(matches!(sign(&test_pdf(false), &signer, &bad), Err(SignError::Document(_))));
}

#[test]
fn existing_empty_field() {
    let (cert, key) = self_signed_p256("Feld Test", true);
    let signer = PfxSigner::from_der(&key, vec![cert.clone()]).unwrap();
    let src = test_pdf(true);
    let fields = empty_signature_fields(&Document::load_mem(&src).unwrap());
    assert_eq!(fields, vec![EmptyField { name: "Unterschrift".into(), page: 0, rect: Rect::new(300.0, 100.0, 500.0, 160.0) }]);
    let req = SignRequest { appearance: Appearance::ExistingField { name: "Unterschrift".into() }, ..SignRequest::default() };
    let out = sign(&src, &signer, &req).unwrap();
    let infos = verify(&out, &trust(&cert)).unwrap();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].field, "Unterschrift");
    assert_eq!(infos[0].status, SigStatus::Valid, "{infos:?}");
    let doc = Document::load_mem(&out).unwrap();
    assert!(empty_signature_fields(&doc).is_empty());
    assert!(has_signatures(&doc));
    // Zweite Signatur in einem neuen Kasten bleibt möglich, die erste bleibt gültig.
    let out2 = sign(&out, &signer, &SignRequest { appearance: Appearance::Visible { page: 0, rect: Rect::new(50.0, 50.0, 200.0, 90.0) }, ..SignRequest::default() }).unwrap();
    let infos = verify(&out2, &trust(&cert)).unwrap();
    assert_eq!(infos.len(), 2);
    assert!(infos.iter().all(|i| i.status == SigStatus::Valid), "{infos:?}");
    let first = infos.iter().find(|i| i.field == "Unterschrift").unwrap();
    assert!(first.modified_after, "{infos:?}");
    assert_eq!(infos.iter().filter(|i| i.modified_after).count(), 1, "{infos:?}");
}

#[test]
fn trust_list_parsing() {
    use base64::Engine;
    let (cert, _) = self_signed_p256("PEM", true);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&cert);
    let pem = format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", b64);
    assert_eq!(certs_from_bytes(pem.as_bytes()), vec![cert.clone()]);
    assert_eq!(certs_from_bytes(&cert), vec![cert.clone()]);
    let dir = std::env::temp_dir().join(format!("paneldeck-sign-trust-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pem"), pem).unwrap();
    std::fs::write(dir.join("b.cer"), &cert).unwrap();
    std::fs::write(dir.join("c.txt"), "ignoriert").unwrap();
    // Dasselbe Zertifikat als PEM und DER zählt einmal.
    assert_eq!(crate::pdf_tools::trust::load(&dir), vec![cert.clone()]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(certificate_name(&cert).as_deref(), Some("PEM"));
}

#[cfg(windows)]
#[test]
fn windows_ncrypt_signer_with_ephemeral_key() {
    let (cert, key) = self_signed_p256("CNG Test", true);
    let sk = p256::ecdsa::SigningKey::from_pkcs8_der(&key).unwrap();
    let pt = sk.verifying_key().to_encoded_point(false);
    let d: [u8; 32] = sk.to_bytes().into();
    let x: [u8; 32] = pt.x().unwrap().as_slice().try_into().unwrap();
    let y: [u8; 32] = pt.y().unwrap().as_slice().try_into().unwrap();
    let h = winstore::ephemeral_p256(&d, &x, &y).expect("flüchtiger CNG-Schlüssel");
    let signer = winstore::NcryptSigner::from_handle(h, cert.clone()).unwrap();
    let out = sign(&test_pdf(false), &signer, &SignRequest::default()).unwrap();
    let infos = verify(&out, &trust(&cert)).unwrap();
    assert_eq!(infos[0].status, SigStatus::Valid, "{infos:?}");
}

#[test]
fn run_now_rejects_waiting_futures() {
    assert_eq!(run_now(async { 5 }).unwrap(), 5);
    assert!(run_now(std::future::pending::<()>()).is_err());
}

#[test]
fn cms_padding_is_stripped_by_der_length() {
    // Paneldeck-Patch in vendor/underskrift: Eine CMS, deren letztes Byte 0x00 ist (Ende des Signaturwerts, etwa jede
    // 256. Signatur), darf beim Abschneiden der Null-Auffüllung kein Byte verlieren – sonst gilt die Signatur als
    // ungültig (zeigte sich als seltener Fehlschlag der Signier-Tests).
    use underskrift::core::parser::cms_without_padding;
    let short = [0x30, 0x03, 0x02, 0x01, 0x00];
    assert_eq!(cms_without_padding(&[&short[..], &[0u8; 16]].concat()), short.to_vec());
    assert_eq!(cms_without_padding(&short), short.to_vec());
    let mut long = vec![0x30, 0x81, 0x81];
    long.extend(std::iter::repeat_n(0x5a, 0x80));
    long.push(0x00);
    assert_eq!(cms_without_padding(&[&long[..], &[0u8; 300]].concat()), long);
    // Unbestimmte Länge (BER) oder kaputter Kopf: wie bisher alle Nullen am Ende weg.
    assert_eq!(cms_without_padding(&[0x30, 0x80, 0x01, 0x00, 0x00]), vec![0x30, 0x80, 0x01]);
    assert_eq!(cms_without_padding(&[0x30, 0x10, 0x01, 0x00]), vec![0x30, 0x10, 0x01]);
    assert!(cms_without_padding(&[0u8; 8]).is_empty());
}
