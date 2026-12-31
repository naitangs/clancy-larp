use std::path::Path;

use anyhow::{Context, Result};

use crate::{Console, Unimplemented};

// One parameter per command-line option the `run` command takes.
#[allow(clippy::too_many_arguments)]
pub fn run(
    exe: &Path,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Option<Console>,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    title_args: &[String],
) -> Result<()> {
    use std::sync::Arc;
    use clancy_hle::{HleResolver, HostPolicy};
    use clancy_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};

    // A title that relaunched itself: the old process must be gone first.
    clancy_hle::modules::lifecycle::wait_for_previous();
    let cfg = clancy_core::Config::load()?;
    clancy_hle::modules::xstore::set_owned(cfg.store.owned.clone());
    let original = std::fs::read(exe).with_context(|| format!("reading {}", exe.display()))?;
    let mut prepared = clancy_loader::prepare(&original).with_context(|| format!("reading the game: {}", exe.display()))?;
    let original_hash = prepared.original_hash;
    let hash = prepared.original_hash.to_hex();
    let build = clancy_game::identify(&hash);
    match build {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }
    // The global illumination's Ultra preset: finite ranges, in the loader's copy only
    // (`gi_ultra`); the build is the one whose table it is, and both ends of the table are in
    // the file.
    if hash.as_str() == crate::gi_ultra::BUILD {
        let start = prepared.info.rva_to_file_offset(crate::gi_ultra::TABLE);
        let end = prepared.info.rva_to_file_offset(crate::gi_ultra::TABLE + crate::gi_ultra::SIZE as u32 - 1);
        let table = start.zip(end).and_then(|(lo, hi)| prepared.bytes.get_mut(lo as usize..=hi as usize));
        if table.is_some_and(crate::gi_ultra::repair) {
            println!("reflections    the global illumination's Ultra preset takes the Medium preset's three ranges (its own are empty)");
        } else {
            tracing::warn!("reflections: the global illumination's preset table is not the expected one, left as it is");
        }
    }
    match crate::allocator() {
        crate::Allocator::Segment => println!("allocator      a segment heap (CLANCY_ALLOCATOR)"),
        crate::Allocator::System if crate::allocator_asked() == crate::Allocator::Segment => {
            println!("allocator      the system heap: the system gave no segment heap (CLANCY_ALLOCATOR=segment)")
        }
        crate::Allocator::System => println!("allocator      the system heap (CLANCY_ALLOCATOR=segment or mimalloc for another)"),
        crate::Allocator::Mimalloc => match crate::purge_delay_set() {
            Some(ms) => println!("allocator      mimalloc (CLANCY_ALLOCATOR), freed pages given back after {ms} ms (CLANCY_MIMALLOC_PURGE_DELAY)"),
            None => println!("allocator      mimalloc (CLANCY_ALLOCATOR), its own purge delay"),
        },
    }

    let title_dir = exe.parent().unwrap_or(Path::new("."));
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = clancy_hle::runtime::Title::from_manifest(&manifest);
    let settings = cfg.data_dir.join(format!("{:08X}", title.id)).join("settings.ini");
    let keep = clancy_hle::settings::layer_value(&settings, "keep_graphics_pipelines");
    let keep_env = std::env::var_os("CLANCY_KEEP_GRAPHICS_PIPELINES");
    clancy_hle::modules::d3d12x::configure_graphics_pipeline_residency(keep_graphics_pipelines(
        keep_env.as_deref(),
        keep.as_deref(),
    ));
    let images = cfg.cache_subdir("images")?;
    clancy_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?, pipelines_dir(&cfg, &settings)?);
    // A preload run (`CLANCY_PRELOAD=1`): its progress for the launcher and its stop request,
    // in the data folder's `logs` (nothing in any other run).
    clancy_gpu::pipeline::prepare::watch(cfg.data_dir.join("logs"));
    // Our replacement shaders, before the title starts.
    clancy_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    // DirectStorage's decoded results, beside the translations.
    clancy_hle::modules::dstorage::use_cache(cfg.cache_subdir("dstorage")?);
    // Keep an owner in this scope until the watchdog guard has joined its worker.
    let image = Arc::new(clancy_loader::load(&prepared, &images)?);
    // The title's watchdog is fed while a draw or dispatch waits for its
    // pipeline (`clancy_gpu::pipeline`, "wait for every pipeline").
    if let Some(heartbeat) = clancy_loader::watchdog_heartbeat(image.base(), &original_hash) {
        clancy_hle::modules::d3d12x::feed_watchdog_at(heartbeat);
    }

    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: one run's memory map).
    drop(prepared);
    clancy_hle::runtime::set_main_image(image.base());
    clancy_hle::runtime::set_image_path(image.base(), exe);
    clancy_hle::modules::kernel::set_title_args(exe, title_args);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    clancy_hle::modules::files::mount_at('G', title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    clancy_hle::modules::files::mount_at('T', &temp);
    clancy_hle::runtime::set_title(clancy_hle::runtime::Title { storage, ..title });
    // The command line's console, else the one chosen in the settings menu
    // (kept beside the settings file), else Series X.
    let chosen = clancy_hle::settings::chosen_console(&clancy_hle::runtime::title().settings_file());
    clancy_hle::settings::console_from_command_line(console.is_some());
    let console = console.unwrap_or(if chosen == Some(true) { Console::SeriesS } else { Console::SeriesX });
    clancy_hle::console::set(match console {
        Console::SeriesX => clancy_hle::console::Console::SeriesX,
        Console::SeriesS => clancy_hle::console::Console::SeriesS,
    });
    println!("console        {}", clancy_hle::console::current().name());
    clancy_hle::cardmem::ask(card_budget.map(|mb| mb << 20));
    let dlls = clancy_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        clancy_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    // The title's Bink exports go through the movie skipper when
    // CLANCY_SKIP_BINK / CLANCY_SKIP_INTRO ask for it (bound as before otherwise).
    let with_dlls = clancy_hle::modules::bink::SkipMovies { inner: &with_dlls };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }

    // Button prompts drawn into the title's Xbox Series pictures (the only
    // ones it has): PS5, PS4, Xbox 360, Switch, Steam Deck or key caps.
    //   CLANCY_PROMPTS=auto (default):
    //     CLANCY_CONTROLS=auto: follow the last device used, prompts already on
    //       screen included (key caps after a key or the mouse; PS5 or PS4
    //       symbols after a DualSense or DualShock 4; Xbox 360 buttons after a
    //       360 pad, Steam Deck labels after the Deck's controls (both through
    //       SDL, by vendor and product id); Switch labels after a Switch Pro or
    //       paired Joy-Con; stock Xbox prompts after another pad). Until
    //       anything is used, as below.
    //     otherwise, chosen once at start:
    //       CLANCY_CONTROLS=mnk                      -> keyboard key caps
    //       a DualSense (or a DualShock 4) connected -> PS5 (PS4) symbols
    //       on a Steam Deck (SteamDeck=1)            -> Steam Deck labels
    //       CLANCY_CONTROLS=pad, or an XInput pad    -> stock Xbox prompts
    //       no controller at all                     -> keyboard key caps
    //   any other value forces its look (clancy_game::prompts::PROMPT_WORDS);
    //   CLANCY_PROMPTS=xbox keeps the stock Xbox prompts.
    {
        use clancy_game::prompts::Style;
        let asked = prompts_asked(std::env::var_os("CLANCY_PROMPTS").as_deref());
        let at_start = match asked {
            PromptsAsked::Auto => auto_prompt_style(),
            PromptsAsked::Xbox => None,
            PromptsAsked::Forced(style) => Some(style),
        };
        let live = asked == PromptsAsked::Auto
            && clancy_hle::modules::gameinput::mouse::controls_mode()
                == clancy_hle::modules::gameinput::mouse::ControlsMode::Auto;
        let plan: Option<(Vec<Style>, clancy_game::prompts::hook::Pick, &str)> = if live {
            Some((
                Style::ALL.to_vec(),
                Box::new(move || {
                    follow_last_input(clancy_hle::modules::gameinput::last_input(), at_start)
                }),
                "Following the last device used",
            ))
        } else {
            at_start.map(|style| {
                let pick: clancy_game::prompts::hook::Pick = Box::new(move || Some(style));
                (vec![style], pick, style.described())
            })
        };
        let to_ctrl = |style: Option<Style>| -> clancy_core::controller::ControllerStyle {
            use clancy_core::controller::ControllerStyle;
            match style {
                None => ControllerStyle::Xbox,
                Some(Style::KeyCaps) => ControllerStyle::Keys,
                Some(Style::PlayStation) => ControllerStyle::Ps5,
                Some(Style::PlayStation4) => ControllerStyle::Ps4,
                Some(Style::Nintendo) => ControllerStyle::Nintendo,
                Some(Style::Xbox360) => ControllerStyle::Xbox360,
                Some(Style::SteamDeck) => ControllerStyle::SteamDeck,
            }
        };
        clancy_core::controller::set_live_prompts_choice(match asked {
            PromptsAsked::Auto => clancy_core::controller::PromptsChoice::Auto,
            PromptsAsked::Xbox => clancy_core::controller::PromptsChoice::Fixed(clancy_core::controller::ControllerStyle::Xbox),
            PromptsAsked::Forced(style) => clancy_core::controller::PromptsChoice::Fixed(to_ctrl(Some(style))),
        });
        clancy_gpu::controller_art::install(Box::new(move || match clancy_core::controller::live_prompts_choice() {
            clancy_core::controller::PromptsChoice::Fixed(s) => s,
            clancy_core::controller::PromptsChoice::Auto => to_ctrl(if live {
                follow_last_input(clancy_hle::modules::gameinput::last_input(), at_start)
            } else {
                at_start
            }),
        }));
        if let Some((styles, pick, label)) = plan {
            if styles.contains(&Style::KeyCaps)
                && clancy_hle::modules::gameinput::mouse::mnk_enabled()
            {
                clancy_game::prompts::use_bound_keys(
                    clancy_hle::modules::gameinput::mouse::bound_keys(),
                );
            }

            if let Some(b) = build {
                match unsafe { clancy_game::prompts::hook::install(&image, b.key_prompts, styles, pick) } {
                    Ok(()) => println!("prompts        {label}: hook placed"),
                    Err(refused) => println!("prompts        {label}: {refused}"),
                }
            }
        }
        clancy_hle::modules::gameinput::install_dualsense_triggers();
    }
    // Reserve a virtual-only cushion below 4 GiB before the host D3D12 device
    // (e.g. AMD `amdxc64.dll`) is created, so the title's 32-bit descriptor
    // heap reservation always fits. A run with --execute took it already, at
    // its start (main.rs); this keeps it for any other path here.
    clancy_hle::modules::xmem::reserve_low4g_cushion();
    // Release DualSense adaptive triggers and stop pad rumble if `run` returns
    // normally or unwinds after startup.
    struct PadReleaseGuard;
    impl Drop for PadReleaseGuard {
        fn drop(&mut self) {
            clancy_hle::modules::gameinput::shutdown();
        }
    }
    let _pad_release = PadReleaseGuard;
    // Which processors title threads run on, before anything starts one.
    clancy_hle::modules::placement::start();
    // The settings file before the hooks that read it.
    clancy_hle::settings::load(clancy_hle::runtime::title().settings_file());
    if let Some(res) = clancy_hle::settings::requested_resolution() {
        let _ = clancy_core::OUTPUT_SIZE.set(res);
        let series_s = matches!(console, Console::SeriesS);
        // Wider than 16:9 (21:9, 32:9): the title's mode and its HUD set up for
        // that output (`ultrawide_output`); a 16:9 size only resizes the UI pool,
        // and a wide one through that path stopped at the title's assert
        // (2560x1080, uw1).
        if u64::from(res.0) * 9 > u64::from(res.1) * 16 {
            let legacy = if clancy_hle::modules::d3d12x::virtual_hud() {
                anyhow::ensure!(!series_s, "experimental virtual HUD requires Series X");
                let size = clancy_hle::modules::d3d12x::selected_virtual_size(res)
                    .context("HUD dimensions exceed supported texture limits")?;
                let applied = crate::hud_virtual::install(image.base(), &hash, &original, size)?;
                println!("hud            experimental virtual stage {}x{} ({applied} verified patches)", size.0, size.1);
                size
            } else if let Some(stage) = crate::uw_menus::stage(&hash, series_s, res) {
                // The menus to the screen edges (`ultrawide_menus`): the interface laid out on a
                // stage of the output's shape. Refused, the title keeps its 16:9 stage.
                match crate::hud_virtual::install(image.base(), &hash, &original, stage) {
                    Ok(applied) => {
                        clancy_hle::modules::d3d12x::set_wide_stage(stage);
                        println!(
                            "menus          interface laid out at {}x{} for the screen's width ({applied} verified patches)",
                            stage.0, stage.1
                        );
                        stage
                    }
                    Err(error) => {
                        clancy_hle::modules::d3d12x::wide_menus_left_out();
                        tracing::warn!("ultrawide menus: interface stage not placed ({error:#}); the menus stay 16:9");
                        (3840, 2160)
                    }
                }
            } else {
                (3840, 2160)
            };
            // SAFETY: the mapped image is live and no title thread has started.
            unsafe { crate::hooks::ultrawide_output(&hash, image.base(), series_s, res, legacy)? };
            if clancy_hle::modules::d3d12x::wide_stage().is_some() || clancy_hle::modules::d3d12x::virtual_hud() {
                // SAFETY: as above; each hook checks the title's bytes first.
                unsafe { crate::uw_menus::install_canvas_hooks(&hash, image.base()) };
            }
            let _ = clancy_core::NATIVE_OUTPUT.set(res);
            println!("resolution     native SDR display mode {}x{}", res.0, res.1);
        } else {
            crate::hooks::ui_pool_for_resolution(&hash, image.base(), series_s, res);
        }
    } else if matches!(console, Console::SeriesS) {
        clancy_hle::modules::d3d12x::set_default_present_cap(1920, 1080);
    }
    drop(original);
    clancy_loader::report_crashes();
    let crashes = temp.with_file_name("crashes.log");
    clancy_loader::log_crashes_to(crashes);
    clancy_hle::modules::kernel::report_host_aborts();
    clancy_hle::runtime::use_console_timers();
    if let Some(class) = clancy_hle::runtime::use_game_priority() {
        println!("priority      the process's priority class: {class} (CLANCY_PRIORITY)");
    }
    // Every thread's stack when the title stops for good (the stall observer).
    clancy_hle::modules::d3d12x::stacks_at_stall(clancy_loader::dump_stacks, clancy_loader::sample_stacks);
    #[cfg(feature = "diagnostics")]
    diagnostics();
    // Before any hook, as the recording threads' arrays below.
    crate::scene_queue::room(&hash, image.base());
    // Before any hook: it aims the title's instructions at moved arrays, and a detour's copy of some would not follow.
    crate::subrender::recording_threads(&hash, image.base());
    // After the recording threads (their count, and their detour of the
    // phases), before the title runs.
    // The job ring's reads first: the order moves the lock call before one of them.
    crate::phase_room::install(&hash, image.base());
    crate::phase_order::install(&hash, image.base());
    bvh_builder(&image, &hash)?;
    crate::hooks::constant_uploads(&hash, image.base());
    crate::hooks::fence_wait(&hash, image.base());
    crate::hooks::audio_mix_unlock(&hash, image.base());
    crate::hooks::spatial_audio_init(&hash, image.base());
    crate::hooks::capacities(&hash, image.base());
    crate::hooks::range_allocator(&hash, image.base());
    // The vehicles' buffer pool is the range allocator's: its walks guarded
    // (`CLANCY_VEHICLE_POOL_GUARD`, on); the title's spins and contention
    // (`CLANCY_TITLE_SPIN`, on); the record sets' 16-bit limit
    // (`CLANCY_RECORD_SET_GUARD`, on); the empty element pool's stop
    // (`CLANCY_POOL_EMPTY_GUARD`, on). Each `0` leaves the title's code.
    crate::vehicle_pool::install(&hash, image.base());
    crate::title_spin::install(&hash, image.base());
    crate::record_set::install(&hash, image.base());
    crate::pool_empty::install(&hash, image.base());
    crate::slot_pools::install(&hash, image.base());
    crate::dead_ends::install(&hash, image.base());
    crate::picture_fixes::install(&hash, image.base());
    crate::near_detail::install(&hash, image.base());
    crate::pieces::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::stream_pager(&hash, image.base(), stream_budget.map(|mb| mb << 20)).map_err(anyhow::Error::msg)?;
    crate::mips::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::streamed_final(&hash, image.base());
    crate::hooks::render_phases(&hash, image.base());
    crate::hooks::render_phases_create(&hash, image.base());
    crate::hooks::reflex(&hash, image.base());
    crate::hooks::global_tables(&hash, image.base());
    crate::hooks::descriptor_tables(&hash, image.base());
    crate::hooks::wcheap_final(&hash, image.base());
    // After the other hooks, whose checks read the title's own bytes.
    zero_loops(&image);
    // The other console instructions the processor lacks, replaced where each first faults.
    console_instructions(&image);
    dlss(&hash, &image)?;
    apply_denoiser_patches(&hash, image.base());
    if clancy_hle::modules::d3d12x::virtual_hud()
        && let Some(mode) = clancy_game::hooks::hooks(&hash).and_then(|hooks| hooks.upscaler_mode)
        && let Some(&output) = clancy_core::NATIVE_OUTPUT.get()
        && crate::hooks::frame_reset_for_hud(image.base(), &mode)
    {
        crate::hud_virtual::configure_live(image.base(), image.base() + mode.reset_request, output);
    }
    crate::hooks::view_pool_free(&hash, image.base());
    crate::hooks::stream_band_choice(&hash, image.base());
    crate::hooks::settings(&hash, image.base());
    crate::hooks::lod_scale(&hash, image.base());
    crate::hooks::population(&hash, image.base());
    crate::hooks::title_guards(&hash, image.base());
    crate::entry_type::install(&hash, image.base());
    crate::scene_queue::count(&hash, image.base());
    crate::title_stops::install(&hash, image.base());
    crate::job_contexts::install(&hash, image.base());
    crate::queue_put::install(&hash, image.base());
    crate::hooks::hair_tile_shadows(&hash, image.base());
    // Job workers woken at the main thread's joins (`CLANCY_JOIN_WAKE`), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::joinwake::install(&hash, image.base()) };
    keep_display_on();
    crate::hooks::first_person(&hash, image.base());
    // The screen effects' switches (F10: vignette, film grain, lens flares, depth of field, heat haze), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::screenfx::install(&hash, image.base()) };
    // The gameplay camera's field of view (F10), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::fov::install(&hash, image.base()) };
    crate::hooks::rain_height_range(&hash, image.base());
    // The stuck weather (the `weather_fix` option, build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::weather::install(&hash, image.base(), image.info().size_of_image as usize) };
    // Global illumination after Ultra (the `gi_after_ultra` option, build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::gi_after_ultra::install(&hash, image.base(), image.info().size_of_image as usize) };
    // The mouse on the world map (build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::mapmouse::install(image.base()) };
    // The water disturbers' order against their rotation (CLANCY_WATER_DISTURBER_ORDER,
    // build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::water_order::install(&hash, image.base(), image.info().size_of_image as usize) };
    crate::copyback::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    #[cfg(feature = "diagnostics")]
    crate::hooks::mip_counts(&hash, image.base());
    #[cfg(feature = "diagnostics")]
    crate::hooks::speech(&hash, image.base());
    crate::hooks::video_planes(&hash, image.base());
    // The 48-byte record pool: a scratch for a taker with none, and the pool
    // made larger after the frame heaps' layout (`CLANCY_POOL48`).
    crate::record_pool::install(&hash, image.base());
    crate::heap_events::heap_events(&hash, image.base());
    // The constant heap's tail for the blocks it has no room for (`CLANCY_CONSTANT_HEAP_TAIL`,
    // build 1.0.2.1 only), before the title runs.
    crate::constant_heap::tail::install(&hash, image.base());
    // The constant heap's free units, counted on a thread of its own (`CLANCY_CONSTANT_HEAP_WATCH`).
    crate::constant_heap::watch(&hash, image.base());
    // Direct 1:1 mouse camera (`CLANCY_MOUSE_CAMERA=direct`), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::mousehook::install(image.base()) };
    // Keyboard driving and the vehicle camera auto-center switch (both opt-in).
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { clancy_hle::vehicle::install(&hash, image.base()) };
    // For processors of few or slow cores (`CLANCY_TITLE_CAS_ADD`, `CLANCY_TITLE_FAST_SCAN`,
    // `CLANCY_TITLE_JOB_RING` on by default, `CLANCY_TITLE_PSO_CACHE` checking by default): after
    // clancy's other hooks, so that none takes a place one of those wants; before the title runs.
    crate::title_cpu::install(&hash, image.base());
    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    clancy_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // The script host of `mods\vise` (`CLANCY_VISE`), after the mods and clancy's own hooks,
    // before the title's first code: it hooks the title as it finds it.
    crate::script_host::start(image.base(), image.info().size_of_image, hash.as_str());
    // Start only after setup succeeds, immediately before title code can run.
    // The guard joins its worker before the mapped image is released.
    let _title_watchdog = quiet_title_watchdog(image.base(), &original_hash);
    // SAFETY: imports are bound; from here on we run title code.
    let main =
        unsafe { image.clone().spawn_main(dlls, clancy_hle::modules::placement::title_thread)? };
    clancy_hle::playtime::track(&main, settings.with_file_name("playtime.txt"));
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
    drop(_title_watchdog);
    println!("title exited with {code}");
    Ok(())
}

/// The folder compiled pipelines are kept in: `CLANCY_PIPELINE_CACHE_DIR`,
/// else `pipeline_cache_dir` of the title's settings file (read here, before
/// the title starts), else the cache's `pipelines`. A folder asked for that
/// is inside the source tree or cannot be made is said once, and the
/// cache's is used.
fn pipelines_dir(cfg: &clancy_core::Config, settings: &Path) -> Result<std::path::PathBuf> {
    use clancy_core::config::{PipelinesFrom, cache_dir_at, pipelines_override};
    let setting = clancy_hle::settings::layer_value(settings, "pipeline_cache_dir");
    let env = std::env::var_os("CLANCY_PIPELINE_CACHE_DIR");
    if let Some((dir, from)) = pipelines_override(env.as_deref(), setting.as_deref()) {
        let by = match from {
            PipelinesFrom::Env => "CLANCY_PIPELINE_CACHE_DIR".to_owned(),
            PipelinesFrom::Settings => format!("pipeline_cache_dir in {}", settings.display()),
        };
        match cache_dir_at(&dir) {
            Ok(dir) => {
                let fixed = from == PipelinesFrom::Env && pipelines_override(None, setting.as_deref()).is_some();
                println!(
                    "pipelines      kept in {} (from {by}){}",
                    dir.display(),
                    if fixed { "; fixed by the environment: pipeline_cache_dir (CLANCY_PIPELINE_CACHE_DIR)" } else { "" }
                );
                return Ok(dir);
            }
            Err(e) => tracing::warn!(
                "pipeline cache: {} (from {by}) cannot be used ({e:#}); the cache's pipelines folder is used",
                dir.display()
            ),
        }
    }
    cfg.cache_subdir("pipelines")
}

/// Whether warmed graphics pipelines stay resident: `CLANCY_KEEP_GRAPHICS_PIPELINES`
/// when set, else `keep_graphics_pipelines` in settings.ini. The variable is read
/// trimmed, as `CLANCY_PRELOAD` is: cmd's `set CLANCY_KEEP_GRAPHICS_PIPELINES=1 && ...`
/// leaves `1 `, which was read as off with no word. Any value but `0` or `1` is
/// still off, and is now said.
fn keep_graphics_pipelines(env: Option<&std::ffi::OsStr>, setting: Option<&str>) -> bool {
    let Some(value) = env else {
        return setting == Some("on");
    };
    match value.to_str().map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => {
            tracing::warn!(
                value = ?value,
                "CLANCY_KEEP_GRAPHICS_PIPELINES: not 0 or 1, graphics pipelines are not kept resident"
            );
            false
        }
    }
}

#[cfg(test)]
mod pipeline_residency_tests {
    use super::keep_graphics_pipelines;
    use std::ffi::OsStr;

    #[test]
    fn residency_is_opt_in_and_environment_overrides_the_settings_file() {
        assert!(!keep_graphics_pipelines(None, None));
        assert!(!keep_graphics_pipelines(None, Some("default")));
        assert!(!keep_graphics_pipelines(None, Some("off")));
        assert!(keep_graphics_pipelines(None, Some("on")));
        assert!(keep_graphics_pipelines(Some(OsStr::new("1")), Some("off")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("0")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("invalid")), Some("on")));
    }

    #[test]
    fn the_environment_value_is_read_trimmed() {
        // cmd's `set NAME=1 && clancy ...` keeps the space before `&&`.
        assert!(keep_graphics_pipelines(Some(OsStr::new("1 ")), None));
        assert!(keep_graphics_pipelines(Some(OsStr::new(" 1\t")), Some("off")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("0 ")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("11")), None));
    }
}

/// The title's calls into the console's ray-tracing structure builder
/// (`XboxBvhBuilder.dll`) go to `clancy_gpu::bvh`, which answers the prebuild with the host's
/// sizes and the build, rehydrate and copy calls with host structures alone (the prebuild with
/// the DLL's own when the host has no ray tracing), and the title's structure memory is the
/// layer's buffers (`crate::hooks::bvh_memory`). Only if all four imports are there and both
/// memory functions are detoured; else no import is touched (a detour placed runs the function
/// as it was), and nothing builds the title's structures.
fn bvh_builder(image: &clancy_loader::LoadedImage, hash: &str) -> Result<()> {
    use clancy_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        ("?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::build as *const () as usize),
        ("?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::rehydrate as *const () as usize),
        ("?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@", bvh::copy as *const () as usize),
    ];
    // All four first: one missing, or bound to nothing (the prebuild's is called without host
    // ray tracing), leaves every slot as it was.
    let bound = |symbol: &str| image.bound_import(DLL, symbol).is_some_and(|(_, at)| at != 0);
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        tracing::warn!("hook: none for the ray-tracing structure builder: no bound import {missing}");
        return Ok(());
    }
    if !crate::hooks::bvh_memory(hash, image.base()) {
        tracing::warn!("hook: none for the ray-tracing structure builder: its structure memory's functions are not detoured");
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
        tracing::debug!("hook: {symbol} (host ray tracing)");
    }
    bvh::now_hooked(console_prebuild);
    Ok(())
}

/// Tier 2 opt-in title RT denoiser patches (`title_denoisers` / `CLANCY_TITLE_DENOISERS`),
/// applied once at startup before any title thread runs.
fn apply_denoiser_patches(hash: &str, base: usize) {
    let mode = clancy_hle::settings::title_denoisers();
    if mode == 0 {
        return;
    }
    // The game's denoisers are only to be turned off for DLSS Ray Reconstruction, which needs an
    // NVIDIA RTX card; on any other card nothing takes their place, and the ray-traced lighting,
    // shadows and reflections flicker as raw noise (indoors most, where they are most of the light).
    if let Some(vendor) = clancy_gpu::amdgen::first_card_vendor()
        && vendor != 0x10de
    {
        println!("dlss           title RT denoisers: kept on (turning them off is for DLSS Ray Reconstruction, NVIDIA cards)");
        tracing::warn!(mode, vendor = format_args!("{vendor:#x}"), "dlss: title_denoisers asks the game's RT denoisers off, but this card is not NVIDIA's (no DLSS Ray Reconstruction takes their place); they are kept on");
        return;
    }
    let Some(build) = clancy_game::identify(hash) else {
        tracing::warn!(mode, "dlss: title_denoisers requested, but this build has no denoiser patches");
        return;
    };
    let label = match mode {
        1 => "reflections (spatial filters off)",
        2 => "reflections raw (spatial filters + reflection history off, GI preserved)",
        _ => "off (spatial filters + reflection/GI temporal history off)",
    };
    let mut applied = 0usize;
    let mut total = 0usize;
    let apply_slice = |patches: &[clancy_game::CodePatch], applied: &mut usize, total: &mut usize| {
        for p in patches {
            *total += 1;
            // SAFETY: mapped title image; no title thread runs yet; bytes checked against `p.expect`.
            match unsafe { clancy_loader::patch(base + p.rva, p.expect, p.write) } {
                Ok(()) => {
                    *applied += 1;
                    tracing::debug!(patch = p.name, rva = format_args!("{:#x}", p.rva), "dlss: applied title denoiser patch");
                }
                Err(err) => {
                    tracing::warn!(
                        patch = p.name,
                        rva = format_args!("{:#x}", p.rva),
                        error = %err,
                        "dlss: title denoiser patch mismatch, skipped"
                    );
                }
            }
        }
    };
    apply_slice(build.denoiser_filters, &mut applied, &mut total);
    if mode >= 2 {
        apply_slice(build.denoiser_reflection_histories, &mut applied, &mut total);
    }
    if mode >= 3 {
        apply_slice(build.denoiser_gi_histories, &mut applied, &mut total);
    }
    println!("dlss           title RT denoisers: {label} ({applied}/{total} patches applied)");
    tracing::info!(mode, label, applied, total, "dlss: applied title RT denoiser patches");
}

/// Unless `CLANCY_UPSCALER=off` (or `0`): the title's FidelityFX upscaler is answered
/// by DLSS, FSR or DittoSR (`clancy_gpu::dlss`, `clancy_gpu::fsr`): the four
/// FidelityFX imports go to the layer and the title's upscaler pick is
/// detoured to the FidelityFX path. Everything is checked first (the build's
/// hooks, the imports, NGX, AMD's runtime and DittoSR's on the host device);
/// each one missing is said, and with none the title is left as it is.
fn dlss(hash: &str, image: &clancy_loader::LoadedImage) -> Result<()> {
    use clancy_hle::dlss;
    const DLL: &str = "amd_fidelityfx_loader_xbox";
    let mode = clancy_game::hooks::hooks(hash).and_then(|h| h.upscaler_mode);
    if !dlss::wanted() {
        if let Some(mode) = mode {
            crate::hooks::upscaler_mode_pick_only(image.base(), &mode);
        }
        return Ok(());
    }
    let not_used = |why: &str| {
        println!("dlss           not used: {why}");
        dlss::not_used(why);
        if let Some(mode) = mode {
            crate::hooks::upscaler_mode_pick_only(image.base(), &mode);
        }
    };
    let Some(mode) = mode else {
        println!("dlss           not used: no hooks for this build (the upscaler's pick)");
        dlss::not_used("no hooks for this build (the upscaler's pick)");
        return Ok(());
    };
    let imports = [
        ("ffxCreateContext", dlss::create_context as *const () as usize),
        ("ffxDestroyContext", dlss::destroy_context as *const () as usize),
        ("ffxDispatch", dlss::dispatch as *const () as usize),
        ("ffxQuery", dlss::query as *const () as usize),
    ];
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| image.bound_import(DLL, symbol).is_none()) {
        not_used(&format!("no import {missing}"));
        return Ok(());
    }
    // Each upscaler readied by itself: one missing leaves the other.
    let mut ready = false;
    let (amd, ditto) = (clancy_hle::ffx::Library::Amd, clancy_hle::ffx::Library::Ditto);
    for (upscaler, name, prepared) in [
        (dlss::DLSS, "DLSS", dlss::prepare()),
        (dlss::FSR, "FSR", clancy_hle::fsr::prepare(amd)),
        (dlss::DITTO, "DittoSR", clancy_hle::fsr::prepare(ditto)),
        (dlss::XESS, "XeSS", clancy_hle::xess::prepare()),
    ] {
        match prepared {
            Ok(line) => {
                println!("dlss           {name}: {line}");
                ready = true;
            }
            Err(why) => {
                println!("dlss           {name} not there: {why}");
                dlss::missing(upscaler, &why);
            }
        }
    }
    if !ready {
        not_used("neither DLSS, FSR nor DittoSR is there");
        // #4191: frame generation goes by the layer's upscaler, and the menu
        // still takes it; said here, with what an UPDATE package alone lacks.
        println!("dlss           no frame generation in this run either: it goes by the layer's upscaler");
        if let Some(hint) = std::env::current_exe().ok().as_deref().and_then(Path::parent).and_then(runtimes_hint) {
            println!("dlss           {hint}");
        }
        return Ok(());
    }
    // The imports first: only the FidelityFX path calls them, and it is not
    // taken until the pick is detoured. The console's FidelityFX code is
    // never called.
    for (symbol, entry) in imports {
        image.hook_import(DLL, symbol, entry)?;
        tracing::debug!("hook: {symbol} (CLANCY_UPSCALER)");
    }
    if crate::hooks::upscaler_mode(image.base(), &mode) {
        // Frame generation goes by the upscaler dispatch's inputs.
        crate::hooks::camera_source(hash, image.base());
        // Each generator's answer: NGX's where DLSS's prepare made it
        // ready, AMD's where its runtime loads (`clancy_hle::ffx::prepare`).
        for line in clancy_hle::dlssfg::prepare() {
            println!("dlss           {line}");
        }
    }
    Ok(())
}

/// What to say where neither the `fsr` nor the `dlss` folder is in
/// `exe_dir` (clancy.exe's): an UPDATE package extracted into a new folder
/// has neither, and then no upscaler or frame generation of the layer's.
fn runtimes_hint(exe_dir: &Path) -> Option<&'static str> {
    (!exe_dir.join("fsr").is_dir() && !exe_dir.join("dlss").is_dir()).then_some(
        "neither an fsr nor a dlss folder is beside clancy.exe: the FULL package carries both, the UPDATE package neither (it goes over a FULL install)",
    )
}

#[cfg(test)]
mod runtimes_hint_tests {
    /// #4191: the UPDATE package alone has no `fsr` folder.
    #[test]
    fn the_hint_is_given_only_where_both_folders_are_missing() {
        let dir = std::env::temp_dir().join(format!("clancy-runtimes-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::runtimes_hint(&dir).is_some());
        std::fs::create_dir_all(dir.join("fsr")).unwrap();
        assert!(super::runtimes_hint(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The debugging aids (README): scheduled stack dumps.
#[cfg(feature = "diagnostics")]
fn diagnostics() {
    clancy_loader::dump_stacks_on_schedule();
    clancy_hle::modules::audio::timing_probe();
}

/// DLLs the host or our runtime provide are never taken from the title.
fn title_dll(host: &clancy_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !clancy_hle::registry().iter().any(|m| m.serves(dll))
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
struct LateDlls {
    host: clancy_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: clancy_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, clancy_loader::LoadedImage)>>,
    lock: LoaderLock,
}

impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, clancy_loader::BindReport),
    ) -> Result<Option<usize>> {
        use clancy_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new = clancy_loader::load_title_dll(
                    file,
                    &self.title_dir,
                    &self.cache_dir,
                    &wanted,
                )?;
                let hle = clancy_hle::HleResolver::new(self.host.clone());
                let old = clancy_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = clancy_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                // As at startup: Bink imports of DLLs loaded later too.
                let resolver = clancy_hle::modules::bink::SkipMovies { inner: &resolver };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        // Released on every path out of `hold`, including a panicking `f`:
        // otherwise a panic inside a DLL load leaves the count at 1 and the
        // owner at a dead thread, and every later `hold` waits forever.
        struct Release<'a>(&'a LoaderLock);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                let mut owner = self.0.owner.lock().unwrap_or_else(|e| e.into_inner());
                owner.1 -= 1;
                if owner.1 == 0 {
                    owner.0 = None;
                    self.0.free.notify_one();
                }
            }
        }
        let _release = Release(self);
        f()
    }
}

#[cfg(test)]
mod loader_lock_tests {
    use super::LoaderLock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    /// A panicking closure inside `hold` must not leak the lock: later
    /// `hold`s from other threads must still get in (pre-fix they hang,
    /// because the owner stays `Some(dead thread)` and the count at 1).
    #[test]
    fn hold_releases_the_lock_when_the_closure_panics() {
        let lock = Arc::new(LoaderLock::default());
        let panicked = {
            let lock = lock.clone();
            // Keep the panic message out of the test log.
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let result = std::thread::spawn(move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lock.hold(|| panic!("dll load failed"))))
            })
            .join()
            .expect("the worker thread itself must not panic");
            std::panic::set_hook(hook);
            result
        };
        assert!(panicked.is_err(), "the panic must propagate out of hold");

        let counter = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let lock = lock.clone();
            let counter = counter.clone();
            std::thread::spawn(move || {
                lock.hold(|| {
                    counter.fetch_add(1, Ordering::SeqCst);
                });
                let _ = tx.send(());
            })
        };
        // Fail rather than hang if the lock leaked.
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "hold() deadlocked after a panicking load"
        );
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        let _ = worker.join();
    }
}

/// What `CLANCY_PROMPTS` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptsAsked {
    /// `auto`, and unset, empty or unknown: chosen at start.
    Auto,
    /// `xbox`: the title's own prompts.
    Xbox,
    /// Any other value ([`clancy_game::prompts::PROMPT_WORDS`]): its look.
    Forced(clancy_game::prompts::Style),
}

/// `CLANCY_PROMPTS`, as [`clancy_core::switch::word_in`] reads it, any word of
/// [`clancy_game::prompts::PROMPT_WORDS`].
fn prompts_asked(value: Option<&std::ffi::OsStr>) -> PromptsAsked {
    use clancy_game::prompts::{PROMPT_WORDS, forced_style, prompts_value};
    let words: Vec<&str> = PROMPT_WORDS.iter().map(|&(word, _)| word).collect();
    match clancy_core::switch::word_in("CLANCY_PROMPTS", value, &words).and_then(prompts_value) {
        Some("xbox") => PromptsAsked::Xbox,
        Some(value) => forced_style(value).map_or(PromptsAsked::Auto, PromptsAsked::Forced),
        None => PromptsAsked::Auto,
    }
}

/// The prompt style `CLANCY_PROMPTS=auto` picks, once at start: key caps when
/// mouse & keyboard is asked for (`CLANCY_CONTROLS=mnk`) or no controller is
/// connected, PS5 or PS4 symbols for a DualSense or DualShock 4, Steam Deck
/// labels on a Deck, else the stock Xbox prompts (`None`).
fn auto_prompt_style() -> Option<clancy_game::prompts::Style> {
    use clancy_hle::modules::gameinput::{self, mouse::ControlsMode};
    let mode = gameinput::mouse::controls_mode();
    let style = pick_prompt_style(
        mode,
        gameinput::playstation_pad_kind,
        gameinput::on_steam_deck(),
        gameinput::xinput_pad_present,
    );
    tracing::info!(
        controls = match mode {
            ControlsMode::Mnk => "mnk",
            ControlsMode::Pad => "pad",
            ControlsMode::Auto => "auto",
        },
        style = style.map_or("Xbox", clancy_game::prompts::Style::described),
        "prompts: CLANCY_PROMPTS=auto picked the button style"
    );
    style
}

/// What `CLANCY_PROMPTS=auto` shows for the last device used: each pad told
/// apart by its look; until any input, `at_start`. A pad not told apart
/// (an XInput pad, another SDL pad) keeps a PS5, PS4 or Steam Deck look
/// chosen at the start (a remapper or Steam Input shows that pad as an
/// XInput one), else shows the stock Xbox prompts. So does a pad with an
/// Xbox 360 id: the virtual 360 pad a PlayStation pad's remapper makes has
/// one, and is read beside the PlayStation pad itself.
fn follow_last_input(
    last: Option<clancy_hle::modules::gameinput::LastInput>,
    at_start: Option<clancy_game::prompts::Style>,
) -> Option<clancy_game::prompts::Style> {
    use clancy_game::prompts::Style;
    use clancy_hle::modules::gameinput::LastInput;
    match last {
        None => at_start,
        Some(LastInput::KeyboardMouse) => Some(Style::KeyCaps),
        Some(LastInput::PlayStationPad) => Some(Style::PlayStation),
        Some(LastInput::PlayStation4Pad) => Some(Style::PlayStation4),
        Some(LastInput::NintendoPad) => Some(Style::Nintendo),
        Some(LastInput::SteamDeckPad) => Some(Style::SteamDeck),
        Some(input @ (LastInput::Pad | LastInput::Xbox360Pad)) => {
            let kept = at_start
                .filter(|style| matches!(style, Style::PlayStation | Style::PlayStation4 | Style::SteamDeck));
            match input {
                LastInput::Xbox360Pad => kept.or(Some(Style::Xbox360)),
                _ => kept,
            }
        }
    }
}

/// [`auto_prompt_style`]'s choice; the pad checks are asked only when needed
/// (an empty XInput slot is slow to answer).
fn pick_prompt_style(
    mode: clancy_hle::modules::gameinput::mouse::ControlsMode,
    playstation_pad: impl FnOnce() -> Option<clancy_hle::modules::gameinput::LastInput>,
    on_steam_deck: bool,
    xinput_pad: impl FnOnce() -> bool,
) -> Option<clancy_game::prompts::Style> {
    use clancy_game::prompts::Style;
    use clancy_hle::modules::gameinput::{LastInput, mouse::ControlsMode};
    if mode == ControlsMode::Mnk {
        return Some(Style::KeyCaps);
    }
    match playstation_pad() {
        Some(LastInput::PlayStation4Pad) => Some(Style::PlayStation4),
        Some(_) => Some(Style::PlayStation),
        None if on_steam_deck => Some(Style::SteamDeck),
        None if mode == ControlsMode::Pad || xinput_pad() => None,
        None => Some(Style::KeyCaps),
    }
}

#[cfg(test)]
mod prompt_style_tests {
    use super::{PromptsAsked, follow_last_input, pick_prompt_style, prompts_asked};
    use clancy_game::prompts::Style;
    use clancy_hle::modules::gameinput::LastInput;
    use clancy_hle::modules::gameinput::mouse::ControlsMode;
    use std::ffi::OsStr;

    #[test]
    fn prompts_variable_maps_each_word_to_its_style() {
        let asked = |v: &str| prompts_asked(Some(OsStr::new(v)));
        assert_eq!(prompts_asked(None), PromptsAsked::Auto, "unset");
        assert_eq!(asked("auto"), PromptsAsked::Auto);
        for v in ["xbox", "series", "xbox-series", "xbox-one", " XBOX "] {
            assert_eq!(asked(v), PromptsAsked::Xbox, "{v:?}");
        }
        let forced: &[(Style, &[&str])] = &[
            (Style::PlayStation, &["playstation", "ps", "ps5", "playstation5", "dualsense", " PS "]),
            (Style::PlayStation4, &["ps4", "playstation4", "dualshock4", "ds4", "DualShock", " PS4 "]),
            (Style::Xbox360, &["xbox360", "xbox-360", "x360", "360", "Xbox360\r"]),
            (Style::Nintendo, &["nintendo", "switch", "switch-pro", " Nintendo "]),
            (Style::SteamDeck, &["steamdeck", "steam-deck", "deck", "SteamDeck"]),
            (Style::KeyCaps, &["keys", "keycaps", "keyboard", "kb", "mnk", "Keys\r"]),
        ];
        for &(style, words) in forced {
            for v in words {
                assert_eq!(asked(v), PromptsAsked::Forced(style), "{v:?}");
            }
        }
    }

    #[test]
    fn prompts_variable_reads_empty_and_unknown_as_auto() {
        for v in ["", "key", "playstation3", "xbox1", "steam", "1"] {
            let asked = prompts_asked(Some(OsStr::new(v)));
            assert_eq!(asked, PromptsAsked::Auto, "{v:?}");
        }
    }

    #[test]
    fn mouse_and_keyboard_asked_for_shows_key_caps_even_with_pads() {
        let ps = || Some(LastInput::PlayStationPad);
        assert_eq!(pick_prompt_style(ControlsMode::Mnk, ps, true, || true), Some(Style::KeyCaps));
    }

    #[test]
    fn a_dualsense_shows_ps5_symbols_and_a_dualshock_4_ps4_symbols() {
        for mode in [ControlsMode::Auto, ControlsMode::Pad] {
            for on_deck in [false, true] {
                let five = pick_prompt_style(mode, || Some(LastInput::PlayStationPad), on_deck, || false);
                assert_eq!(five, Some(Style::PlayStation));
                let four = pick_prompt_style(mode, || Some(LastInput::PlayStation4Pad), on_deck, || true);
                assert_eq!(four, Some(Style::PlayStation4));
            }
        }
    }

    #[test]
    fn a_steam_deck_shows_its_labels_at_the_start() {
        for mode in [ControlsMode::Auto, ControlsMode::Pad] {
            for xinput in [false, true] {
                assert_eq!(pick_prompt_style(mode, || None, true, || xinput), Some(Style::SteamDeck));
            }
        }
    }

    #[test]
    fn xbox_pad_or_pad_mode_keeps_xbox_prompts() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || None, false, || true), None);
        assert_eq!(pick_prompt_style(ControlsMode::Pad, || None, false, || false), None);
    }

    #[test]
    fn auto_prompts_follow_the_last_device_used() {
        let starts = [
            None,
            Some(Style::KeyCaps),
            Some(Style::PlayStation),
            Some(Style::PlayStation4),
            Some(Style::Nintendo),
            Some(Style::SteamDeck),
        ];
        for at_start in starts {
            assert_eq!(follow_last_input(None, at_start), at_start, "nothing used yet");
            for (input, style) in [
                (LastInput::KeyboardMouse, Style::KeyCaps),
                (LastInput::PlayStationPad, Style::PlayStation),
                (LastInput::PlayStation4Pad, Style::PlayStation4),
                (LastInput::NintendoPad, Style::Nintendo),
                (LastInput::SteamDeckPad, Style::SteamDeck),
            ] {
                assert_eq!(follow_last_input(Some(input), at_start), Some(style), "{input:?} {at_start:?}");
            }
            // A pad not told apart keeps a PlayStation or Deck look of the start.
            let kept = matches!(at_start, Some(Style::PlayStation | Style::PlayStation4 | Style::SteamDeck));
            assert_eq!(
                follow_last_input(Some(LastInput::Pad), at_start),
                at_start.filter(|_| kept),
                "{at_start:?}"
            );
            // So does a pad with an Xbox 360 id (a remapper's virtual 360 pad beside
            // the PlayStation pad); otherwise it shows the 360 look.
            assert_eq!(
                follow_last_input(Some(LastInput::Xbox360Pad), at_start),
                if kept { at_start } else { Some(Style::Xbox360) },
                "{at_start:?}"
            );
        }
        assert_eq!(follow_last_input(Some(LastInput::Pad), Some(Style::Nintendo)), None);
    }

    #[test]
    fn no_controller_shows_key_caps() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || None, false, || false), Some(Style::KeyCaps));
    }

    #[test]
    fn mnk_never_asks_about_pads() {
        let style = pick_prompt_style(
            ControlsMode::Mnk,
            || panic!("PlayStation check asked"),
            false,
            || panic!("XInput check asked"),
        );
        assert_eq!(style, Some(Style::KeyCaps));
    }

    #[test]
    fn a_playstation_pad_or_a_deck_never_asks_xinput() {
        let ps = pick_prompt_style(ControlsMode::Auto, || Some(LastInput::PlayStationPad), false, || panic!("asked"));
        assert_eq!(ps, Some(Style::PlayStation));
        let deck = pick_prompt_style(ControlsMode::Auto, || None, true, || panic!("asked"));
        assert_eq!(deck, Some(Style::SteamDeck));
    }
}

/// The start options chosen in the settings menu (its own file beside the
/// title's settings file, `clancy_hle::settings`): each variable the
/// environment does not set (or sets blank) is set from it, each budget the command line
/// does not give is taken from it. Run before the advisor, mods and title; files are written
/// (the old borderless option moved) only for a run of the title (`execute`).
pub fn menu_choices(exe: &Path, stream: Option<u64>, card: Option<u64>, execute: bool) -> (Option<u64>, Option<u64>) {
    let settings = clancy_core::Config::load().ok().and_then(|cfg| {
        let title_dir = exe.parent().unwrap_or(Path::new("."));
        let manifest = std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
        let title = clancy_hle::runtime::Title::from_manifest(&manifest);
        let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id)).ok()?;
        Some(storage.with_file_name("settings.ini"))
    });
    // The window's display mode, from the first place that says one (the variable, the old
    // variable, the menu's row, the settings file's old option, read once):
    // `clancy_hle::settings::display_mode_at_start`.
    if let Some((mode, by_menu)) = clancy_hle::settings::display_mode_at_start(settings.as_deref(), execute).variable() {
        // SAFETY: at the start, before any thread of ours reads the environment.
        unsafe { std::env::set_var("CLANCY_DISPLAY_MODE", mode) };
        if by_menu {
            clancy_hle::settings::set_by_menu("CLANCY_DISPLAY_MODE");
            println!("settings       menu: CLANCY_DISPLAY_MODE={mode}");
        } else {
            println!("display mode   CLANCY_DISPLAY_MODE={mode}, from CLANCY_BORDERLESS");
        }
    }
    let Some(settings) = settings else { return (stream, card) };
    // Before the mods' loading picks a frame generation backend (`mods::load_all`): XeSS asked for by the file.
    if let (Some(generator), count) = clancy_hle::settings::frame_generation_at_start(&settings) {
        println!("settings       frame generator {generator} and frame generation {count:?} known at the start");
    }
    let value = clancy_hle::settings::menu_reader(&settings);
    let vars: [(&str, &'static str, fn(&str) -> Option<&'static str>); 19] = [
        ("output", "CLANCY_HDR", |v| (v == "1").then_some("1")),
        ("controls", "CLANCY_CONTROLS", |v| match v {
            "mnk" => Some("mnk"),
            "pad" => Some("pad"),
            _ => None,
        }),
        ("prompts", "CLANCY_PROMPTS", clancy_game::prompts::prompts_value),
        ("ds_triggers", "CLANCY_DS_TRIGGERS", |v| match v {
            "0" => Some("0"),
            "1" => Some("1"),
            _ => None,
        }),
        ("ds_trigger_strength", "CLANCY_DS_TRIGGER_STRENGTH", |v| match v {
            "medium" => Some("medium"),
            "weak" => Some("weak"),
            "off" => Some("off"),
            _ => None,
        }),
        ("ds_lightbar", "CLANCY_DS_LIGHTBAR", |v| match v {
            "off" => Some("off"),
            "blue" => Some("blue"),
            "red" => Some("red"),
            "amber" => Some("amber"),
            "magenta" => Some("magenta"),
            "white" => Some("white"),
            _ => None,
        }),
        ("ds_haptics", "CLANCY_DS_HAPTICS", |v| match v {
            "0" => Some("0"),
            "1" => Some("1"),
            _ => None,
        }),
        ("haptics_gain", "CLANCY_HAPTICS_GAIN_DB", |v| match v {
            "0" => Some("0"),
            "4" => Some("4"),
            "6" => Some("6"),
            "8" => Some("8"),
            "10" => Some("10"),
            "12" => Some("12"),
            "14" => Some("14"),
            _ => None,
        }),
        ("mfg_unlocker", "CLANCY_MFG_UNLOCKER", |v| (v == "1").then_some("1")),
        ("fg_backend", "CLANCY_FG_BACKEND", |v| (v == "streamline").then_some("streamline")),
        ("perf_overlay", "CLANCY_PERF_OVERLAY", |v| match v {
            "mini" => Some("mini"),
            "1" | "medium" => Some("medium"),
            _ => None,
        }),
        ("advisor", "CLANCY_NO_ADVISOR", |v| (v == "0").then_some("1")),
        ("perf_warnings", "CLANCY_PERF_WARNINGS", |v| (v == "0").then_some("0")),
        ("stretch", "CLANCY_STRETCH", |v| (v == "1").then_some("1")),
        ("panel_corner", "CLANCY_PANEL_CORNER", |v| match v {
            "top-right" => Some("top-right"),
            "bottom-left" => Some("bottom-left"),
            "bottom-right" => Some("bottom-right"),
            _ => None,
        }),
        ("panel_opacity", "CLANCY_PANEL_OPACITY", |v| match v {
            "0" => Some("0"),
            "25" => Some("25"),
            "75" => Some("75"),
            "100" => Some("100"),
            _ => None,
        }),
        ("panel_small_detail", "CLANCY_PANEL_SMALL_DETAIL", |v| (v == "0").then_some("0")),
        ("panel_scale", "CLANCY_PANEL_SCALE", |v| match v {
            "50" => Some("50"),
            "60" => Some("60"),
            "70" => Some("70"),
            "80" => Some("80"),
            "90" => Some("90"),
            "110" => Some("110"),
            "120" => Some("120"),
            "130" => Some("130"),
            "140" => Some("140"),
            "150" => Some("150"),
            _ => None,
        }),
        ("panel_color", "CLANCY_PANEL_COLOR", |v| match v {
            "plum" => Some("plum"),
            "graphite" => Some("graphite"),
            "navy" => Some("navy"),
            "petrol" => Some("petrol"),
            "forest" => Some("forest"),
            "wine" => Some("wine"),
            "violet" => Some("violet"),
            "brown" => Some("brown"),
            "midnight" => Some("midnight"),
            _ => None,
        }),
    ];
    for (key, var, to) in vars {
        if clancy_hle::settings::env_chooses(std::env::var_os(var).as_deref()) {
            continue;
        }
        if let Some(to) = value(key).as_deref().and_then(to) {
            // SAFETY: at the start, before any thread of ours reads the environment.
            unsafe { std::env::set_var(var, to) };
            clancy_hle::settings::set_by_menu(var);
            println!("settings       menu: {var}={to}");
        }
    }
    let budget = |key: &str| value(key).and_then(|v| crate::parse_budget_mb(&v).ok());
    (stream.or_else(|| budget("stream_budget")), card.or_else(|| budget("card_budget")))
}
/// `CLANCY_TITLE_WATCHDOG=0`: the title's watchdog is told to quit. It ends
/// the process when its heartbeat has not changed for 30 one-second ticks,
/// by writing to address 0 (`+0x23cf683`, which reads as a crash); clancy
/// feeds the heartbeat while a draw waits for its pipeline, but a stall
/// elsewhere (stream-in, a long driver call) still trips it. In
/// another build every run on an RTX 5060 Laptop that ended at
/// `+0x23cf683` had stood 30 s with its frames stopped first. The flag is
/// set again every half second, as the title may clear it while it starts.
/// Off by default: with it a real hang stays a hang instead of ending.
struct QuietTitleWatchdog {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for QuietTitleWatchdog {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(worker) = self.worker.take() {
            // Wake the worker immediately; joining guarantees it can no longer
            // touch the mapped image when run returns and drops it.
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn quiet_title_watchdog(base: usize, hash: &blake3::Hash) -> Option<QuietTitleWatchdog> {
    if !std::env::var("CLANCY_TITLE_WATCHDOG").is_ok_and(|v| v.trim() == "0") {
        return None;
    }
    let Some(flag) = clancy_loader::watchdog_quit_flag(base, hash) else {
        eprintln!(
            "CLANCY_TITLE_WATCHDOG=0: the title's watchdog is not where it is in 1.0.2.1; left alone"
        );
        return None;
    };
    eprintln!("CLANCY_TITLE_WATCHDOG=0: the title's 30 s watchdog is told to quit");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_stop = std::sync::Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("clancy-watchdog-off".to_owned())
        .spawn(move || {
            // SAFETY: the guard joins this worker before the mapped image is
            // dropped, so this writable byte remains valid for the worker's life.
            let byte = unsafe { &*(flag as *const std::sync::atomic::AtomicU8) };
            while !worker_stop.load(std::sync::atomic::Ordering::Acquire) {
                byte.fetch_or(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::park_timeout(std::time::Duration::from_millis(500));
            }
        });
    match worker {
        Ok(worker) => Some(QuietTitleWatchdog {
            stop,
            worker: Some(worker),
        }),
        Err(error) => {
            eprintln!(
                "CLANCY_TITLE_WATCHDOG=0: the title's watchdog could not be told to quit: {error}"
            );
            None
        }
    }
}

#[cfg(test)]
mod quiet_title_watchdog_tests {
    use super::QuietTitleWatchdog;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn dropping_the_guard_stops_and_joins_its_worker() {
        let stop = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_finished = Arc::clone(&finished);
        let worker = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::park();
            }
            worker_finished.store(true, Ordering::Release);
        });

        drop(QuietTitleWatchdog {
            stop,
            worker: Some(worker),
        });
        assert!(finished.load(Ordering::Acquire));
    }
}

/// The title's `clzero` zeroing loops done by stores of ours where the
/// processor has no `clzero` and `CLANCY_ZERO_LOOPS` asks
/// (`clancy_loader::zeroloops`): one exception a loop otherwise.
fn zero_loops(image: &clancy_loader::LoadedImage) {
    if !clancy_loader::zeroloops::wanted() {
        return;
    }
    const EXECUTE: u32 = 0x2000_0000;
    let base = image.base();
    let info = image.info();
    let ranges: Vec<(usize, usize)> = info
        .sections
        .iter()
        .filter(|s| s.characteristics & EXECUTE != 0)
        .map(|s| (base + s.rva as usize, s.virtual_size as usize))
        .collect();
    // SAFETY: the image's executable sections, mapped at `base`; no title
    // code runs yet.
    match unsafe { clancy_loader::zeroloops::patch(base, info.size_of_image as usize, &ranges) } {
        Ok((patched, refused)) => tracing::info!(
            patched,
            refused,
            "console instructions: the title's clzero loops done by stores of ours (CLANCY_ZERO_LOOPS)"
        ),
        Err(e) => tracing::warn!("console instructions: clzero loops not patched: {e}"),
    }
}

/// The title's `insertq`, `monitorx` and `mwaitx` replaced where each first faults, on a
/// processor without them (`clancy_loader::console_patch`, `CLANCY_CONSOLE_INSN_PATCH`): one
/// exception an execution otherwise. And the counts of the console instructions in the log
/// (`CLANCY_LOG_CONSOLE_FAULTS`).
fn console_instructions(image: &clancy_loader::LoadedImage) {
    let on = clancy_loader::console_patch::install(image.base(), image.info().size_of_image as usize);
    let what = match (on.insertq, on.waits) {
        (true, true) => Some("insertq, monitorx and mwaitx"),
        (true, false) => Some("insertq"),
        (false, true) => Some("monitorx and mwaitx"),
        (false, false) => None,
    };
    if let Some(what) = what {
        tracing::info!("console instructions: {what} replaced where each first faults (CLANCY_CONSOLE_INSN_PATCH)");
    }
    if let Some(why) = on.insertq_refused {
        tracing::warn!("console instructions: insertq stays emulated: {why}");
    }
    clancy_loader::console_patch::start_report();
}

/// Keeps the screen and the PC awake while the game runs: Windows counts only the keyboard and
/// the mouse as someone being there, so a player on a controller saw the screen go dark and the
/// PC sleep mid-game. The request belongs to the thread that makes it and ends with it, so a
/// thread of its own makes it and stays; it ends with the process. `CLANCY_KEEP_DISPLAY_ON=0`
/// leaves Windows' own timers alone.
fn keep_display_on() {
    if std::env::var("CLANCY_KEEP_DISPLAY_ON").is_ok_and(|v| matches!(v.trim(), "0" | "off")) {
        return;
    }
    let made = std::thread::Builder::new().name("keep display on".into()).spawn(|| {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        // SAFETY: flags only; the call has no pointers.
        let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
        if before == 0 {
            tracing::warn!("display: Windows did not take the request to keep the screen on");
            return;
        }
        tracing::info!("display: the screen and the PC stay awake while the game runs (CLANCY_KEEP_DISPLAY_ON=0: Windows' timers)");
        loop {
            std::thread::park();
        }
    });
    if let Err(e) = made {
        tracing::warn!("display: no thread to keep the screen on: {e}");
    }
}
