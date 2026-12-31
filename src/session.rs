use system_omega::control::Playback;
mod frontend;
pub(crate) mod menu;
use crate::{
    persistence::{SceneState, Storage},
    text_output::Output,
};
use frontend::{Destination, Front, Navigation};
use menu::{HISTORY_BIT, LOAD_BIT, SAVE_BIT, SETTINGS_BIT, menu_bit};
const NOTEBOOK_BIT: u32 = 16;
const REPLAY_VOICE_BIT: u32 = 128;
const OMEGA_QUICK_SAVE: u32 = 512;
const OMEGA_QUICK_LOAD: u32 = 1024;
const SYSTEM_BIT: u32 = 32;
const E1_RIGHT_BIT: u32 = 256;
const HIDE_BIT: u32 = 64;

use crate::{
    Game,
    audio::Music,
    render::{self, Renderer},
    vm::{Dialect, Event, Fault, Input, Machine, Program},
};
use roukaku_media_core::Extent2D;
use shinki_emu_abi as abi;
use shinki_emu_sdk::{
    StageCanvas,
    host_audio::HostAudioSink,
    native::{NativeFailure as Failure, ServiceContext, lease_cpu, pump::CommandPump},
    native_input,
    runtime::{AudioSink, KeyCode, KeyState, PointerButton, RuntimeEvent},
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const OUTPUT_EPOCH: u64 = 1;
const INITIAL_CONTEXT: u64 = 1;

enum Command {
    Input(u64, Vec<RuntimeEvent>),
    Pause(bool),
    Menu(u32),
    Wake,
}

struct Published {
    generation: u64,
    timestamp_ns: u64,
    pixels: Arc<Vec<u8>>,
}

struct Shared {
    services: Arc<ServiceContext>,
    window_id: AtomicU64,
    menu: AtomicU32,
    audio: HostAudioSink,
    state: AtomicU32,
    failure: OnceLock<Failure>,
    published: Mutex<Option<Published>>,
}

// GPU targets are owned and destroyed on the script worker, never across threads.
struct Worker {
    shared: Arc<Shared>,
    #[cfg(not(target_arch = "wasm32"))]
    gpu: Option<render::gpu::Hosted>,
}

impl std::ops::Deref for Worker {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.shared
    }
}

impl Worker {
    fn hosted(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.gpu.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    fn renderer(&self, game: &Game) -> Result<Renderer, String> {
        let renderer = Renderer::new(&game.root, game.dialect)?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(gpu) = &self.gpu {
            return Ok(renderer.with_output(gpu));
        }
        Ok(renderer)
    }
}

struct Session {
    hosted: bool,
    callback: Option<abi::CallbackV1>,
    replies: menu::Replies,
    shared: Arc<Shared>,
    surface: abi::SurfaceInfo,
    canvas: StageCanvas,
    leases: Arc<AtomicUsize>,
    commands: SyncSender<Command>,
    worker: JoinHandle<()>,
}

impl Session {
    fn send(&self, command: Command) -> Result<(), Failure> {
        if self.shared.services.is_cancelled() {
            return Err(cancelled());
        }
        self.commands.try_send(command).map_err(|err| match err {
            TrySendError::Full(_) => Failure::new(abi::CAPACITY, "IG_QUEUE", "input queue full"),
            TrySendError::Disconnected(_) => {
                self.shared.failure.get().cloned().unwrap_or_else(cancelled)
            }
        })
    }

    fn cancel(&self) {
        self.shared.services.cancel();
        let _ = self.shared.audio.cancel();
        // A full queue already wakes the pump.
        let _ = self.commands.try_send(Command::Wake);
    }
}

/// The host keeps the cancellation service alive until close returns.
pub(crate) unsafe fn open(
    game: Game,
    request: &abi::OpenRequest,
    save_root: Option<std::path::PathBuf>,
) -> Result<abi::OpenResult, String> {
    let size = render::extent(game.dialect);
    let extent = Extent2D::new(size.width, size.height);
    let raster = match request.render_extent {
        abi::Extent {
            width: 0,
            height: 0,
        } => extent,
        value => Extent2D::new(value.width, value.height),
    };
    let canvas = StageCanvas::new(extent, raster).map_err(|_| "invalid stage extent")?;
    #[cfg(not(target_arch = "wasm32"))]
    let host = unsafe { shinki_emu_sdk::gpu_scene::GpuSceneHost::from_request(request) }
        .map_err(|_| "invalid GPU scene service")?;
    let surface = abi::SurfaceInfo {
        kind: abi::SURFACE_CPU,
        pixel_format: abi::PIXEL_RGBA8,
        color: abi::COLOR_SRGB,
        alpha: abi::ALPHA_OPAQUE,
        rows: abi::ROWS_TOP_DOWN,
        logical: size,
        raster: size,
        stride: u64::from(size.width) * 4,
    };
    let audio = unsafe { HostAudioSink::from_request(request) }
        .map_err(|_| "invalid host audio output")?
        .ok_or("host audio output required")?;
    crate::audio::configure(&audio)?;
    let shared = Arc::new(Shared {
        audio,
        window_id: AtomicU64::new(1),
        menu: AtomicU32::new(0),
        services: Arc::new(ServiceContext {
            session: request.session_epoch,
            epoch: AtomicU64::new(INITIAL_CONTEXT),
            cancelled: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            text: (request.host.text.request.is_some()
                && unsafe { request.async_text() }
                    .map_err(|_| "invalid text service")?
                    .is_none())
            .then_some(request.host.text),
            window: request.host.window.request.map(|_| request.host.window),
            host_cancel: Some(request.host.cancellation),
        }),
        state: AtomicU32::new(abi::SESSION_RUNNING),
        failure: OnceLock::new(),
        published: Mutex::new(None),
    });
    let callback = unsafe { abi::CallbackV1::from_request(request) }
        .map_err(|_| "invalid callback service")?;
    let output = unsafe { Output::new(request, shared.services.clone()) }?;
    let (commands, receiver) = sync_channel(32);
    // Parse on the worker so that Program borrows its own script storage throughout playback.
    let (ready, startup) = sync_channel(0);
    let worker_shared = Arc::clone(&shared);
    let worker = thread::Builder::new()
        .name("ig-script".into())
        .spawn(move || {
            let shared = worker_shared;
            let result = catch_unwind(AssertUnwindSafe(|| {
                let pump = CommandPump::new(receiver, Duration::from_millis(8));
                let worker = Worker {
                    shared: shared.clone(),
                    #[cfg(not(target_arch = "wasm32"))]
                    gpu: render::gpu::Hosted::open(host, canvas)?,
                };
                run(&worker, game, pump, ready, save_root, output)
            }));
            shared.services.invalidate();
            let failure = match result {
                Ok(Ok(())) => None,
                Ok(Err(message)) => Some(Failure::new(abi::CORE_ERROR, "IG_SCRIPT", message)),
                Err(_) => Some(panicked()),
            };
            let state = if let Some(failure) = failure {
                let _ = shared.failure.set(failure);
                abi::SESSION_FAILED
            } else {
                abi::SESSION_FINISHED
            };
            shared.state.store(state, Ordering::Release);
        })
        .map_err(|_| "could not start script worker")?;
    let mut session = Session {
        hosted: false,
        callback,
        replies: Default::default(),
        shared,
        surface,
        canvas,
        leases: Arc::new(AtomicUsize::new(0)),
        commands,
        worker,
    };
    let hosted = startup.recv();
    if hosted.is_err() || session.shared.services.is_cancelled() {
        session.cancel();
        session
            .worker
            .join()
            .map_err(|_| "script worker panicked")?;
        return Err(match session.shared.failure.get() {
            Some(failure) => {
                let diagnostic = failure.diagnostic();
                String::from_utf8_lossy(&diagnostic.message[..diagnostic.message_len as usize])
                    .into_owned()
            }
            None => "session cancelled".into(),
        });
    }
    session.hosted = hosted.unwrap();
    if session.hosted {
        session.surface.raster = abi::Extent {
            width: raster.width,
            height: raster.height,
        };
        session.surface.stride = u64::from(raster.width) * 4;
    } else {
        session.canvas = StageCanvas::new(extent, extent).map_err(|_| "invalid logical extent")?;
    }
    let surface = session.surface;
    Ok(abi::OpenResult {
        session: Box::into_raw(Box::new(session)).cast(),
        context_epoch: INITIAL_CONTEXT,
        output_epoch: OUTPUT_EPOCH,
        surface,
    })
}

fn fault(error: Fault) -> String {
    format!("{error:?}")
}

// Reveal/cursor frames share hit targets. Any intervening menu, load or
// other publication ends that interval before the next reveal can extend it.
fn refresh_line_input(command: &mut Option<Command>, generation: u64, first: &mut u64, last: u64) {
    if last != generation {
        *first = generation;
    } else if let Some(Command::Input(displayed, _)) = command
        && (*first..generation).contains(displayed)
    {
        *displayed = generation;
    }
}

fn publish_frame(
    shared: &Worker,
    start: Instant,
    generation: &mut u64,
    pixels: Arc<Vec<u8>>,
) -> Result<(), String> {
    *generation = generation
        .checked_add(1)
        .ok_or("frame generation overflow")?;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(gpu) = &shared.gpu {
        gpu.publish(*generation, &pixels)?;
    }
    *shared.published.lock().unwrap() = Some(Published {
        generation: *generation,
        timestamp_ns: u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
        pixels,
    });
    Ok(())
}

struct Prepared {
    script: crate::Script,
    slot: system_epsilon::save::Slot,
    renderer: Renderer,
    scene: SceneState,
}

fn prepare_load(
    storage: &Storage,
    game: &mut Game,
    id: u32,
    music: &mut Music,
    shared: &Worker,
) -> Result<Prepared, String> {
    let (script, slot) = storage.load(game, id)?;
    let mut renderer = shared.renderer(game)?;
    let scene = SceneState::from_slot(&slot)?;
    scene.restore_layers(&mut renderer, &slot)?;
    // Audio stages both decoded tracks before retiring the old output queue.
    music.restore(&game.root, &slot, &shared.audio, &shared.services.cancelled)?;
    Ok(Prepared {
        script,
        slot,
        renderer,
        scene,
    })
}

// Prepare the exact suspended UI before replacing any live audio or state.
fn prepare_omega_renderer(
    shared: &Worker,
    game: &Game,
    script: &crate::Script,
    slot: &system_omega::save::Record,
    now: u64,
) -> Result<Renderer, String> {
    let program = Program::parse(Dialect::O1, script.ordinal, &script.bytes).map_err(fault)?;
    let mut vm = program.start();
    vm.restore_omega(&script.name, slot).map_err(fault)?;
    let event = vm.run(0).map_err(fault)?;
    let state = vm.omega_state().ok_or("missing Omega state")?;
    let mut candidate = shared.renderer(game)?;
    candidate.omega_present(&state.stage, script.encoding, now)?;
    if matches!(event, Event::Text(..)) {
        candidate.omega_page(&state.stage, vm.history(), script.encoding)?;
        candidate.omega_window(
            state.window_alpha(),
            vm.value(system_omega::LILY_REGISTER)
                .ok_or("missing Omega gauge register")?,
        );
    }
    candidate.draw(&event, script.encoding, None, vm.speaker())?;
    Ok(candidate)
}

fn run(
    shared: &Worker,
    mut game: Game,
    mut pump: CommandPump<Command>,
    ready: SyncSender<bool>,
    save_root: Option<std::path::PathBuf>,
    mut output: Output,
) -> Result<(), String> {
    if shared.services.is_cancelled() {
        return Ok(());
    }
    let dialect = game.dialect;
    let storage = Storage::open(&game, save_root.as_deref())?;
    let mut config = dialect
        .epsilon()
        .map(|revision| storage.configuration(revision))
        .transpose()?;
    let mut title = if dialect == Dialect::E2 {
        Some(crate::title::Title::with_config(
            &game.root,
            config.as_ref(),
        )?)
    } else {
        None
    };
    let mut e1_title = if dialect == Dialect::E1 {
        Some(crate::e1_title::Title::new(
            &game.root,
            config.as_ref().unwrap(),
        )?)
    } else {
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(gpu) = &shared.gpu {
        if let Some(title) = &mut title {
            title.gpu = Some(gpu.title());
        }
        if let Some(title) = &mut e1_title {
            title.gpu = Some(gpu.title());
        }
    }
    let mut e1_extra = None;
    let mut e1_catalog = None;
    let mut omega_gallery = None;
    let mut extra = None;
    let mut ready = Some(ready);
    let mut omega_config = None;
    let mut music = Music::default();
    let mut controls = Controls::default();
    let mut generation = 0u64;
    let start = Instant::now();
    'home: loop {
        if shared.services.is_cancelled() {
            return Ok(());
        }
        let mut restore = None;
        let mut omega_restore = None;
        let mut presentation = None;
        let mut machine = Machine::new(dialect);
        let mut replay_flag = None;
        let mut script = if title.is_some() || e1_title.is_some() {
            if let Some(signal) = ready.take()
                && signal.send(shared.hosted()).is_err()
            {
                return Ok(());
            }
            let config = config.as_mut().ok_or("missing E2 configuration")?;
            let mut front = Front {
                shared,
                pump: &mut pump,
                game: &game,
                storage: &storage,
                controls: &mut controls,
                music: &mut music,
                generation: &mut generation,
                start,
            };
            let destination = if let Some(home) = e1_title.as_mut() {
                front.home_e1(home, config, &mut e1_extra)?
            } else {
                front.home(title.as_mut().unwrap(), config, &mut extra)?
            };
            output.invalidate();
            match destination {
                Destination::Start => game.script(b"start.s")?,
                Destination::Replay(name) => game.script(&name)?,
                Destination::E1Replay(name, flag) => {
                    replay_flag = Some(flag);
                    game.script(&name)?
                }
                Destination::Exit => {
                    storage.persist_config(config)?;
                    return Ok(());
                }
                Destination::Load(id) => {
                    match prepare_load(&storage, &mut game, id, &mut music, shared) {
                        Ok(Prepared {
                            script,
                            slot,
                            scene,
                            renderer,
                        }) => {
                            presentation = Some((scene, renderer));
                            restore = Some(slot);
                            script
                        }
                        Err(_) => {
                            if let Some(home) = title.as_mut() {
                                home.resume(&game.root, config)?;
                            }
                            if let Some(home) = e1_title.as_mut() {
                                home.resume(config);
                            }
                            continue 'home;
                        }
                    }
                }
            }
        } else {
            let mut state = match omega_config.take() {
                Some(state) => state,
                None => system_omega::control::State::load(&storage.directory)
                    .map_err(|_| "invalid Omega config")?,
            };
            let mut renderer = shared.renderer(&game)?;
            music.omega_gains(&state, &[]);
            controls.omega_playback = Playback::Manual;
            let mut intro = ready.is_some();
            if let Some(signal) = ready.take() {
                let initial = system_omega::opening::Opening::default().frame().unwrap();
                renderer.omega_opening(initial)?;
                if signal.send(shared.hosted()).is_err() {
                    return Ok(());
                }
            }
            let chosen = loop {
                let mut front = Front {
                    shared,
                    pump: &mut pump,
                    game: &game,
                    storage: &storage,
                    controls: &mut controls,
                    music: &mut music,
                    generation: &mut generation,
                    start,
                };
                if intro {
                    front.omega_opening(&mut renderer, !state.overlay_enabled())?;
                    intro = false;
                }
                if shared.services.is_cancelled() {
                    return Ok(());
                }
                match front.home_omega(&mut renderer, &mut state)? {
                    Destination::Exit => return Ok(()),
                    Destination::Start => break game.script(b"start.s")?,
                    Destination::Load(id) => {
                        if let Ok(slot) = system_omega::save::Record::load(&storage.directory, id)
                            && matches!(slot.state(), 3 | 7)
                            && let Ok(loaded) = game.script(slot.script())
                            && let Ok(candidate) =
                                prepare_omega_renderer(shared, &game, &loaded, &slot, 0)
                            && music
                                .restore_omega_audio(
                                    &game.root,
                                    Some(slot.bgm()),
                                    slot.effects()[1],
                                    &shared.audio,
                                    &shared.services.cancelled,
                                )
                                .is_ok()
                        {
                            omega_restore = Some(slot);
                            renderer = candidate;
                            break loaded;
                        }
                    }
                    Destination::Replay(_) | Destination::E1Replay(..) => unreachable!(),
                }
            };
            machine.omega = Some(state);
            presentation = Some((SceneState::default(), renderer));
            chosen
        };
        if let Some(c) = config.take() {
            music.apply_volume(&c);
            machine.epsilon = Some(system_epsilon::control::State::with_config(c));
            if let Some(index) = replay_flag {
                machine
                    .epsilon
                    .as_mut()
                    .unwrap()
                    .update(system_epsilon::control::Update::Notebook {
                        tag: 0x7a,
                        index,
                        value: 1,
                    })
                    .map_err(|_| "invalid replay flag")?;
            }
        }
        let (mut scene, mut renderer) = match presentation {
            Some(prepared) => prepared,
            None => (SceneState::default(), shared.renderer(&game)?),
        };
        controls.epsilon_playback = Default::default();
        let mut narration = render::narration::Narration::default();
        let mut game_ns = 0u64;
        let replay = extra.is_some() || e1_extra.is_some();
        let speed = machine
            .epsilon
            .as_ref()
            .map_or(50, |s| s.config().as_bytes()[1] as i8);
        narration.set_playback(false, speed);
        'scripts: loop {
            let program = Program::parse(dialect, script.ordinal, &script.bytes).map_err(fault)?;
            let mut vm = program.start_transfer(machine);
            if replay {
                vm.enter_epsilon_replay().map_err(fault)?;
            }
            if let Some(slot) = omega_restore.take() {
                vm.restore_omega(&script.name, &slot).map_err(fault)?;
            }
            let mut restored_text = restore.as_ref().is_some_and(|slot| slot.state() == 3);
            if let Some(slot) = restore.take() {
                vm.restore(&slot).map_err(fault)?;
            }
            let next = loop {
                if shared.services.is_cancelled() {
                    vm.cancel();
                    return Ok(());
                }
                let skipping = dialect == Dialect::O1 && controls.omega_playback == Playback::Skip;
                let event = vm.run_with_skip(4096, skipping).map_err(fault)?;
                // 1001B77E and 1001C4E4 share 10028F80 with native load.
                if skipping && matches!(event, Event::Choice(..) | Event::OmegaRebuild) {
                    controls.omega_playback = Playback::Manual;
                    let state = vm
                        .machine_mut()
                        .omega
                        .as_mut()
                        .ok_or("missing Omega skip state")?;
                    state.present();
                    renderer.omega_present(&state.stage, script.encoding, game_ns / 1_000_000)?;
                    music.restore_omega_audio(
                        &game.root,
                        None,
                        &state.effects[1],
                        &shared.audio,
                        &shared.services.cancelled,
                    )?;
                }
                if let Some(revision) = dialect.epsilon() {
                    scene.observe(&event, revision);
                }
                if let Event::Audio(system_epsilon::audio::Command::Voice { stem, .. }) = event
                    && let Some(state) = vm.epsilon_state()
                {
                    // 475630 / 445010 record the voice name before deciding
                    // whether to replace the current playback object.
                    if controls.skip_voice(state, vm.line_id()) {
                        continue;
                    }
                    let gain = if dialect == Dialect::E1 {
                        state.config().e1_voice_gain_for(stem, state.notebook())
                    } else {
                        state.config().voice_gain(stem)
                    };
                    music.voice_volume(gain);
                }
                let publish =
                    |generation: &mut u64, pixels| publish_frame(shared, start, generation, pixels);
                if let Some(state) = vm.epsilon_state() {
                    renderer.set_day(state.section());
                    if dialect == Dialect::E1 && matches!(event, Event::Text(..)) {
                        let transparency = state
                            .config()
                            .e1_setting(system_epsilon::e1_settings::Setting::Opacity)
                            .map_err(|_| "invalid E1 window transparency")?;
                        renderer.e1_window_alpha =
                            255 - (255 * u16::from(transparency) / 100) as u8;
                    }
                } else if let Some(state) = vm.omega_state()
                    && matches!(event, Event::Text(..))
                {
                    renderer.omega_page(&state.stage, vm.history(), script.encoding)?;
                    renderer.omega_window(
                        state.window_alpha(),
                        vm.value(system_omega::LILY_REGISTER)
                            .ok_or("missing Omega gauge register")?,
                    );
                }
                let mut opacity = 0.0;
                if let Event::Choice(group, options) = &event {
                    let mut seen = [false; 4];
                    if let Some(state) = vm.omega_state() {
                        seen = std::array::from_fn(|i| state.selected(*group as u8, i));
                    } else if let Some(state) = vm.epsilon_state() {
                        for (i, slot) in seen.iter_mut().take(options.len()).enumerate() {
                            *slot = state.seen(*group as usize, i);
                        }
                    }
                    renderer.set_choice_history(seen);
                }
                let mut omega_previous = None;
                let mut reveal = None;
                // Reuse the accepted translation for all redraws of this event.
                // The VM and native saves retain the original encoded strings.
                let mut replacement = None;
                let redraw = |renderer: &mut Renderer,
                              focused,
                              speaker: &[u8],
                              translated: Option<&(String, String)>| {
                    if let Some((name, line)) = translated {
                        renderer.draw(
                            &Event::Text(0, line.as_bytes()),
                            encoding_rs::UTF_8,
                            None,
                            name.as_bytes(),
                        )
                    } else {
                        renderer.draw(&event, script.encoding, focused, speaker)
                    }
                };
                renderer.visible_bytes = usize::MAX;
                if let Event::Text(_, line) = event
                    && let Some(state) = vm.epsilon_state()
                {
                    if !restored_text {
                        renderer.saved_line_count = None;
                    }
                    let speed = state.config().as_bytes()[1];
                    if !restored_text && speed < 100 {
                        let r = system_epsilon::reveal::Reveal::new(
                            state.config().revision(),
                            line,
                            game_ns / 1_000_000,
                            speed,
                        );
                        renderer.visible_bytes = r.visible();
                        if !r.complete() {
                            reveal = Some(r);
                        }
                    }
                    restored_text = false;
                }
                let mut remaining = match &event {
                    Event::Cancelled => return Ok(()),
                    Event::OmegaWindow(command) => {
                        use system_omega::scene::Window;
                        let state = vm.omega_state().ok_or("missing Omega window state")?;
                        match command {
                            Window::Fade { ms, .. } if !skipping && state.overlay_enabled() => {
                                u64::from(*ms) * 1_000_000
                            }
                            Window::Fade { .. } => 0,
                            Window::Mode(_) | Window::Clear => {
                                renderer.omega_page(&state.stage, vm.history(), script.encoding)?;
                                if matches!(command, Window::Clear) {
                                    let frame = if state.stage.vertical {
                                        renderer.omega_page_frame(state.window_alpha(), false)?
                                    } else {
                                        renderer.current_frame()
                                    };
                                    publish(&mut generation, frame)?;
                                }
                                continue;
                            }
                        }
                    }
                    Event::OmegaFlash(flash) => flash.duration_ms() * 1_000_000,
                    Event::OmegaOverlay(None) => {
                        if let Some((_, (_, _, alpha))) = renderer.omega_overlay.take()
                            && alpha != 0
                            && let Some(stage) = vm.omega_state().and_then(|s| s.visible.as_deref())
                        {
                            renderer.omega_present(stage, script.encoding, game_ns / 1_000_000)?;
                            publish(&mut generation, renderer.current_frame())?;
                        }
                        continue;
                    }
                    Event::OmegaOverlay(Some(cmd)) => {
                        let state = vm.omega_state().ok_or("missing Omega state")?;
                        if skipping || !state.overlay_enabled() {
                            0
                        } else {
                            u64::from(cmd.duration) * 1_000_000
                        }
                    }
                    Event::OmegaMotion(command) => {
                        let now = game_ns / 1_000_000;
                        let cleared = if matches!(command, system_omega::motion::Command::Finish) {
                            renderer.omega_motion.finish(true)
                        } else {
                            renderer.omega_motion.apply(*command, now)?;
                            0
                        };
                        if cleared != 0
                            && let Some(state) = vm.machine_mut().omega.as_mut()
                        {
                            for i in 0..10 {
                                if (cleared & (1 << i)) != 0 {
                                    state.stage.actors[i].name.clear();
                                    if let Some(visible) = state.visible.as_mut() {
                                        visible.actors[i].name.clear();
                                    }
                                }
                            }
                        }
                        if matches!(
                            command,
                            system_omega::motion::Command::Play
                                | system_omega::motion::Command::Finish
                        ) {
                            let stage = vm
                                .omega_state()
                                .and_then(|s| s.visible.as_deref())
                                .ok_or("motion without Omega scene")?;
                            renderer.omega_present(stage, script.encoding, now)?;
                            publish(&mut generation, renderer.current_frame())?;
                        }
                        continue;
                    }
                    Event::LilyFeedback(mode) => {
                        renderer.start_lily(*mode, game_ns);
                        continue;
                    }
                    Event::OmegaCredits(credits) => {
                        shared.menu.store(0, Ordering::Release);
                        let skippable = credits
                            .skippable(vm.omega_state().ok_or("missing Omega credit state")?);
                        let mut front = Front {
                            shared,
                            pump: &mut pump,
                            game: &game,
                            storage: &storage,
                            controls: &mut controls,
                            music: &mut music,
                            generation: &mut generation,
                            start,
                        };
                        front.omega_credits(&mut renderer, *credits, skippable)?;
                        continue;
                    }
                    Event::OmegaMovie(movie) => {
                        shared.menu.store(0, Ordering::Release);
                        let state = vm
                            .machine_mut()
                            .omega
                            .as_mut()
                            .ok_or("missing Omega progress")?;
                        if let Some(skippable) =
                            state.begin_movie(*movie, &mut controls.omega_playback)
                        {
                            let mut front = Front {
                                shared,
                                pump: &mut pump,
                                game: &game,
                                storage: &storage,
                                controls: &mut controls,
                                music: &mut music,
                                generation: &mut generation,
                                start,
                            };
                            let source = crate::movie::Movie::omega(&game.root, *movie)?;
                            if !front.play_movie(source, skippable, Some(&renderer))? {
                                return Ok(());
                            }
                            state.finish_movie(*movie);
                        }
                        continue;
                    }
                    Event::OmegaPresent(ms) => {
                        let state = vm.omega_state().ok_or("missing Omega scene")?;
                        let skip = controls
                            .omega_playback
                            .skipping(state, vm.line_id().unwrap_or(0) as u16);
                        let duration = if skip { 0 } else { *ms };
                        for (i, actor) in state
                            .visible
                            .as_ref()
                            .ok_or("missing committed scene")?
                            .actors
                            .iter()
                            .enumerate()
                        {
                            if actor.name.is_empty() {
                                renderer.omega_motion.clear(i);
                            }
                        }
                        let previous = renderer.omega_present(
                            state.visible.as_deref().ok_or("missing committed scene")?,
                            script.encoding,
                            game_ns / 1_000_000,
                        )?;
                        if duration == 0 {
                            publish(&mut generation, renderer.current_frame())?;
                            continue;
                        }
                        omega_previous = Some(previous);
                        u64::from(duration) * 1_000_000
                    }
                    Event::ClickWait(indicator) => {
                        let delay = vm
                            .omega_state()
                            .ok_or("missing Omega wait state")?
                            .auto_delay_ms();
                        let mut front = Front {
                            shared,
                            pump: &mut pump,
                            game: &game,
                            storage: &storage,
                            controls: &mut controls,
                            music: &mut music,
                            generation: &mut generation,
                            start,
                        };
                        front.click_wait(&mut renderer, *indicator, delay)?;
                        vm.resume(Input::Advance).map_err(fault)?;
                        pump.reset_clock();
                        continue;
                    }
                    Event::OmegaAudio(_) | Event::Music(..)
                        if dialect == Dialect::O1
                            && controls.omega_playback == Playback::Skip
                            && music.skip_omega_start(&event) =>
                    {
                        continue;
                    }
                    Event::OmegaWaitEffect(channel) => {
                        if !music.wait_effect(*channel, false) {
                            continue;
                        }
                        0
                    }
                    Event::OmegaAudio(command) => {
                        music.omega_command(
                            &game.root,
                            *command,
                            vm.omega_state().ok_or("missing Omega audio state")?,
                            controls.omega_playback == Playback::Auto,
                            &shared.audio,
                            &shared.services.cancelled,
                        )?;
                        continue;
                    }
                    Event::OmegaGallery(image) => {
                        use system_omega::scene::GalleryImage;
                        let skipping = controls.omega_playback == Playback::Skip;
                        if skipping && *image == GalleryImage::Preload {
                            continue;
                        }
                        let gallery = match &omega_gallery {
                            Some(gallery) => gallery,
                            None => omega_gallery.insert(
                                system_omega::control::Gallery::load(&game.root)
                                    .map_err(|e| format!("invalid Omega gallery table: {e}"))?,
                            ),
                        };
                        let state = vm
                            .machine_mut()
                            .omega
                            .as_mut()
                            .ok_or("missing Omega progress")?;
                        gallery.observe(state, *image);
                        if let GalleryImage::Foreground(i) = *image {
                            let idx = usize::from(i);
                            renderer.omega_motion.clear(idx);
                            if let Some(visible) = state.visible.as_mut() {
                                visible.actors[idx] = state.stage.actors[idx].clone();
                            }
                        }
                        if skipping {
                            continue;
                        }
                        match *image {
                            GalleryImage::Foreground(i) => renderer.preload_omega_image(
                                "fgimage",
                                &state.stage.actors[usize::from(i)].name,
                                script.encoding,
                            )?,
                            GalleryImage::Preload => renderer.preload_omega_image(
                                "bgimage",
                                &state.stage.background,
                                script.encoding,
                            )?,
                            GalleryImage::Background => {}
                        }
                        if storage.writable {
                            state
                                .persist(&storage.directory)
                                .map_err(|_| "cannot save Omega gallery progress")?;
                        }
                        continue;
                    }
                    Event::OmegaRebuild => {
                        publish(&mut generation, renderer.current_frame())?;
                        continue;
                    }
                    Event::OmegaStopSkip => {
                        if controls.omega_playback == Playback::Skip {
                            controls.omega_playback = Playback::Manual;
                        }
                        continue;
                    }
                    Event::SaveOmegaConfig => {
                        if storage.writable {
                            vm.omega_state()
                                .ok_or("missing Omega progress")?
                                .persist(&storage.directory)
                                .map_err(|_| "cannot save Omega config")?;
                        }
                        continue;
                    }
                    Event::Return => {
                        shared.menu.store(0, Ordering::Release);
                        output.invalidate();
                        music.stop(&shared.audio)?;
                        if let Some(state) = vm.omega_state() {
                            if storage.writable {
                                state
                                    .persist(&storage.directory)
                                    .map_err(|e| e.to_string())?;
                            }
                            omega_config = Some(state.new_session());
                            music = Music::default();
                            continue 'home;
                        }
                        if let Some(state) = vm.epsilon_state() {
                            storage.persist_config(state.config())?;
                            config = Some(state.config().clone());
                        }
                        // The open gallery owns the next frame. Its Close action
                        // re-enters the title once, with the updated progress.
                        if replay {
                            continue 'home;
                        }
                        if let Some(home) = e1_title.as_mut() {
                            home.resume(config.as_ref().unwrap());
                            continue 'home;
                        }
                        if let Some(title) = title.as_mut() {
                            title.resume(&game.root, config.as_ref().unwrap())?;
                            continue 'home;
                        }
                        return Err("native title return unavailable for this revision".into());
                    }
                    Event::Presentation(kind) => {
                        shared.menu.store(0, Ordering::Release);
                        let mut front = Front {
                            shared,
                            pump: &mut pump,
                            game: &game,
                            storage: &storage,
                            controls: &mut controls,
                            music: &mut music,
                            generation: &mut generation,
                            start,
                        };
                        let runtime = vm.machine_mut();
                        let state = runtime
                            .epsilon
                            .as_mut()
                            .ok_or("presentation requires Epsilon")?;
                        match front.presentation(
                            *kind,
                            &mut renderer,
                            state,
                            script.encoding,
                            &runtime.history,
                            replay,
                        )? {
                            Some(Navigation::Map(selection)) => {
                                let target = game.script(selection.target.as_ref())?;
                                state.apply_map(selection.change);
                                machine = vm.into_machine();
                                output.invalidate();
                                pump.reset_clock();
                                break target;
                            }
                            Some(Navigation::Exit) => {
                                storage.persist_config(state.config())?;
                                return Ok(());
                            }
                            Some(Navigation::Title) => {
                                storage.persist_config(state.config())?;
                                config = Some(state.config().clone());
                                music.stop(&shared.audio)?;
                                output.invalidate();
                                if let Some(home) = e1_title.as_mut() {
                                    home.resume(config.as_ref().unwrap());
                                }
                                continue 'home;
                            }
                            Some(Navigation::Load(id)) => {
                                let prepared =
                                    prepare_load(&storage, &mut game, id, &mut music, shared)?;
                                output.invalidate();
                                machine = vm.into_machine();
                                script = prepared.script;
                                scene = prepared.scene;
                                renderer = prepared.renderer;
                                restore = Some(prepared.slot);
                                narration = Default::default();
                                continue 'scripts;
                            }
                            Some(Navigation::Save(_)) => {
                                return Err("no resumable checkpoint during presentation".into());
                            }
                            None => {}
                        }
                        pump.reset_clock();
                        continue;
                    }
                    Event::Audio(command) => {
                        let state = vm.epsilon_state().ok_or("missing Epsilon audio state")?;
                        let command =
                            epsilon_audio(*command, state, controls.ctrl_held != 0, vm.line_id());
                        music.command(
                            &game.root,
                            command,
                            &shared.audio,
                            &shared.services.cancelled,
                        )?;
                        0
                    }
                    Event::Layers(system_epsilon::layers::Command::Shake { .. })
                        if vm.epsilon_state().is_some_and(|s| {
                            epsilon_effect_ended(&event, s.config(), &controls)
                        }) =>
                    {
                        continue;
                    }
                    Event::Layers(command) => {
                        if let Some(frame) = renderer.layers(*command)? {
                            publish(&mut generation, frame)?;
                        }
                        if dialect == Dialect::E1
                            && let system_epsilon::layers::Command::Background {
                                name,
                                framed: false,
                                ..
                            } = command
                        {
                            let table = match &e1_catalog {
                                Some(table) => table,
                                None => e1_catalog
                                    .insert(system_epsilon::e1_extras::Catalog::load(&game.root)?),
                            };
                            if let Some((row, column)) = table.binding(name) {
                                vm.machine_mut()
                                    .epsilon
                                    .as_mut()
                                    .unwrap()
                                    .config_mut()
                                    .set_gallery(row, column, true)
                                    .map_err(|_| "invalid E1 gallery binding")?;
                            }
                        }
                        if dialect == Dialect::E2
                            && let system_epsilon::layers::Command::Background {
                                name,
                                framed: false,
                                ..
                            }
                            | system_epsilon::layers::Command::Preload { name, .. } = command
                        {
                            let table = renderer.e2_catalog()?;
                            if let Some((row, column)) = table.binding(name)
                                && let Some(state) = &mut vm.machine_mut().epsilon
                            {
                                state
                                    .config_mut()
                                    .set_gallery(row, column, true)
                                    .map_err(|_| "invalid gallery binding")?;
                            }
                        }
                        u64::from(renderer.transition_duration().unwrap_or(0)) * 1_000_000
                    }
                    Event::Narration(command) => {
                        if let system_epsilon::narration::Command::Text { bytes, .. } = command {
                            output.submit(&[], bytes, script.encoding)?;
                        }
                        if let Some(state) = vm.epsilon_state() {
                            narration.set_playback(
                                controls.epsilon_playback
                                    == system_epsilon::settings::Playback::Auto,
                                state.config().as_bytes()[1] as i8,
                            );
                        }
                        if let Some(frame) = narration.apply(
                            *command,
                            (game_ns / 1_000_000) as u32,
                            script.encoding,
                            &mut renderer,
                        )? {
                            publish(&mut generation, frame)?;
                        }
                        0
                    }
                    Event::Effect(channel, stem, repeat) => {
                        if controls.ctrl_held != 0
                            && vm.epsilon_state().is_some_and(|state| {
                                skip_epsilon_effect(state, vm.line_id(), *channel, *repeat)
                            })
                        {
                            continue;
                        }
                        music.effect(
                            &game.root,
                            *channel,
                            stem,
                            *repeat,
                            &shared.services.cancelled,
                        )?;
                        0
                    }
                    Event::Music(stem, repeat) => {
                        music.play(
                            &game.root,
                            dialect,
                            stem,
                            *repeat,
                            &shared.audio,
                            &shared.services.cancelled,
                        )?;
                        0
                    }
                    Event::StopMusic => {
                        music.stop(&shared.audio)?;
                        0
                    }
                    Event::Scene(system_epsilon::Scene::Card(index)) if dialect == Dialect::E1 => {
                        shared.menu.store(0, Ordering::Release);
                        let skip_mode = controls.ctrl_held != 0
                            || controls.epsilon_playback
                                == system_epsilon::settings::Playback::Skip;
                        let mut front = Front {
                            shared,
                            pump: &mut pump,
                            game: &game,
                            storage: &storage,
                            controls: &mut controls,
                            music: &mut music,
                            generation: &mut generation,
                            start,
                        };
                        front.e1_chapter_card(&mut renderer, *index, skip_mode)?;
                        continue;
                    }
                    Event::Scene(scene) => {
                        if let Some(frame) = renderer.scene(0.0, *scene)? {
                            publish(&mut generation, frame)?;
                        }
                        match scene {
                            system_epsilon::Scene::Window(mode) => {
                                let ms = page_fade_ms(dialect, *mode);
                                if ms == 0 {
                                    continue;
                                }
                                ms * 1_000_000
                            }
                            system_epsilon::Scene::Present { duration, .. } => {
                                u64::from(*duration) * 1_000_000
                            }
                            _ => 0,
                        }
                    }
                    Event::Text(..) | Event::Choice(..) => {
                        controls.focused = None;
                        renderer.e1_hover = (dialect == Dialect::E1
                            && matches!(event, Event::Text(..)))
                        .then(Default::default);
                        if let Event::Text(_, line) = event {
                            output.submit(vm.speaker(), line, script.encoding)?;
                        }
                        publish(
                            &mut generation,
                            redraw(&mut renderer, None, vm.speaker(), None)?,
                        )?;
                        0
                    }
                    Event::Wait(ms) => u64::from(*ms) * 1_000_000,
                    Event::ClearEpsilonCast => {
                        renderer.clear_epsilon_cast();
                        continue;
                    }
                    Event::Transfer(mode, _) if *mode != 0 => {
                        return Err(format!(
                            "{dialect:?} script {}: unsupported transfer mode {mode}",
                            script.ordinal
                        ));
                    }
                    Event::Transfer(..) | Event::Budget => 0,
                };
                let allowed = if dialect == Dialect::E2 && !replay && vm.checkpoint().is_some() {
                    LOAD_BIT
                        | SYSTEM_BIT
                        | HIDE_BIT
                        | SETTINGS_BIT
                        | HISTORY_BIT
                        | if storage.writable { SAVE_BIT } else { 0 }
                } else if dialect == Dialect::E2
                    && replay
                    && matches!(event, Event::Choice(..) | Event::Text(..))
                {
                    SYSTEM_BIT
                } else if dialect == Dialect::E1 && vm.checkpoint().is_some() {
                    SYSTEM_BIT
                        | SETTINGS_BIT
                        | HISTORY_BIT
                        | if matches!(event, Event::Text(..)) {
                            HIDE_BIT
                                | REPLAY_VOICE_BIT
                                | E1_RIGHT_BIT
                                | if replay { 0 } else { NOTEBOOK_BIT }
                        } else if matches!(event, Event::Choice(..)) {
                            E1_RIGHT_BIT
                        } else {
                            0
                        }
                        | if replay {
                            0
                        } else {
                            LOAD_BIT | if storage.writable { SAVE_BIT } else { 0 }
                        }
                } else if dialect == Dialect::O1
                    && matches!(event, Event::Text(..) | Event::Choice(..))
                {
                    LOAD_BIT
                        | SETTINGS_BIT
                        | OMEGA_QUICK_LOAD
                        | if storage.writable && vm.checkpoint().is_some() {
                            SAVE_BIT | OMEGA_QUICK_SAVE
                        } else {
                            0
                        }
                } else {
                    0
                };
                shared.menu.store(allowed, Ordering::Release);
                let mut epsilon_line = if dialect != Dialect::O1 && matches!(event, Event::Text(..))
                {
                    Some((game_ns, music.voice_active()))
                } else {
                    None
                };
                let mut cursor = system_epsilon::cursor::Cursor::default();
                let mut e1_cursor = system_epsilon::cursor::E1Cursor::default();
                let mut cursor_base = None;
                let mut cursor_last = (
                    system_epsilon::cursor::Frame::default(),
                    system_epsilon::cursor::E1Frame::Hidden,
                );
                let mut cursor_generation = generation;
                let mut cursor_input_start = generation;
                let dialogue = if matches!(event, Event::Text(..)) {
                    vm.omega_state().map(|state| {
                        (
                            game_ns,
                            state.auto_delay_ms(),
                            music.voice_active(),
                            state.stop_voice_on_advance(),
                        )
                    })
                } else {
                    None
                };
                pump.reset_clock();
                let mut follow_choice = matches!(event, Event::Choice(..))
                    && vm
                        .epsilon_state()
                        .is_some_and(|s| choice_follow_enabled(s.config()));
                let choice_start = game_ns;
                loop {
                    let Some(tick) = pump.next_tick(|| shared.services.is_cancelled()) else {
                        vm.cancel();
                        return Ok(());
                    };
                    if !controls.paused() {
                        game_ns = game_ns.saturating_add(tick.elapsed_ns);
                        remaining = remaining.saturating_sub(tick.elapsed_ns);
                    }
                    controls.window = renderer.window_mode();
                    let previous_focus = controls.focused;
                    let mut command = tick.command;
                    refresh_line_input(
                        &mut command,
                        generation,
                        &mut cursor_input_start,
                        cursor_generation,
                    );
                    let mut answer = controls.dispatch(command, generation, dialect, &event);
                    if controls.paused() {
                        shared.state.store(abi::SESSION_PAUSED, Ordering::Release);
                        continue;
                    }
                    if follow_choice {
                        // Native state 6 consumes confirmation while moving to the first
                        // row. Move logical focus, not the host's desktop pointer.
                        follow_choice =
                            controls.follow_first_row(game_ns - choice_start, &mut answer);
                    }
                    shared.state.store(abi::SESSION_RUNNING, Ordering::Release);
                    music.pump(&shared.audio)?;
                    if dialogue.is_some()
                        && let Some(state) = vm.omega_state()
                        && controls
                            .omega_playback
                            .skipping(state, vm.line_id().unwrap_or(0) as u16)
                    {
                        answer = Some(Input::Advance);
                    }
                    if let Some((started, delay, voiced, _)) = dialogue
                        && controls.omega_playback == Playback::Auto
                        && answer.is_none()
                        && system_omega::control::ClickWait::auto_ready(
                            (game_ns - started) / 1_000_000,
                            delay,
                            voiced.then(|| music.voice_active()),
                        )
                    {
                        answer = Some(Input::Advance);
                    }
                    let clip = controls.clip_request.take();
                    if let Some(saving) = clip {
                        controls.menu = Some(if saving { SAVE_BIT } else { LOAD_BIT });
                    }
                    if let Some(mut which) = controls.menu.take()
                        && allowed & which != 0
                    {
                        controls.ctrl_held = 0;
                        shared.menu.store(0, Ordering::Release);
                        let mut omega_id = 0;
                        if dialect == Dialect::O1 && matches!(which, SAVE_BIT | LOAD_BIT) {
                            let mut front = Front {
                                shared,
                                pump: &mut pump,
                                game: &game,
                                storage: &storage,
                                controls: &mut controls,
                                music: &mut music,
                                generation: &mut generation,
                                start,
                            };
                            let chosen = front.omega_slots(
                                &mut renderer,
                                vm.omega_state().ok_or("missing Omega config")?,
                                which == SAVE_BIT,
                                script.encoding,
                            )?;
                            if shared.services.is_cancelled() {
                                return Ok(());
                            }
                            publish(
                                &mut generation,
                                redraw(
                                    &mut renderer,
                                    controls.focused,
                                    vm.speaker(),
                                    replacement.as_ref(),
                                )?,
                            )?;
                            let Some(id) = chosen else {
                                shared.menu.store(allowed, Ordering::Release);
                                pump.reset_clock();
                                continue;
                            };
                            omega_id = id;
                            if which == SAVE_BIT {
                                which = OMEGA_QUICK_SAVE;
                            }
                        }
                        if which == OMEGA_QUICK_SAVE {
                            let pixels = shared
                                .published
                                .lock()
                                .unwrap()
                                .as_ref()
                                .ok_or("missing Omega save preview")?
                                .pixels
                                .clone();
                            storage.omega_save(
                                &mut game,
                                omega_id,
                                &script,
                                &mut vm,
                                music.current_bgm(),
                                &pixels,
                            )?;
                            shared.menu.store(allowed, Ordering::Release);
                            pump.reset_clock();
                            continue;
                        }
                        let mut front = Front {
                            shared,
                            pump: &mut pump,
                            game: &game,
                            storage: &storage,
                            controls: &mut controls,
                            music: &mut music,
                            generation: &mut generation,
                            start,
                        };
                        if dialect == Dialect::O1 && matches!(which, OMEGA_QUICK_LOAD | LOAD_BIT) {
                            if let Ok(slot) = system_omega::save::Record::load(
                                &storage.directory,
                                u32::from(omega_id),
                            ) && matches!(slot.state(), 3 | 7)
                                && (which == LOAD_BIT || front.confirm_omega_load(&mut renderer)?)
                                && let Ok(loaded) = game.script(slot.script())
                                && let Ok(candidate) = prepare_omega_renderer(
                                    shared,
                                    &game,
                                    &loaded,
                                    &slot,
                                    game_ns / 1_000_000,
                                )
                                && music
                                    .restore_omega_audio(
                                        &game.root,
                                        Some(slot.bgm()),
                                        slot.effects()[1],
                                        &shared.audio,
                                        &shared.services.cancelled,
                                    )
                                    .is_ok()
                            {
                                output.invalidate();
                                machine = vm.into_machine();
                                script = loaded;
                                omega_restore = Some(slot);
                                renderer = candidate;
                                controls.omega_playback = Playback::Manual;
                                continue 'scripts;
                            }
                            shared.menu.store(allowed, Ordering::Release);
                            pump.reset_clock();
                            continue;
                        }
                        let mut selected = None;
                        if which == E1_RIGHT_BIT && !replay {
                            let state = vm.epsilon_state().ok_or("missing E1 config")?;
                            let right = state
                                .config()
                                .e1_setting(system_epsilon::e1_settings::Setting::RightClick)
                                .map_err(|_| "invalid right click action")?;
                            which = if matches!(event, Event::Choice(..)) {
                                SYSTEM_BIT
                            } else {
                                e1_right_action(right, renderer.window_mode())
                            };
                        }
                        if which == HIDE_BIT {
                            front.hide_dialogue(&renderer)?;
                            if shared.services.is_cancelled() {
                                return Ok(());
                            }
                            which = 0;
                        }
                        if dialect == Dialect::E2 && which == SYSTEM_BIT {
                            use crate::e2_menu::Action;
                            which = match front.e2_system(replay)? {
                                Action::Save if storage.writable => SAVE_BIT,
                                Action::Load => LOAD_BIT,
                                Action::History => HISTORY_BIT,
                                Action::Settings => SETTINGS_BIT,
                                Action::Save | Action::Close => 0,
                                Action::EndReplay => {
                                    let state = vm.epsilon_state().ok_or("missing E2 state")?;
                                    storage.persist_config(state.config())?;
                                    config = Some(state.config().clone());
                                    output.invalidate();
                                    music.stop(&shared.audio)?;
                                    continue 'home;
                                }
                                target @ (Action::Exit | Action::Title) => {
                                    let state = vm.epsilon_state().ok_or("missing E2 state")?;
                                    storage.persist_config(state.config())?;
                                    output.invalidate();
                                    music.stop(&shared.audio)?;
                                    if target == Action::Exit {
                                        return Ok(());
                                    }
                                    config = Some(state.config().clone());
                                    title
                                        .as_mut()
                                        .ok_or("missing E2 title")?
                                        .resume(&game.root, state.config())?;
                                    continue 'home;
                                }
                            };
                        }
                        if dialect == Dialect::E1 {
                            let runtime = vm.machine_mut();
                            let state = runtime.epsilon.as_mut().ok_or("missing E1 state")?;
                            let preview = Some(renderer.front_pixels());
                            let action = if which == 0 {
                                None
                            } else if which == E1_RIGHT_BIT {
                                front.confirm_replay_return()?
                            } else if which == REPLAY_VOICE_BIT {
                                if let Some(stem) = runtime.voice.strip_suffix(b".ogg")
                                    && !stem.is_empty()
                                {
                                    front.music.voice_volume(
                                        state.config().e1_voice_gain_for(stem, state.notebook()),
                                    );
                                    front.music.command(
                                        &game.root,
                                        system_epsilon::audio::Command::Voice {
                                            stem,
                                            repeat: false,
                                        },
                                        &shared.audio,
                                        &shared.services.cancelled,
                                    )?;
                                }
                                None
                            } else if which == NOTEBOOK_BIT {
                                // 47BD7B cancels the notification when opening the notebook.
                                renderer.cancel_notice();
                                front.notebook(state)?;
                                None
                            } else if which == SYSTEM_BIT {
                                front.system_menu(
                                    state,
                                    &runtime.history,
                                    script.encoding,
                                    preview,
                                    replay,
                                )?
                            } else {
                                use crate::e1_menu::Action;
                                let action = match which {
                                    SAVE_BIT => Action::Save,
                                    LOAD_BIT => Action::Load,
                                    HISTORY_BIT => Action::Backlog,
                                    SETTINGS_BIT => Action::Config,
                                    _ => unreachable!(),
                                };
                                front.e1_action(
                                    action,
                                    state,
                                    &runtime.history,
                                    script.encoding,
                                    preview,
                                    replay,
                                )?
                            };
                            match action {
                                Some(Navigation::Save(id)) => {
                                    which = SAVE_BIT;
                                    selected = Some(id);
                                }
                                Some(Navigation::Load(id)) => {
                                    which = LOAD_BIT;
                                    selected = Some(id);
                                }
                                Some(Navigation::Title) => {
                                    storage.persist_config(state.config())?;
                                    config = Some(state.config().clone());
                                    if !replay {
                                        e1_title.as_mut().unwrap().resume(state.config());
                                    }
                                    music.stop(&shared.audio)?;
                                    output.invalidate();
                                    continue 'home;
                                }
                                Some(Navigation::Exit) => {
                                    storage.persist_config(state.config())?;
                                    return Ok(());
                                }
                                Some(Navigation::Map(_)) => unreachable!(),
                                None => {}
                            }
                        } else if dialect == Dialect::O1 && which == SETTINGS_BIT {
                            let state = vm
                                .machine_mut()
                                .omega
                                .as_mut()
                                .ok_or("missing Omega state")?;
                            front.omega_settings(&mut renderer, state)?;
                            renderer.omega_window(
                                state.window_alpha(),
                                vm.value(system_omega::LILY_REGISTER)
                                    .ok_or("missing Omega gauge register")?,
                            );
                        } else if which == HISTORY_BIT {
                            front.history(&vm, script.encoding)?;
                        } else if let Some(state) = vm.machine_mut().epsilon.as_mut() {
                            let cfg = state.config_mut();
                            match which {
                                0 => {}
                                SAVE_BIT | LOAD_BIT if clip.is_some() => {
                                    selected = front.clip_slots(
                                        cfg,
                                        (which == SAVE_BIT).then(|| renderer.front_pixels()),
                                    )?;
                                }
                                SETTINGS_BIT => front.settings(cfg)?,
                                SAVE_BIT => {
                                    selected = front.slots(cfg, Some(renderer.front_pixels()))?
                                }
                                LOAD_BIT => selected = front.slots(cfg, None)?,
                                _ => unreachable!(),
                            }
                        }
                        if let Some(id) = selected {
                            if which == SAVE_BIT {
                                storage.save(
                                    &mut game,
                                    id,
                                    &script,
                                    &vm,
                                    &event,
                                    &scene,
                                    &renderer,
                                    controls.memo.take().as_deref(),
                                )?;
                            } else if let Ok(Prepared {
                                script: loaded,
                                slot,
                                scene: staged,
                                renderer: candidate,
                            }) = prepare_load(&storage, &mut game, id, &mut music, shared)
                            {
                                output.invalidate();
                                if clip == Some(false) {
                                    let mut front = Front {
                                        shared,
                                        pump: &mut pump,
                                        game: &game,
                                        storage: &storage,
                                        controls: &mut controls,
                                        music: &mut music,
                                        generation: &mut generation,
                                        start,
                                    };
                                    front.fade_to_front(&candidate, 800)?;
                                    if shared.services.is_cancelled() {
                                        return Ok(());
                                    }
                                }
                                machine = vm.into_machine();
                                script = loaded;
                                restore = Some(slot);
                                scene = staged;
                                renderer = candidate;
                                narration = Default::default();
                                continue 'scripts;
                            }
                        }
                        publish(
                            &mut generation,
                            redraw(
                                &mut renderer,
                                controls.focused,
                                vm.speaker(),
                                replacement.as_ref(),
                            )?,
                        )?;
                        pump.reset_clock();
                        shared.menu.store(allowed, Ordering::Release);
                        continue;
                    }
                    if let Some(r) = &mut reveal
                        && let Some(state) = vm.epsilon_state()
                    {
                        let skip = (controls.ctrl_held != 0
                            || controls.epsilon_playback
                                == system_epsilon::settings::Playback::Skip)
                            && epsilon_can_skip(state, vm.line_id());
                        let finish = matches!(answer, Some(Input::Advance));
                        if r.tick(
                            game_ns / 1_000_000,
                            state.config().as_bytes()[1],
                            finish || skip,
                        ) {
                            renderer.visible_bytes = r.visible();
                            publish(
                                &mut generation,
                                redraw(&mut renderer, None, vm.speaker(), None)?,
                            )?;
                            cursor_generation = generation;
                            if r.complete() {
                                reveal = None;
                                if let Some((started, _)) = &mut epsilon_line {
                                    *started = game_ns;
                                }
                            }
                        }
                        if finish {
                            answer = None;
                        }
                    }
                    if let Some((started, voiced)) = epsilon_line
                        && reveal.is_none()
                        && let Some(state) = vm.epsilon_state()
                        && controls.epsilon_playback != system_epsilon::settings::Playback::Manual
                        && controls.epsilon_playback.advance(
                            state.config(),
                            epsilon_can_skip(state, vm.line_id()),
                            (game_ns - started) / 1_000_000,
                            voiced.then(|| music.voice_active()),
                        )
                    {
                        answer = Some(Input::Advance);
                    }
                    if controls.ctrl_held != 0
                        && matches!(event, Event::Text(..))
                        && let Some(state) = vm.epsilon_state()
                        && epsilon_can_skip(state, vm.line_id())
                    {
                        answer = Some(Input::Advance);
                    }
                    if matches!(event, Event::Text(..) | Event::Narration(_)) {
                        if let Some((speaker, line)) = output.poll()? {
                            if matches!(event, Event::Narration(_)) {
                                if let Some(frame) = narration.replace_text(
                                    line,
                                    (game_ns / 1_000_000) as u32,
                                    &mut renderer,
                                )? {
                                    publish(&mut generation, frame)?;
                                }
                            } else {
                                if reveal.take().is_some()
                                    && let Some((started, _)) = &mut epsilon_line
                                {
                                    *started = game_ns;
                                }
                                renderer.visible_bytes = usize::MAX;
                                replacement = Some((speaker, line));
                                publish(
                                    &mut generation,
                                    redraw(
                                        &mut renderer,
                                        None,
                                        vm.speaker(),
                                        replacement.as_ref(),
                                    )?,
                                )?;
                            }
                        }
                        if output.pending()
                            && matches!(answer, Some(Input::Advance))
                            && output.skip()
                        {
                            answer = None;
                        }
                    }
                    if answer.is_none()
                        && let Some(hover) = &mut renderer.e1_hover
                        && matches!(event, Event::Text(..))
                        && hover.tick(controls.focused, tick.elapsed_ns)
                    {
                        publish(
                            &mut generation,
                            redraw(&mut renderer, None, vm.speaker(), replacement.as_ref())?,
                        )?;
                    }
                    if previous_focus != controls.focused
                        && matches!(event, Event::Choice(..))
                        && answer.is_none()
                    {
                        publish(
                            &mut generation,
                            redraw(&mut renderer, controls.focused, vm.speaker(), None)?,
                        )?;
                    }
                    let skip_effect = vm
                        .epsilon_state()
                        .is_some_and(|s| epsilon_effect_ended(&event, s.config(), &controls));
                    if skip_effect && matches!(event, Event::Wait(_)) {
                        remaining = 0;
                    }
                    if let Event::Scene(scene) = event {
                        if skip_effect || matches!(answer, Some(Input::Advance)) {
                            remaining = 0;
                        }
                        if let system_epsilon::Scene::Window(1) = scene {
                            if controls.ctrl_held != 0 {
                                remaining = 0;
                            }
                            let duration = page_fade_ms(dialect, 1);
                            let elapsed = duration - remaining.div_ceil(1_000_000);
                            let alpha = (255 * elapsed / duration) as f32 / 255.;
                            if alpha != opacity {
                                opacity = alpha;
                                if let Some(frame) = renderer.scene(alpha, scene)? {
                                    publish(&mut generation, frame)?;
                                }
                            }
                        }
                    }
                    let advance = skip_effect || matches!(answer, Some(Input::Advance));
                    if matches!(event, Event::Layers(_) | Event::OmegaPresent(_)) && advance {
                        remaining = 0;
                    }
                    if let (Event::OmegaPresent(duration), Some(previous)) =
                        (&event, &omega_previous)
                    {
                        let elapsed = *duration - remaining.div_ceil(1_000_000) as u32;
                        publish(
                            &mut generation,
                            renderer.fade_page(previous.rgba8.as_slice(), elapsed, *duration),
                        )?;
                    }
                    if let Some(duration) = renderer.transition_duration() {
                        let elapsed = duration.saturating_sub((remaining / 1_000_000) as u32);
                        publish(&mut generation, renderer.transition(elapsed)?)?;
                    }
                    if dialect != Dialect::O1
                        && matches!(event, Event::Narration(_) | Event::Wait(_))
                        && let Some(frame) =
                            narration.tick((game_ns / 1_000_000) as u32, advance, &mut renderer)?
                    {
                        publish(&mut generation, frame)?;
                    }
                    let gauge_changed = dialect == Dialect::O1
                        && renderer.tick_lily(game_ns)
                        && matches!(event, Event::Text(..));
                    let overlay = if let Event::OmegaOverlay(Some(cmd)) = event {
                        if advance {
                            remaining = 0;
                        }
                        if let Some((_, sample)) = &mut renderer.omega_overlay {
                            *sample =
                                cmd.sample(cmd.duration - remaining.div_ceil(1_000_000) as u32);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    let moving = dialect == Dialect::O1
                        && !matches!(event, Event::OmegaPresent(_))
                        && renderer.omega_motion.tick(game_ns / 1_000_000);
                    let icons_changed =
                        if dialect == Dialect::O1 && !matches!(event, Event::OmegaPresent(_)) {
                            let state = vm
                                .machine_mut()
                                .omega
                                .as_mut()
                                .ok_or("missing Omega state")?;
                            if let Some(visible) = &mut state.visible
                                && state.stage.tick_icons(tick.elapsed_ns)
                            {
                                visible.sync_icons(&state.stage);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                    let moving = moving || overlay || icons_changed;
                    if moving {
                        let stage = vm
                            .omega_state()
                            .and_then(|s| s.visible.as_deref())
                            .ok_or("motion without Omega scene")?;
                        renderer.omega_present(stage, script.encoding, game_ns / 1_000_000)?;
                    }
                    if let Event::OmegaWindow(cmd) = event {
                        if advance {
                            remaining = 0;
                        }
                        let state = vm.omega_state().ok_or("missing Omega window state")?;
                        let alpha =
                            cmd.alpha(state.window_alpha(), remaining.div_ceil(1_000_000) as u32);
                        let show =
                            matches!(cmd, system_omega::scene::Window::Fade { show: true, .. });
                        let frame = if state.stage.vertical {
                            renderer.omega_page_frame(alpha, remaining != 0 || !show)?
                        } else if !show && remaining == 0 {
                            renderer.current_frame()
                        } else {
                            renderer.draw(&Event::Text(0, b""), script.encoding, None, b"")?
                        };
                        publish(&mut generation, frame)?;
                    } else if let Event::OmegaFlash(flash) = event {
                        if advance {
                            remaining = 0;
                        }
                        let elapsed = flash.duration_ms() - remaining.div_ceil(1_000_000);
                        publish(&mut generation, renderer.omega_flash(flash, elapsed))?;
                    } else if renderer.tick_actor_motion(tick.elapsed_ns) || gauge_changed || moving
                    {
                        let frame = if matches!(event, Event::Text(..) | Event::Choice(..)) {
                            redraw(
                                &mut renderer,
                                controls.focused,
                                vm.speaker(),
                                replacement.as_ref(),
                            )?
                        } else if moving {
                            renderer.current_frame()
                        } else {
                            renderer.actor_motion_frame()?
                        };
                        publish(&mut generation, frame)?;
                    }
                    if let Some(frame) =
                        renderer.notice_frame(tick.elapsed_ns, generation, || {
                            shared
                                .published
                                .lock()
                                .unwrap()
                                .as_ref()
                                .map(|p| p.pixels.clone())
                        })?
                    {
                        publish(&mut generation, frame)?;
                    }
                    if let Some(frame) = renderer.shake_frame(tick.elapsed_ns, generation, || {
                        shared
                            .published
                            .lock()
                            .unwrap()
                            .as_ref()
                            .map(|p| p.pixels.clone())
                    }) {
                        let source_generation = generation;
                        publish(&mut generation, frame)?;
                        renderer.follow_overlay(source_generation, generation);
                    }
                    if let Some((started, _)) = epsilon_line
                        && reveal.is_none()
                        && !advance
                    {
                        if generation != cursor_generation {
                            cursor_base = None;
                            cursor_last = Default::default();
                            cursor_input_start = generation;
                            cursor_generation = generation;
                        }
                        let frame = if controls.epsilon_playback
                            == system_epsilon::settings::Playback::Manual
                        {
                            let elapsed = (game_ns - started) / 1_000_000;
                            if dialect == Dialect::E1 {
                                (
                                    Default::default(),
                                    e1_cursor.tick(elapsed, renderer.window_mode() == 1),
                                )
                            } else {
                                (cursor.tick(elapsed), Default::default())
                            }
                        } else {
                            Default::default()
                        };
                        if frame != cursor_last {
                            if cursor_base.is_none() {
                                let source = shared
                                    .published
                                    .lock()
                                    .unwrap()
                                    .as_ref()
                                    .ok_or("missing Epsilon dialogue frame")?
                                    .pixels
                                    .clone();
                                cursor_base = Some(
                                    roukaku_media_core::TextureFrame::from_vec(
                                        800,
                                        600,
                                        source.as_ref().clone(),
                                    )
                                    .map_err(|e| e.to_string())?,
                                );
                            }
                            let source_generation = generation;
                            publish(
                                &mut generation,
                                if dialect == Dialect::E1 {
                                    renderer
                                        .e1_wait_cursor(cursor_base.as_ref().unwrap(), frame.1)?
                                } else {
                                    renderer.wait_cursor(cursor_base.as_ref().unwrap(), frame.0)?
                                },
                            )?;
                            renderer.follow_overlay(source_generation, generation);
                            cursor_generation = generation;
                            cursor_last = frame;
                        }
                    }
                    match event {
                        Event::OmegaWaitEffect(channel) => {
                            if !music.wait_effect(
                                channel,
                                advance || controls.omega_playback == Playback::Skip,
                            ) {
                                break;
                            }
                        }
                        Event::Audio(_) => {
                            if advance {
                                music.advance();
                            }
                            if !music.waiting_for_voice() {
                                break;
                            }
                        }
                        Event::Narration(cmd) => {
                            if !narration.waiting() {
                                if matches!(cmd, system_epsilon::narration::Command::Text { .. }) {
                                    if output.pending() {
                                        output.skip();
                                    }
                                    vm.finish_narration().map_err(fault)?;
                                }
                                break;
                            }
                        }
                        Event::Scene(_)
                        | Event::Layers(_)
                        | Event::OmegaPresent(_)
                        | Event::OmegaFlash(_)
                        | Event::OmegaWindow(_)
                        | Event::OmegaOverlay(_) => {
                            if remaining == 0 {
                                break;
                            }
                        }
                        Event::Wait(ms) if remaining == 0 => {
                            vm.resume(Input::Elapsed(ms)).map_err(fault)?;
                            break;
                        }
                        Event::Music(..)
                        | Event::Effect(..)
                        | Event::StopMusic
                        | Event::Transfer(..)
                        | Event::Budget => {
                            break;
                        }
                        _ => {
                            if let Some(input) = answer {
                                if dialogue.is_some() {
                                    let cleared = renderer.omega_motion.finish(false);
                                    if cleared != 0
                                        && let Some(state) = vm.machine_mut().omega.as_mut()
                                    {
                                        for i in 0..10 {
                                            if (cleared & (1 << i)) != 0 {
                                                state.stage.actors[i].name.clear();
                                                if let Some(visible) = state.visible.as_mut() {
                                                    visible.actors[i].name.clear();
                                                }
                                            }
                                        }
                                    }
                                }
                                if matches!(event, Event::Text(..))
                                    && dialogue.is_none_or(|(_, _, _, stop)| stop)
                                    && vm
                                        .epsilon_state()
                                        .is_none_or(|state| cut_voice(state.config()))
                                {
                                    music.advance();
                                }
                                if epsilon_line.is_some()
                                    && (renderer.window_mode() == 1
                                        || (dialect == Dialect::E2 && renderer.window_mode() != 0))
                                {
                                    renderer.commit_vertical();
                                }
                                vm.resume_encoded(input, script.encoding).map_err(fault)?;
                                if dialect == Dialect::E1 && matches!(event, Event::Choice(..)) {
                                    music.e1_confirm(
                                        &game.root,
                                        vm.epsilon_state().ok_or("missing E1 config")?.config(),
                                        &shared.services.cancelled,
                                    )?;
                                }
                                break;
                            }
                        }
                    }
                }
                shared.menu.store(0, Ordering::Release);
                if let Event::Transfer(_, name) = event {
                    if dialect != Dialect::O1 {
                        renderer.clear_epsilon_cast();
                        if dialect == Dialect::E2 {
                            // 43CD60 runs only for a real script load, never suppressed replay 02.
                            renderer.drawing_region = [0, 0, 800, 600];
                        }
                    }
                    machine = vm.take_transfer().map_err(fault)?;
                    output.invalidate();
                    break game.script(name)?;
                }
            };
            script = next;
        }
    }
}

#[derive(Default)]
struct Controls {
    ctrl_held: u8,
    epsilon_playback: system_epsilon::settings::Playback,
    explicit: bool,
    suspended: bool,
    unfocused: bool,
    focused: Option<usize>,
    menu: Option<u32>,
    omega_playback: Playback,
    window: u8,
    front_base: u64,
    front_last: u64,
    clip_request: Option<bool>,
    memo: Option<Vec<u8>>,
}

fn choice_follow_enabled(config: &system_epsilon::save::Config) -> bool {
    use system_epsilon::{Revision, e1_settings, settings};
    match config.revision() {
        Revision::E1 => matches!(config.e1_setting(e1_settings::Setting::CursorFollow), Ok(1)),
        Revision::E2 => matches!(config.setting(settings::Setting::CursorFollow), Ok(1)),
    }
}

impl Controls {
    fn follow_first_row(&mut self, elapsed_ns: u64, answer: &mut Option<Input>) -> bool {
        *answer = None;
        let moving = elapsed_ns < 150_000_000 && self.ctrl_held == 0;
        self.focused = (!moving).then_some(0);
        moving
    }

    fn paused(&self) -> bool {
        self.explicit || self.suspended || self.unfocused
    }

    fn dispatch(
        &mut self,
        command: Option<Command>,
        generation: u64,
        dialect: Dialect,
        event: &Event<'_>,
    ) -> Option<Input> {
        let (displayed, events) = match command? {
            Command::Pause(paused) => {
                self.explicit = paused;
                if paused {
                    self.ctrl_held = 0;
                }
                return None;
            }
            Command::Wake => return None,
            Command::Menu(which) => {
                if !self.paused() {
                    self.menu = Some(which);
                }
                return None;
            }
            Command::Input(displayed, events) => (displayed, events),
        };
        let mut pointer = None;
        let mut answer = None;
        for input in events {
            match input {
                RuntimeEvent::WindowFocused { focused } => {
                    self.unfocused = !focused;
                    if !focused {
                        self.ctrl_held = 0;
                    }
                }
                RuntimeEvent::WindowSuspended { suspended } => {
                    self.suspended = suspended;
                    if suspended {
                        self.ctrl_held = 0;
                    }
                }
                RuntimeEvent::Key {
                    code: code @ (KeyCode::ControlLeft | KeyCode::ControlRight),
                    state,
                    ..
                } if dialect != Dialect::O1 => {
                    let key = if code == KeyCode::ControlLeft { 1 } else { 2 };
                    if state == KeyState::Released {
                        self.ctrl_held &= !key;
                    } else if generation == displayed && !self.paused() {
                        self.ctrl_held |= key;
                    }
                }
                _ if self.paused() || generation != displayed || answer.is_some() => continue,
                RuntimeEvent::Key {
                    code: KeyCode::F5,
                    state: KeyState::Pressed,
                    ..
                } => self.menu = Some(SAVE_BIT),
                RuntimeEvent::Key {
                    code: KeyCode::F9,
                    state: KeyState::Pressed,
                    ..
                } => self.menu = Some(LOAD_BIT),
                RuntimeEvent::Key {
                    code: KeyCode::F2,
                    state: KeyState::Pressed,
                    ..
                } => self.menu = Some(SETTINGS_BIT),
                RuntimeEvent::Key {
                    code: KeyCode::N,
                    state: KeyState::Pressed,
                    ..
                } if dialect == Dialect::E1 && matches!(event, Event::Text(..)) => {
                    self.menu = Some(NOTEBOOK_BIT)
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                } if matches!(dialect, Dialect::E1 | Dialect::E2)
                    && matches!(event, Event::Text(..) | Event::Choice(..)) =>
                {
                    self.menu = Some(if dialect == Dialect::E1 {
                        E1_RIGHT_BIT
                    } else {
                        SYSTEM_BIT
                    });
                    break;
                }
                RuntimeEvent::Wheel { delta_y, .. } if delta_y > 0.0 => {
                    self.menu = Some(HISTORY_BIT)
                }
                RuntimeEvent::PointerMove { x, y } => {
                    pointer = Some((x, y));
                    if let Event::Choice(_, options) = event {
                        self.focused = render::choice_at(dialect, options.len(), x, y);
                    } else if dialect == Dialect::E1 && matches!(event, Event::Text(..)) {
                        self.focused = e1_window_button(self.window, x, y);
                    }
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                } => {
                    answer = match (event, pointer) {
                        (Event::Text(..), Some((x, y))) if dialect == Dialect::E2 => {
                            if self.epsilon_playback.hit(self.window != 0, x, y) {
                                break;
                            }
                            if self.epsilon_playback != system_epsilon::settings::Playback::Manual {
                                self.epsilon_playback = Default::default();
                                break;
                            }
                            let system = if self.window != 0 {
                                (660.0..739.0).contains(&x) && (514.0..552.0).contains(&y)
                            } else {
                                (708.0..752.0).contains(&x) && (444.0..472.0).contains(&y)
                            };
                            if system {
                                self.menu = Some(SYSTEM_BIT);
                                break;
                            }
                            let hide = if self.window != 0 {
                                (733.0..765.0).contains(&x) && (517.0..549.0).contains(&y)
                            } else {
                                (752.0..784.0).contains(&x) && (441.0..462.0).contains(&y)
                            };
                            if hide {
                                self.menu = Some(HIDE_BIT);
                                break;
                            }
                            if let Some(saving) =
                                system_epsilon::slots::clip_save_at(self.window != 0, x, y)
                            {
                                self.clip_request = Some(saving);
                                break;
                            }
                            Some(Input::Advance)
                        }
                        (Event::Text(..), Some((x, y)))
                            if dialect == Dialect::O1
                                && (701.0..717.0).contains(&y)
                                && ((996.0..1032.0).contains(&x)
                                    || (1044.0..1084.0).contains(&x)) =>
                        {
                            self.menu = Some(if x < 1032. { SAVE_BIT } else { LOAD_BIT });
                            break;
                        }
                        (Event::Text(..), Some((x, y)))
                            if dialect == Dialect::O1
                                && (956.0..996.0).contains(&x)
                                && (701.0..717.0).contains(&y) =>
                        {
                            self.menu = Some(OMEGA_QUICK_LOAD);
                            break;
                        }
                        (Event::Text(..), Some((x, y)))
                            if dialect == Dialect::O1
                                && (916.0..952.0).contains(&x)
                                && (701.0..717.0).contains(&y) =>
                        {
                            self.menu = Some(OMEGA_QUICK_SAVE);
                            break;
                        }
                        (Event::Text(..), Some((x, y)))
                            if dialect == Dialect::O1 && self.omega_playback.button(x, y) =>
                        {
                            None
                        }
                        (Event::Text(..), Some((x, y))) if dialect == Dialect::E1 => {
                            use system_epsilon::settings::Playback;
                            if self.epsilon_playback != Playback::Manual {
                                self.epsilon_playback = Playback::Manual;
                                break;
                            }
                            let button = e1_window_button(self.window, x, y);
                            if matches!(button, Some(0 | 1)) {
                                let mode = if button == Some(0) {
                                    Playback::Skip
                                } else {
                                    Playback::Auto
                                };
                                self.epsilon_playback = mode;
                                break;
                            }
                            if let Some(i) = button {
                                self.menu = Some(
                                    [
                                        SAVE_BIT,
                                        LOAD_BIT,
                                        SETTINGS_BIT,
                                        SYSTEM_BIT,
                                        HIDE_BIT,
                                        HISTORY_BIT,
                                        REPLAY_VOICE_BIT,
                                        NOTEBOOK_BIT,
                                    ][i - 2],
                                );
                                break;
                            }
                            Some(Input::Advance)
                        }
                        (
                            Event::Text(..)
                            | Event::Scene(_)
                            | Event::Layers(_)
                            | Event::OmegaPresent(_)
                            | Event::OmegaOverlay(_)
                            | Event::OmegaFlash(_)
                            | Event::OmegaWindow(_)
                            | Event::OmegaWaitEffect(_)
                            | Event::Narration(_)
                            | Event::Audio(_),
                            Some(_),
                        ) => Some(Input::Advance),
                        (Event::Wait(_), Some(_)) if dialect != Dialect::O1 => {
                            Some(Input::Elapsed(u32::MAX))
                        }
                        (Event::Choice(_, options), Some((x, y))) => {
                            render::choice_at(dialect, options.len(), x, y).map(Input::Select)
                        }
                        _ => None,
                    };
                }
                RuntimeEvent::Key {
                    code: key @ (KeyCode::ArrowUp | KeyCode::ArrowDown),
                    state: KeyState::Pressed,
                    ..
                } => {
                    if let Event::Choice(_, options) = event {
                        let n = options.len();
                        self.focused = Some(if key == KeyCode::ArrowUp {
                            (self.focused.unwrap_or(0) + n - 1) % n
                        } else {
                            (self.focused.unwrap_or(n - 1) + 1) % n
                        });
                    }
                }
                RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::Space,
                    state: KeyState::Pressed,
                    ..
                } => {
                    answer = match event {
                        Event::Text(..)
                        | Event::Scene(_)
                        | Event::Layers(_)
                        | Event::OmegaOverlay(_)
                        | Event::OmegaFlash(_)
                        | Event::OmegaWindow(_)
                        | Event::OmegaWaitEffect(_)
                        | Event::Narration(_)
                        | Event::Audio(_) => Some(Input::Advance),
                        Event::Wait(_) if dialect != Dialect::O1 => Some(Input::Elapsed(u32::MAX)),
                        Event::Choice(..) => self.focused.map(Input::Select),
                        _ => None,
                    }
                }
                _ => {}
            }
        }
        answer
    }

    fn skip_voice(&self, state: &system_epsilon::control::State, id: Option<u32>) -> bool {
        let mute = match state.config().revision() {
            system_epsilon::Revision::E1 => 0x2a,
            system_epsilon::Revision::E2 => 0x20,
        };
        state.config().as_bytes()[mute] != 0
            || (self.ctrl_held != 0
                || self.epsilon_playback == system_epsilon::settings::Playback::Skip)
                && epsilon_can_skip(state, id)
    }
}

fn cut_voice(config: &system_epsilon::save::Config) -> bool {
    config.revision() != system_epsilon::Revision::E1
        || matches!(
            config.e1_setting(system_epsilon::e1_settings::Setting::CutVoice),
            Ok(1)
        )
}

// 476690 / 4456D0: Ctrl preserves the existing SE object unless
// this command installs a looping effect on channel 1.
fn skip_epsilon_effect(
    state: &system_epsilon::control::State,
    id: Option<u32>,
    channel: u8,
    repeat: bool,
) -> bool {
    !(channel == 1 && repeat) && epsilon_fast_audio(state, id)
}

fn epsilon_fast_audio(state: &system_epsilon::control::State, id: Option<u32>) -> bool {
    state.config().as_bytes()[2] == 0 || id.is_some_and(|id| state.is_read(id))
}

fn epsilon_audio<'a>(
    cmd: system_epsilon::audio::Command<'a>,
    state: &system_epsilon::control::State,
    ctrl: bool,
    id: Option<u32>,
) -> system_epsilon::audio::Command<'a> {
    use system_epsilon::audio::Command::Music;
    // 444190 and 474640 invert the skip-setting check relative to text.
    // Only opcode 25 reaches this path; 22 has a separate VM event.
    if let Music { stem, .. } = cmd {
        let cfg = state.config().as_bytes();
        if cfg[4] == 0 || ctrl && epsilon_fast_audio(state, id) {
            return Music {
                stem,
                repeat: true,
                fade_ms: 0,
            };
        }
    } else if let system_epsilon::audio::Command::Effect {
        channel,
        stem,
        repeat,
        ..
    } = cmd
        && ctrl
        && epsilon_can_skip(state, id)
    {
        // E2 444990 uses the normal text-skip predicate for 2B.
        return system_epsilon::audio::Command::Effect {
            channel,
            stem,
            repeat,
            fade_ms: 0,
        };
    }
    cmd
}

fn epsilon_can_skip(state: &system_epsilon::control::State, id: Option<u32>) -> bool {
    let config = state.config();
    let setting = match config.revision() {
        system_epsilon::Revision::E1 => {
            config.e1_setting(system_epsilon::e1_settings::Setting::SkipAll)
        }
        system_epsilon::Revision::E2 => config.setting(system_epsilon::settings::Setting::SkipAll),
    };
    match setting {
        Ok(1) => true,
        Ok(0) => id.is_some_and(|id| state.is_read(id)),
        _ => false,
    }
}

fn invalid(status: abi::Status) -> Failure {
    Failure::new(status, "IG_REQUEST", "invalid session request")
}

fn cancelled() -> Failure {
    Failure::new(abi::CANCELLED, "IG_CANCELLED", "session ended")
}

fn panicked() -> Failure {
    Failure::new(abi::PANICKED, "IG_PANIC", "session panicked")
}

fn boundary(error: *mut abi::Error, run: impl FnOnce() -> Result<(), Failure>) -> abi::Status {
    let (status, diagnostic) = match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => (abi::OK, abi::Error::default()),
        Ok(Err(cause)) => (cause.status, cause.diagnostic()),
        Err(_) => (abi::PANICKED, panicked().diagnostic()),
    };
    if !error.is_null() {
        unsafe { error.write(diagnostic) };
    }
    status
}

// Ordinary callbacks are serialized. Concurrent cancellation only borrows the session.
unsafe fn session_ref<'a>(handle: abi::Session) -> Result<&'a Session, Failure> {
    unsafe { handle.cast::<Session>().as_ref() }.ok_or_else(|| invalid(abi::INVALID_ARGUMENT))
}

pub(crate) unsafe extern "C" fn input(
    handle: abi::Session,
    events: *const abi::InputEvent,
    count: usize,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let session = unsafe { session_ref(handle) }?;
        let source = unsafe { abi::borrowed_array(events, count, 1024) }.map_err(invalid)?;
        let latest = session
            .shared
            .published
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |p| p.generation);
        let generation = pointer_input_generation(
            source,
            latest,
            session.shared.services.session,
            session.hosted,
        )
        .map_err(invalid)?
        .unwrap_or(latest);
        let events =
            unsafe { native_input::translate(&session.shared.services, &session.canvas, source) }
                .map_err(invalid)?;
        if !events.is_empty() {
            session.send(Command::Input(generation, events))?;
        }
        Ok(())
    })
}

fn pointer_input_generation(
    source: &[abi::InputEvent],
    latest: u64,
    session_epoch: u64,
    hosted: bool,
) -> Result<Option<u64>, abi::Status> {
    let mut displayed = None;
    for event in source {
        if !matches!(
            event.kind,
            abi::INPUT_POINTER_MOVE | abi::INPUT_POINTER_BUTTON
        ) {
            continue;
        }
        if event.displayed.session_epoch != session_epoch
            || event.displayed.output_epoch != OUTPUT_EPOCH
            || event.displayed.generation == 0
            || (!hosted && event.displayed.generation > latest)
        {
            return Err(abi::STALE_CONTEXT);
        }
        displayed = Some(
            displayed.map_or(event.displayed.generation, |current: u64| {
                current.max(event.displayed.generation)
            }),
        );
    }
    Ok(displayed)
}

pub(crate) unsafe extern "C" fn state(
    handle: abi::Session,
    output: *mut abi::SessionState,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let session = unsafe { session_ref(handle) }?;
        let shared = &session.shared;
        if output.is_null() {
            return Err(invalid(abi::INVALID_ARGUMENT));
        }
        menu::flush(session);
        let state = shared.state.load(Ordering::Acquire);
        let diagnostic = if state == abi::SESSION_FAILED {
            shared.failure.get().unwrap().diagnostic()
        } else {
            abi::Error::default()
        };
        unsafe {
            output.write(abi::SessionState {
                state,
                flags: 0,
                context_epoch: shared.services.epoch.load(Ordering::Acquire),
                output_epoch: OUTPUT_EPOCH,
                error: diagnostic,
            })
        };
        Ok(())
    })
}

unsafe extern "C" fn frame(
    handle: abi::Session,
    previous: abi::FrameIdentity,
    output: *mut abi::FrameSurface,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let session = unsafe { session_ref(handle) }?;
        if output.is_null() {
            return Err(invalid(abi::INVALID_ARGUMENT));
        }
        let shared = &session.shared;
        if let Some(failure) = shared.failure.get() {
            return Err(failure.clone());
        }
        if shared.services.is_cancelled() {
            return Err(cancelled());
        }
        let mut surface = abi::FrameSurface {
            state: abi::FRAME_PENDING,
            reserved: 0,
            identity: abi::FrameIdentity {
                session_epoch: shared.services.session,
                output_epoch: OUTPUT_EPOCH,
                generation: 0,
            },
            timestamp_ns: 0,
            info: session.surface,
            cpu: abi::CpuLease {
                pixels: abi::Bytes::EMPTY,
                owner: ptr::null_mut(),
                release: None,
            },
        };
        // Keep the native pixels for VM effects and saves. Publishing both transports
        // for one session would race the Manager scene mailbox.
        if !session.hosted
            && let Some(frame) = shared.published.lock().unwrap().as_ref()
        {
            surface.identity.generation = frame.generation;
            surface.timestamp_ns = frame.timestamp_ns;
            if surface.identity == previous {
                surface.state = abi::FRAME_UNCHANGED;
            } else {
                surface.cpu = lease_cpu(&frame.pixels, &session.leases, |pixels| pixels.as_slice())
                    .ok_or_else(|| {
                        Failure::new(abi::CAPACITY, "IG_LEASE", "return a frame lease")
                    })?;
                surface.state = abi::FRAME_READY;
            }
        }
        unsafe { output.write(surface) };
        Ok(())
    })
}

pub(crate) unsafe extern "C" fn cancel(handle: abi::Session) {
    if let Ok(session) = unsafe { session_ref(handle) } {
        session.cancel();
    }
}

pub(crate) unsafe extern "C" fn close(handle: abi::Session, error: *mut abi::Error) -> abi::Status {
    boundary(error, || {
        if handle.is_null() {
            return Err(invalid(abi::INVALID_ARGUMENT));
        }
        let session = unsafe { Box::from_raw(handle.cast::<Session>()) };
        session.cancel();
        session.worker.join().map_err(|_| panicked())
    })
}

unsafe extern "C" fn control(
    handle: abi::Session,
    command: u32,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let session = unsafe { session_ref(handle) }?;
        match command {
            abi::CONTROL_PAUSE => session.send(Command::Pause(true)),
            abi::CONTROL_RESUME => session.send(Command::Pause(false)),
            id if menu_bit(id).is_some() => {
                let bit = menu_bit(id).unwrap();
                if session.shared.menu.load(Ordering::Acquire) & bit == 0 {
                    return Err(invalid(abi::INVALID_STATE));
                }
                session.send(Command::Menu(bit))
            }
            _ => Err(invalid(abi::UNSUPPORTED)),
        }
    })
}

unsafe extern "C" fn set_paused(
    handle: abi::Session,
    paused: u32,
    error: *mut abi::Error,
) -> abi::Status {
    let command = match paused {
        0 => abi::CONTROL_RESUME,
        1 => abi::CONTROL_PAUSE,
        _ => return boundary(error, || Err(invalid(abi::INVALID_ARGUMENT))),
    };
    unsafe { control(handle, command, error) }
}

pub(crate) static CPU: abi::CpuFrameV1 = abi::CpuFrameV1 {
    header: abi::CpuFrameV1::HEADER,
    frame: Some(frame),
};

pub(crate) static CONTROL: abi::SessionControlV1 = abi::SessionControlV1 {
    header: abi::SessionControlV1::HEADER,
    control: Some(control),
};

pub(crate) static PAUSE: abi::SessionPauseV1 = abi::SessionPauseV1 {
    header: abi::SessionPauseV1::HEADER,
    set_paused: Some(set_paused),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_input_accepts_the_displayed_frame_not_only_the_latest() {
        let pointer = |generation| abi::InputEvent {
            kind: abi::INPUT_POINTER_MOVE,
            pressed: 0,
            repeat: 0,
            button: 0,
            physical_key: abi::Bytes::EMPTY,
            logical_key: abi::Bytes::EMPTY,
            x: 1.0,
            y: 2.0,
            displayed: abi::FrameIdentity {
                session_epoch: 7,
                output_epoch: OUTPUT_EPOCH,
                generation,
            },
            window: abi::WindowState {
                drawable_width: 800,
                drawable_height: 600,
                scale_factor: 1.0,
                focused: 1,
                suspended: 0,
            },
        };
        assert_eq!(
            pointer_input_generation(&[pointer(9)], 12, 7, false),
            Ok(Some(9))
        );
        assert_eq!(
            pointer_input_generation(&[pointer(9), pointer(11)], 12, 7, false),
            Ok(Some(11))
        );
        assert_eq!(
            pointer_input_generation(&[pointer(13)], 12, 7, true),
            Ok(Some(13))
        );
        assert_eq!(
            pointer_input_generation(&[pointer(13)], 12, 7, false),
            Err(abi::STALE_CONTEXT)
        );
        let mut stale = pointer(9);
        stale.displayed.generation = 0;
        assert_eq!(
            pointer_input_generation(&[stale], 12, 7, false),
            Err(abi::STALE_CONTEXT)
        );
        let mut other_session = pointer(9);
        other_session.displayed.session_epoch = 6;
        assert_eq!(
            pointer_input_generation(&[other_session], 12, 7, false),
            Err(abi::STALE_CONTEXT)
        );
        let mut other_output = pointer(9);
        other_output.displayed.output_epoch = 2;
        assert_eq!(
            pointer_input_generation(&[other_output], 12, 7, false),
            Err(abi::STALE_CONTEXT)
        );
    }

    #[test]
    fn epsilon_fade_in_distinguishes_ctrl_and_unread_text() {
        use system_epsilon::{Revision, audio::Command::Music, control::State};
        let fade = Music {
            stem: b"track",
            repeat: false,
            fade_ms: 250,
        };
        let instant = Music {
            stem: b"track",
            repeat: true,
            fade_ms: 0,
        };
        for rev in [Revision::E1, Revision::E2] {
            let mut state = State::new(rev);
            assert_eq!(epsilon_audio(fade, &state, false, None), fade);
            assert_eq!(epsilon_audio(fade, &state, true, Some(8)), instant);
            match rev {
                Revision::E1 => state
                    .config_mut()
                    .set_e1_setting(system_epsilon::e1_settings::Setting::SkipAll, 1)
                    .unwrap(),
                Revision::E2 => state
                    .config_mut()
                    .set_setting(system_epsilon::settings::Setting::SkipAll, 1)
                    .unwrap(),
            }
            assert_eq!(epsilon_audio(fade, &state, true, Some(8)), fade);
            state.mark_read(8).unwrap();
            assert_eq!(epsilon_audio(fade, &state, true, Some(8)), instant);
        }
    }

    #[test]
    fn e2_ctrl_skip_respects_read_flags_and_stale_key_up() {
        let mut cfg = system_epsilon::save::Config::initial(system_epsilon::Revision::E2);
        cfg.set_setting(system_epsilon::settings::Setting::SkipAll, 0)
            .unwrap();
        cfg.set_read(7, true).unwrap();
        let mut state = system_epsilon::control::State::with_config(cfg);
        assert!(epsilon_can_skip(&state, Some(7)));
        assert!(!epsilon_can_skip(&state, Some(8)));
        assert!(!epsilon_can_skip(&state, None));
        assert!(!epsilon_can_skip(&state, Some(208454)));
        state.mark_read(208454).unwrap();
        assert!(epsilon_can_skip(&state, Some(208454)));
        state
            .config_mut()
            .set_setting(system_epsilon::settings::Setting::SkipAll, 1)
            .unwrap();
        assert!(epsilon_can_skip(&state, Some(8)));
        let mut controls = Controls::default();
        let event = Event::Text(0, b"test");
        let key = |generation, code, state| {
            Some(Command::Input(
                generation,
                vec![RuntimeEvent::Key {
                    code,
                    state,
                    modifiers: shinki_emu_sdk::runtime::KeyModifiers {
                        shift: false,
                        control: true,
                        alt: false,
                        super_key: false,
                    },
                }],
            ))
        };
        for code in [KeyCode::ControlLeft, KeyCode::ControlRight] {
            controls.dispatch(key(2, code, KeyState::Pressed), 2, Dialect::E2, &event);
        }
        controls.dispatch(
            key(2, KeyCode::ControlRight, KeyState::Released),
            3,
            Dialect::E2,
            &event,
        );
        assert_eq!(controls.ctrl_held, 1);
        controls.dispatch(
            Some(Command::Input(
                3,
                vec![RuntimeEvent::WindowFocused { focused: false }],
            )),
            3,
            Dialect::E2,
            &event,
        );
        assert_eq!(controls.ctrl_held, 0);
    }

    #[test]
    fn reveal_after_menu_rejects_clicks_from_the_previous_screen() {
        let mut first = 10;
        let mut controls = Controls::default();
        let event = Event::Text(0, b"line");
        let mut click = |shown, generation, last| {
            let mut command = Some(Command::Input(
                shown,
                vec![
                    RuntimeEvent::PointerMove { x: 2., y: 3. },
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    },
                ],
            ));
            refresh_line_input(&mut command, generation, &mut first, last);
            controls.dispatch(command, generation, Dialect::E1, &event)
        };
        assert!(matches!(click(10, 12, 12), Some(Input::Advance)));
        assert!(click(13, 15, 12).is_none());
        assert!(click(13, 16, 16).is_none());
        assert!(click(12, 16, 16).is_none());
        assert!(matches!(click(15, 16, 16), Some(Input::Advance)));
    }

    #[test]
    fn resume_does_not_override_suspension_or_replay_old_clicks() {
        let mut controls = Controls::default();
        let event = Event::Text(0, b"test");
        let mut dispatch = |cmd| controls.dispatch(Some(cmd), 2, Dialect::E2, &event);
        let click = |generation| {
            Command::Input(
                generation,
                vec![
                    RuntimeEvent::PointerMove { x: 2.0, y: 3.0 },
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    },
                ],
            )
        };
        dispatch(Command::Pause(true));
        dispatch(Command::Input(
            2,
            vec![RuntimeEvent::WindowSuspended { suspended: true }],
        ));
        dispatch(Command::Pause(false));
        assert!(dispatch(click(2)).is_none());
        dispatch(Command::Input(
            2,
            vec![RuntimeEvent::WindowSuspended { suspended: false }],
        ));
        assert!(dispatch(click(1)).is_none());
        assert!(matches!(dispatch(click(2)), Some(Input::Advance)));
    }
}

#[test]
fn hide_hit_does_not_advance_or_steal_overlapping_system_button() {
    for (full, x, y, expected) in [
        (false, 752., 441., HIDE_BIT),
        (true, 738., 520., SYSTEM_BIT),
        (true, 739., 520., HIDE_BIT),
    ] {
        let mut controls = Controls {
            window: u8::from(full),
            ..Default::default()
        };
        let cmd = Command::Input(
            1,
            vec![
                RuntimeEvent::PointerMove { x, y },
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                },
            ],
        );
        assert!(
            controls
                .dispatch(Some(cmd), 1, Dialect::E2, &Event::Text(0, b"x"))
                .is_none()
        );
        assert_eq!(controls.menu, Some(expected));
    }
}

#[test]
fn e1_ctrl_and_voice_cut_have_independent_config_flags() {
    use system_epsilon::e1_settings::Setting;
    let mut cfg = system_epsilon::save::Config::initial(system_epsilon::Revision::E1);
    cfg.set_e1_setting(Setting::SkipAll, 0).unwrap();
    cfg.set_e1_setting(Setting::CutVoice, 0).unwrap();
    cfg.set_read(12, true).unwrap();
    let mut state = system_epsilon::control::State::with_config(cfg);
    assert!(epsilon_can_skip(&state, Some(12)));
    assert!(!epsilon_can_skip(&state, Some(13)));
    assert!(!cut_voice(state.config()));
    state
        .config_mut()
        .set_e1_setting(Setting::SkipAll, 1)
        .unwrap();
    assert!(epsilon_can_skip(&state, Some(13)));
    assert!(!cut_voice(state.config()));
    state
        .config_mut()
        .set_e1_setting(Setting::CutVoice, 1)
        .unwrap();
    assert!(cut_voice(state.config()));
}

// E1 470840 enters 491440 only for the full-page layout.
fn page_fade_ms(dialect: Dialect, mode: u8) -> u64 {
    match (dialect, mode) {
        (Dialect::E1, 1) => 400,
        (Dialect::E2, 1) => 500,
        _ => 0,
    }
}

#[test]
fn only_full_pages_wait_for_window_transitions() {
    for mode in [0, 5, 10] {
        assert_eq!(page_fade_ms(Dialect::E1, mode), 0);
    }
    assert_eq!(page_fade_ms(Dialect::E1, 1), 400);
    assert_eq!(page_fade_ms(Dialect::E2, 1), 500);
    assert_eq!(page_fade_ms(Dialect::E2, 0), 0);
}

fn e1_right_action(setting: u8, window: u8) -> u32 {
    match setting {
        1 => HIDE_BIT,
        2 if window == 0 => NOTEBOOK_BIT,
        2 => 0,
        _ => SYSTEM_BIT,
    }
}

#[test]
fn e1_secondary_click_does_not_override_explicit_menu() {
    assert_eq!(e1_right_action(0, 0), SYSTEM_BIT);
    assert_eq!(e1_right_action(1, 1), HIDE_BIT);
    assert_eq!(e1_right_action(2, 0), NOTEBOOK_BIT);
    assert_eq!(e1_right_action(2, 1), 0);
    assert_eq!(e1_right_action(2, 10), 0);
    let mut controls = Controls::default();
    let event = Event::Text(0, b"x");
    for (button, target) in [
        (PointerButton::Secondary, E1_RIGHT_BIT),
        (PointerButton::Primary, SYSTEM_BIT),
    ] {
        let cmd = Command::Input(
            1,
            vec![
                RuntimeEvent::PointerMove { x: 741., y: 580. },
                RuntimeEvent::PointerButton {
                    button,
                    state: KeyState::Pressed,
                },
            ],
        );
        assert!(
            controls
                .dispatch(Some(cmd), 1, Dialect::E1, &event)
                .is_none()
        );
        assert_eq!(controls.menu.take(), Some(target));
    }
    let cmd = Command::Input(
        2,
        vec![RuntimeEvent::PointerButton {
            button: PointerButton::Secondary,
            state: KeyState::Pressed,
        }],
    );
    let choice = Event::Choice(1, vec![b"a", b"b"]);
    assert!(
        controls
            .dispatch(Some(cmd), 2, Dialect::E1, &choice)
            .is_none()
    );
    assert_eq!(controls.menu.take(), Some(E1_RIGHT_BIT));
}

fn e1_window_button(window: u8, x: f32, y: f32) -> Option<usize> {
    const FULL: [(i32, i32, i32, i32); 9] = [
        (757, 402, 775, 426),
        (753, 440, 780, 458),
        (755, 471, 779, 490),
        (755, 504, 778, 522),
        (751, 532, 782, 555),
        (757, 562, 774, 586),
        (757, 329, 773, 340),
        (757, 353, 773, 364),
        (757, 377, 773, 388),
    ];
    const BUTTONS: [(i32, i32, i32, i32); 10] = [
        (740, 464, 779, 480),
        (737, 489, 783, 504),
        (737, 512, 782, 526),
        (737, 534, 782, 549),
        (740, 556, 792, 572),
        (740, 578, 778, 595),
        (687, 492, 703, 503),
        (687, 505, 703, 516),
        (687, 518, 703, 529),
        (737, 405, 780, 453),
    ];
    let buttons = match window {
        1 => &FULL[..],
        10 => &BUTTONS[..9],
        _ => &BUTTONS[..],
    };
    buttons.iter().position(|&(l, t, r, b)| {
        (l as f32..r as f32).contains(&x) && (t as f32..b as f32).contains(&y)
    })
}

#[test]
fn e1_window_clicks_and_auto_speed_use_e1_config() {
    assert_eq!(e1_window_button(0, 738., 512.), Some(2));
    assert_eq!(e1_window_button(0, 738., 526.), None);
    assert_eq!(e1_window_button(0, 687., 518.), Some(8));
    assert_eq!(e1_window_button(0, 779., 452.), Some(9));
    assert_eq!(e1_window_button(10, 779., 452.), None);
    assert_eq!(e1_window_button(10, 738., 512.), Some(2));
    assert_eq!(e1_window_button(1, 757., 402.), Some(0));
    assert_eq!(e1_window_button(1, 757., 377.), Some(8));
    assert_eq!(e1_window_button(1, 773., 377.), None);
    let mut cfg = system_epsilon::save::Config::initial(system_epsilon::Revision::E1);
    cfg.set_e1_setting(system_epsilon::e1_settings::Setting::AutoSpeed, 80)
        .unwrap();
    let mut mode = system_epsilon::settings::Playback::Auto;
    assert!(!mode.advance(&cfg, false, 600, None));
    assert!(mode.advance(&cfg, false, 601, None));
    assert!(!mode.advance(&cfg, false, 601, Some(true)));
}

fn epsilon_effect_ended(
    event: &Event<'_>,
    config: &system_epsilon::save::Config,
    controls: &Controls,
) -> bool {
    use system_epsilon::{
        Revision, e1_settings::Setting, layers::Command as L, narration::Command as N,
        settings::Playback,
    };
    let ctrl = controls.ctrl_held != 0;
    if config.revision() == Revision::E2 {
        return e2_effect_ended(event, config, ctrl);
    }
    match event {
        // E1 483850 ties pulses to screen transitions, not screen effects.
        Event::Layers(L::Pulse { .. }) => {
            ctrl || controls.epsilon_playback == Playback::Skip
                || matches!(config.e1_setting(Setting::ScreenSwitchOff), Ok(1))
        }
        // 473B50 / 489210
        Event::Layers(L::Shake { .. }) | Event::Narration(N::Wait { .. }) => {
            ctrl || matches!(config.e1_setting(Setting::ScreenEffectOff), Ok(1))
        }
        _ => false,
    }
}

fn e2_effect_ended(event: &Event<'_>, config: &system_epsilon::save::Config, ctrl: bool) -> bool {
    use system_epsilon::{Scene, layers::Command as L, narration::Command as N, settings::Setting};
    match event {
        // 452540 checks the screen-effect switch. 443A00 and 45A060
        // instead use the scene-effect switch one byte later.
        Event::Layers(L::Pulse { .. }) => {
            ctrl || matches!(config.setting(Setting::ScreenEffectOff), Ok(1))
        }
        Event::Layers(L::Shake { .. }) | Event::Narration(N::Wait { .. }) => {
            ctrl || matches!(config.setting(Setting::SceneEffectOff), Ok(1))
        }
        Event::Wait(_)
        | Event::Narration(N::Text { .. })
        | Event::Scene(Scene::Present { .. })
        | Event::Layers(L::Present { .. } | L::Expression { .. }) => ctrl,
        _ => false,
    }
}

#[test]
fn e2_effect_switches_do_not_skip_dialogue_or_each_other() {
    use system_epsilon::{layers::Command as L, narration::Command as N, settings::Setting};
    let mut cfg = system_epsilon::save::Config::initial(system_epsilon::Revision::E2);
    let pulse = Event::Layers(L::Pulse {
        effect: 3,
        duration: 100,
    });
    let shake = Event::Layers(L::Shake {
        direction: 0,
        repeat: false,
        amplitude: 8,
        period: 300,
    });
    let clock = Event::Narration(N::Wait { slot: 0, ms: 100 });
    let caption = Event::Narration(N::Text {
        x: 0,
        y: 0,
        bytes: b"xy",
    });
    for (screen, scene) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        cfg.set_setting(Setting::ScreenEffectOff, screen).unwrap();
        cfg.set_setting(Setting::SceneEffectOff, scene).unwrap();
        assert_eq!(e2_effect_ended(&pulse, &cfg, false), screen == 1);
        assert_eq!(e2_effect_ended(&shake, &cfg, false), scene == 1);
        assert_eq!(e2_effect_ended(&clock, &cfg, false), scene == 1);
        assert!(!e2_effect_ended(&caption, &cfg, false));
        for event in [&pulse, &shake, &clock, &caption, &Event::Wait(100)] {
            assert!(e2_effect_ended(event, &cfg, true));
        }
        assert!(!e2_effect_ended(&Event::Text(0, b"x"), &cfg, true));
    }
}

#[test]
fn epsilon_choice_follow_consumes_the_arrival_click() {
    use system_epsilon::{Revision, e1_settings, save::Config, settings};
    for rev in [Revision::E1, Revision::E2] {
        let mut cfg = Config::initial(rev);
        for value in [0, 1] {
            match rev {
                Revision::E1 => cfg
                    .set_e1_setting(e1_settings::Setting::CursorFollow, value)
                    .unwrap(),
                Revision::E2 => cfg
                    .set_setting(settings::Setting::CursorFollow, value)
                    .unwrap(),
            }
            assert_eq!(choice_follow_enabled(&cfg), value == 1);
        }
    }
    let mut controls = Controls::default();
    let mut answer = Some(Input::Select(1));
    assert!(controls.follow_first_row(149_999_999, &mut answer));
    assert!(answer.is_none());
    assert_eq!(controls.focused, None);
    answer = Some(Input::Select(1));
    assert!(!controls.follow_first_row(150_000_000, &mut answer));
    assert!(answer.is_none());
    assert_eq!(controls.focused, Some(0));
    controls.ctrl_held = 1;
    assert!(!controls.follow_first_row(0, &mut answer));
    assert_eq!(controls.focused, Some(0));
}

#[test]
fn right_click_on_choice_routes_to_menu_without_selecting() {
    let event = Event::Choice(1, vec![b"first", b"second"]);
    for (dialect, expected) in [
        (Dialect::E1, Some(E1_RIGHT_BIT)),
        (Dialect::E2, Some(SYSTEM_BIT)),
        (Dialect::O1, None),
    ] {
        let mut controls = Controls::default();
        let click = |generation| {
            Some(Command::Input(
                generation,
                vec![RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }],
            ))
        };
        assert!(controls.dispatch(click(1), 2, dialect, &event).is_none());
        assert_eq!(controls.menu, None);
        assert!(controls.dispatch(click(2), 2, dialect, &event).is_none());
        assert_eq!(controls.menu, expected);
    }
}

#[test]
fn epsilon_fast_effects_preserve_loop_and_distinguish_fade_predicate() {
    use system_epsilon::{Revision, audio::Command::Effect, control::State, settings::Setting};
    let mut state = State::new(Revision::E2);
    let effect = |fade_ms| Effect {
        channel: 1,
        stem: b"rain",
        repeat: true,
        fade_ms,
    };
    state.mark_read(3).unwrap();
    for setting in [0, 1] {
        state
            .config_mut()
            .set_setting(Setting::SkipAll, setting)
            .unwrap();
        for id in [Some(3), Some(4)] {
            assert!(!skip_epsilon_effect(&state, id, 1, true));
            for (channel, repeat) in [(0, false), (1, false), (0, true)] {
                assert_eq!(
                    skip_epsilon_effect(&state, id, channel, repeat),
                    setting == 0 || id == Some(3)
                );
            }
            assert_eq!(epsilon_audio(effect(100), &state, false, id), effect(100));
            assert_eq!(
                epsilon_audio(effect(100), &state, true, id),
                effect(if setting == 1 || id == Some(3) {
                    0
                } else {
                    100
                })
            );
        }
    }
    let state = State::new(Revision::E1);
    assert!(skip_epsilon_effect(&state, None, 0, false));
    assert!(!skip_epsilon_effect(&state, None, 1, true));
}

#[test]
fn epsilon_voice_follows_text_skip_instead_of_effect_skip() {
    use system_epsilon::{Revision, control::State, settings::Playback};
    for revision in [Revision::E1, Revision::E2] {
        let mut state = State::new(revision);
        state.mark_read(9).unwrap();
        for (ctrl_held, epsilon_playback, skip) in [
            (0, Playback::Manual, false),
            (1, Playback::Manual, true),
            (0, Playback::Skip, true),
        ] {
            let controls = Controls {
                ctrl_held,
                epsilon_playback,
                ..Default::default()
            };
            assert_eq!(controls.skip_voice(&state, Some(9)), skip);
            assert!(!controls.skip_voice(&state, Some(10)));
        }
    }
}

#[test]
fn e1_pulse_and_shake_follow_separate_switches() {
    use system_epsilon::{
        Revision, e1_settings::Setting, layers::Command as L, settings::Playback,
    };
    let mut cfg = system_epsilon::save::Config::initial(Revision::E1);
    let pulse = Event::Layers(L::Pulse {
        effect: 3,
        duration: 100,
    });
    let shake = Event::Layers(L::Shake {
        direction: 0,
        repeat: false,
        amplitude: 8,
        period: 300,
    });
    let mut controls = Controls::default();
    for (transition, effect) in [(1, 1), (1, 0), (0, 1), (0, 0)] {
        cfg.set_e1_setting(Setting::ScreenSwitchOff, transition)
            .unwrap();
        cfg.set_e1_setting(Setting::ScreenEffectOff, effect)
            .unwrap();
        assert_eq!(
            epsilon_effect_ended(&pulse, &cfg, &controls),
            transition != 0
        );
        assert_eq!(epsilon_effect_ended(&shake, &cfg, &controls), effect != 0);
    }
    controls.epsilon_playback = Playback::Skip;
    assert!(epsilon_effect_ended(&pulse, &cfg, &controls));
    assert!(!epsilon_effect_ended(&shake, &cfg, &controls));
    controls.ctrl_held = 1;
    assert!(epsilon_effect_ended(&shake, &cfg, &controls));
    assert!(!epsilon_effect_ended(
        &Event::Layers(L::StopShake),
        &cfg,
        &controls
    ));
}
