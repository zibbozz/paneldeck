//! Tests #524 Teil 2 im Gerüst von Teil 1: Vertrauensliste, Aufträge „Schwärzen“/„Signieren“/„Signaturen prüfen“
//! im Helferprozess-Format und die Sperre für Agenten. PDFium wird hier nie geladen (die Bindung gilt je Prozess).

use super::job::{run_job, Event, Job, Tool};
use super::redact::geom::{PageGeom, Rect};
use super::redact::job::{FindOpts, RedactOpts};
use super::sign::job::{corner_rect, Corner, KeySource, Placement, SignOpts};
use super::sign::tests::{self_signed_p256, test_pdf};
use super::sign::SigStatus;
use super::trust::{self, TrustError};
use super::{OutputOpts, Password};
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pd-pdf524b-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(job: &Job) -> Vec<Event> {
    let mut ev = Vec::new();
    run_job(job, &mut |e| ev.push(e));
    ev
}

fn job(tool: Tool, inputs: Vec<PathBuf>) -> Job {
    Job { tool, inputs, output: OutputOpts::default(), password: None, lang: "de".into(), pdfium: None }
}

fn pem(der: &[u8]) -> String {
    use base64::Engine;
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", base64::engine::general_purpose::STANDARD.encode(der))
}

/// Zertifikat, ausgestellt von `ca` (Root-Profil, gleicher Seed-Trick wie `self_signed_p256`).
fn issued_by(ca_cn: &str, cn: &str) -> Vec<u8> {
    use der::Encode;
    use p256::pkcs8::DecodePrivateKey;
    use std::str::FromStr;
    use x509_cert::builder::{Builder, CertificateBuilder, Profile};
    use x509_cert::name::Name;
    use x509_cert::serial_number::SerialNumber;
    use x509_cert::spki::SubjectPublicKeyInfoOwned;
    use x509_cert::time::Validity;
    let (_, ca_key) = self_signed_p256(ca_cn, false);
    let ca_key = p256::ecdsa::SigningKey::from_pkcs8_der(&ca_key).unwrap();
    let (_, leaf_key) = self_signed_p256(cn, true);
    let leaf_key = p256::ecdsa::SigningKey::from_pkcs8_der(&leaf_key).unwrap();
    let issuer = Name::from_str(&format!("CN={ca_cn},O=Paneldeck Test")).unwrap();
    let subject = Name::from_str(&format!("CN={cn},O=Paneldeck Test")).unwrap();
    let spki = SubjectPublicKeyInfoOwned::from_key(*leaf_key.verifying_key()).unwrap();
    let validity = Validity::from_now(std::time::Duration::from_secs(3600 * 24 * 30)).unwrap();
    let profile = Profile::Leaf { issuer, enable_key_agreement: false, enable_key_encipherment: false };
    let b = CertificateBuilder::new(profile, SerialNumber::from(7u32), validity, subject, spki, &ca_key).unwrap();
    b.build::<p256::ecdsa::DerSignature>().unwrap().to_der().unwrap()
}

fn cer_files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

#[test]
fn trust_list_add_list_remove() {
    let d = tmp("trust");
    let dir = trust::dir(&d);
    assert_eq!(dir, d.join("pdf-trust"));
    let (a, _) = self_signed_p256("Vertrauen A", true);
    let info = trust::add(&dir, &a).unwrap();
    assert!(info.self_signed);
    assert!(trust::valid_fingerprint(&info.fingerprint));
    // Dateiname kommt nur aus dem Fingerabdruck.
    assert_eq!(cer_files(&dir), vec![format!("{}.cer", info.fingerprint)]);
    assert!(trust::contains(&dir, &a));
    assert_eq!(trust::load(&dir), vec![a.clone()]);
    // Zweimal hinzufügen ändert nichts.
    trust::add(&dir, &a).unwrap();
    assert_eq!(cer_files(&dir).len(), 1);
    // Kein Zertifikat → abgelehnt, nichts geschrieben.
    assert_eq!(trust::add(&dir, b"kein Zertifikat"), Err(TrustError::NotACertificate));
    assert_eq!(cer_files(&dir).len(), 1);
    // Entfernen nur mit gültigem Fingerabdruck; Pfadteile werden nie zu Dateinamen.
    assert_eq!(trust::remove(&dir, "../../settings"), Err(TrustError::NotFound));
    assert_eq!(trust::remove(&dir, &"A".repeat(64)), Err(TrustError::NotFound));
    assert_eq!(trust::remove(&dir, &info.fingerprint), Ok(1));
    assert!(!trust::contains(&dir, &a));
    assert_eq!(trust::remove(&dir, &info.fingerprint), Err(TrustError::NotFound));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn trust_list_bundles_limits_and_import() {
    let d = tmp("bundle");
    let dir = trust::dir(&d);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, _) = self_signed_p256("Bundle A", true);
    let (b, _) = self_signed_p256("Bundle B", true);
    // Von Hand abgelegte Sammeldatei: wird gelesen, aber nie automatisch geändert.
    std::fs::write(dir.join("eigene.pem"), format!("{}{}", pem(&a), pem(&b))).unwrap();
    // Andere Endungen und zu große Dateien zählen nicht.
    std::fs::write(dir.join("notiz.txt"), pem(&a)).unwrap();
    std::fs::write(dir.join("riesig.cer"), vec![0u8; trust::MAX_FILE as usize + 1]).unwrap();
    let loaded = trust::load(&dir);
    assert_eq!(loaded.len(), 2);
    assert!(trust::contains(&dir, &b));
    let fa = trust::fingerprint(&a);
    assert_eq!(trust::remove(&dir, &fa), Err(TrustError::InBundle(dir.join("eigene.pem"))));
    assert!(dir.join("eigene.pem").exists());
    // Import aus einer Datei: gültige Zertifikate werden übernommen (schon vorhandene ohne neue Datei).
    let src = d.join("neu.der");
    let (c, _) = self_signed_p256("Import C", true);
    std::fs::write(&src, &c).unwrap();
    let infos = trust::import_file(&dir, &src).unwrap();
    assert_eq!(infos.len(), 1);
    assert!(dir.join(format!("{}.cer", trust::fingerprint(&c))).exists());
    std::fs::write(d.join("leer.pem"), "kein Zertifikat").unwrap();
    assert_eq!(trust::import_file(&dir, &d.join("leer.pem")), Err(TrustError::NotACertificate));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn trust_dir_is_part_of_the_full_backup() {
    assert!(!crate::full_backup::EXCLUDED.contains(&trust::DIR));
}

#[test]
fn trust_candidate_follows_the_chain() {
    let (self_signed, _) = self_signed_p256("Selbst", true);
    assert_eq!(trust::candidate(&self_signed, &[]), Some(self_signed.clone()));
    let (ca, _) = self_signed_p256("Test-CA", false);
    let leaf = issued_by("Test-CA", "Erika");
    // Stammzertifikat in der Signatur mitgeliefert → es ist der Kandidat.
    assert_eq!(trust::candidate(&leaf, std::slice::from_ref(&ca)), Some(ca));
    // Fehlt es, gibt es keinen Kandidaten (Datei von Hand hinzufügen).
    assert_eq!(trust::candidate(&leaf, &[]), None);
    assert_eq!(trust::candidate(b"kaputt", &[]), None);
}

#[test]
fn sign_job_writes_a_new_file_and_verify_uses_the_trust_list() {
    let d = tmp("sign");
    let src = d.join("Vertrag.pdf");
    std::fs::write(&src, test_pdf(false)).unwrap();
    let (cert, key) = self_signed_p256("Erika Musterfrau", true);
    let pfx = d.join("erika.pfx");
    std::fs::write(&pfx, p12::PFX::new(&cert, &key, None, "geheim", "erika").unwrap().to_der()).unwrap();
    let opts = SignOpts {
        key: KeySource::Pfx { file: pfx.clone(), password: Password::new("geheim") },
        placement: Placement::Corner { page: None, corner: Corner::BottomRight, width_mm: 70.0, height_mm: 25.0 },
        name: String::new(),
        reason: "Freigabe".into(),
        location: "Köln".into(),
        contact: String::new(),
        show_date: true,
        image: None,
    };
    // Selbst bei gesetztem Haken wird nie überschrieben, und ein leerer Anhang bekommt den Standard.
    let mut j = job(Tool::Sign { opts: opts.clone() }, vec![src.clone()]);
    j.output = OutputOpts { dir: None, suffix: String::new(), overwrite: true };
    let ev = run(&j);
    // Anhang je nach Sprache der Meldungen (`-signiert` / `-signed`).
    let out = ev.iter().find_map(|e| if let Event::File(f) = e { f.outputs.first().cloned() } else { None }).expect("output");
    let name = out.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name == "Vertrag-signiert.pdf" || name == "Vertrag-signed.pdf", "{ev:?}");
    assert_eq!(out.parent(), Some(d.as_path()));
    assert!(matches!(ev.last(), Some(Event::Done { ok: 1, failed: 0 })));
    // Zweiter Lauf: neuer Name, das erste Ergebnis bleibt.
    let ev = run(&j);
    assert!(ev.iter().any(|e| matches!(e, Event::File(f) if f.ok && f.outputs.len() == 1 && f.outputs[0] != out && f.outputs[0] != src)), "{ev:?}");
    // Falsches Passwort: Fehler ohne Passwort im Text.
    let bad = SignOpts { key: KeySource::Pfx { file: pfx, password: Password::new("Verkehrt-42") }, ..opts };
    let ev = run(&job(Tool::Sign { opts: bad }, vec![src.clone()]));
    assert!(ev.iter().any(|e| matches!(e, Event::File(f) if !f.ok && !f.message.contains("Verkehrt-42"))), "{ev:?}");

    // Prüfen: ohne Eintrag in der Vertrauensliste „gültig, nicht vertrauenswürdig“, Kandidat = das Zertifikat.
    let data = d.join("daten");
    let dir = trust::dir(&data);
    let check = |ev: &[Event]| -> super::sign::job::SignInfo {
        ev.iter().find_map(|e| if let Event::Signatures(i) = e { Some(i.clone()) } else { None }).expect("Signatures event")
    };
    let info_job = job(Tool::SignInfo { trust_dir: Some(dir.clone()) }, vec![out.clone(), src.clone()]);
    let ev = run(&info_job);
    let infos: Vec<_> = ev.iter().filter_map(|e| if let Event::Signatures(i) = e { Some(i.clone()) } else { None }).collect();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[1].file, 1);
    assert!(infos[1].signatures.is_empty());
    let i = check(&ev);
    assert_eq!(i.file, 0);
    assert_eq!(i.signatures.len(), 1, "{i:?}");
    assert_eq!(i.signatures[0].info.status, SigStatus::ValidUntrusted);
    assert_eq!(i.signatures[0].candidate.as_deref(), Some(cert.as_slice()));
    assert!(super::sign::job::summary(&i).contains("Sperrstatus") || super::sign::job::summary(&i).contains("revocation"));
    // Vertrauen → gültig; entfernen → wieder nicht vertrauenswürdig.
    trust::add(&dir, &cert).unwrap();
    assert_eq!(check(&run(&info_job)).signatures[0].info.status, SigStatus::Valid);
    trust::remove(&dir, &trust::fingerprint(&cert)).unwrap();
    assert_eq!(check(&run(&info_job)).signatures[0].info.status, SigStatus::ValidUntrusted);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sign_job_existing_field_and_info_lists_empty_fields() {
    let d = tmp("field");
    let src = d.join("Formular.pdf");
    std::fs::write(&src, test_pdf(true)).unwrap();
    let ev = run(&job(Tool::SignInfo { trust_dir: None }, vec![src.clone()]));
    let i = ev.iter().find_map(|e| if let Event::Signatures(i) = e { Some(i.clone()) } else { None }).unwrap();
    assert_eq!(i.pages, 1);
    assert_eq!(i.empty_fields.len(), 1);
    assert_eq!((i.empty_fields[0].name.as_str(), i.empty_fields[0].page), ("Unterschrift", 1));
    let (cert, key) = self_signed_p256("Feld", true);
    let pfx = d.join("k.p12");
    std::fs::write(&pfx, p12::PFX::new(&cert, &key, None, "pw", "k").unwrap().to_der()).unwrap();
    let opts = SignOpts {
        key: KeySource::Pfx { file: pfx, password: Password::new("pw") },
        placement: Placement::Field { name: "Unterschrift".into() },
        name: "Erika".into(),
        reason: String::new(),
        location: String::new(),
        contact: String::new(),
        show_date: false,
        image: None,
    };
    let mut j = job(Tool::Sign { opts }, vec![src]);
    j.output.suffix = "-ok".into();
    let ev = run(&j);
    assert!(ev.iter().any(|e| matches!(e, Event::File(f) if f.ok && f.outputs == vec![d.join("Formular-ok.pdf")])), "{ev:?}");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn sign_corner_rect_respects_rotation() {
    let g = |rotate: u16| PageGeom { media: Rect::new(0.0, 0.0, 600.0, 800.0), crop: Rect::new(0.0, 0.0, 600.0, 800.0), rotate, user_unit: 1.0 };
    let mm = 72.0 / 25.4;
    // Ohne Drehung: unten rechts mit 10 mm Rand.
    let r = corner_rect(&g(0), Corner::BottomRight, 50.0, 20.0);
    assert!((r.x1 - (600.0 - 10.0 * mm)).abs() < 0.01 && (r.y0 - 10.0 * mm).abs() < 0.01, "{r:?}");
    assert!((r.width() - 50.0 * mm).abs() < 0.01 && (r.height() - 20.0 * mm).abs() < 0.01);
    let r = corner_rect(&g(0), Corner::TopLeft, 50.0, 20.0);
    assert!((r.x0 - 10.0 * mm).abs() < 0.01 && (r.y1 - (800.0 - 10.0 * mm)).abs() < 0.01, "{r:?}");
    // Um 90° gedreht: der Kasten liegt (im Benutzerraum) quer, angezeigt unten rechts.
    for rot in [90, 180, 270] {
        let geo = g(rot);
        let r = corner_rect(&geo, Corner::BottomRight, 50.0, 20.0);
        assert!(r.x0 >= 0.0 && r.y0 >= 0.0 && r.x1 <= 600.0 && r.y1 <= 800.0, "{rot}: {r:?}");
        let size = geo.pixel_size(72);
        let (a, b) = (geo.to_image(r.x0, r.y0, size), geo.to_image(r.x1, r.y1, size));
        let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        assert!(cx > size.0 as f32 / 2.0 && cy > size.1 as f32 / 2.0, "{rot}: angezeigt nicht unten rechts ({cx}, {cy})");
    }
    // Zu große Kästen werden auf die Seite begrenzt.
    let r = corner_rect(&g(0), Corner::BottomLeft, 2000.0, 2000.0);
    assert!(r.x1 <= 600.0 && r.y1 <= 800.0, "{r:?}");
}

#[test]
fn redact_jobs_need_exactly_one_pdf_and_something_to_redact() {
    let d = tmp("redact");
    let a = d.join("a.pdf");
    std::fs::write(&a, test_pdf(false)).unwrap();
    // Zwei Dateien → Fehler, bevor irgendetwas geladen wird (auch kein PDFium).
    for tool in [Tool::RedactFind { opts: FindOpts::default() }, Tool::Redact { opts: RedactOpts::default() }] {
        let ev = run(&job(tool, vec![a.clone(), a.clone()]));
        assert!(matches!(ev.as_slice(), [Event::Error { .. }]), "{ev:?}");
    }
    // Flächen: ganze Seiten aus der CropBox; ohne alles → Fehler.
    let doc = lopdf::Document::load_mem(&test_pdf(false)).unwrap();
    let areas = super::redact::job::areas(&doc, &RedactOpts { full_pages: "1".into(), ..RedactOpts::default() }).unwrap();
    assert_eq!(areas.len(), 1);
    assert_eq!((areas[0].page, areas[0].rect), (0, Rect::new(0.0, 0.0, 595.0, 842.0)));
    assert!(super::redact::job::areas(&doc, &RedactOpts::default()).is_err());
    assert!(super::redact::job::areas(&doc, &RedactOpts { full_pages: "5".into(), ..RedactOpts::default() }).is_err());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn redact_and_sign_jobs_survive_the_worker_protocol() {
    // Der Auftrag geht als JSON über stdin an den Helfer – alle neuen Werkzeuge müssen das unverändert überstehen.
    let tools = vec![
        Tool::RedactFind { opts: FindOpts { queries: vec![super::redact::Query::Text { text: "Müller".into(), case_sensitive: false, whole_word: true }, super::redact::Query::Pattern(super::redact::Pattern::Iban)] } },
        Tool::Redact { opts: RedactOpts { areas: vec![super::redact::Area { page: 0, rect: Rect::new(1.0, 2.0, 3.0, 4.0) }], terms: vec!["Müller".into()], keep_bookmarks: vec![true, false], ..RedactOpts::default() } },
        Tool::Sign {
            opts: SignOpts {
                key: KeySource::WindowsStore { thumbprint: "00".repeat(20) },
                placement: Placement::Invisible,
                name: String::new(),
                reason: String::new(),
                location: String::new(),
                contact: String::new(),
                show_date: true,
                image: None,
            },
        },
        Tool::SignInfo { trust_dir: Some(PathBuf::from("C:/daten/pdf-trust")) },
    ];
    for t in tools {
        let j = job(t, vec![PathBuf::from("C:/x.pdf")]);
        let back: Job = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        assert_eq!(back, j);
    }
    // Meldungen ebenso.
    let ev = Event::RedactPreview(super::redact::job::Preview { pages: 2, ..Default::default() });
    assert_eq!(serde_json::from_str::<Event>(&serde_json::to_string(&ev).unwrap()).unwrap(), ev);
    // Das Passwort der Schlüsseldatei steht nie in der Debug-Ausgabe.
    let k = KeySource::Pfx { file: PathBuf::from("k.pfx"), password: Password::new("Geheim-123") };
    assert!(!format!("{k:?}").contains("Geheim-123"));
    assert_eq!(super::sign::job::parse_thumbprint(&"ab".repeat(20)), Some([0xab; 20]));
    assert_eq!(super::sign::job::parse_thumbprint("../x"), None);
}

#[test]
fn agents_never_get_redact_or_sign() {
    use super::agent::{plan, REFUSED, TOOLS};
    for t in ["redact", "sign"] {
        assert!(REFUSED.contains(&t));
        assert!(!TOOLS.contains(&t));
        let args = serde_json::json!({ "tool": t, "files": [if cfg!(windows) { "C:\\x\\a.pdf" } else { "/x/a.pdf" }] });
        let e = plan(&args, None).unwrap_err();
        assert_eq!(e.0, "forbidden", "{t}: {e:?}");
    }
    // Auch die Teile dahinter (Vorschau, Prüfen) sind für Agenten gesperrt.
    for t in [
        Tool::RedactFind { opts: FindOpts::default() },
        Tool::Redact { opts: RedactOpts::default() },
        Tool::SignInfo { trust_dir: None },
        Tool::Sign {
            opts: SignOpts {
                key: KeySource::WindowsStore { thumbprint: String::new() },
                placement: Placement::Invisible,
                name: String::new(),
                reason: String::new(),
                location: String::new(),
                contact: String::new(),
                show_date: false,
                image: None,
            },
        },
    ] {
        assert!(!t.allowed_for_agent(), "{t:?}");
    }
    // Keine Werkzeugbezeichnung, die nach Schwärzen/Signieren klingt, landet je in der Liste für Agenten.
    assert!(TOOLS.iter().all(|t| !t.contains("redact") && !t.contains("sign") && !t.contains("verify")));
}

#[test]
fn verify_trusts_only_the_own_list() {
    // Entscheidung „Vertrauensliste“ (2026-12-12): einziger Vertrauensanker ist `pdf-trust`. Ohne Liste bzw. mit leerer
    // Liste gibt es keinen einzigen Anker – auch keine Stammzertifikate des Systems (davon hat jedes Windows viele).
    use super::sign::job::trust_for;
    use super::sign::keys::PfxSigner;
    use super::sign::{sign, verify, SignRequest};
    let d = tmp("onlyown");
    let dir = trust::dir(&d.join("daten"));
    assert!(trust_for(None).roots.is_empty());
    assert!(trust_for(Some(&dir)).roots.is_empty(), "Ordner fehlt → keine Anker");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(trust_for(Some(&dir)).roots.is_empty(), "leere Liste → keine Anker");

    // Kette Test-CA → Erika: vertrauenswürdig nur mit der CA (oder dem Zertifikat selbst) in der Liste.
    let (ca, _) = self_signed_p256("Liste-CA", false);
    let leaf = issued_by("Liste-CA", "Erika Liste");
    let (_, leaf_key) = self_signed_p256("Erika Liste", true);
    let signer = PfxSigner::from_der(&leaf_key, vec![leaf.clone(), ca.clone()]).unwrap();
    let out = sign(&test_pdf(false), &signer, &SignRequest::default()).unwrap();
    let status = || verify(&out, &trust_for(Some(&dir))).unwrap()[0].status.clone();
    assert_eq!(status(), SigStatus::ValidUntrusted, "CA mitgeliefert, aber nicht in der Liste");
    trust::add(&dir, &ca).unwrap();
    assert_eq!(trust_for(Some(&dir)).roots, vec![ca.clone()], "genau die Liste, nichts dazu");
    assert_eq!(status(), SigStatus::Valid, "Stammstelle der Kette in der Liste");
    trust::remove(&dir, &trust::fingerprint(&ca)).unwrap();
    assert_eq!(status(), SigStatus::ValidUntrusted);
    std::fs::remove_dir_all(&d).unwrap();
}
