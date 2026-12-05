[← README](../../README.md) · **English** · [Deutsch](../de/knowledge-base.md)

# Knowledge base

The **knowledge base** (since 3.8.0) makes books and documents searchable – for local models in the built-in [chat](chat.md) and, read-only, for agents over the [agent interface](agent-interface.md#knowledge-base). Everything stays on this computer and works offline. The originals are only referenced, never copied.

It is **off by default**. Switch it on under *Settings → Models → Knowledge base* and manage it in the [Local AI tab](local-ai.md) → **Knowledge** (since 3.9.0; before that a window behind the book button of the sidebar). The first time, Paneldeck shows a short copyright note: only import what you are allowed to use.

## Bases and projects

- A **base** is a collection of documents with its own settings. Each base is one SQLite file in `knowledge/` in the data folder; `knowledge/bases.json` lists them. The inner format of these files is internal and may change.
- A base belongs to a **project** of the sidebar or to **General**. New bases go to General; change the project in the base's settings. The view filters with the same project pills as the sidebar and starts at the active project.
- **Private**: a base or a single document can be private. Agents do not see it (it looks like it does not exist), but you can use it in your own chat.
- **Backup**: bases are only in the [full backup](data-and-backups.md) when *Include in the full backup* is ticked. The original files are never part of it.

## Importing

Drag files onto the view or use *Add files …*. Nothing can be imported over MCP.

| Format | What is read | Source reference |
|---|---|---|
| PDF | the text layer (pure-Rust parser, in a separate process) | page; chapter from the outline |
| EPUB | the chapters in reading order | chapter (headings) |
| TXT | the text (UTF-8, UTF-16 with BOM or Windows-1252) | chapter for lines such as “Chapter 3” |
| Markdown | the text | chapter from `#`–`###` headings |
| JPG, PNG | the image, described by a vision model | – |

- **Images**: figures in PDF and EPUB and image files are described by a model with vision. PDF pages without a text layer (scans) are read page by page by the vision model. Without a vision model, images are skipped and the document shows how many. Images in formats without a decoder (JBIG2, CCITT, JPEG 2000) are skipped too.
- **Chunking**: text is split by structure (chapters, paragraphs, sentences) into chunks of about 800 tokens with 15 % overlap. Both values, the number of generated questions and the extras can be changed per base; they apply to new imports.
- Reading the same unchanged file again is skipped; *Read again* (↻) re-imports a document.

## Background work

Full-text search works right after the import. The slow steps run in a background queue, one after another:

1. **Images** (vision model),
2. **Embeddings** (only with an embedding model),
3. **Extras**: up to 10 (default 3) generated questions and keywords per chunk,
4. **Chapter summaries**.

Extras and summaries are written by the base's text model – by default the chat model you used last – in the language of the book. The queue can be paused, cancelled per base, and failed steps retried. It continues after a restart.

## Search

- **Full text** (SQLite FTS5) is always available.
- **Vectors**: with an embedding model, every chunk gets a vector, and the search is **hybrid** – both result lists are merged (reciprocal rank fusion).
- Embedding models: a **managed llama.cpp instance** with `--embedding` and a GGUF file you choose (bge-m3 is suggested; nothing is downloaded), **Ollama**, or an **OpenAI-compatible server** on this computer or your own network. Never cloud services.
- The llama.cpp embedding instance appears as its own entry `embedding: <file>` in the process list and counts towards *At most loaded* and the memory check.
- **Changing the embedding model** makes the existing vectors unusable. The view says so and offers *Rebuild …*, which shows the estimated time before it starts. Until then, full-text search keeps working.

## In the chat

In the header of a chat, the 📚 button chooses a base and a mode:

- **Add automatically** (default): the best chunks (default 5; *Settings → Models → Knowledge base*) are searched for every question and added to the system prompt. Space for them is reserved in the context.
- **Model searches itself**: the model gets the tools `search_knowledge` and `read_knowledge` for this conversation (only needs tool support).

Answers cite like `[book, chapter, p. 12]`. A collapsible **Sources** list under the answer shows the chunks used; a click opens the passage with its neighbours.

Private documents of the chosen base are only used in your own conversations – not when an agent started the turn.

## In agent mode

In a chat in [agent mode](chat.md#agent-mode) the main agent and its Explore and Plan subagents may search the knowledge base on their own: as soon as the knowledge base is on and the chat may see at least one base, they get `list_knowledge_bases`, `search_knowledge` and `read_knowledge` – read-only, without approval and without ticking the tools for the model. General subagents never get them. They see what the chat sees: bases of projects the chat may read and, if you chose a private base in the chat header, that one too (its private documents only when no external agent started the run).

## For developers: search API (#328)

The local agent mode (#328) runs the three tools through the chat's normal tool path (caller = the chat; `AgentEnv::knowledge_agent`, `AgentRole::permits`). Other in-app callers use `crate::knowledge::api`:

- `App::knowledge_ctx(caller, how, chosen) -> Ctx` builds the view of a caller: only bases at least at the Read level for the caller's project access, private items only for the chosen base of the own chat.
- `api::list(&ctx)`, `api::search(&ctx, query, mode, limit, base, document) -> Found`, `api::read(&ctx, base, chunk, neighbours)` and `api::run_tool(&ctx, tool, args)` (the three MCP tools as JSON). All are blocking: run them in a worker thread; `ctx.cancel` stops a running embedding.
- `api::auto_context(&ctx, base, question, n)` returns the excerpt block for a prompt and the `SourceRef`s for a source list.
- Results contain imported text and model output: treat them as untrusted data.
