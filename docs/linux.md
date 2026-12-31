# Clancy on Linux (Proton) [Test]

Clancy's Linux version is the same `clancy.exe` as on Windows, run through Proton
(`vkd3d-proton`) with `umu-launcher`. It is a **test build**: it was made and tested on
Windows only, and it is the players who try it on Linux. Please report what works and what
does not (see "How to report" at the end).

## What you need

- Your own copy of the game (the folder with `game_scarlett_master.exe` and its archives).
- Steam with **Proton - Experimental**, or GE-Proton 11-16 or newer (on AMD it is picked
  first, for FSR 4), or `PROTONPATH=/path/to/proton`.
- `umu-launcher` (`umu-run`), `winetricks` and `cabextract` from your distribution
  (Arch/Fedora: `umu-launcher winetricks cabextract`; Debian/Ubuntu: `winetricks cabextract`
  and umu-launcher from its releases).
- Vulkan drivers for your card: Mesa RADV on AMD, the proprietary driver on NVIDIA.

Nothing of the game, of Windows or of a GPU vendor is in the package: `linux/setup.sh`
fetches Microsoft's `d3dcompiler_47.dll` into your Proton prefix (for host ray tracing) and,
on AMD, AMD's signed FidelityFX DLLs, each from its maker.

Caches, saves, logs and the Proton prefix live outside the package folder
(`~/.local/share/clancy` and `~/.cache/clancy`, or `CLANCY_HOME`).

## Quickstart (release package)

1. Extract `Clancy-<version>-linux.zip` anywhere and open a terminal in its folder. If the
   scripts are not executable after extraction: `chmod +x linux/*.sh`.
2. Prepare the prefix and the downloads (once):

   ```bash
   ./linux/setup.sh
   ```

   `./linux/setup.sh --check` shows the state without changing anything. For DLSS on
   NVIDIA, pass `--dlss-dir /folder/with/nvngx_dlss.dll`.
3. Start the game:

   ```bash
   ./linux/run.sh /path/to/game/game_scarlett_master.exe
   ```

   The first start translates every shader (10 to 30 minutes, the `Compiling pipelines`
   bar); later starts load them from the cache. The log is `~/.local/share/clancy/play.log`,
   also shown in the terminal (`--no-tail` hides it).

### The native engine (experimental)

The engine the Windows version uses by default is in the package too. On Linux you ask for it:

```bash
./linux/run.sh --engine native /path/to/game/game_scarlett_master.exe
```

or put `CLANCY_ENGINE="native"` in `linux.env`. It was **not tried on Linux by us**: please say how
it went. Without it, or with `--engine classic`, the usual engine starts as before; both use
the same saves and settings.

- The first start makes the engine's shaders and the game's program from your own copy, then compiles
  the pipelines for your driver. Both take minutes and are kept; an update, another card, another
  Proton or another driver does what is needed again. `CLANCY_NATIVE_COMPILE=0` skips the second
  part, and the game then stutters until it has met everything.
- It needs 3 GB free in the package's folder, which must be writable (`bin/native`).
- The card and driver must offer mesh shaders, shader model 6.6 and enhanced barriers through
  `vkd3d-proton`. If something is missing, the script says what.
- `--console series-s` after `--` picks the lighter console, as with the usual engine.
- Logs, in `~/.local/share/clancy/logs`: `native.log` (the game), `native-setup.log` and
  `native-compile.log`. Send all three with a report.

### Settings

The Windows launcher is not used on Linux: settings are in F10 in game (saved to
`settings.ini`) and in `~/.config/clancy/linux.env` (below).

## Building from source

`./linux/build.sh --install-toolchain` cross-compiles `clancy.exe` and the replacement
shaders as a Windows `x86_64-pc-windows-msvc` binary with `cargo-xwin` (needs `clang`,
`lld`, `llvm`, `cargo-xwin` and `dxc`; Rust from `rust-toolchain.toml` with the
`x86_64-pc-windows-msvc` target). `run.sh` takes the build in `target/` over `bin/`.

---

## Persistent Configuration (`~/.config/clancy/linux.env`)

Copy [linux/config.example.env](../linux/config.example.env) to `~/.config/clancy/linux.env` to store your local game path, custom data directory (`CLANCY_HOME`), Proton path, or preferred `CLANCY_*` defaults without modifying tracked files:

```bash
mkdir -p ~/.config/clancy
cp linux/config.example.env ~/.config/clancy/linux.env
```

Once configured, you can start the game simply with:

```bash
./linux/run.sh
```

`linux/run.sh` automatically exposes non-standard directories (and any resolved symlink targets, such as external DLSS DLLs) to Proton's `steamrt4` container via `PRESSURE_VESSEL_FILESYSTEMS_RW`.

---

## GPU & Driver Notes

### NVIDIA

- Enables `PROTON_FORCE_NVAPI=1`, `VKD3D_FILTER_DEVICE_NAME=NVIDIA`, `DXVK_FILTER_DEVICE_NAME=NVIDIA`, and persistent NVIDIA GL/Vulkan shader caches outside the repo.
- Enables `CLANCY_UPSCALER=dlss`, `CLANCY_UPSCALER_SCALE=balanced`, and `CLANCY_REFLEX=boost` when `nvngx_dlss.dll` is present, plus `CLANCY_FRAME_GENERATION=2x` (`CLANCY_FRAME_GENERATOR=dlss`) when `nvngx_dlssg.dll` is linked.
- `VKD3D_CONFIG=pipeline_library_app_cache` keeps compiled pipelines in `clancy`'s own disk cache instead of duplicating them in `vkd3d-proton.cache`.

### AMD

- Defaults `AMD_VULKAN_ICD=RADV`.
- `linux/setup.sh` fetches AMD's signed FidelityFX DLLs (SDK v2.4.0: loader, FSR 4 upscaler, frame generation; SHA-256 checked) into `~/.local/share/clancy/fsr/` (`--skip-fsr` to skip; a failed download only warns and leaves FSR off). If `bin/fsr` of the package holds them, that folder is used instead. `linux/run.sh` then sets `CLANCY_FSR_PATH` to that folder and enables FSR upscaling (`balanced`). A `CLANCY_FSR_PATH` of your own (a `Z:\...` Windows path) takes precedence.
- FSR 4 itself (not 3.1) and its ML frame generation need a Proton that reads `PROTON_FSR4_UPGRADE` and ships an `amdxc64.dll` exporting `UpdateFfxApiProviderEx` (GE-Proton 11, proton-cachyos). On AMD, when `PROTONPATH` is unset, the scripts pick the newest such Proton before Proton Experimental (which runs FSR 3.1 only) and `linux/run.sh` sets `PROTON_FSR4_UPGRADE=1`. The log's `runs=` on the `FSR: the title's upscaler context made` line says which version runs. Keep that Proton recent: GE-Proton 11-3 (July 2026) crashed RADV 26.2 in `vkCreateComputePipelines` right after host ray tracing started; GE-Proton 11-16 runs. `linux/tests/proton-selection.sh` tests this choice on fake Proton trees (no Steam or GPU needed). Frame generation: `CLANCY_FRAME_GENERATION=2x` with `CLANCY_FRAME_GENERATOR=fsr`.
- `CLANCY_AMD_GLASS_PREPASS=1` by default: the breakable-glass prepass is left out only for AMD's Windows compiler (`amdxc64`), which RADV is not.

---

## Screen Blanking

Gamepad input is not X or Wayland input, so the screensaver, DPMS or the desktop's idle timer can blank the screen in the middle of a game. While the game runs, `linux/run.sh` keeps it awake and leaves your settings as they were afterwards:

- **GNOME and KDE (Wayland or X11)**: holds a session inhibitor with `gnome-session-inhibit` or `kde-inhibit` (from `gnome-session` / `kde-cli-tools`) when it is installed; without it, or if it exits at once, the launcher says so. On KDE the launcher runs `kde-inhibit --power --screenSaver`, which asks Plasma to inhibit power management and the screensaver; whether this holds off the screensaver and suspend on Plasma 5.27 and 6 is not yet verified. To check, set short screen-lock and suspend timeouts, start the game, play with only a gamepad past both, and see whether the screen stays on and the machine stays awake.
- **X11 without a session inhibitor**: switches off the X server's screensaver and DPMS with `xset`, then restores the timeout and cycle that `xset q` reported (and re-enables DPMS only if it was enabled). This covers window managers without a desktop environment, but not idle daemons such as `xscreensaver`, `xautolock` or `xidlehook`, which keep their own timers. If the launcher is killed with `SIGKILL`, the next launch on that display restores the old settings (saved in `$XDG_RUNTIME_DIR`), also with `CLANCY_LINUX_INHIBIT_IDLE=0`; to restore the defaults by hand, run `xset s default +dpms`.
- gamescope (Steam Deck Game Mode) is left alone. Other Wayland compositors are not handled yet.

Set `CLANCY_LINUX_INHIBIT_IDLE=0` (environment or `linux.env`) to turn this off.

---

## First-Run Shader Pre-Warming & Controls

- **Two-stage pipeline pre-warming**: on a cold first launch, `clancy` pre-warms roughly `~60,000` startup pipelines while holding title input on the landing screen (`Compiling pipelines` bar at the top). Press **Cross (`X`) / `A` / `Enter`** after input unlocks to start loading, which triggers a second render-phase batch (`~23,500` pipelines). Both batches cache to disk for fast subsequent launches.
- **Overlays & windowing**:
  - `F9`: Toggle performance overlay.
  - `F10`: Toggle live `clancy` settings menu (writes to `settings.ini`).
  - `Alt+Enter`: Toggle borderless fullscreen (`CLANCY_DISPLAY_MODE=borderless` can also be used safely at startup).
- **Controllers & KB+M**: DualSense/DualShock 4 controllers work natively over Bluetooth/USB HID; once a controller button is pressed, keyboard-to-pad fallback steps aside automatically.

---

## Troubleshooting

- **Host ray tracing disabled / shader compile errors**: run `./linux/setup.sh` to install the native Microsoft `d3dcompiler_47.dll`. Wine's builtin may fail on `RWByteAddressBuffer::Load4`; the old 2013 Microsoft DLL can instead fail with `X3506: unrecognized compiler target 'cs_5_1'` or `vs_5_1`. Setup recognizes that exact old version and upgrades it to Windows SDK 10.0.28000.2705, saving the original as `d3dcompiler_47.dll.old-2013`. Other native DLL versions are left untouched. Check `play.log` for `host ray tracing: on` after starting the game; DLL presence alone does not confirm shader compilation.
- **`int3` / `0x80000003` crash at startup with custom resolution**: leave `CLANCY_RESOLUTION` unset on Series X builds. The title allocates a fixed 64 MiB 4K backbuffer arena and asserts if lower resolutions leave too much of that arena unused; `clancy` scales the window automatically.
- **Blank/frozen window under X11 compositors (`picom`, etc.) or tiling WMs**: toggle fullscreen with your window manager or `Alt+Enter` so the compositor unredirects the swap chain window.
- **NVIDIA: the same long stalls every session although clancy's pipelines load from its cache** (#1841): `linux/run.sh` turns on the NVIDIA driver's own shader disk cache in `$CLANCY_LINUX_CACHE/gl-shader-cache` (with `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1`). If `play.log` shows the pipeline blobs loading with nothing refused or missing, but stalls of several seconds come back at the same places every session, check that cache: when its index files (`*.toc`) stop changing after a session while its data file keeps growing, the driver writes new shaders without indexing them and compiles them again next time. Quit clancy, move the `gl-shader-cache` folder aside (or delete it) and start again; the driver rebuilds it during the next session. One report went from stalls of up to 90 s to a longest stall of 3.5 s after doing this.
- **No picture at all, then a crash at `+0x2215c35` after 20 to 30 s (frame 0)** (#4000): seen on one NVIDIA machine with Proton Experimental `experimental-11.0-20261123b`, with fresh prefixes and empty caches, where GE-Proton 11-17 presents. `play.log` has `stall: no frame begun for 20 s (frame 1)` and no `swap chain: presenting` line. The cause is not known yet; `linux/run.sh` prints a note after such a run and names an installed GE-Proton 11-16+ to try (`PROTONPATH=/path/to/GE-Proton11-17 ./linux/run.sh ...`).
- **Debugging stalls or black frames**: launch with `CLANCY_STALL_S=5` (dumps all thread stacks on stalls) or `CLANCY_CAPTURE=/tmp/clancy-capture` (saves presented PNGs), e.g. `CLANCY_STALL_S=5 ./linux/run.sh`.

---

## How to report

Open an issue at https://github.com/ka1qux/clancy-larp/issues titled
`[Linux] <card>, <distro>, <Proton version>, <what happened>`, with `play.log` from
`~/.local/share/clancy` (native engine: the three `native*.log` files of its `logs` folder) and the output of `./linux/setup.sh --check`. Say what worked too:
the picture, the sound, the controls, frame generation, how long the first start took.
