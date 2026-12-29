//! Signierschlüssel aus `.pfx`/`.p12`-Dateien (alle Plattformen).
//!
//! Eigene Umsetzung statt `underskrift::SoftwareSigner`, weil der bei ECDSA den schon berechneten Hash noch einmal
//! hasht (Signatur über SHA-256(Hash) – für andere Prüfprogramme ungültig) und das Signaturzertifikat nur nach der
//! Reihenfolge in der Datei wählt. Hier: ECDSA signiert den Hash direkt (`sign_prehash`), das Zertifikat wird über
//! den öffentlichen Schlüssel dem privaten zugeordnet. Schlüsselbytes werden nach dem Einlesen überschrieben; das
//! Passwort wird nur durchgereicht.

use der::{Decode, Encode};
use pkcs8::DecodePrivateKey;
use underskrift::crypto::algorithm::{DigestAlgorithm, SignatureAlgorithm};
use underskrift::error::CryptoError;
use underskrift::CryptoSigner;

use super::SignError;

enum Key {
    Rsa(Box<rsa::RsaPrivateKey>),
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
}

/// Schlüssel und Zertifikatskette aus einer PKCS#12-Datei.
pub struct PfxSigner {
    key: Key,
    cert: Vec<u8>,
    chain: Vec<Vec<u8>>,
}

impl std::fmt::Debug for PfxSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Nie den Schlüssel ausgeben.
        f.debug_struct("PfxSigner").field("cert_len", &self.cert.len()).field("chain", &self.chain.len()).finish_non_exhaustive()
    }
}

pub(super) fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        // Flüchtig schreiben, damit der Compiler das Überschreiben nicht wegoptimiert.
        unsafe { std::ptr::write_volatile(x, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Öffentlicher Schlüssel (SubjectPublicKeyInfo, DER) eines Zertifikats.
fn cert_spki(cert: &[u8]) -> Option<Vec<u8>> {
    let c = x509_cert::Certificate::from_der(cert).ok()?;
    c.tbs_certificate.subject_public_key_info.to_der().ok()
}

impl PfxSigner {
    /// Liest eine PKCS#12-Datei. Fehler nennen nie das Passwort.
    pub fn load(data: &[u8], password: &str) -> Result<PfxSigner, SignError> {
        let pfx = p12::PFX::parse(data).map_err(|_| SignError::Key(crate::pdf_tools::tr("Keine gültige .pfx/.p12-Datei", "Not a valid .pfx/.p12 file")))?;
        if !pfx.verify_mac(password) {
            return Err(SignError::Key(crate::pdf_tools::tr("Falsches Passwort", "Wrong password")));
        }
        let mut keys = pfx.key_bags(password).map_err(|_| SignError::Key(crate::pdf_tools::tr("Schlüssel nicht lesbar (Passwort?)", "Key not readable (password?)")))?;
        let certs = pfx.cert_x509_bags(password).map_err(|_| SignError::Key(crate::pdf_tools::tr("Zertifikate nicht lesbar", "Certificates not readable")))?;
        let r = Self::from_parts(keys.first().map(|k| k.as_slice()), certs);
        for k in keys.iter_mut() {
            wipe(k);
        }
        r
    }

    fn from_parts(key_der: Option<&[u8]>, certs: Vec<Vec<u8>>) -> Result<PfxSigner, SignError> {
        let key_der = key_der.ok_or_else(|| SignError::Key(crate::pdf_tools::tr("Kein privater Schlüssel in der Datei", "No private key in the file")))?;
        let (key, spki) = if let Ok(k) = rsa::RsaPrivateKey::from_pkcs8_der(key_der) {
            use rsa::pkcs8::EncodePublicKey;
            let spki = k.to_public_key().to_public_key_der().map(|d| d.as_bytes().to_vec()).ok();
            (Key::Rsa(Box::new(k)), spki)
        } else if let Ok(k) = p256::ecdsa::SigningKey::from_pkcs8_der(key_der) {
            use p256::pkcs8::EncodePublicKey;
            let spki = k.verifying_key().to_public_key_der().map(|d| d.as_bytes().to_vec()).ok();
            (Key::P256(k), spki)
        } else if let Ok(k) = p384::ecdsa::SigningKey::from_pkcs8_der(key_der) {
            use p384::pkcs8::EncodePublicKey;
            let spki = k.verifying_key().to_public_key_der().map(|d| d.as_bytes().to_vec()).ok();
            (Key::P384(k), spki)
        } else {
            return Err(SignError::Key(crate::pdf_tools::tr("Schlüsseltyp nicht unterstützt (RSA, ECDSA P-256/P-384)", "Key type not supported (RSA, ECDSA P-256/P-384)")));
        };
        let spki = spki.ok_or_else(|| SignError::Key(crate::pdf_tools::tr("Öffentlicher Schlüssel nicht bestimmbar", "Public key cannot be determined")))?;
        let idx = certs
            .iter()
            .position(|c| cert_spki(c).as_deref() == Some(spki.as_slice()))
            .ok_or_else(|| SignError::Key(crate::pdf_tools::tr("Kein Zertifikat zum Schlüssel in der Datei", "No certificate for the key in the file")))?;
        let mut chain = certs;
        let cert = chain.remove(idx);
        chain.insert(0, cert.clone());
        Ok(PfxSigner { key, cert, chain })
    }

    /// Für Tests: Schlüssel (PKCS#8, DER) und Zertifikate direkt.
    #[cfg(test)]
    pub fn from_der(key_der: &[u8], certs: Vec<Vec<u8>>) -> Result<PfxSigner, SignError> {
        Self::from_parts(Some(key_der), certs)
    }
}

impl CryptoSigner for PfxSigner {
    fn sign_hash(&self, hash: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match &self.key {
            Key::Rsa(k) => {
                let pad = match hash.len() {
                    32 => rsa::Pkcs1v15Sign::new::<sha2::Sha256>(),
                    48 => rsa::Pkcs1v15Sign::new::<sha2::Sha384>(),
                    64 => rsa::Pkcs1v15Sign::new::<sha2::Sha512>(),
                    _ => return Err(CryptoError::SigningFailed("unerwartete Hash-Länge".into())),
                };
                k.sign(pad, hash).map_err(|e| CryptoError::SigningFailed(e.to_string()))
            }
            Key::P256(k) => {
                use p256::ecdsa::signature::hazmat::PrehashSigner;
                let s: p256::ecdsa::Signature = k.sign_prehash(hash).map_err(|e| CryptoError::SigningFailed(e.to_string()))?;
                Ok(s.to_der().as_bytes().to_vec())
            }
            Key::P384(k) => {
                use p384::ecdsa::signature::hazmat::PrehashSigner;
                let s: p384::ecdsa::Signature = k.sign_prehash(hash).map_err(|e| CryptoError::SigningFailed(e.to_string()))?;
                Ok(s.to_der().as_bytes().to_vec())
            }
        }
    }

    fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    fn certificate_chain_der(&self) -> Vec<&[u8]> {
        self.chain.iter().map(|c| c.as_slice()).collect()
    }

    fn digest_algorithm(&self) -> DigestAlgorithm {
        match self.key {
            Key::P384(_) => DigestAlgorithm::Sha384,
            _ => DigestAlgorithm::Sha256,
        }
    }

    fn signature_algorithm(&self) -> SignatureAlgorithm {
        match self.key {
            Key::Rsa(_) => SignatureAlgorithm::RsaPkcs1v15,
            Key::P256(_) => SignatureAlgorithm::EcdsaP256,
            Key::P384(_) => SignatureAlgorithm::EcdsaP384,
        }
    }
}
