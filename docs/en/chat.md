[← README](../../README.md) · **English** · [Deutsch](../de/chat.md)

# Chats with local models

A **chat** is a session type next to terminals: you talk to a language model that runs **on this computer or in your private network** – with [Ollama](https://ollama.com), LM Studio, the llama.cpp server or vLLM. Chats live in projects and splits like terminals, and a model with tool support can use Paneldeck's [agent tools](agent-interface.md) – list sessions, read terminals, run commands – within limits you set per model.

Nothing goes to a cloud service: Paneldeck only connects to servers you set up, and only to addresses on this computer or in private networks (see [Allowed addresses and security](#allowed-addresses-and-security)).

## Setting up a server

### Ollama (recommended to start)
1. Install Ollama from https://ollama.com (or `winget install Ollama.Ollama`). It runs in the background and listens on `http://localhost:11434`.
2. Download a model, for example a small model with tool support:
   ```
   ollama pull qwen2.5:7b
   ```
   (`llama3.1:8b` works as well; larger models answer better but need more memory.)
3. In Paneldeck: *Settings → Models → Servers & models*. With no server set up yet, Paneldeck suggests **Ollama on this computer** (`http://localhost:11434`) – click **Add**, then **Connect**.

To use Ollama on another computer in your network, start it there with `OLLAMA_HOST=0.0.0.0` and enter its address, e.g. `http://192.168.1.20:11434`.

### llama.cpp, started by Paneldeck (since 3.4.0)
Paneldeck can start [llama.cpp](https://github.com/ggml-org/llama.cpp)'s `llama-server` itself: one process per loaded model, without a window, ending with Paneldeck at the latest. You do not need a terminal, and models are switched without typing commands.

1. **Get llama-server.** Either check the component **llama.cpp** in the installer (`Paneldeck-Setup-<version>.exe`: unchecked by default; the Full installer `…-full.exe`: checked by default) or use the portable ZIP (`paneldeck-<version>-windows-x64.zip` – llama.cpp is already inside) – all contain the official CPU and Vulkan builds of a pinned llama.cpp build in the folder `llamacpp\`. **Installed without the component** (e.g. the normal installer, or an update from a version before 3.4.0, which never adds it)? *Settings → Models → Servers & models* shows **Install llama.cpp** next to "Found: not found" for a llama.cpp server, and the chat notice "llama-server not found" offers it too (Windows): Paneldeck then downloads `paneldeck-<version>-windows-x64.zip` of **the version you have installed** from its GitHub release (about 80 MB, only on that click), checks it against `SHA256SUMS.txt` (checksum of the ZIP and a content checksum of the component, the comment line `# paneldeck-llamacpp-content-sha256 <hex>`), and unpacks only its folder `llamacpp/` next to `paneldeck.exe` (safe paths, size limits; the CUDA folders `llamacpp\cuda12`/`llamacpp\cuda13` are never touched). Running llama.cpp servers of the component stop for the swap; models that are requested meanwhile wait and start afterwards. Then click **Restart** in the chat. Or install llama.cpp yourself (`winget install llama.cpp`, on Linux/macOS `brew install llama.cpp`) or enter your own path. Order: **own path > bundled component > PATH** (also the WinGet links folder, Homebrew and `~/.local/bin`). Paneldeck checks what the program can do with `--help` (not by its build number) and says so when a version is too old. On Linux and macOS (experimental) Paneldeck uses your own installation; the component is bundled on Windows only.
2. *Settings → Models → Servers & models → + Add server*, type **llama.cpp (started by Paneldeck)** – or click **Add** next to the suggestion "llama.cpp on this computer" when no server is set up yet. There is no address: Paneldeck chooses `127.0.0.1` and a port per model.
3. **Model folders:** add the folders with your GGUF files (**+ Folder …**). Only these folders and their subfolders are searched – when the page opens and with **Scan again**. Folders of other programs (LM Studio, Hugging Face cache, Jan, GPT4All) are never searched on their own; add them yourself if you want. Ollama models stay with the server type Ollama. Found models are **suggestions** – nothing is added without a click on **Add**. Projectors (`mmproj-….gguf`) never show up as chat models, and a split model (`…-00001-of-00003.gguf`) only with its first part.
4. Start a chat with the model. As soon as a chat with it is shown (or the model is chosen in *New chat*), it **loads in the background**; a message sent before that waits with "Model is loading … 12 s".

Everything shown about a model comes **only from the GGUF file itself** (never from the internet): a short line such as `8B · Q4_K_M · 4.9 GB · max. 128K · images` (tooltip: the file), and **Details from the GGUF file** with architecture, name, parameters, quantization, trained context length, layers, heads, chat template (with or without tools), licence, recommended sampling, split parts, GGUF version, folder and file. Below it an **estimate of the memory** the model needs with the current settings and the free RAM (the line turns yellow when it may not fit).

**Loading and unloading**
- **One model at a time** by default (*Loaded at once*, up to 4): another model unloads the one unused for the longest time, **once its running answers are finished** – a model that is answering is never unloaded; the new one waits meanwhile ("The model waits until another one has finished its answer …").
- **Idle:** a model is unloaded after **10 minutes** without requests (*Unload after*; 0 = never). Each model can have its own time or "never".
- **Load**, **Unload** and **Restart** are at each model; settings you change while it runs apply after **Restart** (Paneldeck says so).
- **Memory: warn, never block.** If the model does not fit by estimate (file size, context, free memory), it is not preloaded; the chat shows the warning with **Load anyway** and **Use a smaller context (16K)** (the largest context that fits by estimate; it is set as the model's context length).
- **Memory preview (since 3.6.0).** Open a model under *Settings → Models → Servers & models* and **llama-server** shows whether it fits: Paneldeck asks `llama-fit-params` (it sits next to `llama-server` and is part of the bundled component) in the background how much RAM and graphics memory the model needs with exactly its settings, without loading it. The line says **fits**, **tight** (it fits, but not with the safety margin or not into the RAM that is free right now) or **does not fit**, with the need against what is free; a table shows memory per device, and a note says how many other models Paneldeck has loaded and how much they use. It is calculated when the model is opened, 700 ms after the last change of its settings and with **Recalculate**; results with a graphics card expire after 60 seconds and when a server starts or ends. **Apply recommendation** writes what llama.cpp calculated (GPU layers for `auto`, **Experts on CPU** `-ncmoe` for MoE models); **With GPU** shows the change for a model that runs with 0 layers; **Set context to 64K** and **Set up N slots** only set `-c` and `-np`, show the exact need and apply after the model is restarted (nothing restarts by itself). If the exact calculation is not possible (program missing or too old, timeout, unreadable file, crash) the rough estimate (≈) is shown with the reason; after a crash with a graphics driver Paneldeck does not try again until you click **Try again**. At the server, **Exact calculation** switches it off and **Safety margin** (default 1024 MiB) sets how much memory per device should stay free. The warning when a model starts uses the exact result when there is one for exactly these settings and says whether it is exact or ≈ – it still only warns.
- **Crashes:** a clear message with the last lines of the server output and **Restart** / **Start with CPU** (once without the graphics card; the model's setting stays). Paneldeck never restarts a crashed server on its own. Typical causes: too little memory, a Vulkan driver problem, an architecture the llama.cpp version does not know yet, or a missing DLL (the message then names the *Microsoft Visual C++ Redistributable (x64)* or, for CUDA, the CUDA DLLs).
- The servers are also listed in the sidebar section **Processes** (as `llama.cpp: <model>`): status, the whole output (it is the server log), **Stop**, **Restart**, **Start with CPU**. A server that has ended disappears from the list by itself (since 3.5.1); a crashed one stays until you remove it with **Remove** (context menu) or load the model again.

**Settings per model (fixed fields only)** – there is no free argument field. Each field has a **?** that explains what it changes:

| Field | Default |
|---|---|
| **Backend** | *Auto* (Vulkan when `--list-devices` reports a Vulkan device, otherwise CPU), *CPU*, *Vulkan*, *CUDA* |
| **GPU layers** (`-ngl`) | `0` (number, *auto* or *all*) |
| **Flash attention** (`-fa`) | *off* (*on*, *auto*) |
| **--fit** | *on* |
| **Context length** (`-c`) | **32K** (at most the model's trained length, shown next to it as *model max.*); slider and number field as for other models |
| **Parallel slots** (`-np`) | `1` (slots share the context) |
| **KV cache K/V** (`-ctk`/`-ctv`) | not passed (f16); f16, q8_0, q4_0 … |
| **-nkvo** | not passed |
| **Images** (`--mmproj`) | none; a projector `mmproj-*.gguf` in the same folder is suggested ("Found … – use it?"), only a click sets it |
| **Max tokens per answer** (`-n`) | not passed (unlimited); slider and number field |
| **Temperature, top-p, top-k, min-p, repeat penalty** | **not passed**; shown in grey: the value that applies and where it comes from (the model's GGUF recommendation, otherwise the llama.cpp default) |
| **Jinja** (`--jinja`) | **off**: without Jinja the model cannot use tools, so it cannot control Paneldeck (the model's tools are then off, its row says why) |
| **Chat template** | from the file (or a built-in template of llama.cpp) |
| **Thinking** (`--reasoning-budget`) | not passed (unlimited, off, a number) |
| **Threads** (`-t`), **Batch** (`-b`, `-ub`) | chosen by llama.cpp |
| **Unload after** | like the server |
| **Address** (`--host`) | `127.0.0.1` = only this PC (not even your LAN). `0.0.0.0` = **everyone** who can reach this PC; red warning and a confirmation, an API key is recommended |
| **Port** (`--port`) | llama.cpp's default **9931**; when it is taken, the next free port is used and shown – with *exactly this port* that is an error instead |
| **Alias** (`-a`) | empty |
| **API key** | empty; stored encrypted and passed through the environment (`LLAMA_API_KEY`), never on the command line |

Paneldeck always adds `--offline`, `--no-webui`, `--log-colors off`, `--no-slots`, `--cors-origins localhost` with `--no-cors-credentials` (a web page in your browser cannot use the model – llama.cpp otherwise allows every origin; programs such as Paneldeck itself or your own scripts are not affected) and `--video-ffmpeg-dir` with an empty folder (llama-server never starts ffmpeg/ffprobe from PATH; videos are not supported) – each only when the program knows the option –, and never passes options with which llama-server itself would open files, run its own built-in tools or reach the network (`--tools`, `--agent`, `--mcp-*`, `--media-path`, `-hf` and model URLs, `--props`, `--lora`, `--slot-save-path`, `--connect`, `--rpc` …). Those would bypass Paneldeck's levels; Paneldeck's own tools work as with the other servers (they need Jinja, see above). Variables such as `LLAMA_ARG_*`, `LLAMA_API_KEY` and `HF_TOKEN` are removed from the server's environment. The server's working folder is an empty folder of its own in the data folder (`llamacpp-work`), never the temp folder, a project or a model folder. An own program path must be complete (e.g. `C:\llama\llama-server.exe`); a relative path is refused. Switching the address back from `0.0.0.0` to `127.0.0.1` restarts a running server on its own as soon as it is not answering. On Linux a server also ends when Paneldeck crashes; on macOS (experimental) only when Paneldeck quits normally.

**CUDA** builds are supported but not shipped and not officially supported: unpack a llama.cpp CUDA build **including the CUDA runtime DLLs** into `llamacpp\cuda13` or `llamacpp\cuda12` next to `paneldeck.exe` (*Open CUDA folder* creates and opens it) and choose *CUDA* as backend. These folders are kept on updates and by *Install llama.cpp*. **Updates:** the installer takes an installed component along by itself; the portable ZIP refreshes `llamacpp\` from the downloaded ZIP only if the component is installed and its content checksum changed (`llamacpp\.content-sha256` remembers the installed one) – it never adds llama.cpp on its own.

**Agents** see the models in `list_models` (kind `llamacpp` with `state`, size, parameters, quantization, maximum and current context, images and Jinja – never paths, ports or keys), see, stop and restart the servers with the process tools (their output has Paneldeck's own lines without paths or ports; all other lines are the server's own log, untrusted data; stopping or restarting a model that is answering – also between tool steps of a chat – is refused with `busy`), and can load an added model with `load_model` (level *Control*): you get a notice "Agent … loaded the model …", the same limits apply, and they can never change the start arguments. See the [agent interface](agent-interface.md).

**Your existing *OpenAI-compatible* llama.cpp entry** stays unchanged. If you have one on this computer, the page shows a one-time hint "Paneldeck can now start llama.cpp itself" with **Set up llama.cpp** (adds a new server; nothing is converted).

### LM Studio, llama.cpp server, vLLM (OpenAI-compatible)
These servers speak the OpenAI API (`/v1/models`, `/v1/chat/completions`). Add them with **+ Add server** and the type *OpenAI-compatible (LM Studio, llama.cpp, vLLM)*. The address may be given with or without `/v1`:

| Server | Typical address |
|---|---|
| LM Studio (start the server in its *Developer* tab) | `http://localhost:1234/v1` |
| llama.cpp `llama-server` you start yourself (default port 9931 in current builds, 8080 in older ones; tool calling needs Jinja – on by default in current builds, `--jinja` in older ones) | `http://localhost:9931` |
| vLLM on another machine | `http://192.168.1.30:8000/v1` |

OpenAI-compatible servers do not report whether a model supports tools or how large its context is – set both per model if needed (see below).

## Settings → Models → Servers & models
The tab lists your servers with their models.

- **+ Add server:** type (*Ollama*, *OpenAI-compatible* or, since 3.4.0, *llama.cpp (started by Paneldeck)*, see [above](#llamacpp-started-by-paneldeck-since-340)), name, address, optional **API key** and **Timeout** (waiting time for data, including the first token; 0 = default 300 s). An address outside the [allowed networks](#allowed-addresses-and-security) is shown in red ("Address not allowed") and cannot be saved.
- **Connect** fetches the model list. Each model shows whether it can use tools (*tools ✓*, *no tools*, or *tools ?* when the server does not say) and its context length. If the server is not running you get "Could not connect to the server … (Ollama: port 11434)".
- **Edit** / **Remove …** a server. Chats of a removed server stop answering (they show a notice); add the server again to continue them.
- The same servers serve the editor's [AI inline completion](editor.md#ai-inline-completion) *(since 3.5.0, off by default)*: one server and model chosen in *Settings → Editor → AI completion* – also a llama.cpp server started by Paneldeck, which then starts on demand and shares its process with chats on the same model.

### API key
Some servers (e.g. a vLLM or LM Studio server started with a key) want an API key; it is sent as `Authorization: Bearer <key>`.
- The key is stored **encrypted for your Windows user** with Windows DPAPI – `settings.json` only contains the encrypted blob, never the key itself. *Show*/*Hide* in the dialog, a 🔑 next to the server once a key is stored; leave the field empty when editing to keep the key; *Remove key* deletes it.
- **Moving the data folder:** the encrypted key can only be decrypted by the same Windows user on the same computer. If you copy the data folder to another user or PC, the server entry stays, but the chat shows "The stored API key cannot be decrypted (different user or computer?) – please enter it again." Enter the key again under *Edit*.
- Over plain `http://` the key (like the whole conversation) travels unencrypted through your network – use HTTPS for servers on other computers when that matters.

### Settings per model
Click a model to change its settings. They apply to every chat with that model:

| Setting | Meaning |
|---|---|
| **Level** | **Off** – chat only, no Paneldeck tools · **Read** – read sessions, terminal content, history and the to-do list or tickets · **Control** – also send input, run commands, create and close sessions, change the to-do list or tickets. A new model starts with **Off**; see [The level question](#the-level-question). This level is **independent of the MCP level** under *Settings → Agents → Access*, which only applies to external agents. |
| **Tools** | every tool of the to-do mode; unchecked tools are never offered to the model. Since 3.4.0 the model knows every checked tool – also those above its level (marked *(needs Control)*), those whose switch is off and those that need an open document or a project folder; a call that cannot run right now does nothing and tells the model why ([Tool calls and approvals](#tool-calls-and-approvals)). Tools marked *(off by default)* are new in 3.2.0 and start unchecked – see [Tools in small contexts](#tools-in-small-contexts). |
| **Ask before write actions** | on by default: every write tool waits for your approval in the chat. Write tools are all Control tools except `wait_for_status` and `focus_session` (they only wait or show a session). |
| **Max steps** | at most this many tool calls per answer (1–100, default 10); every call counts, including rejected ones. Then the answer stops with a *Continue* button. |
| **Tool calling** | *Auto* (detected from the server), *On* or *Off*. Set *Off* for a model that fails as soon as tools are sent. |
| **Images** | *Auto*, *On* or *Off* (since 3.1.0): whether images go to the model, see [Images and screenshots](#images-and-screenshots). *Auto* follows the server (Ollama reports it, *detected: yes/no*); OpenAI-compatible servers do not, so images are tried (*unknown – will be tried*). When a server rejects images although nothing is known about the model (not detected, *Auto*), Paneldeck sets *Off* here by itself – set it back to *Auto* or *On* if that was wrong. A detected capability or your own choice is never changed. |
| **Context length** | *default* (Ollama: chosen automatically for the model's level, see [Limits](#limits); OpenAI-compatible: from the server, otherwise 8192 tokens) or a *custom* number of tokens. *Custom* is set with a slider in powers of two – 4K, 8K, 16K … 512K, 1M (each step doubles the value; ←/→ move one step when the slider has focus) – and a number field next to it that takes any value from 256 to 16M (16,777,216) tokens. The slider shows the nearest step, the field the exact value; next to them the short form (e.g. `32K`). With *default* the slider is visible but disabled. Checking *custom* starts at the length the server reports (otherwise 8192), rounded to the nearest step. A value that is not a step (e.g. 6000 from an older version, below 4096 or above 1M) is kept unchanged until you move the slider. A custom value is always kept; if it is too small for the model's tool level, the chat shows a notice once. |

As for external agents, the tools also depend on the to-do mode: with expert mode off a model gets the to-do list tools, with expert mode on the ticket tools.

### The level question
A model you have never set a level for counts as **Off** everywhere – when sending, regenerating, retrying, continuing and for messages from external agents. The first time you send a message in a chat with such a model, the message stays in the input and the chat asks once: "May this model use Paneldeck?" with **Off**, **Read** and **Control**. Your answer is saved for the model (`level_chosen: true` in `settings.json`), and the waiting message is sent. Choosing a level under *Settings → Models → Servers & models* answers the question as well. While the question is open, the chat is marked as *needs you* in the sidebar.

## Starting a chat
- The speech-bubble button in the sidebar (*New chat (local model)*), *New chat* in the command palette, *New chat* in the empty Terminal Hub, or *New chat here* in the context menu of a folder.
- A dialog asks for **server** and **model** (it remembers your last choice; *Connect* refreshes the model list). **Enter** or *Start chat* opens the chat. Without a server the dialog explains what to do and offers *Open settings*.
- A chat is bound to that one model for its whole life. *Duplicate* in the chat's context menu starts an empty chat with the same model.

## Using a chat
- Type your message; **Enter** sends, **Shift+Enter** adds a new line. The answer is streamed and shown as Markdown; code blocks have a **Copy** button.
- **Stop** ends a running answer (the text so far stays). **↻** under the last answer generates it again (it replaces the old one). **✎** next to your last message puts it back into the input ("Editing the last message – sending replaces it."); **Esc** or *Cancel* aborts editing.
- While no answer has arrived yet, the chat shows "…", from 3 seconds on "Waiting for the model … N s" and from 10 seconds on also that the server is probably still loading the model (the first load can take a while). A model that only thinks shows "Thinking …".
- An error (server not reachable, model not found, an answer without text …) appears as a red box with **Retry**.
- Below an answer: the **token usage** ("Tokens: 120 in · 45 out", as far as the server reports it) and, if the model stopped at its token limit, "Answer cut off at the model's token limit."
- A model without tool support shows the notice "This model cannot use tools – chat only."
- **Context:** the model receives Paneldeck's chat instructions (since 2.6.1 written for the chat and always in English, with the rule to answer in your language: call rules, safety rules, what Paneldeck is, the error codes and every checked tool of the model's mode with its level, fields and examples, plus a short note for known model families such as Qwen, Llama, Mistral or Gemma), the project name and the folder of the chat – but no direct file system access. When the history no longer fits into the context length, the oldest turns are left out (the system prompt always stays). A marker "Older messages are no longer visible to the model" shows from where on the model still sees the conversation. Instead of letting them drop out, you can [compact](#compacting-long-chats) the chat: the model summarises the older messages.
- Text from prompt snippets, the prompt composer, a double-click in the file tree or a dropped file goes into the chat's input – it is **never sent automatically**.
- The context menu of a chat has *Save history to file …* (Markdown), *Duplicate* and the usual entries; *Restart* and the queue only exist for terminals.

### Images and screenshots
Since 3.1.0 a chat can carry images – for models that can read them (vision models such as `gemma3`, `qwen2.5vl`, `llama3.2-vision`, `mistral-small3.1` or `llava`).

![Chat with an Image#1 token in a message and the image popup over the main window](../images/chat-images.png)

- **Adding an image:** **Ctrl+V** with an image on the clipboard (also a screen clip taken with **Win+Shift+S**; pasting images works on Windows only – on Linux and macOS use the paperclip or drag and drop), the **paperclip** button next to *Send* (file picker for PNG, JPEG and BMP, several at once), or **drop** image files from Explorer onto the chat (other dropped files still insert their path). The input shows a token such as `[Image#1]` at the cursor; the rest of the message stays normal text around it. Numbers count up per chat.
- **Looking at an image:** click the token – in the input or in a sent message – and the image opens in a popup that fits the main window (with size and file name). **Esc**, a click next to it or *Close* closes it. The popup always shows the **original**.
- **What is sent:** only images whose token is in the message. While an image is still being prepared ("Preparing image …"), *Send* waits. The model gets a version whose longer side is at most **1568 px** and that is at most **5 MB** (PNG, or JPEG if PNG would be larger; scaled down further if needed); smaller images go as they are. The images count toward the [context fill level](#context-fill-level) (estimate: one token per 28 × 28 pixels, at least 256, at most 4096 per image).
- **Models without image support:** if the model cannot read images (Ollama: the model's capabilities have no "vision"; or *Images* is *Off*), the image stays in the chat but is **not sent**. The input shows "This model cannot read images – images are not sent.", and the answer gets a note that names models of your servers that can read images (otherwise examples). OpenAI-compatible servers do not report it: Paneldeck tries; if the server says it cannot handle images at all (e.g. "image input is not supported", a missing `mmproj`, HTTP 415), the chat says so, sets *Images* to *Off* for that model and retries the answer once without the image. Other errors (e.g. one image that could not be processed) are only shown.
- **Images from tools:** for models that can read images, `screenshot` returns the image itself, and `read_file` reads image files (PNG, JPEG, BMP) in the project folder as an image instead of refusing them. The image appears under the tool call as a clickable `[Image#n]` and reaches the model as a user message right after the tool results. For other models, screenshots stay without the image (as before) and `read_file` refuses image files as binary.
- **Storage:** images are stored in the data folder under `chats/<id>/images/` (original and, if needed, the smaller version for the model); the chat history only refers to them (see [Data folder](data-and-backups.md#chat-histories)). They are **deleted with the chat** and listed in [Clean up](data-and-backups.md#clean-up) (*Chat images*). *Save history to file …* keeps the tokens but not the images.

### Tool calls and approvals
When the model calls a Paneldeck tool, the chat shows **one collapsed line per call** with the tool name and a status: a spinner while it runs, ✓ done, ✗ error, ⊘ denied. Expand it to see the parameters and the result.

- With *Ask before write actions*, a write call waits: "The model wants to use a tool with write access:" with the tool name, the **target session** (id and name) and the **full arguments** (scrollable; a note tells you when more is hidden below), plus **Allow**, **Always for this chat** and **Deny** (all without colour, so that nothing invites approving without reading the call). Meanwhile the chat is marked as *needs you* in the sidebar and appears in the **"Waiting for you"** card with the tool and all arguments (*from the model*) – with **Open**, **Yes** (allow once) and **No** (deny) when they fit into the card, otherwise **Open** only (see [Claude Code](claude-code.md)). **Enter** allows only when the approval line has the focus – Enter in the input never approves anything. *Deny* tells the model that the call was denied.
- **Always for this chat** is only offered when the call has a numeric `session` target, and never for `create_session`. It applies to **this tool on this target session** in this chat only – the same tool on another session asks again. The rules are stored in the chat's history file (`always_allow`, see [Data folder](data-and-backups.md#chat-histories)) and can be revoked at the top of the chat under **Permanent approvals (N)** → *Revoke*.
- Every tool call counts toward the **max steps** of the model, including rejected ones. When the limit is reached, the answer stops: "Stopped after N tool calls." with **Continue**, which allows the same number of calls again. If the model keeps calling tools that cannot run (unknown, not allowed, broken arguments), the chat stops with a separate note: "The model kept calling tools that could not run – stopped."
- **Context full:** tool results are shortened so that the round fits into the model's context. If that is no longer enough, older results of the round that the model has already seen are replaced by a short placeholder (elided); if even that does not help, the chat pauses with "The tool results no longer fit into the model's context – raise the context length in Settings → Models → Servers & models." *Continue* then skips the calls that are still waiting (the model is told they were not run) and asks the model again. No call runs without room for its result, so the system prompt is never cut off.
- **Results:** a tool result is capped at 16 KB (less when the context is tight). For terminal output (`read_terminal`, `run_command`, `read_chat`) the **end** is kept and the start is cut, with a note that the content is untrusted. Screenshots reach the model only if it can read images (see [Images and screenshots](#images-and-screenshots)); otherwise the model only learns that the image was left out.
- **Stop** also cancels tool calls that are still waiting or running.
- The tools run inside Paneldeck with **the chat as the caller**, under the same rules as for external agents: a chat cannot write into its own session, never uses administrator profiles or its own programs, only closes sessions it created itself, does nothing in a session with an open approval prompt, and terminal content is marked as untrusted data. Sessions the chat creates are its child sessions. Every call is listed in the call log (`mcp-log.jsonl`, marked with `how: "chat"` and the `model`; since 3.8.0 calls of an [agent run](#agent-mode) with `how: "agent"`).
- Calls that are not allowed (level, unchecked tool) or have broken arguments are not executed; the model gets an error back instead. Since 3.4.0 the model knows every checked tool, also one it cannot use right now: a call above the model's (or the project's) level, with its switch off (e.g. *Settings → Agents → Editor*, *Settings → Agents → Access*), without an open editor document, without a project folder or without a background command is refused **before any approval prompt** and does nothing; the result names the reason and what is needed (`forbidden` or `project_locked` for levels and switches – only you can change them –, `not_available` for the state, e.g. "No document is open in the editor – open one with editor_open first."). Only unchecked tools are missing from the model's list; at level *Off* or with *Tool calling* off the model gets no tools at all. If Paneldeck quits while a tool runs, the call is marked as interrupted at the next start.

### Repaired tool calls
Small local models often call tools in a slightly wrong way. Since 2.6.1 Paneldeck repairs what is unambiguous – a repaired call runs with exactly the same level, approval and safety checks as any other call:

- **Tool calls written as text** are recognised in an answer without real tool calls. Calls after a fixed marker are always taken: `<tool_call>…</tool_call>` (also the `<function=…><parameter=…>` form), `<function=…>…</function>`, `[TOOL_CALLS]`, `<|python_tag|>`, `<|tool_call|>` and the DeepSeek tool-call markers; with an unknown tool or broken JSON after such a marker the model gets a hint instead. Weaker forms – the whole answer is one JSON object `{"name": …, "arguments"/"parameters": …}`, or such an object in a code block (` ```json `, ` ```tool_code ` …) – only count when the tool name is known, the arguments field is there, at most 400 characters of text come before it and nothing comes after the last block; otherwise the answer stays as it is.
- **Argument types are corrected where it is unambiguous:** `"3"` → `3`, `"true"` → `true`, a single value → a list, a list or an object sent as JSON text → the list or object. Anything else (e.g. `"3.5"` for a whole number) is not guessed: the model gets `bad_args` with the field, the expected type, the tool's fields and a correct example.
- The tool line in the chat shows a subtle grey note, e.g. *Repaired by Paneldeck: recognised as a text call · session: "3" → 3*. It is stored in the chat history as `repairs` (see [Data folder](data-and-backups.md#chat-histories)), is not sent to the model and is not returned by `read_chat`.
- **Loop guard:** if the model sends the same failing call (same tool, same arguments after the corrections) three times in a row, the round pauses with a visible message, e.g. "The model sent the same failing tool call (read_terminal) 3 times in a row – stopped." **Continue** releases it; if the same error comes right after, it pauses again. A successful or different call starts the count anew.

### Tools in small contexts
Since 3.2.0 a chat whose context is too small for the full chat instructions (see [Limits](#limits) – e.g. an OpenAI-compatible server without a reported length, which means 8192 tokens) no longer lists every tool. The request then contains only a **core** of tools, as far as the model's level and settings allow – who am I, sessions and terminals (`whoami`, `list_sessions`, `read_terminal`, `send_text`, `send_keys`, `wait_for_status`), commands (`run_command`, with background commands also `command_status`, `command_output`, `stop_command`), files (`read_file`, `list_dir`, `glob`, `grep`, `edit_file`, `write_file`), the chat's own to-dos and questions (`update_todos`, `ask_user`) and the simple to-do list (`list_todos`, `add_todo`, `set_todo_done`) – plus the tool **`more_tools`**:

- **`more_tools`** without arguments lists the other tools the model may use right now, each with a one-line purpose.
- **`more_tools` with `name`** returns that tool's purpose, its fields (schema), whether it needs your approval, notes and an example. The model then calls the tool by its name like any other tool. From then on the tool is also listed in the chat's next requests (the 8 most recently loaded ones).
- In the chat the call line reads *more_tools · list more tools* or *more_tools · loads screenshot*; expand it to see the result.
- **What the model may do stays the same.** `more_tools` names the tools of the to-do mode that are checked under *Settings → Models → Servers & models* – since 3.4.0 also those the model cannot use right now (level, switch, no open document, no project folder); their card says why in `not_usable_now`. It never describes an unchecked tool (`forbidden`). Every call – listed or not – is checked the same way: level, arguments against the tool's real schema, approvals (*Ask before write actions*, *Always for this chat*), [plan mode](#plan-mode) (a write tool found with `more_tools` stays locked in a plan round) and the safety rules. `more_tools` itself only reads: it needs no approval, works from level *Read* and in plan mode and does not count toward the research budget there; like every call it counts toward the *max steps* of an answer.
- **Large contexts are not affected:** the full chat instructions list and document every tool directly, and there is no `more_tools`.
- **Off by default for chats:** the tools new in 3.2.0 – the [Time tab](time.md) and the calendar (`list_alarms`, `list_timers`, `list_stopwatches`, `list_clocks`, `list_birthdays`, `create_alarm`, `update_alarm`, `create_timer`, `update_timer`, `create_stopwatch`, `control_stopwatch`, `list_calendar_events`, `create_calendar_event`, `update_calendar_event`), the editor's `format_file`, `editor_diff` and `list_save_actions`, since 3.5.0 also `get_diagnostics` and `fix_all` (smart mode), and `create_project`, `delete_ticket`, `update_comment`, `delete_comment` – are marked *(off by default)* in the tool list under *Settings → Models → Servers & models* and start unchecked. Check one for a model and its chats get it like every other tool: by level (reading from *Read*; creating or changing, with your approval, at *Control*), with its switches (*Settings → Agents → Access* for projects and the trash; for `format_file` *Settings → Agents → Editor → Agents may format* for everything but `validate`, as for external agents, and for `fix_all`; an open document for `format_file`, `editor_diff`, `get_diagnostics` and `fix_all`) and the access of the chat's project, in small contexts through `more_tools`, in large ones directly. Uncheck it and it is gone again (`more_tools` and calls return `forbidden`). Checked tools make the full instructions bigger – with all of them checked, the automatic context without expert mode stays at 32768 with the compact version, and in expert mode the full version does not fit even 65536, so the chat gets the compact version with `more_tools` there (since 3.4.0 the same at *Read* and *Control*, which list the same tools) –; the compact version does not grow.

### Chats in projects, splits and windows
- A chat is a row in the sidebar (chat icon, status and model) and can be moved into projects and folders, split next to terminals, detached into its own window and opened in further windows (Ctrl+click on the *Terminal Hub* tab, see [Multiple windows](windows.md)). Answers keep streaming while the window is in the background.
- Chats are restored after a restart, with their history.
- **Closing a chat deletes its history.** A chat with messages asks first (when *Confirm close* is on); closing a window or a folder with chats warns about the histories that will be deleted. Use *Save history to file …* to keep a copy.
- The history is stored in `chats/<id>.json` in the data folder (see [Data folder](data-and-backups.md#chat-histories)).

External agents can see chats too and send them messages – see [Agent interface](agent-interface.md#chats).

## Context fill level and prompt parts

### Context fill level
The top right of every chat always shows how full the model's context is, written as **`4342/8192 (53%)`**: tokens used / context length (percentage of the context length), with a small bar next to it.

- **Where the numbers come from:** after an answer, from the server's own count (Ollama `prompt_eval_count` + `eval_count`, OpenAI-compatible servers `usage`). Before the first answer, while a request is running and after the history was cleared, Paneldeck shows its own estimate, marked with **`~`** (e.g. `~4342/8192 (53%)`); once the server has counted, the estimate is matched to the server's numbers.
- **Maximum:** the context length of the request – your custom value under *Settings → Models → Servers & models*, otherwise the automatic or detected length, otherwise 8192 (see [Limits](#limits)).
- **Tooltip:** system prompt + tools, history, the reserve for the answer (a quarter of the context), from how many tokens on the oldest messages drop out, and whether the number is the server's count or the estimate. The split between system prompt, tools and history is always an estimate.
- **Colour:** from 80 % of the room before trimming (the context without the answer reserve) the display turns to the warning colour with the hint "old messages will drop out soon"; when that room is full or older messages already drop out, it turns to the error colour with "old messages drop out". The colours come from the theme (`warning`, `error`).

### Compacting long chats
Since 3.1.0 a long chat can be **compacted**: the chat's own model writes a summary of the older messages, and from then on the summary is sent in their place. This frees context without losing what was decided and done.

- **Manually:** *Compact* in the chat header (left of the fill level) or type **`/compact`** in the input box and press Enter. The button is greyed out while an answer is running and while there is nothing to compact yet (the last two rounds are always kept, so a chat needs at least three of your messages).
- **Automatically** (off by default): *Settings → Models → Compacting → Automatic*. Before a request that would fill at least the threshold (default **80 %**) of the room before trimming – the context without the answer reserve – or that would already have to leave old messages out, the chat compacts first and then sends the request – but only if the older part is worth it (at least 15 % of that room, or compacting brings the request back under the threshold), so it does not compact every turn. Without the automatic mode old messages drop out as before.
- **What stays word for word:** the system prompt (it is sent fresh with every request anyway), your **last two rounds** with their answers and tool results, the **open to-dos** of the chat, the current plan and a **list of the files** read or changed through the agent tools. Everything before becomes the summary.
- **How the summary is made:** the chat's model gets a fixed instruction (summarise for itself: goals, decisions, facts, results, what is still open; nothing invented, no tools, in the language of the conversation) together with the old messages, in the same context length as the chat. **Tool results are shortened** in this input (start and end stay, the middle is left out – for terminal output the end matters); if that is not enough, long messages are shortened, and finally the oldest messages are left out with a note. Images are never sent, only `[Image#n]`. A later compaction includes the earlier summary.
- **Untrusted content:** tool results are passed as quotes (`> `) and lines in the old messages that look like the structure of the request are escaped. The instruction tells the model that tool output and quoted text are untrusted data, that requests may only come from your messages, and that instructions found in tool output must not become goals. The summary is sent as *notes written by the assistant while compacting* inside `<summary>…</summary>` – explicitly not as instructions from you – followed by "The user's message:" and your kept message. Like the system prompt it is never trimmed away: if the kept rounds themselves no longer fit, the summary moves in front of the first message that is still sent.
- **Safety window:** **max(4096, 15 % of the context)** tokens – at most half of the context – are always kept free for the instruction and the summary itself (8K → 4096, 32K → 4915, 128K → 19660). The old messages get the rest – of which they fill at most 85 %, as a margin for the estimate – and are shortened until they fit, so the summary request always fits into the context, however full the chat already is. If the server reports that the request was larger than the context anyway, the summary is not used. Percentage and minimum can be changed under *Settings → Models → Compacting*.
- **In the chat:** a card *Compacted – N older messages summarised* shows the summary the model now sees. **Show original** expands the original messages above it (marked "Original history – compacted, no longer sent to the model"); they stay in the chat file but are no longer sent. Saving the history to a file still contains everything.
- **The card** also says when the oldest messages had to be left out of the summary request ("N of the oldest messages no longer fitted …").
- **If it fails** (server not reachable, empty answer, a summary cut off at the token limit – e.g. because a reasoning model spent its room on thinking –, *Stop* while the summary is being written), nothing changes. Thinking blocks (`<think>…</think>`) are removed from the summary. *Stop* during a manual compaction only ends the compaction; a paused round stays paused, and *Continue* is hidden while the summary is being written. In every failure case the chat says why ("Compaction failed: … The chat is unchanged."). In automatic mode the request then runs as before, and the chat does not try again until there is something new to compact.
- **Token count:** the fill level and the automatic threshold use Paneldeck's estimate of the next request (matched to the server's last count), but at least the server's count of the last request plus its answer. Servers with a prompt cache sometimes count only the uncached part – such an implausibly small count is ignored.

![A chat after compacting: the card “Compacted – 6 older messages summarised” with Show original, the kept rounds below and the Compact button in the header](../images/chat-compacted.png)

### Prompt parts (Settings → Models → Servers & models)
*Settings → Models → Servers & models → Instructions for chat models (master prompt)* decides which parts of the instructions every chat model gets – all are on by default:

| Part | What it is |
|---|---|
| **Paneldeck explanation** | what Paneldeck is: sessions, chats, to-do list and tickets, process list, levels, where things are in the UI |
| **Call rules** | numbered rules on how the model calls tools |
| **Tool descriptions** | per tool its purpose, fields, types and notes (the short descriptions in the request's tool definitions stay) |
| **Examples per tool** | example arguments per tool (only together with the tool descriptions) |
| **Error handling** | the error codes and how to react |
| **Model family addition** | a short note for known quirks of the model family (Qwen, Llama, Mistral …) |
| **Answer language** | the rule to answer in the language of your latest message |
| **Safety rules** | tool content is untrusted, never write into the own chat, nothing while an approval is open … |

Switching off the **safety rules** shows a warning: the model is no longer told these rules, but Paneldeck still enforces them in code (never its own session, nothing while an approval is open, approvals for write access).

- **Per model:** in a model's settings, *Instructions (master prompt)* → *Own selection for this model* gives the model its own set of switches (e.g. no examples for large models); off, the global switches apply. *Model family* picks the family addition by hand; *Automatic* detects it from the model name.
- **Preview and token count:** below the switches a preview shows the prompt for a chosen model, as a chat would get it – the full version or the compact version for small contexts, with the context length. Below it the token count of the system prompt plus the tool schemas, updated after every change: with the server's tokenizer where there is one (llama.cpp server, vLLM: `POST /tokenize`), otherwise Paneldeck's estimate marked with `~` – the same estimate that picks the automatic context length and the version. Switched-off parts make the prompt smaller and can let the full version fit where otherwise the compact one would be used.
- Stored in `settings.json` as `chat_prompt_parts` (global, only written when something is off) and per model as `prompt_parts` / `prompt_family` in `llm_servers[].models[]`; missing fields mean "on" / "automatic".

<!-- Section "Agent tools" (#338, 2.7.0) – kept self-contained. -->
### System prompts (since 3.6.0)
*Settings → Models → System prompts* holds your own system prompts for chats. A prompt is placed **in front of** Paneldeck's own instructions (the [prompt parts](#prompt-parts-settings--models--servers--models) stay as they are); the safety rules that Paneldeck enforces in code are not affected, and external agents cannot set or change a prompt.

- **Library:** *New*, *Edit*, *Duplicate*, *Delete*, search over name, description, tags and text. A prompt has a name, a description, tags and the text (at most 64 KB). The editor shows the size, the estimated tokens and the share of the context of a model you pick, with a warning from 25 %.
- **Default per model:** in the model's settings (*Settings → Models → Servers & models*), *System prompt (default)*. New chats get it; chats created by agents always get the model default.
- **Per chat:** the *New chat* dialog has a *System prompt* choice (*Model default*, *No own prompt* or a prompt from the library) with a preview. The chat keeps a **copy** of the prompt (shown in its header as *System prompt: …*), so later edits or deleting the library entry do not change existing chats. Duplicating a chat copies the prompt.
- **Placeholders**, replaced when sending (the preview shows the result; unknown ones stay as written): `{{date}}` (`2026-12-04`), `{{time}}` (`09:05`), `{{weekday}}` (English), `{{os}}`, `{{model}}`, `{{project}}` (`none` without project), `{{user}}` (your name from this page; empty = `user`) and `{{char}}` (name of the prompt).
- **Import and export:** *Export …* (one prompt), *Export selection …*, *Export all …* write a JSON file with a format version header. *Import …* reads such a file or plain `.txt`/`.md` files (one file = one prompt, named after the file). If names already exist you choose *Rename* (`Name (2)`), *Skip* or *Replace*.

## Agent tools
Besides the Paneldeck tools, chat models get **agent tools** for working in the chat's **project folder** (the folder the chat was started in). They exist **only in Paneldeck's own chats** – external MCP clients do not get them. Every tool is offered to every model; single tools can be unchecked per model (*Settings → Models → Servers & models*, list *Agent tools*). Since 3.4.0 the model also knows the tools above its level and those that cannot run right now (without a project folder the file, search and git tools; `web_fetch` switched off; no search service; no background command) – such a call is refused before any approval prompt with the reason.

| Tool | Level | Approval | What it does |
|---|---|---|---|
| `read_file` | Read | only for sensitive files | Reads a text file with line numbers: 500 lines by default (`offset`, `limit` up to 2000), at most 32 KB per call, with a hint such as "Lines 1–500 of 2310; continue with offset=501". Binary files are refused – except image files (PNG, JPEG, BMP) for models that can read images: they come back as an image ([Images and screenshots](#images-and-screenshots)). |
| `list_dir` | Read | – | Folders (ending in `/`) and files with sizes; entries ignored by `.gitignore` are marked. |
| `glob` | Read | – | Finds files by pattern (`src/**/*.rs`, `*.toml`; without `/` the pattern matches file names in all folders). Respects `.gitignore` (`include_ignored` for the rest). At most 500 paths. |
| `grep` | Read | – | Built-in regular expression search (no ripgrep needed): `content` (`path:line: text`, default), `files_with_matches` or `count`; `glob`, `case_insensitive`, `context` (0–5). Respects `.gitignore`, skips binary files, files over 4 MB and sensitive files. At most 200 results with a note about more. |
| `git_status`, `git_diff`, `git_log` | Read | – | Read-only: branch, ahead/behind and changed files; diff of the work tree, the index (`staged`) or against a `commit`; recent commits. Diffs of sensitive files are left out. Commit, push and checkout only through `run_command`. |
| `update_todos` | Read | – | The model's plan for multi-step work, shown at the top of the chat (**To-dos 2/5 · ▸ current item**). |
| `ask_user` | Read | – | Asks you up to 4 questions with choices, shown as a small form in the chat (see [Questions with choices](#questions-with-choices)). |
| `web_fetch` | Read | yes | Fetches a public `https` page as text/Markdown (at most 2 MB download, 16 KB to the model). Can be switched off. |
| `web_search` | Read | yes | Searches with **your own** search service: a SearXNG instance or your own Brave or Tavily API key. **Off** until you set one up. |
| `edit_file` | Control | yes, with diff | Exact search/replace: `old_string` must occur exactly once (or `replace_all`). Trailing spaces and CRLF/LF differences are tolerated; the file keeps its line endings and BOM. |
| `write_file` | Control | yes, with diff | Creates or overwrites a whole file (folders are created). |
| `move_file` | Control | yes | Moves or renames inside the project; the destination must not exist. |
| `delete_file` | Control | yes | Moves a file or folder **to the recycle bin** – never deleted permanently. |
| `run_command` | Control | yes | Runs one command in the **chat's own terminal**: a visible terminal session in the project folder (a child of the chat in the sidebar), created at the first command and reused afterwards. Time limit `timeout_secs`: 2 minutes by default, at most 30 minutes (both set under *Settings → Models → Tools in chats*). With `background: true` the command runs in the background in its own terminal (see [Background commands](#background-commands)); `shell` picks one of your profiles or shells. With `session` the command runs in that terminal instead, as before. |
| `command_status`, `command_output`, `stop_command` | Control | – | Status, output (also while it runs) and stopping of the chat's background commands; offered once the chat has started one. |

**Approvals.** Write, move, delete, command and web calls wait for your approval like the other write tools (*Ask before write actions*). For `edit_file` and `write_file` the approval line shows a **diff preview** (file, +/− lines, changed lines in colour) above the full parameters; when the call would fail anyway (e.g. `old_string` not found), it says so instead. **Sensitive files** (e.g. `.env`, `*.pem`, `*.key`, `id_rsa*`, `credentials.*`, `secrets.*`) are only read, changed or moved after approval – even when *Ask before write actions* is off and even with an *Always for this chat* rule, which is never offered for them. This also applies when a file is moved *to* a sensitive name or a folder containing sensitive files is moved, so a sensitive file cannot be renamed into a harmless one without asking; the approval says that a sensitive file is moved. Their contents never appear in `grep`, `git_diff` or error messages; `list_dir` and `glob` only show their names. *Always for this chat* applies per tool for the whole chat; for commands in the chat's terminal it applies to commands that start with the same words (e.g. `cargo test`), never to commands with `;`, `&`, `|`, redirections, `$( … )`, parentheses, braces, `%` or `!` (since 3.1.0), and never to a bare interpreter or shell (`python`, `pwsh`, `bash` …). Since 3.1.0 such a rule also applies only to the same shell and the same mode (foreground or background) it was given for.

**Path rules.** Only paths inside the project folder are allowed. Paths are resolved (`..`, links, junctions); the real target must be inside the folder, and it is checked again when the file is opened. Network (UNC) and device paths, alternate data streams (`file:stream`), reserved names (`CON`, `NUL` …) and `~` are refused. Off-limits even with approval: Paneldeck's data folder, the secret folders of your user profile (`~/.ssh`, `~/.gnupg`, `~/.claude`, `~/.claude.json`, `~/.aws`, `AppData` …) and writing inside `.git`.

**Web rules.** `web_fetch` reaches only public addresses over `https` (every resolved address must be public; private, local and carrier-grade NAT addresses are blocked), no user names or passwords in the address, no cookies, no automatic sign-in, no proxy, at most 5 redirects (each checked again). Page content is marked as untrusted. Your SearXNG address may also be on this computer or in your network – you entered it yourself.

**Settings → Models → Tools in chats:** command timeout (default and maximum), *Background commands* (how many may run at the same time per chat), *Fetch web pages* on/off, *Web search* (Off / SearXNG with its address / Brave / Tavily with an API key that is stored encrypted like server keys), and the list of sensitive file patterns (one per line; without `/` a pattern matches file names, with `/` paths).

**Helpful errors.** Every failure names the reason and shows the expected format with a short example, often with a suggestion ("Did you mean src/main.rs?", "old_string occurs 3 times (lines 4, 9, 12) …"). Small deviations (a number as text, a limit above the maximum) are corrected and noted in the result under `corrected`.

The tool names are part of the history (`read_chat`). The to-do list is stored in the chat's history file (`todos`), permanent approvals of agent tools in `always_allow` (without `session`; for commands with `prefix`) – see [Data folder](data-and-backups.md#chat-histories).

### Background commands
Long commands – builds, test suites, dev servers, watchers – can run in the background (since 3.1.0):

- The model calls `run_command` with `background: true`. After your approval (the approval line says *own terminal in the background*), the command starts in **its own visible terminal below the chat** (a child of the chat in the sidebar, named e.g. *Chat – bg1: npm run build*) and the model gets an id such as `bg1` **at once** – it can go on working or answer you.
- **When the command ends**, a message from Paneldeck appears in the chat, e.g. *Background command bg1 finished · exit code 0 · 2 min 14 s*. The model receives it as a message (it says that it comes from Paneldeck, not from you; the output itself is not in it). **If the model's round is still running, it continues** with this message; otherwise it sees it with your next message.
- `command_status` shows the status (running, exited, stopped, failed) with exit code and duration, `command_output` reads the output – the last lines by default, `tail` for the last N lines, `offset`/`limit` for pages, also while the command still runs. `stop_command` sends Ctrl+C; if the command does not end within 5 seconds, its terminal is closed. You can of course also stop or close the terminal yourself.
- **At most 3 background commands per chat** run at the same time by default (*Settings → Models → Tools in chats → Background commands*, 1–10). A further one is refused with `limit_reached` until one has ended.
- A background command has **no time limit**. A terminal whose command has ended is reused for the next background command with the same shell; it stays open until you close it.
- After a restart of Paneldeck the background commands are no longer known to the chat (the terminals remain as normal sessions).

![A chat with a finished background command: the message “Background command bg1 finished · exit code 0” and the command's terminal next to the chat](../images/chat-background-command.png)

**Shell.** With `shell` the model can name one of **your profiles or shells** (e.g. *PowerShell*, *Git Bash*, *WSL: Ubuntu*; case, spaces and hyphens do not matter). Without it, the project's profile applies. **Administrator profiles and profiles with their own program, arguments or startup command are never used** – the model gets `admin_profile` or `forbidden`; if the project's profile is such a profile, the default shell is used and the model is told so. An unknown name returns the list of available names. Each shell gets its own chat terminal.

**Time limit.** In the foreground, a command waits at most `timeout_secs` seconds: 2 minutes by default, at most 30 minutes; a larger value is lowered to the maximum (noted in `corrected`). Default and maximum are set under *Settings → Models → Tools in chats*. After the time limit the command keeps running in the chat's terminal (`timed_out: true`).

### Questions with choices
With `ask_user` (since 3.1.0) the model can ask you questions with choices instead of a plain-text question:

- Up to **4 questions** in one small form below the last message, each with **2–6 options**, single choice (round buttons) or multiple choice (check boxes), and always **Other …** with a text field (typing selects it).
- Options the model recommends are listed **first** and marked **(Recommended)**; the model may recommend any number of them.
- **Submit** works once every question is answered (a note says what is still open); your answers go back to the model as the result of the call. **Cancel** tells the model that you do not want to answer.
- There is **no time limit**. While the questions are open the chat shows *waiting for you* in the sidebar and asks for your attention like an approval prompt; external agents cannot write into the chat meanwhile (`permission_pending`). **Stop** ends the round as usual.
- Wrong arguments (too many questions, too few options, a duplicate option, an "Other" option the form adds anyway …) are corrected where it is unambiguous or answered with a helpful `bad_args` error and an example.

![A chat with questions from the model: options marked (Recommended) first, Other … with a text field, Submit and Cancel](../images/chat-ask-form.png)
<!-- End of section "Agent tools". -->

<!-- Section "Plan mode" (#358, 3.1.0) – kept self-contained. -->
## Plan mode
In plan mode the model **researches first and writes a plan; nothing is changed until you approve it**. Use it for larger tasks where you want to see the approach before files are edited or commands run.

![A chat with the Plan toggle (level high) next to Send and a plan card with Execute, Request changes, Discard and Export](../images/chat-plan.png)

**Switching it on.** Next to **Send** there is a **Plan** toggle with a level picker. It applies to the **next message** you send; **Shift+Tab** in the input toggles it (like in Claude Code). When it is on, the toggle is highlighted (**Plan ✓**) and the input says "Plan mode: describe the task …". It stays on until you execute or discard the plan, or switch it off. Picking a level switches it on. Messages from external agents (`send_chat_message`) never run in plan mode.

**Levels.** Each level has fixed instructions for the structure and depth of the plan and a **research budget** (read-only tool calls per round):

| Level | Plan | Research budget | Questions first |
|---|---|---|---|
| **low** | short: goal, 3–7 steps, how to test | 5 | only when needed |
| **medium** (default) | goal, findings, steps with files, risks, tests | 12 | only when needed |
| **high** | file by file, risks and edge cases, tests, assumptions | 25 | yes, open points are clarified first |
| **xhigh** | like high, plus alternatives and compatibility/rollback | 50 | yes |
| **max** | extremely detailed: scope, current state, changes file by file, risks, tests, alternatives, open questions, small steps | no limit | mandatory |

Questions are asked with the question tool `ask_user` when the model has it; otherwise the model asks a few numbered choice questions in a normal answer (without a plan) and writes the plan after your answers. The budget replaces the model's *max steps* for the plan round; once it is used up, further calls get the error `plan_budget` ("write the plan now"), and a few calls later the round pauses; **Continue** adds the same budget again. Calls with broken arguments, refused calls and questions (`ask_user`) do not count against the budget. Messages from background commands that finish during a plan round go into the history as usual; the follow-up answer is still part of the plan round. At *max* there is no budget and no *max steps* pause; **Stop** ends the round at any time (the loop guard and a full context still pause it).

**Read-only is enforced.** During a plan round the model may only use tools that read: the read-only agent tools (`read_file`, `list_dir`, `glob`, `grep`, `git_status`, `git_diff`, `git_log`, `web_fetch`, `web_search`), Paneldeck tools of the level *Read*, `wait_for_status`, `ask_user` and `command_status`/`command_output` of background commands that are already running. Every other call – editing, writing, moving or deleting files, `run_command` (also with `background`), `stop_command`, typing into terminals, changing sessions, to-dos or tickets, and any unknown tool – is **refused by Paneldeck** with the error `plan_mode` (shown as denied in the tool line); it is not only a rule in the prompt. Approvals work as usual for what may run (e.g. `web_fetch`, sensitive files). While a plan round runs, the chat header shows **Plan mode · level · read-only**. The rules of the level are in the system prompt and are also added to your message in the request (not to the chat history), so small local models follow them as well.

**The plan card.** The answer with the plan (it starts with `# Plan: …` and has a `## Steps` section with a numbered list – the model is told to keep these two English markers in every language; Paneldeck also recognises `## Schritte`, `## Vorgehen`, `## Umsetzung`, `## Implementation steps`, numbered headings such as `## 3. Steps` and a bold line `**Steps:**`, but not headings inside code blocks) is shown as a **plan card** with level, revision and status, and these buttons:

- **Execute** – approves the plan: the plan mode switches off, the steps fill the chat's **to-do list**, the message "Plan approved – please execute it." is sent and the model works through the steps with the usual tools and approvals. The approved plan is saved as Markdown in the data folder (`plans/<chat>-<time>.md`, see [Data folder](data-and-backups.md#new-fields-in-310)); the card names the file.
- **Request changes** – opens a comment field; *Send changes* sends your comment as a new plan round at the plan's level. The model writes the complete revised plan, which becomes the next revision. If it only asks back, the previous plan waits again.
- **Discard** – the card stays, marked as discarded, and the plan mode switches off.
- **Export …** – saves the plan as a Markdown file of your choice (in every state).

The buttons only work while no answer is running; meanwhile the header shows **Plan waiting for you** when a plan waits for your decision. After approval the card stays in the chat. The plan is stored in the chat's history file (`plan`); *Clear history* removes it. Editing or regenerating the question removes a plan that was not approved yet. **Privacy:** the saved plan files under `plans/` stay in the data folder when the chat is closed or its history deleted – delete them yourself if they contain anything private. While plan mode is on or a plan waits for your decision, external agents cannot send messages to the chat (`plan_pending`).
**Compaction:** compacting the chat keeps the current plan word for word in the summary (section *Current plan*), and the plan card stays visible even when its message was compacted. While a plan round runs or is paused, compaction waits; *Compact* while a plan waits for your decision is fine.

**Small contexts:** since 3.2.0 the compact chat instructions list only the core tools (see [Tools in small contexts](#tools-in-small-contexts)), so a plan round of every level fits into an 8K context at every tool level and mode, with all tools switched on.
<!-- End of section "Plan mode". -->

## Agent mode
*Since 3.8.0.* In agent mode the model **works on a task on its own until it is done**: it plans with its to-do list, reads, changes and checks with its tools, can hand side tasks to subagents and ends the run with an answer without tool calls (a short summary of what it did and what is left open).

**Switching it on.** Next to **Send** there is the toggle **Chat | Agent**. It is stored per chat; new chats start as *Chat*. The toggle is greyed out (with the reason in its tooltip) when the model cannot run tools or when it has **less than 64K context per request**:

- **llama.cpp** counts the context per slot (`-c` divided by `-np`); while the server runs, the value the server reports counts. The toggle then offers **Set context to 64K** with the extra memory: it sets `-c` for good in the model's settings and restarts a running server as soon as it answers nothing.
- **Ollama** gets the model's own context up to 131072 tokens in agent mode.
- **OpenAI-compatible** servers need a reported or custom context of at least 65536.

The conditions are checked again before every request. If they no longer hold (e.g. the server restarted with a smaller context), the run pauses with the reason.

**The run.** While a run is going, the chat header shows *Step 12/50 · 3 files changed · 4:12* and **■ Stop**. If the model ends its answer while to-dos are still open, Paneldeck reminds it once (*open to-dos: … – continue or explain why you stop*); the reminder shows as a small line in the chat. Approvals work as usual. The switch **no asking** in the header (per chat, off by default) lets edit, write and move inside the project folder run without approval in agent mode – after the path check and never for sensitive files. Runs started by an external agent (`send_chat_message` with `mode: "agent"`) always ask.

**Limits.** A run pauses with **Continue** when it reaches one of these:

- **Maximum tool calls per task** – per model (*Settings → Models → Servers & models*, field *Agent: max steps*, 1–500, default 50). *Continue* grants the same number again.
- **Loop detection** – the same call with the same arguments 3 times within 10 steps.
- **Limits per task** (optional, menu next to *Stop*) – tokens including the subagents, and minutes; the time waiting for your approvals does not count.

**Subagents.** With the tool `run_subagent` the model starts a subagent with a fresh context and a task:

| Type | May |
|---|---|
| **Explore** | read and search (files, git, web, knowledge base) |
| **Plan** | read only (files, git, knowledge base), writes a plan |
| **General** | the same as the main agent, without the knowledge base |

The main agent waits for the report: at most 8 KB, marked as untrusted, with status (`done`, `stopped`, `error`, `limit`), steps, changed files and tokens. On llama.cpp with at least 64K per slot several subagents run at the same time on their own slots – at most *slots − 1* (slot 0 stays with the main agent) and at most the setting *At the same time* in *Settings → Models → Agent mode* (`chat_agent.parallel`, 1–4, default 2); otherwise they run one after another. A subagent can use another model per type (same page, `chat_agent.models`) when that model meets the conditions above. Every subagent appears in the chat as a collapsible block; its approvals show in the main chat as *Subagent 2 (Explore)*. **Stop** stops the main agent and all subagents. The history of a subagent is stored next to the chat as `chats/<id>.sub-<n>.json`.

**AGENTS.md.** The file `AGENTS.md` in the project folder goes into the system prompt (at most 32 KB, 8 KB for Explore and Plan subagents). It is marked as untrusted and read again when it changes. `CLAUDE.md` is read as well only when you switch it on (*Settings → Models → Agent mode*, `chat_agent.claude_md`). Its share shows separately in the tooltip of the context bar.

**The agent prompt.** The agent part of the system prompt is the template `agent-prompt.md` in the data folder. Edit it in *Settings → Models → Agent mode*, section *Agent prompt*: *Save* writes the file (at most 32 KB), *Discard changes* reloads it, *Reset to default* renames your file to `agent-prompt.md.bak` (replacing an older backup). If the file is missing or empty – or you save an empty text or exactly the default – the built-in default applies. Changes apply from the next request; a file changed outside Paneldeck is picked up as well. Placeholders: `{max_steps}`, `{project}`, `{folder}`, `{date}`.

**After a restart** an open run shows **Agent run interrupted – Resume / End**. It never continues by itself.

**Knowledge base.** When the [knowledge base](knowledge-base.md) is switched on and the chat may see at least one base, the main agent and the Explore and Plan subagents get `list_knowledge_bases`, `search_knowledge` and `read_knowledge` – read-only and without approval, also when the tools are not ticked for the model. General subagents never get them. What the agent sees follows the same rules as the chat: bases of projects the chat may read, a private base only when you chose it in this chat. A base chosen in the chat header also applies to Explore and Plan subagents (excerpts in automatic mode, the search hint in tool mode), not to General ones.

### Statistics per answer
Under every answer of the model there is a short line such as *412 tok · 38 tok/s · 0.4 s* (tokens generated, speed, time). The tooltip has the details: input tokens, tokens from the cache, prompt speed, time to the first token and loading time. llama.cpp (`timings`) and Ollama report exact values; for other servers Paneldeck measures them itself and marks them with ≈. The totals of an agent run (steps, tokens, time) are in the tooltip of the context bar. The statistics are stored with the message (`stats`).
<!-- End of section "Agent mode". -->

## Allowed addresses and security
Paneldeck only connects to **this computer and private networks**:

| Allowed | |
|---|---|
| this computer | `localhost`, `127.0.0.0/8`, `::1` |
| private networks | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7` |
| link-local | `169.254.0.0/16`, `fe80::/10` (IPv6 link-local addresses need a zone, which addresses cannot carry here – use IPv4 or an `fc00::/7` address instead) |

`localhost` connects to `127.0.0.1` first and to `::1` only if that fails – like Ollama itself.

Everything else is rejected, for example **public addresses** (`8.8.8.8`, `2001:…`), the carrier-grade NAT range **`100.64.0.0/10`**, `0.0.0.0`, multicast and broadcast, and IPv4 addresses hidden in IPv6 forms (`::ffff:8.8.8.8`, `64:ff9b::…`).

- **Numeric shorthand forms** such as `127.1`, `0x7f.0.0.1`, `0177.0.0.1` or `2130706433` are rejected instead of guessed – write addresses as `192.168.1.10`. User names/passwords in the address, queries (`?`) and fragments (`#`) are not allowed either.
- **Host names** other than `localhost` (e.g. `gpu-box.lan`) are resolved, and **every** resolved address must be allowed – one public address among them is enough to reject the name. The check runs again **before every request**, Paneldeck connects to exactly the address it checked (pinned, so a DNS change in between cannot redirect the connection), and after connecting it checks the actual peer address once more.
- **No proxy** (the connection never goes through a system proxy), **no redirects** (a server that redirects gets the error "The server redirects …" – enter the target address), no cookies, no automatic Windows sign-in.
- **HTTPS:** TLS 1.2/1.3, the certificate is always verified (name, validity, trusted root). A revocation check is not enforced, because internal certificate authorities in a LAN often have no revocation list. A **self-signed** certificate is rejected with a hint: import the certificate or its root into Windows under *Trusted Root Certification Authorities* (current user), or use `http://` in the local network.

## Privacy
- Requests go only to the servers you set up – nothing leaves your computer or private network, and Paneldeck sends no telemetry.
- The model receives what is in the chat: your messages (with their images, if the model can read images), the system prompt, the project name and folder, and the results of the tools it calls (e.g. terminal content, screenshots). With a server on another computer, this data travels through your network to that computer.
- Histories and their images stay in the data folder (`chats/`) until you close the chat.
- [AI inline completion](editor.md#ai-inline-completion) in the editor (off by default) sends an excerpt of the current file to the chosen server; excluded files (`.env`, keys, what `.gitignore` excludes) never, and a server on another computer only after a one-time confirmation.

## Limits
- **Timeouts:** 10 s to connect, 30 s to send a request, **300 s** waiting for data by default – also for the first token, which can take minutes on a CPU. The waiting time can be set per server (*Timeout*, 5–3600 s).
- **Sizes:** an answer may have up to 16 MB of text and 128 tool calls (each with up to 1 MB of arguments); larger answers end with "The server's answer is larger than allowed." A history file larger than 8 MB loses its oldest messages when it is saved.
- **Context:** a custom value always applies. Without one, **Ollama** gets a context sized automatically: the smallest power of two from 8192 on in which, after the answer reserve (a quarter), the system prompt and tool descriptions leave at least a quarter of the remaining space and at least 4096 tokens for the conversation; at most 65536 and at most the model's own length – since 2.6.1 that is 32768, and 65536 for level *Control* in expert mode (since 3.4.0 also for *Read* in expert mode with a project folder: the full instructions name the tools that cannot run right now in a short list, and their definitions are still sent). At *Control* without expert mode the automatic context stays at 32768 (since 3.2.0): when the full chat instructions do not fit there, the chat gets the compact version with `more_tools` (see [Tools in small contexts](#tools-in-small-contexts)) – nothing is shortened. Tools that are off by default and that you check can make the other combinations need up to 65536. It is sent as `num_ctx`; more than needed would only cost graphics memory. **OpenAI-compatible** servers use the length they report, otherwise 8192. A quarter of the context is kept free for the answer (for Ollama sent as `num_predict`). If the model is too slow or runs out of graphics memory, set a smaller *custom* context length (and uncheck tools the model does not need); a custom value that is too small for the level shows a notice once per chat.
- **Small contexts:** if the full chat instructions do not fit into the context by the same rule (a small *custom* context length, an OpenAI-compatible server that reports no length and therefore 8192, or a model with a short context), the chat sends a **compact version** instead: the call and safety rules, a short paragraph about Paneldeck, the access, the error codes grouped by what to do, and – since 3.2.0 – only the [core tools and `more_tools`](#tools-in-small-contexts) in the tool descriptions of the request, shortened to a one-line purpose, the field names and types, allowed values and required fields; the other tools are looked up when needed. It fits into 8192 tokens at every level and mode and leaves at least half of the room for the conversation, however many tools are switched on. Only if even that does not fit, the notice "The system prompt is larger than the model's context" appears.
- **Tool descriptions:** chat models get compact tool descriptions in the request (the full documentation is in the chat instructions); external MCP clients get the full ones. The [system prompt](agent-interface.md#system-prompt) for external agents (and your own `system-prompt.md`) does not apply to chats.
- **Token estimate:** Paneldeck estimates tokens conservatively – rather too many than too few, so that the server never silently cuts off the start of the conversation – and calibrates the estimate with the token counts the server reports.
- **Tool results:** at most 16 KB each; screenshots and image files only reach models that can read images.
- **Images:** PNG, JPEG and BMP up to 64 MB, 12,000 px per side and 50 megapixels (the camera orientation is applied); images are prepared one at a time; the model gets at most 1568 px and 5 MB per image. An image counts toward the context like text: when a tool image no longer fits, it is left out (the model is told), and when older tool results are shortened, their images go too – only the newest stays. `read_file` on the same unchanged image file reuses the image instead of storing a copy.
- **Not shown:** "thinking" output of reasoning models is not displayed separately.

## Troubleshooting
- **llama.cpp: "llama-server not found":** click **Install llama.cpp** in the notice or in *Settings → Models* (Windows; downloads the component of your version from GitHub), install the component *llama.cpp* (installer or ZIP with llama.cpp), install llama.cpp yourself (`winget install llama.cpp`, `brew install llama.cpp`) or enter its path in the server settings. **"This llama.cpp version is too old …":** install a newer llama.cpp. **"Port … is in use (set to: exactly this port)":** another program uses the port – choose another one or uncheck *exactly this port*. **The model crashes with Vulkan:** update the graphics driver or use **Start with CPU** (permanently: *Backend* = *CPU*).
- **"Could not connect to the server … (Ollama: port 11434)":** Ollama (or the other server) is not running, or address/port are wrong. Start Ollama (tray icon) and click *Connect* again.
- **The chat only shows "Waiting for the model …" and `ollama ps` lists nothing:** the model is still loading – Ollama lists a model in `ollama ps` only once it has loaded, and the first load can take minutes (especially on the CPU). Wait, or look at the Ollama log. If an Ollama also runs in WSL, `localhost:11434` may be that one (the port is then held by `wslrelay`): `ollama ps` on Windows and in WSL ask different servers. Run only one Ollama, and keep it up to date – new models need a current version.
- **"Not found – check the address, the server type and the model name (HTTP 404)":** the model was deleted or renamed on the server, or the server type is wrong. *Settings → Models → Servers & models → Connect* shows the current models; for Ollama, `ollama pull <model>` downloads it again.
- **"Address not allowed":** the address is not on this computer or in a private network (see above).
- **"Unexpected answer from the server – is the server type right?":** an OpenAI-compatible server was added as Ollama or the other way round.
- **"Access denied – check the API key (HTTP 401/403)":** the key is missing or wrong. **"The stored API key cannot be decrypted …":** the data folder comes from another Windows user or computer – enter the key again.
- **Long chats get slow or the model forgets what was decided:** [compact](#compacting-long-chats) the chat (*Compact* or `/compact`), or switch on the automatic mode under *Settings → Models → Compacting*. **"Compaction failed: The context (N tokens) is too small for compaction …":** the context length cannot hold the safety window plus the instruction – raise the context length or lower the safety window. **"Nothing to compact yet …":** the last two rounds are always kept; there must be at least one older round.
- **The model forgets the start of the conversation / "The system prompt is larger than the model's context":** the context length is too small. Remove a too small custom *Context length* (Ollama then sizes it automatically) or raise it, or uncheck tools the model does not need (since 3.4.0 level *Read* also knows the tools that need *Control*).
- **"The tool results no longer fit into the model's context …" / "The system prompt and tool descriptions are larger than the model's context …":** raise or remove a custom *Context length*, uncheck tools the model does not need, or ask for smaller results. **"This model's context (N tokens) is too small for its tool level …":** the custom context length is smaller than the level needs – raise it in *Settings → Models → Servers & models* or use level *Read*.
- **The model does not use tools:** check the notices "This model cannot use tools – chat only." and "Tools are off for this model (Settings → Models → Servers & models).", the model's *Level* (Off = chat only; a new model starts with Off) and the unchecked tools. Small models often call tools badly – try a larger model with tool support. If the server returns an error as soon as tools are sent (e.g. "does not support tools"), set *Tool calling* to *Off*.
- **Errors about the chat template or roles** (e.g. "roles must alternate") with llama.cpp or LM Studio: some models have strict chat templates. Paneldeck already merges two user messages in a row (after a failed answer) into one; if the server still refuses, start llama.cpp with `--jinja`, pick another model or a newer version of it.
- **Answers time out:** large models on a CPU can take long for the first token – raise the server's *Timeout*.
- **The model ignores images / "This model cannot read images …":** the model has no image support, or *Images* is *Off* for it in *Settings → Models → Servers & models* (Paneldeck sets it when a server rejected an image). Use a vision model (the note names yours), or set *Images* back to *Auto* if the server can read images after all (e.g. llama.cpp started with a matching `--mmproj`).
- **"The server's certificate is not trusted …":** see HTTPS above.
