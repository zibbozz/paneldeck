[← README](../../README.md) · **English** · [Deutsch](../de/pdf-redact-sign.md)

# PDF: redacting and digital signatures

Part of the [PDF tools](pdf-tools.md) (#524, 3.11.0): the tools **Redact**, **Digitally sign (certificate)** and **Verify signatures** in the window *PDF tools* (editor menu *Tools → PDF tools …*, or directly *Tools → PDF: Redact …* and so on; the same entries are in the command palette). Like all PDF tools they run in a separate helper process with its memory limit, and *Cancel* stops it. Everything works offline. Results are always a **new file**; the original is never changed and nothing is overwritten (the option *Overwrite existing files* does not exist for these tools). Agents may never redact or sign (not even at level *Control*).

## Redacting

Redacting removes content for real – a black box drawn over text is not enough, because the text would still be in the file. Paneldeck therefore re-creates every page that has a redaction as an **image**. Redaction works on **exactly one PDF** at a time.

**1. Find what to redact**

- search terms (one per line; *Match case*, *Whole words only*);
- a regular expression;
- ready-made patterns: e-mail addresses, IBAN (with checksum), phone numbers, dates, German tax ID (with check digit);
- *Redact whole pages* (e.g. `2,4-5`).

*Search (preview)* searches all pages (needs PDFium) and changes nothing. Every hit is listed with its page and is **ticked**; untick what should stay (*All* / *None*). If the same text stays unticked elsewhere, a warning names those pages. Scans without a text layer find nothing – make them searchable with OCR first. More than 2000 hits are cut off (narrow the search). Rectangles drawn by hand and redacting a text selection are not available yet.

**Bookmarks.** The preview also lists the bookmarks to keep; those whose title contains a found term are marked ⚠ and unticked.

**2. Redact**

| Part | Result |
|---|---|
| Pages with a redaction | rendered at 300 dpi (150–600 adjustable; very large pages automatically lower), the black boxes are burnt into the pixels. Optional *Text layer via OCR*: an invisible text layer without the redacted words (engine and models as in the tool *Text recognition (OCR)*). |
| Other pages | stay text/vector, but are cleaned: hidden layers, unused fonts/images, marked-content properties (ActualText/Alt), JPEG metadata (EXIF/XMP/IPTC/comments) are removed; form fields are flattened. Anything that cannot be cleaned safely (inline images, unknown filters, JPEG 2000, unclear layer rules) is rendered as an image as well. |
| Whole file | written completely new (never an incremental save): no document info, no XMP metadata, no annotations, form fields, signatures, attachments, JavaScript/actions, structure tree, layers, page labels or older revisions; a new file ID. |
| Bookmarks | only those ticked in the preview. |

**Self-check before saving.** The result is searched for the redacted terms – raw file, every decoded stream, all strings, text operators and the extracted text of each page – and for forbidden structures (second revision, document info, metadata, attachments, JavaScript …). A finding outside the pages kept as text stops the operation: nothing is written. Terms that still appear on pages kept as text (not marked there) are shown in the report as a warning ⚠.

The output is `<name>-redacted.pdf` (German interface: `<name>-geschwärzt.pdf`, the suffix can be changed) next to the original or in the target folder; if the name exists, `<name>-redacted (2).pdf` and so on. Password-protected PDFs need the password in *Password of the input*; it is only kept for the running job.

## Digital signature

The tool **Digitally sign (certificate)** creates a digital signature following **PAdES B-B** (`ETSI.CAdES.detached`), without a timestamp – Paneldeck does not contact any server. This is **not** the signature image of the PDF editor (tool *Signature* in an open PDF): that one is only a picture on the page, without a certificate.

**Key and certificate**

- a `.pfx`/`.p12` file (all platforms). The password is only used for opening the file in the helper process; it is never stored or logged.
- Windows: the user's certificate store (*Personal*), including smart cards. The private key stays in Windows; Windows or the card driver asks for the PIN. The store is opened read-only. Only certificates with a private key that are allowed to sign (key usage *digital signature* or *non-repudiation*) are listed; ⟳ reads the list again (e.g. after inserting a card).
- Supported keys: RSA, ECDSA P-256 and P-384.

**Appearance**

- *Invisible*;
- *Box on the page*: on the last page or a chosen page, in a corner (bottom right/left, top right/left, 10 mm from the edge, size in mm), with *Name in the box* (default: from the certificate), date (clock of this computer), reason, location and an optional image (PNG/JPEG);
- *Existing signature field*: *Read fields* lists the empty signature fields of the PDF (only while the PDF has no signature yet and for exactly one file).

Several PDFs can be signed in one run (invisible or box). The signature is appended to a copy, `<name>-signed.pdf` (German: `<name>-signiert.pdf`); signatures already in the file stay valid. Encrypted PDFs have to be unlocked first.

## Verifying signatures

The tool **Verify signatures** only reads the files (several at once): integrity of the signed range, the CMS signature and the certificate chain. **Trusted only if the certificate (or a root of its chain) is in your trust list** – Paneldeck does not read the system's root certificates for this (Windows certificate stores, ca-certificates, keychain); even a signature from a public certificate authority only counts as trusted once you add its root certificate to the list. Results per signature: *valid*, *valid, issuer not trusted* (e.g. self-signed), *invalid*, *indeterminate*; plus "changed after signing", the trust anchor and notes. **Revocation is not checked** (that would need the internet) – Paneldeck always says so. The signing time shown is the time claimed by the signer (no timestamp).

### Own trust list (`pdf-trust`)

Certificates you trust yourself are files in the folder `pdf-trust` in the [data folder](data-and-backups.md) – for Paneldeck only, portable with the data folder and part of its backups. Windows certificate stores are **neither read nor changed** for this list.

- *Trust this certificate* next to a checked signature puts the root certificate of its chain (or the self-signed certificate) into the list as `<SHA-256>.cer`. Only do this if you know who it belongs to – the tooltip shows the fingerprint to compare. Afterwards the files are checked again.
- *Remove from trust list* takes it out again.
- Under *Trust list*: all trusted certificates, *Add certificate …* (`.cer`, `.crt`, `.der`, `.pem`, also several in one PEM file), *Remove* and *Show folder*. If the root certificate is not part of a signature, add its file here.
- You may also copy certificate files into the folder yourself. Paneldeck reads `.cer`/`.crt`/`.der`/`.pem` directly in the folder (no sub-folders, no links, at most 1000 files of up to 1 MB) and only ever deletes files that contain exactly the one certificate; a bundle file with several certificates is left alone.

## Agents

Redacting, signing, their preview and *Verify signatures* are never available over the agent interface: `pdf_tool` refuses `redact` and `sign` with `forbidden` (see [PDF tools → Agents](pdf-tools.md#agents-mcp)).
