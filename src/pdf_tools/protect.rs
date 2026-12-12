//! Schützen und Entsperren (Entscheidung F): nur AES-256 (PDF 2.0, Revision 6), Öffnen- und Besitzer-Passwort,
//! Rechte-Schalter – mit dem ehrlichen Hinweis, dass Reader sie ignorieren können (keine echte Sperre).
//! Entsperren nur mit bekanntem Passwort; eine reine Rechte-Sperre (leeres Öffnen-Passwort) wird nur mit dem
//! Besitzer-Passwort aufgehoben. Passwörter erscheinen nie in Fehlern oder Berichten.

use super::{err, tr, Password, Result, ToolError};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{Document, EncryptionState, EncryptionVersion, Permissions};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Rechte (an = erlaubt).
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Rights {
    pub print: bool,
    pub print_high: bool,
    pub copy: bool,
    pub modify: bool,
    pub annotate: bool,
    pub fill_forms: bool,
    pub assemble: bool,
    pub accessibility: bool,
}

impl Default for Rights {
    fn default() -> Self {
        Rights { print: true, print_high: true, copy: true, modify: false, annotate: true, fill_forms: true, assemble: false, accessibility: true }
    }
}

impl Rights {
    pub fn to_permissions(&self) -> Permissions {
        let mut p = Permissions::empty();
        let mut set = |on: bool, f: Permissions| {
            if on {
                p |= f;
            }
        };
        set(self.print, Permissions::PRINTABLE);
        set(self.print && self.print_high, Permissions::PRINTABLE_IN_HIGH_QUALITY);
        set(self.copy, Permissions::COPYABLE);
        set(self.modify, Permissions::MODIFIABLE);
        set(self.annotate, Permissions::ANNOTABLE);
        set(self.fill_forms || self.annotate, Permissions::FILLABLE);
        set(self.accessibility, Permissions::COPYABLE_FOR_ACCESSIBILITY);
        set(self.assemble, Permissions::ASSEMBLABLE);
        p
    }
}

/// Optionen zum Schützen. Leeres Besitzer-Passwort → zufälliges (dann nur mit dem Öffnen-Passwort entsperrbar).
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ProtectOpts {
    pub user_password: Password,
    pub owner_password: Password,
    pub rights: Rights,
}

/// Zufälliges Passwort (32 Zeichen) aus dem System-Zufall.
fn random_password() -> Result<Password> {
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| ToolError(format!("random: {e}")))?;
    let s: String = b.iter().map(|x| format!("{x:02x}")).collect();
    b.fill(0);
    Ok(Password::new(s))
}

/// PDF mit AES-256 verschlüsseln. `doc` muss unverschlüsselt sein.
pub fn protect(doc: &mut Document, o: &ProtectOpts) -> Result<(Vec<u8>, Vec<String>)> {
    if o.user_password.is_empty() && o.owner_password.is_empty() {
        return err("Mindestens ein Passwort angeben", "Enter at least one password");
    }
    if doc.is_encrypted() {
        return err("Das PDF ist schon geschützt – erst entsperren", "The PDF is already protected – unlock it first");
    }
    let mut notes = Vec::new();
    let owner = if o.owner_password.is_empty() {
        notes.push(tr(
            "Ohne Besitzer-Passwort wurde ein zufälliges gesetzt; entsperren lässt sich das PDF dann nur mit dem Öffnen-Passwort.",
            "No owner password given, a random one was set; the PDF can then only be unlocked with the open password.",
        ));
        random_password()?
    } else {
        o.owner_password.clone()
    };
    if o.user_password.is_empty() {
        notes.push(tr(
            "Ohne Öffnen-Passwort kann jeder das PDF öffnen; die Rechte sind nur ein Hinweis, Reader können sie ignorieren.",
            "Without an open password anyone can open the PDF; the permissions are only a hint that readers may ignore.",
        ));
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| ToolError(format!("random: {e}")))?;
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let version = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: owner.as_str(),
        user_password: o.user_password.as_str(),
        permissions: o.rights.to_permissions(),
    };
    let state = EncryptionState::try_from(version).map_err(|e| ToolError(format!("{}: {e}", tr("Verschlüsseln fehlgeschlagen", "Encryption failed"))));
    key.fill(0);
    let state = state?;
    // Eine Datei-ID braucht die Verschlüsselung nicht (R6), Reader erwarten sie aber.
    if doc.trailer.get(b"ID").is_err() {
        let mut id = [0u8; 16];
        let _ = getrandom::fill(&mut id);
        let s = lopdf::Object::String(id.to_vec(), lopdf::StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![s.clone(), s]);
    }
    if doc.version.as_str() < "1.7" {
        doc.version = "1.7".into();
    }
    doc.encrypt(&state).map_err(|e| ToolError(format!("{}: {e}", tr("Verschlüsseln fehlgeschlagen", "Encryption failed"))))?;
    let bytes = super::save_pdf(doc, false)?;
    // Selbstprüfung: mit dem Passwort wieder öffnen
    let check = if o.user_password.is_empty() { None } else { Some(&o.user_password) };
    let back = super::load_pdf(&bytes, check).map_err(|e| ToolError(format!("{}: {e}", tr("Selbstprüfung fehlgeschlagen", "Self-check failed"))))?;
    if back.doc.get_pages().len() != doc.get_pages().len() {
        return err("Selbstprüfung fehlgeschlagen (Seitenzahl)", "Self-check failed (page count)");
    }
    Ok((bytes, notes))
}

/// Schutz entfernen. `bytes` = verschlüsseltes PDF, `password` = Öffnen- oder Besitzer-Passwort.
pub fn unlock(bytes: &[u8], password: &Password) -> Result<Vec<u8>> {
    if password.is_empty() {
        return err("Bitte das Passwort eingeben", "Please enter the password");
    }
    let probe = lopdf::Document::load_mem(bytes).map_err(super::pdf_err)?;
    if probe.is_encrypted() {
        // Öffnen-Passwort nötig: mit dem eingegebenen (Öffnen- oder Besitzer-)Passwort laden
        drop(probe);
        let mut l = super::load_pdf(bytes, Some(password))?;
        return super::save_pdf(&mut l.doc, false);
    }
    if !probe.was_encrypted() {
        return err("Das PDF ist nicht geschützt", "The PDF is not protected");
    }
    // Reine Rechte-Sperre (öffnet ohne Passwort): nur mit dem Besitzer-Passwort aufheben.
    if !super::owner_matches(&probe, password) {
        return err("Falsches Besitzer-Passwort", "Wrong owner password");
    }
    let mut doc = probe;
    doc.encryption_state = None;
    super::save_pdf(&mut doc, false)
}
