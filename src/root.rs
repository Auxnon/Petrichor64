#[cfg(all(feature = "midi", not(target_arch = "wasm32")))]
use crate::midi;
#[cfg(feature = "audio")]
use crate::sound::{self, SoundCommand};
use crate::{
    bundle::BundleManager, ent_manager::EntManager, global::Global, lua_define::MainPacket,
    model::ModelManager, texture::TexManager, types::ValueMap,
};
#[cfg(feature = "headed")]
use crate::{
    ent_manager::InstanceBuffer,
    gfx::Gfx,
    global::StateChange,
    render::{self, DrawState},
};

use std::sync::mpsc::{channel, Receiver, Sender};
#[cfg(any(
    feature = "headed",
    all(feature = "audio", not(target_arch = "wasm32"))
))]
use std::sync::Arc;

// use tracy::frame;
use crate::world::World;
use crate::{gui::Gui, log::LogType};
#[cfg(feature = "headed")]
use colored::Colorize;
use rustc_hash::FxHashMap;
#[cfg(feature = "headed")]
use winit::window::Window;

/// Entity batches to draw, per bundle. Keyed so the renderer can walk them in
/// `layer_order()` — the app's first, then any overlay above it.
#[cfg(feature = "headed")]
type IB = FxHashMap<u8, InstanceBuffer>;
#[cfg(not(feature = "headed"))]
type IB = ();

/** All centralized engines and factories to be passed around in the main thread */
pub struct Core {
    pub global: Global,
    /** despite it's unuse, this stream needs to persist or sound will not occur */
    #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
    _stream: Option<cpal::Stream>,
    /// Live microphone capture, if one is in flight. Held only to keep the input
    /// stream open; dropped as soon as `mic_done` flips, which releases the mic
    /// (and clears the OS "in use" indicator) rather than holding it open.
    #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
    pub mic_stream: Option<cpal::Stream>,
    #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
    pub mic_done: Arc<std::sync::atomic::AtomicBool>,
    /// The live input stream `hear(ch)` opened, held open until `hear()` or the
    /// next app load drops it (releasing the microphone).
    #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
    pub mic_live: Option<cpal::Stream>,
    /// Web audio output (wasm): schedules PCM chunks on the AudioContext clock.
    /// Pumped once per frame; replaces the native cpal stream.
    #[cfg(all(feature = "audio", target_arch = "wasm32"))]
    pub web_audio: Option<crate::sound::WebOut>,
    #[cfg(feature = "audio")]
    pub singer: Sender<SoundCommand>,
    /// `policy.audio` off: where the sound commands go to be dropped, so the
    /// sound natives have a live channel to send on (`drop_unheard`).
    #[cfg(feature = "audio")]
    deaf: Option<Receiver<SoundCommand>>,

    pub world: World,
    pub pitcher: Sender<MainPacket>,

    pub gui: Gui,
    #[cfg(feature = "headed")]
    pub gfx: Gfx<'static>,
    /// Headless input: a background thread feeds stdin lines here.
    #[cfg(not(feature = "headed"))]
    pub cli_thread_receiver: Receiver<String>,

    // spin_sleep uses std::time internally, which panics on wasm. On the web,
    // frame pacing comes from requestAnimationFrame + ControlFlow::WaitUntil, so
    // the LoopHelper is simply absent there.
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(deprecated)]
    pub loop_helper: spin_sleep::LoopHelper,
    pub tex_manager: TexManager,
    pub model_manager: ModelManager,
    pub ent_manager: EntManager,
    pub bundle_manager: BundleManager,

    pub completed_bundles: FxHashMap<u8, bool>,

    pub loggy: crate::log::Loggy,

    pub instance_buffers: IB,

    /// What this instance's cart may reach (`host.rs`). `chor` runs open.
    /// Read when a bundle's VM is built, so set it before the cart loads.
    pub policy: crate::host::Policy,

    /// What the engine wants that only whoever owns the window can do: quit,
    /// grab the pointer, hide the cursor. The host takes them with
    /// `Instance::requests` (with the ones `Gfx` queued) and decides.
    pub requests: Vec<crate::host::Request>,
    /// The folder the running cart's `stow`ed slots are kept in, when the
    /// policy keeps them in one (`open_saves`).
    pub save_dir: Option<std::path::PathBuf>,
    /// The host channel's main-thread end (`host_post` / `host_take`).
    pub host: crate::host::HostLink,
    /// What `app.swap` last applied to each script of an edited app, by
    /// (bundle, path): the source its VM is really running, which the next swap
    /// is compared against. Empty until an editor swaps something.
    pub live_src: std::collections::HashMap<(u8, String), String>,
    /// A quit, load or reset held until the overlays agree (`may_leave`).
    pub leaving: Option<crate::command::Leaving>,
    /// `snap(path)`: where the next frame's scene goes, as (folder, path in
    /// it). The render takes it and leaves the gui out of that frame.
    pub snap_next: Option<(String, String)>,
    /// Set while a held leave is carried out, so it isn't asked about again.
    pub leave_free: bool,
    /// `attr{resolution=N}` from an overlay: the scene renders at N while
    /// that overlay is awake, and the app's own resolution comes back when it
    /// sleeps or closes (`render_resolution`).
    pub overlay_res: Option<(u8, f32)>,
    /// The tool that was up when the "no signal" stand-in opened over it
    /// (`open_nil_tool`): woken again when the stand-in closes.
    pub nil_return: Option<u8>,
    /// `reload` on the web, where there's no folder to read the cart from
    /// again: the web host fetches it again and rebuilds the VM from it.
    pub web_reload: bool,
    /// Typed text not yet posted to the cart's worker (`HostToVm::Text`).
    #[cfg(target_arch = "wasm32")]
    pub web_typed: Vec<String>,
    /// The VM worker's ask main hasn't answered yet (`ask.rs`): polled after
    /// each tick, and the worker gets no loop while it waits.
    #[cfg(target_arch = "wasm32")]
    pub web_ask: Option<crate::ask::Poll>,
    /// The tools' VM workers (`web_vm.rs`).
    #[cfg(all(feature = "headed", target_arch = "wasm32"))]
    pub web_vms: Vec<crate::web_vm::WebVm>,
    /// `app.swap` on the web: the swap for the cart's worker, posted by the
    /// web host (`HostToVm::Swap`), and what finishes it when the worker
    /// answers (`VmToHost::Swapped`, `Core::swap_done`).
    #[cfg(target_arch = "wasm32")]
    pub web_swap: Option<(String, String, String)>,
    #[cfg(target_arch = "wasm32")]
    pub web_swap_key: Option<((u8, String), String)>,
    #[cfg(target_arch = "wasm32")]
    pub web_swap_wait: Option<(
        (u8, String),
        String,
        std::sync::mpsc::SyncSender<crate::command::SwapOut>,
    )>,
    /// The gear and command strip (strip.rs).
    pub strip: crate::strip::State,
}

//DEV consider atomics such as AtomicU8 for switch_board or lazy static primatives

/// Apply the graphics "chip" preset: 0=R00, 1=R43, 2=R30 — see `guide/chip.md`.
/// Rust-side constants, not Lua-authored numbers, shared by the `chip()` native
/// (`MainCommmand::SetChip`) and the `--! 0xNN` script header, so the preset
/// values only live in one place. A free function (not a `Core` method) taking
/// `global`/`gfx` directly: the load path calls this while a `&mut Bundle`
/// borrowed from `core.bundle_manager` is still alive, and a `&mut self` method
/// can't prove it only touches disjoint fields the way explicit field borrows can.
pub fn apply_chip(global: &mut Global, #[cfg(feature = "headed")] gfx: &mut Gfx, chip_id: u8) {
    global.chip = chip_id;
    // Only screen_effects/the sampler are headed concepts; global.chip itself
    // is tracked headlessly too.
    #[cfg(feature = "headed")]
    match chip_id {
        1 => {
            // R43 (N64-ish): soft pixelation, full bilinear blur (both filters
            // Linear), a gentle fog bump. No wobble/affine/dither — the N64 was
            // perspective-correct.
            global.screen_effects.crt_resolution = 480.;
            global.screen_effects.vertex_snap = 0.;
            // 60 tiles, in the fog's own units, 16 a tile
            global.screen_effects.fog = 960.;
            gfx.set_filter_mode(false, false);
        }
        2 => {
            // R30 (PS1-ish): blocky resolution, nonzero vertex_snap (clip-space
            // wobble, and the same value also gates affine UVs + dithering in
            // shader.wgsl), both filters Nearest (no texture filtering at all).
            global.screen_effects.crt_resolution = 240.;
            global.screen_effects.vertex_snap = 1.5;
            global.screen_effects.fog = 0.;
            gfx.set_filter_mode(true, true);
        }
        _ => {
            // R00 (modern/default): today's exact values, so an app that never
            // calls chip() is unaffected.
            global.screen_effects.crt_resolution = 720.;
            global.screen_effects.vertex_snap = 0.;
            global.screen_effects.fog = 0.;
            gfx.set_filter_mode(true, false);
        }
    }
}

/// Apply the display "monitor" preset: 0=LCD, 1=Slot, 2=Grille — see
/// `guide/mon.md`. Sets everything the CRT post-pass owns except
/// `crt_resolution`/`vertex_snap`/filtering, which stay chip-owned. Free
/// function for the same reason as `apply_chip`.
pub fn apply_monitor(global: &mut Global, monitor_id: u8) {
    global.monitor = monitor_id;
    #[cfg(feature = "headed")]
    match monitor_id {
        1 => {
            // Slot (slot-mask CRT): softer consumer-set look.
            global.screen_effects.modernize = 0.;
            global.screen_effects.corner_harshness = 1.2;
            global.screen_effects.corner_ease = 3.5;
            global.screen_effects.dark_factor = 0.5;
            global.screen_effects.low_range = 0.05;
            global.screen_effects.high_range = 0.6;
            global.screen_effects.glitchiness = [0.16, 0., 0.04];
            global.screen_effects.lumen_threshold = 0.2;
        }
        2 => {
            // Grille (aperture-grille CRT): crisp/punchy pro look.
            global.screen_effects.modernize = 0.;
            global.screen_effects.corner_harshness = 0.4;
            global.screen_effects.corner_ease = 5.0;
            global.screen_effects.dark_factor = 0.25;
            global.screen_effects.low_range = 0.03;
            global.screen_effects.high_range = 0.5;
            global.screen_effects.glitchiness = [0.05, 0., 0.01];
            global.screen_effects.lumen_threshold = 0.15;
        }
        _ => {
            // LCD: modernize>0 bypasses the CRT pass entirely.
            global.screen_effects.modernize = 1.;
        }
    }
}

impl<'core> Core {
    /// A core that draws to `rwindow`, on a device of its own: `chor`. Exits
    /// with an error window if there's no GPU to be had.
    #[cfg(feature = "headed")]
    pub async fn new(rwindow: Arc<Window>) -> (Self, Receiver<MainPacket>) {
        match Gfx::connect(rwindow, None).await {
            Ok(link) => Self::build(link, crate::host::Policy::open()),
            Err(e) => {
                crate::error_window(e.into());
                std::process::exit(1);
            }
        }
    }

    /// A core on `link`'s device, drawing where the link says: a window's
    /// surface (`Gfx::connect`) or a texture on a host's device
    /// (`Gfx::host_link`). `policy` is what its carts may reach.
    #[cfg(feature = "headed")]
    pub fn build(
        link: crate::gfx::GpuLink<'static>,
        policy: crate::host::Policy,
    ) -> (Self, Receiver<MainPacket>) {
        let tex_manager = crate::texture::TexManager::new();
        let (gfx, gui_pipeline, sky_pipeline) = Gfx::build(link, &tex_manager);
        println!("{}", "== begin ==".on_green());
        let model_manager = ModelManager::init(&gfx.device);
        let mut ent_manager = EntManager::new(&gfx.device);
        let global = Global::new();
        let mut loggy = crate::log::Loggy::new();
        let psize = winit::dpi::PhysicalSize::new(1280, 960);
        let gui_scaled = Gfx::compute_gui_size(&global.gui_params, psize, 1., 1);
        println!("gui_scaled: {:?}", gui_scaled);
        let mut gui = Gui::new(&gfx, gui_pipeline, sky_pipeline, gui_scaled, &mut loggy);

        let (w, h) = gui.get_console_size();
        loggy.set_dimensions(w, h);
        gui.add_text("initialized".to_string());

        if global.console {
            gui.enable_console(&loggy)
        }

        let world = World::new(loggy.make_sender());
        #[cfg(not(target_arch = "wasm32"))]
        #[allow(deprecated)]
        let loop_helper = spin_sleep::LoopHelper::builder()
            .report_interval_s(0.5) // report every half a second
            .build_with_target_rate(60.0); // limit to X FPS if possible

        // Native: a cpal output stream (own audio thread). Web: cpal's WebAudio
        // backend crackles on the main thread, so we drive Web Audio ourselves
        // (an AudioWorklet, or a scheduled-buffer fallback). Both share the same synth.
        //
        // `policy.audio` off: no stream at all. The sound natives still send
        // their commands, so the other end of the channel is kept (`deaf`) and
        // emptied each tick instead of played.
        #[cfg(feature = "audio")]
        let mut deaf = None;
        #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
        let (stream_result, singer) = if policy.audio {
            let (stream, singer) = sound::init();
            let stream = match stream {
                Ok(stream) => Some(stream),
                Err(e) => {
                    loggy.log(
                        LogType::CoreError,
                        &format!("sound stream error, continuing in silence!: {}", e),
                    );
                    None
                }
            };
            (stream, singer)
        } else {
            let (singer, audience) = channel();
            deaf = Some(audience);
            (None, singer)
        };
        #[cfg(all(feature = "audio", target_arch = "wasm32"))]
        let (web_audio, singer) = if policy.audio {
            let (web_audio_res, singer) = sound::init_web();
            let web_audio = match web_audio_res {
                Ok(w) => Some(w),
                Err(e) => {
                    loggy.log(
                        LogType::CoreError,
                        &format!("web audio init failed, continuing in silence!: {:?}", e),
                    );
                    None
                }
            };
            (web_audio, singer)
        } else {
            let (singer, audience) = channel();
            deaf = Some(audience);
            (None, singer)
        };
        // MIDI in: grab the first available input port at boot so a plugged-in
        // (or OS-paired Bluetooth) controller just plays the synth. No device is
        // the normal case, so a failure here is logged at most, never fatal. The
        // connection lives in `midi`'s statics, so there's nothing to store.
        #[cfg(all(feature = "midi", not(target_arch = "wasm32")))]
        if policy.audio {
            match midi::open(singer.clone(), None) {
                Ok(port) => loggy.log(LogType::Config, &format!("midi in: {}", port)),
                Err(e) => loggy.log(LogType::Config, &format!("no midi in ({})", e)),
            }
        }

        ent_manager.uniform_alignment = gfx.uniform_alignment as u32;

        let (pitcher, catcher) = channel::<MainPacket>();
        let core = Self {
            global,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            _stream: stream_result,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_stream: None,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_live: None,
            #[cfg(all(feature = "audio", target_arch = "wasm32"))]
            web_audio,
            #[cfg(feature = "audio")]
            singer,
            #[cfg(feature = "audio")]
            deaf,
            world,
            pitcher,
            gui,
            #[cfg(not(target_arch = "wasm32"))]
            loop_helper,
            tex_manager,
            model_manager,
            ent_manager,
            bundle_manager: BundleManager::new(),
            policy: policy,
            requests: Vec::new(),
            save_dir: None,
            host: Default::default(),
            live_src: Default::default(),
            leaving: None,
            snap_next: None,
            leave_free: false,
            overlay_res: None,
            nil_return: None,
            web_reload: false,
            #[cfg(target_arch = "wasm32")]
            web_typed: vec![],
            #[cfg(target_arch = "wasm32")]
            web_ask: None,
            #[cfg(all(feature = "headed", target_arch = "wasm32"))]
            web_vms: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_swap: None,
            #[cfg(target_arch = "wasm32")]
            web_swap_key: None,
            #[cfg(target_arch = "wasm32")]
            web_swap_wait: None,
            strip: Default::default(),
            loggy,
            gfx,
            completed_bundles: FxHashMap::default(),
            #[cfg(feature = "headed")]
            instance_buffers: FxHashMap::default(),
            #[cfg(not(feature = "headed"))]
            instance_buffers: (),
        };
        (core, catcher)
    }

    /// Headless Core: no GPU/window. Builds the same managers without a Gfx and
    /// spins a stdin reader thread for CLI input.
    #[cfg(not(feature = "headed"))]
    pub async fn new() -> (Self, Receiver<MainPacket>) {
        let tex_manager = crate::texture::TexManager::new();
        let model_manager = ModelManager::init();
        let ent_manager = EntManager::new();
        let global = Global::new();
        let mut loggy = crate::log::Loggy::new();
        let mut gui = Gui::new((256, 256), &mut loggy);

        let (w, h) = gui.get_console_size();
        loggy.set_dimensions(w, h);
        gui.add_text("initialized".to_string());

        let world = World::new(loggy.make_sender());
        let loop_helper = spin_sleep::LoopHelper::builder()
            .report_interval_s(0.5)
            .build_with_target_rate(60.0);

        // The TUI backend puts the terminal in raw mode and reads stdin itself
        // via crossterm; a second blocking line-reader thread on the same fd
        // would race it for bytes. `cli_thread_sender` only moves into that
        // thread below, which only exists outside the render-tui build — so
        // it's an unused-variable warning there, not (as leaving it
        // underscore-prefixed here would silently become once the build below
        // actually used it) a name that plain doesn't exist.
        let (cli_thread_sender, cli_thread_receiver) = channel::<String>();
        #[cfg(not(feature = "render-tui"))]
        std::thread::spawn(move || loop {
            let mut line = String::new();
            match std::io::stdin().read_line(&mut line) {
                // 0 bytes == EOF (stdin closed / piped input exhausted): stop
                // reading instead of spinning on empty lines forever.
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if cli_thread_sender.send(line).is_err() {
                        break;
                    }
                }
            }
        });

        // Sound needs no window: start the same cpal stream the windowed build
        // does. This used to hand out `channel().0`, a sender whose receiver was
        // already dropped, so the first `instr()`/`sfx()` failed with "sending
        // on a closed channel" and took the app's main() down with it (TUI
        // Roomer never got past its sound setup).
        #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
        let (stream, singer) = sound::init();
        #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
        let stream_result = match stream {
            Ok(stream) => Some(stream),
            Err(e) => {
                loggy.log(
                    LogType::CoreError,
                    &format!("sound stream error, continuing in silence!: {}", e),
                );
                None
            }
        };
        #[cfg(all(feature = "audio", target_arch = "wasm32"))]
        let singer = channel().0;

        let (pitcher, catcher) = channel::<MainPacket>();
        let core = Self {
            global,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            _stream: stream_result,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_stream: None,
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
            mic_live: None,
            #[cfg(feature = "audio")]
            singer,
            #[cfg(feature = "audio")]
            deaf: None,
            world,
            pitcher,
            gui,
            cli_thread_receiver,
            loop_helper,
            tex_manager,
            model_manager,
            ent_manager,
            bundle_manager: BundleManager::new(),
            policy: crate::host::Policy::open(),
            requests: Vec::new(),
            save_dir: None,
            host: Default::default(),
            live_src: Default::default(),
            leaving: None,
            snap_next: None,
            leave_free: false,
            overlay_res: None,
            nil_return: None,
            web_reload: false,
            #[cfg(target_arch = "wasm32")]
            web_typed: vec![],
            #[cfg(target_arch = "wasm32")]
            web_ask: None,
            #[cfg(all(feature = "headed", target_arch = "wasm32"))]
            web_vms: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_swap: None,
            #[cfg(target_arch = "wasm32")]
            web_swap_key: None,
            #[cfg(target_arch = "wasm32")]
            web_swap_wait: None,
            strip: Default::default(),
            loggy,
            completed_bundles: FxHashMap::default(),
            instance_buffers: (),
        };
        (core, catcher)
    }

    #[cfg(feature = "headed")]
    /// Re-unproject the cursor against the *current* pointer position, using the
    /// camera matrices cached by the last render.
    ///
    /// The ray was only ever computed inside `render`, which runs after Lua has
    /// already read it for the frame — so `mus().vx/vy/vz` lagged the pointer by a
    /// frame. Barely visible with a mouse, which you move toward a target and hold
    /// still on; wrong with touch, where a finger appears at its destination and the
    /// press-edge frame therefore carried a ray aimed at wherever the pointer was
    /// before. Tapping one piano key straight after another played the old one.
    ///
    /// The camera matrices are a frame old, which costs nothing here: the pointer
    /// position is what picking depends on, and a camera that moved slightly since
    /// last frame shifts the ray far less than a stale cursor does.
    pub fn refresh_cursor_ray(&mut self) {
        if let Some((persp, view)) = self.global.last_cam_matrices {
            crate::ray::trace(self, persp, view);
        }
    }

    #[cfg(feature = "headed")]
    pub fn resize(&mut self, new_size: winit::dpi::PhysicalSize<u32>) {
        if new_size.width > 0 && new_size.height > 0 {
            self.gfx.set_config_size(new_size);

            // Queue one rebuild unless one is already pending; the delay below
            // debounces a drag-resize into it. This used to test `state_delay == 0`
            // instead, which is also nonzero for unrelated reasons — the boot
            // config sets 8 — so a window the compositor resized right after
            // creation (any tiling WM) never rebuilt its targets and drew the frame
            // stretched or tiled until the next manual resize.
            let pending = self
                .global
                .state_changes
                .iter()
                .any(|s| matches!(s, StateChange::Resized));
            if !pending {
                self.global.state_changes.push(StateChange::Resized);
            }
            self.global.state_delay = 15;
            self.global.is_state_changed = true;
        }
    }

    #[cfg(feature = "headed")]
    pub fn debounced_resize(&mut self) {
        let gui_scaled = self.gfx.resize(&self.global.gui_params);
        self.gui
            .resize(&mut self.bundle_manager, gui_scaled, &self.gfx);
        let (con_w, con_h) = self.gui.get_console_size();
        self.loggy.set_dimensions(con_w, con_h);
        self.bundle_manager.resize(gui_scaled.0, gui_scaled.1);
    }

    pub fn val2float(val: &ValueMap) -> f32 {
        match val {
            ValueMap::Float(f) => *f,
            ValueMap::Integer(i) => *i as f32,
            ValueMap::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }
    pub fn val2bool(val: &ValueMap) -> bool {
        match val {
            ValueMap::Float(f) => *f != 0.0,
            ValueMap::Integer(i) => *i != 0,
            ValueMap::Bool(b) => *b,
            _ => false,
        }
    }
    pub fn val2array(val: &ValueMap) -> Vec<f32> {
        match val {
            ValueMap::Array(a) => a.iter().map(|v| Self::val2float(v)).collect::<Vec<f32>>(),
            ValueMap::Float(f) => vec![*f],
            _ => vec![],
        }
    }
    pub fn val2vec3(val: &ValueMap) -> [f32; 3] {
        match val {
            ValueMap::Array(a) => match a.len() {
                1 => [Self::val2float(&a[0]), 0., 0.],
                2 => [Self::val2float(&a[0]), Self::val2float(&a[1]), 0.],
                3 => [
                    Self::val2float(&a[0]),
                    Self::val2float(&a[1]),
                    Self::val2float(&a[2]),
                ],
                _ => [0., 0., 0.],
            },
            ValueMap::Float(f) => [*f, 0., 0.],
            _ => [0., 0., 0.],
        }
    }
    pub fn val2string(val: &ValueMap) -> Option<&String> {
        match val {
            ValueMap::String(s) => Some(s),
            _ => None,
        }
    }

    /// Swap in a new device after a lost one (`gpu_loss.rs`). Everything on
    /// the GPU is made again from what the engine keeps on the CPU: the atlas,
    /// the gui and sky rasters, model meshes and tile chunks. The VM, entities
    /// and world carry on as they were.
    #[cfg(feature = "headed")]
    pub fn restore_gpu(&mut self, link: crate::gfx::GpuLink<'static>) {
        let (mut gfx, gui_pipeline, sky_pipeline) = Gfx::build(link, &self.tex_manager);
        gfx.adopt(&self.gfx, &self.global.gui_params);
        self.gfx = gfx;
        // Before the rebuild, which makes its buffers through `BufferInit`.
        crate::gpu_loss::restored();
        self.gui.restore_gpu(&self.gfx, gui_pipeline, sky_pipeline);
        let device = &self.gfx.device;
        let mut remap = self.model_manager.restore_gpu(device);
        self.world.restore_gpu(device, &mut remap);
        self.ent_manager.restore_gpu(device, &mut remap);
        self.instance_buffers.clear();
    }

    #[cfg(feature = "headed")]
    pub fn render(&mut self) -> DrawState {
        self.global.delayed += 1;
        if self.global.delayed >= 128 {
            self.global.delayed = 0;
            println!("fps::{}", self.global.fps);
        }
        // self.loop_helper.loop_start();

        let res = render::render_loop(self, self.global.iteration);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(fps) = self.loop_helper.report_rate() {
            self.global.fps = fps;
        }
        res
        // self.loop_helper.loop_sleep(); //DEV better way to sleep that allows maincommands to come through but pauses render?
    }

    /// With no audio stream (`policy.audio` off), throw away the sound
    /// commands sent since the last tick.
    pub fn drop_unheard(&mut self) {
        #[cfg(feature = "audio")]
        if let Some(deaf) = &self.deaf {
            while deaf.try_recv().is_ok() {}
        }
    }

    pub fn toggle_fullscreen(&mut self) {
        self.global.fullscreen = !self.global.fullscreen;
        #[cfg(feature = "headed")]
        self.check_fullscreen();
    }

    #[cfg(feature = "headed")]
    pub fn check_fullscreen(&self) {
        if self.global.fullscreen != self.global.fullscreen_state {
            self.gfx.set_fullscreen(self.global.fullscreen);
        }
    }

    pub fn send_notification(&mut self, msg: &str) {
        self.gui.push_notif(msg);
    }

    pub fn log(&mut self, kind: LogType, msg: &str) {
        self.loggy.log(kind, msg);
        self.send_notification(msg);
    }

    /// The resolution the scene renders at this frame: an awake overlay's
    /// `attr{resolution}` if it set one, else the app's.
    #[cfg(feature = "headed")]
    pub fn render_resolution(&self) -> f32 {
        match self.overlay_res {
            Some((id, res))
                if self.bundle_manager.is_overlay(id) && !self.bundle_manager.is_asleep(id) =>
            {
                res
            }
            _ => self.global.screen_effects.crt_resolution,
        }
    }

    /// Window pixels a gui pixel, across and down. With `attr{crisp=true}` a
    /// whole number (`Gfx::crisp_gui_size`), the same both ways.
    #[cfg(feature = "headed")]
    pub fn gui_scale(&self) -> [f32; 2] {
        let win = [self.gfx.size.width.max(1), self.gfx.size.height.max(1)];
        let gui = [self.gui.size[0].max(1), self.gui.size[1].max(1)];
        if self.global.gui_params.crisp {
            let g = &self.gfx;
            let n = Gfx::crisp_px(&self.global.gui_params, g.size, g.scale, g.cell());
            if win[0].div_ceil(n) == gui[0] && win[1].div_ceil(n) == gui[1] {
                return [n as f32; 2];
            }
            // the raster is still the last size's, a resize on its way
            [
                win[0].div_ceil(gui[0]) as f32,
                win[1].div_ceil(gui[1]) as f32,
            ]
        } else {
            [
                win[0] as f32 / gui[0] as f32,
                win[1] as f32 / gui[1] as f32,
            ]
        }
    }

    /// How much of the gui raster the window shows, across and down: all of
    /// it, but for the part of a pixel a crisp one hangs off the edges.
    #[cfg(feature = "headed")]
    pub fn gui_shown(&self) -> [f32; 2] {
        let s = self.gui_scale();
        [
            self.gfx.size.width.max(1) as f32 / (self.gui.size[0].max(1) as f32 * s[0]),
            self.gfx.size.height.max(1) as f32 / (self.gui.size[1].max(1) as f32 * s[1]),
        ]
    }

    /// The point of the picture under a point of the window, both 0..1: the
    /// same, unless the CRT is bending it. Pointers come in through this, so a
    /// press lands on what is seen there.
    #[cfg(feature = "headed")]
    pub fn glass(&self, x: f32, y: f32) -> (f32, f32) {
        let fx = &self.global.screen_effects;
        if fx.modernize > 0. {
            return (x, y);
        }
        crate::crisp::bend(glam::vec2(x, y), fx.corner_harshness, fx.corner_ease).into()
    }

    /// Which bundle `id` is allowed to edit, and the directory it lives in — `None`
    /// unless `id` is an overlay the *engine* marked, and there's a real app under it.
    ///
    /// The `app.*` natives are only built for overlay VMs, so an app has nothing to
    /// call. This is the second lock: it means a packet claiming to be from an overlay
    /// gets nowhere, and it's the single place the edit target is decided, so no
    /// handler can quietly resolve a different one.
    pub fn overlay_edit_target(&self, id: u8) -> Option<(u8, String)> {
        if !self.bundle_manager.is_overlay(id) {
            return None;
        }
        let target = self.bundle_manager.edit_target()?;
        let dir = self.bundle_manager.get(target)?.get_directory()?;
        Some((target, dir.to_string()))
    }

    /// The edited app's folder for `app.read`, `app.write` and `app.list`,
    /// resolved the way the loader found it: a release build keeps apps
    /// under the home folder, not the working directory, so the bare name
    /// `new` and `load` were given points nowhere.
    pub fn overlay_dir(&self, id: u8) -> Option<String> {
        let (_, dir) = self.overlay_edit_target(id)?;
        Some(app_folder(&dir).unwrap_or(dir))
    }

    /// The edited app's folder (resolved), when its files can be written: the
    /// sender is an overlay and the app was loaded from a folder. A packed game
    /// has no files to write into.
    pub fn overlay_files(&self, id: u8) -> Result<(u8, String), String> {
        let (target, dir) = self.overlay_edit_target(id).ok_or("overlay only")?;
        let root = app_folder(&dir).ok_or("packed game, its files can't be changed")?;
        Ok((target, root))
    }

    pub fn log_channel_error(&mut self) {
        self.log(LogType::LuaSysError, "!!Channel error");
    }

    pub fn log_check<T>(&mut self, s: Result<(), std::sync::mpsc::SendError<T>>)
    where
        T: Send + 'static,
    {
        if let Err(_) = s {
            self.log_channel_error();
        }
    }

    // pub fn update_raster(&mut self, d: ScreenIndex) {
    //     if let Some(rasters) = self.bundle_manager.get_rasters(match d {
    //         ScreenIndex::Primary => 0,
    //         _ => 1,
    //     }) {
    //         self.gui.replace_image(rasters, d);
    //     }
    // }
}

/// The host's side of an instance: what its policy lets the cart reach, and the
/// host channel (guide/host.md).
impl Core {
    /// Set what this instance's cart may reach. Takes effect for VMs built after
    /// it, so call it before loading the cart. Closes the console if the new
    /// policy has none.
    pub fn set_policy(&mut self, policy: crate::host::Policy) {
        self.policy = policy;
        if !self.policy.console && self.global.console {
            self.global.console = false;
            #[cfg(feature = "headed")]
            self.gui.disable_console();
        }
    }

    /// host -> cart: queue a message for the cart's `host.recv()`. Kept until the
    /// cart reads it, across a load or reload (the oldest go past
    /// `host::HOST_QUEUE_CAP`). Dropped when the policy has no host channel.
    pub fn host_post(&mut self, msg: String) {
        if self.policy.host_messages {
            crate::host::push_capped(&mut self.host.inbox.lock(), msg);
        }
    }

    /// cart -> host: everything the cart `host.send`'d since the last call.
    pub fn host_take(&mut self) -> Vec<String> {
        self.host.outbox.drain(..).collect()
    }

    /// host -> cart: queue a call of the cart's global `name`, run ahead of its
    /// next `loop()`. Kept until the cart is loaded to hear it (the oldest go
    /// past `host::HOST_QUEUE_CAP`). Dropped, returning false, when the policy
    /// has no host channel or the call is past `host::call_fits`.
    pub fn call_post(&mut self, name: String, args: Vec<crate::host::Arg>) -> bool {
        if !self.policy.host_messages || !crate::host::call_fits(&name, &args) {
            return false;
        }
        crate::host::push_capped(&mut self.host.calls_in, (name, args));
        true
    }

    /// cart -> host: every `(name, args)` the cart `host.call`'d since the last
    /// call, in order.
    pub fn call_take(&mut self) -> Vec<crate::host::Call> {
        self.host.calls_out.drain(..).collect()
    }

    /// Hand the queued calls to the cart's Lua thread, which runs them
    /// ahead of the next loop it's sent (its channel is in order). Kept while
    /// there's no cart to take them (not loaded yet). On the web the VM is in
    /// a worker instead, and `call_inbox_drain` hands them to it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn call_deliver(&mut self) {
        if self.host.calls_in.is_empty() {
            return;
        }
        // The app, never an overlay: calls are the cart's, like `host`.
        let Some(lua) = self
            .bundle_manager
            .edit_target()
            .and_then(|id| self.bundle_manager.bundles.get(&id))
            .map(|b| &b.lua)
        else {
            return;
        };
        while let Some((k, v)) = self.host.calls_in.pop_front() {
            if let Err(back) = lua.call_named(k, v) {
                self.host.calls_in.push_front(back);
                return;
            }
        }
    }

    /// Typed text for the cart that has the keys (`cin(true)`).
    pub(crate) fn typed(&mut self, text: &str) {
        let owner = self.bundle_manager.input_owner();
        let Some(b) = self.bundle_manager.bundles.get(&owner) else {
            return;
        };
        if b.asleep || b.paused {
            return;
        }
        let sent = b.lua.text(text);
        // the web's cart has no Lua line on main: its host posts these
        #[cfg(target_arch = "wasm32")]
        if !sent && owner == 0 {
            self.web_typed.push(text.to_string());
        }
        let _ = sent;
    }

    /// The posted calls not yet handed to the VM worker
    /// (`HostToVm::Call`). Wasm only: natively `call_deliver` hands them over.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn call_inbox_drain(&mut self) -> Vec<crate::host::Call> {
        self.host.calls_in.drain(..).collect()
    }

    /// The posted messages not yet handed to the VM worker, for it to queue on
    /// its side (`HostToVm::Host`). Wasm only: natively the VM shares the inbox.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn host_inbox_drain(&mut self) -> Vec<String> {
        self.host.inbox.lock().drain(..).collect()
    }

    /// Where the cart's `io.get`/`io.set`/`glb` paths resolve (`Policy::files_dir`).
    /// A cart is loading: find its saves and put them where `pull` reads.
    pub(crate) fn open_saves(&mut self, cart: Option<&str>) {
        use crate::host::SaveTo;
        self.save_dir = match &self.policy.saves {
            SaveTo::Engine => crate::stow::default_dir(cart.unwrap_or("")),
            SaveTo::Folder(dir) => Some(dir.clone()),
            // a host's slots were handed over with the instance
            SaveTo::Host | SaveTo::Nowhere => return,
        };
        match &self.save_dir {
            Some(dir) => self.model_manager.rig.saves.load_dir(dir),
            None => self.model_manager.rig.saves.clear(),
        }
    }

    /// `stow` on the main thread: keep the slot beyond this run.
    pub(crate) fn keep_save(&mut self, slot: String, data: Option<std::sync::Arc<Vec<u8>>>) {
        use crate::host::SaveTo;
        match self.policy.saves {
            SaveTo::Nowhere => {}
            SaveTo::Host => self.requests.push(crate::host::Request::Stow {
                slot,
                data: data.map(|d| d.to_vec()),
            }),
            SaveTo::Engine | SaveTo::Folder(_) => {
                let Some(dir) = self.save_dir.clone() else {
                    self.loggy.log(LogType::IoError, "nowhere to keep saved data");
                    return;
                };
                if let Err(e) = crate::stow::write_slot(&dir, &slot, data.as_ref().map(|d| d.as_slice()))
                {
                    self.loggy
                        .log(LogType::IoError, &format!("saving {slot}: {e}"));
                }
            }
        }
    }

    /// A texture's current pixels written as a png at `file` inside `dir`
    /// (`app.png`, `io.png`).
    pub(crate) fn texture_png(&mut self, texture: &str, dir: &str, file: &str) -> Result<(), String> {
        let texture = texture.to_string();
        if self.tex_manager.get_tex_or_not(&texture).is_none() {
            return Err(format!("no texture {}", texture));
        }
        let img = self.tex_manager.get_img(&texture).2;
        let mut png: Vec<u8> = vec![];
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        crate::file_util::write_file_bytes_scrubbed(dir, file, &png).map_err(|e| e.to_string())
    }

    pub(crate) fn cart_files_dir(&mut self) -> Option<String> {
        let dir = self.bundle_manager.get_main_bundle().get_directory();
        self.policy.files_dir(dir)
    }
}

/// An app's folder, resolved the way the loader found it, if its files can be
/// written: natively a folder (not a packed game), on the web the cart's
/// files mounted under its name (`file_util::web`).
pub fn app_folder(dir: &str) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    return crate::file_util::web::files(dir).map(|_| dir.to_string());
    #[allow(unreachable_code)]
    {
        let root = crate::asset::resolve_app_path(dir);
        root.is_dir().then(|| root.display().to_string())
    }
}
