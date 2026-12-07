[← README](../../README.md) · **English** · [Deutsch](../de/pdf-redact-sign.md)

# PDF: redacting and digital signatures

Part of the PDF tools (#524, 3.11.0). Both functions work offline and always write a **new file**; the original is never changed. Agents may never redact or sign (not even at level *Control*).

## Redacting

Redacting removes content for real – a black box drawn over text is not enough, because the text would still be in the file. Paneldeck therefore re-creates every page that has a redaction as an **image**.

**Finding what to redact**

- draw a rectangle, or select text;
- a search term or a regular expression (whole words / case optional);
- ready-made patterns: e-mail, IBAN (with checksum), phone number, date, German tax ID (with check digit).

All hits are shown in a preview list to tick off before anything is written.

**What happens**

| Part | Result |
|---|---|
| Pages with a redaction | rendered at 300 dpi (150–600 adjustable; very large pages automatically lower), the black boxes are burnt into the pixels. Optional: an invisible OCR text layer, without the redacted words. |
| Other pages | stay text/vector, but are cleaned: hidden layers, unused fonts/images, marked-content properties (ActualText/Alt), JPEG metadata (EXIF/XMP/IPTC/comments) are removed; form fields are flattened. Anything that cannot be cleaned safely (inline images, unknown filters, JPEG 2000, unclear layer rules) is rendered as an image as well. |
| Whole file | written completely new (never an incremental save): no document info, no XMP metadata, no annotations, form fields, signatures, attachments, JavaScript/actions, structure tree, layers, page labels or older revisions; a new file ID. |
| Bookmarks | only those ticked in the checklist; bookmarks whose title contains a redacted term are marked. |

**Self-check before saving.** The result is searched for the redacted terms – raw file, every decoded stream, all strings, text operators and the extracted text of each page – and for forbidden structures (second revision, document info, metadata, attachments, JavaScript …). A finding outside the pages kept as text stops the operation: nothing is written. Terms that still appear on pages kept as text (no redaction marked there) are shown as a warning.

The output is `<name>-redacted.pdf` (German interface: `<name>-geschwärzt.pdf`) next to the original; an existing file is never overwritten (`-2`, `-3` …). Password-protected PDFs ask for the password; it is not stored.

## Digital signature

Signatures follow **PAdES B-B** (`ETSI.CAdES.detached`), without a timestamp – Paneldeck does not contact any server.

**Key and certificate**

- a `.pfx`/`.p12` file (all platforms). The password is only used for opening the file; it is never stored or logged.
- Windows: the user's certificate store (*Personal*), including smart cards. The private key stays in Windows; Windows or the card driver asks for the PIN. The store is opened read-only. Only certificates that are allowed to sign (key usage *digital signature* or *non-repudiation*) are listed.
- Supported keys: RSA, ECDSA P-256 and P-384.

**Appearance**

- visible: a box with name, date, reason, location and an optional image (PNG/JPEG), placed by dragging; or in an existing empty signature field of the document;
- invisible.

The signature is appended to a copy, `<name>-signed.pdf` (German: `<name>-signiert.pdf`); an existing signature stays valid.

**Verifying signatures** (when opening a signed PDF) only reads the file: integrity of the signed range, the CMS signature and the certificate chain against the system root certificates plus an own trust list (certificate files `.cer`/`.crt`/`.der`/`.pem`). Results: *valid*, *valid but not trusted* (e.g. self-signed), *invalid*, *not verifiable*; plus "modified after signing". **Revocation is not checked** (that would need the internet) – Paneldeck always says so. The signing time shown is the time claimed by the signer (no timestamp).
