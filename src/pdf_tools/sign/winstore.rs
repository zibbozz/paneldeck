//! Windows-Zertifikatsspeicher (Benutzer, „Eigene Zertifikate“ = `MY`) inkl. Smartcard über CNG/NCrypt.
//!
//! Nur lesend geöffnet (`CERT_STORE_READONLY_FLAG`), es wird nie etwas in einen Speicher geschrieben. Der private
//! Schlüssel verlässt Windows nicht: Paneldeck bekommt nur ein Handle und lässt Windows den Hash signieren
//! (`NCryptSignHash`). Bei Smartcards fragt Windows bzw. der Kartentreiber selbst nach der PIN – Paneldeck sieht sie
//! nie. Die Kette wird nur aus dem lokalen Speicher/Cache gebaut (`CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL`, kein
//! Nachladen über das Netz).

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use der::Decode;
use underskrift::crypto::algorithm::{DigestAlgorithm, SignatureAlgorithm};
use underskrift::error::CryptoError;
use underskrift::CryptoSigner;
use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::Security::Cryptography::*;

use super::SignError;

/// Ein Zertifikat aus „Eigene Zertifikate“ mit privatem Schlüssel.
#[derive(Clone, Debug)]
pub struct StoreCert {
    /// SHA-1-Fingerabdruck (Kennung im Speicher, keine Sicherheitsfunktion).
    pub thumbprint: [u8; 20],
    pub subject: String,
    pub issuer: String,
    /// Gültig bis (UTC, `JJJJ-MM-TT`).
    pub not_after: String,
    pub expired: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Store(HCERTSTORE);

impl Drop for Store {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CertCloseStore(self.0, 0) };
        }
    }
}

fn open_system_store(name: &str, machine: bool) -> Option<Store> {
    let w = wide(name);
    let loc = if machine { CERT_SYSTEM_STORE_LOCAL_MACHINE } else { CERT_SYSTEM_STORE_CURRENT_USER };
    let h = unsafe {
        CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, loc | CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG, w.as_ptr() as *const c_void)
    };
    (!h.is_null()).then_some(Store(h))
}

unsafe fn cert_der(ctx: *const CERT_CONTEXT) -> Vec<u8> {
    let c = unsafe { &*ctx };
    unsafe { std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize) }.to_vec()
}

unsafe fn has_private_key(ctx: *const CERT_CONTEXT) -> bool {
    let mut len = 0u32;
    unsafe { CertGetCertificateContextProperty(ctx, CERT_KEY_PROV_INFO_PROP_ID, null_mut(), &mut len) != 0 }
}

unsafe fn thumbprint(ctx: *const CERT_CONTEXT) -> Option<[u8; 20]> {
    let mut t = [0u8; 20];
    let mut len = 20u32;
    let ok = unsafe { CertGetCertificateContextProperty(ctx, CERT_SHA1_HASH_PROP_ID, t.as_mut_ptr() as *mut c_void, &mut len) };
    (ok != 0 && len == 20).then_some(t)
}

/// Darf das Zertifikat signieren? (Schlüsselverwendung „Digitale Signatur“ oder „Nichtabstreitbarkeit“, bzw. keine
/// Einschränkung angegeben.)
pub fn can_sign(der_bytes: &[u8]) -> bool {
    let Ok(c) = x509_cert::Certificate::from_der(der_bytes) else { return false };
    let Some(exts) = c.tbs_certificate.extensions.as_ref() else { return true };
    for e in exts {
        if e.extn_id == const_oid::db::rfc5280::ID_CE_KEY_USAGE {
            let Ok(ku) = x509_cert::ext::pkix::KeyUsage::from_der(e.extn_value.as_bytes()) else { return false };
            return ku.digital_signature() || ku.non_repudiation();
        }
    }
    true
}

fn describe(der_bytes: &[u8]) -> (String, String, String, bool) {
    let Ok(c) = x509_cert::Certificate::from_der(der_bytes) else { return (String::new(), String::new(), String::new(), true) };
    let na = c.tbs_certificate.validity.not_after.to_system_time();
    let expired = na < std::time::SystemTime::now();
    let not_after = chrono::DateTime::<chrono::Utc>::from(na).format("%Y-%m-%d").to_string();
    let subject = super::certificate_name(der_bytes).unwrap_or_else(|| c.tbs_certificate.subject.to_string());
    (subject, c.tbs_certificate.issuer.to_string(), not_after, expired)
}

/// Zertifikate des Benutzers mit privatem Schlüssel, die signieren dürfen (inkl. Smartcard-Zertifikate, die Windows
/// beim Einstecken der Karte dort einträgt). Nur lesend.
pub fn list_signing_certs() -> Vec<StoreCert> {
    let Some(store) = open_system_store("MY", false) else { return Vec::new() };
    list_in_store(&store, true)
}

fn list_in_store(store: &Store, need_key: bool) -> Vec<StoreCert> {
    let mut out = Vec::new();
    let mut ctx: *const CERT_CONTEXT = null();
    loop {
        ctx = unsafe { CertEnumCertificatesInStore(store.0, ctx) };
        if ctx.is_null() {
            break;
        }
        unsafe {
            if need_key && !has_private_key(ctx) {
                continue;
            }
            let der_bytes = cert_der(ctx);
            if !can_sign(&der_bytes) {
                continue;
            }
            let Some(t) = thumbprint(ctx) else { continue };
            let (subject, issuer, not_after, expired) = describe(&der_bytes);
            out.push(StoreCert { thumbprint: t, subject, issuer, not_after, expired });
        }
    }
    out
}

/// Stammzertifikate (Benutzer und Computer), nur lesend – Vertrauensanker der Signaturprüfung.
pub fn root_certificates() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for machine in [false, true] {
        let Some(store) = open_system_store("ROOT", machine) else { continue };
        let mut ctx: *const CERT_CONTEXT = null();
        loop {
            ctx = unsafe { CertEnumCertificatesInStore(store.0, ctx) };
            if ctx.is_null() {
                break;
            }
            let d = unsafe { cert_der(ctx) };
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Rsa,
    P256,
    P384,
}

/// Signiert über einen CNG-Schlüssel (Zertifikatsspeicher oder Smartcard).
pub struct NcryptSigner {
    key: NCRYPT_KEY_HANDLE,
    free: bool,
    kind: Kind,
    cert: Vec<u8>,
    chain: Vec<Vec<u8>>,
}

impl Drop for NcryptSigner {
    fn drop(&mut self) {
        if self.free && self.key != 0 {
            unsafe { NCryptFreeObject(self.key) };
        }
    }
}

fn key_kind(key: NCRYPT_KEY_HANDLE) -> Result<Kind, SignError> {
    let get = |prop: &str| -> Option<Vec<u8>> {
        let p = wide(prop);
        let mut len = 0u32;
        unsafe {
            if NCryptGetProperty(key, p.as_ptr(), null_mut(), 0, &mut len, 0) != 0 || len == 0 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            if NCryptGetProperty(key, p.as_ptr(), buf.as_mut_ptr(), len, &mut len, 0) != 0 {
                return None;
            }
            buf.truncate(len as usize);
            Some(buf)
        }
    };
    // NCRYPT_ALGORITHM_GROUP_PROPERTY heißt "Algorithm Group" (mit Leerzeichen).
    let group: String = get("Algorithm Group")
        .map(|b| String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|u| *u != 0).collect::<Vec<_>>()))
        .unwrap_or_default();
    let bits = get("Length").filter(|b| b.len() == 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
    match (group.as_str(), bits) {
        ("RSA", _) => Ok(Kind::Rsa),
        ("ECDSA", 256) => Ok(Kind::P256),
        ("ECDSA", 384) => Ok(Kind::P384),
        _ => Err(SignError::Key(format!("{} {group}/{bits} (RSA, ECDSA P-256/P-384)", crate::pdf_tools::tr("Schlüsseltyp nicht unterstützt:", "Key type not supported:")))),
    }
}

impl NcryptSigner {
    /// Öffnet das Zertifikat mit diesem Fingerabdruck aus „Eigene Zertifikate“ und holt ein Handle auf den
    /// privaten Schlüssel (bei Smartcards kann Windows dabei bzw. beim Signieren nach der PIN fragen).
    pub fn from_store(thumb: &[u8; 20]) -> Result<NcryptSigner, SignError> {
        let store = open_system_store("MY", false).ok_or_else(|| SignError::Key(crate::pdf_tools::tr("Zertifikatsspeicher nicht lesbar", "Certificate store not readable")))?;
        let blob = CRYPT_INTEGER_BLOB { cbData: 20, pbData: thumb.as_ptr() as *mut u8 };
        let ctx = unsafe {
            CertFindCertificateInStore(store.0, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0, CERT_FIND_SHA1_HASH, &blob as *const _ as *const c_void, null())
        };
        if ctx.is_null() {
            return Err(SignError::Key(crate::pdf_tools::tr("Zertifikat nicht (mehr) im Speicher", "Certificate no longer in the store")));
        }
        let r = unsafe { Self::from_context(ctx, store.0) };
        unsafe { CertFreeCertificateContext(ctx) };
        r
    }

    unsafe fn from_context(ctx: *const CERT_CONTEXT, extra_store: HCERTSTORE) -> Result<NcryptSigner, SignError> {
        let cert = unsafe { cert_der(ctx) };
        if !can_sign(&cert) {
            return Err(SignError::Key(crate::pdf_tools::tr("Zertifikat ist nicht zum Signieren bestimmt", "The certificate is not meant for signing")));
        }
        let mut key: HCRYPTPROV_OR_NCRYPT_KEY_HANDLE = 0;
        let mut spec: CERT_KEY_SPEC = 0;
        let mut free: BOOL = 0;
        let ok = unsafe {
            CryptAcquireCertificatePrivateKey(ctx, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG | CRYPT_ACQUIRE_COMPARE_KEY_FLAG, null(), &mut key, &mut spec, &mut free)
        };
        if ok == 0 || spec != CERT_NCRYPT_KEY_SPEC {
            if ok != 0 && free != 0 && spec != CERT_NCRYPT_KEY_SPEC {
                unsafe { CryptReleaseContext(key, 0) };
            }
            return Err(SignError::Key(crate::pdf_tools::tr("Privater Schlüssel nicht verfügbar (Karte gesteckt?)", "Private key not available (card inserted?)")));
        }
        let mut s = NcryptSigner { key, free: free != 0, kind: Kind::Rsa, cert: cert.clone(), chain: vec![cert.clone()] };
        s.kind = key_kind(key)?;
        s.chain = unsafe { local_chain(ctx, extra_store) }.unwrap_or_else(|| vec![cert]);
        Ok(s)
    }

    /// Für Tests: vorhandenes (flüchtiges) NCrypt-Handle mit Zertifikat; das Handle gehört danach dem Signierer.
    #[cfg(test)]
    pub fn from_handle(key: NCRYPT_KEY_HANDLE, cert: Vec<u8>) -> Result<NcryptSigner, SignError> {
        let kind = key_kind(key)?;
        Ok(NcryptSigner { key, free: true, kind, chain: vec![cert.clone()], cert })
    }
}

/// Kette aus dem lokalen Speicher/Cache (kein Netz), ohne das Stammzertifikat selbst zu verlangen.
unsafe fn local_chain(ctx: *const CERT_CONTEXT, extra_store: HCERTSTORE) -> Option<Vec<Vec<u8>>> {
    let mut para: CERT_CHAIN_PARA = unsafe { std::mem::zeroed() };
    para.cbSize = std::mem::size_of::<CERT_CHAIN_PARA>() as u32;
    let mut chain: *mut CERT_CHAIN_CONTEXT = null_mut();
    let flags = CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AIA;
    let ok = unsafe { CertGetCertificateChain(0, ctx, null(), extra_store, &para, flags, null(), &mut chain) };
    if ok == 0 || chain.is_null() {
        return None;
    }
    let mut out = Vec::new();
    unsafe {
        let c = &*chain;
        if c.cChain > 0 {
            let simple = &**c.rgpChain;
            for i in 0..simple.cElement as usize {
                let el = &**simple.rgpElement.add(i);
                out.push(cert_der(el.pCertContext));
            }
        }
        CertFreeCertificateChain(chain);
    }
    (!out.is_empty()).then_some(out)
}

impl CryptoSigner for NcryptSigner {
    fn sign_hash(&self, hash: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let alg = match hash.len() {
            32 => wide("SHA256"),
            48 => wide("SHA384"),
            64 => wide("SHA512"),
            _ => return Err(CryptoError::SigningFailed("unerwartete Hash-Länge".into())),
        };
        let pad = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: alg.as_ptr() };
        let (pinfo, flags): (*const c_void, NCRYPT_FLAGS) =
            if self.kind == Kind::Rsa { (&pad as *const _ as *const c_void, BCRYPT_PAD_PKCS1) } else { (null(), 0) };
        let mut len = 0u32;
        let st = unsafe { NCryptSignHash(self.key, pinfo, hash.as_ptr(), hash.len() as u32, null_mut(), 0, &mut len, flags) };
        if st != 0 {
            return Err(CryptoError::SigningFailed(format!("NCryptSignHash 0x{:08X}", st as u32)));
        }
        let mut sig = vec![0u8; len as usize];
        let st = unsafe { NCryptSignHash(self.key, pinfo, hash.as_ptr(), hash.len() as u32, sig.as_mut_ptr(), len, &mut len, flags) };
        if st != 0 {
            return Err(CryptoError::SigningFailed(format!("NCryptSignHash 0x{:08X}", st as u32)));
        }
        sig.truncate(len as usize);
        match self.kind {
            Kind::Rsa => Ok(sig),
            // CNG liefert ECDSA roh (r‖s); CMS erwartet DER.
            Kind::P256 => p256::ecdsa::Signature::from_slice(&sig).map(|s| s.to_der().as_bytes().to_vec()).map_err(|e| CryptoError::SigningFailed(e.to_string())),
            Kind::P384 => p384::ecdsa::Signature::from_slice(&sig).map(|s| s.to_der().as_bytes().to_vec()).map_err(|e| CryptoError::SigningFailed(e.to_string())),
        }
    }

    fn certificate_der(&self) -> &[u8] {
        &self.cert
    }

    fn certificate_chain_der(&self) -> Vec<&[u8]> {
        self.chain.iter().map(|c| c.as_slice()).collect()
    }

    fn digest_algorithm(&self) -> DigestAlgorithm {
        if self.kind == Kind::P384 { DigestAlgorithm::Sha384 } else { DigestAlgorithm::Sha256 }
    }

    fn signature_algorithm(&self) -> SignatureAlgorithm {
        match self.kind {
            Kind::Rsa => SignatureAlgorithm::RsaPkcs1v15,
            Kind::P256 => SignatureAlgorithm::EcdsaP256,
            Kind::P384 => SignatureAlgorithm::EcdsaP384,
        }
    }
}

// NCrypt-Handles sind prozessweit gültige Kennungen; Windows serialisiert die Aufrufe selbst.
unsafe impl Send for NcryptSigner {}
unsafe impl Sync for NcryptSigner {}

/// Für Tests: flüchtiger (nie gespeicherter) P-256-Schlüssel im Microsoft Software Key Storage Provider.
#[cfg(test)]
pub fn ephemeral_p256(d: &[u8; 32], x: &[u8; 32], y: &[u8; 32]) -> Option<NCRYPT_KEY_HANDLE> {
    let mut prov: NCRYPT_PROV_HANDLE = 0;
    let name = wide("Microsoft Software Key Storage Provider");
    if unsafe { NCryptOpenStorageProvider(&mut prov, name.as_ptr(), 0) } != 0 {
        return None;
    }
    let mut blob = Vec::with_capacity(8 + 96);
    blob.extend_from_slice(&BCRYPT_ECDSA_PRIVATE_P256_MAGIC.to_le_bytes());
    blob.extend_from_slice(&32u32.to_le_bytes());
    blob.extend_from_slice(x);
    blob.extend_from_slice(y);
    blob.extend_from_slice(d);
    let typ = wide("ECCPRIVATEBLOB");
    let mut key: NCRYPT_KEY_HANDLE = 0;
    // Ohne Schlüsselnamen (keine NCryptBufferDesc) bleibt der Schlüssel flüchtig – nichts wird gespeichert.
    let st = unsafe { NCryptImportKey(prov, 0, typ.as_ptr(), null(), &mut key, blob.as_ptr(), blob.len() as u32, 0) };
    super::keys::wipe(&mut blob);
    unsafe { NCryptFreeObject(prov) };
    (st == 0).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_lists_only_signing_certs() {
        // Eigener Speicher im Arbeitsspeicher – der echte Speicher des Benutzers wird nicht angefasst.
        let (cert, _) = crate::pdf_tools::sign::tests::self_signed_p256("Speichertest", true);
        let (cert_no_sign, _) = crate::pdf_tools::sign::tests::self_signed_p256("Nur Verschlüsselung", false);
        let h = unsafe { CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, null()) };
        assert!(!h.is_null());
        let store = Store(h);
        for c in [&cert, &cert_no_sign] {
            let ok = unsafe { CertAddEncodedCertificateToStore(store.0, X509_ASN_ENCODING, c.as_ptr(), c.len() as u32, CERT_STORE_ADD_ALWAYS, null_mut()) };
            assert_ne!(ok, 0);
        }
        let list = list_in_store(&store, false);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].subject, "Speichertest");
        assert!(!list[0].expired);
        // Ohne privaten Schlüssel taucht nichts in der Signierliste auf.
        assert!(list_in_store(&store, true).is_empty());
    }
}
