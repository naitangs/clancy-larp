# Known crash addresses

When the game stops with exit code **`-2147483645`** (`0x80000003`), the crash report and `play.log` name an address such as `clancy-image-b99f876b74d4a77f.dll+0x2279daa`. Each address below is one the game's own checks stop at, with what is known to cause it and what helps. Clancy's crash report prints the matching entry by itself.

For anything else, open an issue at https://github.com/ka1qux/clancy-larp/issues with the logs zip (*Tools > Make zip* in the launcher).

## Diagnosing `exit -2147483645` (`0x80000003`) by Exact Crash Offset

Whenever the game exits with **`-2147483645`**, open **`the `data\7952987A\crashes.log` file in your Clancy data folder (*Tools > Saves* in the launcher opens the data folder)`** in Notepad and look at `#0` at the end of the file:
```text
clancy: unhandled exception 0x80000003 at clancy-image-b99f876b74d4a77f.dll+0x3e42541
```
Match the **`+0x...`** offset after `dll` to the table below:

### `+0x3e42541` — Crashes a Few Seconds After the Title Screen
- **Registers:** `rcx = 0x1f31873945e`, `rsi = 0xf98c39ca2f0cd62a`, `rdi = 0x29db39a8e9fc1f17`
- **Exact Cause:** Your game folder is missing **`data\ttdb\graphics\ttdb_graphics.ttpf`** (exact size **`34,411,776` bytes**). Incomplete game dumps sometimes only have `ttdb_peds.ttpf`, `ttdb_props.ttpf`, and `textures_loose.ttpf` inside `data\ttdb\` with no `graphics\` subfolder. When the game looks up a graphics texture database key while entering the world, it hits this exact breakpoint.
- **Fix:** Check `<game_dir>\data\ttdb\graphics\ttdb_graphics.ttpf`. Restore/recheck that file from a complete game package, and check that the launcher's game folder is the complete game directory.

### `+0x247af2d` — Crashes Immediately at Startup (`System Init, Frame 0`) After Changing Resolution
- **Exact Cause:** On older builds, changing `resolution` away from the console preset's native output size (`3840x2160` as Series X, `1920x1080` as Series S) asserted the UI render-target pool check at `+0x247af2d`. Current builds automatically patch the retail UI pool (`+0x247AD4A` / `+0x247AD45`) for supported presets (`2560x1440`, `1920x1080`, `1664x936`, `1280x720`, plus `3440x1440` and `5120x1440`), so this error now only triggers on older versions or unsupported custom dimensions.
- **Fix:**
  1. Update to a recent build that supports `2560x1440` / `1440p`, `1920x1080` / `1080p`, `1664x936` / `936p`, and `1280x720` / `720p` on Series X, or set *Resolution* in the launcher back to the default.
  2. You can also keep output resolution higher and lower **`Upscaler Scale`** in the `F10` menu (`Quality` / `Balanced` / `Performance`) to reduce internal rendering load.
  3. For **21:9 / 32:9 Ultrawide**, use `resolution = 3440x1440` or `5120x1440` (or [VI-Ultrawide](https://github.com/outcome/VI-Ultrawide)).

### `+0x2473e88` — Crashes Seconds After the First Frame, at a High Render Size
- **Registers:** `rcx = 0x80000000`, `rax` above it (for example `0x975d0000`)
- **Exact Cause:** The title's render-target alias pool is full: the render targets it needs at one step (`rax`) are more than the pool clancy gives it (`rcx`). Seen on Series X at `3840x2160` with `upscaler_mode = native` and every `[untested]` quality option at `ultra`.
- **Fix:** Lower the render size (`upscaler_mode = quality` or `balanced`) or turn *Ultra quality* off in the launcher.

### `+0x2219650` — Crashes During Boot Screens on Series S
- **Registers:** `rdx = rdi = 0x882000`, `r8 = rsi = 0x10000`
- **Exact Cause:** The Series S profile found no room for native size (DLAA or FSR native, `upscaler_mode = native`). Since 1.9 native is allowed as Series S (it ran at 1080p and 1440p, on 8 and 16 GB cards); this crash was reported before that.
- **Fix:** After this crash the launcher's next PLAY uses *Quality* instead of native and says so on the Graphics page. To keep native size, play as Series X.

### `+0x2237178` or `+0x2237320` — Crashes Within 1 Second (`System Init, Frame 0`)
- **Exact Cause:** Package mount failure — `appdata0.rpf` is missing, corrupted, renamed (e.g. `appdata0 (1).rpf`), or `game_scarlett_master.exe` is in a parent folder above the `.rpf` files.
- **Fix:** Keep `game_scarlett_master.exe` in the exact same directory as `appdata0.rpf` and the other `.rpf` archives, and choose that folder in the launcher.

### `+0x1ce6e13` or `+0x29defb1` — Crashes During Boot or 1–4 Minutes Into Loading Screen
- **Exact Cause:** Truncated or zero-filled `.rpf` files (often `pack\story000_restofworld\story000_restofworld.rpf` or `levels.rpf` from an interrupted copy/extraction that still shows the expected file size).
- **Fix:** Re-verify file integrity and re-copy any corrupted `.rpf` files from your original backup.

### `+0x4dcbc9d` — Crashes About 15 Seconds After Launch (`Frame: 82`)
- **Registers:** `rax = 0x17fb0`, `rbx = 0x50`, `rsi = r8 = 0x6c0`
- **Exact Cause:** The game could not set up your default playback device (it uses Windows spatial audio, `ISpatialAudioClient`, on it) and went on without an audio output. In that mode its audio mix takes the audio stream lock and returns without giving it back (a bug in the game that a console never reaches). The audio thread then waits on that lock forever, nothing empties the effect command buffers the game fills every tick, and the game breaks when one is full.
- **Fix:** Fixed in Clancy: the game's early return now goes through its own unlocking exit, so the game keeps running. It has no sound while it has no output, and the log says so (`audio: the title found no audio output it could use`); it may stay silent until the playback device changes or you restart the game. What may help: on the one PC where this was seen, the default playback device had never had its spatial sound set, and setting it once (**Settings → System → Sound → your device → Spatial sound → Windows Sonic for Headphones**, then back to **Off** if you like) made the game's setup succeed from then on. Which step of the setup failed there is not known.

### `+0x2279daa` — Crashes Minutes Into Play at a Scripted Streaming Wait (Prologue, Prison → Heist, Bank Heist)
- **Seen on:** 6 GB and 8 GB cards, with the streaming budget lowered well below the title's (one report also played as Series X on an 8 GB card).
- **Exact Cause:** The title's own streaming deadlock check. The game is paused for a scripted prestream while its stream pool is full, the queued requests stop moving, and the title breaks. The pool is full because its budget is far below what the title is sized for: the title's own budget is 3977 MB as Series S and 6236 MB as Series X. On cards with less than 10 GiB of dedicated VRAM, clancy lowers it automatically (2300 MB on 6 GB cards, 2800 MB on 8 GB cards from 1.6.4, 3000 MB since 1.8.5) (`play.log`: `streamed memory: the title's pool budget lowered from N MB to M MB`), and a manual `stream_budget` can lower it further. The title's check itself stays.
- **What helps (likely, not certain):**
  1. Set *Streaming budget* in the launcher to *Automatic*. Never set it below the automatic value.
  2. On 6–8 GB cards play as Series S and lower *Texture detail* in the launcher or F10 to save VRAM, rather than lowering `stream_budget`.
  3. If it still happens and the card has room (the `card memory` line in `play.log` shows its use below its budget), raise *Streaming budget* a few hundred MB above the automatic value at a time.
  4. On 16 GB RAM PCs, give Windows a page file of 16 GB or more on an SSD (one report was nearly out of commit at the crash).

### `+0x4da6315` — Crashes When the Game Cannot Read Its Files
- **Exact Cause:** The title ends itself when a read of its own data fails. Either the drive the game is on stopped answering (a USB drive, a loose cable, a failing drive), or a game file is damaged. The crash report names the read (`the read that failed: <file> at <place>, <why>`), and `play.log` has it as `dstorage: request failed`.
- **What clancy does:** A read its drive did not answer is tried again for about 6 seconds, with the file opened anew; data that does not unpack is read once more. `play.log` says when a second try was good: then the drive or the PC's memory is not reliable.
- **Fix:** *The drive stopped answering:* check the cable or the USB port and the drive's health, or move the game to another drive. *The file is damaged:* restore that file from a complete game package; if it comes back damaged elsewhere, test the PC's memory.

### `+0x31f50` or `+0x3202c` — Crashes When a Per-Frame Graphics Pool Runs Out of Room
- **Registers:** `r12` = the pool, `r14` = its bottom (its top in the high half), `r15` (at `+0x31f50`, the top) or `rsi` (at `+0x3202c`, the bottom) = the side asked for.
- **Exact Cause:** The title's own assertion: one of its per-frame graphics pools had no room left at its top (`+0x31f50`) or at its bottom (`+0x3202c`).
- **Fix:** None known. Send the report with `play.log`, the scene, the render size and the card's memory.

### `+0x5248f91` — Crashes Minutes Into Play When a Pool of the Worker Threads' Objects Is Full
- **Registers:** `rcx` = the pool, `eax` = the free list's head (`0x1fffe` when empty).
- **Exact Cause:** The title's own assertion: a worker thread found one of the pools of the objects the worker threads take full. Its allocator (`+0x5248d70`) reaches it when the free list's head is the empty mark or the pool has no storage. Seen after about 27 minutes, with seven workers at once.
- **Fix:** None known. Send the report with `play.log` and how long the session ran.

### `+0x2215c35` or `+0x23cf683` — Freeze for 30 Seconds Followed by Crash
- **Exact Cause:** The game stood still for 30 s and its own watchdog closed it. While loading for the first time it is pipelines being compiled; during play it is usually the graphics card that stopped answering.
- **To see what stalled:** `CLANCY_STACKS_AT_KILL=1` (launcher: *Advanced > More variables*) prints every thread's stack at the kill. **To ride out a stall:** `CLANCY_TITLE_WATCHDOG=0` tells the watchdog to quit (a real hang then no longer ends by itself).
- **Fix:** *While loading for the first time:* start again — already-compiled pipelines in the cache folder are kept, so the next start picks up right where it left off. *During play:* keep Windows' default GPU timeout (launcher: *Support*), try textures one level lower and update the graphics driver. If it happens every time, send the report.
