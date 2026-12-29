[← README](../../README.md) · **English** · [Deutsch](../de/local-ai.md)

# The Local AI tab

Since 3.9.0 everything around local models lives in one tab: **Local AI**, second in the title bar, right after the Terminal Hub (chip icon, **Alt+Shift+2** or **Ctrl+2**). The Terminal Hub only shows terminals; your chats, models, system prompts and knowledge bases are here. Nothing in your data changed: chats stay in their projects and folders, and the [agent interface](agent-interface.md) works as before.

## Views

A row of pills at the top switches the view:

| View | What it shows |
|---|---|
| **Chats** | the chat list on the left, one chat on the right – see [Chats with local models](chat.md) |
| **Models** | all models of your servers, memory, start values |
| **Prompts** | the library of system prompts |
| **Knowledge** | the [knowledge base](knowledge-base.md) |
| **Images** | generate images with stable-diffusion.cpp (since 3.10.0) |
| **Gallery** | the generated images (since 3.10.0) |

- **Alt+1 … Alt+6** (macOS **Cmd+1 … 6**) and **Ctrl+PgDn / Ctrl+PgUp** switch views – only inside the tab.
- The pill *Chats* counts chats that **wait for your approval**; while one waits, the tab icon in the title bar gets a yellow dot, so you see it from the Terminal Hub too. The pill *Knowledge* shows the **indexing progress**, the pill *Images* the number of running and waiting image jobs. A finished image you have not seen yet puts a dot in the accent colour on the tab icon and on *Gallery*.
- The **memory meter** at the top right shows how full graphics memory (GPU) and RAM are, in every view. It measures about every 2 seconds while the tab is open; the GPU part needs a llama.cpp server with a GPU build (Vulkan or CUDA). A click opens *Models*. Narrow windows hide the numbers (they are in the tooltip), very narrow ones the whole meter.
- **Options …** leads to the settings pages for models: servers and build, tools, compacting, system prompts, agent mode, knowledge base, image generation.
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
- On the left all models, **grouped by server**, with a search field and the filters **All · Loaded · Language · Embedding · Image**. Each llama.cpp model shows its state or a rough estimate: *fits*, *tight* or *does not fit*.
- Below the servers the group **Image models**: checkpoints, LoRAs, VAE, upscalers and embeddings from the model folders (see [Images](#images)). Pickle files (`.ckpt`, `.pt`, `.pth`, `.bin`) are listed as refused, with the reason. The details show family, kind, format, data type and size, **Use in Images**, **Unload now** (while an `sd-server` has the model loaded) and **Convert to GGUF** (q8_0, q5_K, q4_K; the space needed is shown first, the original stays).
- On the right the chosen model: for llama.cpp **Load / Unload / Restart**, the [memory preview](chat.md) with its recommendation, the start values **context length, GPU layers, parallel slots** and **experts on the CPU** (MoE models only), the **default system prompt** and the process line (ID, port, build, context). Ollama and OpenAI-compatible servers load and unload by themselves – those buttons are greyed out.
- Changes are the same settings as under *Settings → Models → Servers & models*. **All options …** opens that page with this model opened.

## Prompts

- The library of your **system prompts**: *New prompt*, *Import …* (Paneldeck JSON or `.txt`/`.md`), *Export all …*, search.
- The list shows for how many models a prompt is the default. The editor saves **explicitly**: the badge *unsaved changes* shows pending edits, **Save** (or **Ctrl+S**) stores them, **Discard changes** reverts them. *Duplicate*, *Export …* and *Delete …* (with confirmation) are next to it; the chips under *Used as default by* open the model in *Models*.
- Switching to another prompt with unsaved changes asks first: *Save*, *Discard* or *Cancel*.
- The switch **System prompts | Image styles** shows the [image styles](#image-styles).

## Knowledge

The [knowledge base](knowledge-base.md) as a view: on the left the project pills (*General* first), a field to **create** a base in the chosen area, the bases with their state (*ready*, *indexing 38 %*, *paused*, *error*) and the background queue; on the right the chosen base. Drop files onto the view to import them into the chosen base.

## Images

Since 3.10.0 Paneldeck generates images with [stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp) on your computer – offline; downloads happen only on a click (stable-diffusion.cpp itself, the CUDA pack for images), never models. **You are responsible for the images you generate; Paneldeck does not filter content.**

- **stable-diffusion.cpp:** the full installer and the full ZIP (Windows) bring it along. Otherwise **Install stable-diffusion.cpp** (in *Images* and under *Settings → Models → Image generation*) loads exactly the build fixed in Paneldeck from the official release and checks its SHA-256 – Windows: CPU and Vulkan build next to Paneldeck (`sdcpp\`), Linux (x86_64): CPU and Vulkan build, macOS (Apple Silicon): Metal build, both into the data folder (`paneldeck-data/sdcpp/`). If another build is installed, the button reads **Update stable-diffusion.cpp**.
  - Known issue: on some NVIDIA graphics cards (tested: RTX 5070 Ti) the Vulkan build `master-1203` crashes while starting its graphics backend (error `0xC0000005`). Choose the build *CUDA* (with the *CUDA pack for images*) or *CPU* there.
- **CUDA (Windows, NVIDIA):** choose the build *CUDA* under *Settings → Models → Image generation*; **Install CUDA for images** then loads the CUDA pack for images (about 1 GB, `sdcpp\cuda`) from the release of your Paneldeck version. Paneldeck checks the NVIDIA driver (at least 527.41, recommended 572.61) and starts the CPU build with a hint if it is missing or too old.

- **Models:** put `.safetensors` or `.gguf` files into the model folder yourself – by default `paneldeck-data\models` with the subfolders `checkpoints`, `loras`, `vae`, `upscale` and `embeddings`. More folders (for example those of ComfyUI or A1111) can be added under *Settings → Models → Image generation*; Paneldeck reads them but never searches other programs by itself.
- **Inputs (left):** the kind – *Text → image*, *Image → image*, *Inpainting*, *Upscale* –, the image model (picking one restores the values you last used with it), prompt and negative prompt, **Style ▾** (applies an image style), **✨ Improve** (rewrites the prompt with a loaded language model; *Undo improvement* brings the old one back), size presets of the model family, steps, CFG, seed (🎲 = random, *Fix* takes the seed of the last image), count (images per pass) and variants (passes with a counting-up seed). **Advanced** has sampler, scheduler, clip skip, VAE, LoRAs with strength, VAE tiling and, for Flux, the guidance. *Image → image* and *Inpainting* need an input image; for inpainting, **Paint mask …** opens a brush (white = regenerate).
- **Generate** (**Ctrl+Enter**) puts the job in front of your own waiting jobs, **Queue** (**Ctrl+Shift+Enter**) at the end. Jobs of agents always wait behind yours.
- **Preview (middle):** stage, step, image number and remaining time, with a live preview while sampling; afterwards the result (a click opens it in the gallery). If the image model and a loaded language model do not fit into memory together, a **band** above the preview asks: *Unload language model temporarily* (it is reloaded once the queue is empty), *Generate anyway* or *Cancel*.
- **Queue (right; a button below about 1100 pt):** the running job, the waiting ones (↑ ↓ reorder, cancel), the finished ones (a click shows the result), **Pause** and the loaded image model with **Unload now**. The `sd-server` is unloaded after 10 minutes idle (setting) and appears in the process list as `sdcpp-<n>`.
- **Drop an image** onto *Images* or *Gallery*: its parameters are taken over (Paneldeck and A1111 PNGs; model and LoRAs are matched by name, missing ones are named); an image without parameters becomes the input for *Image → image*.

Since 3.11.0:

- **More folders and families:** `controlnet` for ControlNet models and `text_encoders` for CLIP-L, CLIP-G, T5-XXL and language-model encoders (Qwen3, Qwen2.5-VL …). Diffusion-only files (SD3, Flux, Z-Image, Flux.2, Chroma, Qwen-Image) get their encoders from there automatically (by file header or name) or as chosen under *Advanced*; a missing one is named before loading. *Advanced* also has *Flow shift* (0–20; Qwen-Image starts with 3).
- **ControlNet** (collapsed section): model, preprocessing *none* or *Canny* (thresholds 100/200 like A1111), strength 0–2 and the control image.
- **Stages after generating** (collapsed section): *Upscale* (ESRGAN and/or Lanczos), *Hires pass* (image to image with low strength, in overlapping tiles for large images) and *Detail fix* (regions drawn with *Draw regions …* are painted again larger and pasted back). Up to 8 stages; *Template ▾* saves, applies, imports and exports chains (`chain-templates.json`).
- **Inpainting comfort:** the mask window can *invert* the mask and give it a *soft edge*. *Only masked area* renders just the area around the mask (with a margin) at the model's base size and pastes it back. **Extend image …** enlarges the canvas per side (outpainting): the new border is prefilled from the image edge, the mask overlaps softly into the image, then inpainting paints it.
- **Comparison grid …** (next to *Queue*): the same inputs once per value of one or two axes – CFG, steps, seed, sampler, scheduler, strength or *Prompt S/R* (the first value is in the prompt and is replaced) – with the same seed; up to 12 values per axis and 64 images. The preview shows the grid with labels; the gallery gets every image with its own values.
- **Wildcards** (off by default; *Settings → Models → Image generation → Wildcards and dynamic prompts*): `{red|green|blue}` picks one option per image, `__color__` a random line from `paneldeck-data\wildcards\color.txt` (subfolders with `/`; empty lines and lines starting with `#` are skipped; up to 8 levels nested). The choice follows the seed, so the same seed gives the same prompt. The image stores the expanded prompt and the template. Prompts of agents are never expanded.

## Gallery

- A grid of all generated images with search (prompt, model, tag), **★ Favourites**, a tag filter and the **Recycle bin**. ☆ on a tile toggles the favourite.
- Click selects, **Ctrl+click** adds or removes, **Shift+click** selects a range. From two selected images an **action bar** appears: *Compare* (exactly two – side by side or with a slider), *★ Favourite*, *Move to recycle bin*, *Clear selection*.
- On the right the chosen image: prompt, negative prompt, model, seed, size, values, origin, **tags**, **Take parameters**, **New seed**, **As input image**, **To img2img**, **To inpainting**, **Upscale**, **Describe image** (a loaded language model that understands images – llama.cpp with an mmproj file – describes the picture as a prompt; *Use as prompt* takes it over), *Open file*, *Show in folder*, *Export without metadata …* (copy without the PNG text blocks; the blocks hold only file names, no local paths), *Move to recycle bin*. In the recycle bin: *Restore* and *Delete for good*.
- **Clean up …** moves non-favourites older than N days to the recycle bin (after a question); **Empty recycle bin …** deletes the files for good (after a question).
- The files are PNGs in `paneldeck-data\gallery\YYYY-MM\` with all parameters inside (A1111 text block `parameters` and JSON). The full backup always contains `gallery.db`, the images only if *Include gallery images in the full backup* is on.

## Image styles

*Prompts* → **Image styles**: styles add to the prompt and negative prompt. `{prompt}` in a style marks where your prompt goes; without it the style is appended. The editor saves explicitly (**Save**, **Ctrl+S**, **Discard**, *unsaved changes*); **Import …** reads Paneldeck JSON and A1111 `styles.csv` (identical styles are skipped, others with the same name get “(2)”), **Export all …** writes JSON. Styles are stored in `image-styles.json`.

## Narrow windows

Below about 820 pt the views show one column: the list first, then the chat, model, prompt or base with **← Back** (also **Esc** or **Alt+←**); *Images* shows inputs, queue button and preview one below the other. The pills turn into icons when their labels do not fit.

## Light themes

Since 3.9.0 light themes derive links and primary buttons (`link`, `chat_send`) from the accent colour **30 % darker**, so they reach a contrast of at least 4.5:1. Dark themes and themes that set these colours themselves are unchanged (see [Themes](themes.md)).
