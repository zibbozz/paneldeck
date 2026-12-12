[← README](../../README.md) · **English** · [Deutsch](../de/pdf-tools.md)

# PDF tools

The window **PDF tools** converts, merges, compresses, protects, compares, recognizes, redacts and digitally signs PDFs – one file or many at once. Open it from the Editor tab: menu *Tools → PDF tools …* – or pick a tool directly: *Tools → PDF: Compress …* and so on. The command palette has the same entries (`PDF: …`). From Explorer or the file manager: the context menu group *Paneldeck ▸ PDF ▸* opens the window with the tool and the selected files filled in – switch the entries on under *Settings → General → Context menu* ([Windows integration](windows-integration.md)). The run always starts with your click on **Start**. *(Since 3.11.0.)*

On the left is the tool list with a search field. On the right: the files, the options of the tool, the output and **Start**. Below, a line per file shows the result, the files written (click = show in folder) and notes.

Several files are a **batch**: every file is processed on its own, a failing file does not stop the others, and the report says which ones failed and why.

The **file list** keeps the order you choose: drag a row by its grip (the three lines on the left) or use ↑/↓; ✕ removes a file. The order matters for *Merge PDFs* and *Images → PDF* (one PDF).

## Tools

| Tool | What it does |
|---|---|
| Images → PDF | JPG, PNG, BMP, WebP into one PDF (or one per image). Page = image size (from the file's dpi, otherwise the dpi you set) or a paper size (A3, A4, A5, Letter, Legal) with margin and orientation (automatic, portrait, landscape). JPEG is embedded unchanged; other images are stored lossless, transparency is kept. The EXIF rotation of photos is applied. |
| Text/Markdown → PDF | `.md` as Markdown (headings, bold/italic/code, lists and task lists, code blocks, quotes, tables, rules, links – only `http`, `https` and `mailto` become clickable), other files as plain text (a form feed starts a new page). Paper size, landscape, margin, font size, page numbers. The text is searchable; the fonts (Ubuntu Light, Hack) are embedded as a subset. Characters the fonts lack are shown as `?` and counted in the report. |
| PDF → text | The text layer as `.txt`, optionally with a separator line per page and for a page range. Scans have no text layer – use OCR first. |
| PDF → Markdown | Like PDF → text, plus a heuristic: larger font sizes become headings (up to four levels), bullets and numbers become lists, hyphenated words at line ends are joined. |
| PDF → images | Every page (or a page range) as PNG or JPEG at 72–600 dpi. Very large pages get a lower resolution so an image stays below 120 megapixels. Needs PDFium. |
| Extract images | Embedded images as files: JPEG and JPEG 2000 unchanged, everything else as PNG. Images Paneldeck cannot decode (e.g. CCITT, JBIG2) are counted as skipped. |
| Merge PDFs | Two or more PDFs into **one new PDF**, in the order of the file list; the same file may appear more than once (e.g. a cover page at the front and the back). *Bookmark per file* (on by default): a bookmark with the file name that jumps to the file's first page, with the file's own bookmarks below it; off: the existing bookmarks one after another. Named link targets are resolved per file, so links and bookmarks keep pointing at the right page. Form fields whose name already appears in an earlier file are renamed (`name_2`, …) – in one PDF equal names would share one value. Password-protected or permission-locked PDFs must be unlocked first; such files and damaged files are reported per file and then **nothing** is written. Digital signatures of the inputs are not valid in the result (the report says so; the originals stay valid). Not carried over: tags (accessibility structure), file attachments, page labels, the layer list (all layers stay visible), document scripts and open actions – the report names what was there. The result is `<first file>-merged.pdf` next to the first file (or in the target folder), never overwritten. |
| Compress | *Lossless*: remove unused objects, compress streams, merge identical streams. *Screen* (96 dpi), *Standard* (150 dpi), *Print* (300 dpi): additionally, colour and grey images that have more pixels than needed for their size on the page are scaled down and stored as JPEG – only when that makes them smaller. If the whole file does not get smaller, nothing is written and the report says so. |
| Protect | AES-256 (PDF 2.0 / Acrobat X and later). *Open password*: needed to open the file. *Owner password*: needed to change the permissions; without it a random one is used. Without an open password the file opens freely and only the permissions apply – they are only a hint, many readers ignore them. An already protected file cannot be protected again: unlock it first. |
| Unlock | Removes the protection when you know a password. A file that only has permissions (opens without a password) needs the **owner password**. |
| Compare | Exactly two PDFs. *Text*: a `.diff` file (unified format, with a marker line per page) and the changed pages in the report. *Visual*: per changed page an image with the differences – red = only in the first file, green = only in the second, orange = changed (needs PDFium). |
| Text recognition (OCR) | Adds an invisible text layer so the PDF becomes searchable and copyable; optionally also a `.txt` or `.md` with the recognized text. Pages that already have text are skipped unless *Also recognize pages that have text* is on. Scanned pages (one image covering the page) are read directly; other pages need PDFium to be rendered. |
| Tool chain | Compress → OCR → protect in one run, one output file. Protect always comes last. Save the chosen steps and options as a **template** (name + *Save as template*; *Load …* and *Delete* in the same place). Templates are stored in `pdf-chains.json` in the data folder; **passwords are never saved** – for *Protect* a template keeps only the permissions, the passwords are asked for every run. |
| Redact | Really removes content from **one** PDF: search terms, regular expressions, patterns (e-mail, IBAN, …) or whole pages, a preview to tick, affected pages become images, everything hidden is removed. See [Redacting and digital signatures](pdf-redact-sign.md#redacting). |
| Digitally sign (certificate) | PAdES signature with a `.pfx`/`.p12` file or (Windows) a certificate from the certificate store / smart card; invisible, as a box in a corner or in an existing signature field. Offline, without timestamp. See [Digital signature](pdf-redact-sign.md#digital-signature). |
| Verify signatures | Checks existing digital signatures offline (revocation not checked) and manages your own trust list `pdf-trust`. Writes no files. See [Verifying signatures](pdf-redact-sign.md#verifying-signatures). |

## Output

- **Next to the source** (default) or in a **target folder**.
- A **suffix** is added to the file name (default per tool, e.g. `-compressed`). Converted files keep the name with the new extension (`report.md` → `report.pdf`); pages and images get `-p1`, `-p2` …
- Paneldeck **never overwrites** an existing file or the source: it picks `name (2).pdf` instead. Only with *Overwrite existing files (including the source!)* ticked does it replace files – the file is written to a temporary file first and then swapped in. *Merge PDFs*, *Redact* and *Digitally sign* have no such option: their result is always a new file.

## Passwords

- The field *Password of the input* opens protected PDFs for any tool (compress, convert, OCR …). A result made from a password-protected PDF is **no longer protected** – the report says so; use the tool chain with *Protect* to protect it again.
- A file that only has permissions (opens without a password) is not changed by compress, OCR or the chain unless you enter the owner password.
- Passwords live only in the input fields and in the running job. The fields are cleared when the job starts; Paneldeck never saves or logs a password, and it is not on the command line of the helper process.

## OCR engine

- **ocrs** (built in, pure Rust) needs two model files (about 12 MB together, licence CC-BY-SA 4.0). Paneldeck downloads them only when you click *Download models* in the OCR options – from `huggingface.co/robertknight/ocrs` at a fixed revision – checks size and SHA-256, and stores them in the models folder under `ocr` (default `paneldeck-data\models\ocr`). They are checked again before every use; a changed file is never loaded. ocrs recognizes Latin script (English works best).
- **Tesseract** is used when it is installed (found in `PATH`, `C:\Program Files\Tesseract-OCR`, `%LOCALAPPDATA%\Programs\Tesseract-OCR`, `/usr/bin`, `/opt/homebrew/bin` …). Languages are Tesseract's codes joined by `+` (e.g. `deu+eng`); the language data must be installed with Tesseract.
- *Automatic* uses ocrs when its models are there, otherwise Tesseract. Without either, OCR reports an error per file. Nothing is downloaded without a click.

## PDFium

*PDF → images*, the visual comparison and OCR of pages that are not plain scans render pages with PDFium (the same library as the PDF view). It ships with Paneldeck and is loaded the same way: only from the program folder and only if its SHA-256 matches the value built into Paneldeck. Without it (or with a file that does not match) these tools report an error per file; the other tools work without it.

## Safety

PDFs from elsewhere are treated as hostile input:

- The work runs in a separate helper process (`paneldeck --pdf-tools-worker`, internal). If a file makes it crash or hang, only that job fails; *Cancel* and closing the window end it.
- The helper has a **memory limit**: half the RAM, at least 2 GB and at most 8 GB (Windows: a job object that also ends the helper when Paneldeck ends; Linux: `RLIMIT_DATA`; macOS: only the limits below). A file that needs more fails with "The helper process stopped unexpectedly".
- Limits: files up to 512 MiB, up to 10,000 pages, decompressed streams up to 256 MiB, images up to 120 megapixels, text output up to 32 MiB, nested forms up to 8 levels.
- JavaScript, form actions and embedded files in a PDF are never run or opened.

## Agents (MCP)

With the level **Control** (area *General*) agents can run the PDF tools with the MCP tool `pdf_tool`: images/text → PDF, PDF → text/Markdown/images, extract images, compress, compare, OCR and merge – on up to 50 files per call; the call waits for the result (`timeout_seconds`, default 600). The rules:

- Results are always **new files** next to the source (with the tool's suffix, or `name (2).pdf` if the name exists; *merge* next to the first file); nothing is overwritten and there is no target folder.
- **Never** protect, unlock, redact or sign, and **never passwords** – password-protected PDFs fail.
- Only files whose extension fits the tool (images, `.txt`/`.md`/… or `.pdf`). Files in Paneldeck's data folder, in locked projects and in projects the agent may only read are refused.
- Only **local** files, with the same rules as `editor_open`: never network or UNC paths (`\\server\share`, `\\wsl.localhost\…`, mapped network drives), device paths (`\\.\…`, `\\?\…`, `CON`, `NUL` …, `/dev`, `/proc`) or data streams (`file.pdf:stream`) – `forbidden` or `bad_args`. The path text is checked before any file access, the resolved path again (a link to a share is refused).
- In **chats** `pdf_tool` follows the chat's file rules: only files in the project folder and the chat's extra folders, never blocked paths (`.ssh`, Paneldeck's data folder …), no results next to a source in `.git` or the program folder, and a sensitive file (e.g. `secrets.txt`) only after you approved the call – like `read_file`, also without *Ask before write actions*.
- Every call is in the call log (*Settings → Agents*) with the tool, the number of files and their names (without folders). For chats with local models the tool is off by default and can be ticked per model.

See the [agent interface](agent-interface.md#pdf-tools).
