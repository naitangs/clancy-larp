# Notices and credits

Darner is free software under the **GNU General Public License, version 3 or later** ([LICENSE](LICENSE)). This notice records upstream projects, authorship, and license terms for code and other material used by Darner. Project and product names may also appear in source code and documentation when needed to identify a compatibility target, dependency, protocol, or upstream project. Those names remain the property of their respective owners. Where the code and docs say "the original base", "an earlier fork" or "an earlier project", this file names the project they mean.

## Where the code comes from

- **Fast Simulation** by the **PengVIn** contributors, [mirror](https://git.gtahub.st/Panzanella/PengVIn), Radicle `rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, commit `868b0c824a88fde6517187d9b02a0397a2e3ffbc` (0.3.3 hotfix, GPL-3.0-or-later). Native adapts `apps/pengvin/src/title/native_jobs/{entity_rates,simulation}` and the material span layout from `body/marks.rs` to the Windows loader, fixed instance list and sound clock. Includes the grouped pedestrian fix from `ebcfd966d99fe83bb1b181a848c66d8d65de8f64` and the sound start fix in the cited hotfix.
- **The original base:** the `larp` source by CNF, commit `1c2a608` (GPL-3.0-or-later).
- **The new base (branch `base-next`):** LarpCity, `github.com/larpcity/larp`, branch `main` at commit `0fb659f67` (GPL-3.0-or-later), which was built on the original base. Darner renamed it (crates, program, folders and `DARNER_*` switches) and carries its own changes on top.
- **The water transmission safeguards** (`shaders/replace/water_transmission.hlsli`: non-finite sums skipped, slice writes guarded, in the full grid the extrema vote limited to marching lanes): by GCSC666 (Water Test W1), taking selected numerical safeguards by GIMZZY from funk-larp v1.5.2 (`github.com/funkyraptorzz/funk-larp`, GPL-3.0-or-later).
- **The game as a Windows program of its own (`native/`):** **Hustler** by CoinTosser, `git.gtahub.st/skodar/CoinTosser` (GPL-3.0-or-later): the
  program made from the player's own copy of the game, the renderer that records Direct3D 12 itself, and the parts below it, which come from
  larp by CNF and LarpCity (GPL-3.0-or-later). Darner put its own menu, displays, settings and features on it, changed its renderer and system parts,
  and builds it under Darner's names. One of the effect switches in `native/crates/darner-game/src/hooks.rs` is of ZiZc3's VI-Patch
  (`github.com/ZiZc3/VI-Patch`), by way of VIda.
- **Earlier Darner:** the Darner `main` line on git.gtahub.st/TrustNo1/Darner (GPL-3.0-or-later). Its features are ported onto the new base as listed in [CARRY.md](CARRY.md).
- **Earlier forks named by commit in code comments:**
  - VIctory by Marvisak and contributors, `github.com/Marvisak/VIctory` (GPL-3.0-or-later), and these forks of it:
    - VIctory-xmem (lobomfz)
    - victory-8gb (CuteBooty)
    - VIctory-Hydra (ToLIManl)
    - ReVIctory (staticman256)
    - DexNom's VIctory
    - VIctory-RTX
    - longroad
  - Commits by cool_fox and Bruno Magalhães in VIctory.
  - FoxHound.
- The **empty record pool guard** (`heap_events::record_rebuilt`: a 48-byte record rebuild waits while the title's record pool has no free record, instead of writing at address 0) follows a mitigation by LinkoArts (commit e0d4488) and Jaxe, from a larp issue report (#6419); ported by GCSC666 (PR #1132).
- **TrueKeys** by FiveNine (GPL-3.0-only) was in the program this one comes from. It is not in this tree, and nothing of it is built or shipped with this program; a copy the player has installed in the game's folder is loaded from there.
- **Vodka** by skuza, `git.gtahub.st/skuza/vodka` (GPL-3.0-or-later), another fork of the new base on the same game build: the crowd and traffic density hooks and their scaling (`darner_hle::population`); the draw distance that scales object detail distance, grass detail distance and small object cull size together (`darner_game::settings::draw_distance_value`); the heat haze left out on its own, the early composites' and scattering programs' patterns (`darner_shader::emit::postfx`); the RCAS sharpener after DLSS (`darner_gpu::sharpen`); the AVX2 in-place copy path and `rep movsq` bulk copy (`darner_gpu::safecopy`, `DARNER_SAFECOPY_AVX2`); the four-part split of large indirect dispatches that covers the final gather at native 4K (`darner_gpu::indirect::SPLIT`); the thick 3D texture layout where each depth slab holds the whole mip chain, as addrlib lays it out (`darner_formats::texture`), from its pull request 991 by oVolkra (`github.com/skuza-oss/vodka`), itself after LarpCity pull request 4123.
  - **Frame Warp** (`darner_gpu::dlss::framewarp`: the camera prediction, the mirrored edge margin, the DLSS frame generation pairing with its bidirectional distortion field, the guards and resets, the reach setting and the status) and the **Reflex** changes (`darner_gpu::reflex`: Reflex on while DLSS frame generation runs, NVAPI only on an NVIDIA card, the presenting frame cleared after each present): ported from Vodka by skuza, `git.gtahub.st/skuza/vodka` (also `github.com/skuza-oss/vodka`, GPL-3.0-or-later). Its Frame Warp is adapted from **tomk134's vodka-fw**, <https://github.com/tomk134/vodka-fw> (GPL-3.0-or-later): Build 21, commit `0ede3b2` (<https://github.com/tomk134/vodka-fw/blob/0ede3b2/patches/vodka-v0.7.3-framewarp.patch>: the stick velocity predictor, the mouse slow-pan smoother, warp timing normalization, the slow-turn fade, the eased calibrator weight and the enabled-mode defaults) and the fw4 patch at `02792df` (<https://github.com/tomk134/vodka-fw/tree/02792df2492a711c77b4903384f251dcb30741f6>: the camera controls, mirrored margins and field). Thanks to tomk134 (`tomgks#1371` on Fluxer). The online axis calibrator and trust gate come, by Vodka's credits, from `chasmlol/reflex2-framewarp-reshade`.
  - The **ray-traced local shadow** fix at medium and above (`shaders/replace`: the seven programs of the shadow-mask atlas; `darner_shader` `by_hash/code.rs`, `whole.rs`, `tests/shadow_atlas.rs`): the atlas layout the lighting reads, and the tile classifier in lane pairs (megafist-dragon's report there; the paired route is nerofrizzy's, Whiskey).
  - The **mirror makeup** fix (`darner_shader` `emit/lower.rs`: `color_outputs`, `by_hash/bounded_scalar_reads.rs`): compact pixel exports go to the enabled render targets, and the decoration blur's table reads stop at their view (iPixzl's, larp #3260 and #3261).
  - Console sampling and tile rules (`darner_shader` `emit/by_hash/`): far lamp profiles as **cube arrays** (`cube_arrays.rs`, PandaChanMan), **rounded point samples** of the sun shadow's pyramid (`rounded_point_samples.rs`, larp-more-better PR #4426 through recompdev/tequila), the sun's tiled shadows in lane pairs (nerofrizzy/Whiskey), the fog tile bounds (`fog_tile_bounds.rs`, geektechniquestudios, larp #2998), the water reflections' resolve at full resolution (Nerr/larp-nerr), the reflections' wider texel cache (`lds_bytes.rs`), and four idle group-memory reads (larp #3531, #4059).
  - The thick 3D address tests in `darner-formats` (`thick_3d_full_chain_matches_gfx10_slab_addresses`, `thick_3d_bc_blocks_match_gfx10_at_the_far_corner`), ported with Vodka 0.7.1's slab layout by GCSC666 (PR #1122): the slab addresses from larp issue #3845 and Altroo's compiled addrlib case from larp issue #4123.
  - The **DLSS 5 neural rendering HDR10 bridge** (`darner_gpu::dlss::neural`, `neural.hlsl`: PQ/BT.2020 encoded to an 8-bit proxy around paper white, the model's change resolved back into the HDR10 picture, capped at 2x lift), from Vodka 0.7.5, ported by GCSC666 (PR #1124).
  - **Opus voices on a thread of their own** (`darner_hle::modules::apu`): the idea of taking the decoding off the title's sound update is that of Vodka's `larp-hle` `apu.rs` (which credits LarpCity #3858); written anew here.
  - **More stripes for the descriptor records** (`darner_gpu::descriptor` `stripe_of`): 4,096 of them in place of 64, and the mix of the slot's higher bits, are those of Vodka's `larp-gpu` `descriptor.rs`.
  - **How much two resources of the alias pool may overlap** (`darner_gpu::poolheap`: `allowed_overlap`, `incompatible_float_alias`, with their tests): the bound by the console bytes a pair shares is from Vodka's issue #215 and LarpCity #1816 (hasmangreg, ivorycrayon); the shoreline's float pair kept apart is rison1337's (Vodka #443, issues #295 and #322). R11G11B10 textures kept apart where there is room (`kept_apart`, `room_apart`) follow ka1qux's clancy-larp (`adae0edb`) and recompdev's tequila (`49973e7`), both GPL-3.0, as Vodka carries them.
  - Five **faster replacement programs** (`shaders/replace`): the tiled cascade shadows (`191ecaed66eea3b1`: jstBRA, larpcity/larp #5603, and ly05010419, Vodka #939), the final gather's two forms, the lighting history and the material masks (`2dc364df5d3278b8`, `940c2635dc1312f4`, `34fb51b8a0312e82`, `f0c91b4d2578f5bf`: Vodka 0.7.2, with nerofrizzy's Whiskey), the last four with their views read from the descriptor heap and the third with Darner's reflection history test.
  - The **clouds' density volume** (`shaders/replace/0908c3a85098c08c.compute.hlsl`): Vodka 0.8.1's program by skuza, each channel sampling only what it is made of; the neighbours' coordinates rounded as the translation's and the views opened as Darner's other replacements do.
  - **Tables' constants as root constant buffers** (`darner_shader` `HostShader::rooted`, `darner_gpu::draw`): the idea, the choice of views and the shares of the root signature are those of Vodka 0.7.2's promoted bindings, with nerofrizzy's Whiskey; the binding through Darner's table lists is our own. The forms of four replacement programs that read them (`shaders/replace/*.rooted.hlsl`, `.rooted`) follow its `.cbvs` and `.srvs` files.
  - **Fewer storage workers on small processors** (`darner_hle::modules::dstorage` `pool_for`, `helpers_wanted`, `waits::is_old`, `DARNER_DSTORAGE_SPARE_CORES`): the worker counts, when the helpers join in, the ages at which a read counts as old and the raised priority for it are those of Vodka's `streaming_workers`, `burst_workers_for` and `starvation_guard`; the priorities are one level lower here, as the title's threads are.
  - **Textures moved out of nearly empty heaps** (`darner_gpu::mips` `compact`, `darner_gpu::texheap` `sparse` and `relocate`, `d3d12ma/shim.cpp`): after LarpCity pull request 5691 (`github.com/larpcity/larp`, GPL-3.0-or-later) as Vodka carries it; the pass here is a smaller one of our own.
  - **The list of visible objects kept within its room** (`apps/darner` and `darner-pc` `instance_list.rs`): Vodka's pull request 96 by grosterr, on the guard of the single append by sanleesam (`github.com/skuza-oss/vodka` pull request 3217, GPL-3.0-or-later) for the crash 0-afk620 reported there (issue 2700).
  - **Rain in free roam** (`apps/darner` `rain.rs`, `DARNER_WEATHER=rain`): the rain fix of Enlil (GPL-3.0-or-later), based on KetcappDev's Universal Rain Fix (MIT), in kGierek's rebase, from Vodka 0.8.1.
  - **Script calls on a missing object** (`darner_loader` `script_null.rs`, `DARNER_SCRIPT_NULL`): the place, the stack's layout and the way back in are those of Vodka 0.8.1's `parachute_guard.rs`; made to cover every call whose answer is tested next.
  - **A script's clean-up and a search among entities without their data** (`darner-loader` `script_guard.rs` of the native version, `DARNER_SCRIPT_NULL`): Vodka 0.9.1's `script_guard.rs`. The answer for the search is from the LinkoArts fork of larp, the layout of the interpreter's frame from clancy-larp by ka1qux (commits `c1b11e4a1` and `14749f486`); all GPL-3.0-or-later.
  - **The reflections' second list of tiles after the finest global illumination** (`darner-pc` `engine/reflection_tiles.rs`): Vodka 0.9.0's `reflection_tiles`, found and made by man4red (`github.com/skuza-oss/vodka` pull requests 5188 and 5189), GPL-3.0-or-later.
  - **A frame's jobs wait for a context** (`darner-loader` `frame_contexts.rs` of the native version): Vodka 0.9.1's `frame_batch_take.rs`: the recovery by switchboy (#1428), brought there by BigBungus1234 (#3402); GPL-3.0-or-later.
  - **The title's own 1P/3P prompt for the first-person view** (`darner-pc` `engine/first_person.rs` of the native version, `darner_game::hooks::FirstPerson`): Vodka's native first-person prompt pull request by OZeT, after LarpCity pull request 2767 by Stygia, reqlay and ExzoTikStyle (GPL-3.0-or-later): the `view_state::Update` hook, the prompt's unlock and registration, and the suppressed camera blink.
  - **Dark and lit 8x8 blocks in the shadows of local lights** (`shaders/replace`: `002e93a6cc2aa355`, `07c93bfb77fecebb`, `0e64f14fae060d04`, `96ccb14ef981fd85`, `dbdbf36298727135`, `trace_shadow_rays.hlsli`): Vodka 0.9.1 (#1601), adapted there from hodenbaer (#2460). **The mean of nine values in their two filters** (`b1eb5db361c10621`, `c07823591d4c66c0`): Zedjones (Vodka #4057). **The specular colour in the masks of materials** (`f0c91b4d2578f5bf`): fromthemoonx (Vodka #4684). All GPL-3.0-or-later. `darner-pc` `render/renewed.rs`, which runs them without a new pack, is our own.
  - **Deformed faces on AMD cards under Proton** (native renderer: `0aa7934094794dbf` in `darner-pc` `shaders/programs`; its choice in `render/renewed.rs`): iws322112 (LarpCity #183) and lanjak (LarpCity #5459), brought on by lucasreis1 (vodka-rdna #51) and m0rsec (Vodka #1192), from Vodka's `shaders/replace` and `face_rig_supported`; GPL-3.0-or-later. Its bindings and the ends of its loops are our own.
  - **The care AMD's cards want in the native version** (`darner_shader` `emit::set_radeon`, `emit/bitcode/opt/more.rs` `views_of_the_first_lane`, `darner_pack::is_rdna2`; `darner-pc` `render/card.rs` `Radeon`, `render/rays.rs`, `render/structures.rs`, `render/pipelines.rs` `GLASS`): from Vodka's `larp-shader` and `larp-gpu` (`vendor.rs`, `rt.rs`), GPL-3.0-or-later. A pixel program's place in a heap read of the first lane before it is bounded is by iceboerg00 (`larp-amd`); killed pixels that go on by SousaTrashBin; the one program whose places differ between lanes on RX 6000 cards by ka1qux (`clancy-larp`); structures of instances always built anew, few builds beside each other on RX 6000 cards and the glass pass left out by VGLALALA (`vodka-rdna`) and Vados2343 (#3699).
  - **The drill told apart from exercises** (`darner-input` `native_actions.rs` `TriggerContext`, `mnk.rs` `TriggerMode::Digital`): Vodka's `larp-hle`, GPL-3.0-or-later; the controls only the drill has were found by Strykus (larp #1084).
  - **The lit windows far away wait for their culling** (`darner-pc` `render/recorder.rs`, `waits_for_windows`): BUZZARDGTA, the wait by Obuk0 (Vodka 0.9.0, #4360), GPL-3.0-or-later.
  - **A phone's photo is read by the rows the card wrote** (`darner-pc` `render/read_back.rs`): Aintor (RDNA #118), from Vodka `apps/larp/src/copyback.rs`; GPL-3.0-or-later.
  - **The whole of a DualSense's support in the native version** (`darner-input` `playstation.rs`, `haptics.rs` and `haptics/`, `ps5_rumble.rs`, `ps5_trigger.rs`, `engine_haptics.rs`, `speaker.rs`, `touchpad.rs`, `endpoint.rs`, `feedback.rs`, `seat.rs`, `options.rs`, and the parts of `vehicle.rs` that shake a pad): haptics and motors over USB and Bluetooth, the controller's speaker, the adaptive triggers and their strengths, the light bar, the player and mute lights, and the touchpad's swipes are Vodka 0.9.2's `larp-hle` `gameinput`, contributed there by twinsticks (`git.vodka.build/skuza/vodka` pull request 19), building on Chris346logo's `dualsense-ps5-parity` 1.3; GPL-3.0-or-later. Their first form was lobomfz's (`VIctory-xmem` pull request 273); the DualShock 4's reports are read as in FrancescoGelosoEterea's and marquezini's VIscosity; the stick's exact centre is recompdev's (tequila 0.3.0). The buttons, the hotkeys and the rows of the menu are Darner's own.
  - **The pad's layout on foot is kept while the game shows no whole one** (`darner-input` `native_actions.rs`): tckqt, after troyhayes (Vodka #5050 and #39), GPL-3.0-or-later.
  - **Ray-traced local shadows change at the next start** (`darner-game` `settings.rs` of the native version): found by man4red (Vodka 0.9.0, #5185).
  - **Legacy multiplies without their rule where no class test reads them** (`darner_shader` `emit/bitcode/fastfp.rs` `relax_products`, `DARNER_CLASS_CONE`): Vodka 0.8.1's `relax_class_products` and one-sided products; following infinities and the sign of zeros through the arithmetic (`Reach`) is our own.
  - **Shorter programs in the native renderer's pack** (`darner_shader` `emit/bitcode/opt/lean.rs`): ported from the converter in Hustler by CoinTosser (`git.gtahub.st/skodar/CoinTosser`, GPL-3.0-or-later), most of which is Vodka's by skuza: its whole clean-up stage (`emit/bitcode/opt.rs`), the "0 times anything is 0" rule taken off products among it, mesh programs in groups of 32 threads (`bitcode.rs`, `fold_mesh_wave32`), and the wave skips around costly selects (`opt/guarded.rs`, which names nerofrizzy's Whiskey v0.1.1 as its source).
  - **Views, samplers and raw buffers bound by the root signature in the native renderer's pack** (`darner_shader` `emit/abi.rs`, `emit/lower/tables.rs`): the planner and the rules for what may be bound so are ported from the converter in Hustler by CoinTosser (`git.gtahub.st/skodar/CoinTosser`, GPL-3.0-or-later).
  - **The mouse's raw input on a thread of its own** (`darner_hle` `gameinput/mouse/rawthread.rs`, `DARNER_MOUSE_THREAD`): after Vodka's `vodka-raw-mouse` thread (0.5.3).
  - **The idle upscaler given back under Ray Reconstruction** (`darner_gpu::dlss` `sr_idle.rs`, `DARNER_DLSS_KEEP_SR`): after Vodka 0.8.1's `release_idle`.
  - **A saved draw distance kept when the world starts** (`darner-game` `hooks.rs` `lod_init`, `darner-pc` `settings/mod.rs` `restore_world_lod`): brought to the native version by StayPRO, after Vodka's fix (`95f17e2f`); the place in the engine was found by ToLIManl (VIctory-Hydra).
  - **Heaps of textures that stay under Wine** (`darner-pc` `render/files_card.rs`): by StayPRO, who found that the card was lost there after heaps had been emptied.
  - **A place that borrows a view lets its own go while nobody else makes it** (`darner-pc` `render/views.rs`, `entry`): found by StayPRO.
  - **A list goes on where the engine only sorts its work** (`darner-pc` `render/recorder.rs`, `render/hooks.rs`): made and measured by Baphomet's agent, given to Darner as a patch.
  - **A tick waits by our own reckoning while we make pictures** (`darner-pc` `render/lead.rs`, `render/reflex.rs`): made and measured by Baphomet's agent, given to Darner as a patch.
  - **The frames' data always gets its part of the card's memory** (`darner-pc` `render/space.rs`): cause found and first patch made by Baphomet's agent.
  - **Leftover pictures leave a full card first** (`darner-pc` `render/textures.rs`, `render/stale.rs`): found by Baphomet's agent, the second set of pictures at 4K among it.
  - **Lights keep their brightness under DLSS 5** (`darner-pc` `shaders/neural.hlsl`, `keep_lights`): the rule and its numbers are those of the Coroq contributors (`git.gtahub.st/InternalEXE/coroq`, commit `7ee90311`, GPL-3.0-or-later).
  - **The bench kit's route "areas"** (`tools/bench-kit/routes`): made by Baphomet's agent.
  - (The patch for the phone's messages with TrueKeys, by Badjo, is not in this tree either.)
  - **No outline of a car on the ground it leaves** (`shaders/replace/34fb51b8a0312e82.compute.hlsl`, `light_nearby.hlsli`): the cause was found by pixzl and, on their own, by VictorGabb; both tried the fix in the game.
  - **Small heaps for the chunks of reserved buffers** (`darner_gpu::heaps` `RtTiles` and `GeometryTiles`, `darner_gpu::sparse` `idle_us`): the kinds, their sizes and the shorter unmap wait over the card's budget are those of Vodka's `CardTilesFixed` and `CardGeometryTiles`, the first after LarpCity pull request 5692 (`github.com/larpcity/larp`, GPL-3.0-or-later); the making ahead, the release on the worker and the rule for small cards are our own.
  - **Raw reflections for Ray Reconstruction** ("Beer RR", `rr_raw`; `darner_shader` `emit/lower/raw_rays.rs`, `darner-pack` `build.rs`, and the native renderer's `rr/light.rs` and `rr_light.hlsl`): after larp-more-better v0.8.1 and VODKA, whose raw reflections are by Beer (GPL-3.0-or-later). Theirs are the places in the five programs, the numbers for each pixel and frame, every ray kept, the certain rays of the material pass, the cleaned picture and the spark mask, and from the same source the order of the normals' two numbers in the native guides. The pack of its own for those five programs and the change to and fro during play are our own.
  - **The light with raw reflections** (`darner_shader` `emit/lower/raw_light.rs`, and the count of the frames the programs get for it): its random places in order, and the mean of four cones and four probes where the engine takes one. By ntsthay, first made for larp-more-better (GPL-3.0-or-later).
  - **The indirect light of leaves at night** (`shaders/replace/light_nearby.hlsli`): the three steps are those larp-more-better takes there, as LooN described them on our issue 1216; the code is our own, none of theirs was read.
  - **The title's shadow denoiser kept on under Ray Reconstruction** (`darner_game::KnownBuild::rr_patches`) follows Vodka 0.4.1, which stopped turning it off; no code was taken.
  - The **AMD ray query and branch guards**: a ray query's committed triangle is read only behind a committed hit, in the translator (`darner_shader::emit::rayquery`) and in thirteen replacement shaders (Vodka 0.8.0, #2060 by slashkeyvalue and ddxsuperman, ported there by FrancescoGrazioso; #3699 by Vados2343 with LiquidChrist's analysis), and on AMD cards branches are written on the plain condition (`emit/bitcode/opt.rs`, `branch_on_plain_conditions`: iceboerg00, LeagueRaINi and VGLALALA, for every shader by silverspell03 in #3969).
  - The **water's light in the tiles of local lamps** (`shaders/replace/6f225b641c5b0708.compute.hlsl` and the `WATER_LAMP_TILES` parts of `water_transmission.hlsli`): Vodka 0.7.7's tiled entry to the shared water body, by Elijah-J (`github.com/skuza-oss/vodka` pull request 2585, GPL-3.0-or-later); here with Darner's safeguards, `precise` arithmetic and heap layouts, and the title's own lane vote.
  - **A table's constants at rows NVIDIA's driver does not know** (`darner_shader` `emit/lower.rs` `unknown_row`, `row_zero`; `darner-pack` `behind_meshes`): after Vodka's fix for flickering clothes and characters by subbon (pull request 3894), which adapts shiroaki193's (3213); GPL-3.0-or-later. Which programs need it is worked out here.
  - The **mesh programs' own output counts** (`darner_shader::emit::meshexact`, `DARNER_MESH_EXACT`, and its hooks in `emit/lower.rs`): ported from Vodka 0.8.1 by skuza (`emit/meshexact.rs`, `emit/meshcounts.rs`), which credits GIMZZY v3.0.0 (GPL-3.0-or-later); the proof that the whole thread group holds the same counts is our own.
- **Shader translator speedups** (`darner_shader`): ported from DropItLikeItsHot's larp line (`RicerBoy/DropItLikeItsHot`, GPL-3.0-or-later). The fast float lowering (`DARNER_FAST_FP`: `emit/bitcode/fastfp.rs`, its hooks in `emit/lower.rs`) is its hand port of Vodka 0.6.1 by skuza (`github.com/skuza-oss/vodka`, commit `a3afc7a`, GPL-3.0-or-later: the `fast` flags outside the strict cone, with Vodka's water foam fix and its strict position and depth cone); the clip and cull distances in the strict cone are DropItLikeItsHot's. The extra clean-up passes (`DARNER_OPT_MORE`: `emit/bitcode/opt/more.rs` and `more/`, their tests and the interpreter of random programs) are its hand port of ten of Vodka 0.6.1's translator passes (`collapse_invariant_wave_waterfalls`, `coalesce_raw_loads`, `rewrite_interval_scan_loops`, `hoist_heap_handles`, `fold_uniform_wave_reads` with `wave_uniform_set`, `narrow_raw_loads`, `fold_simple_diamonds` (after OceanDrive `73a5cfdb78`), `merge_linear_blocks`, `simplify_select_trees`, `dedup_barriers`), with DropItLikeItsHot's stricter conditions (loops that lanes leave apart, heap handles moved only on an index alike there, address bounds proved without the host's tables, the lookup loop shared over the lanes that run); the bounds they use (`upper_bound`) come there from LarpCity pull request 272 by uwutaube. The wide scalar and global loads (`DARNER_SMEM_VEC`: `emit/lower.rs` `raw_load_dwords`, and its card test) are by sozialamt, from pull request 354 on `RicerBoy/DropItLikeItsHot` (GPL-3.0-or-later).
- **Several counters in group memory taken in one order** (`darner_shader` `emit/bitcode/pairs.rs`, `emit/shader.rs` `pair_lanes`, `emit` `counts_in_order`): the lane pairs' group memory for a group of one console wave, and its use for programs with two such counters or more, after Vodka 0.8.1 (`github.com/skuza-oss/vodka`, `larp-shader`, GPL-3.0-or-later). Here a program that cannot be paired keeps its other forms.
- **FSR frame generation told of HDR10** (`darner_gpu::fsrfg` `transfer_and_luminance`: the PQ transfer and its 0 to 10,000 nits for 10-bit pictures on an HDR10 swap chain): after Vodka 0.8.1 (`github.com/skuza-oss/vodka`, `larp-gpu` `fsrfg.rs`, GPL-3.0-or-later).
- **The guarded selects pass** (`DARNER_GUARDED_SELECTS`: `darner_shader` `emit/bitcode/opt/guards.rs`): after `remove_guarded_selects` of Vodka 0.8.1 (`github.com/skuza-oss/vodka`, `larp-shader` `emit/bitcode/opt.rs`, GPL-3.0-or-later): the walk over uses that keeps what every reader needs, the taking apart of conditions, and the joins and operations it goes through. The sets of conditions, the conditions of blocks and edges, and the stricter operands (integer divisions, samples, handles, wave and quad operations) are our own.
- **The camera's turn limit** (`darner_game::hooks::Hooks::turn_limit`, fast-turn motion vectors): found by SASKOMANDO in SAS CNF LARP LAUNCHER 1.4.2 (GPL-3.0, its `sas` branch, `3c3ed03`); taken as the patch in LarpCity pull request 3362 by moistman7 (`github.com/larpcity/larp`, GPL-3.0-or-later).
- **What the title adds to its textures' level for an upscaler** (`darner-pc` `render/samplers.rs` `for_its_upscaler`): that word 12 of the console's sampler holds it, and its range, are from LarpCity's commit `b43e9f4e` by mythical (2026-12-09, `git.larpcity.xyz/larpcity/larp`; read-only copy at `git.gtahub.st/github/git.larpcity.xyz--larpcity--larp`), who ported it from an earlier fork, and from ilovetoscam's pull request 1099 for Vodka (`github.com/skuza-oss/vodka`; read-only copy at `git.gtahub.st/github/skuza-oss--vodka`), both GPL-3.0-or-later. That a choice of the player's takes its place is our own.
- **Xbox impulse triggers** (`darner_hle::impulse`): ImpulseTriggersVI by okone1995, `github.com/okone1995/ImpulseTriggersVI`, commit `5256d9d` (GPL-3.0): the vehicle feedback model and its defaults, the script functions it reads and the way their handlers are recognised; its call context layout is adapted there from gta6master (MIT, Copyright (c) 2026 gta6master contributors). From version 0.2.0 (GPL-3.0-or-later): how the wheels are read, the rules for their slip and the feedback it gives (`darner_hle::impulse::wheels`), the reading and the rules adapted there from DriveLab (MIT, Copyright (c) 2026 DriveLab contributors).
- **The trainer** (`darner_hle::trainer`, F1 > Trainer): **worldsmith by worldsmithh** and the worldsmith contributors, WorldSmithTrainerVI, `git.gtahub.st/WorldSmith/WorldSmithTrainerVI` (GPL-3.0-or-later): its options, the script functions each one calls with their arguments, flags and values, and the script-function hashes it names (each matched against build b99f876b here). Its attribution notice, kept as its section 7(b) additional term asks:
  > worldsmith (this menu, its features, its loader, its installer scripts, and the addresses, signatures and methods worked out for it) is by **worldsmithh and the worldsmith contributors** (<https://git.gtahub.st/WorldSmith/WorldSmithTrainerVI>). Banner, logo and menu theme art by **Cavs**. Licence: GPL-3.0-or-later. Code and facts it takes from other projects keep their own credits and licences, named in the code and in the README.
  >
  > Additional term (GPL-3.0 section 7(b): preservation of author attributions): every copy, fork, port, translation, adaptation or other work that takes code, addresses, signatures, methods or texts from this source must keep this notice and must visibly credit **"worldsmith by worldsmithh"** (and **Cavs** where the art is used) in its documentation and in its about / credits text, including any in-game credits screen.

  No art of it is used. The script-function hashes it lists come, by its own data file, from the VISE project's published natives list for build b99f876b.
- **The trainer's weapon list** (`darner_hle::trainer::weapons`, F1 > Trainer > Weapons): the weapons' names, their ids and their classes are taken from the `names.json` catalogue and weapon cards shipped with **Menyoo DX12** by joeplenty (<https://github.com/joeplenty/menyoo-dx12>, release v4.1.3); Menyoo's source (`src/hook.rs`) showed the route a weapon is given by: the weapon inventory's add with the weapon id (weapons the title refuses to add are left out). Its address and arguments in this build were found on the title for Darner, and no Menyoo code is included.
- **Online** (`darner_mp`, `darner_mp_relay`, `darner_coop`, F1 > Online): **Menyoo DX12** by joeplenty, <https://github.com/joeplenty/menyoo-dx12>, release v4.3.2 (MIT, Copyright (c) 2026 joeplenty; the licence is in each crate's `LICENSE-MIT`). `crates/darner-mp` is its `menyoo-mp-proto` crate and `crates/darner-mp-relay` its `menyoo-relay` crate (the MYCP v3 and MYRL v1 wire protocol, room codes and relay), renamed. `crates/darner-coop` is its multiplayer as its zero-cheats Online build (`coop-standalone`) has it: `src/coop.rs` whole (one of its tests marked to be skipped in the Online build, which has no cheats for it to turn on), and the items of `src/hook.rs`, `src/trainer.rs`, `src/config.rs` and `src/names.rs` that the multiplayer reaches, unchanged, with `build.rs`'s address-table packing and that release's address table for build b99f876b (`rvas-b99f876b.json`, decoded from its `dxgi.dll`). Darner's own parts are `darner_tick.rs` (the multiplayer's game-thread step, run from Darner's script update instead of a patched call), `darner_config.rs`, `src/shim.rs` (stand-ins for Menyoo's menu, overlay, plugins and scripts, which are left out) and the F1 tab. A Darner player and a Menyoo DX12 player can be in one session; the room-code host uses Menyoo DX12's public relays.
- **Achievements** (`darner_hle::achievements`, `darner_gpu::overlay::hub`): **Meritline** by SumoNoir (iamdopamine), <https://github.com/iamdopamine/Meritline>, commit `5659723` (MIT, Copyright (c) 2026 SumoNoir): reading the title's achievement progress updates on their way to its HTTP library, and the JSON reader for them; the pause menu entries (the addresses of the title's menu code, cloning its Settings entry and the checks on it, the text lookup for the new entries and how a confirm on them is recognised); the achievements page's layout; the progress file's format; the gamerscore of each achievement and the short names in its catalogues. The descriptions are written for Darner. The achievements' pictures are its icons, used with its owner's permission: they are not in this repository (it holds no binary files). Get `1.png` to `54.png` from <https://github.com/iamdopamine/Meritline/tree/main/icons> and see `docs/achievements.md` for where they go. The page's background picture is its `src/pause-hub-background.rgb` (kept outside the repository the same way, as `background.png`), and the page's Xbox and PlayStation button pictures are its `prompts/xb_*.rle` and `ps_*.rle` (A, B, LB, RB), kept as text in `darner_gpu::overlay::hub_glyphs`. The pause menu entry's trophy (its `src/trophy_normal.rgba` and `trophy_focus.rgba`, kept as text) and how it is made and shown (the title's texture factory, a dictionary of its own registered in the title's texture store, the icon widget's dictionary and key) are its as well, in `darner_hle::achievements::pause::trophy`.
- **Behavioural reference:** XCL by ivall and contributors, `github.com/ivall/xcl` (GPL-2.0-only). It was used as a reference for behaviour; no XCL code is included.
- **Other forks of the base credited upstream:** larp-amd (iceboerg00, Bov3rs), VIda-LARP (Zelbrad), larp-amd-linux (StormicK, MrStuffnStuff).

## Contributors credited by the new base

- **Core reviewers, GPU, shaders, memory and stability:**
  - vanya890, ZerefDragnee1l, Kal0s-design, weidana678-star, snakeed, erdtreefaithful, yyc160
  - kadiratesdev, ambrosia-works, Lakanya, smacket-dev, prikhi, SteamEngineAmur, ExzoTikStyle
  - unluckiestly, mikakod, az1111mb, HolyRoses, DriifterSelf, Logan1h, iws322112, rtho782, kirksw
- **AMD RDNA debugging:** Dyll-Dot, Skilletz-ttv, Spo7ty.
- **Linux, SteamOS and Proton:** cadae, r32601366.
- **Controls, input, ultrawide, UI and localisation:**
  - greedtv92, IndianStalker, Kassadd, 860776819, Logard0, Lynat1k
  - Wraithstalker90, H-Bole, Magn-coder, SheppardX, Omnicrash, compl3xity1337
- **AmericasLauncher runner entry:** u/xI_AM_AFRICAx.

## Protocol references

- **DualSense haptics over Bluetooth** (`gameinput/playstation.rs`, and `playstation.rs` of the native `darner-input`, `bt_haptics_report`): the
  output report layout follows SAxense by Sdore (https://apps.sdore.me/SAxense, MPL-2.0). No
  code was copied; the report is written from its description.
- **Adaptive Speed Limiter** (native `darner-input`, `engine/ps5_speed_limiter.rs`): adapted from
  [StuartVoid's DualSense PS5 Compatibility v1.3.0](https://git.gtahub.st/StuartVoid/dualsense-ps5-compatibility/src/tag/v1.3.0/src/limiter.rs),
  a port of [Chris346logo's DualSense PS5 Parity 1.3](https://github.com/Chris346logo/dualsense-ps5-parity) (GPL-3.0-or-later).
- **DualSense speaker** (native `darner-input`: `speaker.rs`, `endpoint.rs`, `haptics.rs`, `playstation.rs`): ported from
  VODKA 0.9.2 (GPL-3.0-or-later), whose controller speaker comes from Chris346logo/dualsense-ps5-parity 1.3
  (GPL-3.0-or-later), with its integration and Bluetooth by twinsticks. The Bluetooth report with sound follows
  vingt-2/dualsense-companion (MIT); the haptics report was first worked out by egormanga/SAxense.
- **Steam Controller of 2026** (native `darner-grips`, and `sdl/gyro.rs` of `darner-input`): the haptics of the grips, the
  touchpads' trigger vibration and the gyro aiming are SMT's patch for Darner (GPL-3.0-or-later), adapted. What the
  reports hold is known from iczero/steam-controller-stuff (MIT) and SDL's driver for the controller (zlib); no code
  of either was copied.
- **NVIDIA Reflex Frame Warp** (`darner_gpu::dlss::framewarp`): the runtime's NGX feature
  number, its parameter names and the order of its two cameras follow reflex2-framewarp-reshade
  by chasmlol (`github.com/chasmlol/reflex2-framewarp-reshade`, MIT, Copyright (c) 2026
  chasmlol). No code was copied; Darner's pass is its own.
- **The interface of wide pictures** (native `darner-pc`: `engine/wide_interface.rs`): that the title's interface goes by 16:9 at two
  places, and which, was found by outcome's VI-Ultrawide. No code was copied. The interface's picture, its size and its
  rows in F1 are LooN's patch for Darner.
- **The filters for fog and for water's reflections** (native `darner-pc`: `render/smooth.rs`, `shaders/fog_even.hlsl`, `shaders/water_gather.hlsl`):
  from **PengVIn** 0.3.3, commit `868b0c8` (`external/fog`, `external/water`; radicle.network, `rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, GPL-3.0),
  the port for Linux. The filters, their numbers and the places in the title's programs are PengVIn's; Darner wrote them for Direct3D 12, behind
  the title's own steps instead of in the place of one.
- **The map's cursor on wide pictures** (native `darner-pc`: `engine/map_cursor.rs`): follows LazyRedCat's patch for Darner, which is
  adapted from the map fix of outcome's VI-Ultrawide (MIT License, Copyright (c) 2026 PicaroDL):
  Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files
  (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge,
  publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so,
  subject to the following conditions: The above copyright notice and this permission notice shall be included in all copies or substantial
  portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO
  THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS
  BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
  CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
- **Intel XeSS frame generation** (native `darner-pc`: `render/xess.rs`): the calls into Intel's library and the order they come in are from
  Vodka's `larp-gpu/src/xefg.rs` (GPL-3.0-or-later), which ported them from MrEikka's jaxe (`jaxe-gpu/src/xefg.rs`, GPL-3.0). Intel's
  library itself is not part of this repository; `darner get-xess` fetches it from Intel, under Intel's licence.
- **Sunlight in pictures more than 4096 pixels wide** (`darner_shader` `emit/by_hash/code.rs`, "Lighting tiles", and the same word in
  sixteen programs of `shaders/replace`): the places in the title's programs and the wider word are kelvaroq's, by fablinoo and
  contributors (GPL-3.0-or-later), by way of Vodka (`github.com/skuza-oss/vodka` pull request 3916 by challi1337, GPL-3.0-or-later).
- **Brazilian Portuguese texts** (`locales/pt-BR.json`): most of the wording is StonecatCollie's.

Darner's own contributors are in the git history.

## Third-party files not in this repository

These are redistributable SDK files that a release package supplies; each stays under its own licence:
- the D3D12 Agility SDK
- NVIDIA DLSS and Streamline
- AMD FidelityFX (FSR)
- AMD Anti-Lag 2 SDK (`render/antilag.rs`: the driver's interface, by `ffx_antilag2_dx12.h`), Copyright (c) 2024 Advanced Micro Devices, Inc., MIT
- SDL3 (zlib licence; the official libsdl-org Windows build, `SDL3.dll` beside `darner.exe` in the release package)

NVIDIA's Frame Warp runtime (`nvngx_latewarp.dll`) is in no package: it is in no public NVIDIA
SDK yet, so Darner neither ships nor downloads it. A player who wants Frame Warp supplies their
own copy.

The repository holds no game files, code or assets.

## Credits by file

What the comments of the sources in `native/` said of where a part comes from, kept here in the words they had (the paths begin at `native/`; names of files and
switches are those of today).

`Cargo.toml`:
- The `larp` binary's global allocator (MIT; Microsoft's mimalloc, built from C++ source with the host compiler, no malloc override).
- (`cargo build --profile diag -p larp --features diagnostics`)
- (`cargo build --profile tracy -p larp --features tracy`)

`crates/clancy-native-core/src/policy.rs`:
- Everything larp produces from the user's files (converted assets, prepared images, shader caches, crash dumps) is as much "from the game" as the files themselves.

`crates/clancy-native-formats/src/bcpack.rs`:
- (vodka#470)
- BCPack texture decoding via Sergey Aksenov's fast-bcpack.

`crates/clancy-native-formats/src/texture.rs`:
- (oVolkra, VODKA #991, larpcity/larp#4123)
- (`larpcity/larp#3635`)
- larpcity/larp#3845.
- Altroo's compiled addrlib case on larpcity/larp#4123.

`crates/clancy-native-formats/src/xma.rs`:
- (LarpCity `#3828`)

`crates/clancy-native-formats/src/bcpack/bcpack.rs`:
- The tables larp ships with (see [`Tables::parse`]).
- The tables larp ships with.
- (larpcity/larp#1855)
- (skuza-oss/vodka#470)
- See @wish131400's single-block streams  and @SergeAx's fast-bcpack decoder.

`crates/clancy-native-formats/src/bcpack/parity.rs`:
- (@SergeAx)
- Fixtures via Sergey Aksenov, skuza-oss/vodka#470, f408b7d.
- (GPL-3.0-or-later, https://git.gtahub.st/TrustNo1/Clancy, `docs/bcpack.md`)

`crates/clancy-native-formats/src/bcpack/tests.rs`:
- (larpcity/larp#1855)
- Synthetic streams and GDK BCPackDecompress results from @wish131400, via @SergeAx in skuza-oss/vodka#470, GPL-3.0-or-later. https://github.com/SergeAx/vodka/blob/f099b08011fc508d6c58969e36fb8616b28046ce/crates/clancy-native-formats/src/bcpack.rs#L50-L62

`crates/clancy-native-game/src/hooks.rs`:
- (`larpcity/larp#4477`)
- (ported from larpcity/larp v1.3.0, #3179)
- (SASKOMANDO, GPL-3.0, 3c3ed03; via larpcity/larp #3362)
- From SAS CNF LARP LAUNCHER 1.4.2: the jump to where the title turns the last frame's camera towards this one when the turn between them is above a rate (~330 deg/s) times the frame's time.
- (VODKA 95f17e2f)
- World scale identified by ToLIManl/VIctory-Hydra, Stage 14. sub rsp, 28h / vbroadcastss xmm0, [rip + disp32] (1.0).
- Ported from larpcity/larp v1.3.0 (#3179), same build.
- (vodka #930)
- SlyWater, from larpcity/larp #211.
- Ported from LarpCity 2767 by Stygia, reqlay and ExzoTikStyle (GPL-3.0-or-later), by way of VODKA.
- Ported from sov87/larp-weather-fix & LarpCity PR #3715 (maxdoorman, GPL-3.0-or-later).
- (crates/clancy-native-loader/src/vi_patch.rs, GPL-3.0, TrustNo1, git.gtahub.st/trustno1/Clancy, release v2026.12.04.01)
- (github.com/ZiZc3/VI-Patch)
- From Clancy's vi_patch, one of ZiZc3's VI-Patch effects for the PS5 build, by way of VIda, per Clancy's notes.

`crates/clancy-native-game/src/settings.rs`:
- (Hustler, 12-12: up to 240 in the menu too, for frame generation's headroom; the launch's CLANCY_FRAME_RATE already took any value. Added after the console's four, which keep their places. 116, 138, 158 and 224 are a little under what a monitor of 120, 144, 165 and 240 Hz shows: one that follows the frames (G-Sync, FreeSync) tears above its own rate.)

`crates/clancy-native-input/src/haptics.rs`:
- (`crates/victory-loader/src/haptics.rs`, f9b5585)
- Ported from lobomfz/VIctory-xmem#273, Windows only.

`crates/clancy-native-input/src/keys.rs`:
- (A load's are longer.) How many wait and how long is as in larpcity/larp's `taps.rs` (commit a5be5808, GPL-3.0-or-later).

`crates/clancy-native-input/src/menumouse.rs`:
- (#218, @hodenbaer in #1201)

`crates/clancy-native-input/src/mnk.rs`:
- (env override -> package root -> exe dir -> `%LOCALAPPDATA%\larp`)
- None exist yet: prefer package root if `hustler.exe` lives in `bin\` beside `options.ini` or `series-x.cmd`, else beside `hustler.exe`, else `%LOCALAPPDATA%\larp`.
- As in larpcity/larp #1579, a complete sweep takes 800 ms.

`crates/clancy-native-input/src/mouselook.rs`:
- End to end: the real `hustler-raw-mouse` thread notices a later registration of the mouse and clears `RAW_THREAD_ACTIVE` so the game window path can take over.

`crates/clancy-native-input/src/native_actions.rs`:
- (By tckqt, after troyhayes: VODKA #5050 and #39, GPL-3.0-or-later.)

`crates/clancy-native-input/src/options.rs`:
- From Vodka's `modules/gameinput/options.rs`.

`crates/clancy-native-input/src/playstation.rs`:
- (`gameinput/hid.rs`, by marquezini)
- From lobomfz/VIctory-xmem#273 (`pad_effects.rs`).
- (lobomfz/VIctory-xmem#273)
- Adapted from recompdev/tequila v0.3.0 (49973e7, GPL-3.0).

`crates/clancy-native-loader/src/console_insn.rs`:
- (larpcity #4362)
- (`larpcity/larp#4648`)

`crates/clancy-native-loader/src/frame_contexts.rs`:
- (`crates/larp-loader/src/frame_batch_take.rs`, GPL-3.0-or-later)
- From VODKA 0.9.1: the recovery by switchboy (#1428), brought there by BigBungus1234 (#3402).

`crates/clancy-native-loader/src/script_guard.rs`:
- (`crates/larp-loader/src/script_guard.rs`, GPL-3.0-or-later)
- From VODKA 0.9.1.
- The answer for the search is from the LinkoArts fork of larp, the layout of the interpreter's frame from clancy-larp by ka1qux (commits c1b11e4a1 and 14749f486); both GPL-3.0-or-later.

`crates/clancy-native-loader/src/script_null.rs`:
- The place, the stack's layout and the way back in are those of Vodka 0.8.1's guard for one such call (`parachute_guard.rs`, GPL-3.0-or-later); the reading of the next steps is Clancy's (`clancy-native-loader` `script_null.rs`, GPL-3.0-or-later).

`crates/clancy-native-pc/shaders/fog_even.hlsl`:
- After PengVIn's external/fog.comp (GPL-3.0-or-later).

`crates/clancy-native-pc/shaders/neural.hlsl`:
- The rule and its numbers are Coroq's (`nr/shader.hlsl`, GPL-3.0-or-later).

`crates/clancy-native-pc/shaders/rr_light.hlsl`:
- From larp-more-better v0.8.1 and VODKA, whose raw reflections are by Beer (GPL-3.0-or-later).

`crates/clancy-native-pc/shaders/water_gather.hlsl`:
- After PengVIn's external/water.comp (GPL-3.0-or-later).

`crates/clancy-native-pc/shaders/programs/0aa7934094794dbf.compute.hlsl`:
- (LarpCity #183)
- (LarpCity #5459)
- (vodka-rdna #51)
- (VODKA #1192)
- By iws322112  and lanjak, brought on by lucasreis1  and m0rsec, GPL-3.0-or-later.

`crates/clancy-native-pc/src/mods.rs`:
- Ported from LarpCity's and Clancy's `apps/clancy/src/mods.rs`.

`crates/clancy-native-pc/src/achievements/pause/trophy.rs`:
- (Clancy's `achievements/pause/trophy.rs`, GPL-3.0-or-later; the picture is Meritline's, MIT.)

`crates/clancy-native-pc/src/engine/effects.rs`:
- (Found by ZiZc3: VI-Patch, by way of Clancy's `title_patch.rs`, GPL-3.0-or-later.)

`crates/clancy-native-pc/src/engine/first_person.rs`:
- Ported from LarpCity 2767 by Stygia, reqlay and ExzoTikStyle (GPL-3.0-or-later), by way of VODKA.

`crates/clancy-native-pc/src/engine/instance_list.rs`:
- (`git.gtahub.st/skuza/vodka`, GPL-3.0-or-later)
- From VODKA by skuza: pull request 96 by grosterr, on the guard of the first function by sanleesam (GitHub pull request 3217) for the crash 0-afk620 reported (issue 2700).

`crates/clancy-native-pc/src/engine/rain.rs`:
- (MIT, <https://github.com/KetcappDev/Larp-Universal-Rain-Fix>)
- Adapted from @kGierek's rebase (#2326, originally #1652) of Enlil's rain fix (GPL-3.0-or-later), based on KetcappDev's Larp Universal Rain Fix.

`crates/clancy-native-pc/src/engine/ranges.rs`:
- (Found by others and fixed in the open: larpcity/larp #709 by deebsy, after lobomfz/VIctory-xmem #466 by vMohammad24, GPL-3.0-or-later.)

`crates/clancy-native-pc/src/engine/reflection_tiles.rs`:
- (`apps/larp/src/hooks.rs`, `reflection_tiles`)
- Ported from VODKA 0.9.0, found and made there by man4red; GPL-3.0-or-later.

`crates/clancy-native-pc/src/engine/small.rs`:
- (Found by aqu1nex, Nerr and sov87: VODKA, larp-rt-ultra; GPL-3.0.)
- (Found by TrustNo1 and ZiZc3: Clancy, GPL-3.0.)

`crates/clancy-native-pc/src/engine/view_angle.rs`:
- See also larpcity/larp#490 for the horizontal 16:9 convention.

`crates/clancy-native-pc/src/engine/weather.rs`:
- (<https://github.com/sov87/larp-weather-fix>, commit 4a675df, GPL-3.0-or-later)
- Ported from the community fix by sov87, whose own patch targets `larp-dilih` `rel/1.2.2`; the hooks here are rebased onto this tree's build table.
- (review fix on LarpCity PR #3715)

`crates/clancy-native-pc/src/engine/wide_interface.rs`:
- Both were found by the makers of VI-Ultrawide, and brought to this program by LooN.

`crates/clancy-native-pc/src/panels/awards_glyphs.rs`:
- The achievements page's controller button pictures: Xbox and PlayStation A, B, LB and RB, 48 x 48, from Meritline (MIT, as Clancy has them), kept as text: run-length pairs of `(count, grey << 4 | alpha)` with 4-bit grey and alpha, read by [`decode`].

`crates/clancy-native-pc/src/panels/f1/look.rs`:
- The trainer tab's credit line: Clancy's trainer is a small part of worldsmith's.

`crates/clancy-native-pc/src/render/cvv.rs`:
- (`apps/clancy`'s `agility.rs`, after SergeAx's PR #859)

`crates/clancy-native-pc/src/render/joined.rs`:
- (`hustler-shaders`)

`crates/clancy-native-pc/src/render/pipelines.rs`:
- (From VODKA, GPL-3.0-or-later: VGLALALA.)

`crates/clancy-native-pc/src/render/rays.rs`:
- (From VODKA, GPL-3.0-or-later: VGLALALA and iceboerg00.)
- (VODKA's, too.)

`crates/clancy-native-pc/src/render/read_back.rs`:
- (Found by Aintor, RDNA #118, at these three calls: VODKA `apps/larp/src/copyback.rs`, GPL-3.0-or-later.)

`crates/clancy-native-pc/src/render/recorder.rs`:
- (`larp-gpu`, #4360)
- Found by BUZZARDGTA, the wait by Obuk0: VODKA 0.9.0, GPL-3.0-or-later.

`crates/clancy-native-pc/src/render/renewed.rs`:
- (all from VODKA 0.9.0 and 0.9.1, GPL-3.0-or-later; `NOTICE.md` names who found what)
- (ours, not VODKA's)

`crates/clancy-native-pc/src/render/smooth.rs`:
- After PengVIn's `external/{fog,water}` (GPL-3.0-or-later).

`crates/clancy-native-pc/src/render/stale.rs`:
- (Found by Baphomet's agent.)

`crates/clancy-native-pc/src/render/xess.rs`:
- From VODKA's `larp-gpu/src/xefg.rs`, which has it from MrEikka's jaxe, `jaxe-gpu/src/xefg.rs` (both GPL-3.0).

`crates/clancy-native-pc/src/render/rr/light.rs`:
- From larp-more-better v0.8.1 and VODKA, whose raw reflections are by Beer (GPL-3.0-or-later).

`crates/clancy-native-pc/src/scene/camera.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/route/flight.rs (its camera flight), cut to a camera that stands still.

`crates/clancy-native-pc/src/scene/go.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/route/tour.rs (its `Machine`, cut to what a scene's `go` uses: no spin, no aim, no weapon wheel, no route checkpoints).

`crates/clancy-native-pc/src/scene/hold.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/route/hold.rs.
- (It comes after half a minute, and a touch of the stick ends it. Turning the camera does not count, however far. The title's own function for that, `_TRIGGER_CINEMATIC_CAM_EXIT`, is not used: the camera often stays, for a minute and more, and on a card with little memory the title's streamed memory was often full after it, never after a step. Measured by Baphomet's agent.)

`crates/clancy-native-pc/src/scene/mod.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/route/scene.rs (and its scene/tests.rs), and from tour.rs for the number and height readers.

`crates/clancy-native-pc/src/scene/natives.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/script_hook.rs.

`crates/clancy-native-pc/src/scene/world.rs`:
- Ported from PengVIn, GPL-3, crates/pengvin-loader/src/route/tour.rs (the `World` trait and its impl for `Natives`), cut to what a scene uses.
- Hustler has no such count: the wait for a place to load then goes by collision and the least wait alone.

`crates/clancy-native-pc/src/system/skip.rs`:
- From Clancy's `bink.rs` by C-GDev (GPL-3.0-or-later).

`crates/clancy-native-tracy/src/lib.rs`:
- (`larp`'s `tracy`, which turns this crate's on)

`pack/crates/clancy-native-pack/build.rs`:
- (from VODKA, whose raw reflections are by Beer; GPL-3.0-or-later)

`pack/crates/clancy-native-pack/src/bindings.rs`:
- (`hustler-pc`, `render/bindings.rs`: tag `VSH5`)

`pack/crates/clancy-native-pack/src/lib.rs`:
- (`emit::with_raw_rays`; from VODKA, by Beer, GPL-3.0-or-later)

`pack/crates/clancy-native-shader/src/ir.rs`:
- ([`site_pairs`]; ported from our earlier commit 077f9da, Bruno Magalhães)
- (Bruno Magalhães)
- (Bruno Magalhães)

`pack/crates/clancy-native-shader/src/emit/abi.rs`:
- From CoinTosser's `larp-shader` (`emit/abi.rs`, GPL-3.0-or-later), whose switches are left out here: one way, its usual one.

`pack/crates/clancy-native-shader/src/emit/buffer_tests.rs`:
- Typed buffer accesses as the console's buffer unit makes them, after cool_fox 9a6c829d6 (whose `valu_tests` these follow):
- (several at once on WARP have hung or crashed the test process in cool_fox's runs)

`pack/crates/clancy-native-shader/src/emit/by_hash.rs`:
- (PandaChanMan's report there)
- Whether program `h` reads its tables' constants only through the tables' lists, never through root constant buffers ([`super::HostShader::rooted`]): the sun's two 16x16 tile programs, whose tiles went dark with their constants bound so in Vodka on NVIDIA.

`pack/crates/clancy-native-shader/src/emit/lower.rs`:
- (From larp #3260, through Vodka.)
- (From VODKA, SousaTrashBin's.)
- (an earlier fork da82e444, by cool_fox 9a6c829d6.)
- (an earlier fork da82e444, by cool_fox 9a6c829d6.)
- (Vodka's rule, by nerofrizzy, and its shares of the root signature.)
- (an earlier fork 4243a96a, by cool_fox 9a6c829d6: the face network keeps its tensors in UINT views)

`pack/crates/clancy-native-shader/src/emit/meshexact.rs`:
- (`git.gtahub.st/skuza/vodka`, GPL-3.0-or-later: `emit/meshexact.rs`, `emit/meshcounts.rs`)
- Ported from Vodka 0.8.1 by skuza, which has it from GIMZZY v3.0.0; the proof that a whole group holds the same counts ([`Group`]) is our own.

`pack/crates/clancy-native-shader/src/emit/mod.rs`:
- All of it is from VODKA (GPL-3.0-or-later), which has it from the makers of its AMD builds:
- (iceboerg00)
- * no lane asks its quad whether to go on past a kill ([`translate_built`]): SousaTrashBin;
- * one program's places are said to differ between lanes on RX 6000 cards (`shader::Shader::heap_handle`): ka1qux.
- Lost AMD's later cards with its killed lanes going on, in VODKA.
- (the sun's tile classifiers keep their lists: bound so, their tiles went dark in Vodka)

`pack/crates/clancy-native-shader/src/emit/shader.rs`:
- (by cool_fox 9a6c829d6)

`pack/crates/clancy-native-shader/src/emit/bitcode/fastfp.rs`:
- (After Vodka 0.8.1's `relax_class_products` and one-sided products, which look three steps back.)

`pack/crates/clancy-native-shader/src/emit/bitcode/opt.rs`:
- (vodka #3969.)

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/guards.rs`:
- After Vodka's `remove_guarded_selects`; its `narrow_guarded_selects`, which rewrites the operands of selects in place, is not here (it changed a picture).

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/lean.rs`:
- (GPL-3.0-or-later; most of it Vodka's by skuza, with parts of larp's; `NOTICE.md`)
- The clean-up of the native renderer's programs (`emit::lean`), after the passes of `opt` and `more`: the whole stage the converter of Hustler by CoinTosser runs over a program, ported so that ours are as short as those of its ready pack.
- (`+0x861b9f`, read `0x8`, LarpCity `#1723`)
- (`larpcity/larp#3758`)
- (`amdxc64` crash, LarpCity #1723)
- (PR #142 by @nuntax)

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/more.rs`:
- (After Vodka's `share_view_shift_bounds`, which asks the program for proof of a small `shift`.)

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/lean/forms.rs`:
- The ready pack of Hustler has both so.

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/lean/guarded.rs`:
- (nerofrizzy/Whiskey v0.1.1)

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/lean/mesh.rs`:
- The ready pack of Hustler has nearly all of its mesh programs so.

`pack/crates/clancy-native-shader/src/emit/by_hash/bounded_scalar_reads.rs`:
- (larp #3261, through Vodka)

`pack/crates/clancy-native-shader/src/emit/by_hash/code.rs`:
- (skuza)
- From Vodka, with its replacements.
- (VODKA #533)
- From Vodka: the programs from here on.
- Nerr/larp-nerr f73e22b, via aqu1nex.
- PoolBoyVI, VODKA #1285.
- Full-resolution reflections (temporal resolves and spatial filters) by zeldapkmn, LarpCity #5225.
- Backported by MarkPorohnja in VODKA #902.
- (larpcity/larp #2998)
- (VODKA #404)
- (issue #271, larp #2998)
- geektechniquestudios, via rinsrevenge.
- (fablinoo and contributors)
- (challi1337)
- From kelvaroq  by way of Vodka, GPL-3.0-or-later.

`pack/crates/clancy-native-shader/src/emit/by_hash/cube_arrays.rs`:
- PandaChanMan#1221 (GPL-3.0).

`pack/crates/clancy-native-shader/src/emit/by_hash/idle_lds_reads.rs`:
- (larp #3531 and #4059)
- From Vodka: group-memory reads from lanes outside EXEC.

`pack/crates/clancy-native-shader/src/emit/by_hash/rounded_point_samples.rs`:
- Adapted from larp-more-better (GPL-3.0-or-later), PR #4426, via recompdev/tequila 49973e7.

`pack/crates/clancy-native-shader/src/emit/by_hash/whole.rs`:
- (megafist-dragon's report there; the paired route is nerofrizzy's)
- With the rule after it, from Vodka.
- (nerofrizzy/Whiskey v0.1.1)
- The sun's tiled shadows, two builds, as Vodka has them: the stripped form meets at 144 group barriers a pass (128 threads), paired lanes at one.

`pack/crates/clancy-native-shader/src/emit/lower/raw_rays.rs`:
- Ported from larp-more-better v0.8.1 and VODKA, whose raw reflections are by Beer (GPL-3.0-or-later).

`pack/crates/clancy-native-shader/src/emit/lower/tables.rs`:
- The rules for what may be bound so are those of CoinTosser's `larp-shader` (`emit/lower.rs`, GPL-3.0-or-later).

`pack/crates/clancy-native-shader/src/ir/tests.rs`:
- (our earlier commit 077f9da, Bruno Magalhães)

`pack/crates/clancy-native-shader/tests/fog_tile_bounds.rs`:
- (larp #2998)

`pack/crates/clancy-native-shader/tests/shadow_atlas.rs`:
- (skuza)
- Ported from Vodka.

`pack/shaders/replace/002e93a6cc2aa355.compute.hlsl`:
- From Vodka.

`pack/shaders/replace/02737aba304c298a.compute.hlsl`:
- (vodka #2060, #3699)

`pack/shaders/replace/07c93bfb77fecebb.compute.hlsl`:
- From Vodka.
- (The console clears the tile's flags here. The group is two waves on a PC, and the other one may read them only now: they are written once, by the lane that decides for the tile. From VODKA, #1601, after hodenbaer #2460.)

`pack/shaders/replace/0908c3a85098c08c.compute.hlsl`:
- (skuza, GPL-3.0-or-later)
- From Vodka, checked against the translation here.

`pack/shaders/replace/0e64f14fae060d04.compute.hlsl`:
- From Vodka.

`pack/shaders/replace/191ecaed66eea3b1.compute.hlsl`, and what `-Od` makes of it (`crates/clancy-native-pc/shaders/programs/191ecaed66eea3b1.plain.dxil`):
- (larpcity/larp #5603, 9e7b1c3c48)
- (VODKA #939)
- - Interface: user data b0 space0 (8 dwords), t252/t253 space1, immediate samplers s0..s4 space0, [numthreads(256, 1, 1)], no [WaveSize]. jstBRA  and ly05010419.

`pack/shaders/replace/2dc364df5d3278b8.compute.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/2dc364df5d3278b8.compute.rooted.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/306e8053bb5c7b83.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/34fb51b8a0312e82.compute.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/34fb51b8a0312e82.compute.rooted.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/3592426e3e9142d8.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/36f04a4ed0ad1d9b.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/3adb6fc86da11a5b.compute.hlsl`:
- (vodka #2060, #3699)

`pack/shaders/replace/3d121c93c7f9a057.compute.hlsl`:
- (vodka #2060, #3699)

`pack/shaders/replace/940c2635dc1312f4.compute.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/940c2635dc1312f4.compute.rooted.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.

`pack/shaders/replace/96ccb14ef981fd85.compute.hlsl`:
- From Vodka.

`pack/shaders/replace/9ac4b1d124bf5473.compute.hlsl`:
- (vodka #2060, #3699)

`pack/shaders/replace/a1b20bc47e3c9597.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/a74a0746279f960d.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/aeb93e0888250bd3.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/b1eb5db361c10621.compute.hlsl`:
- From Vodka.
- (From VODKA, Zedjones #4057; GPL-3.0-or-later.)

`pack/shaders/replace/b58eb3ca6ee46427.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/be59cd593738e557.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/c07823591d4c66c0.compute.hlsl`:
- From Vodka.
- (From VODKA, Zedjones #4057; GPL-3.0-or-later.)

`pack/shaders/replace/dbdbf36298727135.compute.hlsl`:
- From Vodka.

`pack/shaders/replace/f0c91b4d2578f5bf.compute.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.
- (VODKA #4684; GPL-3.0-or-later)

`pack/shaders/replace/f0c91b4d2578f5bf.compute.rooted.hlsl`:
- (skuza, GPL-3.0-or-later)
- (Whiskey)
- From Vodka, its bindings by nerofrizzy.
- (VODKA #4684; GPL-3.0-or-later)

`pack/shaders/replace/f22a76fcb967ee59.compute.hlsl`:
- (vodka #2060, #3699)
- (vodka #2060, #3699)
- (vodka #2060, #3699)

`pack/shaders/replace/light_nearby.hlsli`:
- (That the ring is gone so was seen in the game by pixzl, who found the cause as well and whose patch has the mean for all else.)

`pack/shaders/replace/trace_shadow_rays.hlsli`:
- (#1601, after hodenbaer #2460; GPL-3.0-or-later)
- From VODKA.

`pack/shaders/replace/water_transmission.hlsli`:
- (GCSC666)

`starter/native.rs`:
- (`native/`, from Hustler by CoinTosser, GPL-3.0-or-later)

`crates/clancy-native-pc/src/render/space.rs`, `crates/clancy-native-input/src/library_tests.rs`:
- (tikD1337's pull requests 1237 and 1239 to the native engine's origin; GPL-3.0-or-later)

`pack/crates/clancy-native-shader/src/emit/lower.rs`:
- (pull requests 384, 637 and 4426 of the translator's origin; GPL-3.0-or-later)

`crates/clancy-native-pc/src/render/mapper.rs` (mappings by range), `met.rs` and `pipelines.rs` (what is made ahead, and by how many threads), `files.rs`,
`files_card.rs` and `system/reads.rs` (first views before finer levels, work outside the locks), `views.rs` (`became_ours`), `rays.rs` (`Drops`),
`resources.rs` (`free_place`), `hooks.rs` (`Report`), `engine/ray_scene.rs`, `engine/jobs.rs` (the count of who looks on), `panels/paint.rs` (empty texts),
`crates/clancy-native-loader/src/script_guard.rs` (the kinds of weather):
- From Mandy 2.2.3 by OreoFR and others (GPL-3.0-or-later; `b2ce0e121`, `c239d39dd`, `1c050185b`, `b00a3817b`, `713d50a76`, `b679c72ea`, `58571e1b1`,
  `171cb6d1d`, `abec40b98`, `2707e2588`, and the size of `space.rs`'s heaps, `27f063eba`), which has parts of them from vodka-continued 1.1.3, from
  recompdev/tequila 0.8.0 (Ememas07, albiiced) and `ray_scene.rs` from COROQ 1.5.1, all GPL-3.0-or-later.

`pack/crates/clancy-native-pack/src/lib.rs` (`EXACT`) and `pack/crates/clancy-native-shader/src/emit/mod.rs` (`with_exact_floats`):
- From victory-bogdy 3.3.0 (GPL-3.0-or-later; #711).

`pack/shaders/replace/shadow_atlas_byte.hlsli`, the seven programs that include it and `crates/clancy-native-pc/src/render/renewed/lamps.rs`,
`crates/clancy-native-pc/src/render/runaway.rs`, `pipelines.rs` (`plain_raster`), `recorder.rs` (`MOST_WORDS`), `space.rs` (`only_copied`),
`rr/energy.rs` and `shaders/rr_energy.hlsl` (samples without end), and the numbers of joined programs in `pack/crates/clancy-native-pack`:
- From Mandy by OreoFR and others (GPL-3.0-or-later; `23575cb98`, `7398b545b`, `742a4ea76`, `4090bfd21`, `dbd2f9065`, `878361788`, `bcdc0a5af`).

`crates/clancy-native-pc/src/render/rest.rs` and `shaders/rest.hlsl` (a mesh pipeline gives its place to a plain one):
- From Mandy by OreoFR and others (GPL-3.0-or-later; `b502a50ff`, `f6393d46a`).

`crates/clancy-native-pc/src/render/rays/room.rs`:
- From recompdev/tequila by Ememas07 (GPL-3.0-or-later; `ff6eb5b0`, `f98d88b1`).

`crates/clancy-native-pc/src/engine/tree_quality.rs` and `tree_keys.rs`, `hair.rs` and `child_guard.rs`:
- From recompdev/tequila (GPL-3.0-or-later; `827e1129`), after larp-more-better v0.6.3 and v0.8.1 by cuddlyblanket (GPL-3.0-or-later).

`pack/shaders/replace/559d9f0184e15fe3.compute.hlsl` (the group's barrier before the tile is read):
- From larp by Sophia (GPL-3.0-or-later; `5c252054e`, #313).

`crates/clancy-native-pc/src/mods/truekeys.rs`, and in `crates/clancy-native-input` the pad's calls (`engine.rs`), `pad.rs` (`stand_in`) and `mouselook.rs` (`raw_mouse_for_a_mod`):
- From recompdev/tequila (GPL-3.0-or-later; `e0df9136`, `ec8af2ab`).

`crates/clancy-native-pc/src/render/views.rs` (`nothing`: views of nothing by their kind):
- From Mandy by OreoFR (GPL-3.0-or-later; `042848940`), after vodka-continued 1.1.3 (`8ff2471`, GPL-3.0-or-later).

`crates/clancy-native-pc/src/engine/job_share.rs`, and in `src/render` `mirror.rs`, `filled.rs` and their parts of `carry.rs`, `cached.rs`, `mapper.rs`, `space.rs`,
`submit.rs` and `hooks.rs` (the frames' data on a card without Resizable BAR):
- From Mandy by OreoFR and others (GPL-3.0-or-later; `c7dd21f3c`, `15a5bd8af`, `793839d1a`).

`crates/clancy-native-pc/src/render/itself.rs`:
- From TrustNo1/Darner v2026.12.27.01 (GPL-3.0-or-later; `b60b90be`, `a1c03f62`, `20999b80`, `a8860e49`, `234959e4`), by way of Mandy by OreoFR (`653f8ef05`).

`crates/clancy-native-pc/src/render/pool.rs` (`take`) and `decode.rs` (`FAMILY`), and the engine's mask for DLSS in `dlss.rs`:
- From recompdev/tequila (GPL-3.0-or-later; `d2ef39c6`, `b3739cd6`, `d3048c85`).

`crates/clancy-native-pc/src/render/generate.rs` (`held_back`), `card.rs` (`Intel`, `shares_memory`, `NOT_SHORT`), `strayed.rs` and `rays.rs` (`fast_updates`):
- From Mandy by OreoFR and others (GPL-3.0-or-later; `b4f2cf177`, `0e341c6cc`, `84c3a531c`, `9546fef0c`).

`crates/clancy-native-pc/src/system/shortcuts.rs`:
- From LNX-xsp by Linox-IDK (GPL-3.0-or-later; `2b421f4`), whose idea is Coroq's.

`crates/clancy-native-pc/src/engine/series_s_pool.rs`:
- From Ravana by iamsandakelum (GPL-3.0-or-later; `c29bb994`).

`crates/clancy-native-pc/src/engine/tree_fade.rs`:
- From recompdev/tequila (GPL-3.0-or-later; `ab869c2b`).

`crates/clancy-native-pc/src/render/files.rs`, `files_card.rs`, `host_cache.rs`, `slow.rs` and `space.rs` (lock-free snapshot allocation/trimming and paced heap freeing), and `crash.rs` (list lookup by name behind Streamline):
- From Mandy by OreoFR (GPL-3.0-or-later; `ca8f8990`, `a364e30a`).


`crates/clancy-native-pc/src/render/files_card.rs` (`Heap::goes`, one empty heap kept on a full card), `crawl.rs` (`went_well` and NVIDIA/Wine guard), `engine/order.rs` (short recording jobs raised above engine workers), and `render/layouts.rs`, `textures.rs`, `start.rs`, `screen.rs`, `screen_generated.rs`, `neural.rs`, `passes.rs`, `recorder.rs`, `fsr_generated.rs`, `barriers_cost.rs`, `engine/threads.rs` (`DIRECT_QUEUE_COMMON` home layout for targets and depth on AMD cards):
- From TrustNo1/Darner (GPL-3.0-or-later; `738fa445`, `0904cb4e`, `878edf25`, `ef80b712`, `e2862ff6`, including PR #1340 by Avngr001 and Baphomet's agent).


`crates/clancy-native-pc/src/mods.rs` (missing mod DLL diagnostics), `engine/cutscene_question.rs` (safe cutscene query during world load), `render/pipelines.rs` and `system/ending.rs` (pipeline name logged on crash), and `crates/clancy-native-input/src/pads.rs` and `impulse/mod.rs` (Nintendo pad rumble):
- From TrustNo1/Darner (GPL-3.0-or-later; `9e1c4b0b`, `602a3fa7`, `12e67ee9`, `0a6230ea`).


`crates/clancy-native-loader/src/crash.rs` (auto step-over slow-frames breakpoint `+0x227_9daa`), and `crates/clancy-native-pc/src/render/card.rs` and `space.rs` (`no_stock`, keeping empty buffer heaps on larger cards until nearly full):
- From Mandy by OreoFR (GPL-3.0-or-later; `96d843980`, PR #4151).


`crates/clancy-native-pc/shaders/programs/ab5455fc6abb804f.{compute.hlsl,dxil}`, `render/renewed.rs` (`SUN_ON_NVIDIA`) and `render/renewed/sun.rs` (sun's shadow through coloured casters in a third of the time on NVIDIA):
- From TrustNo1/Darner (GPL-3.0-or-later; `8dae3574`, PR #1283 by relaymlg, after Tequila 0.7.2).


`crates/clancy-native-sound/src/quiet.rs` (mute in background), and `crates/clancy-native-pc/src/render/by_clock.rs`, `pace.rs`, `refresh.rs` (Frame pacing `Even`, after Vodka by LarpedChimera and MiB119):
- From TrustNo1/Darner (GPL-3.0-or-later; `f71cb430`, `3470b72d`).


`crates/clancy-native-input/src/sony_gyro.rs` (DualSense / DualShock 4 gyro aiming while L2 is held) and `crates/clancy-native-pc/src/player/photos.rs` (phone photos exported as JPEGs):
- From TrustNo1/Darner (GPL-3.0-or-later; `070c3f55`, `00bb19cf`).


`pack/crates/clancy-native-shader/src/emit/{thirds.rs,lens.rs,strands.rs}`, `pack/shaders/replace/thirds.hlsli` and `crates/clancy-native-pc/src/render/hair.rs` (exact 4K reflection ray indexing, ultrawide scope lens fix, and finer hair strands with DLSS after LarpSandwich Native by MochaMishu):
- From TrustNo1/Darner (GPL-3.0-or-later; `1dd25551`, `4bf45591`, `9b25fa7a`).


`crates/clancy-native-pc/src/render/written.rs`, `buffers.rs`, `hooks.rs` (partial buffer unlock copies, saving ~12 MiB/frame), `pipelines.rs` (null/empty driver pipeline blob guard), and `dlss.rs` (16-phase minimum jitter floor for DLSS):
- From Mandy by OreoFR, Tweek and underlight3d (GPL-3.0-or-later; `6ef00b432`, `b3a922bbf`, `e4be02cce`).

`crates/clancy-native-loader/src/empty_draws.rs` (skipping draws whose pass has no pipeline), `crates/clancy-native-pc/src/engine/texture_relief.rs` (automatic distant texture relief when GPU memory is full), and `crates/clancy-native-pc/src/render/apart.rs` (per-thread cache-line separated view/recorder counters):
- From VIctory Bogdy V3.4 (GPL-3.0-or-later; `545b6df`).

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/more.rs` (`kills_by_depth`), `pack/crates/clancy-native-pack/src/lib.rs` (`BY_DEPTH`, `is_rdna3`), and `crates/clancy-native-pc/src/render/by_depth.rs` (replacing `discard` with depth-0 rejection for mesh+pixel draws on AMD RX 7000 / RDNA 3 cards, by default for the programs players' cards stopped in):
- From VIctory Bogdy V3.4 / V3.4.1 (GPL-3.0-or-later; `545b6df`, `b7ba3a7`), after quiet_orbit and DominickDuh.

`crates/clancy-native-pc/src/render/asleep.rs`, `textures.rs`, `views.rs`, `transfer.rs` (copying stale render targets to system RAM and evicting them from VRAM on small cards under pressure) and Intel Arc Resizable BAR warning in the launcher:
- From Mandy by OreoFR (GPL-3.0-or-later; `4608200e9`, `d8a2f3bd5`, `1293c667f`, `f5e66c1cd`).

`crates/clancy-native-pc/src/render/{rays_far.rs,rays.rs,field.rs,programs.rs,recorder.rs}` (three Radeon ray-tracing stability guards), `engine/small.rs` (texture detail reaching nearest textures), `system/{tasks.rs,comfort.rs,window.rs}` (shutdown queue drain and Windows power plan respect), and `crates/clancy-native-formats/src/xma.rs` (cap XMA bit count at frame data length):
- From Mandy by OreoFR and MoonEyes (GPL-3.0-or-later; `75e37e9bd`, `437fc5677`, `26643832b`, `6113ded33`, `2a692a0a9`).

`crates/clancy-native-pc/src/render/card.rs` (`copy_barriers`), `files_card.rs` (`Card::next`), `carry.rs` (`Carrier::send`) and the watched lists of `testgpu.rs` (no barrier on a queue that only copies, on AMD's cards):
- From Mandy by underlight3d (GPL-3.0-or-later; `00899e89e`, `42d88167b`), whose first form is after mynzjerko (`cf59e51`, GPL-3.0-or-later).

`crates/clancy-native-pc/src/render/rr/skin.rs` and `dlss.rs` (Ray Reconstruction gets no guide for the light under skin, which cost tattoos and beards):
- From Mandy by OreoFR (GPL-3.0-or-later; `f1b5f57ca`).

`crates/clancy-native-pc/src/render/streamline.rs` (`rested`, `gives_back`) and `screen.rs` (DLSS frame generation goes off first, and its memory some presents later):
- From Mandy by OreoFR (GPL-3.0-or-later; `ba3966e32`).
`crates/clancy-native-pc/src/render/structures.rs` (`BENCH_SMALL`, `bench_bytes`: less of a small card kept for builds of ray structures to work in):
- From Mandy by OreoFR (GPL-3.0-or-later; `298ad59d6`).

`crates/clancy-native-pc/src/system/threads.rs` (`started`: a thread's block is read before the thread runs):
- From Mandy by MoonEyes (GPL-3.0-or-later; `602f5798d`).

`crates/clancy-native-pc/src/engine/entry_type.rs` (a pack's entry that no table has a type for is passed over):
- From Clancy (`apps/clancy/src/entry_type.rs`), whose idea is from VODKA, pull request #3135 by HombaGay420 (GPL-3.0-or-later), as the `NOTICE` of the repository says.

`crates/clancy-native-loader/src/title_faults.rs` (known faults of the game's own code, answered as the game answers "there is none"):
- From Mandy by OreoFR (GPL-3.0-or-later; `crates/leonida-loader/src/title_faults.rs` at `aced9d161`). There: `slot` and `names` after KittenSX (`known_faults.rs`),
  `nameless` after Darner by way of LarpSandwich Native (MochaMishu) and Tequila, `part` after PengVIn by way of Suspect Native (DKSus17) and Tequila, `collector`
  and `helper` after larpcity/larp 1.4.1 and WingVIn, all GPL-3.0-or-later.
- `dirt` and `look` (a vehicle without the part with its items): from Mandy (GPL-3.0-or-later; `8aa5ec8e3`, `56024e93f`).

`crates/clancy-native-pc/src/engine/unheld.rs` (a search without end in the last job of a view):
- From Mandy by OreoFR (GPL-3.0-or-later; `b15a15056`), after Fidelity's `heap_events.rs`, by way of Hustler AMD (GPL-3.0-or-later).

`crates/clancy-native-pc/src/engine/empty_interior.rs` (an interior's slot with no object):
- From Clancy (`apps/clancy/src/hooks.rs`); the same guard is in PengVIn, after mythical-larp and VIne-xmem (GPL-3.0-or-later).

`pack/crates/clancy-native-shader/src/emit/bitcode/opt/more.rs` (`views_of_the_first_lane`: a place of 16 bits cut to them behind the first lane's read, with its test) and `SHORT_PLACES` of `pack/crates/clancy-native-pack/src/lib.rs`:
- From Mandy by OreoFR (GPL-3.0-or-later; `14e0547b8`).


`pack/crates/clancy-native-shader/src/emit/by_hash/code.rs` ("Light probes": eight cells asked in a loop) and `tests/light_probes.rs`:
- From TrustNo1/Darner (GPL-3.0-or-later; `336f2a70`, PR #1346 by Avngr001).


`pack/crates/clancy-native-shader/src/emit/leave.rs`, `lower.rs` (loops at their limit leave by their own end) and `pack/crates/clancy-native-pack/src/loops.rs`:
- From TrustNo1/Darner (GPL-3.0-or-later; `1ac29631`, PR #1354); the idea and the shape of such loops from cool_fox's larp (`6becc5fc2`), by way of `ggwp`'s pull request 713.


`crates/clancy-native-pc/src/render/recorder.rs` (`waits_for_blocks`) and `transfer.rs` (copies out of a texture shaders wrote):
- From TrustNo1/Darner (GPL-3.0-or-later; `f474a841`; cause and places found by thelunt, after FrameHarbor's fix for tattoos).


`crates/clancy-native-pc/src/render/programs.rs` (`InTurn`: plants thrown up in a field and the lamps' shadows of power cables drawn in turn on RX 7000 cards):
- From Mandy by OreoFR (GPL-3.0-or-later; `74ead144d`, `6fb4b75af`), after Coroq (`020ea0c9`) and larp (`85004632c`, gamingwithhomie, after BoogieWoogie23, Sauce and RYUKI; which draws wait is Hustler AMD's count).


`crates/clancy-native-pc/src/engine/water_clock.rs` (small water goes on by the time a frame took):
- After Xiaohu 4.2.0 (larpxiaohu, GPL-3.0-or-later; `2cd9da2`, `engine/water_clock.rs`), by way of Mandy by OreoFR (GPL-3.0-or-later; `762c88a6f`): the three calls and the step. Written anew.


`crates/clancy-native-pc/src/render/submit.rs` (`Signals`: a word the card writes wakes who follows the queues), `src/system/streamed.rs` (`Kept`: what came back last goes last) and `src/render/pipelines.rs` (a finished pipeline is listed before its waiters are woken), with their tests:
- From Mandy by OreoFR (GPL-3.0-or-later; `1609d4fdf`, `5ea9ace99`, `bb95fe4e7`).


`crates/clancy-native-formats/src/texture.rs` (the small levels of a texture are copied in runs: `walk`, `copy_runs`), with its test:
- From Mandy by OreoFR (GPL-3.0-or-later; `e316f6294`).


`pack/crates/clancy-native-shader/src/emit/mod.rs` (`set_tidy`), `shader.rs`, `bitcode/opt.rs` (`clean_up_for`) and `pack/crates/clancy-native-pack/src/lib.rs` (`Card::tidied`): the pack's clean-up stage for AMD's RX 6000 cards too:
- From TrustNo1/Darner (GPL-3.0-or-later; `b91b513a`, PR #1401).


`crates/clancy-native-sound/src/endpoint.rs` (`Breaks`), `crates/clancy-native-formats/src/xma.rs` (bits read eight bytes at once, `pcm`, `pcm_sse2`), `crates/clancy-native-pc/src/render/transfer.rs` (`Uploads::take` outside the lock) and `recorder.rs`, `hooks.rs`, `plan.rs` (vertex buffers only for programs that read them, barriers straight into the inbox):
- From Mandy by OreoFR (GPL-3.0-or-later; `5de450f92`, `b59ebd0b9`, `bf9cc3889`, `fc29ba4b7`); the output in 16 bits eight samples at a time after VODKA by skuza (GPL-3.0-or-later; `fcffdc1`).


`pack/crates/clancy-native-shader/src/emit/by_hash.rs` (`CABLES`: a power cable keeps all of its pixels) and `by_hash/code.rs` ("the overhead cables' sun shadows"), with their tests:
- From Mandy by OreoFR (GPL-3.0-or-later; `f6e329b8f`, `4fc9fdc39`); the noise that takes a thin cable's pixels away after WingVIn 0.1.17 (`246e034a`, GPL-3.0-or-later).


`crates/clancy-native-pc/src/render/behind.rs` and its row in F10 (frame limit in the background), `src/screenshot.rs` (the names of screenshots) and `src/panels/overlay/look.rs` (`End`: the figures in the middle), with their texts:
- From TrustNo1/Darner (GPL-3.0-or-later; `c97ee726`, `5942d006`, `e775e489`).


`crates/clancy-native-pc/src/engine/photo_mode.rs`, `crates/clancy-native-input/src/mouselook.rs` (`photo_mode`), `panels/mod.rs` (`hidden_for_a_photo`) and `render/canvas.rs` (`beside`): shadows, reflections and panels in the game's photo mode:
- From Tequila by recompdev, by Jorge (GPL-3.0-or-later; `49cf3d80`, `57185419`, `f88df93c`).


`crates/clancy-native-input/src/impulse/guns` and `impulse/mod.rs`, `vibration.rs` (gunfire, aiming and driving on an Xbox pad's triggers), with their rows in F10 and their texts:
- From TrustNo1/Darner, by ywyw2811 and trustno1-coder (GPL-3.0-or-later; `ef0cf67c`, `fcb7af29`, `ef6aed37`, `a6980324`, `1137e48d`).


`crates/clancy-native-pc/src/render/slow.rs` (`freed`: memory of the card's goes back on a thread of its own):
- From Mandy by OreoFR (GPL-3.0-or-later; `4a09fed13`, `73c903dde`).


`crates/clancy-native-loader/src/title_faults.rs` (`gone`, `junction`), `crates/clancy-native-pc/src/engine/wheel_contacts.rs` and `drawn_beside.rs`:
- From Mandy by OreoFR (GPL-3.0-or-later; `d12057681`, `29c90f52c`, `ac613d16b`), which has them after Tequila by recompdev (GPL-3.0-or-later; `2bbae26c` by Elinchi, `eee046ad` and `173a6399` by napfkuchen1, `340a3b4c` by r3d).


`pack/crates/clancy-native-shader/src/emit/bitcode/opt/quad_gradients.rs` with its tests, `emit/mod.rs` (`layer_gradients`) and `pack/crates/clancy-native-pack/src/lib.rs` (`read_at_the_quads_level_now`) with `tests/levels.rs`: on NVIDIA's cards a texture behind a branch is read at the level of the whole quad:
- From Mandy by OreoFR (GPL-3.0-or-later; `a494b699c`).

`crates/clancy-native-loader/src/crash.rs` (`calls_of_the_crash`) with `crates/clancy-native-pc/src/system/ending.rs`: the log has the registers and the calls of a crash:
- From Mandy by OreoFR (GPL-3.0-or-later; `9e4ad8b40`).

`crates/clancy-native-pc/src/render/rays/room.rs` (`bytes`): cards of 8 GB with memory to spare get the larger console's room for ray-tracing structures:
- After Mandy by OreoFR (GPL-3.0-or-later; `941c3a354`).

`pack/crates/clancy-native-shader/src/emit/by_hash/no_weights.rs`, `src/io.rs` (`Halves::met`), `src/emit/mod.rs` (`without_barycentrics`), and `pack/crates/clancy-native-pack` (`Card::barycentrics`): programs without barycentrics for a card that has none (Intel's Arc A series):
- From Mandy by OreoFR (GPL-3.0-or-later; `90210681b`).

`pack/crates/clancy-native-shader/src/emit/bitcode/fastfp.rs` (`keep_products_whole`), `src/emit/mod.rs` (`whole_products`) and `src/emit/bitcode/opt/lean.rs`: 25 programs behind the reflections keep the console's rule for a ray of endless light on NVIDIA's cards:
- From Mandy by OreoFR (GPL-3.0-or-later; `67c977d15`).

`pack/crates/clancy-native-shader/src/emit/mod.rs` (`set_intel`, `no_live_quads`, `bytes_apart`, `lds_fence`), `src/emit/lower.rs`, `src/emit/lower/perm.rs`, `src/emit/typed_counts.rs`, `pack/shaders/replace/heap_atomics.hlsli` and the programs that include it: what the compiler and driver of Intel's cards want otherwise:
- From Mandy by OreoFR (GPL-3.0-or-later; `90210681b` and before, `f01546813`), after `cnf-larp-arc-b580` by MaxiMaster3557 (GPL-3.0-or-later; `0fbca5ac`, `4222c580`).

`crates/clancy-native-pc/src/render/recorder.rs` (`nothing`, `only_addresses`): what nobody bound is addresses without memory, on Intel's cards alone:
- From Mandy by OreoFR (GPL-3.0-or-later; `1e7783731`), after Suspect 3.2.1 by DKSus17 (`1076cd5`, GPL-3.0) and Xiaohu Native 4.1.2 by larpxiaohu (GPL-3.0-or-later).

`crates/clancy-native-pc/src/engine/waits.rs` and the count of the workers in `src/engine/jobs.rs`: where a frame waits, and a main thread that looks before it sleeps:
- From Mandy by OreoFR (GPL-3.0-or-later; `2c09f07d8`, `40cae7e61`).

`crates/clancy-native-pc/src/render/estimate.rs`, `estimate_light_tests.rs`, `shaders/estimate.hlsl` (`view`, `remember`, `surround`, `answer`), `src/engine/small.rs` (`sun_layers`): without rays the engine's probes and reflections find the light last seen where they go, and the sun's shadows reach 160 metres:
- From TrustNo1/Darner, by Avngr001 and trustno1-coder (GPL-3.0-or-later; `2ecab05c`, `6abf3f3a`, `ee044498`, `7628c111`, `4bb7a86e`, `d3d39780`).

`pack/crates/clancy-native-shader/src/emit/mod.rs` (`helper_at_entry`, `asks_in_rounds`, `joins_apart`, `dword_compares`, `ray_sound`), `emit/lower.rs` (`with_helper_at_entry`,
`compare64`), `emit/rounds_tests.rs`, the test of the compares in `emit/buffer_tests.rs`, and `pack/shaders/replace/sound_rays.hlsli`:

- From Mandy by OreoFR and underlight3d (GPL-3.0-or-later; `06c1c00a0`, `9ac7a159e`, `82f7a2ec0`, `d9844f9d0`, `271c2fbd1`. The question asked once is hombx's, by way of VODKA (`1ccd338a`,
  GPL-3.0-or-later); the descriptors of each lane are VGLALALA's vodka-rdna's (`e48536b`, GPL-3.0-or-later), by way of Palmline (`47b8ec9`).
  Which rays the card is not given: after WingVIn 0.1.17 (`246e034a`, GPL-3.0-or-later); the ends of a ray after larp (`d6aba2a66`, `e3f65345c`, gamingwithhomie,
  GPL-3.0-or-later), which has it from KittenSX's guard in his version of RADV (Mesa, MIT).

`crates/clancy-native-loader/src/detour.rs` (`hooked_at`), `crates/clancy-native-input/src/engine.rs` (a mod's hook that was there first) and `frame.rs` (`confirms_there`):

- From TrustNo1/Darner (GPL-3.0-or-later; `25cf2a44`, `9363238d`).

`pack/shaders/replace/fog_tiles.hlsli`, `fog_tiles_burst.hlsli` and the fifteen programs that include them (`alone` in their `.tabled` files):

- From recompdev/tequila v1.0.0 (GPL-3.0-or-later; `4132e909`, `f5398173`), by way of Mandy by OreoFR (GPL-3.0-or-later; `eeb0c7c04`, `e27ee3c74`).

`crates/clancy-native-pc/src/render/stood.rs` (the card notes how far it is, for the report on a lost one):

- From Mandy by OreoFR and underlight3d (GPL-3.0-or-later; `56a1d0429`, `d000b244f`, `70c3203c4`), written anew for this recorder.

`crates/clancy-native-pc/src/render/stale.rs` (`turns_over`) and `src/system/memory.rs` (`pool_pages`):

- From Shiraz by 2archiver (GPL-3.0-or-later; `3c7b6ac`), after Tequila (`2e1260be`, GPL-3.0-or-later), by way of Visix.

`crates/clancy-native-pc/src/render/carry.rs` (`Books::take`, `make_room`, `land`):

- From Suspect 3.3.0 by DKSus17 (GPL-3.0-or-later; `12b1eae`), by way of Mandy by OreoFR (GPL-3.0-or-later; `7109cc75d`).


`crates/clancy-native-pc/src/render/hooks.rs` (`may_need`: textures of an earlier size go only when the card is through with the lists before; written here):
- After Mandy by OreoFR (GPL-3.0-or-later; `fb1f586af`).


`crates/clancy-native-pc/src/system/saves.rs` (`goes_on`: what another PC put into a slot while the game runs is kept apart and never removed; written here):
- After Mandy by OreoFR (GPL-3.0-or-later; `a29c671a7`).


`crates/clancy-native-pc/src/engine/object_room.rs` (the pool of pieces of the lists of files: 200,000 places):
- After Mandy by OreoFR (GPL-3.0-or-later; `1a83da88b`, by underlight3d, who found the pool and its limits).
