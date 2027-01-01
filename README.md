# Clancy N.

**Clancy N.** is a UX, stability, and performance fork built on **Clancy `v3.1.20`** (GPL-3.0-or-later). It is a compatibility layer that runs an Xbox Series title natively on Windows from files you supply. Where the original code came from is in [NOTICE](NOTICE).

> 🇧🇷 **[Guia em português (instalar e jogar)](README.pt-BR.md)**

> **Downloads:** [github.com/naitangs/clancy-larp/releases/latest](https://github.com/naitangs/clancy-larp/releases/latest) · **Discord (upstream):** [discord.gg/CTUvmvEMRu](https://discord.gg/CTUvmvEMRu) · Support upstream Clancy: [livepix.gg/ka1qux](https://livepix.gg/ka1qux).

> **This repository contains no game files, code or assets.** You need your
> own copy of the game. The project is not affiliated with or endorsed by the
> game's developer or publisher.

<p align="center">
  <img src="docs/images/launcher-en-1.png" width="49%" alt="Clancy N. Launcher: Home">
  <img src="docs/images/launcher-en-2.png" width="49%" alt="Clancy N. Launcher: Graphics">
</p>

## Clancy N. Exclusive Improvements (vs upstream Clancy 3.1.20)

- **Redesigned Clancy N. Launcher (`v3.1.24`):** unified borderless titlebar with integrated **Minimize / Maximize-Restore / Close** controls, drag-to-move, double-click-to-maximize, and 6 px edge resize handles; slate-and-crimson visual shell with vector skyline backdrop, compact top header bar (`Search (Ctrl+K)`, `Changed (N)` with **Copy list**, live playtime chip, version/update status with upstream **Clancy base `v3.1.20`** indicator in Home/Settings/header tooltip, and language selector), bottom 8-tab navigation bar with full-height **PLAY** button, responsive centered layout (up to 960 px) for maximized/fullscreen displays, Home checks modal, and **Settings → Game / This launcher** sub-tabs putting **Recommended settings**, **Console**, **Engine**, **Menu language**, **Button icons**, and **Skip intro** right inside Settings.
- **Updated to upstream `v3.1.20`:** Ray Regeneration no longer stops the game at every draw, extra room for file lists (`engine::object_room`), per-PC save separation (`system::saves`), and improved GPU lifetime tracking (`hooks::may_need`).
- **Updated to upstream `v3.1.19`:** hardware/software/off ray tracing modes, Radeon shader fixes that avoid driver bugs, more room on 8 GB cards, improved worker wait tracking (`engine::waits`), shared staging copy telemetry (`render::carry`), and the keyboard & mouse visualizer in the launcher.
- **Advanced Mod Manager (Isolated Folders, Local, Link, `.luau`, Failure Log & Live Updates):**
  - **Smart multi-platform release picker & failure report (`logs/mod-install.log`):** prefers Windows/Clancy `.zip` releases over shorter Linux/macOS/source archives (fixing multi-platform mods such as `brians-boatworks-marina`), clearly detects Linux-only `.so`/`.dylib` packages, and writes a privacy-safe diagnostic report to `logs/mod-install.log` with a one-click **Open log** button on any failure dialog so users can easily report unsupported mods.
  - **Per-mod isolated folders (`mods\packages\<id>\`):** new DLL/ASI mods install into their own version-independent subfolder (`mods\packages\<id>\`) so `mods\` stays clean and updates never create duplicate versioned folders. Both `clancy.exe` and `clancy-native.exe` scan `mods\` plus one level deep under `mods\packages\<id>\` (using `LOAD_WITH_ALTERED_SEARCH_PATH` and scoped per-package plugin hosts) without touching nested helper DLLs inside `vise\` or `vicex\`.
  - **One-click "Organize into folders":** migrates already-installed loose managed mods into `mods\packages\<id>\`, moving companion folders, runtime saves, logs, configs, and `.off` states intact and updating their records — while leaving untracked loose multi-file packs untouched so shared `.ini` configs never break.
  - **VISE `.luau` script mod support:** **Import local mod** and **Import from link** now detect pure `.luau` script mods (no `.asi`/`.dll` required) and install them with their companion assets under `mods\vise\scripts\`, warning cleanly when VISE is not yet installed.
  - **Import local mod (`.zip`/`.dll`/`.asi`/`.luau`):** inspects packages before copying, handles large mods up to 20,000 files / 1 GiB (chunked `tar.exe` extraction), preserves `.ini` configs and companion save files, keeps `.off` state, removes obsolete files on update, and blocks unsafe files/proxies/symlinks.
  - **Import from link (`GitHub` & `Forgejo`/`Gitea`):** paste a repository URL (such as `https://git.gtahub.st/seven/homestead` or `owner/repo`) to inspect the latest release, verify its SHA-256 (`SHA256SUMS.txt` or release digest), install it, and save the link for future automatic updates.
  - **Repo linking & automatic catalog matching:** link or edit repository URLs on any manual/local mod; imported mods that match the online catalog are linked automatically.
  - **Version detection & live update checks:** reads PE `FileVersion` and companion `MANIFEST.txt`/`VERSION`, checks both GitHub and Forgejo/Gitea `/releases/latest` (plus PortWatch catalog refresh without flashing cards as unlinked), never offers downgrades, and updates non-VISE curated mods past old pins with SHA-256 verification.
- **Live Playtime Counter, Session History & Stop Compiling:** shares `data\<title_id>\playtime.txt` and `playtime-sessions.txt` (up to 200 sessions) safely via `LockFileEx` and atomic writes; **does not count shader/pipeline compilation or benchmarks as playtime**. Includes a dedicated **Stop compiling** button in both the progress strip and Performance tab to cancel compilation without launching the game.
- **Multi-Controller Visual Styles:** visual card grid in Launcher Controls for **Auto**, **Xbox Series X|S**, **Xbox 360**, **PS5**, **PS4**, **Nintendo Switch**, **Steam Deck**, and **Keyboard/Mouse**, live `platform.ttpf` controller diagram replacement in-game, and `ps5` alias in Native.
- **Automatic Pre-Update Backup & Offline Rollback:** snapshots binaries, `launcher.ini`, and `data\<title>\*.ini` into `backups\previous-version\` before updating (preserving saves and shader caches) with one-click restore in **Settings**.
- **Pre-Game Native GPU Shader Warm-Up:** optional Launcher toggle (`CLANCY_NATIVE_PRELOAD_WAIT`) to pre-warm known GPU pipelines before play and raised preload limit for 32 GB RAM systems.
- **Updated to upstream `v3.1.18`:** includes `8,192` kept pipelines on 14+ GB RAM PCs, performance warning cards, real-clock water speed, shorter RX 6000/7000 shaders, intact power cables (including RX 7000), transient refused-pipeline retries, async VRAM deallocation, Xbox impulse triggers, background FPS limit, photo mode quality & panel hiding, vehicle/object/junction crash guards, and stereo audio fallback.
- **New `3.1.18` adaptations:** `64 MiB` pipeline worker stack (`CLANCY_WORKER_STACK_MB`), zero DXGI budget guard, forced-off `async_compute_enabled` on single-queue recording, Ray Reconstruction guard against retiring/sleeping textures, 32-shard cache-line-aligned `by_object` texture map, skipped redundant twin copies on full depth overwrite (`CLANCY_NATIVE_RENDER_HAND_ALL`), shared out-of-lock staging chunks for non-ReBAR copies (`CLANCY_NATIVE_COPY_ROOM_SHARED`), per-output audio break tracking, and free-cursor mouse wake for the idle saver.
- **Native VRAM, PCIe & Upload Optimizations:** scaled VRAM reserve below 12 GiB (`MIN_RESERVE = 384 MiB`), split `HostCache` TTL (`90 s` non-resident / `30 s` resident duplicate), single-read `sync_copy_wc_nofence` with batched `_mm_mfence()`, `64 MiB` upload heap watermarks with out-of-lock `ensure_free_tiles`, 8 GB residency priority guard, and SRV mip clamp.
- **Rendering, CPU & Visual Quality:** Hardware VRS, `rows_asked`, negative radiance clamp and reflection sparkles for FSR/XeSS, XeSS/XeLL pacing, buddy constant pool, lock-free upscaler retirement, async compute lending, LOD governor, lean AMD volumes, foreground texture-book priority, filtered audio events, title fault guards, and aircraft rudder/roll split.
- **Fork Updates:** `Clancy Launcher.exe` checks and downloads `Clancy-N-<version>.zip` releases from `naitangs/clancy-larp`.

> [!IMPORTANT]
> **NVIDIA cards (GeForce RTX): one required step, once.** In the Clancy
> folder, right-click **`nvidia-shader-heap.cmd`** > **Run as administrator**.
> Without it the NVIDIA driver keeps only 512 MB for the game's shaders, and the
> game **closes after a while with "Device Lost" / `0x887A0005`**. It takes a
> second and changes only the setting for `clancy.exe`. Details in
> [Step 4](#step-4---nvidia-cards-only-raise-the-drivers-shader-heap).

## Contents

- [What it does](#what-it-does)
- [Requirements](#requirements)
- [Install and play](#install-and-play)
- [What is clancy.exe?](#what-is-clancyexe)
- [The launcher](#the-launcher)
- [In the game](#in-the-game)
- [Picture quality](#picture-quality)
- [Memory](#memory)
- [Frame time: what this version changes](#frame-time-what-this-version-changes)
- [Measuring performance](#measuring-performance)
- [How it works](#how-it-works)
- [Building from source](#building-from-source)
- [Running without the launcher](#running-without-the-launcher)
- [Troubleshooting](#troubleshooting)
- [Documentation](#documentation)
- [Apoie / Support](#apoie--support)

## What it does

| Feature | What it means |
|---|---|
| **Native code** | The title's executable is mapped and run in-process; there is no CPU emulation. |
| **Graphics** | Xbox D3D12.X command streams and GFX10 shaders become host D3D12 and DXIL, with a persistent shader and pipeline cache. Hardware ray tracing included. |
| **Any modern GPU** | Uses the capabilities the card reports at run time (wave size, tiers, heaps), not a vendor list. |
| **Upscaling** | FSR 3.1 / FSR 4 (as anti-aliasing at native resolution, or upscaling), DLSS where available, and frame generation. |
| **Picture at your screen's size** | The picture is made at the monitor's resolution instead of the console's 4K, so 1440p and 1080p screens get a sharp image. |
| **Input** | Mouse and keyboard with a 1:1 mouse camera, Xbox pads, DualSense / DualShock 4 with adaptive triggers and lightbar. |
| **Display** | HDR10 (Rec.2100 PQ) or SDR, borderless or windowed, a 30/40/60 fps cap, the Series X or Series S console profile. |
| **Tools** | An in-game settings menu (F10, or F1), a performance panel (F3 shows/hides the full one; F9 cycles off / small / full), per-frame metrics to CSV, log bundles for bug reports. The Native engine (default since v3.0) has these; the Normal engine uses F10 and F9. |

## Requirements

| Part | Minimum | Tested on |
|---|---|---|
| Windows | 10 or 11, x64 | Windows 11 |
| CPU | 64-bit x86 (the release build targets plain x86-64) | Intel Core i5-13600KF |
| Graphics | DirectX 12 Ultimate (mesh shaders, DXR 1.1 ray tracing, enhanced barriers): AMD Radeon RX 6000 or newer, NVIDIA GeForce RTX 20 or newer, Intel Arc (the Arc A750 and A770 do not start with driver 32.0.101.9261: it does not report a shader feature the game needs, `SV_Barycentrics`); 8 GB of memory or more. NVIDIA GeForce GTX cards (all of them, GTX 16 included) are not supported. Older cards (RX 400/500/5000) cannot run the game | AMD Radeon RX 7800 XT, 16 GB |
| Memory | 32 GB recommended, and RAM and page file together at least 40 GB (the process commits 24-30 GB in a long session; since 1.7.3 the launcher does not start the game with less, and shows how to set the page file, with the sizes to type) | 32 GB |
| Disk | Room for the game plus ~2 GB of shader cache | NVMe SSD, 512 GB (game and cache on the same drive) |
| Game | Your own copy of the Xbox Series title (the folder with `game_scarlett_master.exe`) | As the minimum |

Third-party DLLs are not in this repository or in the release zip;
the launcher (`Clancy Launcher.exe`) fetches them from Microsoft, AMD and (on
NVIDIA cards) NVIDIA for you at its first open
([Install and play](#install-and-play)):

| Folder | What | Where from |
|---|---|---|
| `bin\D3D12\` | `D3D12Core.dll`, `d3d12SDKLayers.dll` (Agility SDK 1.620.2), **required** | [`Microsoft.Direct3D.D3D12` on nuget.org](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2), `build/native/bin/x64` |
| `bin\fsr\` | AMD FidelityFX DLLs (`amd_fidelityfx_loader_dx12.dll` and the others), optional | [FidelityFX SDK, `signedbin`](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/main/Kits/FidelityFX/signedbin) |
| `bin\dlss\` | NVIDIA DLSS 310.9.16 (`nvngx_dlss.dll`, `nvngx_dlssg.dll`, `nvngx_dlssd.dll`), optional, NVIDIA RTX cards only | [NVIDIA/DLSS on GitHub](https://github.com/NVIDIA/DLSS/tree/v310.9.16/lib/Windows_x86_64/rel) |

Without the FSR DLLs the game's own anti-aliasing is used; without the DLSS
DLLs a DLSS choice falls back to the same FSR mode.

## Install and play

No programming, no building: about 10 minutes of your time, plus one longer
wait the first time the game starts.

**Before you start, you need:**
- Windows 10 or 11 (64-bit) and a **DirectX 12 Ultimate** graphics card with 8 GB or more:
  AMD RX 6000 or newer, NVIDIA RTX 20 or newer, or Intel Arc (the Arc A750 and A770 do not start with driver 32.0.101.9261: it does not report a shader feature the game needs, `SV_Barycentrics`). NVIDIA GeForce GTX cards
  (GTX 16 included) are not supported. Older cards (RX 400/500/5000) cannot run the game:
  it uses mesh shaders.
- **Your own copy of the game**: the folder that has `game_scarlett_master.exe`
  in it. Clancy does not include the game.
- About 3 GB free on the disk where you put Clancy (it keeps a shader cache
  there).

### Step 1 - Download Clancy

Open [Releases](https://github.com/ka1qux/clancy-larp/releases/latest) and
download the file **`Clancy-<version>.zip`** (under *Assets*).

### Step 2 - Extract it

Right-click the zip > **Extract All...** and pick a folder of its own, for
example **`D:\Clancy`**.

> Avoid `Program Files` and the *Downloads* folder's zip view: Clancy writes
> its saves, settings and cache next to itself, so it needs a normal folder.

### Step 3 - Open Clancy Launcher and let it fetch the DirectX and FSR files

Inside the folder, double-click **`Clancy Launcher.exe`**. The first time, it
asks to download these files straight from their makers, and checks that each
file is the genuine one (its digital signature and its fingerprint):

| What | From | Needed? |
|---|---|---|
| DirectX 12 Agility SDK | Microsoft (nuget.org) | **Yes** |
| AMD FSR (sharper picture) | AMD (GitHub) | Recommended |
| NVIDIA DLSS (NVIDIA RTX cards only; skipped on other cards) | NVIDIA (GitHub) | Recommended on RTX |
| Intel XeSS (frame generation, any card) | Intel (GitHub) | Optional |

Answer **Yes**: the download runs inside the window and it tells you when it
is done (about 195 MB, 315 MB on an NVIDIA card, only once). The *Get it* buttons in **Home > Status**
fetch a file again one at a time.

### Step 4 - NVIDIA cards only: raise the driver's shader heap

> [!WARNING]
> **Do not skip this on an NVIDIA card.** It is a common cause of crashes
> on NVIDIA ("Device Lost", `0x887A0005`, "the GPU will not respond to more
> commands").

1. Open the Clancy folder.
2. Right-click **`nvidia-shader-heap.cmd`** > **Run as administrator**, and
   answer **Yes** to Windows' question.
3. The window shows the driver's new setting (2048 MiB); press any key to close it.

It raises the NVIDIA driver's shader heap for `clancy.exe` from 512 MB to
2048 MB (only for `clancy.exe`; other games are not touched). You do it once;
do it again if the game starts closing with "Device Lost" after a driver
update. The script and the launcher's reminder when it opens cover `clancy.exe`
(the Normal engine). In the Native engine (the default since v3.0), set it
from `F1 > Memory > NVIDIA shader heap` in the game.

AMD and Intel cards skip this step.

### Step 5 - Choose the game

In the Clancy Launcher window (`Clancy Launcher.exe`; `Clancy.cmd` opens it
too):

1. On the **Home** page, press **Browse...** and select the folder of your
   copy of the game (the one with `game_scarlett_master.exe`).
2. Open **Status**, on the same page: every line should have a **green
   dot**. A *Get it* button next to a red line installs what is missing. A
   graphics card that cannot run the game (no mesh shaders) is said there
   too.
3. Pick the launcher's language under **Settings** (the gear at the foot of
   the side bar, beside Discord), *Language of the launcher*, if you like.

### Step 6 - Play

Press the big **PLAY** button.

**The first time takes a while** (10 to 30 minutes): Clancy prepares every
shader of the game for your graphics card. A counter at the top of the game
window shows the progress, and the game waits at its first screen until it
reaches 100%. **This happens only once**: next time the game starts in
seconds.

### If Windows shows a blue warning

*"Windows protected your PC"* can appear the first time, because Clancy is a
free project without a paid code-signing certificate. Click **More info** >
**Run anyway**. Everything in the zip is built from the code in this
repository.

### Good to know

- **Recommended settings** (Home page): the launcher reads the graphics card's
  memory, the screen, the RAM and the processor and suggests the output
  resolution, the upscaler mode and its sharpening, the frame-rate cap, the
  texture detail, the pedestrian and traffic density (and,
  on cards of 12 GB or more, anisotropic filtering 16x and, on AMD's, the
  sharper distant textures); nothing changes unless you accept. A new
  folder asks once, at its first open. **Graphics > Profile** sets the whole
  picture at once (*Light*, *Balanced*, *High*), listing every change first.
- **F10** (or **F1**) in the game opens Clancy's menu (picture, controls, frame
  rate); in the Native engine (the default since v3.0), **F3** shows/hides the
  performance panel and **F9** cycles its size (off / small / full). The panel
  shows the frame rate (with frame generation, the frames shown large and the
  game's own rate small beside it), the size the game renders at and the
  output's, the upscaler and the game's and the PC's RAM; the full one also
  the CPU's and the graphics card's load and clocks, the card's temperature,
  fan and power draw (as far as the driver reports them) and the video memory.
  The Normal engine uses **F10** and **F9**.
- In F10, the upscaler and its mode take effect at once. A change between
  DLSS, FSR and DittoSR needs nothing of the game's made again; the mode, and
  a change to or from the game's own upscaler (off), take the game's frame
  reset, which Clancy asks for only while the game is in play (not on a
  loading screen) and steady, and whose pass that crashed the game before is
  skipped when what it reads is not there. `CLANCY_UPSCALER_LIVE=upscalers`
  leaves the mode and off to the next start, `0` every change of the
  upscaler. The game's own graphics
  options in F10 (global illumination, reflections, mirrors...) are still
  untested: changing them while playing
  can spoil the picture or the frame rate; restart the game after one.
- Your saves stay in the Clancy folder (`data\`). **Updates:** the launcher
  looks for a newer release when it opens; *Settings > Updates* downloads it,
  checks its SHA-256 and installs it over the folder (saves, settings, cache
  and the DLLs stay). Releases are numbered (`v1.1.0`, ...); the version is in
  the window's header and in `VERSION`. (From v1.0.0, the first release,
  extract the new zip over the old folder once.)
- Something wrong? On the **Support** page, *Logs for a bug report* > **Make zip**, and attach
  it to an [issue](https://github.com/ka1qux/clancy-larp/issues). The same page shows the
  game's last crash with what to try for its kind.

## What is clancy.exe?

`clancy.exe` (in `bin\`) is the classic compatibility layer, the **Normal**
engine: a Windows program that loads the game's own executable and runs it,
answering its calls to the Xbox system and turning its graphics into Direct3D
12. You do not open it yourself: **`Clancy Launcher.exe` is the launcher.**
Opened by itself (a double-click) it only prints its command-line help and
closes. It comes ready in the release zip, or is built from this repository
([Building from source](#building-from-source));
`clancy.exe run <game folder>\game_scarlett_master.exe --execute` starts the
game without the launcher ([Running without the launcher](#running-without-the-launcher)).

Since v3.0, **PLAY uses the Native engine by default**:
`bin\native\clancy-game.exe`, generated from your copy of the game's files by
`clancy-native.exe setup`, with `bin\native\clancy_native.dll` and
`render.pack`. The **Normal (classic)** engine (`bin\clancy.exe`) can still be
chosen on the *Home* page, and is the automatic fallback when the Native engine
cannot run. The Native engine and its workspace are described under
[Native engine (native/)](#native-engine-native).

## The launcher

`Clancy Launcher.exe` (a native Windows program, no script) opens a dark window in eleven
languages with seven pages in the side bar (`Ctrl+1` to `Ctrl+7`), Settings behind the gear at its foot,
and **PLAY** at the bottom of every page. Settings are rows with a line of help; numbers (field of view, scales, distances,
density) are sliders, two or three choices a segmented control. The window scales sharply at
125-200 % Windows scaling and opens on the page used last; its choices are kept in
`launcher.ini` beside it. Those the in-game F10 menu also has are written into the game's own
settings files, so F10 can still change them while playing; the rest are passed as `CLANCY_*`
variables.

| Page | What is in it |
|---|---|
| **Home** | The game folder, the recommended settings for this PC (graphics card, screen, RAM and processor), Series X or S, the language of the layer's menus, button icons, skipping the intro, and *Status*, a group that checks the layer, the Agility SDK, FSR, DLSS, XeSS and Streamline, the graphics card, the driver and the shader cache, with a *Get it* next to whatever is missing. |
| **Graphics** | Profiles (*Light*, *Balanced*, *High*, *For this PC*), over four sub-tabs. *Image*: window and monitor, render resolution, frame-rate cap, V-Sync, HDR10, exposure. *Upscaling*: the upscaler (FSR or DLSS, native to performance), the FSR and DLSS versions (DLSS 310.9.16, 310.5.3 or the lighter 3.7.20), sharpening, frame generation, and under it OptiScaler, MFG Unlocker and DLSS INT8 for RTX 20 and 30 cards. *Quality*: texture detail and streaming budget; render, grass and texture distance; pedestrian and traffic density; ray tracing. *More options (F10)*: the game's own F10 options (best left at the game's values). |
| **Performance** | The shader cache (this version and old drivers or cards, the driver's own cache, cleaning, its folder) and *Prepare shaders*, which compiles ahead the shaders earlier games used; shaders and pipelines (every known pipeline at the start, pipeline wait, shader threads); the processor (priority, MMCSS); diagnostics (the performance panel from the start, frame times and memory to a CSV). |
| **Controls** | Three sub-tabs. *General*: input (auto / mouse and keyboard / pad), first-person view, mouse sensitivity and inverted Y, the game's own control options of F10. *Keys*: with the native keyboard and mouse mod on, a key editor: click a key and press the new one. *Gamepad*: DualSense triggers, other pads through SDL3. |
| **Saves** | The saves folder (another Clancy's can be chosen), a copy of the saves before each start, *Saves and settings* (open the folder, import from a backup), a save from a PS5 or an Xbox, and the weather fix (experimental). |
| **Mods** | The optional native keyboard and mouse controls (with it the game does not switch to a controller), the `mods` folders with each mod's switch, and the offline store. |
| **Support** | The last crash with what to try and a button to report it, the logs, a logs zip for a bug report, the memory check, Windows' GPU timeout, the game's audio memory, and extra `CLANCY_*` variables. |
| **Settings** (the gear) | Updates, the launcher's language, export and import of the launcher's choices, and this launcher (close the window at PLAY, default options, the project's page, the supporters). |

<details>
<summary>The other pages</summary>

<p align="center">
  <img src="docs/images/launcher-en-3.png" width="49%" alt="Graphics: upscaling and card memory">
  <img src="docs/images/launcher-en-4.png" width="49%" alt="Controls">
  <img src="docs/images/launcher-en-5.png" width="49%" alt="Mods">
  <img src="docs/images/launcher-en-6.png" width="49%" alt="Support: updates and the advanced options">
</p>
<p align="center">
  <img src="docs/images/launcher-pt-1.png" width="49%" alt="Em português: início">
  <img src="docs/images/launcher-pt-2.png" width="49%" alt="Em português: gráficos">
</p>
</details>

Run from a clone of this repository, the launcher uses
`target\release\clancy.exe` and keeps saves, cache and logs in `target\play`.
`Clancy Launcher.exe --dry-run` (from a command prompt) prints the game's settings,
the variables and the command PLAY would start, without starting it.

## In the game

| Key | What it does |
|---|---|
| `F10` / `F1` | The layer's settings menu: frame-rate cap, upscaler, frame generation, HDR, HUD, controls and more, most of them live (Normal engine: `F10`) |
| `F3` / `F9` | Performance panel in the Native engine: `F3` shows/hides the full panel (frame times, memory, card, ray tracing); `F9` cycles off / small / full. The Normal engine uses `F9` |
| `F6` | Let the mouse go / take it back (mouse camera) |
| `[` `]` | Mouse sensitivity down / up |
| `F7` | First-person view on / off |
| `Alt+Enter` | Borderless window / windowed |

The full keyboard and mouse layout, the vehicle options, `controls.ini` and
the PlayStation pad options are in
[docs/controls-and-input.md](docs/controls-and-input.md).

## Picture quality

The rule of the project is **no loss of picture quality**: the reference is
the game as it looks on the console. Nothing lowers render-target resolution
or precision, skips high-resolution mips, or drops lighting, shadow,
reflection or post-processing passes.

- **At the size of the screen.** The console makes its picture at 3840x2160.
  With *Picture at the size of the screen* on, the back buffer is your
  monitor's size, so a 1440p screen does not get a 4K image scaled down by the
  window system.
- **FSR native.** With the FidelityFX DLLs, FSR runs at the output
  resolution as the anti-aliasing (no upscaling): sharper than the title's
  TAA in motion, at some cost in frame time. FSR 4 is used where the card
  supports it, FSR 3.1 elsewhere.
- **One anti-aliasing at a time.** While FSR, DLSS or DittoSR runs, the
  title takes its FidelityFX path, where its own TAA pass does not run, so
  the picture is not smoothed twice.
- **Upscaling** (FSR quality / balanced / performance) renders below the
  output size for more frames per second.
- **SDR or HDR10.** The F10 menu's *Output* row picks SDR (gamma 2.4) or HDR10
  (Rec.2100 PQ, with HDR on in Windows), at the next start. The *Gamma* row
  shows the gamma itself (1.60 to 3.20, 2.40 by default). In HDR10 the
  interface's brightness is `CLANCY_HDR_PAPER_WHITE` (150 nits by default).

## Memory

The layer keeps the title's memory in a few pools on the card. On a 16 GB
card, idle, it looks like this:

![Card memory by pool](docs/images/vram-pools.svg)

Part of each heap is space reserved but not in use. Putting tiled resources
in heaps of their own and using 32 MB texture heaps (the defaults) cut that
by about half a gigabyte on a drive through the city:

![Card memory held free in the heaps](docs/images/heap-free.svg)

Use over a drive stays under the budget Windows gives the process:

![Card memory during a drive](docs/images/drive-memory.svg)

For cards of 8-10 GB, *Texture detail* one or two levels down and a lower
*Streaming budget* (Graphics > Quality) take memory off. The charts are made from
the layer's own metrics (`CLANCY_METRICS`, below).

## Frame time: what this version changes

Each change below has a `CLANCY_*` variable, so it can be turned off for a
comparison. None of them changes the picture. Measured on an Intel Core
i5-13600KF with an AMD Radeon RX 7800 XT and 32 GB, the first two minutes in
the world, two runs of each version in turn (A/B/B/A), 1.7.0 against 1.7.1:

| Variable | Default | What it does |
|---|---|---|
| `CLANCY_BUFOBJ_MAPPED` | on (`0` off) | The copies of the game's buffers live in card memory the processor writes directly (Resizable BAR) when the game writes them, instead of going through the copy queue before each submission; without Resizable BAR the old way is kept |
| `CLANCY_ZERO_LOOPS` | on (`0` off) | On processors without the console's `clzero` instruction (Intel), the game's memory-clearing loops run as ordinary code of the layer's, instead of one trapped exception each (about 30,000 a second) |

| Output | Average fps | Median frame | Slowest 1% of frames (P99) |
|---|---|---|---|
| 1280x720, drawn at 640x360 (FSR Performance) | 38.4 to 43.3 (+13 %) | 24.7 to 23.0 ms (-7 %) | 40.7 to 30.3 ms (-26 %) |
| 1280x720 | 38.0 to 42.3 (+11 %) | 25.2 to 23.3 ms (-7 %) | 41.2 to 30.1 ms (-27 %) |
| 2560x1440 | 29.1 to 29.5 (the card is the limit) | 34.2 to 33.8 ms | 43.4 to 36.4 ms (-16 %) |

The gain is on the processor's side: where the card is the limit (2560x1440
on that card) it shows as fewer slow frames rather than a higher average; at
a lower resolution, or with a slower processor, as more frames a second.

## Measuring performance

`CLANCY_METRICS=<file.csv>` (the *Record frame times and memory* box in
Performance > Diagnostics) writes one line per frame:

| Columns | What they hold |
|---|---|
| `frame_ms`, `draws` | frame time and draw count |
| `ram_commit_mb`, `ram_working_set_mb` | process memory |
| `vram_used_mb`, `vram_budget_mb`, `shared_used_mb` | card memory and the budget the system gives |
| `card_*_mb` | the layer's pools: textures, copies, streamed, geometry, ray tracing, bindings, free space held in the heaps |
| `aim` | 1 while the left trigger (aim, the mouse's right button included) is held on foot; in a vehicle it is the brake or throttle and counts 0 |
| `pipe_wait_ms`, `pipes_made` | time the game's threads waited for pipelines being made (each wait counted in the frame it ended in) and the pipelines made, since the line before |
| `mips_told`, `buffer_changes`, `log_lock_us`, `memo_drops` | since the line before: texture level swaps of streamed textures, changes of buffer memory the draws' cached answers depend on (the swaps among them unless `CLANCY_MIP_CHANGES_APART` is on), time spent at the lock of the log of those changes, draw states' memos of buffer copies emptied within a frame (a memo once, whatever it held) |

It is in every build, release included. Other switches for
measuring: `CLANCY_PERF_OVERLAY=1` (the F9 panel from the start),
`CLANCY_CARD_TIMES=1` (graphics-queue time per program),
`CLANCY_FRAME_RATE` (the cap). See
[docs/environment-variables.md](docs/environment-variables.md).

## How it works

```mermaid
flowchart LR
    exe["Game executable<br/>(x86-64, your copy)"] --> loader["clancy-loader<br/>maps and runs the image natively"]
    loader --> hle["clancy-hle<br/>the Xbox system API:<br/>files, memory, input, audio, display"]
    loader --> gpu["clancy-gpu<br/>D3D12.X command streams<br/>to host D3D12"]
    gpu --> shader["clancy-shader<br/>DXBC/DXIL + GFX10<br/>to host DXIL"]
    shader --> cache[("Shader and<br/>pipeline cache")]
    gpu --> d3d["Direct3D 12<br/>(Agility SDK)"]
    d3d --> fsr["FSR / DLSS<br/>frame generation"]
    fsr --> screen["Your screen"]
    hle --> win["Windows"]
```

| Crate | Role |
|---|---|
| `apps/clancy` | Command-line front end: `run`, `inspect`, `census`, shader tools, `zip-logs`, `report-bundle`, `capabilities`, launcher catalogues and `controls-*` |
| `apps/clancy-launcher` | Native Windows launcher (`Clancy Launcher.exe`) for settings, downloads, updates, saves, mods and crash reports |
| `clancy-loader` | Runs the title's original x86-64 image natively inside the process |
| `clancy-hle` | The Xbox system API surface the title imports |
| `clancy-gpu` | D3D12.X command streams and GPU memory, translated onto host D3D12 |
| `clancy-shader` | Xbox shader containers (DXBC/DXIL + precompiled GFX10) to host shaders |
| `clancy-pipeline` | Offline conversion of game data into host formats, with a content-addressed cache |
| `clancy-formats` | Texture layouts, compressed textures, audio codecs |
| `clancy-game` | What is specific to the title: containers, build identities, patches |
| `clancy-pe` | Read-only analysis of PE32+ images and import libraries |
| `clancy-core` | Paths, logging, the guard that keeps game data out of the source tree |
| `clancy-net` | Downloads (WinHTTP), SHA-256 (CNG), Authenticode verification (WinTrust) and zip extraction for `clancy.exe` and the launcher (`crates/clancy-net`) |
| `clancy-nrmodel` | Neural rendering model files built from the player's own `nvngx_dlssnr.dll` without loading it (`crates/clancy-nrmodel`) |
| `clancy-tracy` | Tracy profiler zones (only with the `tracy` feature) |

### Native engine (native/)

The **Native engine** (`native/Cargo.toml`, 16 workspace members) is the
default engine since v3.0. `native/apps/game` builds `clancy-native.exe` and
`clancy_native.dll`; 12 crates in `native/crates/clancy-native-*` are its parts
(system, input, sound, renderer, menus and tools); and 3 crates in
`native/pack/crates/clancy-native-*` build the shader pack (`render.pack`).
`tools\package.ps1 -Native` packs `bin\native\clancy-native.exe`,
`clancy_native.dll` and `render.pipelines`; the launcher makes
`clancy-game.exe` and `render.pack` from the player's own game files. The
engine's guides are under `native/docs/` (linked below).

## Building from source

Windows 10/11 x64, the Rust toolchain named in `rust-toolchain.toml`, Visual
Studio 2022 C++ build tools and a Windows SDK (its `dxc.exe` compiles the
replacement shaders).

```powershell
cargo build --locked --release -p clancy
```

Beside `target\release\clancy.exe` the program needs `D3D12\` with the Agility
SDK DLLs: the launcher (`cargo build --release -p clancy-launcher`, then
`target\release\clancy-launcher.exe`) offers to put them (and FSR's) in
`target\release` when run from a clone. The replacement shaders are
compiled by the build into `target\shader-replace`; `CLANCY_SHADER_REPLACE`
names that folder when the program runs elsewhere. `tools\package.ps1 -Out
<folder>` copies the layer, the replacement shaders and the launcher (as `Clancy Launcher.exe`)
into a folder ready to play (what the release zip holds). The published
`clancy.exe` is a profile-guided build, trained on a session of the game:
`tools\pgo.ps1` ([docs/pgo.md](docs/pgo.md)). Without a profile,
`tools\pgo.ps1 -Stage Plain,Launcher` builds both programs with the paths
remapped, and `package.ps1 -NoPgo` packs them; `package.ps1` refuses a program
from a plain `cargo build`, which keeps the paths of the user's folders.

Tests and lints:

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets
```

## Running without the launcher

```powershell
$env:CLANCY_DATA_DIR  = '<folder for saves and settings>'
$env:CLANCY_CACHE_DIR = '<folder for the shader cache>'
$env:CLANCY_DISPLAY_SIZE = 'host'          # picture at the screen's size
clancy.exe run '<game folder>\game_scarlett_master.exe' --execute --console series-x
```

Useful options: `--console series-s`, `--stream-budget <MB>`. Every switch is
in [docs/environment-variables.md](docs/environment-variables.md); the batch
files in [docs/launchers](docs/launchers) are ready-made examples.

### Commands for the launcher

The launcher asks `clancy.exe` a few things with commands that print plain
text and change nothing:

- `clancy.exe adapter`: the graphics card the layer runs on (name, memory in
  MiB, vendor id and its checks, separated by tabs).
- `clancy.exe settings-catalog`: the options of the F10 menu, with their files
  and values.
- `clancy.exe shader-key`: the translator's version the shader cache keys on.
- `clancy.exe capabilities`: what this build can do, one line per feature in
  UTF-8, its name and the version of what the launcher may ask of it separated
  by a tab; the launcher shows or hides each section by it. Exit code 0. This
  version prints:

  ```text
  shader_threads	1
  dlss_int8	1
  prompts	1
  controls	1
  cost	1
  save_import	1
  preload_progress	1
  benchmark	2
  autoconfig	1
  report_bundle	1
  xess_mfg	1
  xess_sr	1
  vise	1
  ```

  `shader_threads`: `CLANCY_SHADER_THREADS`, the most threads that prepare
  shaders and pipelines; `dlss_int8`: `CLANCY_DLSS_INT8`, the DLSS INT8
  package's loading (experimental, off unless asked); `prompts`: the button
  prompt looks the settings catalog offers; `controls`: the `controls-*`
  commands below (for the variables, see
  [docs/environment-variables.md](docs/environment-variables.md)); `cost`:
  the settings catalog's `cost` lines; `save_import`: the `save-import`
  command below (format 1); `preload_progress`: the preload run's
  progress and stop files and `preload-status`, below; `benchmark` and
  `autoconfig`: the commands of the same names below (`benchmark 2`: its
  `--scene`); `report_bundle`: the `report-bundle` command below; `xess_mfg`:
  `CLANCY_XESS_FG` takes `3` and `4` on any card (Intel's limit lifted in
  memory, `CLANCY_XESS_FG_UNLOCK`), and the multiplier changes while the game
  runs; `xess_sr`: `CLANCY_UPSCALER=xess`, Intel XeSS super
  resolution on any card, from `libxess.dll` in `CLANCY_XESS_PATH`; `vise`:
  VISE installed in `mods\vise\` is started by `clancy.exe` itself, without
  its `xinput1_4.dll` (`CLANCY_VISE`; the layout in
  [docs/controls-and-input.md](docs/controls-and-input.md)).
- `clancy.exe preload-status [--data <dir>] [--cache <dir>]`: what a preload
  run (`CLANCY_PRELOAD=1`) would make, from the cache's files alone, in a few
  seconds and with no device (DXGI only lists the cards and their drivers).
  `--data` and `--cache` stand for `CLANCY_DATA_DIR` and `CLANCY_CACHE_DIR`;
  the pipelines' folder is then the one the game uses. Exit code 0 (1 when the
  list cannot be read). It prints:

  ```text
  total	85012
  pending	85012
  reason	new-driver
  scope	blobs-windows-v1-<card>-<driver>-plain
  without_shader	0
  unmade	0
  ```

  `total`: the listed pipelines a preload makes; `pending`: those without a
  compiled blob for this card, its driver and this `clancy.exe`; `reason`:
  `no-list`, `ready`, `partial`, `new-driver`, `new-card`, `new-build` (another
  `clancy.exe` made the cache: every pipeline is gone through again, most found
  on disk when the translations did not change), `no-adapter` or `wine` (both
  count everything); `unmade`: listed pipelines without a blob that a
  preload is not to be run for, not in `pending`: those no run makes (left out
  on this card, `warm-bad.txt`, not translated, an empty blob from the driver),
  and those three whole preload runs of this `clancy.exe`, card and driver
  failed to make for a reason that could have passed (no memory, a crash of
  the driver's compiler). It does not
  see a change of a `CLANCY_` variable a pipeline's description follows nor
  an update of the D3D12 runtime: the next game makes those pipelines again.
- A preload run writes `<CLANCY_DATA_DIR>\logs\prepare-progress.txt` about once
  a second, whole (a temporary file renamed over it): `made`, `total`, `phase`
  (`listing`, `compiling`, `flushing`), `done` (`0`, `1` in its last write),
  `failed` and `stopped`, a line each with a tab. A file
  `<CLANCY_DATA_DIR>\logs\prepare-stop` makes it save what is made and leave
  within a few seconds with exit code 79; the file is deleted.
- `clancy.exe report-bundle [--last | --crash <id>] [--with-dump] [--out <zip>]
  [--data <dir>] [--logs <dir>]`: a crash's report in one zip, for an issue:
  the crash's entry of `crashes.log`, the run's `play.log` and `play-out.log`
  when they are of that run, `settings.ini`, `controls.ini`, the hardware and
  a summary. The crash dump goes in only with `--with-dump`: it holds every
  thread's stack and the modules' paths, and can hold pieces of text from
  memory. Taken out of every file: paths outside Clancy's and the game's
  folders (`<path>`), the account's and the PC's names, e-mail, IP and MAC
  addresses and account ids; not everything personal can be recognised, so
  look into the zip before you attach it. The issue's title and body are made
  of known fields only. It sends nothing and never writes over a file: with
  an `--out` that is already there it fails. It prints, a `key<TAB>value` a
  line (a `\`, a line break and a tab in a value written `\\`, `\n` and
  `\t`), the zip's path (`zip`), the crash's id (`crash`), its place
  (`address`), the issues of a known crash (`known`), whether there is a
  crash dump (`dump_available`) and whether it is in the zip (`dump`), what
  the player must read first (`notice`), what is in the zip (`in_zip`), an
  issue's `title` and `body` (markdown, at most 60 lines) and `query`, the
  `title=...&body=...` of the address of a new issue, under 8 KB. `--list`
  prints the crashes there are instead, `crash<TAB>id<TAB>build<TAB>line`,
  newest first.
The launcher reads and writes the layer's settings through `clancy.exe`, so
that it and the menu over the game (F10) never disagree. Each prints UTF-8, one
record a line, its fields apart by tabs; `--lang <tag>` (`en`, `de`, `es`,
`fr`, `it`, `pl`, `pt-BR`, `ru`, `tr`, `zh-CN`, `zh-TW`) picks the language of
the names.

- `clancy settings-catalog`: the options of F10's pages, by tab and section.
  After an option's `value` lines come its `cost` lines, what it costs, as
  F10 shows it under the option's help:

  ```text
  cost	<key>	<value or *>	<gpu>	<vram>	<cpu>	<ram>	<measured|estimated>	<amount or ->	<text>
  ```

  The `*` line comes first and is the option at its dearest value. An option
  of the settings file then has a `default` line: what its `default` value
  costs, the row F10 shows there (for one of the layer's options, the row of
  the value its default is). A line for one value (as kept, as its `value`
  line has it) wins over `*` for that value and says what the value adds over
  the option's cheapest one; a value with no line of its own takes `*`. Each
  level is `none`, `low`, `medium` or `high`: GPU (card time) under ~3% of a
  frame, ~3-10%, over ~10%; VRAM under ~100 MB, ~100-300 MB, over ~300 MB;
  CPU as GPU (or a thread's background work for low); RAM under ~200 MB,
  ~200 MB-1 GB, over 1 GB. `measured`: the amount, a number measured in the
  game (on our PC or in players' logs) in words, is given; the levels of the
  other resources are still judged. `estimated`: judged from what the option
  does, amount `-`. The amount and the text are in the language asked for.
  A reader that does not know `cost` lines passes them over (every launcher
  since 1.8.6 does).
- `clancy controls-catalog [--file <ini> | --data <dir>]`: the keys of mouse &
  keyboard (`controls.ini`). First line `controls 1` (the format's version),
  then `file` (the `controls.ini` the game reads: `CLANCY_CONTROLS_INI`, the
  Clancy folder, the folder of `clancy.exe`, the working folder, then the
  title's folder in the data folder, `--data` or `CLANCY_DATA_DIR`; the first
  that exists, else where the game writes one first), `current_profile`,
  `profile` (id, name, default 0/1), `section`, `binding` (key, section, name,
  help, built-in keys, aliases), `preset` (Classic PC's and Modern PC's keys
  for each action), `current` (its keys now), `keyname` (the key names a key
  text may use, the first as the file writes it), `reserved` (keys no action
  may take: Mouse1, Mouse2, F9, F10), `fixed` (keys bound outside the actions:
  the file's `pause`, `map`, `confirm`, `cancel` and `melee`, 1 to 4 on the
  D-pad, the layer's F5, F6, F8, `[` and `]`) and `conflict` (an action and
  another action or fixed key with the same key where both act).
- `clancy controls-set [--file <ini> | --data <dir>] <action>=<keys>... [profile=<id>]`:
  sets keys as F10 does. Keys are names apart by commas (`jump=Space, Mouse4`),
  `none` unbinds. A key set under Classic PC or Modern PC is written under the
  action's own name, its aliases are taken out and the profile becomes Custom;
  `profile=classic` or `profile=modern` first replaces every key with the
  profile's (sensitivity and the other options stay), `profile=custom` only
  names it. Only the lines changed are written; comments and order stay; a
  missing file is made.
- `clancy controls-reset [--file <ini> | --data <dir>] <action>|all`: one
  action, or all, back to the keys of the current profile (under Custom,
  Classic PC's, as F10's "Reset to defaults"); the profile stays.

`controls-set` and `controls-reset` print `file` and `current_profile` and
exit with 0. When something is wrong, the three commands print `error <action>
<code> <reason in English>` for each thing (`-` when it is not one action's)
and exit with 1, having written nothing. The codes are fixed:

| Code | Meaning |
|---|---|
| `bad_argument` | Not `<action>=<keys>` or `profile=<id>`, or nothing given |
| `unknown_action` | No action has that name |
| `unknown_key` | A key name not known, or an empty one in the list |
| `no_key` | No key given (`none` unbinds) |
| `reserved` | A key no action may take (Mouse1, Mouse2, F9, F10) |
| `unknown_profile` | Not `classic`, `modern` or `custom` |
| `read` | The `controls.ini` is there but cannot be read |
| `readonly` | The `controls.ini` is read-only |
| `write` | The `controls.ini` cannot be written |
| `config` | The data folder cannot be found (`CLANCY_DATA_DIR`, `clancy.toml`) |

```powershell
clancy.exe --lang pt-BR controls-catalog --data '<data folder>'
clancy.exe controls-set --data '<data folder>' jump=Mouse4 'cover=Q, Mouse3'
clancy.exe controls-set --data '<data folder>' profile=classic
clancy.exe controls-reset --data '<data folder>' all
```

- `clancy save-import <zip, folder or file> [--data <dir>] [--backups <dir>] [--dry-run]`:
  installs a story save from another console as a new slot. It takes the
  zip or folder of a PlayStation 5 save tool (the decrypted file, the one
  that starts with `JSAV`; the original header beside it gives the slot its
  name and completion), or an Xbox Series save: its data file (starts with
  `ASAV`) or a folder of containers (each container's newest `v<N>`). An
  Xbox save stays as it is, encrypted or not (the game's keys are in the
  game, the same on every console); a decrypted one is packed and given its
  three checksums. The save goes to the first free story slot (`SARC0000` to
  `SARC0014`; 15 is the autosave's) under the title's saves in the data
  folder (`--data`, else `CLANCY_DATA_DIR`), dated now so the game sees it
  as the newest; nothing is overwritten. Before writing, the title's
  `saves` and `storage` are copied to `import-<stamp>` in `--backups` (else
  `backups` beside the data folder), which nothing removes (the launcher's
  rotation keeps only its five newest `saves-*`). The game goes on from the
  imported save, and its next autosave writes over the autosave there now
  (`SARC0015`): the output then says so in a `note` line, which the
  launcher shows; the autosave before it stays in the backup. The source is
  only read: a zip is read in memory, never extracted, and its links,
  encrypted entries and names outside it are passed over (two entries of
  one name refuse it); a folder's links are not followed, nor are versions
  never committed (`v<N>.new`) or containers being deleted (`.gone`) taken.
  Close the game first. It prints, one record a line, its fields apart by
  tabs: `dry_run 1` (with `--dry-run`, which writes nothing), `source
  <path>`, `skipped <entry> <why>`, `found <entry> <kind> <name>
  <completion>` (kind `ps5_decrypted`, `ps5_plain`, `xbox_plain` or
  `xbox_encrypted`), `backup <folder>` (`-` with no saves to keep), `note
  autosave <text>` (when the autosave's slot holds a save), `slot
  <container> <folder>` and `done <count>`, and exits with 0. On failure it
  prints `error <code> <reason in English>` and exits with 1, no slot left
  written (a slot installed before a later one failed is removed again):

| Code | Meaning |
|---|---|
| `not_found` | The path given is not there |
| `read` | A file or folder of the source cannot be read |
| `zip` | The archive is not a zip it reads, or is damaged |
| `no_save` | No story save in the source |
| `encrypted` | Only encrypted saves it cannot open (a PlayStation 5 save not yet decrypted) |
| `bad_save` | A story save whose own checks fail |
| `no_free_slot` | Fewer free story slots than saves to install |
| `config` | The data folder cannot be found (`CLANCY_DATA_DIR`, `clancy.toml`), or several folders of saves with none the game's own |
| `backup` | The saves could not be backed up; nothing installed |
| `write` | A slot could not be written |

```powershell
clancy.exe save-import --data '<data folder>' --dry-run 'D:\PS5\save.zip'
clancy.exe save-import --data '<data folder>' 'D:\PS5\save.zip'
```

Two commands measure the game and propose settings from what they measured:

- `clancy benchmark [--seconds N] [--warmup S] [--route orbit|walk|still|<script>]
  [--out <file>] [--timeout S] [--set key=value]... [--keep-data] [--scene <zip|folder>]
  -- <clancy run's arguments>`: with the game's own environment (as the launcher starts it),
  copies the title's data folder (`temp` and `benchmarks` left out) to a
  folder of its own and starts the game on the copy, so the player's saves are never written;
  the pad plays the standard start (A every 3 s) and then the route (`orbit`:
  the camera turns in place, the default; `walk`; `still`). From the first
  frame of the world (500 draws or more) it waits the warm-up (20 s), measures
  the stretch (60 s) and ends the game. The result goes to `--out` (else
  `benchmarks\bench-<time>.txt` in the title's data folder) and to standard
  output, then a `result <file>` line; the game's log and the frames' CSV go
  beside it (`.log`, `.csv`). Exit code 0 when measured, else 1 with the
  result's `status` saying why. Before anything is copied or started it
  refuses, printing `error <code> <reason>`: `game_running` (exit code 3, a
  game is open) or `no_space` (exit code 4, no room for the copy in the
  temporary folder). The game runs in a job object, so ending the benchmark
  ends it too. `--set` changes the copy's settings for this
  run only, over the environment's too. The weather fix is off in every run
  (`weather_fix = off` in the copy), so that the season and the weather are the
  save's. `--scene` takes the save of a scene in place of the player's: a zip
  (or a folder) holding the title's `saves` folder as the title writes it, the
  only user and the title's own configuration, one story save and its `Player`,
  one version each. It is read whole and checked before anything is copied
  (names, manifests, the story save's checksums against its header blob); a
  scene that fails is refused with `error bad_scene <reason>` (exit code 5).
  The player's saves stay out of the copy; their own `SettingsProfileSettings`
  (the title's menu options) goes beside the scene's save, and a scene's own is
  passed over. `clancy benchmark --decode <code>` prints a share code's fields.

  The result is `key<TAB>value` lines in UTF-8: `format clancy-benchmark`,
  `version 1`, `clancy`, `commit`, `status` (`ok`, `no_world`, `exited`,
  `stalled`, `no_frames`), the system (`card`, `vendor`, `card_vram_mb`,
  `driver`, `cpu`, `threads`, `ram_mb`, `os`), the run (`route`, `seconds`,
  `warmup_s`, `world_s`, `place`: 8 hex digits of a hash of the data of the
  newest story save, the one it started from, or with `--scene` `scene-` and
  the first 12 hex digits of the scene's SHA-256 (of its zip, or of a folder's
  files), then `scene_sha256` (the whole of it) and `scene_options` (`player`:
  the player's own options of the title's menus went beside the scene's save;
  `none`: the player has none, so the title's defaults),
  `console`, `resolution` (the output size the game's log gives, else the
  settings'; `resolution_from game|settings`), `by_variable`: the options a variable fixes, as
  `<key>=<variable>`, `config.<key>` for every option of the settings file),
  then the figures (`fps_avg`, `fps_p1_low`: the slowest 1% of the
  frames, `frame_ms_avg`, `frame_ms_p50`, `frame_ms_p99`, `hitches_50ms`,
  `card_ms_avg`: the graphics queue's time a frame, `compute_ms_avg`,
  `phase.1` to `phase.5`: the heaviest render phases as `<ms> <name>`,
  `draws_p50`, `vram_used_max_mb`, `vram_budget_mb`, `ram_commit_max_mb`) and
  `share_code` (`CLB1-...`: the card, the processor, the picture, the figures
  and the place, no user, path or computer name). Frame rates are the title's
  own frames: generated ones are not counted. The `place` does not lead back
  to a save or a person, but two codes made from the same save have the same
  one, and who has that save can tell. Two results compare when they
  have the same `place` and their `draws_p50` are within about 10%; with a
  scene, also the same `scene_options` (the menus' options are the player's,
  and options the settings file leaves at `default` may follow them: with
  different ones, the comparison is only indicative).
- `clancy autoconfig --from <result> [--target-fps N]
  [--prefer quality|balanced|performance] [--measured-only]
  [--upscalers dlss,fsr]`: the settings that reach `N` frames a second
  (default: the frame-rate cap the result had, 60 where none was chosen),
  proposed and not written: `autoconfig 1`, `target_fps`,
  `measured_fps`, `predicted_fps` (with nothing changed, the measured one),
  `reachable yes|no` (yes only with 5% to spare, or already met), `basis
  measured|estimated`, `limit gpu|cpu|cap`, then `set <key> <value> <was>
  <basis> <reason> <what changes in the picture>` for each change and `note
  <id> <text>` lines, both texts in the language asked for (`--lang`).

  With the target already met nothing is lowered; the upscaler's mode may go
  up where the card had idle time and memory. Under it, options at ultra that
  barely show go to high first (lighting, reflections, shadows, effects), then
  the upscaler's mode down a step at a time: no lower than `quality`, or than
  `performance` with `--prefer balanced`; `ultra performance` only with
  `--prefer performance`. A target out of reach stops at what keeps the
  picture and says how far that is. Textures, distances, levels of detail and
  streaming are never proposed lower. The costs were measured on an RX 7800 XT
  at 2560x1440: on another card or size every one is `estimated`. The upscaler
  follows the card's maker (DLSS on NVIDIA RTX, FSR on AMD and Intel, never
  FSR on NVIDIA nor DLSS on others); frame generation is never turned on, and
  on in a run under the target it is proposed off.

## Troubleshooting

| Problem | What to do |
|---|---|
| The first start takes long | It is compiling every shader once; watch the counter. Later starts are quick. |
| "No device" / closes at once | `bin\D3D12\D3D12Core.dll` is missing (the launcher's *Home > Status* shows it): press *Get it* there. |
| NVIDIA: "Device Lost" / 0x887A0005 after a while | The driver's shader heap is at its default 512 MB. Right-click **`nvidia-shader-heap.cmd`** in the Clancy folder > **Run as administrator**: it sets 2048 MB for `clancy.exe` only (a driver profile named "Clancy (shader heap)"). Once is enough. |
| Soft picture on a 1440p or 1080p screen | Turn on *Picture at the size of the screen*; use FSR native if you have the DLLs. |
| Hitches the first time a place is seen | New pipelines are being made; they are cached for the next time, and those drawn in earlier sessions are kept in memory once made (`CLANCY_KEEP_DRAWN_PIPELINES`, on). *Make every known pipeline at the start* trades a longer start and more memory for fewer hitches. |
| A PlayStation pad does nothing | Close Steam and DS4Windows, which take the pad. |
| Out of card memory on an 8-10 GB card | Texture detail one level down and a lower streaming budget. |
| Something broke | Support page > *Logs for a bug report* > **Make zip** (your Windows user name is taken out) and open an issue with it. |

## Documentation

- [docs/environment-variables.md](docs/environment-variables.md): every `CLANCY_*` switch
- [docs/controls-and-input.md](docs/controls-and-input.md): keyboard, mouse, pads, mods
- [docs/controls.example.ini](docs/controls.example.ini): a commented `controls.ini`
- [NOTICE](NOTICE): where the code came from, and the licences
- [native/docs/PC_SYSTEM.md](native/docs/PC_SYSTEM.md): the Native engine's system side (startup, memory, files, saves, sound, input)
- [native/docs/PC_RENDER.md](native/docs/PC_RENDER.md): the Native engine's renderer
- [native/docs/MAKING_THE_PACK.md](native/docs/MAKING_THE_PACK.md): making `render.pack` on the player's PC
- [native/docs/CLANCY_FEATURES.md](native/docs/CLANCY_FEATURES.md): feature state in the native program (snapshot of 2026-12-23)
- [native/docs/F1_MENU.md](native/docs/F1_MENU.md): the F1 menu rows and their native state (snapshot of 2026-12-23)
- [native/NOTICE.md](native/NOTICE.md): the Native engine's notices, credits and licences

## Apoie / Support

Clancy is free and open source. If you want to support development: https://ko-fi.com/ka1qux

Pix (Brasil): https://livepix.gg/ka1qux

O Clancy é gratuito e de código aberto. Se quiser apoiar o desenvolvimento: https://ko-fi.com/ka1qux
