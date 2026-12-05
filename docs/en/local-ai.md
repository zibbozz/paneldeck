[← README](../../README.md) · **English** · [Deutsch](../de/local-ai.md)

# The Local AI tab

Since 3.9.0 everything around local models lives in one tab: **Local AI**, second in the title bar, right after the Terminal Hub (chip icon, **Alt+Shift+5**). The Terminal Hub only shows terminals; your chats, models, system prompts and knowledge bases are here. Nothing in your data changed: chats stay in their projects and folders, and the [agent interface](agent-interface.md) works as before.

## Views

A row of pills at the top switches the view:

| View | What it shows |
|---|---|
| **Chats** | the chat list on the left, one chat on the right – see [Chats with local models](chat.md) |
| **Models** | all models of your servers, memory, start values |
| **Prompts** | the library of system prompts |
| **Knowledge** | the [knowledge base](knowledge-base.md) |

*Images* and *Gallery* follow in 3.10.0.

- **Alt+1 … Alt+4** (macOS **Cmd+1 … 4**) and **Ctrl+PgDn / Ctrl+PgUp** switch views – only inside the tab.
- The pill *Chats* counts chats that **wait for your approval**; while one waits, the tab icon in the title bar gets a yellow dot, so you see it from the Terminal Hub too. The pill *Knowledge* shows the **indexing progress**.
- The **memory meter** at the top right shows how full graphics memory (GPU) and RAM are, in every view. It measures about every 2 seconds while the tab is open; the GPU part needs a llama.cpp server with a GPU build (Vulkan or CUDA). A click opens *Models*. Narrow windows hide the numbers (they are in the tooltip), very narrow ones the whole meter.
- **Options …** leads to the settings pages for models: servers and build, tools, compacting, system prompts, agent mode, knowledge base.
- **Ctrl+click** on the tab opens a new window in the same view; afterwards each window has its own view and selection.
- The command palette knows *Local AI: Chats*, *Local AI: Models* and so on.

## Chats

- On the left: **New chat**, the project pills (the number counts the chats of each project), a filter for **name, model or #tag** (**Ctrl+F**), the chats (folders as collapsible groups, agent chats with the mark *Agent*) and, at the bottom, **Loaded models**: each loaded model with its state and **⏻** to unload it (a model that is answering stays loaded). *Show all in “Models”* opens the models with the filter *Loaded*.
- On the right: **one chat** in a column of at most 880 pt. Its header shows the state, name and ID and **chips** for the model (opens *Models* at this model), the chat's system prompt (opens *Prompts*) and the knowledge base (choose the base and the mode), then the context bar, *Open in own window* and a menu (rename, tags, copy ID, close).
- **Agent mode:** below the header a line with the to-dos, approvals, limits and the switch **Inside the project folder without asking** (off by default); while a run is going, a **status line above the input** shows *Agent · Step 12/50 · 3 files changed · 4:12 · 41.2k tokens · working* with **■ Stop**.
- **Ctrl+click** on a chat (or the window button in its header) opens it in a new window. A chat may be open in several windows at once; they show the same conversation.
- In the tab, **Ctrl+Shift+T** (the *New session* shortcut) opens *New chat*; in the Terminal Hub it stays *New session*. The *next/previous session* shortcuts switch between chats.
- The Terminal Hub keeps its **New chat** button: after *Start chat* Paneldeck switches to Local AI with the new chat.

## Models

- At the top a **memory band** per device (each graphics card and RAM): how much is free.
- On the left all models, **grouped by server**, with a search field and the filters **All · Loaded · Language · Embedding**. Each llama.cpp model shows its state or a rough estimate: *fits*, *tight* or *does not fit*.
- On the right the chosen model: for llama.cpp **Load / Unload / Restart**, the [memory preview](chat.md) with its recommendation, the start values **context length, GPU layers, parallel slots** and **experts on the CPU** (MoE models only), the **default system prompt** and the process line (ID, port, build, context). Ollama and OpenAI-compatible servers load and unload by themselves – those buttons are greyed out.
- Changes are the same settings as under *Settings → Models → Servers & models*. **All options …** opens that page with this model opened.

## Prompts

- The library of your **system prompts**: *New prompt*, *Import …* (Paneldeck JSON or `.txt`/`.md`), *Export all …*, search.
- The list shows for how many models a prompt is the default. The editor saves **explicitly**: the badge *unsaved changes* shows pending edits, **Save** (or **Ctrl+S**) stores them, **Discard changes** reverts them. *Duplicate*, *Export …* and *Delete …* (with confirmation) are next to it; the chips under *Used as default by* open the model in *Models*.
- Switching to another prompt with unsaved changes asks first: *Save*, *Discard* or *Cancel*.
- The switch *System prompts | Image styles* is already there; image styles arrive with image generation in 3.10.0.

## Knowledge

The [knowledge base](knowledge-base.md) as a view: on the left the project pills (*General* first), a field to **create** a base in the chosen area, the bases with their state (*ready*, *indexing 38 %*, *paused*, *error*) and the background queue; on the right the chosen base. Drop files onto the view to import them into the chosen base.

## Narrow windows

Below about 820 pt the views show one column: the list first, then the chat, model, prompt or base with **← Back** (also **Esc** or **Alt+←**). The pills turn into icons when their labels do not fit.

## Light themes

Since 3.9.0 light themes derive links and primary buttons (`link`, `chat_send`) from the accent colour **30 % darker**, so they reach a contrast of at least 4.5:1. Dark themes and themes that set these colours themselves are unchanged (see [Themes](themes.md)).
