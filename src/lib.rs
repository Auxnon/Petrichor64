// #![windows_subsystem = "console"]
#![windows_subsystem = "windows"]
use std::sync::Arc;
// #![allow(warnings)]
use std::{env, sync::mpsc::Receiver, time::Duration};
// winit's event loop uses web-time's Instant on wasm (WaitUntil, timers), so
// alias Instant to the matching type per target to keep frame-pacing types aligned.
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use crate::log::LogType;
use colored::Colorize;
#[cfg(feature = "headed")]
use ent_manager::InstanceBuffer;
#[cfg(target_arch = "wasm32")]
use glam::vec2;
use global::StateChange;
use image::GenericImageView;
use itertools::Itertools;
use lua_define::{LuaResponse, MainPacket};
use root::Core;
use types::GlobalMap;

mod ask;
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
mod web_vm;
mod asset;
mod builtin;
mod chnk;
mod bundle;
mod cli;
mod collide;
mod command;
#[cfg(feature = "headed")]
mod controls;
#[cfg(feature = "headed")]
mod crisp;
#[cfg(target_os = "android")]
mod droid;
#[cfg(feature = "headed")]
mod ent;
mod ent_manager;
mod error;
mod file_util;
#[cfg(feature = "audio")]
mod fx;
#[cfg(feature = "headed")]
mod gfx;
mod global;
mod gltf_io;
#[cfg(feature = "headed")]
mod gpu_loss;
mod gui;
pub mod host;
#[cfg(feature = "headed")]
mod instance;
#[cfg(feature = "headed")]
pub use instance::Instance;
/// The wgpu and winit this engine was built with, for a host to share: its
/// device must be this wgpu's, and `Input::Key` takes this winit's `KeyCode`.
#[cfg(feature = "headed")]
pub use {wgpu, winit};
#[cfg(any(feature = "ws", feature = "online_capable"))]
mod json;
mod lens;
mod log;
mod lua_chnk;
#[cfg(any(feature = "ws", feature = "online_capable"))]
mod lua_connection;
mod lua_define;
mod lua_ent;
mod lua_img;
mod model;
#[cfg(feature = "online_capable")]
mod online;
#[cfg(feature = "online_capable")]
mod packet;
mod pad;
mod parse;
#[cfg(feature = "headed")]
mod pick;
mod pool;
#[cfg(feature = "headed")]
mod post;
#[cfg(feature = "headed")]
mod ray;
#[cfg(feature = "headed")]
mod render;
mod root;
#[cfg(all(feature = "headed", not(target_arch = "wasm32")))]
mod serve;
mod skeleton;
#[cfg(all(feature = "headed", not(target_arch = "wasm32")))]
mod snap;
#[cfg(feature = "audio")]
mod sound;
mod stow;
mod strip;
#[cfg(all(feature = "tui-embed", desktop))]
mod tui_embed;
#[cfg(feature = "ws")]
mod ws;
// MIDI input is native-only for now (midir has no wasm path wired up here).
#[cfg(all(feature = "midi", not(target_arch = "wasm32")))]
mod midi;
#[cfg(feature = "silt")]
mod silt_str;
mod template;
mod texture;
mod tile;
mod tile_grid;
mod tileset;
#[cfg(all(feature = "render-tui", not(target_arch = "wasm32")))]
mod tui;
mod types;
#[cfg(feature = "audio")]
mod vocaloid;

#[cfg(all(feature = "headed", feature = "render-tui"))]
compile_error!(
    "features `headed` and `render-tui` are mutually exclusive — pick one renderer backend"
);
mod unwrap;
#[cfg(feature = "picc")]
mod userdata_util;
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
mod web_worker;
#[cfg(target_arch = "wasm32")]
mod worker;
mod worker_protocol;
mod world;

use command::MainCommmand;
#[cfg(feature = "headed")]
use host::{Input, Request};
#[cfg(feature = "headed")]
use winit::error::EventLoopError;
#[cfg(feature = "headed")]
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalPosition,
    event::{DeviceEvent, DeviceId, ElementState, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey, PhysicalKey},
    window::{CursorGrabMode, Window, WindowAttributes, WindowId},
};

#[cfg(target_os = "windows")]
const OS: &str = "win";

#[cfg(target_os = "linux")]
const OS: &str = "nix";

#[cfg(target_os = "macos")]
const OS: &str = "mac";

#[cfg(target_arch = "wasm32")]
const OS: &str = "web";

// Visible to Lua, so games can adapt (touch-sized hit targets, no keyboard).
#[cfg(target_os = "android")]
const OS: &str = "droid";

/// How far in from each edge the system's bars reach, in window pixels: top,
/// right, bottom, left. Android reports the part of the window the app's
/// content view gets (`content_rect`), which leaves out the status and
/// navigation bars the surface is drawn under. winit doesn't announce a change
/// to it (it logs a TODO), so this is read every frame; it's a lock and a copy.
#[cfg(all(target_os = "android", feature = "headed"))]
fn android_inset(window: &winit::window::Window) -> [f32; 4] {
    use winit::platform::android::WindowExtAndroid;
    let r = window.content_rect();
    let size = window.inner_size();
    let (w, h) = (size.width as i32, size.height as i32);
    // Before the first layout the rect is empty: say nothing is covered.
    if r.right <= r.left || r.bottom <= r.top || w == 0 || h == 0 {
        return [0.; 4];
    }
    [
        r.top.clamp(0, h) as f32,
        (w - r.right).clamp(0, w) as f32,
        (h - r.bottom).clamp(0, h) as f32,
        r.left.clamp(0, w) as f32,
    ]
}

#[cfg(target_os = "ios")]
const OS: &str = "ios";

// Anything else native: better a build that runs and reports an odd name than one
// that won't compile because a platform wasn't foreseen here.
#[cfg(not(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "macos",
    target_os = "android",
    target_os = "ios",
    target_arch = "wasm32"
)))]
const OS: &str = "other";

const FPS: f32 = 60.;
/// How far the frame loop may lag before it drops the backlog (see about_to_wait).
#[cfg(feature = "headed")]
const MAX_FRAMES_BEHIND: u32 = 4;

/// Per-loop output of `Core::update`: the freshly-built entity instance buffers
/// under `headed`, nothing headless.
#[cfg(feature = "headed")]
type UpdateOut = rustc_hash::FxHashMap<u8, InstanceBuffer>;
#[cfg(not(feature = "headed"))]
type UpdateOut = ();

#[cfg(feature = "headed")]
pub struct App {
    window: Option<Arc<Window>>,
    /// Middle of the window in physical pixels, where a mouse grab parks the
    /// cursor. (It was a LogicalPosition holding physical numbers, so on a 2x
    /// display the cursor went to the bottom-right corner.)
    center: PhysicalPosition<f64>,
    /// The engine: `chor` is a host with one instance, drawn to the window's
    /// surface. Input goes in through it and its requests are all granted.
    inst: Option<Instance>,
    next_frame_time: Instant,
    frame_duration: Duration,
    /// A game named on the command line (or found by auto-load), applied on the
    /// first frame rather than during `resumed`. Unpacking a game is slow enough
    /// that doing it while the window is being created stops the OS activating it.
    #[cfg(not(target_arch = "wasm32"))]
    deferred_load: Option<String>,
    /// wasm builds init the engine asynchronously (wgpu adapter/device requests
    /// can't block the browser main thread). `resumed` kicks off the build via
    /// spawn_local and drops the finished Core here; the frame loop installs it
    /// once ready. Rc<RefCell<…>> is fine — wasm is single-threaded.
    #[cfg(target_arch = "wasm32")]
    pending_core: std::rc::Rc<std::cell::RefCell<Option<(Core, Receiver<MainPacket>)>>>,
    /// The VM web worker (wasm only). Spawned once; drives the Lua VM off-thread.
    #[cfg(target_arch = "wasm32")]
    worker: Option<crate::web_worker::WorkerHandle>,
    /// `--overlay <path>` from the command line: bring a tool up once the app is
    /// running. Engine-level by nature (whoever launched the binary is trusted), and
    /// deliberately not reachable from the app — same rule as the console command.
    #[cfg(not(target_arch = "wasm32"))]
    deferred_overlay: Option<String>,
    /// Set while the native window (and therefore the surface) is gone — Android
    /// tears it down whenever the app leaves the foreground. Named for what it means
    /// rather than "suspended", which is already a method on this type.
    surface_lost: bool,
    /// A lost GPU being restored (`gpu_loss.rs`): frames to wait before asking
    /// for a device again after a failed try.
    gpu_retry: u32,
    /// Frames drawn since the last restore, and how many losses in a row came
    /// soon after one: a device that keeps dying is asked for again less often.
    gpu_drawn: u32,
    gpu_quick: u32,
    /// A loss is being dealt with (its backoff is already set).
    gpu_down: bool,
    /// wasm: a device request is in flight, and lands here.
    #[cfg(target_arch = "wasm32")]
    pending_gpu:
        std::rc::Rc<std::cell::RefCell<Option<Result<crate::gfx::GpuLink<'static>, String>>>>,
    #[cfg(target_arch = "wasm32")]
    gpu_asking: bool,
    /// `CHOR_GPU_LOSE=secs`: when to lose the device on purpose, for testing.
    #[cfg(not(target_arch = "wasm32"))]
    gpu_test_loss: Option<std::time::Instant>,
    /// Set at boot when the game is compiled in (`include_auto`); the load itself
    /// happens on the first frame, so window activation isn't blocked by unpacking.
    #[cfg(all(not(target_arch = "wasm32"), feature = "include_auto"))]
    deferred_auto: bool,
    /// The file dialog (`Request::Open`) and what it has come back with.
    #[cfg(desktop)]
    picked: Picked,
    /// Whether the worker has been sent its Init + initial Load.
    #[cfg(target_arch = "wasm32")]
    worker_inited: bool,
    /// gui size the worker's rasters were last given (Init or Resize).
    #[cfg(target_arch = "wasm32")]
    worker_gui_size: [u32; 2],
    /// How many skeletons have been forwarded to the worker (skeleton::Rig::take_new).
    #[cfg(target_arch = "wasm32")]
    skeletons_sent: usize,
    /// Whether the worker has been told how its sound commands travel — given the
    /// worklet's command lane, or told none is coming. Settled once per session.
    #[cfg(all(target_arch = "wasm32", feature = "audio"))]
    sound_lane_settled: bool,
    /// Shared "app wants the mouse grabbed" flag (mirrors global.mouse_grab).
    /// The canvas mousedown handler reads it to decide whether to request
    /// pointer-lock (which browsers only grant from a user gesture).
    #[cfg(target_arch = "wasm32")]
    pointer_lock_wanted: std::rc::Rc<std::cell::RefCell<bool>>,
    /// The web AudioContext (a JS reference), shared so a DOM gesture handler can
    /// resume it — browsers start it suspended until the user interacts.
    /// Populated when the async Core is installed.
    #[cfg(all(target_arch = "wasm32", feature = "audio"))]
    audio_ctx: std::rc::Rc<std::cell::RefCell<Option<web_sys::AudioContext>>>,
    /// The game bundle, unzipped asynchronously (fetch or embedded). None until
    /// ready; the frame loop routes it to the worker/GPU/audio once present.
    #[cfg(target_arch = "wasm32")]
    pending_bundle: std::rc::Rc<std::cell::RefCell<Option<WasmBundle>>>,
    /// Where on the page this engine runs and what it loads (`start(root, ..)`).
    #[cfg(target_arch = "wasm32")]
    web: WebHost,
}

#[cfg(feature = "headed")]
impl Default for App {
    fn default() -> Self {
        Self {
            window: None,
            center: PhysicalPosition::new(320.0f64, 240.0f64),
            inst: None,
            next_frame_time: Instant::now(),
            frame_duration: Duration::from_secs_f32(1.0 / FPS),
            #[cfg(not(target_arch = "wasm32"))]
            deferred_load: None,
            #[cfg(target_arch = "wasm32")]
            pending_core: std::rc::Rc::new(std::cell::RefCell::new(None)),
            #[cfg(target_arch = "wasm32")]
            worker: None,
            #[cfg(all(not(target_arch = "wasm32"), feature = "include_auto"))]
            deferred_auto: false,
            #[cfg(desktop)]
            picked: Picked::default(),
            #[cfg(not(target_arch = "wasm32"))]
            deferred_overlay: None,
            surface_lost: false,
            gpu_retry: 0,
            gpu_drawn: u32::MAX,
            gpu_quick: 0,
            gpu_down: false,
            #[cfg(target_arch = "wasm32")]
            pending_gpu: std::rc::Rc::new(std::cell::RefCell::new(None)),
            #[cfg(target_arch = "wasm32")]
            gpu_asking: false,
            #[cfg(not(target_arch = "wasm32"))]
            gpu_test_loss: crate::gpu_loss::test_loss_at()
                .map(|s| std::time::Instant::now() + std::time::Duration::from_secs_f32(s)),
            #[cfg(target_arch = "wasm32")]
            worker_inited: false,
            #[cfg(target_arch = "wasm32")]
            worker_gui_size: [0, 0],
            #[cfg(target_arch = "wasm32")]
            skeletons_sent: 0,
            #[cfg(all(target_arch = "wasm32", feature = "audio"))]
            sound_lane_settled: false,
            #[cfg(target_arch = "wasm32")]
            pointer_lock_wanted: std::rc::Rc::new(std::cell::RefCell::new(false)),
            #[cfg(all(target_arch = "wasm32", feature = "audio"))]
            audio_ctx: std::rc::Rc::new(std::cell::RefCell::new(None)),
            #[cfg(target_arch = "wasm32")]
            pending_bundle: std::rc::Rc::new(std::cell::RefCell::new(None)),
            #[cfg(target_arch = "wasm32")]
            web: WebHost::default(),
        }
    }
}

#[cfg(feature = "headed")]
/// The window petrichor opens (icon is native-only; winit ignores it on web).
fn window_attributes() -> WindowAttributes {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let icon = image::load_from_memory(include_bytes!("../assets/petrichor-small-icon.png"))
            .expect("failed to load icon.png");
        let rgba = icon.as_rgba8().unwrap();
        let (width, height) = icon.dimensions();
        let bytes = rgba
            .chunks_exact(4)
            .flat_map(|p| p.iter().cloned())
            .collect::<Vec<_>>();
        let window_icon = winit::window::Icon::from_rgba(bytes, width, height).unwrap();
        WindowAttributes::default()
            .with_title("Petrichor64")
            .with_inner_size(winit::dpi::LogicalSize::new(640i32, 548i32))
            .with_window_icon(Some(window_icon))
    }
    #[cfg(target_arch = "wasm32")]
    WindowAttributes::default()
        .with_title("Petrichor64")
        .with_inner_size(winit::dpi::LogicalSize::new(640i32, 548i32))
}

/// The desktop's file dialog, off the event loop's thread: on Linux it is a
/// `zenity`/`kdialog` process, and waiting on it here would freeze the window
/// behind it. One at a time; asking again while one is up does nothing.
#[cfg(all(feature = "headed", desktop))]
struct Picked {
    tx: std::sync::mpsc::Sender<Option<String>>,
    rx: std::sync::mpsc::Receiver<Option<String>>,
    asking: bool,
}

#[cfg(all(feature = "headed", desktop))]
impl Default for Picked {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            tx,
            rx,
            asking: false,
        }
    }
}

#[cfg(all(feature = "headed", desktop))]
impl Picked {
    fn show() -> Option<String> {
        match native_dialog::DialogBuilder::file()
            .set_title("Open a game")
            .open_single_file()
            .show()
        {
            Ok(path) => path.map(|p| p.to_string_lossy().to_string()),
            Err(e) => {
                eprintln!("(couldn't show the file dialog: {})", e);
                None
            }
        }
    }

    fn ask(&mut self) {
        if self.asking {
            return;
        }
        self.asking = true;
        // AppKit only shows a panel from the main thread, where it runs its
        // own modal loop, so there it is simply waited for.
        #[cfg(target_os = "macos")]
        {
            let _ = self.tx.send(Self::show());
        }
        #[cfg(not(target_os = "macos"))]
        {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Self::show());
            });
        }
    }

    /// What has been chosen since the last call.
    fn take(&mut self) -> Vec<String> {
        let mut out = vec![];
        while let Ok(answer) = self.rx.try_recv() {
            self.asking = false;
            out.extend(answer);
        }
        out
    }
}

#[cfg(feature = "headed")]
impl App {
    /// Do what the engine asked of the window since the last tick. `chor`
    /// grants everything; another host picks.
    fn grant(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(inst), Some(w)) = (self.inst.as_mut(), self.window.as_ref()) else {
            return;
        };
        for request in inst.requests() {
            match request {
                Request::CursorVisible(on) => w.set_cursor_visible(on),
                Request::GrabPointer(true) => {
                    let _ = w.set_cursor_position(self.center);
                    w.set_cursor_grab(CursorGrabMode::Confined)
                        .or_else(|_| w.set_cursor_grab(CursorGrabMode::Locked))
                        .ok();
                }
                Request::GrabPointer(false) => {
                    let _ = w.set_cursor_grab(CursorGrabMode::None);
                }
                Request::Title(title) => {
                    // winit's web window only sets the canvas's `alt`,
                    // borrowing the canvas its event loop may hold ("RefCell
                    // already borrowed"); the page's title is what a window
                    // title means in a browser.
                    // On a <petrichor-64> element (one of maybe several
                    // engines on the page) it's the element's `title` event.
                    #[cfg(target_arch = "wasm32")]
                    if let Some(root) = self.web.root.as_ref() {
                        dispatch_detail(root, "title", &title);
                    } else if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                        doc.set_title(&title);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    w.set_title(&title);
                }
                // TODO windows;; macos use Fullscreen::Borderless
                Request::Fullscreen(on) => {
                    w.set_fullscreen(on.then(|| winit::window::Fullscreen::Borderless(None)))
                }
                // In logical points; a missing one keeps the current size.
                // The window's size is physical pixels, so it's converted
                // first: as it was, on a 2x display the dimension left out
                // doubled.
                Request::Size(x, y) => {
                    let now: winit::dpi::LogicalSize<f32> =
                        w.inner_size().to_logical(w.scale_factor());
                    let _ = w.request_inner_size(winit::dpi::LogicalSize::new(
                        x.unwrap_or(now.width).clamp(10., f32::INFINITY) as u32,
                        y.unwrap_or(now.height).clamp(10., f32::INFINITY) as u32,
                    ));
                }
                Request::Quit => event_loop.exit(),
                // Only a phone has a keyboard to bring up, or a share sheet.
                Request::Keyboard(_show) => {
                    #[cfg(target_os = "android")]
                    crate::droid::keyboard(_show);
                }
                Request::Share { path, mime } => {
                    #[cfg(target_os = "android")]
                    if let Err(e) = crate::droid::share(&path, mime) {
                        ::log::error!("petrichor64: {}", e);
                    }
                    #[cfg(not(target_os = "android"))]
                    let _ = (path, mime);
                }
                // `chor` saves to a folder (`SaveTo::Engine`), so never asks.
                Request::Stow { .. } => {}
                // `new` on the web: a `new` event on the element, `detail` the
                // name, for its page to make the app; with no element, the
                // site's own /new page.
                Request::New(_name) => {
                    #[cfg(target_arch = "wasm32")]
                    if let Some(root) = self.web.root.as_ref() {
                        dispatch_detail(root, "new", &_name);
                    } else if let Some(win) = web_sys::window() {
                        let q = js_sys::encode_uri_component(&_name);
                        let _ = win.location().assign(&format!("/new?name={}", q));
                    }
                }
                // A file the tools wrote, on the web: a `file` event on the
                // element, `detail` `{path, data}` (a Uint8Array, or null
                // for removed), for its page to keep.
                Request::File { path: _path, data: _data } => {
                    #[cfg(target_arch = "wasm32")]
                    if let Some(root) = self.web.root.as_ref() {
                        let detail = js_sys::Object::new();
                        let _ = js_sys::Reflect::set(&detail, &"path".into(), &_path.as_str().into());
                        let data: wasm_bindgen::JsValue = match &_data {
                            Some(b) => js_sys::Uint8Array::from(b.as_slice()).into(),
                            None => wasm_bindgen::JsValue::NULL,
                        };
                        let _ = js_sys::Reflect::set(&detail, &"data".into(), &data);
                        let init = web_sys::CustomEventInit::new();
                        init.set_detail(&detail);
                        if let Ok(e) = web_sys::CustomEvent::new_with_event_init_dict("file", &init) {
                            let _ = root.dispatch_event(&e);
                        }
                    }
                }
                Request::Open => {
                    #[cfg(target_os = "android")]
                    crate::droid::pick();
                    #[cfg(desktop)]
                    self.picked.ask();
                }
                Request::Clipboard(_text) => {
                    #[cfg(all(desktop, not(target_arch = "wasm32")))]
                    {
                        use clipboard::{ClipboardContext, ClipboardProvider};
                        if let Ok(mut ctx) = ClipboardContext::new() {
                            let _ = ctx.set_contents(_text);
                        }
                    }
                }
            }
        }
    }

    /// Drawing has stopped on a lost GPU (`gpu_loss.rs`): once a device can be
    /// had, get one and rebuild onto it. Native asks inline; the web can't
    /// block, so it asks once and picks the answer up on a later frame.
    fn restore_gpu(&mut self, #[allow(unused)] event_loop: &ActiveEventLoop) {
        let (Some(core), Some(window)) =
            (self.inst.as_mut().map(|i| &mut i.core), self.window.clone())
        else {
            return;
        };
        if !self.gpu_down {
            self.gpu_down = true;
            // Lost again within two seconds of coming back: wait 1s, 2s, 4s...
            // (to ~30s) before the next try, rather than rebuilding in a loop.
            self.gpu_quick = if self.gpu_drawn < 120 {
                self.gpu_quick + 1
            } else {
                0
            };
            if self.gpu_quick > 0 {
                self.gpu_retry = (60u32 << (self.gpu_quick - 1).min(5)).min(1800);
                ::log::warn!(
                    "gpu lost again soon after a restore; waiting {} frames",
                    self.gpu_retry
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(res) = self.pending_gpu.borrow_mut().take() {
            self.gpu_asking = false;
            match res {
                Ok(link) => {
                    core.restore_gpu(link);
                    self.gpu_down = false;
                    self.gpu_drawn = 0;
                }
                Err(e) => {
                    ::log::error!("gpu restore failed, trying again: {e}");
                    self.gpu_retry = 60;
                }
            }
            return;
        }
        if self.gpu_retry > 0 {
            self.gpu_retry -= 1;
            return;
        }
        if !crate::gpu_loss::ready() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // A new device on the old window hangs or crashes NVIDIA's Wayland
            // driver in its first present, so the device gets a window of its own,
            // the same as the old. Android has the one window it was given.
            #[cfg(not(target_os = "android"))]
            let window = {
                let title = window.title();
                let attrs = window_attributes()
                    .with_title(if title.is_empty() {
                        "Petrichor64".into()
                    } else {
                        title
                    })
                    .with_inner_size(window.inner_size())
                    .with_fullscreen(window.fullscreen());
                match event_loop.create_window(attrs) {
                    Ok(w) => {
                        let w = Arc::new(w);
                        w.focus_window();
                        self.window = Some(w.clone());
                        w
                    }
                    Err(e) => {
                        ::log::error!("no window for the restored gpu, trying again: {e}");
                        self.gpu_retry = 60;
                        return;
                    }
                }
            };
            let instance = core.gfx.release_surface();
            match pollster::block_on(crate::gfx::Gfx::connect(window.clone(), instance)) {
                Ok(link) => {
                    core.restore_gpu(link);
                    self.gpu_down = false;
                    self.gpu_drawn = 0;
                }
                Err(e) => {
                    ::log::error!("gpu restore failed, trying again: {e}");
                    self.gpu_retry = 60;
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if !self.gpu_asking {
            self.gpu_asking = true;
            let slot = self.pending_gpu.clone();
            let instance = core.gfx.instance();
            wasm_bindgen_futures::spawn_local(async move {
                let res = crate::gfx::Gfx::connect(window, instance).await;
                *slot.borrow_mut() = Some(res);
            });
        }
    }
}

#[cfg(feature = "headed")]
impl ApplicationHandler for App {
    /// Called when the event loop is ready and (on mobile/web) the app has resumed.
    /// This is where we create the window and initialise the engine.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            // Already built — but `resumed` is not a once-per-launch event on
            // mobile. Android destroys the native window whenever the app leaves
            // the foreground (locking the screen is enough) and calls this again
            // with a fresh one on the way back. The surface still points at the
            // window that's gone, so every frame drew nowhere and the app came
            // back black. Rebuild just the surface, keeping the device, the
            // pipelines and the running game.
            if self.surface_lost {
                self.surface_lost = false;
                let size = self
                    .window
                    .as_ref()
                    .map(|w| (w.inner_size(), w.scale_factor() as f32));
                if let Some(inst) = self.inst.as_mut() {
                    if inst.core.gfx.recreate_surface() {
                        ::log::info!("petrichor64: surface rebuilt after resume");
                        // Re-derive everything sized from the surface: the new
                        // window need not match the old one (rotation, a fold
                        // opening), and `resize` is already the path that rebuilds
                        // the depth texture, post targets and gui scaling.
                        if let Some((size, scale)) = size {
                            inst.resize((size.width, size.height), scale);
                        }
                    }
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            return;
        }

        #[allow(unused_mut)]
        let mut win_attr = window_attributes();
        #[cfg(target_arch = "wasm32")]
        if let Some(c) = self.web.canvas.clone() {
            use winit::platform::web::WindowAttributesExtWebSys;
            win_attr = win_attr.with_canvas(Some(c));
        }
        let window = Arc::new(
            event_loop
                .create_window(win_attr)
                .expect("failed to create window"),
        );
        self.window = Some(window.clone());
        // Ask the OS to bring us forward. Launched from a terminal the window can
        // otherwise open behind it and never take keyboard focus, which reads as
        // "the app ignores all input". A hint only — window managers may refuse it.
        #[cfg(not(target_arch = "wasm32"))]
        window.focus_window();

        // --- Native: build Core synchronously and load the default app. ---
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (mut core, catcher) = pollster::block_on(Core::new(window.clone()));

            // Boot to the built-in "nil" app (embedded nil.game.png via
            // load_empty -> get_logo). A command-line/auto game replaces it
            // below; with no arg, nil is the fallback state.
            crate::command::load_empty(&mut core);
            core.loggy.clear();

            core.global.state_changes.push(StateChange::Config);
            // Small delay so the console-app's pending requests finish before
            // the following config state change fires.
            core.global.state_delay = 8;
            core.global.is_state_changed = true;

            // `--overlay <path>`: applied after the app loads, on the first frame.
            #[cfg(not(target_arch = "wasm32"))]
            {
                let args: Vec<String> = env::args().collect();
                if let Some(i) = args.iter().position(|a| a == "--overlay") {
                    self.deferred_overlay = args.get(i + 1).cloned();
                }
            }

            // --- Auto-load or command-line file ---
            let maybe_load = if env::args().count() > 1 {
                Some(env::args().nth(1).unwrap())
            } else {
                crate::asset::check_for_auto()
            };

            if let Some(s) = maybe_load {
                core.global.console = false;
                core.gui.disable_console();
                // Defer the actual load to the first frame (see `about_to_wait`).
                // It used to run right here, but unpacking a game and decoding its
                // oggs is heavy, and `resumed` is where the window is created — a
                // long block in it means the OS never gets to activate the window,
                // so it opened behind the terminal and never took keyboard focus.
                // (The load has to happen *somewhere* explicit: the original code
                // only stashed the arg in `pending_load` and relied on the boot
                // app's drop()->quit(), which never fires at cold boot, so a
                // `.game.png` arg silently never loaded at all.)
                self.deferred_load = Some(s);
            } else {
                #[cfg(feature = "include_auto")]
                {
                    core.global.console = false;
                    core.gui.disable_console();
                    let _id = core.bundle_manager.console_bundle_target;
                    // Load the *compiled-in* bundle on the first frame (same
                    // deferral as a CLI path, for the same window-activation
                    // reason). This branch used to only disable the console and
                    // leave loading to `check_for_auto`, which looks for
                    // auto.game.png *next to the executable* — meaningless inside
                    // an APK, where there's no exe directory to sit beside. So a
                    // bundled game never started on Android; on desktop it worked
                    // only because the file happened to be there too.
                    self.deferred_auto = true;
                }

                #[cfg(not(feature = "include_auto"))]
                {
                    #[cfg(not(feature = "studio"))]
                    core.gui.disable_console();
                }
            }
            println!(
                "{} {}",
                "[ 1 ]".on_bright_purple(),
                "we built core".on_red()
            );
            self.inst = Some(Instance::wrap(core, catcher));
            // A game dragged over from another app (split screen, a files
            // app) lands as a drop, like a file dragged onto a desktop window.
            #[cfg(target_os = "android")]
            crate::droid::accept_drops();
        }

        // --- Web: attach the canvas to the DOM, then build Core asynchronously.
        // wgpu adapter/device requests can't block the browser main thread, so
        // Core::new is awaited in a spawned task and installed by the frame loop
        // once ready. The Lua VM is NOT loaded here — it runs in a web worker
        // (wired separately); wgpu still initialises and clears the canvas. ---
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowExtWebSys;
            crate::gpu_loss::set_target(self.web.root.clone());
            if let Some(canvas) = window.canvas() {
                // A canvas the host handed over is already where it wants it.
                if self.web.canvas.is_none() {
                    attach_canvas_to_dom(&canvas, self.web.root.as_ref());
                }
                install_keyboard_sink(&canvas);
                crate::gpu_loss::watch_canvas(&canvas);
                install_web_input_handlers(
                    &canvas,
                    self.pointer_lock_wanted.clone(),
                    #[cfg(feature = "audio")]
                    self.audio_ctx.clone(),
                );
            }
            let pending = self.pending_core.clone();
            let policy = self.web.policy.clone();
            wasm_bindgen_futures::spawn_local(async move {
                // Core::new, with this engine's policy from the start (it decides
                // whether there's an audio stream at all).
                let (core, catcher) = match crate::gfx::Gfx::connect(window, None).await {
                    Ok(link) => Core::build(link, policy),
                    Err(e) => {
                        crate::error_window(e.into());
                        return;
                    }
                };
                ::log::info!("petrichor64: core ready — wgpu initialised");
                *pending.borrow_mut() = Some((core, catcher));
            });

            // Load the game bundle in parallel (fetch /game.game.png or embedded
            // default), unzip in memory; the frame loop routes it once ready.
            let pending_bundle = self.pending_bundle.clone();
            let cart = self.web.cart.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(bundle) = load_wasm_bundle(WEB_DEFAULT_CART, cart.as_deref()).await {
                    *pending_bundle.borrow_mut() = Some(bundle);
                }
            });
        }
    }

    /// The native window is going away. On Android this fires whenever the app
    /// leaves the foreground — locking the screen is enough — and the surface built
    /// from that window dies with it. Stop drawing until `resumed` hands us a new
    /// one, rather than spending every frame failing to acquire a texture.
    ///
    /// Desktop and web never call this, so the flag simply stays false there.
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        ::log::info!("petrichor64: suspended — surface released");
        self.surface_lost = true;
        if let Some(inst) = &mut self.inst {
            inst.input(Input::Suspended);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // Ignore events for unknown windows.
        if self.window.as_ref().map_or(true, |w| w.id() != id) {
            return;
        }

        match event {
            // ----------------------------------------------------------------
            WindowEvent::CloseRequested => {
                println!("Close requested");
                // Overlays with unsaved work get to ask first; the exit then
                // comes back as `Request::Quit`.
                match self.inst.as_mut() {
                    Some(inst) => inst.core.quit(),
                    None => event_loop.exit(),
                }
            }

            // ----------------------------------------------------------------
            WindowEvent::Destroyed => {
                // Window gone — drop the engine so GPU resources are freed.
                self.inst = None;
            }

            // ----------------------------------------------------------------
            WindowEvent::Resized(physical_size) => {
                if let (Some(inst), Some(w)) = (&mut self.inst, self.window.as_ref()) {
                    inst.resize(
                        (physical_size.width, physical_size.height),
                        w.scale_factor() as f32,
                    );
                }
                // Keep the mouse-grab re-center position up to date.
                self.center = PhysicalPosition::new(
                    physical_size.width as f64 / 2.0,
                    physical_size.height as f64 / 2.0,
                );
            }

            // ----------------------------------------------------------------
            // Moved to a display with another scale (Retina <-> not). The
            // engine works in physical pixels throughout, and winit follows
            // this with a Resized when the physical size changes; re-derive
            // anyway in case it doesn't (same physical size, new scale), so
            // nothing sized from the old scale lingers.
            WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(inst), Some(w)) = (&mut self.inst, self.window.as_ref()) {
                    let s = w.inner_size();
                    inst.resize((s.width, s.height), w.scale_factor() as f32);
                }
            }

            // ----------------------------------------------------------------
            WindowEvent::RedrawRequested => {
                // Backgrounded on mobile: there is no surface to draw into, and
                // acquiring a texture would fail every frame until `resumed` builds
                // a new one.
                if self.surface_lost {
                    return;
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let (Some(at), Some(inst)) = (self.gpu_test_loss, &self.inst) {
                    if std::time::Instant::now() >= at {
                        self.gpu_test_loss = None;
                        crate::gpu_loss::simulate(&inst.core.gfx.device);
                    }
                }
                if crate::gpu_loss::is_lost() {
                    self.restore_gpu(event_loop);
                    return;
                }
                self.gpu_drawn = self.gpu_drawn.saturating_add(1);
                if let Some(inst) = &mut self.inst {
                    match inst.draw() {
                        render::DrawState::Success => {}
                        // Surface lost / outdated — reconfigure and try next frame.
                        render::DrawState::Resize => {
                            let sz = inst.core.gfx.size;
                            inst.core.resize(sz);
                        }
                        // Timeout / skip — just wait for the next frame.
                        render::DrawState::Skip => {}
                    }
                }
            }

            // ----------------------------------------------------------------
            // Everything below is input: translated to the engine's `Input`
            // and handed to the instance, as any host does.
            WindowEvent::KeyboardInput {
                event:
                    winit::event::KeyEvent {
                        physical_key,
                        logical_key,
                        state,
                        ..
                    },
                ..
            } => {
                let Some(inst) = &mut self.inst else {
                    return;
                };
                let pressed = state == ElementState::Pressed;
                if let PhysicalKey::Code(code) = physical_key {
                    inst.input(Input::Key { code, pressed });
                }
                // Typed characters, for the console: on every key-repeat, not
                // just once per Lua frame.
                if pressed {
                    match &logical_key {
                        Key::Character(c) => inst.input(Input::Text(c.to_string())),
                        Key::Named(NamedKey::Space) => inst.input(Input::Text(" ".into())),
                        _ => {}
                    }
                }
            }

            // ----------------------------------------------------------------
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::PointerMoved {
                        x: position.x as f32,
                        y: position.y as f32,
                    });
                }
            }

            // ----------------------------------------------------------------
            // winit reports touch the same way on Android, iOS and desktop
            // touchscreens. A pen reports a calibrated force with an altitude:
            // Apple Pencil on iOS, and a stylus on Android through the
            // vendored winit.
            WindowEvent::Touch(touch) => {
                let Some(inst) = &mut self.inst else {
                    return;
                };
                let (pen, pressure) = match touch.force {
                    Some(
                        f @ winit::event::Force::Calibrated {
                            altitude_angle: Some(_),
                            ..
                        },
                    ) => (true, f.normalized() as f32),
                    Some(f) => (false, f.normalized() as f32),
                    None => (false, 1.0),
                };
                inst.input(Input::Touch {
                    id: touch.id,
                    phase: match touch.phase {
                        winit::event::TouchPhase::Started => host::TouchPhase::Start,
                        winit::event::TouchPhase::Moved => host::TouchPhase::Move,
                        winit::event::TouchPhase::Ended => host::TouchPhase::End,
                        winit::event::TouchPhase::Cancelled => host::TouchPhase::Cancel,
                    },
                    x: touch.location.x as f32,
                    y: touch.location.y as f32,
                    pen,
                    pressure,
                });
            }

            // ----------------------------------------------------------------
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    winit::event::MouseButton::Left => host::Button::Left,
                    winit::event::MouseButton::Right => host::Button::Right,
                    winit::event::MouseButton::Middle => host::Button::Middle,
                    winit::event::MouseButton::Forward => host::Button::Forward,
                    _ => return,
                };
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::Button {
                        button,
                        pressed: state == ElementState::Pressed,
                    });
                }
            }

            // ----------------------------------------------------------------
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    // Normalise pixel scroll to approximate line units.
                    MouseScrollDelta::PixelDelta(pos) => {
                        (pos.x as f32 / 120.0, pos.y as f32 / 120.0)
                    }
                };
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::Wheel { x, y });
                }
            }

            // ----------------------------------------------------------------
            // Authoritative modifier state. Tracking press/release by hand
            // leaves modifiers stuck when a keyup is lost — common on the web
            // when a Cmd/Ctrl combo triggers a browser action. The browser
            // reports the true modifier state here, so syncing from it self-heals
            // (a stuck Cmd would otherwise turn every Enter into Cmd+Enter →
            // fullscreen, etc.).
            WindowEvent::ModifiersChanged(mods) => {
                let s = mods.state();
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::Modifiers {
                        alt: s.alt_key(),
                        ctrl: s.control_key(),
                        shift: s.shift_key(),
                        logo: s.super_key(),
                    });
                }
            }

            // ----------------------------------------------------------------
            // Losing focus (tab-away, or a browser/OS shortcut stealing the
            // keyup) would otherwise leave keys stuck down. Clear all key state.
            WindowEvent::Focused(false) => {
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::FocusLost);
                }
            }

            // ----------------------------------------------------------------
            WindowEvent::DroppedFile(path) => {
                if let Some(inst) = &mut self.inst {
                    inst.input(Input::Drop(path.as_os_str().to_string_lossy().to_string()));
                }
            }

            _ => {}
        }
    }

    /// Raw device events — used for relative mouse motion (independent of
    /// cursor position or acceleration).
    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta } = event {
            if let Some(inst) = &mut self.inst {
                inst.input(Input::PointerDelta {
                    dx: delta.0 as f32,
                    dy: delta.1 as f32,
                });
            }
        }
    }

    /// Called once per iteration of the event loop before sleeping.
    /// This is where the 60 Hz Lua update runs.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Apply a command-line / auto-loaded game, now that the window exists and
        // the OS has had a chance to bring it to the front. Doing this inside
        // `resumed` blocked window activation long enough that the window opened
        // behind the terminal and never took keyboard focus.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = self.deferred_load.take() {
            if let Some(inst) = self.inst.as_mut() {
                let core = &mut inst.core;
                crate::command::hard_reset(core);
                drain_stray_messages(&inst.catcher);
                if let Err(e) = crate::command::load_app(core, Some(&path), None, None, None) {
                    core.loggy.log(
                        LogType::CoreError,
                        &format!("failed to load {}: {}", path, e),
                    );
                }
            }
        }

        // Bring up a `--overlay` tool, once the app it edits is in place.
        #[cfg(not(target_arch = "wasm32"))]
        if self.deferred_load.is_none() {
            if let Some(path) = self.deferred_overlay.take() {
                if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                    match crate::command::load_overlay(core, &path) {
                        Ok(id) => ::log::info!("overlay '{}' up as bundle {}", path, id),
                        Err(e) => ::log::error!("overlay '{}' failed: {}", path, e),
                    }
                }
            }
        }

        // The game baked in at compile time (`include_auto`), for builds that have
        // no filesystem to find it on — an APK, or a relocated desktop binary.
        #[cfg(all(not(target_arch = "wasm32"), feature = "include_auto"))]
        if self.deferred_auto {
            self.deferred_auto = false;
            if let Some(inst) = self.inst.as_mut() {
                let core = &mut inst.core;
                crate::command::hard_reset(core);
                drain_stray_messages(&inst.catcher);
                let payload = include_bytes!("../auto.game.png").to_vec();
                ::log::info!("loading included game ({} bytes)", payload.len());
                if let Err(e) =
                    crate::command::load_app(core, Some("INCLUDE_AUTO"), Some(payload), None, None)
                {
                    core.loggy.log(
                        LogType::CoreError,
                        &format!("failed to load the included game: {}", e),
                    );
                }
            }
        }

        // Install the asynchronously-built Core once it's ready (web only).
        #[cfg(target_arch = "wasm32")]
        if self.inst.is_none() {
            if let Some((core, catcher)) = self.pending_core.borrow_mut().take() {
                // Share the AudioContext with the gesture handlers so they can
                // resume it on first interaction (browsers start it suspended).
                #[cfg(feature = "audio")]
                {
                    *self.audio_ctx.borrow_mut() = core.web_audio.as_ref().map(|w| w.context());
                }
                let mut inst = Instance::wrap(core, catcher);
                // Core::new sized itself while the canvas wasn't laid out (a
                // 640x548 fallback), and any Resized that came while it was
                // being built found no engine to apply to. Catch up to the canvas.
                if let Some(w) = self.window.as_ref() {
                    let s = w.inner_size();
                    inst.resize((s.width, s.height), w.scale_factor() as f32);
                }
                self.inst = Some(inst);
            }
        }

        // Drive the VM web worker (§4d). Spawn it once; once its wasm is ready,
        // send Init + an initial Load; then post a Loop each iteration and drain
        // whatever VmToHost it produced. For now the drained messages are just
        // logged — applying them to the renderer is the next step.
        #[cfg(target_arch = "wasm32")]
        {
            use crate::worker_protocol::HostToVm;
            if self.worker.is_none() {
                // the tools' workers (web_vm.rs) are the same script
                crate::web_vm::set_worker_url(&self.web.worker);
                match crate::web_worker::WorkerHandle::spawn(&self.web.worker) {
                    Ok(w) => {
                        ::log::info!("petrichor64: VM worker spawned");
                        self.worker = Some(w);
                    }
                    Err(e) => web_sys::console::error_1(
                        &format!("VM worker spawn failed: {:?}", e).into(),
                    ),
                }
            }
            // Settle how the worker's sound commands travel, once. Either it gets
            // the worklet's command lane (a note goes straight from Lua to the audio
            // thread) or it's told none is coming, so it stops holding commands back
            // and routes them here for the fallback scheduler. Until one of the two
            // arrives the worker buffers — see web/worker.js for why switching
            // mid-stream would reorder `instr`/`smpl` against the notes using them.
            #[cfg(feature = "audio")]
            if !self.sound_lane_settled {
                if let (Some(w), Some(core)) =
                    (&self.worker, self.inst.as_mut().map(|i| &mut i.core))
                {
                    if w.is_ready() {
                        if let Some(out) = core.web_audio.as_mut() {
                            if let Some(port) = out.take_command_port() {
                                w.give_sound_port(port);
                                self.sound_lane_settled = true;
                                ::log::info!(
                                    "web audio: VM worker owns the command lane (notes bypass \
                                     the main thread)"
                                );
                            } else if out.is_fallback() {
                                w.tell_no_sound_lane();
                                self.sound_lane_settled = true;
                            }
                        }
                    }
                }
            }

            // Console lines from the page (`Engine::command`), as if typed.
            let lines: Vec<String> = self.web.commands.borrow_mut().drain(..).collect();
            if let Some(i) = self.inst.as_mut() {
                for line in lines {
                    crate::core_console_command(&mut i.core, &line, Some(&i.catcher));
                }
            }
            // `reload` (Ctrl+R, the console, a page's `command('reload')`):
            // there's no folder here to read again, so the cart is fetched
            // again and the worker's VM rebuilt from it (a second Init
            // replaces it, and the worker keeps its sound lane).
            if self.inst.as_ref().is_some_and(|i| i.core.web_reload) {
                // `command::reload` dropped the cart's textures, models,
                // entities and tiles (`soft_reset`), and kept the tools'.
                if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                    core.web_reload = false;
                }
                self.worker_inited = false;
                self.skeletons_sent = 0;
                *self.pending_bundle.borrow_mut() = None;
                // The cart's files as the tools left them, else fetched again.
                let name = self.web.cart.clone().unwrap_or("game".into());
                if let Some(files) = crate::file_util::web::files(&name) {
                    *self.pending_bundle.borrow_mut() = Some(wasm_bundle_from_files(files));
                } else {
                    let pending_bundle = self.pending_bundle.clone();
                    let cart = self.web.cart.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        if let Some(bundle) =
                            load_wasm_bundle(WEB_DEFAULT_CART, cart.as_deref()).await
                        {
                            *pending_bundle.borrow_mut() = Some(bundle);
                        }
                    });
                }
            }

            let mut drained: Vec<crate::worker_protocol::VmToHost> = Vec::new();
            if let Some(w) = &self.worker {
                if w.is_ready() {
                    if !self.worker_inited {
                        // Once the bundle has finished unzipping, route it: load
                        // textures into the GPU atlas + decode sounds into the
                        // mixer (main thread), and send scripts + main() to the
                        // VM worker. Until then, retry next frame. Not before
                        // the Core is up either: its textures, console and
                        // policy are what this routes into (with several
                        // engines starting at once the bundle can win the race,
                        // and the cart then ran with `Policy::open()`).
                        let bundle = match self.inst.is_some() {
                            true => self.pending_bundle.borrow_mut().take(),
                            false => None,
                        };
                        if let Some(bundle) = bundle {
                            if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                                // Set up bundle 0's main-side world (GPU meshing +
                                // mapper); the worker owns the tile data and syncs
                                // chunks here.
                                core.world.init_local(0);
                                // The cart is bundle 0 on main too, so the tools
                                // have an app to edit (`edit_target`) and their
                                // bookkeeping (pause, input, sleep) has it. Its
                                // VM is this host's worker, so the bundle's own
                                // Lua line stays closed.
                                let name = self.web.cart.clone().unwrap_or("game".into());
                                if !core.bundle_manager.bundles.contains_key(&0) {
                                    core.bundle_manager.make_bundle(Some(&name), None, Some(&name));
                                }
                                // Its folder, for the tools (`app.read`, ...).
                                crate::file_util::web::mount(&name, bundle.files.clone());
                                // A game is starting: close the boot console, as
                                // the native auto-load path does.
                                core.global.console = false;
                                core.gui.disable_console();
                                for (name, png) in &bundle.textures {
                                    core.load_wasm_texture(name, png);
                                }
                                // Models after textures, as native does, so a
                                // model naming an asset texture finds it.
                                for (name, bytes) in &bundle.models {
                                    core.load_wasm_model(name, bytes);
                                }
                                #[cfg(feature = "audio")]
                                crate::asset::load_sounds_from_buffers(
                                    bundle.sounds.clone(),
                                    &core.singer,
                                    &mut core.loggy,
                                );
                            }
                            let size = self
                                .inst
                                .as_ref()
                                .map(|i| &i.core)
                                .map_or([256, 256], |c| c.gui.size());
                            w.post(&HostToVm::Init {
                                bundle_id: 0,
                                width: size[0],
                                height: size[1],
                                policy: self
                                    .inst
                                    .as_ref()
                                    .map(|i| &i.core)
                                    .map(|c| c.policy.clone())
                                    .unwrap_or_default(),
                                privileged: false,
                            });
                            self.worker_gui_size = size;
                            // Skeletons from the models just loaded, before main()
                            // can ask an entity to play a clip.
                            let skeletons =
                                self.inst.as_ref().map(|i| &i.core).map_or(vec![], |c| {
                                    c.model_manager.rig.take_new(&mut self.skeletons_sent)
                                });
                            if !skeletons.is_empty() {
                                w.post(&HostToVm::Skeletons(skeletons));
                            }
                            let chunks: Vec<_> =
                                self.inst.as_ref().map(|i| &i.core).map_or(vec![], |c| {
                                    c.model_manager
                                        .rig
                                        .chunks
                                        .files()
                                        .into_iter()
                                        .map(|(n, b)| (n, serde_bytes::ByteBuf::from(b)))
                                        .collect()
                                });
                            if !chunks.is_empty() {
                                w.post(&HostToVm::Chunks(chunks));
                            }
                            // Every texture, as the atlas holds it: the VM
                            // can't ask for one later (`texture::Mirror`).
                            let textures: Vec<_> =
                                self.inst.as_ref().map(|i| &i.core).map_or(vec![], |c| {
                                    c.tex_manager
                                        .dictionary
                                        .keys()
                                        .map(|name| {
                                            let (w, h, im) = c.tex_manager.get_img(name);
                                            let px = serde_bytes::ByteBuf::from(im.into_raw());
                                            (name.clone(), w, h, px)
                                        })
                                        .collect()
                                });
                            w.post(&HostToVm::Textures(textures));
                            for (name, content) in &bundle.scripts {
                                w.post(&HostToVm::Load {
                                    name: name.clone(),
                                    content: content.clone(),
                                });
                            }
                            w.post(&HostToVm::Main);
                            self.worker_inited = true;
                        }
                    }
                    // Console toggle (backtick), submit/history, and system
                    // shortcuts run on the main thread, same as native.
                    if let Some(i) = self.inst.as_mut() {
                        controls::controls_evaluate(
                            &mut i.core,
                            &i.bits,
                            &i.bits_prev,
                            Some(&i.catcher),
                        );
                    }
                    // Same as native: re-trace the cursor ray against this frame's
                    // pointer position before the VM sees it, since render runs later.
                    if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                        core.refresh_cursor_ray();
                    }
                    // Keys are already in self.bits.0 (window_event's bit_check);
                    // copy the mouse/analog state from core.global into bits.1,
                    // mirroring the native about_to_wait input copy.
                    if let Some(i) = self.inst.as_mut() {
                        let held = i.core.global.take_buttons();
                        let g = &i.core.global;
                        i.bits.1[0] = g.mouse_pos.x;
                        i.bits.1[1] = g.mouse_pos.y;
                        i.bits.1[2] = g.mouse_delta.x;
                        i.bits.1[3] = g.mouse_delta.y;
                        i.bits.1[4] = held[0];
                        i.bits.1[5] = held[1];
                        i.bits.1[6] = held[2];
                        // mus().scroll: the wheel (vertical), else a sideways scroll
                        i.bits.1[7] = g.scroll_amount();
                        i.bits.1[8] = g.cursor_projected_pos.x;
                        i.bits.1[9] = g.cursor_projected_pos.y;
                        i.bits.1[10] = g.cursor_projected_pos.z;
                        g.pack_touches(&mut i.bits.1);

                        // Mirror the app's grab intent into the pointer-lock
                        // flag the canvas click handler reads. Release the lock
                        // immediately when the app drops grab or the console opens.
                        let want = g.mouse_grab && !g.console;
                        *self.pointer_lock_wanted.borrow_mut() = want;
                        // Only our own lock: another engine on the page may hold one.
                        if !want {
                            use winit::platform::web::WindowExtWebSys;
                            let ours = self.window.as_ref().and_then(|w| w.canvas());
                            if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                                if let (Some(locked), Some(ours)) =
                                    (doc.pointer_lock_element(), ours)
                                {
                                    if locked.is_same_node(Some(ours.as_ref())) {
                                        doc.exit_pointer_lock();
                                    }
                                }
                            }
                        }
                    }
                    // Only drive the loop once the VM has been Init'd + Loaded
                    // (bundle routed). Posting a Loop before Init — e.g. while the
                    // bundle is still unzipping — errors "message before Init".
                    if self.worker_inited {
                        // Keep the worker's gui/sky rasters the size of the
                        // layers they're uploaded into (native's Gui::resize).
                        if let Some(size) =
                            self.inst.as_ref().map(|i| &i.core).map(|c| c.gui.size())
                        {
                            if size != self.worker_gui_size && size[0] > 0 && size[1] > 0 {
                                w.post(&HostToVm::Resize(size[0], size[1]));
                                self.worker_gui_size = size;
                            }
                        }
                        let new_skeletons =
                            self.inst.as_ref().map(|i| &i.core).map_or(vec![], |c| {
                                c.model_manager.rig.take_new(&mut self.skeletons_sent)
                            });
                        let clock = self
                            .inst
                            .as_ref()
                            .map(|i| &i.core)
                            .map_or(0., |c| c.model_manager.rig.clock());
                        if !new_skeletons.is_empty() {
                            w.post(&HostToVm::Skeletons(new_skeletons));
                        }
                        // `app.swap`'s swap, ahead of the next loop.
                        if let Some((name, old, new)) =
                            self.inst.as_mut().and_then(|i| i.core.web_swap.take())
                        {
                            w.post(&HostToVm::Swap { name, old, new });
                        }
                        // The element's `post()`s since the last loop.
                        let posted: Vec<String> = self.web.inbox.borrow_mut().drain(..).collect();
                        if let Some(i) = self.inst.as_mut() {
                            for m in posted {
                                i.post(m);
                            }
                        }
                        // Host messages posted so far (kept on main until Init), ahead of this loop.
                        for m in self
                            .inst
                            .as_mut()
                            .map(|i| &mut i.core)
                            .map(|c| c.host_inbox_drain())
                            .unwrap_or_default()
                        {
                            w.post(&HostToVm::Host(m));
                        }
                        // The element's `call()`s, then any posted natively, ahead
                        // of this loop: the worker runs them before it.
                        let called: Vec<crate::host::Call> =
                            self.web.calls.borrow_mut().drain(..).collect();
                        if let Some(i) = self.inst.as_mut() {
                            for (k, v) in called {
                                i.call(k, v);
                            }
                        }
                        for (k, v) in self
                            .inst
                            .as_mut()
                            .map(|i| &mut i.core)
                            .map(|c| c.call_inbox_drain())
                            .unwrap_or_default()
                        {
                            w.post(&HostToVm::Call(k, v));
                        }
                        for s in self
                            .inst
                            .as_mut()
                            .map(|i| std::mem::take(&mut i.core.web_typed))
                            .unwrap_or_default()
                        {
                            w.post(&HostToVm::Text(s));
                        }
                        // With the console open, the app must not receive input —
                        // the keys go to the console. Send a neutral snapshot.
                        let console_open = self
                            .inst
                            .as_ref()
                            .map(|i| &i.core)
                            .map_or(false, |c| c.global.console);
                        // A worker waiting on an ask can't run a loop: one
                        // posted now would queue up behind it and run back to
                        // back with the next.
                        let asking = self
                            .inst
                            .as_ref()
                            .is_some_and(|i| i.core.web_ask.is_some());
                        // As `BundleManager::call_loop` does for every other
                        // bundle: no loop while a tool holds the app paused, and
                        // a neutral one while a tool has the input.
                        let (held, owned) = self.inst.as_ref().map_or((false, false), |i| {
                            let bm = &i.core.bundle_manager;
                            let held = bm.bundles.get(&0).is_some_and(|b| b.paused || b.asleep);
                            (held, bm.bundles.contains_key(&0) && bm.input_owner() != 0)
                        });
                        let console_open = console_open || owned;
                        if asking || held {
                        } else if console_open {
                            w.post(&HostToVm::Loop {
                                keys: vec![0u8; 256],
                                analog: vec![0f32; crate::types::ANALOG_LEN],
                                clock,
                            });
                        } else {
                            if let Some(i) = self.inst.as_ref() {
                                w.post(&HostToVm::loop_from(&i.bits, clock));
                            }
                        }
                        drained = w.drain();
                    }
                }
            }
            for m in drained {
                if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                    if let Some(poll) = core.apply_vm_message(0, m) {
                        core.web_ask = Some(poll);
                    }
                }
            }
            // cart -> host: a `message` event on the element per `host.send`.
            if let (Some(root), Some(i)) = (self.web.root.as_ref(), self.inst.as_mut()) {
                for m in i.messages() {
                    dispatch_detail(root, "message", &m);
                }
                // and a `call` event, detail `{name, args}`, per `host.call`
                for (k, v) in i.calls() {
                    dispatch_call(root, &k, &v);
                }
            }
            if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                core.gfx.flush_unsubmitted();
            }

            // Keep the web audio queue filled ahead of the audio clock (glitch-free
            // through render jank). Runs every frame once Core is up.
            //
            // *After* the worker's messages are applied, deliberately. The VM's
            // notes arrive as `VmToHost::Sound` in the loop above and land in the
            // command channel; pumping before that meant every note sat in the
            // channel until the *next* frame — a full frame of latency (~16ms at
            // 60fps) handed away for free, which is a lot next to the worklet's
            // 2.7ms render quantum. Costs the fallback scheduler nothing: it
            // schedules ~90ms ahead regardless of where in the frame it runs.
            #[cfg(feature = "audio")]
            if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                if let Some(w) = core.web_audio.as_mut() {
                    w.pump();
                }
            }
            // Consume per-frame input deltas so they don't persist to next frame.
            if let Some(core) = self.inst.as_mut().map(|i| &mut i.core) {
                core.global.mouse_delta = vec2(0., 0.);
                core.global.scroll_delta = (0., 0.);
            }
            if let Some(i) = self.inst.as_mut() {
                i.bits_prev = i.bits.0;
            }
        }

        let now = Instant::now();

        if now >= self.next_frame_time {
            // No engine yet (the web builds it asynchronously): keep ticking, or
            // the loop sleeps until the next input event and the finished core
            // sits uninstalled until someone moves the mouse.
            let Some(inst) = self.inst.as_mut() else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(now + self.frame_duration));
                return;
            };
            let Some(win_arc) = self.window.clone() else {
                return;
            };

            // The window is drawn edge to edge, under the system's bars: keep
            // `attr().inset` saying how much of each edge they cover.
            #[cfg(target_os = "android")]
            {
                let inset = android_inset(&win_arc);
                if inset != inst.core.global.safe_inset {
                    ::log::info!("petrichor64: inset (top right bottom left) {:?}", inset);
                    inst.core.global.safe_inset = inset;
                }
                // The strip rests on a docked soft keyboard: keep its height
                // current while the console (and so the strip) is out.
                #[cfg(feature = "studio")]
                {
                    inst.core.strip.keyboard_px = if inst.core.global.console {
                        crate::droid::keyboard_height()
                    } else {
                        0.
                    };
                }
            }

            // A file chosen in the system's dialog, or (Android) dragged in
            // from another app, arrives like one dropped on the window.
            #[cfg(desktop)]
            let chosen = self.picked.take();
            #[cfg(target_os = "android")]
            let chosen = crate::droid::files();
            #[cfg(any(desktop, target_os = "android"))]
            for path in chosen {
                inst.input(Input::Drop(path));
            }

            // One engine tick, then whatever it asked of the window.
            inst.tick();
            // The worker waits on its ask's answer (`ask.rs`): the tick ran
            // the command, so hand it over if it's there.
            #[cfg(target_arch = "wasm32")]
            if let Some(answer) = inst.core.web_ask.as_mut().and_then(|poll| poll()) {
                inst.core.web_ask = None;
                if let Some(w) = &self.worker {
                    w.answer(answer.as_deref());
                }
            }
            self.grant(event_loop);

            // Request a GPU frame; rendering happens in RedrawRequested.
            win_arc.request_redraw();

            // Advance to the next target frame time (avoids drift). But if
            // we've fallen well behind (a slow GPU, a stall, the window
            // hidden), start over from now: catching up one frame per loop
            // never finishes while the GPU is the bottleneck, and fast-forwards
            // the game through the whole backlog once it isn't.
            self.next_frame_time += self.frame_duration;
            let behind = Instant::now().saturating_duration_since(self.next_frame_time);
            if behind > self.frame_duration * MAX_FRAMES_BEHIND {
                self.next_frame_time = Instant::now() + self.frame_duration;
            }
        }

        // Sleep until the next frame is due.
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame_time));
    }
}

/// CLI dispatch, run before launching the engine. Handles:
///  - `chor pack <dir> [out]` (alias `bundle`): pack a folder into a
///    `.game.png` without opening a window.
///  - `chor --web|-w [dir] [--lan|-l] [--port|-p N] [--root|-r web_dir]`: serve
///    `dir` (default `.`) over HTTP on 127.0.0.1, or 0.0.0.0 with `--lan`.
///    `dir` is a built web dir (`web/dist`) or a game folder, which is served
///    as `/game.game.png` on top of a web dir (`--root`, else found nearby).
/// Returns true if a CLI command was handled, so `main()` should exit instead
/// of starting the engine.
#[cfg(not(target_arch = "wasm32"))]
pub use cli::run_tool_cli;

#[cfg(all(feature = "headed", not(target_arch = "wasm32")))]
pub fn run_cli() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().skip(1).any(|a| a == "--tui" || a == "-t") {
        // Everything but the flag goes to the TUI build, which reads the game
        // dir as its first argument like chor does.
        let rest: Vec<String> = args
            .iter()
            .skip(1)
            .filter(|a| *a != "--tui" && *a != "-t")
            .cloned()
            .collect();
        #[cfg(all(feature = "tui-embed", desktop))]
        {
            let e = tui_embed::run(&rest);
            eprintln!("couldn't start the terminal build: {}", e);
        }
        #[cfg(not(all(feature = "tui-embed", desktop)))]
        {
            let _ = rest;
            eprintln!(
                "this chor was built without the terminal build; \
                 rebuild with --features tui-embed (or kitchensink)"
            );
        }
        std::process::exit(1);
    }
    if args.iter().skip(1).any(|a| a == "--web" || a == "-w") {
        let mut dir = None;
        let mut lan = false;
        let mut port = serve::DEFAULT_PORT;
        let mut root = None;
        let mut rest = args.iter().skip(1);
        while let Some(a) = rest.next() {
            match a.as_str() {
                "--web" | "-w" => {}
                "--lan" | "-l" => lan = true,
                "--root" | "-r" => match rest.next() {
                    Some(r) => root = Some(r.as_str()),
                    None => {
                        eprintln!("--root needs a directory");
                        std::process::exit(1);
                    }
                },
                "--port" | "-p" => match rest.next().and_then(|p| p.parse().ok()) {
                    Some(p) => port = p,
                    None => {
                        eprintln!("--port needs a number");
                        std::process::exit(1);
                    }
                },
                _ if dir.is_none() => dir = Some(a.as_str()),
                _ => {
                    eprintln!("unexpected argument '{}'", a);
                    std::process::exit(1);
                }
            }
        }
        if let Err(e) = serve::run(dir.unwrap_or("."), root, port, lan) {
            eprintln!("web server failed: {}", e);
            std::process::exit(1);
        }
        return true;
    }
    if args.len() >= 2 && (args[1] == "pack" || args[1] == "bundle") {
        let dir = args.get(2).map(|s| s.as_str()).unwrap_or(".");
        let out = args.get(3).map(|s| s.as_str());
        match pack(dir, out) {
            Ok(()) => println!("packed '{}' -> {}", dir, out.unwrap_or("<dir>.game.png")),
            Err(e) => {
                eprintln!("pack failed: {}", e);
                std::process::exit(1);
            }
        }
        return true;
    }
    false
}

/// Pack a game folder into a `.game.png` (`out`, or `<dir>.game.png`): what
/// `chor pack` does, and what `Cart::Bytes` takes.
#[cfg(not(target_arch = "wasm32"))]
pub fn pack(dir: &str, out: Option<&str>) -> Result<(), String> {
    let mut loggy = crate::log::Loggy::new();
    // pack_zip uses tokio::fs, so it needs a Tokio runtime (not pollster).
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(crate::asset::pack_folder(dir, out, &mut loggy))
        .map_err(|e| e.to_string())
}

/// Android's entry point. There is no `main` on Android: the activity loads this
/// shared library and calls `android_main`, handing over the `AndroidApp` that owns
/// the native window and the event queue — which is why the event loop has to be
/// built from it rather than from scratch.
///
/// `no_mangle` because the activity looks the symbol up by name, and the crate is
/// already built as a `cdylib` (for wasm), which is exactly what an APK needs.
///
/// **Not yet complete** — two pieces stand between this and running a game on a
/// device, both noted in PLAN.md:
///  - *Where the game comes from.* Desktop takes a path, web fetches or falls back
///    to an embedded bundle; an APK has neither. The game wants to be read out of
///    the APK's assets via `AndroidApp::asset_manager()`.
///  - *Surface lifecycle.* Android destroys the native window when the app is
///    backgrounded and `resumed` fires again on return. `resumed` here only builds a
///    window when there isn't one, so the wgpu surface would be stale — the surface
///    needs recreating without rebuilding `Core` and losing the running game.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn android_main(app: android_activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    android_logger::init_once(
        android_logger::Config::default().with_max_level(::log::LevelFilter::Info),
    );
    ::log::info!("petrichor64: android_main");
    // App storage: where `new` makes apps and `load` finds them. Also the
    // working directory, so a bare name resolves there everywhere.
    crate::droid::init(&app);
    if let Some(home) = crate::droid::home() {
        let _ = std::fs::create_dir_all(&home);
        let _ = std::env::set_current_dir(&home);
        ::log::info!("petrichor64: app storage {}", home.display());
        crate::asset::set_app_home(home);
    }

    let event_loop = match EventLoop::<()>::builder().with_android_app(app).build() {
        Ok(el) => el,
        Err(e) => {
            // No dialog and no stdout here; logcat is the only channel.
            ::log::error!("petrichor64: event loop build failed: {}", e);
            return;
        }
    };

    let mut engine = App::default();
    if let Err(e) = event_loop.run_app(&mut engine) {
        ::log::error!("petrichor64: event loop exited with {:?}", e);
    }
}

/// Web entry point. The web build is the lib's cdylib (web/index.html builds
/// the lib, not the `chor` bin, which needs the default-only `bin` feature).
/// Also runs in
/// the VM worker's instance, where `start()` finds no window and returns.
///
/// A page of `<petrichor-64>` elements (web/petrichor64-element.js) sets
/// `globalThis.__petrichor64_manual` before loading any copy of the module;
/// then nothing starts here and each element calls the exported `start`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn wasm_main() {
    let manual = js_sys::Reflect::get(&js_sys::global(), &"__petrichor64_manual".into())
        .is_ok_and(|v| v.is_truthy());
    if !manual {
        start();
    }
}

#[cfg(all(feature = "headed", not(target_arch = "wasm32")))]
pub fn start() {
    env_logger::init();

    let event_loop = {
        #[allow(unused_mut)]
        let mut builder = EventLoop::<()>::builder();
        // macOS: a bare binary launched from a terminal is not automatically the
        // *active application*. Its window can appear (even in front) while the
        // app itself never activates, so key events keep going to whatever was
        // focused before — the terminal — and the engine looks like it ignores all
        // input. Nothing set a policy before, which left this to luck: anything
        // that shifted startup timing (which boot app loads, whether the console is
        // disabled) changed whether we happened to win activation.
        //
        // `Regular` makes us an ordinary foreground app (dock icon, menu bar), and
        // activating over other apps takes focus the way a double-clicked .app does.
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Regular);
            builder.with_activate_ignoring_other_apps(true);
        }
        match builder.build() {
            Ok(el) => el,
            Err(e) => {
                // Usually no display at all (an SSH session, a bare tty): say so on
                // the terminal and point at the mode that works there, rather than
                // only trying a dialog that has nowhere to appear either.
                if std::env::var_os("WAYLAND_DISPLAY").is_none()
                    && std::env::var_os("DISPLAY").is_none()
                {
                    no_display_hint();
                    std::process::exit(1);
                }
                eprintln!("chor: can't open a window: {e}");
                error_window(Box::new(e));
                std::process::exit(1);
            }
        }
    };

    let mut app = App::default();
    // run_app drives the event loop; App::resumed() does all the setup.
    if let Err(e) = event_loop.run_app(&mut app) {
        match e {
            EventLoopError::ExitFailure(e) => {
                eprintln!(" exit error code {e}")
            }
            _ => eprintln!("unknown window exit error"),
        }
    };
}

/// Point a windowless launch (usually SSH) at the terminal renderer, spelled
/// out with the game the user just asked for.
#[cfg(all(feature = "headed", not(target_arch = "wasm32")))]
fn no_display_hint() {
    let game: Vec<String> = std::env::args().skip(1).collect();
    let game = if game.is_empty() {
        "<game dir>".to_string()
    } else {
        game.join(" ")
    };
    let ssh = std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    if ssh {
        eprintln!("chor: this is an SSH session with no display to open a window on.");
    } else {
        eprintln!("chor: no display found (WAYLAND_DISPLAY and DISPLAY are unset).");
    }
    #[cfg(all(feature = "tui-embed", desktop))]
    eprintln!("chor: play it right here in the terminal instead:  chor -t {game}");
    #[cfg(not(all(feature = "tui-embed", desktop)))]
    eprintln!(
        "chor: this build can't play in the terminal; reinstall with \
         `--features kitchensink` (or just `tui-embed`), then run:  chor -t {game}"
    );
}

/// Web entry point, invoked from `main()` (wasm-bindgen wraps the bin's `main`
/// as the module entry). Unlike native `start()`, the browser event loop must
/// not block: winit's `spawn_app` hands control back to JS and drives frames
/// via requestAnimationFrame. App::resumed then initialises the engine
/// asynchronously (wgpu adapter/device requests can't be blocked on the web).
/// A game bundle unpacked in memory for the web build. No filesystem: scripts go
/// to the VM worker, textures to the GPU atlas, sounds are decoded into the mixer.
#[cfg(target_arch = "wasm32")]
struct WasmBundle {
    /// (stem, lua source)
    scripts: Vec<(String, String)>,
    /// (stem, png bytes)
    textures: Vec<(String, Vec<u8>)>,
    /// (path, ogg bytes) — passed as-is to load_sounds_from_buffers.
    sounds: Vec<(String, Vec<u8>)>,
    /// glb/gltf models, by file name (the model manager stems it).
    models: Vec<(String, Vec<u8>)>,
    /// Every file, by its path in the cart (`scripts/main.lua`): the tools
    /// read and write these (`file_util::web`).
    files: Vec<(String, Vec<u8>)>,
}

/// Fetch a URL's bytes, or None on any failure (missing file, network error).
#[cfg(target_arch = "wasm32")]
async fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    use wasm_bindgen::JsCast;
    let win = web_sys::window()?;
    let resp_val = wasm_bindgen_futures::JsFuture::from(win.fetch_with_str(url))
        .await
        .ok()?;
    let resp: web_sys::Response = resp_val.dyn_into().ok()?;
    if !resp.ok() {
        return None;
    }
    let buf = wasm_bindgen_futures::JsFuture::from(resp.array_buffer().ok()?)
        .await
        .ok()?;
    Some(js_sys::Uint8Array::new(&buf).to_vec())
}

/// The cart a web engine runs when it's given none, or its own won't load.
#[cfg(target_arch = "wasm32")]
const WEB_DEFAULT_CART: &[u8] = include_bytes!("../web/default.game.png");

/// Load the web game bundle: prefer a deployed `/game.game.png` (fetched over
/// HTTP — swap games without a rebuild), else the embedded default baked in at
/// build time. Unzips the `.game.png` in memory (same as the native packed path)
/// and splits it into scripts/textures/sounds for the caller to route.
#[cfg(target_arch = "wasm32")]
async fn load_wasm_bundle(embedded: &'static [u8], cart: Option<&str>) -> Option<WasmBundle> {
    // A bundle is a raw zip (`PK\x03\x04`) or a PNG-prefixed .game.png. A dev
    // server (trunk) answers a missing /game.game.png with its index.html SPA
    // fallback (200 OK), so verify the bytes actually look like a bundle —
    // otherwise we'd try to unzip an HTML page. Anything else → embedded default.
    let looks_like_bundle = |b: &[u8]| {
        b.len() > 8
            && (b[..4] == [0x50, 0x4B, 0x03, 0x04] // raw zip
                || b[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) // PNG
    };
    let url = cart.unwrap_or("/game.game.png");
    let bytes = match fetch_bytes(url).await {
        Some(b) if looks_like_bundle(&b) => {
            ::log::info!("web: loaded {} ({} bytes)", url, b.len());
            b
        }
        _ if cart.is_some() => {
            ::log::error!(
                "web: cart {} didn't load, using embedded default bundle",
                url
            );
            embedded.to_vec()
        }
        _ => {
            ::log::info!("web: no deployed /game.game.png, using embedded default bundle");
            embedded.to_vec()
        }
    };

    let mut loggy = crate::log::Loggy::new();
    let mut archive = crate::file_util::get_archive(bytes, &mut loggy)
        .await
        .ok()?;
    let map = crate::file_util::unpack_and_walk(
        &mut archive,
        vec!["assets", "scripts", "sounds"],
        &mut loggy,
    )
    .await
    .ok()?;

    Some(wasm_bundle_from_map(&map))
}

/// Sort a cart's unzipped files into what the web host routes where.
#[cfg(target_arch = "wasm32")]
fn wasm_bundle_from_map(map: &std::collections::HashMap<&str, Vec<(String, Vec<u8>)>>) -> WasmBundle {
    let stem = |n: &str| {
        std::path::Path::new(n)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(n)
            .to_string()
    };
    let mut scripts = Vec::new();
    if let Some(v) = map.get("scripts") {
        for (name, bytes) in v {
            let ext = std::path::Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            if crate::asset::is_script_ext(ext) && !name.ends_with("ignore.lua") {
                scripts.push((stem(name), String::from_utf8_lossy(bytes).to_string()));
            }
        }
    }
    let textures = map
        .get("assets")
        .map(|v| {
            v.iter()
                .filter(|(n, _)| n.ends_with(".png"))
                .map(|(n, b)| (stem(n), b.clone()))
                .collect()
        })
        .unwrap_or_default();
    let sounds = map
        .get("sounds")
        .map(|v| {
            v.iter()
                .filter(|(n, _)| n.ends_with(".ogg"))
                .map(|(n, b)| (n.clone(), b.clone()))
                .collect()
        })
        .unwrap_or_default();
    let models = map
        .get("assets")
        .map(|v| {
            v.iter()
                .filter(|(n, _)| n.ends_with(".glb") || n.ends_with(".gltf"))
                .map(|(n, b)| (n.clone(), b.clone()))
                .collect()
        })
        .unwrap_or_default();
    let files = map
        .iter()
        .flat_map(|(dir, v)| {
            v.iter().map(move |(n, b)| {
                // an entry is named by its path in the zip, which may start
                // with the cart's folder (`mygame/scripts/main.lua`)
                let n = n.replace('\\', "/");
                let parts: Vec<&str> = n.split('/').collect();
                let from = parts.iter().position(|p| p == dir).map_or(0, |i| i + 1);
                (format!("{}/{}", dir, parts[from..].join("/")), b.clone())
            })
        })
        .collect();
    WasmBundle {
        scripts,
        textures,
        sounds,
        models,
        files,
    }
}

/// A cart from its files (`scripts/main.lua`, ...), as mounted on the web
/// (`file_util::web`): what a reload runs, the tools' writes included.
#[cfg(target_arch = "wasm32")]
fn wasm_bundle_from_files(files: Vec<(String, Vec<u8>)>) -> WasmBundle {
    let mut map: std::collections::HashMap<&str, Vec<(String, Vec<u8>)>> = Default::default();
    for (path, bytes) in files {
        let Some((dir, name)) = path.split_once('/') else { continue };
        let dir = match dir {
            "assets" => "assets",
            "scripts" => "scripts",
            "sounds" => "sounds",
            _ => continue,
        };
        map.entry(dir).or_default().push((name.to_string(), bytes));
    }
    wasm_bundle_from_map(&map)
}

#[cfg(all(feature = "headed", target_arch = "wasm32"))]
pub fn start() {
    // The bin's main() runs on module init in EVERY wasm instance, including the
    // VM web worker's. A worker has no `Window` (only WorkerGlobalScope), so
    // winit's event loop would panic there ("only callable from inside the
    // Window"). The worker drives itself via worker_init/worker_receive, so
    // start() must no-op when there's no Window.
    if web_sys::window().is_none() {
        return;
    }

    console_error_panic_hook::set_once();
    // Route `log` output to the browser console.
    let _ = console_log::init_with_level(::log::Level::Info);

    if let Err(e) = start_web(WebHost::default()) {
        web_sys::console::error_1(&e);
    }
}

/// Where a web engine runs and what it loads. The default is the zero-config
/// page (`web/index.html`, `chor -w`): canvas in `#petrichor64-root` or
/// `<body>`, `/game.game.png`, `/worker.js`, everything allowed, the title on
/// `document.title`.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
struct WebHost {
    /// The element the canvas goes in, and that hears this engine's events
    /// (`message`, `call`, `title`, the gpu ones). None: the default page.
    root: Option<web_sys::Element>,
    /// A canvas to draw on instead of making one (`start(canvas, ..)`).
    canvas: Option<web_sys::HtmlCanvasElement>,
    /// The cart's URL; None: `/game.game.png`, else the embedded default.
    cart: Option<String>,
    /// The VM worker script's URL.
    worker: String,
    policy: crate::host::Policy,
    /// host -> cart messages from `Engine::post`, handed to the instance each frame.
    inbox: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    /// host -> cart calls from `Engine::call`, the same way.
    calls: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<crate::host::Call>>>,
    /// Console lines from `Engine::command`, run as if typed.
    commands: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

#[cfg(all(feature = "headed", target_arch = "wasm32"))]
impl Default for WebHost {
    fn default() -> Self {
        Self {
            root: None,
            canvas: None,
            cart: None,
            worker: "/worker.js".into(),
            policy: crate::host::Policy::open(),
            inbox: Default::default(),
            calls: Default::default(),
            commands: Default::default(),
        }
    }
}

/// One engine per module copy: winit makes one event loop per module, and the
/// engine's statics are the module's. A page with several engines loads a
/// copy for each (web/petrichor64-element.js).
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn start_web(host: WebHost) -> Result<(), wasm_bindgen::JsValue> {
    use winit::platform::web::EventLoopExtWebSys;
    let event_loop = EventLoop::<()>::new()
        .map_err(|e| wasm_bindgen::JsValue::from_str(&format!("event loop error: {e}")))?;
    let mut app = App::default();
    app.web = host;
    // spawn_app returns immediately; the closure-owned App lives on inside the
    // browser's event loop.
    event_loop.spawn_app(app);
    Ok(())
}

/// A running engine, as `start` hands it to JS: the host's end of the channel.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub struct Engine {
    inbox: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    calls: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<crate::host::Call>>>,
    commands: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

#[cfg(all(feature = "headed", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen]
impl Engine {
    /// host -> cart: a message for the cart's `host.recv()` (`Instance::post`).
    /// The cart's `host.send`s come back as `message` events on the root.
    /// host -> engine: a console line, run as if typed into the console
    /// (`reload`, `new name`, ...), so a page drives the engine with the
    /// commands it already has. Nothing runs under a policy with no console.
    pub fn command(&self, line: String) {
        let mut q = self.commands.borrow_mut();
        q.push(line);
        if q.len() > 64 {
            q.remove(0);
        }
    }

    pub fn post(&self, msg: String) {
        let mut q = self.inbox.borrow_mut();
        q.push(msg);
        // as `host::HOST_QUEUE_CAP` does: a page posting to a stalled engine
        // can't grow it without bound
        if q.len() > crate::host::HOST_QUEUE_CAP {
            q.remove(0);
        }
    }

    /// host -> cart: call the cart's global function `name` with the rest as
    /// its arguments, ahead of its next `loop()` (`Instance::call`). Strings,
    /// numbers and booleans go as they are, `null`/`undefined` as `nil`, and
    /// anything else as its JSON in a string. The cart's `host.call`s come
    /// back as `call` events on the root, `detail` `{name, args}`. Returns
    /// false, dropping it, when the call is too big (`host::call_fits`); a
    /// policy with no host channel drops it later, silently.
    #[wasm_bindgen(variadic)]
    pub fn call(&self, name: String, args: Box<[wasm_bindgen::JsValue]>) -> bool {
        use crate::host::Arg;
        let args: Vec<Arg> = args
            .iter()
            .map(|v| {
                if let Some(s) = v.as_string() {
                    Arg::Str(s)
                } else if let Some(n) = v.as_f64() {
                    Arg::Num(n)
                } else if let Some(b) = v.as_bool() {
                    Arg::Bool(b)
                } else if v.is_null() || v.is_undefined() {
                    Arg::Nil
                } else {
                    js_sys::JSON::stringify(v)
                        .ok()
                        .and_then(|s| s.as_string())
                        .map(Arg::Str)
                        .unwrap_or(Arg::Nil)
                }
            })
            .collect();
        if !crate::host::call_fits(&name, &args) {
            return false;
        }
        crate::host::push_capped(&mut self.calls.borrow_mut(), (name, args));
        true
    }
}

/// Start an engine in `root`: an element the canvas goes in (and that hears
/// its `message`, `call`, `title` and `petrichor-gpu-*` events), or a `<canvas>` to
/// draw on. `opts`: `{ cart, worker, policy }`, all optional. `cart` and
/// `worker` are URLs (default `/game.game.png`, `/worker.js`). `policy` is
/// `"open"`, `"sandbox"`, or an object or JSON string of `host::Policy`
/// fields, each overriding `Policy::open()` (`files: null` is no `io`).
/// Once per module copy (see `start_web`).
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen(js_name = start)]
pub fn start_on(
    root: wasm_bindgen::JsValue,
    opts: wasm_bindgen::JsValue,
) -> Result<Engine, wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, JsValue};
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(::log::Level::Info);

    let root: web_sys::Element = root
        .dyn_into()
        .map_err(|_| JsValue::from_str("start: the first argument must be an element or canvas"))?;
    let get = |k: &str| {
        if opts.is_object() {
            js_sys::Reflect::get(&opts, &k.into())
                .ok()
                .filter(|v| !v.is_undefined() && !v.is_null())
        } else {
            None
        }
    };
    let mut host = WebHost::default();
    host.cart = get("cart")
        .and_then(|v| v.as_string())
        .filter(|s| !s.is_empty());
    if let Some(w) = get("worker")
        .and_then(|v| v.as_string())
        .filter(|s| !s.is_empty())
    {
        host.worker = w;
    }
    if let Some(p) = get("policy") {
        let text = match p.as_string() {
            Some(s) => s,
            None => js_sys::JSON::stringify(&p)
                .map(String::from)
                .unwrap_or_default(),
        };
        host.policy = parse_web_policy(&text)
            .map_err(|e| JsValue::from_str(&format!("start: policy: {e}")))?;
    }
    host.canvas = root.clone().dyn_into::<web_sys::HtmlCanvasElement>().ok();
    host.root = Some(root);
    let engine = Engine {
        inbox: host.inbox.clone(),
        calls: host.calls.clone(),
        commands: host.commands.clone(),
    };
    start_web(host)?;
    Ok(engine)
}

/// `"open"`, `"sandbox"`, or a JSON object of `Policy` fields over `Policy::open()`.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn parse_web_policy(text: &str) -> Result<crate::host::Policy, String> {
    use crate::host::Policy;
    match text.trim() {
        "" | "open" => return Ok(Policy::open()),
        "sandbox" => return Ok(Policy::sandbox()),
        _ => {}
    }
    let over: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let serde_json::Value::Object(over) = over else {
        return Err("not an object".into());
    };
    let mut base = serde_json::to_value(Policy::open()).map_err(|e| e.to_string())?;
    if let serde_json::Value::Object(b) = &mut base {
        for (k, v) in over {
            if !b.contains_key(&k) {
                return Err(format!("unknown field `{k}`"));
            }
            b.insert(k, v);
        }
    }
    serde_json::from_value(base).map_err(|e| e.to_string())
}

/// A `CustomEvent` named `name` with `detail` on `el`.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn dispatch_detail(el: &web_sys::Element, name: &str, detail: &str) {
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&detail.into());
    if let Ok(e) = web_sys::CustomEvent::new_with_event_init_dict(name, &init) {
        let _ = el.dispatch_event(&e);
    }
}

/// A `call` `CustomEvent` on `el`, `detail` `{name, args}`.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn dispatch_call(el: &web_sys::Element, name: &str, args: &[crate::host::Arg]) {
    use crate::host::Arg;
    let list = js_sys::Array::new();
    for a in args {
        list.push(&match a {
            Arg::Nil => wasm_bindgen::JsValue::NULL,
            Arg::Bool(b) => (*b).into(),
            Arg::Num(n) => (*n).into(),
            Arg::Str(s) => s.as_str().into(),
        });
    }
    let detail = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&detail, &"name".into(), &name.into());
    let _ = js_sys::Reflect::set(&detail, &"args".into(), &list);
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&detail);
    if let Ok(e) = web_sys::CustomEvent::new_with_event_init_dict("call", &init) {
        let _ = el.dispatch_event(&e);
    }
}

/// Append winit's canvas to the page. Prefers an element with id
/// `petrichor64-root` (provided by the `<petrichor-64>` web component) so the
/// engine renders inside the component; falls back to <body>.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn attach_canvas_to_dom(canvas: &web_sys::HtmlCanvasElement, root: Option<&web_sys::Element>) {
    use wasm_bindgen::JsCast;
    let document = match web_sys::window().and_then(|w| w.document()) {
        Some(d) => d,
        None => return,
    };
    // Give the canvas real pixels up front so it's visible and the first
    // Resized event reports a nonzero size (winit will keep it in sync after).
    if canvas.width() == 0 {
        canvas.set_width(640);
    }
    if canvas.height() == 0 {
        canvas.set_height(548);
    }
    // Fill the container, absolutely positioned. Without a CSS size the canvas
    // displays at its backing buffer's pixel size, so winit's DPR-scaled buffer
    // grows the client rect, which grows the buffer again — a runaway that
    // eventually exceeds the GPU's max texture size and aborts the module. Out
    // of flow, the canvas can't size its container, so display follows the
    // container alone and never the buffer. The host sizes the game by sizing
    // #petrichor64-root (or <petrichor-64>, which the root fills).
    let style = canvas.style();
    let _ = style.set_property("display", "block");
    let _ = style.set_property("position", "absolute");
    let _ = style.set_property("inset", "0");
    let _ = style.set_property("width", "100%");
    let _ = style.set_property("height", "100%");
    let parent = root
        .cloned()
        .or_else(|| document.get_element_by_id("petrichor64-root"))
        .or_else(|| {
            document
                .body()
                .map(|b| b.unchecked_into::<web_sys::Element>())
        });
    let Some(parent) = parent else {
        return;
    };
    let _ = parent.append_child(canvas);
    let Ok(parent) = parent.dyn_into::<web_sys::HtmlElement>() else {
        return;
    };
    let pstyle = parent.style();
    let positioned = web_sys::window()
        .and_then(|w| w.get_computed_style(&parent).ok().flatten())
        .and_then(|cs| cs.get_property_value("position").ok())
        .is_some_and(|p| p != "static");
    if !positioned {
        let _ = pstyle.set_property("position", "relative");
    }
    // A container nothing sizes (an auto-height div, now that the canvas is out
    // of flow) would collapse to 0 and show nothing; give it the old default.
    if parent.client_width() == 0 {
        let _ = pstyle.set_property("width", "640px");
    }
    if parent.client_height() == 0 {
        let _ = pstyle.set_property("height", "548px");
    }
}

/// Route the keyboard through a hidden `<textarea>` inside the canvas.
///
/// winit listens for keys on the canvas, which is focusable but not editable.
/// Keyboard extensions (Vimium, Surfingkeys, Tridactyl...) treat a focused
/// non-editable element as "the page" and swallow their bound keys (d, f, x,
/// r...) in a window capture listener before the canvas sees them; the only
/// thing they reliably let through is typing into an editable element. So
/// focus sits on a textarea in the canvas's fallback content: it isn't
/// rendered, but it's focusable, the extensions see an editable target, and
/// its key events bubble up to winit's listeners on the canvas unchanged.
/// winit preventDefaults them, so nothing is ever typed into it.
///
/// - Whenever the canvas gets focus (a click, Tab, winit), focus moves on to
///   the textarea.
/// - The textarea losing focus is reported to winit as the canvas blurring
///   (a synthetic `blur`), which clears held keys; the canvas's own blur
///   doesn't fire then, since it never had focus.
/// - While the player is "in" the game (last pointerdown on the canvas), focus
///   dropped to nothing (an extension's Esc calls blur()) goes straight back.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn install_keyboard_sink(canvas: &web_sys::HtmlCanvasElement) {
    use std::cell::Cell;
    use std::rc::Rc;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;

    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(sink) = doc
        .create_element("textarea")
        .ok()
        .and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
    else {
        return;
    };
    for (k, v) in [
        ("aria-label", "game keyboard input"),
        ("autocomplete", "off"),
        ("autocapitalize", "off"),
        ("autocorrect", "off"),
        ("spellcheck", "false"),
        // no on-screen keyboard popping up on every tap on mobile
        ("inputmode", "none"),
    ] {
        let _ = sink.set_attribute(k, v);
    }
    let _ = canvas.append_child(&sink);

    // Whether the player is in the game: their last pointerdown was on it.
    let engaged = Rc::new(Cell::new(true));
    {
        let engaged = engaged.clone();
        let canvas_node: web_sys::Node = canvas.clone().unchecked_into();
        let on_down = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
            let inside = e
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                .map_or(false, |n| canvas_node.contains(Some(&n)));
            engaged.set(inside);
        });
        let _ = doc.add_event_listener_with_callback_and_bool(
            "pointerdown",
            on_down.as_ref().unchecked_ref(),
            true,
        );
        on_down.forget();
    }

    {
        let sink = sink.clone();
        let on_focus = Closure::<dyn FnMut()>::new(move || {
            let _ = sink.focus();
        });
        let _ = canvas.add_event_listener_with_callback("focus", on_focus.as_ref().unchecked_ref());
        on_focus.forget();
    }

    {
        let canvas = canvas.clone();
        let refocus_sink = sink.clone();
        let on_blur = Closure::<dyn FnMut()>::new(move || {
            if let Ok(ev) = web_sys::FocusEvent::new("blur") {
                let _ = canvas.dispatch_event(&ev);
            }
            if !engaged.get() {
                return;
            }
            // after the blur settles: if focus went nowhere, take it back
            let sink = refocus_sink.clone();
            let retry = Closure::once_into_js(move || {
                let idle = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.active_element())
                    .map_or(true, |a| a.tag_name() == "BODY");
                if idle {
                    let _ = sink.focus();
                }
            });
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback(retry.unchecked_ref());
            }
        });
        let _ = sink.add_event_listener_with_callback("blur", on_blur.as_ref().unchecked_ref());
        on_blur.forget();
    }

    {
        // anything that does get in (paste, IME) is thrown away
        let field = sink.clone();
        let on_input = Closure::<dyn FnMut()>::new(move || field.set_value(""));
        let _ = sink.add_event_listener_with_callback("input", on_input.as_ref().unchecked_ref());
        on_input.forget();
    }

    // Start with the keyboard, unless the host page has focused something.
    let page_idle = doc
        .active_element()
        .map_or(true, |a| a.tag_name() == "BODY");
    if page_idle {
        let _ = sink.focus();
    }
}

/// Wire the web-only input niceties onto the canvas:
/// - click captures the mouse (pointer-lock) when the app has asked for grab
///   (`pointer_lock_wanted`); browsers only grant lock from a user gesture, so
///   it can't be done from the frame loop.
/// - while locked, reload shortcuts (Cmd/Ctrl+R, F5) are swallowed so the
///   embedded game doesn't lose the tab. Cmd/Ctrl+W/T/Q are OS-reserved and
///   cannot be intercepted by a page.
///
/// Both closures are `forget()`-leaked deliberately: they must live for the
/// whole page session, which matches the canvas lifetime.
#[cfg(all(feature = "headed", target_arch = "wasm32"))]
fn install_web_input_handlers(
    canvas: &web_sys::HtmlCanvasElement,
    pointer_lock_wanted: std::rc::Rc<std::cell::RefCell<bool>>,
    #[cfg(feature = "audio")] audio_ctx: std::rc::Rc<
        std::cell::RefCell<Option<web_sys::AudioContext>>,
    >,
) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;

    // Resume the AudioContext on the first real user gesture. Browsers start a
    // context created without a gesture (our boot-time init) suspended, and only
    // honor resume() from inside a gesture handler — so do it here, on
    // pointerdown and keydown (capture phase). Idempotent: resuming a running
    // context is a no-op, so firing every gesture is fine.
    #[cfg(feature = "audio")]
    if let Some(win) = web_sys::window() {
        for evt in ["pointerdown", "keydown"] {
            let ctx = audio_ctx.clone();
            let on_gesture = Closure::<dyn FnMut()>::new(move || {
                if let Some(c) = ctx.borrow().as_ref() {
                    let _ = c.resume();
                }
            });
            let _ = win.add_event_listener_with_callback_and_bool(
                evt,
                on_gesture.as_ref().unchecked_ref(),
                true,
            );
            on_gesture.forget();
        }
    }

    let lock_canvas = canvas.clone();
    let pointerdown =
        Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |_e: web_sys::MouseEvent| {
            if *pointer_lock_wanted.borrow() {
                lock_canvas.request_pointer_lock();
            }
        });
    // Use `pointerdown` + capture phase (true): winit drives input through the
    // Pointer Events API and preventDefault's it, which SUPPRESSES the legacy
    // `mousedown`/`click` compatibility events — so a `mousedown` listener never
    // fires. `pointermove` still fires (that's why the camera pans). Capturing
    // runs before winit's handler and still counts as the pointer-lock gesture.
    let _ = canvas.add_event_listener_with_callback_and_bool(
        "pointerdown",
        pointerdown.as_ref().unchecked_ref(),
        true,
    );
    pointerdown.forget();

    // Surface a rejected lock — the usual causes are an embedding iframe missing
    // allow="pointer-lock" or the browser's brief post-Esc cooldown.
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let err = Closure::<dyn FnMut()>::new(|| {
            web_sys::console::warn_1(
                &"petrichor64: pointer-lock request was rejected (iframe allow=\"pointer-lock\"?)"
                    .into(),
            );
        });
        let _ =
            doc.add_event_listener_with_callback("pointerlockerror", err.as_ref().unchecked_ref());
        err.forget();
    }

    if let Some(win) = web_sys::window() {
        let keydown =
            Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
                let locked = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.pointer_lock_element())
                    .is_some();
                if !locked {
                    return;
                }
                let k = e.key();
                let mod_key = e.meta_key() || e.ctrl_key();
                if k == "F5" || (mod_key && (k == "r" || k == "R")) {
                    e.prevent_default();
                }
            });
        // Capture phase so we run before winit's key handler (which stops
        // propagation on the canvas) and can preventDefault the reload.
        let _ = win.add_event_listener_with_callback_and_bool(
            "keydown",
            keydown.as_ref().unchecked_ref(),
            true,
        );
        keydown.forget();
    }
}

/// Terminal entry point: no window/GPU, but draws via the software rasterizer
/// in `crate::tui` instead of running fully blind. See tui/mod.rs.
#[cfg(all(not(feature = "headed"), feature = "render-tui"))]
pub fn start() {
    crate::tui::start();
}

/// Headless entry point: no window/GPU/render at all. Builds the core, loads
/// the default app, then drives the 60Hz lua loop while feeding stdin lines in
/// as console commands.
#[cfg(all(not(feature = "headed"), not(feature = "render-tui")))]
pub fn start() {
    env_logger::init();
    let (mut core, catcher) = block_on(Core::new());

    // Boot to the built-in "nil" app (embedded nil.game.png). A game can be
    // loaded afterward via the CLI/console; nil is the no-app fallback.
    crate::command::load_empty(&mut core);

    let frame = Duration::from_secs_f32(1.0 / FPS);
    let bits = ControlState::default();
    loop {
        let start = Instant::now();

        // Feed any queued stdin lines in as console commands.
        while let Ok(line) = core.cli_thread_receiver.try_recv() {
            core_console_command(&mut core, line.trim(), Some(&catcher));
        }

        core.update(&catcher);
        core.bundle_manager
            .call_loop(&mut core.completed_bundles, &bits);

        if let Some(rem) = frame.checked_sub(start.elapsed()) {
            std::thread::sleep(rem);
        }
    }
}

/// Discard anything left in the host's message queue from a bundle that
/// `hard_reset` just tore down, before the bundle id it used can be
/// reassigned to whatever loads next.
///
/// `Lua::die()` (see its doc comment) only waits up to 250ms for a bundle's
/// Lua thread to drain its own inbound queue and confirm — a grace period,
/// not a guarantee, so callers proceed regardless. That thread can still be
/// mid-flight on an *outbound* message it already queued for the host (e.g.
/// `attr{fog=200}`, which `logo.lua` sets on its very first line) when
/// `hard_reset` returns. Left undrained, that message sits in `catcher`
/// until the next `core.update()` call — by which point
/// `Global::clean()`/`clean_app_attrs()` have already reset fog to off, and
/// the app that loads next (which can be handed the same now-free bundle id
/// the dead one used) gets it clobbered back on, nondeterministically,
/// depending on exactly how the race lands. This is why a fresh
/// `cargo run -- <app>` sometimes boots fogged solid even though the app
/// itself never touches fog. Call right after every `hard_reset`, before the
/// next `load_app`/`load_empty`.
pub fn drain_stray_messages(catcher: &Receiver<MainPacket>) {
    while catcher.try_recv().is_ok() {}
}

pub fn core_console_command(core: &mut Core, com_in: &str, catcher: Option<&Receiver<MainPacket>>) {
    // Typed console lines (the backtick console, headless stdin): nothing runs
    // for an instance whose policy has no console.
    if !core.policy.console {
        return;
    }
    let mut com = com_in.trim().to_owned();
    if let Some(alias) = core.global.aliases.get(&com) {
        com = alias.to_string();
    }
    for c in com.split("&&") {
        match crate::command::run_con_sys(core, c, catcher) {
            Ok(false) => {
                // A non-system command routes to the running game's Lua VM. With
                // no game loaded, get_lua() would panic ("No bundles loaded!") —
                // on the web that surfaces as a raw devtools error. Fail softly
                // into the engine console instead.
                if !core.bundle_manager.has_bundles() {
                    core.loggy.log(
                        LogType::LuaError,
                        &format!("no game loaded — '{}' has nowhere to run", c),
                    );
                    continue;
                }
                let mut ltype = LogType::Lua;
                let r = match core.bundle_manager.get_lua().func(c) {
                    Ok(v) => match v {
                        LuaResponse::String(s) => Some(s),
                        LuaResponse::Number(n) => Some(n.to_string()),
                        LuaResponse::Integer(i) => Some(i.to_string()),
                        LuaResponse::Bool(b) => Some(b.to_string()),
                        LuaResponse::Table(t) => {
                            let mut s = String::new();
                            s.push('{');
                            for (k, v) in t {
                                s.push_str(&format!("{}: {}, ", k, v));
                            }
                            s.push('}');
                            Some(s)
                        }
                        _ => None,
                    },
                    Err(e) => {
                        ltype = LogType::LuaError;
                        Some(e.to_string())
                    }
                };
                if let Some(result) = r {
                    core.loggy.log(ltype, &result);
                }
            }
            Ok(true) => {}
            Err(e) => {
                core.loggy.log(LogType::LuaError, &format!("!!{}", e));
            }
        }
    }
}

impl Core {
    /// `quit(1)`: drop the app for the queued one, or the boot app.
    fn load_next(&mut self, catcher: &Receiver<MainPacket>) {
        // Take (read + clear) the queued load. The clear must NOT precede the
        // read: a stray `pending_load = None` used to null it first, so every
        // arg/dropped .game.png fell through to load_empty.
        match self.global.pending_load.take() {
            Some(to_load) => {
                self.log(LogType::Sys, &format!("load {}", to_load));
                crate::command::hard_reset(self);
                drain_stray_messages(catcher);
                let _ = crate::command::load_app(self, Some(&to_load), None, None, None);
            }
            _ => {
                crate::command::hard_reset(self);
                drain_stray_messages(catcher);
                crate::command::load_empty(self);
            }
        }
    }

    /// Carry out a leave the overlays were holding up, once none does.
    fn leave_step(&mut self, catcher: &Receiver<MainPacket>) {
        let Some(what) = self.leave_ready() else {
            return;
        };
        use crate::command::Leave;
        self.leave_free = true;
        match what {
            Leave::Quit => self.requests.push(crate::host::Request::Quit),
            Leave::Next => {
                self.load_next(catcher);
                self.global.is_state_changed = true;
            }
            Leave::Console(cmd) => {
                if let Err(e) = crate::command::run_con_sys(self, &cmd, Some(catcher)) {
                    self.log(LogType::CoreError, &format!("{}: {}", cmd, e));
                }
            }
        }
        self.leave_free = false;
    }
}

#[cfg(feature = "headed")]
impl Core {
    /// `attr().form`: "desk", "phone" or "tablet". `CHOR_FORM` overrides it
    /// on a desktop, to try a phone's layout in a window.
    pub fn form(&self) -> &'static str {
        #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
        match std::env::var("CHOR_FORM").as_deref() {
            Ok("phone") => return "phone",
            Ok("tablet") => return "tablet",
            _ => {}
        }
        types::form(
            cfg!(any(target_os = "android", target_os = "ios")),
            (self.gfx.size.width, self.gfx.size.height),
            self.gfx.scale as f32,
        )
    }
}

impl Core {
    /// Apply one `VmToHost` message from the web worker to the main-thread engine
    /// (wasm). The worker owns the VM; these messages are how its effects reach
    /// wgpu. Spawn builds a render entity from the delivered `LuaEnt` mirror; Cam
    /// moves the camera. SetImg/Globals are wired next.
    /// Decode a PNG asset and register it in the texture atlas (wasm). Used to
    /// load a bundle's loaded assets (e.g. example.png) so the worker's
    /// make('example') resolves a real texture.
    #[cfg(all(feature = "headed", target_arch = "wasm32"))]
    fn load_wasm_texture(&mut self, name: &str, png: &[u8]) {
        match image::load_from_memory(png) {
            Ok(dyn_img) => {
                self.tex_manager.overwrite_texture(
                    name,
                    dyn_img.to_rgba8(),
                    &mut self.world,
                    0,
                    &mut self.loggy,
                );
                self.tex_manager
                    .refinalize(&self.gfx.queue, &self.gfx.master_texture);
            }
            Err(e) => web_sys::console::error_1(
                &format!("failed to decode asset '{}': {}", name, e).into(),
            ),
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn load_wasm_model(&mut self, name: &str, bytes: &[u8]) {
        #[cfg(feature = "headed")]
        {
            self.model_manager.load_from_buffer(
                &self.gfx.device,
                &mut self.tex_manager,
                &mut self.world,
                0,
                name,
                &bytes.to_vec(),
                &mut self.loggy,
                false,
            );
            self.tex_manager
                .refinalize(&self.gfx.queue, &self.gfx.master_texture);
        }
    }

    /// `app.pick` for overlay `id`: its own entities (`own`) or the app's scene,
    /// along the pointer ray or through screen point `at`.
    #[cfg(feature = "headed")]
    fn app_pick(
        &self,
        id: u8,
        own: bool,
        at: Option<(f32, f32)>,
    ) -> Option<crate::command::PickOut> {
        use crate::pick::PickKind;
        let target = if own {
            id
        } else {
            self.bundle_manager.edit_target()?
        };
        let ray = match at {
            Some((x, y)) => crate::pick::screen_ray(self, x, y),
            None => crate::pick::cursor_ray(self),
        }?;
        // an app picking its own scene (`hit.pick`) has its tiles in it too
        let tiles = !own || !self.bundle_manager.is_overlay(id);
        let hit = crate::pick::pick(self, target, tiles, ray)?;
        let (kind, ent_id, asset, cell) = match hit.kind {
            PickKind::Ent { id, asset } => ("ent", id, asset, [0, 0, 0]),
            PickKind::Tile { x, y, z } => ("tile", 0, String::new(), [x, y, z]),
        };
        Some(crate::command::PickOut {
            kind,
            id: ent_id,
            asset,
            cell,
            dist: hit.dist,
            point: hit.point.to_array(),
            normal: hit.normal.to_array(),
            tex: hit.tex.map(|t| (t.name, t.x, t.y, t.w, t.h, t.rgba)),
            bounds: hit.bounds.map(|(lo, hi)| (lo.to_array(), hi.to_array())),
        })
    }
    #[cfg(not(feature = "headed"))]
    fn app_pick(
        &self,
        _id: u8,
        _own: bool,
        _at: Option<(f32, f32)>,
    ) -> Option<crate::command::PickOut> {
        None
    }

    /// `app.mesh(hit)`: the mesh of a tile or entity `app.pick` returned, for the
    /// model editor to open. A model loaded from a glb/gltf file is read back
    /// from that file; anything else comes out of the packed model with each
    /// triangle's texture recovered from its atlas uvs. A tile that's only a
    /// texture is the textured cube it's drawn as, and a sprite the quad.
    #[cfg(feature = "headed")]
    fn app_mesh(
        &self,
        id: u8,
        req: crate::command::MeshIn,
    ) -> Result<crate::command::MeshOut, String> {
        use crate::command::MeshOut;
        use glam::{vec2, vec3, Vec3};
        let (target, dir) = self.overlay_edit_target(id).ok_or("overlay only")?;

        // the packed triangles of a model, with uv_mod the way an entity draws it
        let from_model = |model: &crate::model::Model, uv_mod: glam::Vec4, out: &mut MeshOut| {
            let Some((verts, inds)) = model.data.as_ref() else {
                return;
            };
            for tri in inds.chunks_exact(3) {
                let vs: Vec<_> = tri.iter().filter_map(|&i| verts.get(i as usize)).collect();
                if vs.len() < 3 {
                    continue;
                }
                let atlas: Vec<glam::Vec2> = vs
                    .iter()
                    .map(|v| {
                        let t = v.tex();
                        vec2(t[0], t[1]) * vec2(uv_mod.z, uv_mod.w) + vec2(uv_mod.x, uv_mod.y)
                    })
                    .collect();
                let mid = (atlas[0] + atlas[1] + atlas[2]) / 3.;
                let (name, r) = match crate::pick::tex_rect_at(self, mid) {
                    Some((n, r)) => (n.clone(), *r),
                    None => (String::new(), glam::vec4(0., 0., 1., 1.)),
                };
                for (v, a) in vs.iter().zip(atlas) {
                    let p = v.pos();
                    out.pos
                        .push([p[0] as f32 / 16., p[1] as f32 / 16., p[2] as f32 / 16.]);
                    out.uv.push([(a.x - r.x) / r.z, (a.y - r.y) / r.w]);
                }
                out.tex.push(name);
            }
        };
        // a model from a file: that file's triangles, all on the texture it
        // brought (named after it)
        let from_file = |name: &str, path: &str, out: &mut MeshOut| -> Result<(), String> {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {}", path, e))?;
            let m = crate::gltf_io::read(&bytes)?;
            let tex = if self.tex_manager.get_tex_or_not(name).is_some() {
                name.to_string()
            } else {
                String::new()
            };
            for tri in m.ind.chunks_exact(3) {
                for &i in tri {
                    out.pos.push(m.pos[i as usize]);
                    out.uv
                        .push(m.uv.get(i as usize).copied().unwrap_or([0., 0.]));
                }
                out.tex.push(tex.clone());
            }
            out.source = "file";
            out.path = Some(relative_to(path, &dir));
            Ok(())
        };
        // a named model: from its file if it came from one, else packed
        let named = |name: &str, uv_mod: glam::Vec4, out: &mut MeshOut| -> Result<bool, String> {
            let Some(model) = self.model_manager.get_model_or_not(&name.to_string()) else {
                return Ok(false);
            };
            out.kind = "model";
            match self.model_manager.sources.get(&model.base_name) {
                Some((_, path)) if !path.is_empty() => from_file(&model.base_name, path, out)?,
                Some(_) => {
                    out.source = "packed";
                    from_model(model, uv_mod, out);
                }
                None => {
                    out.source = if name == "cube" || name == "plane" {
                        "engine"
                    } else {
                        "code"
                    };
                    from_model(model, uv_mod, out);
                }
            }
            Ok(true)
        };

        let mut out = MeshOut::default();
        if req.ent {
            let b = self.ent_manager.bundles.get(&target).ok_or("no app")?;
            let found = b.array.iter().find_map(|(e, ent, uni)| {
                e.with_ref(|l| {
                    Ok((l.get_id() == req.id && !l.is_dead()).then(|| {
                        (
                            l.get_asset(),
                            [l.x as f32, l.y as f32, l.z as f32],
                            l.rot_z as f32,
                            l.scale as f32,
                        )
                    }))
                })
                .ok()
                .flatten()
                .map(|l| {
                    (
                        l,
                        ent.model.clone(),
                        uni.borrow().effects,
                        uni.borrow().uv_mod,
                    )
                })
            });
            let ((asset, pos, rz, scale), model, effects, uv_mod) =
                found.ok_or("no such entity")?;
            let uv_mod = glam::Vec4::from_array(uv_mod);
            out.asset = asset;
            out.origin = pos;
            out.rz = rz;
            out.scale = scale;
            if effects[0] > 0. {
                // a sprite: the quad it turns to face the camera, stood up
                // facing -y, at its unscaled size (one unit)
                out.kind = "sprite";
                out.source = "texture";
                let mid = vec2(uv_mod.x + uv_mod.z * 0.5, uv_mod.y + uv_mod.w * 0.5);
                let name = crate::pick::tex_rect_at(self, mid)
                    .map(|(n, _)| n.clone())
                    .unwrap_or_default();
                let quad = [
                    ([-0.5, 0., -0.5], [0., 1.]),
                    ([0.5, 0., -0.5], [1., 1.]),
                    ([0.5, 0., 0.5], [1., 0.]),
                    ([-0.5, 0., 0.5], [0., 0.]),
                ];
                for tri in [[0, 1, 2], [0, 2, 3]] {
                    for k in tri {
                        out.pos.push(quad[k].0);
                        out.uv.push(quad[k].1);
                    }
                    out.tex.push(name.clone());
                }
            } else {
                let base = model.base_name.clone();
                if !named(&base, uv_mod, &mut out)? {
                    out.kind = "model";
                    out.source = "code";
                    from_model(&model, uv_mod, &mut out);
                }
            }
        } else {
            let [x, y, z] = req.cell;
            let sender = self
                .world
                .senders
                .get(&target)
                .ok_or("the app has no tiles")?;
            let (asset, rot) =
                crate::world::World::get_tile(sender, x, y, z).ok_or("no tile there")?;
            out.asset = asset.clone();
            // A tile's mesh spans its cell from the low corner, turned a
            // quarter turn per `rot` about the cell's vertical centre line.
            out.rz = rot as f32 * std::f32::consts::FRAC_PI_2;
            out.scale = 1.;
            let corner = vec3(x as f32, y as f32, z as f32) - Vec3::splat(0.5);
            let pivot = vec3(0.5, 0.5, 0.);
            let origin = corner + pivot - glam::Quat::from_rotation_z(out.rz) * pivot;
            out.origin = origin.to_array();
            if !named(&asset, glam::vec4(0., 0., 1., 1.), &mut out)? {
                if self.tex_manager.get_tex_or_not(&asset).is_none() {
                    return Err(format!("{} is neither a model nor a texture", asset));
                }
                out.kind = "cube";
                out.source = "texture";
                let cube = self.model_manager.cube_model();
                let (verts, inds) = cube.data.as_ref().ok_or("no cube")?;
                for tri in inds.chunks_exact(3) {
                    for &i in tri {
                        let v = verts[i as usize];
                        let p = v.pos();
                        out.pos
                            .push([p[0] as f32 / 16., p[1] as f32 / 16., p[2] as f32 / 16.]);
                        out.uv.push(v.tex());
                    }
                    out.tex.push(asset.clone());
                }
            }
        }
        Ok(out)
    }
    #[cfg(not(feature = "headed"))]
    fn app_mesh(
        &self,
        _id: u8,
        _req: crate::command::MeshIn,
    ) -> Result<crate::command::MeshOut, String> {
        Err("no renderer".into())
    }

    /// `app.hide(hit, on)`: hide (or show again) one of the app's entities or
    /// tiles while an overlay edits a copy of it in place. An entity is left
    /// alone and just not drawn or picked; a tile is emptied in the app's world
    /// and put back as it was. Everything hidden comes back when the overlay
    /// closes (`unhide_all`).
    /// `app.swap`: write `file` into the edited app, then make the running app
    /// pick it up with as little disturbance as the change allows. A script
    /// whose edit stayed inside top-level functions has just those run again
    /// (silt's `hotswap_functions`), keeping every global; anything else reloads the app.
    pub fn app_swap(&mut self, id: u8, file: &str, contents: &str) -> crate::command::SwapOut {
        use crate::command::SwapOut;
        let out = |kind, msg: &str, names| SwapOut {
            kind,
            msg: msg.to_string(),
            names,
        };
        let (target, dir) = match self.overlay_files(id) {
            Ok(t) => t,
            Err(e) => return out("err", &e, vec![]),
        };
        let script =
            file.starts_with("scripts/") && (file.ends_with(".lua") || file.ends_with(".silt"));
        // What the VM is running: what the last swap left, else the file as it
        // was loaded.
        let key = (target, file.to_string());
        let old = self
            .live_src
            .get(&key)
            .cloned()
            .or_else(|| crate::file_util::get_file_string_scrubbed(&dir, file).ok());
        if let Err(e) = crate::file_util::write_file_string_scrubbed(&dir, file, contents) {
            return out("err", &e.to_string(), vec![]);
        }
        if !script {
            return out("same", "written", vec![]);
        }
        // A script that doesn't compile is saved but not applied: the app keeps
        // running what it had.
        if let Some(d) = silt_lua::lsp::diagnostics(contents)
            .iter()
            .find(|d| matches!(d.severity, silt_lua::lsp::Severity::Error))
        {
            let msg = format!("line {}: {}", d.range.start.line + 1, d.message);
            return out("err", &msg, vec![]);
        }
        let root = |core: &mut Self, why: &str| {
            core.world.hidden.retain(|h| h.0 != target);
            crate::command::reload(core, target);
            out("root", why, vec![])
        };
        let Some(old) = old else {
            return root(self, "a new script");
        };
        // The chunk name the loader gave this script, so call sites and error
        // messages keep naming the same file.
        let name = file.rsplit('/').next().unwrap_or(file).to_string();
        // The cart's VM is the web host's worker, which can't be waited on:
        // the swap goes to it, and `swap_done` answers when it's back.
        #[cfg(target_arch = "wasm32")]
        {
            self.web_swap = Some((name, old, contents.to_string()));
            self.web_swap_key = Some((key, contents.to_string()));
            return out("wait", "", vec![]);
        }
        #[allow(unreachable_code)]
        let res = match self.bundle_manager.bundles.get(&target) {
            Some(b) => b.lua.swap(name, old, contents.to_string()),
            None => return out("err", "the app is gone", vec![]),
        };
        self.swap_done(key, contents, res)
    }

    /// What a swap in the app's VM did, as `app.swap` says it.
    pub(crate) fn swap_done(
        &mut self,
        key: (u8, String),
        contents: &str,
        res: Result<crate::lua_define::SwapReply, crate::error::P64Error>,
    ) -> crate::command::SwapOut {
        use crate::command::SwapOut;
        let out = |kind, msg: &str, names| SwapOut {
            kind,
            msg: msg.to_string(),
            names,
        };
        let target = key.0;
        let root = |core: &mut Self, why: &str| {
            core.world.hidden.retain(|h| h.0 != target);
            crate::command::reload(core, target);
            out("root", why, vec![])
        };
        use crate::lua_define::SwapReply;
        match res {
            Ok(SwapReply::Same) => {
                self.live_src.insert(key, contents.to_string());
                out("same", "", vec![])
            }
            Ok(SwapReply::Fns(mut names)) => {
                self.live_src.insert(key, contents.to_string());
                // silt has no name for a function literal
                for n in names.iter_mut().filter(|n| n.is_empty()) {
                    *n = "(anonymous)".to_string();
                }
                out("fn", "", names)
            }
            Ok(SwapReply::Root) => root(self, "more than function bodies changed"),
            Ok(SwapReply::Err(e)) => out("err", &e, vec![]),
            Err(e) => out("err", &format!("{:?}", e), vec![]),
        }
    }

    /// `app.names`: the edited app's textures, models and sound files.
    pub fn app_names(&self, id: u8) -> Option<[Vec<String>; 3]> {
        let (target, dir) = self.overlay_edit_target(id)?;
        let mut tex: Vec<String> = self
            .tex_manager
            .bundle_lookup
            .get(&target)
            .map(|v| v.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default();
        let mut models: Vec<String> = self
            .model_manager
            .DICTIONARY
            .keys()
            .filter(|k| !k.contains(':'))
            .cloned()
            .collect();
        let root = crate::root::app_folder(&dir).unwrap_or(dir.clone());
        let mut snd: Vec<String> = crate::file_util::list_files_scrubbed(&root)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|f| {
                let name = f.strip_prefix("sounds/")?.strip_suffix(".ogg")?;
                (!name.contains('/')).then(|| name.to_string())
            })
            .collect();
        for l in [&mut tex, &mut models, &mut snd] {
            l.sort();
            l.dedup();
        }
        Some([tex, models, snd])
    }

    /// `app.ents`: the edited app's live entities.
    pub fn app_ents(&self, id: u8) -> Vec<crate::command::EntOut> {
        let mut out = vec![];
        let Some((target, _)) = self.overlay_edit_target(id) else {
            return out;
        };
        let Some(b) = self.ent_manager.bundles.get(&target) else {
            return out;
        };
        for item in b.array.iter() {
            // headed keeps (wrapper, drawable, uniforms); the terminal build
            // keeps the bare wrapper
            #[cfg(feature = "headed")]
            let read = |f| item.0.with_ref(f);
            #[cfg(not(feature = "headed"))]
            let read = |f| item.downcast_ref::<crate::lua_ent::LuaEnt, _, _>(f);
            let _ = read(|l: &crate::lua_ent::LuaEnt| {
                if !l.is_dead() {
                    out.push(crate::command::EntOut {
                        id: l.get_id(),
                        asset: l.get_asset(),
                        at: [l.x, l.y, l.z, l.rot_x, l.rot_y, l.rot_z, l.scale],
                        origin: l.origin.clone(),
                    });
                }
                Ok(())
            });
        }
        out
    }

    /// `app.put`: place one of the edited app's entities.
    pub fn app_put(&mut self, id: u8, ent: u64, at: [Option<f64>; 7]) -> bool {
        let Some((target, _)) = self.overlay_edit_target(id) else {
            return false;
        };
        let Some(b) = self.ent_manager.bundles.get_mut(&target) else {
            return false;
        };
        for item in b.array.iter_mut() {
            #[cfg(feature = "headed")]
            let mut write = |f| item.0.with_mut(f);
            #[cfg(not(feature = "headed"))]
            let mut write = |f| item.downcast_mut::<crate::lua_ent::LuaEnt, _, _>(f);
            let hit = write(|l: &mut crate::lua_ent::LuaEnt| {
                if l.get_id() != ent {
                    return Ok(false);
                }
                let [x, y, z, rx, ry, rz, scale] = at;
                for (slot, v) in [
                    (&mut l.x, x),
                    (&mut l.y, y),
                    (&mut l.z, z),
                    (&mut l.rot_x, rx),
                    (&mut l.rot_y, ry),
                    (&mut l.rot_z, rz),
                    (&mut l.scale, scale),
                ] {
                    if let Some(v) = v {
                        *slot = v;
                    }
                }
                Ok(true)
            });
            if hit.unwrap_or(false) {
                return true;
            }
        }
        false
    }

    pub fn app_hide(&mut self, id: u8, req: &crate::command::MeshIn, on: bool) -> bool {
        let Some((target, _)) = self.overlay_edit_target(id) else {
            return false;
        };
        if req.ent {
            let Some(b) = self.ent_manager.bundles.get_mut(&target) else {
                return false;
            };
            if on {
                b.hidden.insert(req.id);
            } else {
                b.hidden.remove(&req.id);
            }
            return true;
        }
        let Some(sender) = self.world.senders.get(&target).cloned() else {
            return false;
        };
        let [x, y, z] = req.cell;
        let at = self
            .world
            .hidden
            .iter()
            .position(|h| h.0 == target && h.1 == req.cell);
        match (on, at) {
            (true, None) => {
                let Some((asset, rot)) = crate::world::World::get_tile(&sender, x, y, z) else {
                    return false;
                };
                crate::world::World::set_tile(&sender, String::new(), x, y, z, 0);
                self.world.hidden.push((target, req.cell, asset, rot));
            }
            (false, Some(i)) => {
                let (_, _, asset, rot) = self.world.hidden.remove(i);
                crate::world::World::set_tile(&sender, asset, x, y, z, rot);
            }
            _ => {}
        }
        true
    }

    /// Show everything overlays hid with `app.hide`.
    pub fn unhide_all(&mut self) {
        for b in self.ent_manager.bundles.values_mut() {
            b.hidden.clear();
        }
        for (target, [x, y, z], asset, rot) in std::mem::take(&mut self.world.hidden) {
            if let Some(sender) = self.world.senders.get(&target) {
                crate::world::World::set_tile(sender, asset, x, y, z, rot);
            }
        }
    }

    /// `app.drive(true)`: the scene is drawn through overlay `id`'s camera from
    /// now on, starting where the app's is (or where the overlay last put its
    /// own). The app's camera is kept aside for release_view.
    pub fn take_view(&mut self, id: u8) {
        if self.bundle_manager.drives_view(id) {
            return;
        }
        // another overlay driving hands over, but the app's camera stays the
        // one saved
        let saved = match self.bundle_manager.view_driver {
            Some((_, saved)) => saved,
            None => crate::bundle::SavedView {
                pos: self.global.cam_pos,
                rot: self.global.simple_cam_rot,
                ortho: self.global.cam_ortho,
            },
        };
        self.bundle_manager.view_driver = Some((id, saved));
        if let Some(c) = self.bundle_manager.camera(id) {
            self.global.cam_pos = c.pos;
            self.global.simple_cam_rot = c.rot;
        }
    }

    /// Give the view back to the app, if overlay `id` was driving it.
    pub fn release_view(&mut self, id: u8) {
        if !self.bundle_manager.drives_view(id) {
            return;
        }
        if let Some((_, saved)) = self.bundle_manager.view_driver.take() {
            self.global.cam_pos = saved.pos;
            self.global.simple_cam_rot = saved.rot;
            self.global.cam_ortho = saved.ortho;
        }
    }

    /// `app.view`: the camera the scene was drawn with, and the pointer ray.
    #[cfg(feature = "headed")]
    fn app_view(&self) -> Option<crate::command::CamOut> {
        let (o, d) = crate::pick::cursor_ray(self)?;
        Some(crate::command::CamOut {
            pos: self.global.smooth_cam_pos.to_array(),
            rot: self.global.smooth_cam_rot.to_array(),
            ray_origin: (o / 16.).to_array(),
            ray_dir: d.to_array(),
        })
    }
    #[cfg(not(feature = "headed"))]
    fn app_view(&self) -> Option<crate::command::CamOut> {
        None
    }

    /// `app.texinfo(texture)`: size, sheet tile and file of one of the edited
    /// app's textures.
    fn app_texinfo(&self, id: u8, name: &str) -> Option<crate::command::TexInfoOut> {
        let (target, _) = self.overlay_edit_target(id)?;
        let r = self.tex_manager.get_tex_or_not(name)?;
        let dim = self.tex_manager.atlas_dim;
        let src = self
            .tex_manager
            .sources
            .get(name)
            .filter(|s| s.bundle == target);
        Some(crate::command::TexInfoOut {
            w: (r.z * dim.x as f32).round() as u32,
            h: (r.w * dim.y as f32).round() as u32,
            tile: src.map_or(0, |s| s.tile),
            new: src.map_or(false, |s| s.kind.is_new()),
            save: self.overlay_files(id).and_then(|(target, dir)| {
                self.tex_manager
                    .saveable_source(name, target, &dir)
                    .map(|s| relative_to(&s.path, &dir))
            }),
        })
    }

    /// `app.newtex`: a fresh `w` x `h` image for one of the edited app's
    /// entities, painted to look the way it does now. A mesh is unwrapped onto
    /// it and becomes a new model of the same name, which the entity switches
    /// to (others sharing the old model are left alone); a sprite, or a model
    /// drawn with a `tex`, keeps its mapping and just shows the new image. The
    /// first save writes it as a png, or for a mesh as a glb carrying the new
    /// uvs too, since the app's own code still describes the old ones.
    #[cfg(feature = "headed")]
    fn app_newtex(
        &mut self,
        id: u8,
        req: crate::command::NewTexIn,
    ) -> Result<crate::command::NewTexOut, String> {
        use crate::texture::SourceKind;
        let (target, dir) = self.overlay_edit_target(id).ok_or("overlay only")?;
        let name = req.name.trim().to_lowercase();
        let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty() || name.len() > 32 || !name.chars().all(ok_char) {
            return Err("names are a-z, 0-9 and _".into());
        }
        if !(1..=512).contains(&req.w) || !(1..=512).contains(&req.h) {
            return Err("sizes are 1 to 512".into());
        }
        if self.tex_manager.get_tex_or_not(&name).is_some()
            || self.model_manager.get_model_or_not(&name).is_some()
        {
            return Err(format!("{} is taken", name));
        }
        let root = crate::root::app_folder(&dir).unwrap_or(dir.clone());
        let assets = std::path::Path::new(&root).join("assets");
        for ext in ["png", "glb"] {
            let file = format!("assets/{}.{}", name, ext);
            if crate::file_util::get_file_buffer_scrubbed(&root, &file).is_ok() {
                return Err(format!("assets/{}.{} exists", name, ext));
            }
        }

        let found = self.ent_manager.bundles.get(&target).and_then(|b| {
            b.array.iter().find_map(|(e, ent, uni)| {
                let alive = e
                    .with_ref(|l| Ok(l.get_id() == req.ent && !l.is_dead()))
                    .unwrap_or(false);
                alive.then(|| {
                    let u = uni.borrow();
                    (
                        std::rc::Rc::clone(&ent.model),
                        glam::Vec4::from_array(u.uv_mod),
                        u.effects[0] > 0.,
                    )
                })
            })
        });
        let (model, uv_mod, billboard) = found.ok_or("pick something in the app first")?;

        let atlas = &self.tex_manager.atlas;
        let (aw, ah) = (atlas.width(), atlas.height());
        let sample = |uv: [f32; 2]| {
            let x = ((uv[0] * aw as f32).floor().max(0.) as u32).min(aw - 1);
            let y = ((uv[1] * ah as f32).floor().max(0.) as u32).min(ah - 1);
            atlas.get_pixel(x, y).0
        };
        let (w, h) = (req.w, req.h);
        let mapped = billboard || uv_mod != glam::vec4(0., 0., 1., 1.);

        if mapped {
            // a flipped sprite has a negative width; the entity flips the new
            // image itself, so read the rect the right way round
            let (x0, rw) = if uv_mod.z < 0. {
                (uv_mod.x + uv_mod.z, -uv_mod.z)
            } else {
                (uv_mod.x, uv_mod.z)
            };
            let img = image::RgbaImage::from_fn(w, h, |x, y| {
                let u = x0 + (x as f32 + 0.5) / w as f32 * rw;
                let v = uv_mod.y + (y as f32 + 0.5) / h as f32 * uv_mod.w;
                image::Rgba(sample([u, v]))
            });
            self.tex_manager.overwrite_texture(
                &name,
                img,
                &mut self.world,
                target,
                &mut self.loggy,
            );
            let path = assets.join(format!("{}.png", name));
            self.tex_manager.record_new_source(
                &name,
                &path.display().to_string(),
                target,
                w,
                h,
                SourceKind::NewPng,
            );
            self.set_ent(target, req.ent, |l| l.set_tex(name.clone()));
            return Ok(crate::command::NewTexOut {
                path: format!("assets/{}.png", name),
                tex: name,
                unwrapped: false,
                charts: 0,
            });
        }

        if model.skin.is_some() {
            return Err("skinned models can't be unwrapped yet".into());
        }
        let (verts, inds) = model
            .data
            .as_ref()
            .ok_or("this model keeps no mesh to unwrap")?;
        let pos: Vec<[f32; 3]> = verts
            .iter()
            .map(|v| {
                let p = v.pos();
                [p[0] as f32 / 16., p[1] as f32 / 16., p[2] as f32 / 16.]
            })
            .collect();
        // No padding between charts: the engine samples the nearest texel and
        // charts sit on whole texels, so nothing bleeds across, and at 16x16 a
        // texel of padding a side would cost a cube more than half its faces.
        let un = crate::unwrap::unwrap(&pos, inds, req.mode, w, h, 0);
        if un.ind.is_empty() {
            return Err("this model has no triangles".into());
        }
        let old: Vec<[f32; 2]> = un.from.iter().map(|&f| verts[f as usize].tex()).collect();
        let img = crate::unwrap::bake(&un, &old, w, h, sample);
        let norm: Vec<[f32; 3]> = un
            .from
            .iter()
            .map(|&f| {
                let n = verts[f as usize].normal();
                [n[0] as f32 / 100., n[1] as f32 / 100., n[2] as f32 / 100.]
            })
            .collect();

        self.tex_manager
            .overwrite_texture(&name, img, &mut self.world, target, &mut self.loggy);
        self.model_manager.upsert_model(
            &self.gfx.device,
            &self.tex_manager,
            &mut self.world,
            target,
            &name,
            vec![name.clone()],
            un.pos.clone(),
            norm.clone(),
            un.ind.clone(),
            un.uv.clone(),
            crate::model::TextureStyle::Tri,
            &mut self.loggy,
            self.global.debug,
        );
        let mesh = crate::gltf_io::MeshData {
            pos: un.pos,
            norm,
            uv: un.uv,
            ind: un.ind,
            tex: vec![],
        };
        let path = assets.join(format!("{}.glb", name));
        self.tex_manager.record_new_source(
            &name,
            &path.display().to_string(),
            target,
            w,
            h,
            SourceKind::NewGlb(Box::new(mesh)),
        );
        self.set_ent(target, req.ent, |l| l.set_asset(name.clone()));
        Ok(crate::command::NewTexOut {
            path: format!("assets/{}.glb", name),
            tex: name,
            unwrapped: true,
            charts: un.charts,
        })
    }

    #[cfg(not(feature = "headed"))]
    fn app_newtex(
        &mut self,
        _id: u8,
        _req: crate::command::NewTexIn,
    ) -> Result<crate::command::NewTexOut, String> {
        Err("needs the windowed build".into())
    }

    /// Change one of a bundle's entities from the main thread, as its own Lua
    /// would.
    #[cfg(feature = "headed")]
    fn set_ent(&mut self, bundle: u8, ent: u64, f: impl Fn(&mut crate::lua_ent::LuaEnt)) {
        if let Some(b) = self.ent_manager.bundles.get_mut(&bundle) {
            for (e, _, _) in b.array.iter_mut() {
                let _ = e.with_mut(|l: &mut crate::lua_ent::LuaEnt| {
                    if l.get_id() == ent {
                        f(l);
                    }
                    Ok(())
                });
            }
        }
    }

    /// `mod(name, {...})` mesh form: build or replace a model. Shared by the
    /// native command loop and the wasm worker bridge.
    #[allow(clippy::too_many_arguments)]
    fn apply_model(
        &mut self,
        bundle_id: u8,
        asset: &str,
        textures: Vec<String>,
        vecs: Vec<[f32; 3]>,
        norms: Vec<[f32; 3]>,
        inds: Vec<u32>,
        uvs: Vec<[f32; 2]>,
        style: crate::model::TextureStyle,
    ) {
        let res = self.model_manager.upsert_model(
            #[cfg(feature = "headed")]
            &self.gfx.device,
            #[cfg(feature = "headed")]
            &self.tex_manager,
            &mut self.world,
            bundle_id,
            asset,
            textures,
            vecs,
            norms,
            inds,
            uvs,
            style,
            &mut self.loggy,
            self.global.debug,
        );
        if let Some(m) = res {
            self.global.state_changes.push(StateChange::ModelChange(m));
            self.global.is_state_changed = true;
        }
    }

    /// `mod(name, {t = ...})` texture-cube form; `m` is `MainCommmand::Make`'s
    /// name + six textures.
    fn apply_make(&mut self, bundle_id: u8, m: &[String]) {
        if m.len() != 7 {
            return;
        }
        // change order to match expectations from the front end
        let m2 = vec![
            m[1].clone(),
            m[6].clone(),
            m[2].clone(),
            m[4].clone(),
            m[3].clone(),
            m[5].clone(),
        ];
        self.model_manager.edit_cube(
            #[cfg(feature = "headed")]
            &self.gfx.device,
            #[cfg(feature = "headed")]
            &self.tex_manager,
            &mut self.world,
            bundle_id,
            m[0].clone(),
            m2,
        );
    }

    /// `attr{...}`, from bundle `id`: screen effects, the gui's size, the
    /// window. Native gets these as `MainCommmand::Globals`; the web build's
    /// VM worker sends them as `VmToHost::Globals` (bundle 0), which used to
    /// be dropped, so no `attr` (gui_px, modernize, title...) did anything
    /// on the web.
    fn apply_globals(&mut self, id: u8, table: &[(String, crate::types::ValueMap)]) {
        let _ = id;
        for (k, v) in table.iter() {
            #[cfg(feature = "headed")]
            match k.as_str() {
                "warp" | "noise" | "glow" | "gain" => {
                    self.global.screen_effects.look(k, Self::val2float(v));
                }
                // an overlay's is its own, for while it's up: it never
                // overwrites the app's (0 hands the app's back)
                "resolution" if self.bundle_manager.is_overlay(id) => {
                    let res = Self::val2float(v);
                    self.overlay_res = (res >= 1.).then_some((id, res));
                }
                "resolution" => self.global.screen_effects.crt_resolution = Self::val2float(v),
                "modernize" => self.global.screen_effects.modernize = Self::val2float(v),
                "fog" => self.global.screen_effects.fog = Self::val2float(v),
                "gui_px" => {
                    let px = Self::val2float(v).max(0.);
                    if px != self.global.gui_params.px {
                        self.global.gui_params.px = px;
                        self.debounced_resize();
                    }
                }
                // The gui's size is the app's to choose: an overlay shares it
                // and can't change it under the app.
                "crisp" if self.bundle_manager.is_overlay(id) => {}
                "crisp" => {
                    let crisp = Self::val2bool(v);
                    if crisp != self.global.gui_params.crisp {
                        self.global.gui_params.crisp = crisp;
                        self.debounced_resize();
                    }
                }
                "fullscreen" => {
                    self.global.fullscreen = Self::val2bool(v);
                    self.check_fullscreen();
                    self.global.fullscreen_state = self.global.fullscreen;
                }
                "mouse_grab" => self.global.mouse_grab = Self::val2bool(v),
                // Per bundle, not global: draw the *sender's* entities in
                // the front pass (see `Bundle::front`).
                "front" => self.bundle_manager.set_front(id, Self::val2bool(v)),
                "size" => {
                    let arr = Self::val2array(v);

                    self.gfx.set_window_size(arr.get(0), arr.get(1));
                }
                "title" => {
                    if let Some(s) = Self::val2string(v) {
                        self.gfx.set_title(&s);
                    }
                }
                // Honour the value like every other boolean attr: this
                // used to lock unconditionally, so `attr{lock=false}`
                // still locked and nothing could ever unlock — leaving
                // the console unreachable for the rest of the session.
                "lock" => {
                    let lock = Self::val2bool(v);
                    self.global.locked = lock;
                    // Unlocking opens the console only for a cart allowed one.
                    self.global.console = !lock && self.policy.console;
                    if !self.global.console {
                        self.gui.disable_console();
                    } else {
                        self.gui.enable_console(&self.loggy);
                    }
                }

                _ => {
                    if let Some(new) = crate::post::ScreenBinds::renamed(k) {
                        let msg = format!("!!attr{{{k}}} is gone: see {new}, 0 to 1, in help attr");
                        self.loggy.log(crate::log::LogType::LuaError, &msg);
                    }
                }
            }
            #[cfg(not(feature = "headed"))]
            match k.as_str() {
                "lock" => {
                    let lock = Self::val2bool(v);
                    self.global.locked = lock;
                    self.global.console = !lock && self.policy.console;
                }
                _ => {}
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    /// What bundle `id`'s VM worker sent. An ask comes back as main's
    /// half of it (`ask::build`): the caller answers the worker with it.
    fn apply_vm_message(
        &mut self,
        id: u8,
        msg: crate::worker_protocol::VmToHost,
    ) -> Option<crate::ask::Poll> {
        use crate::worker_protocol::VmToHost;
        if !msg.allowed_by(&self.policy) {
            return None;
        }
        match msg {
            VmToHost::Spawn(lent) => {
                #[cfg(feature = "headed")]
                self.ent_manager
                    .create_from_lua_ent(&self.tex_manager, &self.model_manager, lent);
            }
            // Through the native handler: a camera is its bundle's, and an
            // overlay's moves the view only while it drives it.
            VmToHost::Cam { pos, rot, ortho } => {
                let _ = self.pitcher.send((
                    id,
                    MainCommmand::Cam(
                        pos.map(|p| glam::vec3(p[0], p[1], p[2])),
                        rot.map(|r| glam::vec2(r[0], r[1])),
                        ortho,
                    ),
                ));
            }
            VmToHost::Light {
                dir,
                color,
                ambient,
                sky,
                ground,
                shape,
                pos,
                range,
                angle,
            } => {
                if let Some(d) = dir {
                    self.global.light_dir = glam::vec3(d[0], d[1], d[2]);
                }
                if let Some(c) = color {
                    self.global.light_color = glam::vec3(c[0], c[1], c[2]);
                }
                if let Some(a) = ambient {
                    self.global.light_ambient = a;
                }
                if sky.is_some() || ground.is_some() {
                    let s = sky.or(ground).unwrap_or([0., 0., 0.]);
                    let g = ground.or(sky).unwrap_or([0., 0., 0.]);
                    self.global.amb_sky = glam::vec4(s[0], s[1], s[2], 1.);
                    self.global.amb_ground = glam::vec4(g[0], g[1], g[2], 0.);
                }
                if let Some(sh) = shape {
                    self.global.light_shape = sh;
                }
                if let Some(p) = pos {
                    self.global.light_pos = glam::vec3(p[0], p[1], p[2]);
                }
                if let Some(r) = range {
                    self.global.light_range = r;
                }
                if let Some(a) = angle {
                    self.global.light_angle = a;
                }
            }
            VmToHost::Fog(a) => {
                self.global.fog_color = glam::vec4(a[0], a[1], a[2], a[3]);
            }
            VmToHost::MouseGrab(on) => {
                // Desired grab state; the frame loop mirrors it into the
                // pointer-lock intent (actual lock waits for a canvas click).
                self.global.mouse_grab = on;
            }
            VmToHost::Chip(id) => {
                crate::root::apply_chip(
                    &mut self.global,
                    #[cfg(feature = "headed")]
                    &mut self.gfx,
                    id,
                );
            }
            VmToHost::Lens(_look) => {
                #[cfg(feature = "headed")]
                self.global.screen_effects.wear(_look);
            }
            VmToHost::Monitor(id) => {
                crate::root::apply_monitor(&mut self.global, id);
            }
            VmToHost::Model {
                asset,
                textures,
                vecs,
                norms,
                inds,
                uvs,
                style,
            } => {
                self.apply_model(id, &asset, textures, vecs, norms, inds, uvs, style);
            }
            VmToHost::Make(m) => self.apply_make(id, &m),
            VmToHost::EntProps(lents) => {
                // Replace each mirror wholesale. The worker never clears an
                // entity's ASSET/TEX flags (nothing renders there), so the
                // copy arrives flagged and dirty, and check_ents re-resolves
                // its model and texture.
                #[cfg(feature = "headed")]
                for lent in lents {
                    let id = lent.get_id();
                    let mut lent = Some(lent);
                    self.ent_manager.each_ent(|eref| {
                        let _ = eref.with_mut(|l| {
                            if l.get_id() == id {
                                if let Some(new) = lent.take() {
                                    *l = new;
                                }
                            }
                            Ok(())
                        });
                    });
                }
            }
            VmToHost::SetImg { name, w, h, px } => {
                #[cfg(feature = "headed")]
                if let Some(img) = image::RgbaImage::from_raw(w, h, px) {
                    // Registers a new texture (or overlays an existing one) in the
                    // atlas, then re-uploads it to the GPU.
                    // An existing slot only needs its own pixels uploaded; a
                    // new texture may have moved things, so that sends the lot.
                    let existed = self.tex_manager.get_tex_or_not(&name).is_some();
                    self.tex_manager.overwrite_texture(
                        &name,
                        img,
                        &mut self.world,
                        id,
                        &mut self.loggy,
                    );
                    if !existed
                        || !self.tex_manager.refinalize_tex(
                            &self.gfx.queue,
                            &self.gfx.master_texture,
                            &name,
                        )
                    {
                        self.tex_manager
                            .refinalize(&self.gfx.queue, &self.gfx.master_texture);
                    }
                }
            }
            VmToHost::SetImgPart { name, x, y, w, h, px } => {
                #[cfg(feature = "headed")]
                if let Some(part) = image::RgbaImage::from_raw(w, h, px) {
                    if let Some(rect) = self.tex_manager.patch_texture(&name, x, y, &part) {
                        self.tex_manager.upload_rect(
                            &self.gfx.queue,
                            &self.gfx.master_texture,
                            rect,
                        );
                    }
                }
            }
            VmToHost::EntUpdate(xforms) => {
                // Refresh the main-thread entity mirrors with the worker's live
                // transforms. check_ents reads these each frame (via build_meta),
                // so updating them here moves the rendered entity.
                #[cfg(feature = "headed")]
                for xf in xforms {
                    self.ent_manager.each_ent(|eref| {
                        let _ = eref.with_mut(|l| {
                            if l.get_id() == xf.id {
                                l.x = xf.x as f64;
                                l.y = xf.y as f64;
                                l.z = xf.z as f64;
                                l.rot_x = xf.rx as f64;
                                l.rot_y = xf.ry as f64;
                                l.rot_z = xf.rz as f64;
                                l.scale = xf.scale as f64;
                            }
                            Ok(())
                        });
                    });
                }
            }
            VmToHost::EntSkel(changes) =>
            {
                #[cfg(feature = "headed")]
                for (id, skel) in changes {
                    self.ent_manager.each_ent(|eref| {
                        let _ = eref.with_mut(|l| {
                            if l.get_id() == id {
                                l.skel = skel.clone();
                            }
                            Ok(())
                        });
                    });
                }
            }
            VmToHost::EntRemove(ids) => {
                // Drop the render mirrors of entities that died in the VM. Only the
                // bundles that lost one get their batches rebuilt.
                #[cfg(feature = "headed")]
                self.ent_manager.retain_ents(|id| !ids.contains(&id));
            }
            VmToHost::WorldSync { chunks, dropped } => {
                // Worker sent dirty tile chunks; mesh them into GPU chunk models.
                #[cfg(feature = "headed")]
                {
                    let chunks: Vec<crate::tile::Chunk> =
                        chunks.into_iter().map(|c| c.into_chunk()).collect();
                    self.world.process_sync(
                        &self.gfx.device,
                        id,
                        chunks,
                        dropped,
                        &self.model_manager,
                    );
                }
            }
            VmToHost::MapTex { name, index } => {
                // Resolve the tile-texture name to its atlas uv and record it so
                // process_sync can look up chunk cells by their int index.
                #[cfg(feature = "headed")]
                {
                    let uv = self.tex_manager.get_tex(&name);
                    self.world.set_local_tex(id, name, index, uv);
                }
            }
            VmToHost::Tileset(def) => {
                #[cfg(feature = "headed")]
                self.world
                    .define_tileset(&self.gfx.device, id, def, &self.model_manager);
            }
            VmToHost::Globals(table) => {
                let table: Vec<(String, crate::types::ValueMap)> = table
                    .iter()
                    .map(|(k, v)| (k.clone(), crate::types::ValueMap::from(v)))
                    .collect();
                self.apply_globals(id, &table);
            }
            VmToHost::Raster { sky, w, h, px } => {
                #[cfg(feature = "headed")]
                if let Some(img) = image::RgbaImage::from_raw(w, h, px) {
                    self.gui.write_bundle_raster(id, sky, img, &self.gfx.queue);
                }
            }
            VmToHost::LoopComplete { .. } => {
                // Its next loop may go (`BundleManager::call_loop`); the cart's
                // are posted by the web host, which doesn't look.
                self.completed_bundles.insert(id, true);
                // Native rebuilds entity instance buffers when a LoopComplete
                // arrives via the mpsc catcher; on wasm that signal comes through
                // here instead, so rebuild them now or nothing 3D ever draws.
                #[cfg(feature = "headed")]
                {
                    self.instance_buffers = self.ent_manager.check_ents(
                        &self.gfx.device,
                        &self.gfx.queue,
                        &self.tex_manager,
                        &self.model_manager,
                        self.global.iteration,
                        &self.gfx.palette_layout,
                    );
                }
            }
            VmToHost::Error(s) => {
                web_sys::console::error_1(&format!("[vm error] {}", s).into());
            }
            // Replay a VM sound command into the main thread's cpal stream (the
            // worker has no audio device, so it forwarded it here).
            #[cfg(feature = "audio")]
            VmToHost::Sound(cmd) => {
                let _ = self.singer.send(cmd);
            }
            VmToHost::Host(s) => {
                crate::host::push_capped(&mut self.host.outbox, s);
            }
            VmToHost::Call(k, v) => {
                crate::host::push_capped(&mut self.host.calls_out, (k, v));
            }
            // The command again, with a sender of main's own, through
            // `update` like any other; the answer goes back after the tick.
            VmToHost::Ask(from, ask) => {
                let (cmd, poll) = crate::ask::build(ask);
                let _ = self.pitcher.send((from, cmd));
                return Some(poll);
            }
            VmToHost::Tell(from, tell) => {
                let _ = self.pitcher.send((from, crate::ask::build_tell(tell)));
            }
            VmToHost::Swapped(reply) => {
                if let Some((key, contents, tx)) = self.web_swap_wait.take() {
                    let out = self.swap_done(key, &contents, Ok(reply));
                    if out.kind == "err" {
                        self.log(LogType::IoError, &format!("!!app.swap: {}", out.msg));
                    }
                    let _ = tx.send(out);
                }
            }
        }
        None
    }

    fn update(&mut self, catcher: &Receiver<MainPacket>) -> Option<UpdateOut> {
        // A finished mic capture has already shipped its sample to the synth, so
        // drop the input stream to release the microphone right away instead of
        // sitting on it (and on the OS's "mic in use" indicator).
        #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
        if self.mic_stream.is_some() && self.mic_done.load(std::sync::atomic::Ordering::Acquire) {
            self.mic_stream = None;
            self.log(LogType::Config, "mic: capture complete");
        }

        let mut loop_complete = false;
        let _only_one_gui_sync = true;
        catcher.try_iter().for_each(|(id, p)| {
            // println!("{} {}", "[ 2 ]".on_bright_purple(), "core update loop");
            // The second lock behind `init_lua_sys` not registering these.
            if !p.allowed_by(&self.policy) {
                self.log(
                    LogType::Config,
                    "!!dropped a command this cart's policy forbids",
                );
                return;
            }
            match p {
                MainCommmand::Cam(p, r, o) => {
                    // A camera belongs to the bundle that set it. This used to write
                    // straight into the one global camera, so an overlay calling `cam`
                    // swung the app's view out from under it — and an overlay wanting
                    // its own 3D space has to call `cam` by definition.
                    self.bundle_manager.set_camera(id, p, r);
                    // The scene is still drawn from the app's camera; an overlay's is
                    // recorded for its own pass (see PLAN.md, overlay 3D) and does not
                    // touch the view.
                    // ... unless it drives the view (`app.drive`), and then the
                    // app's camera is the one kept aside for when it lets go.
                    let overlay = self.bundle_manager.is_overlay(id);
                    if !overlay && self.bundle_manager.view_driver.is_some() {
                        if let Some((_, saved)) = self.bundle_manager.view_driver.as_mut() {
                            if let Some(pos) = p {
                                saved.pos = pos;
                            }
                            if let Some(rot) = r {
                                saved.rot = rot;
                            }
                            if let Some(ortho) = o {
                                saved.ortho = ortho;
                            }
                        }
                    } else if !overlay || self.bundle_manager.drives_view(id) {
                        if let Some(pos) = p {
                            self.global.cam_pos = pos;
                        }
                        if let Some(rot) = r {
                            self.global.simple_cam_rot = rot;
                        }
                        if let Some(ortho) = o {
                            self.global.cam_ortho = ortho;
                        }
                    }
                }
                MainCommmand::Light(dir, color, ambient, sky, ground, shape, pos, range, angle) => {
                    if let Some(d) = dir {
                        self.global.light_dir = d;
                    }
                    if let Some(c) = color {
                        self.global.light_color = c;
                    }
                    if let Some(a) = ambient {
                        self.global.light_ambient = a;
                    }
                    // Any hemisphere colour switches ambient to hemisphere mode
                    // (amb_sky.w = 1); both default to the given/zero colour.
                    // Sun-only — see the field doc on Global::amb_sky.
                    if sky.is_some() || ground.is_some() {
                        let s = sky.or(ground).unwrap_or(glam::Vec3::ZERO);
                        let g = ground.or(sky).unwrap_or(glam::Vec3::ZERO);
                        self.global.amb_sky = glam::vec4(s.x, s.y, s.z, 1.);
                        self.global.amb_ground = glam::vec4(g.x, g.y, g.z, 0.);
                    }
                    if let Some(sh) = shape {
                        self.global.light_shape = sh;
                    }
                    if let Some(p) = pos {
                        self.global.light_pos = p;
                    }
                    if let Some(r) = range {
                        self.global.light_range = r;
                    }
                    if let Some(a) = angle {
                        self.global.light_angle = a;
                    }
                }
                MainCommmand::Fog(v) => {
                    self.global.fog_color = v;
                }
                MainCommmand::MouseGrab(on) => {
                    // Desired state; the frame loop reconciles it against the
                    // actual grab (and defers to a click on web).
                    self.global.mouse_grab = on;
                }
                MainCommmand::Shdw(on, size, range) => {
                    self.global.shadow_on = on;
                    if let Some(sz) = size {
                        if sz.is_finite() && sz > 0. {
                            self.global.shadow_size = sz.round() as u32;
                        }
                    }
                    if let Some(r) = range {
                        if r.is_finite() && r > 0. {
                            self.global.shadow_range = r.max(1.);
                        }
                    }
                }
                MainCommmand::Gour(on) => {
                    self.global.gouraud = on;
                }
                MainCommmand::SetChip(chip_id) => {
                    crate::root::apply_chip(
                        &mut self.global,
                        #[cfg(feature = "headed")]
                        &mut self.gfx,
                        chip_id,
                    );
                }
                MainCommmand::GetChip(tx) => {
                    self.log_check(tx.send(self.global.chip));
                }
                MainCommmand::Lens(_look) => {
                    #[cfg(feature = "headed")]
                    self.global.screen_effects.wear(_look);
                }
                MainCommmand::SetMonitor(monitor_id) => {
                    crate::root::apply_monitor(&mut self.global, monitor_id);
                }
                MainCommmand::GetMonitor(tx) => {
                    self.log_check(tx.send(self.global.monitor));
                }
                MainCommmand::HitPair(a, b, tx) => {
                    let ca = a
                        .downcast_ref::<crate::lua_ent::LuaEnt, _, _>(|l| {
                            Ok(crate::ent_manager::collider_for(l, &self.model_manager))
                        })
                        .ok();
                    let cb = b
                        .downcast_ref::<crate::lua_ent::LuaEnt, _, _>(|l| {
                            Ok(crate::ent_manager::collider_for(l, &self.model_manager))
                        })
                        .ok();
                    let result = match (ca, cb) {
                        (Some(ca), Some(cb)) => crate::collide::test(&ca, &cb)
                            .map(|h| (h.normal.x, h.normal.y, h.normal.z, h.depth)),
                        _ => None,
                    };
                    self.log_check(tx.send(result));
                }
                MainCommmand::HitAll(tx) => {
                    let hits = self
                        .ent_manager
                        .hit_all(id, &self.model_manager)
                        .into_iter()
                        .map(|(a, b, h)| (a, b, h.normal.x, h.normal.y, h.normal.z, h.depth))
                        .collect();
                    self.log_check(tx.send(hits));
                }
                MainCommmand::HitCell(entity_id, tx) => {
                    let hits = self
                        .ent_manager
                        .hit_cell(id, &self.model_manager, &self.world, entity_id)
                        .into_iter()
                        .map(|(ix, iy, iz, h)| {
                            (ix, iy, iz, h.normal.x, h.normal.y, h.normal.z, h.depth)
                        })
                        .collect();
                    self.log_check(tx.send(hits));
                }
                MainCommmand::HitGrid(entity_id, tx) => {
                    let hits = self
                        .ent_manager
                        .hit_grid(id, &self.model_manager, entity_id)
                        .into_iter()
                        .map(|(owner, ix, iy, iz, h)| {
                            (
                                owner, ix, iy, iz, h.normal.x, h.normal.y, h.normal.z, h.depth,
                            )
                        })
                        .collect();
                    self.log_check(tx.send(hits));
                }
                MainCommmand::GetImg(s, tx) => {
                    #[cfg(feature = "headed")]
                    self.log_check(tx.send(self.tex_manager.get_img(&s)));
                }
                MainCommmand::SetImgPart(s, x, y, part) => {
                    #[cfg(feature = "headed")]
                    {
                        // (as for SetImg: drawn over by the app, no longer its file)
                        if !self.bundle_manager.is_overlay(id) {
                            self.tex_manager.sources.remove(&s);
                        }
                        if let Some(rect) = self.tex_manager.patch_texture(&s, x, y, &part) {
                            self.tex_manager.upload_rect(
                                &self.gfx.queue,
                                &self.gfx.master_texture,
                                rect,
                            );
                        }
                    }
                }
                MainCommmand::SetImg(s, im, tx) => {
                    #[cfg(feature = "headed")]
                    {
                        // Overwriting an existing slot only touches that slot, so
                        // only it needs uploading; a new texture may have moved
                        // things in the atlas, so that uploads the lot.
                        let existed = self.tex_manager.get_tex_or_not(&s).is_some();
                        // The app redrawing a texture from code: its image file no
                        // longer describes it, so it isn't saveable any more. An
                        // overlay painting it is the edit that saving is for.
                        if !self.bundle_manager.is_overlay(id) {
                            self.tex_manager.sources.remove(&s);
                        }
                        self.tex_manager.overwrite_texture(
                            &s,
                            im,
                            &mut self.world,
                            id,
                            &mut self.loggy,
                        );
                        if !existed
                            || !self.tex_manager.refinalize_tex(
                                &self.gfx.queue,
                                &self.gfx.master_texture,
                                &s,
                            )
                        {
                            self.tex_manager
                                .refinalize(&self.gfx.queue, &self.gfx.master_texture);
                        }
                    }
                    // Ack unconditionally: `tex()` blocks on this reply (see
                    // src/command.rs), and without it every non-headed backend
                    // (render-tui included) hung this native forever — dropping
                    // `tx` at the end of a headed-only block closed the channel,
                    // which the Lua side then saw as "receiving on a closed
                    // channel" rather than a hang, but the effect is the same:
                    // no non-headed backend could ever call tex(). There's no
                    // GPU to upload to without "headed", so this is a no-op ack.
                    #[cfg(not(feature = "headed"))]
                    let _ = im;
                    let _ = tx.send(()); // fire-and-forget now (see the `tex` native)
                }
                MainCommmand::Anim(name, items, speed) => {
                    #[cfg(feature = "headed")]
                    {
                        let frames = items
                            .iter()
                            .map(|i| self.tex_manager.get_tex(i))
                            .collect_vec();
                        if frames.len() == 0 {
                            self.loggy.log(
                                log::LogType::TextureError,
                                &format!("Animation {} has no frames, not storing", name),
                            );
                        } else {
                            self.tex_manager.animations.insert(
                                name,
                                crate::texture::Anim {
                                    frames,
                                    speed,
                                    once: false,
                                },
                            );
                        }
                    }
                }
                MainCommmand::Model(model) => {
                    let model = *model;
                    // Nobody waits on this ack any more (see the `mod` native);
                    // a dropped receiver is the normal case, not an error.
                    let _ = model.sender.send(0);
                    self.apply_model(
                        id,
                        &model.asset,
                        model.textures,
                        model.vecs,
                        model.norms,
                        model.inds,
                        model.uvs,
                        model.style,
                    );
                }
                MainCommmand::ListModel(s, bundles, tx) => {
                    let list = self.model_manager.search_model(&s, bundles);
                    self.log_check(tx.send(list));
                }
                MainCommmand::Make(m, tx) => {
                    if m.len() == 7 {
                        self.apply_make(id, &m);
                        let _ = tx.send(0); // unread ack (see the `mod` native)
                    }
                }
                MainCommmand::Spawn(lent) => {
                    // Native/headless: the in-process VM sends the shared wrapper.
                    // On wasm the VM is in a worker and spawns arrive as
                    // VmToHost::Spawn(LuaEnt) applied elsewhere, so this
                    // wrapper-based path is native-only.
                    #[cfg(not(target_arch = "wasm32"))]
                    self.ent_manager.create_from_lua(
                        #[cfg(feature = "headed")]
                        &self.tex_manager,
                        #[cfg(feature = "headed")]
                        &self.model_manager,
                        id,
                        lent,
                    );
                    #[cfg(target_arch = "wasm32")]
                    let _ = lent;
                }
                MainCommmand::Globals(table) => self.apply_globals(id, &table),
                MainCommmand::GetGlobal(tx) => {
                    #[cfg(feature = "headed")]
                    let resolution = self.global.gui_params.resolution;
                    #[cfg(not(feature = "headed"))]
                    let resolution = (256, 256);
                    #[cfg(feature = "headed")]
                    let t = GlobalMap::new(OS, 60., resolution)
                        .with_screen(
                            (self.gfx.size.width, self.gfx.size.height),
                            (self.gui.size[0], self.gui.size[1]),
                        )
                        .with_gui_scale(self.gui_scale()[0], self.gfx.cell())
                        .with_inset(self.global.safe_inset)
                        .with_display(self.gfx.scale as f32, self.form());
                    #[cfg(not(feature = "headed"))]
                    let t = GlobalMap::new(OS, 60., resolution);
                    self.log_check(tx.send(t));
                }
                MainCommmand::AsyncError(e) => {
                    let s = format!("!!{}", e);
                    self.log(log::LogType::LuaError, &s);
                }
                #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
                MainCommmand::MicRecord(id, secs, tx) => {
                    // cpal streams aren't Send, so the input stream is built and
                    // owned here on the main thread. One capture at a time.
                    let busy = self.mic_stream.is_some();
                    let reply = match id {
                        // Query only — must never open the microphone.
                        None => busy,
                        Some(_) if busy => false,
                        Some(id) => {
                            self.mic_done
                                .store(false, std::sync::atomic::Ordering::Release);
                            match crate::sound::record_mic(
                                id,
                                secs,
                                self.singer.clone(),
                                self.mic_done.clone(),
                            ) {
                                Ok(stream) => {
                                    self.mic_stream = Some(stream);
                                    true
                                }
                                Err(e) => {
                                    self.log(LogType::ConfigError, &format!("!!mic: {}", e));
                                    false
                                }
                            }
                        }
                    };
                    self.log_check(tx.send(reply));
                }
                #[cfg(not(all(feature = "audio", not(target_arch = "wasm32"))))]
                MainCommmand::MicRecord(_, _, tx) => {
                    self.log_check(tx.send(false));
                }
                #[cfg(all(feature = "audio", not(target_arch = "wasm32")))]
                MainCommmand::MicLive(ch, tx) => {
                    // Like `mic`, the input stream lives here on the main thread
                    // (cpal streams aren't Send). One stays open while any
                    // channel hears it; moving channels reuses it.
                    let live = match ch {
                        Some(ch) => {
                            if self.mic_live.is_none() {
                                match crate::sound::open_live_mic() {
                                    Ok(stream) => self.mic_live = Some(stream),
                                    Err(e) => self.log(LogType::ConfigError, &format!("!!hear: {}", e)),
                                }
                            }
                            let on = self.mic_live.is_some();
                            if on {
                                let _ = self.singer.send(crate::sound::SoundCommand::Hear(Some(ch)));
                            }
                            on
                        }
                        None => {
                            let _ = self.singer.send(crate::sound::SoundCommand::Hear(None));
                            self.mic_live = None;
                            false
                        }
                    };
                    self.log_check(tx.send(live));
                }
                #[cfg(not(all(feature = "audio", not(target_arch = "wasm32"))))]
                MainCommmand::MicLive(_, tx) => {
                    self.log_check(tx.send(false));
                }
                MainCommmand::Read(path, tx) => {
                    println!("read {}", path);
                    let pak = match self.cart_files_dir() {
                        Some(dir) => {
                            match crate::file_util::get_file_string_scrubbed(&dir, &path) {
                                Ok(s) => Some(s),
                                Err(e) => {
                                    self.log(LogType::IoError, &format!("!!{}", e));
                                    None
                                }
                            }
                        }
                        None => {
                            self.log(LogType::IoError, &format!("!! No relative path access"));
                            None
                        }
                    };
                    let res = tx.send(pak);
                    self.log_check(res);
                }
                MainCommmand::GlbWrite(job, tx) => {
                    let (file, mut mesh, textures) = *job;
                    // Embed the named textures by cutting them back out of the
                    // atlas — the same pixels the model shows in the engine. An
                    // unknown name exports untextured (or, baked, white) rather
                    // than failing the whole write.
                    let cut = |t: &String| {
                        self.tex_manager
                            .get_tex_or_not(t)
                            .map(|_| self.tex_manager.get_img(t).2)
                    };
                    let image = if mesh.tex.is_empty() {
                        textures.first().and_then(cut)
                    } else {
                        let images: Vec<_> = textures.iter().map(cut).collect();
                        Some(mesh.bake(&images))
                    };
                    let bytes = if file.to_ascii_lowercase().ends_with(".gltf") {
                        crate::gltf_io::to_gltf(&mesh, image.as_ref()).map(|s| s.into_bytes())
                    } else {
                        crate::gltf_io::to_glb(&mesh, image.as_ref())
                    };
                    let res = match (bytes, self.cart_files_dir()) {
                        (Ok(b), Some(dir)) => {
                            match crate::file_util::write_file_bytes_scrubbed(&dir, &file, &b) {
                                Ok(()) => true,
                                Err(e) => {
                                    self.log(LogType::IoError, &format!("!!{}", e));
                                    false
                                }
                            }
                        }
                        (Err(e), _) => {
                            self.log(LogType::IoError, &format!("!!{}", e));
                            false
                        }
                        (_, None) => {
                            self.log(LogType::IoError, "!! No relative path access");
                            false
                        }
                    };
                    self.log_check(tx.send(res));
                }
                MainCommmand::GlbRead(file, tx) => {
                    let mesh = match self.cart_files_dir() {
                        Some(dir) => crate::file_util::get_file_buffer_scrubbed(&dir, &file)
                            .map_err(|e| e.to_string())
                            .and_then(|b| crate::gltf_io::read(&b)),
                        None => Err("No relative path access".to_string()),
                    };
                    let out = match mesh {
                        Ok(m) => Some(m),
                        Err(e) => {
                            self.log(LogType::IoError, &format!("!!{}", e));
                            None
                        }
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::Write(file, contents, tx) => {
                    let res = match self.cart_files_dir() {
                        Some(dir) => {
                            if let Err(e) =
                                crate::file_util::write_file_string_scrubbed(&dir, &file, &contents)
                            {
                                self.log(LogType::IoError, &format!("!!{}", e));
                                false
                            } else {
                                true
                            }
                        }
                        None => {
                            self.log(LogType::IoError, &format!("!! No relative path access"));
                            false
                        }
                    };
                    self.log_check(tx.send(res));
                }
                MainCommmand::WriteBytes(file, contents, tx) => {
                    let res = match self.cart_files_dir() {
                        Some(dir) => {
                            match crate::file_util::write_file_bytes_scrubbed(&dir, &file, &contents)
                            {
                                Ok(()) => true,
                                Err(e) => {
                                    self.log(LogType::IoError, &format!("!!{}", e));
                                    false
                                }
                            }
                        }
                        None => {
                            self.log(LogType::IoError, &format!("!! No relative path access"));
                            false
                        }
                    };
                    self.log_check(tx.send(res));
                }
                // The `app.*` family: an overlay reaching into the app beneath it.
                //
                // Every arm resolves the target through `overlay_edit_target`, which
                // returns nothing unless the sender is an engine-marked overlay. The
                // natives don't exist in a game's VM to begin with, but this is the
                // door to another app's files, so the main thread checks the caller
                // itself rather than trusting that the door was never installed.
                MainCommmand::AppRead(path, tx) => {
                    let out = match self.overlay_dir(id) {
                        Some(dir) => {
                            match crate::file_util::get_file_string_scrubbed(&dir, &path) {
                                Ok(s) => Some(s),
                                Err(e) => {
                                    self.log(LogType::IoError, &format!("!!{}", e));
                                    None
                                }
                            }
                        }
                        None => {
                            self.log(LogType::IoError, "!!app.read: not an overlay");
                            None
                        }
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppWrite(file, contents, tx) => {
                    let res = match self.overlay_dir(id) {
                        Some(dir) => match crate::file_util::write_file_string_scrubbed(
                            &dir, &file, &contents,
                        ) {
                            Ok(()) => true,
                            Err(e) => {
                                self.log(LogType::IoError, &format!("!!{}", e));
                                false
                            }
                        },
                        None => {
                            self.log(LogType::IoError, "!!app.write: not an overlay");
                            false
                        }
                    };
                    self.log_check(tx.send(res));
                }
                MainCommmand::AppList(tx) => {
                    let out = match self.overlay_dir(id) {
                        Some(dir) => match crate::file_util::list_files_scrubbed(&dir) {
                            Ok(v) => v,
                            Err(e) => {
                                self.log(LogType::IoError, &format!("!!{}", e));
                                vec![]
                            }
                        },
                        None => {
                            self.log(LogType::IoError, "!!app.list: not an overlay");
                            vec![]
                        }
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppReload(tx) => {
                    let res = match self.overlay_edit_target(id) {
                        Some((target, _)) => {
                            // the app sets its own tiles again; nothing to restore
                            self.world.hidden.retain(|h| h.0 != target);
                            crate::command::reload(self, target);
                            true
                        }
                        None => {
                            self.log(LogType::IoError, "!!app.reload: not an overlay");
                            false
                        }
                    };
                    self.log_check(tx.send(res));
                }
                // The scene half of `app.*`. Same gate as the file arms: only an
                // engine-marked overlay with a real app under it gets an answer.
                MainCommmand::AppPng(texture, file, tx) => {
                    let res = self
                        .overlay_files(id)
                        .and_then(|(_, dir)| self.texture_png(&texture, &dir, &file));
                    if let Err(e) = &res {
                        self.log(LogType::IoError, &format!("!!app.png: {}", e));
                    }
                    self.log_check(tx.send(res.is_ok()));
                }
                MainCommmand::IoPng(texture, file, tx) => {
                    let res = self
                        .cart_files_dir()
                        .ok_or_else(|| "no relative path access".to_string())
                        .and_then(|dir| self.texture_png(&texture, &dir, &file));
                    if let Err(e) = &res {
                        self.log(LogType::IoError, &format!("!!io.png: {}", e));
                    }
                    self.log_check(tx.send(res.is_ok()));
                }
                MainCommmand::AppBytes(file, bytes, tx) => {
                    let res = self.overlay_files(id).and_then(|(_, dir)| {
                        crate::file_util::write_file_bytes_scrubbed(&dir, &file, &bytes)
                            .map_err(|e| e.to_string())
                    });
                    if let Err(e) = &res {
                        self.log(LogType::IoError, &format!("!!app.chnk: {}", e));
                    }
                    self.log_check(tx.send(res.is_ok()));
                }
                MainCommmand::AppWorld(tx) => {
                    // not `overlay_edit_target`: a packed app has no folder,
                    // but its tiles can still be read and edited live
                    let out = match self.bundle_manager.is_overlay(id) {
                        true => self
                            .bundle_manager
                            .edit_target()
                            .and_then(|target| self.world.senders.get(&target).cloned()),
                        false => None,
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::Snap(file, into_app, tx) => {
                    let dir = if into_app {
                        self.overlay_files(id).ok().map(|(_, d)| d)
                    } else {
                        self.cart_files_dir()
                    };
                    let ok = match dir {
                        // a path that would climb out fails here, before the frame
                        Some(dir) if crate::file_util::scrub_path(&dir, &file).is_ok() => {
                            self.snap_next = Some((dir, file));
                            true
                        }
                        _ => {
                            self.log(LogType::IoError, "!!snap: nowhere to write it");
                            false
                        }
                    };
                    self.log_check(tx.send(ok));
                }
                MainCommmand::AppHide(req, on, tx) => {
                    let res = self.app_hide(id, &req, on);
                    self.log_check(tx.send(res));
                }
                MainCommmand::AppMesh(req, tx) => {
                    let out = self.app_mesh(id, req);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppPick(own, at, tx) => {
                    // an app only ever picks its own scene (`hit.pick`)
                    let own = own || !self.bundle_manager.is_overlay(id);
                    let out = self.app_pick(id, own, at);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppPause(on) => {
                    // Not `overlay_edit_target`: that wants the app's directory,
                    // and an app loaded from a payload has none but can still pause.
                    self.bundle_manager.hold_pause(id, on);
                }
                MainCommmand::AppDrive(on) => {
                    if self.bundle_manager.is_overlay(id) {
                        if on {
                            self.take_view(id);
                        } else {
                            self.release_view(id);
                        }
                    }
                }
                MainCommmand::AppCam(tx) => {
                    let out = match self.bundle_manager.is_overlay(id) {
                        true => self.app_view(),
                        false => None,
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppColors(name, tx) => {
                    #[cfg(feature = "headed")]
                    let out = match self.bundle_manager.is_overlay(id) {
                        true => crate::pick::texture_colors(self, &name, 16),
                        false => vec![],
                    };
                    #[cfg(not(feature = "headed"))]
                    let out = {
                        let _ = name;
                        vec![]
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppProject(p, tx) => {
                    #[cfg(feature = "headed")]
                    let out = match self.bundle_manager.is_overlay(id) {
                        true => crate::pick::project(self, glam::Vec3::from_array(p))
                            .map(|(x, y, d)| [x, y, d]),
                        false => None,
                    };
                    #[cfg(not(feature = "headed"))]
                    let out = {
                        let _ = p;
                        None
                    };
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppClose => {
                    crate::command::close_overlay(self, id);
                    self.leave_step(catcher);
                }
                MainCommmand::AppStay => {
                    if self.bundle_manager.is_overlay(id) {
                        self.leaving = None;
                    }
                }
                MainCommmand::AppDoze => self.sleep_overlay(id),
                MainCommmand::AppTool(name, asset, tx) => {
                    let out = crate::command::open_tool(self, id, &name, asset);
                    self.log_check(tx.send(out));
                }
                MainCommmand::DozeAnswer(ok) => self.doze_answer(id, ok),
                #[cfg(feature = "testing")]
                MainCommmand::Mained => {
                    if let Some(b) = self.bundle_manager.bundles.get_mut(&id) {
                        b.mained = true;
                    }
                }
                MainCommmand::CloseAnswer(ok) => {
                    self.leave_answer(id, ok);
                    self.leave_step(catcher);
                }
                MainCommmand::AppSwap(file, contents, tx) => {
                    let out = self.app_swap(id, &file, &contents);
                    #[cfg(target_arch = "wasm32")]
                    if out.kind == "wait" {
                        if let Some((key, contents)) = self.web_swap_key.take() {
                            self.web_swap_wait = Some((key, contents, tx));
                        }
                        return;
                    }
                    if out.kind == "err" {
                        self.log(LogType::IoError, &format!("!!app.swap: {}", out.msg));
                    }
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppNames(tx) => {
                    let out = self.app_names(id);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppEnts(tx) => {
                    let out = self.app_ents(id);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppPut(ent, at, tx) => {
                    let out = self.app_put(id, ent, at);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppSource(name, tx) => {
                    let out = self.overlay_files(id).and_then(|(target, dir)| {
                        self.tex_manager
                            .saveable_source(&name, target, &dir)
                            .map(|src| relative_to(&src.path, &dir))
                    });
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppSave(name, tx) => {
                    // Only ever the edited app's own files: saveable_source checks
                    // the texture was loaded by that app, from inside its folder.
                    let out = self.overlay_files(id).and_then(|(target, dir)| {
                        self.tex_manager
                            .save_to_source(&name, target, &dir)
                            .map(|path| relative_to(&path, &dir))
                    });
                    match &out {
                        // the overlay reports success itself; only failures pop up
                        Ok(p) => self
                            .loggy
                            .log(LogType::Config, &format!("saved {} to {}", name, p)),
                        Err(e) => self.log(
                            LogType::ConfigError,
                            &format!("couldn't save {}: {}", name, e),
                        ),
                    }
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppInfo(tx) => {
                    let out = self.overlay_edit_target(id).map(|(_, dir)| {
                        crate::command::AppInfoOut {
                            packed: crate::root::app_folder(&dir).is_none(),
                            dir,
                        }
                    });
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppTexInfo(name, tx) => {
                    let out = self.app_texinfo(id, &name);
                    self.log_check(tx.send(out));
                }
                MainCommmand::AppNewTex(req, tx) => {
                    let out = self.app_newtex(id, *req);
                    if let Err(e) = &out {
                        self.loggy
                            .log(LogType::Config, &format!("new image: {}", e));
                    }
                    self.log_check(tx.send(out));
                }
                MainCommmand::BundleDropped(b) => {
                    self.completed_bundles.remove(&id);
                    self.bundle_manager.reclaim_resources(b);
                }
                MainCommmand::Subload(file, is_overlay) => {
                    if let Err(e) = crate::command::load_app(
                        self,
                        Some(file.as_str()),
                        None,
                        None,
                        Some((id, is_overlay)),
                    ) {
                        self.log(LogType::LuaError, &format!("!!{}", e))
                    };
                }
                MainCommmand::Reload() => crate::command::reload(self, id),

                MainCommmand::WorldSync(chunks, dropped) => {
                    self.world.process_sync(
                        #[cfg(feature = "headed")]
                        &self.gfx.device,
                        id,
                        chunks,
                        dropped,
                        &self.model_manager,
                    );
                }
                MainCommmand::Tileset(def) => {
                    self.world.define_tileset(
                        #[cfg(feature = "headed")]
                        &self.gfx.device,
                        id,
                        def,
                        &self.model_manager,
                    );
                }
                MainCommmand::Stats() => {
                    self.world.stats();
                }
                MainCommmand::Quit(u) => {
                    if u > 0 {
                        if self.may_leave(crate::command::Leave::Next) {
                            self.load_next(catcher);
                        }
                    } else {
                        self.global.state_changes.push(StateChange::Quit);
                    }
                    self.global.is_state_changed = true;
                }
                MainCommmand::InitBack(refs) => {
                    let (main_ref, sky_ref) = *refs;
                    self.bundle_manager.set_img_refs(id, main_ref, sky_ref);
                }
                MainCommmand::LoopComplete(mutations) => {
                    if mutations.gui {
                        #[cfg(feature = "headed")]
                        self.gui.mark_bundle_dirty(id, false);
                    }
                    if mutations.sky {
                        #[cfg(feature = "headed")]
                        self.gui.mark_bundle_dirty(id, true);
                    }
                    self.completed_bundles.insert(id, true);
                    loop_complete = true;
                }
                // The clipboard is the host's: `chor` grants it (`App::grant`).
                MainCommmand::Copy(s) => {
                    self.requests.push(crate::host::Request::Clipboard(s));
                }
                // So is the file dialog; what's chosen comes back as a drop.
                MainCommmand::Open => {
                    self.requests.push(crate::host::Request::Open);
                }
                MainCommmand::Stow(slot, data) => self.keep_save(slot, data),
                MainCommmand::HostSend(s) => {
                    crate::host::push_capped(&mut self.host.outbox, s);
                }
                MainCommmand::HostCall(k, v) => {
                    crate::host::push_capped(&mut self.host.calls_out, (k, v));
                }
                MainCommmand::LuaClose() => {
                    // println!("close lua channel {}",id);
                    // self.bundle_manager.close_lua_channel(id);
                }
                MainCommmand::Load(_) => todo!(),
                MainCommmand::Null() => todo!(),
            }
        });

        // tiles set before their texture reached the world (`tile` right
        // after `tex`) are meshed again now that it has
        self.world.refresh_stale(
            #[cfg(feature = "headed")]
            &self.gfx.device,
            &self.model_manager,
        );

        #[cfg(feature = "headed")]
        let instance_buffers = if loop_complete {
            Some(self.ent_manager.check_ents(
                &self.gfx.device,
                &self.gfx.queue,
                &self.tex_manager,
                &self.model_manager,
                self.global.iteration,
                &self.gfx.palette_layout,
            ))
        } else {
            None
        };
        #[cfg(not(feature = "headed"))]
        let instance_buffers = {
            if loop_complete {
                self.ent_manager.check_ents(self.global.iteration);
            }
            None
        };

        self.global.iteration += 1;
        publish_clock(&self.model_manager.rig);
        instance_buffers
    }
}

lazy_static::lazy_static! {
    static ref BOOT: Instant = Instant::now();
}

/// Advance this instance's animation clock (see `skeleton::Rig::clock`) once
/// a frame. The epoch, `BOOT`, is shared by every instance in the process.
fn publish_clock(rig: &crate::skeleton::Rig) {
    rig.set_clock(BOOT.elapsed().as_secs_f64());
}

/// `path` shown relative to an app's folder (`assets/wall.png`), for messages.
fn relative_to(path: &str, dir: &str) -> String {
    // a file NEW hasn't written yet can't be canonicalized; its folder is
    let p = std::fs::canonicalize(path).or_else(|_| {
        let p = std::path::Path::new(path);
        let parent = p.parent().ok_or(std::io::ErrorKind::NotFound)?;
        std::fs::canonicalize(parent).map(|d| d.join(p.file_name().unwrap_or_default()))
    });
    let (Ok(p), Ok(d)) = (p, std::fs::canonicalize(dir)) else {
        return path.to_string();
    };
    p.strip_prefix(&d)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| path.to_string())
}

pub fn error_window(e: Box<dyn std::error::Error>) {
    // #[cfg(target_os = "windows")]
    // {
    //     use std::ptr::null_mut as NULL;
    //     use winapi::um::winuser;
    //     let st = format!("{}\0", e.to_string());
    //     let l_msg: Vec<u16> = st.encode_utf16().collect();
    //     // let l_msg: Vec<u16> = "Wassa wassa wassup\0".encode_utf16().collect();
    //     let l_title: Vec<u16> = "Petrichor64 Error\0".encode_utf16().collect();

    //     unsafe {
    //         winuser::MessageBoxW(
    //             NULL(),
    //             l_msg.as_ptr(),
    //             l_title.as_ptr(),
    //             winuser::MB_OK | winuser::MB_ICONINFORMATION,
    //         );
    //     }
    // }
    // Always on the terminal too: the dialog needs a desktop to appear on, and
    // when it can't show, the error was otherwise lost without a trace.
    #[cfg(desktop)]
    {
        eprintln!("Petrichor64 Error: {}", e);
        if let Err(de) = native_dialog::DialogBuilder::message()
            .set_level(native_dialog::MessageLevel::Error)
            .set_title("Petrichor64 Error")
            .set_text(&e.to_string())
            .confirm()
            .show()
        {
            eprintln!("(couldn't show the error dialog: {})", de);
        }
    }
    // No native dialog on the web; surface the error to the JS console instead.
    #[cfg(target_arch = "wasm32")]
    web_sys::console::error_1(&format!("Petrichor64 Error: {}", e).into());
    // Phones have no modal-dialog crate we can call from here (and no console the
    // user can see). Log it: on Android this lands in `adb logcat`, which is where
    // you'd be looking anyway.
    #[cfg(all(not(desktop), not(target_arch = "wasm32")))]
    ::log::error!("Petrichor64 Error: {}", e);
}
