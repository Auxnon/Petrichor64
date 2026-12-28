//! wasm web-worker entry points (WASM.md §4c).
//!
//! A worker is a separate wasm instance with its own memory and thread, so the
//! silt VM lives entirely here — it never crosses a thread boundary, which is
//! why `!Send`/gc-arena is a non-issue. The main thread drives us with
//! `HostToVm` messages over `postMessage`; we reply with `VmToHost`s.
//!
//! The Lua natives send `MainCommmand` exactly as they do on native, through a
//! `Pitcher` that turns each into what it is here (`ask::cross`); after each
//! dispatched message we drain those into the `VmToHost`s posted back.
#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{channel, sync_channel, Receiver};

use image::RgbaImage;
use parking_lot::Mutex;
use silt_lua::{userdata::WeakWrapper, Compiler, Lua};
use wasm_bindgen::prelude::*;

use crate::ask::Outgoing;
use crate::command::init_lua_sys;
use crate::error::P64Error;
use crate::gui::{Gui, GuiMorsel};
use crate::log::{LogType, Loggy};
use crate::lua_define::{handle_lua_talk, LuaContext, LuaResponse, LuaTalk};
use crate::lua_ent::LuaEnt;
use crate::lua_img::LuaImg;
use crate::pad::Pad;
use crate::pool::{LocalPool, SharedPool};
use crate::types::Script;
use crate::worker_protocol::{control_state_from_wire, ChunkWire, EntXform, HostToVm, VmToHost};
use crate::world::{TileChanges, WorldSender};

/// Everything the worker's VM needs, held for its lifetime. Non-`'gc` state
/// (`ctx`, `shared`, the channels) lives here; the `'gc` VM state lives in the
/// arena root (`lua`) and is reached by re-`enter`ing per message.
struct WorkerVm {
    lua: Lua,
    ctx: LuaContext,
    shared: SharedPool,
    /// VM→host commands and the entities they spawned; drained per msg, and
    /// by an ask before it goes (so main has seen everything sent before it).
    outbox: Rc<RefCell<Outbox>>,
    /// Log lines from the VM; drained to the console per msg.
    loggy_rx: Receiver<(LogType, String)>,
    /// The bundle's tiles, which the natives write and read in place; what
    /// changed goes to main as whole chunks after each message.
    world: WorldSender,
    /// Sound commands from the VM's note/instr/smpl calls. No AudioContext in a
    /// worker, so these are drained + forwarded to the main thread's cpal stream.
    #[cfg(feature = "audio")]
    audio_rx: Receiver<crate::sound::SoundCommand>,
    /// Last transform streamed per entity id, so we only send the ones that
    /// actually changed (dirty-only streaming). A static entity costs nothing
    /// after its first frame; main keeps the last value it received.
    last_xforms: std::collections::HashMap<u64, EntXform>,
    /// Same, for skeletal animation state.
    last_skels: std::collections::HashMap<u64, Option<crate::skeleton::SkelState>>,
    /// Same, for what an entity looks like (`EntLook`).
    last_looks: std::collections::HashMap<u64, EntLook>,
    /// What the cart may reach, from `HostToVm::Init`.
    policy: crate::host::Policy,
    /// Host → cart messages (`HostToVm::Host`) waiting for `host.recv()`.
    host_inbox: crate::host::HostInbox,
}

/// The non-transform state main's render mirror needs: everything `EntUpdate`
/// doesn't carry that changes what is drawn. A change sends the whole entity
/// (`VmToHost::EntProps`); it's rare (a TV channel, a cat falling asleep).
#[derive(PartialEq)]
struct EntLook {
    asset: String,
    tex: String,
    anim: bool,
    flipped: bool,
    parent: Option<u64>,
    bone: String,
    wear: bool,
    zyx: bool,
    size: [f64; 3],
    offset: [f64; 3],
    tint: [f64; 4],
    unlit: bool,
    dither: f64,
    headlamp: f64,
    door: f64,
    crisp: f64,
}

impl EntLook {
    fn of(l: &LuaEnt) -> Self {
        EntLook {
            asset: l.get_asset(),
            tex: l.get_tex().clone(),
            anim: l.is_anim(),
            flipped: l.flipped,
            parent: l.parent,
            bone: l.bone.clone(),
            wear: l.wear,
            zyx: l.zyx,
            size: l.size,
            offset: l.offset,
            tint: l.tint,
            unlit: l.unlit,
            dither: l.dither,
            headlamp: l.headlamp,
            door: l.door,
            crisp: l.crisp,
        }
    }
}

/// The VM's commands on their way to main.
struct Outbox {
    /// VM→host commands land here (the natives' pitcher target).
    catcher: Receiver<(u8, Outgoing)>,
    /// Live handles to spawned entities (Weak refs into the VM's userdata). Read
    /// each frame to stream transforms to the main thread; dropped entries are
    /// reaped when their upgrade fails.
    entities: Vec<silt_lua::userdata::UserDataWrapper>,
    /// Finished loops, whose rasters `dispatch` ships at its end.
    loops: Vec<crate::bundle::BundleMutations>,
}

impl Outbox {
    /// What the VM has sent, as messages for main, into `out`. A finished
    /// loop is kept in `loops` for `dispatch`, which reads its rasters.
    fn drain(&mut self, out: &mut Vec<VmToHost>) {
        while let Ok((bundle, sent)) = self.catcher.try_recv() {
            match sent {
                Outgoing::Msg(m) => out.push(m),
                Outgoing::Tell(tell) => out.push(VmToHost::Tell(bundle, tell)),
                // Keep the entity's handle so we can stream its transform each
                // frame, and forward it as it is now.
                Outgoing::Spawn(wrapper) => {
                    if let Ok(lent) = wrapper.downcast_ref::<LuaEnt, _, _>(|l| Ok(l.clone())) {
                        out.push(VmToHost::Spawn(lent));
                    }
                    self.entities.push(wrapper);
                }
                Outgoing::Loop(m) => self.loops.push(m),
            }
        }
    }
}

thread_local! {
    /// The page's reply buffer for asks (`ask.rs`, `worker_ask_buffer`).
    static ASK_BUF: RefCell<Option<js_sys::SharedArrayBuffer>> = RefCell::new(None);
}

/// The page's buffer main answers asks in. Only the wasm-ultra build on a
/// cross-origin isolated page has one; without it every ask reads nil, as natives that wait on main
/// always did on the web.
#[wasm_bindgen]
pub fn worker_ask_buffer(buf: js_sys::SharedArrayBuffer) {
    ASK_BUF.with(|b| *b.borrow_mut() = Some(buf));
}

/// Send what the VM sent so far and then `ask`, and wait for main's answer.
fn ask_main(outbox: &Rc<RefCell<Outbox>>, id: u8, ask: crate::ask::Ask) -> Option<Vec<u8>> {
    let buf = ASK_BUF.with(|b| b.borrow().clone())?;
    let mut msgs = Vec::new();
    outbox.try_borrow_mut().ok()?.drain(&mut msgs);
    msgs.push(VmToHost::Ask(id, ask));
    let head = js_sys::Int32Array::new_with_byte_offset_and_length(&buf, 0, 2);
    js_sys::Atomics::store(&head, 0, 0).ok()?;
    let env = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&env, &"kind".into(), &"vm-batch".into());
    let _ = js_sys::Reflect::set(&env, &"msgs".into(), &serde_wasm_bindgen::to_value(&msgs).ok()?);
    let global = js_sys::global();
    let post: js_sys::Function = js_sys::Reflect::get(&global, &"postMessage".into())
        .ok()?
        .dyn_into()
        .ok()?;
    post.call1(&global, &env).ok()?;
    // Main answers after its next tick; a page in the background ticks
    // slowly or not at all, so the wait is long, but not forever.
    let waited = js_sys::Atomics::wait_with_timeout(&head, 0, 0, 60_000.0).ok()?;
    if waited == "timed-out" || js_sys::Atomics::load(&head, 0).ok()? != 1 {
        web_sys::console::error_1(&"[petrichor worker] main never answered an ask".into());
        return None;
    }
    let len = js_sys::Atomics::load(&head, 1).ok()?;
    (len >= 0).then(|| {
        js_sys::Uint8Array::new_with_byte_offset_and_length(&buf, 8, len as u32).to_vec()
    })
}

thread_local! {
    static WORKER_VM: RefCell<Option<WorkerVm>> = RefCell::new(None);
    /// The worker's skeletons and clock, mirrored from the main thread's
    /// (`HostToVm::Skeletons`, `HostToVm::Loop`). The worker is its own wasm
    /// module serving one instance, so one per worker is per instance.
    static WORKER_RIG: std::sync::Arc<crate::skeleton::Rig> = crate::skeleton::Rig::new();
}

/// Called once when the worker's wasm module finishes initialising.
#[wasm_bindgen]
pub fn worker_init() {
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(::log::Level::Info);
    web_sys::console::log_1(&"[petrichor worker] wasm initialised".into());
}

/// Handle one message from the main thread. `msg` is a structured-clone of a
/// `HostToVm`; returns a JS array of `VmToHost` (may be empty). The main thread
/// posts each element onward.
#[wasm_bindgen]
pub fn worker_receive(msg: JsValue) -> JsValue {
    let parsed: HostToVm = match serde_wasm_bindgen::from_value(msg) {
        Ok(v) => v,
        Err(e) => {
            web_sys::console::error_1(
                &format!("[petrichor worker] undecodable message: {:?}", e).into(),
            );
            return empty_envelope();
        }
    };

    let (out, ent_bytes): (Vec<VmToHost>, Vec<u8>) = WORKER_VM.with(|cell| {
        let mut slot = cell.borrow_mut();
        match parsed {
            HostToVm::Init {
                bundle_id,
                width,
                height,
                policy,
                privileged,
            } => {
                crate::command::reset_vm_presets();
                match build_worker_vm(bundle_id, width, height, policy, privileged) {
                    Ok(vm) => {
                        *slot = Some(vm);
                        web_sys::console::log_1(
                            &format!("[petrichor worker] VM built (bundle {})", bundle_id).into(),
                        );
                        (vec![], Vec::new())
                    }
                    Err(e) => {
                        web_sys::console::error_1(
                            &format!("[petrichor worker] VM build failed: {}", e).into(),
                        );
                        (vec![], Vec::new())
                    }
                }
            }
            other => match slot.as_mut() {
                Some(worker) => dispatch(worker, other),
                None => {
                    web_sys::console::error_1(
                        &"[petrichor worker] message before Init — VM not built".into(),
                    );
                    (vec![], Vec::new())
                }
            },
        }
    });

    // Sound commands leave in their own field, already in the worklet's MessagePack
    // wire format. They have a private lane to the audio thread (see web/worker.js
    // and `WebOut::open_command_lane`) so a note doesn't wait for the main thread to
    // receive it, apply it on one frame and forward it on the next — up to two
    // frames of latency in front of a synth that renders in 2.7ms blocks. Encoded
    // here rather than in JS because the format is the synth crate's, and because
    // these can carry PCM: as a serde-wasm-bindgen array that would be one boxed
    // JS number per sample.
    #[cfg(feature = "audio")]
    let (out, sounds) = {
        let sounds = js_sys::Array::new();
        let mut rest = Vec::with_capacity(out.len());
        for m in out {
            match m {
                VmToHost::Sound(cmd) => {
                    if let Some(bytes) = crate::sound::encode_command(&cmd) {
                        sounds.push(&js_sys::Uint8Array::from(bytes.as_slice()).into());
                    }
                }
                other => rest.push(other),
            }
        }
        (rest, sounds)
    };

    // Envelope: `{ msgs, ents?, sounds? }`. Structured messages go via serde; the
    // per-frame entity buffer rides as a Uint8Array the JS glue transfers
    // zero-copy (no SharedArrayBuffer / isolation headers required).
    let obj = js_sys::Object::new();
    let msgs = serde_wasm_bindgen::to_value(&out).unwrap_or_else(|e| {
        web_sys::console::error_1(&format!("[petrichor worker] encode failed: {e}").into());
        js_sys::Array::new().into()
    });
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("msgs"), &msgs);
    #[cfg(feature = "audio")]
    if sounds.length() > 0 {
        let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("sounds"), &sounds);
    }
    if !ent_bytes.is_empty() {
        let arr = js_sys::Uint8Array::from(ent_bytes.as_slice());
        let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("ents"), &arr);
    }
    obj.into()
}

/// An envelope with no messages and no entity buffer — the shape main expects
/// even on the error/no-op paths.
fn empty_envelope() -> JsValue {
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &obj,
        &JsValue::from_str("msgs"),
        &js_sys::Array::new().into(),
    );
    obj.into()
}

/// Translate one non-Init `HostToVm` into a `LuaTalk`, dispatch it through the
/// shared handler, then drain the local channels. Returns the structured
/// `VmToHost` messages plus the packed per-frame entity buffer (transferred
/// zero-copy by the caller).
fn dispatch(worker: &mut WorkerVm, msg: HostToVm) -> (Vec<VmToHost>, Vec<u8>) {
    // Split the borrow so `lua.enter` (which needs &mut lua) can coexist with
    // the closure's &mut ctx / &shared.
    let WorkerVm {
        lua,
        ctx,
        shared,
        outbox,
        loggy_rx,
        world,
        #[cfg(feature = "audio")]
        audio_rx,
        last_xforms,
        last_skels,
        last_looks,
        policy,
        host_inbox,
    } = worker;

    // Kept alive through the enter below so Load's reply send doesn't hit a
    // closed channel (the reply itself is unused on wasm — it returns via
    // postMessage). Must outlive `talk`, hence a fn-scope binding.
    let mut _load_rx = None;
    let mut swap_rx: Option<Receiver<crate::lua_define::SwapReply>> = None;
    let talk: Option<LuaTalk> = match msg {
        HostToVm::Loop {
            keys,
            analog,
            clock,
        } => {
            WORKER_RIG.with(|r| r.set_clock(clock));
            Some(LuaTalk::Loop(control_state_from_wire(&keys, &analog)))
        }
        HostToVm::Skeletons(list) => {
            WORKER_RIG.with(|r| {
                for (name, skel) in list {
                    r.register(&name, skel);
                }
            });
            None
        }
        HostToVm::Textures(list) => {
            WORKER_RIG.with(|r| {
                for (name, w, h, px) in list {
                    r.textures.load(&name, w, h, px.into_vec());
                }
                r.textures.enable();
            });
            None
        }
        HostToVm::Boxes(list) => {
            WORKER_RIG.with(|r| {
                for (name, lo, hi) in list {
                    r.boxes.set(&name, (lo.into(), hi.into()));
                }
            });
            None
        }
        HostToVm::Chunks(list) => {
            WORKER_RIG.with(|r| {
                for (name, bytes) in list {
                    // main decoded these same bytes already
                    let _ = r.chunks.load(&name, &bytes);
                }
            });
            None
        }
        HostToVm::Load { name, content } => {
            let (tx, rx) = sync_channel::<LuaResponse>(1);
            _load_rx = Some(rx);
            Some(LuaTalk::Load(Box::new(Script { name, content }), tx))
        }
        HostToVm::Main => Some(LuaTalk::Main),
        HostToVm::Resize(w, h) => {
            // Native's Gui::resize does this to the shared rasters; here the
            // worker owns them. The next loop publishes the resized frames.
            for r in [&ctx.gui_ref, &ctx.sky_ref] {
                with_raster(r, |img| img.resize(w.max(1), h.max(1)));
            }
            Some(LuaTalk::Resize(w, h))
        }
        HostToVm::Drop(s) => Some(LuaTalk::Drop(s)),
        HostToVm::Text(s) => Some(LuaTalk::Text(s)),
        HostToVm::Doze(now) => Some(LuaTalk::Doze(now)),
        HostToVm::Close => Some(LuaTalk::Close),
        HostToVm::Swap { name, old, new } => {
            let (tx, rx) = sync_channel(1);
            swap_rx = Some(rx);
            Some(LuaTalk::Swap(Box::new((name, old, new)), tx))
        }
        // Main drops these under a policy with no host channel already; so does
        // the worker, whose VM has no `host` then either.
        HostToVm::Call(k, v) if policy.host_messages => Some(LuaTalk::Call(k, v)),
        HostToVm::Call(..) => None,
        HostToVm::Host(msg) => {
            // Queued for `host.recv()`; the next Loop reads it.
            crate::host::push_capped(&mut host_inbox.lock(), msg);
            None
        }
        HostToVm::Init { .. } => None, // handled by the caller
    };

    if let Some(talk) = talk {
        // `enter` wants an FnMut; moving `talk` into the closure would make it
        // FnOnce, so hold it in an Option and take it (mutating a capture is fine).
        let mut talk_holder = Some(talk);
        let res = lua.enter(|vm, mc| {
            let mut local_pool = LocalPool::new();
            let t = talk_holder
                .take()
                .expect("dispatch enter ran more than once");
            handle_lua_talk(t, vm, mc, ctx, &mut local_pool, shared)
        });
        if let Err(e) = res {
            web_sys::console::error_1(&format!("[petrichor worker] dispatch error: {}", e).into());
        }
        // `enter` doesn't collect (silt's run/call/cycle do it themselves), and
        // gc_arena can only collect between enters: without this every table a
        // loop() makes was kept for good, ~1 GB an hour for sosh, until an
        // allocation failed (`unreachable` in the ws handler / passStringToWasm0).
        // Debt-paced, so it's cheap when little was allocated.
        lua.collect();
    }

    // Log lines → console.
    while let Ok((_kind, line)) = loggy_rx.try_recv() {
        web_sys::console::log_1(&format!("[vm] {}", line).into());
    }

    // VM→host commands → serializable messages for the main thread.
    let mut out = Vec::new();
    if let Some(reply) = swap_rx.and_then(|rx| rx.try_recv().ok()) {
        out.push(VmToHost::Swapped(reply));
    }
    let mut ob = outbox.borrow_mut();
    ob.drain(&mut out);
    for m in std::mem::take(&mut ob.loops) {
        for (changed, r, sky) in [(m.gui, &ctx.gui_ref, false), (m.sky, &ctx.sky_ref, true)] {
            if !changed {
                continue;
            }
            if let Some(Some((w, h, px))) = with_raster(r, |img| {
                img.take_presented()
                    .map(|f| (f.width(), f.height(), f.as_raw().clone()))
            }) {
                out.push(VmToHost::Raster { sky, w, h, px });
            }
        }
        out.push(VmToHost::LoopComplete {
            gui: m.gui,
            sky: m.sky,
        });
    }

    // The tiles the script set are in the worker's own world already
    // (`WorldSender`): main gets whole chunks to mesh, not a message a tile.
    if let Some(TileChanges { names, chunks, dropped }) = world.world().changes() {
        out.push(VmToHost::WorldSync {
            names,
            chunks: chunks.iter().map(ChunkWire::from_chunk).collect(),
            dropped,
        });
    }

    // Forward the VM's sound commands to the main thread (which owns the cpal
    // stream — a worker has no AudioContext).
    #[cfg(feature = "audio")]
    while let Ok(cmd) = audio_rx.try_recv() {
        out.push(VmToHost::Sound(cmd));
    }

    // Stream live transforms of surviving entities; reap dropped ones (their
    // Weak fails to upgrade). This is the no-SAB movement channel: pack straight
    // into a flat LE buffer that the caller transfers zero-copy, rather than a
    // serde array of N objects (see worker_protocol::ENT_STRIDE).
    //
    // Dirty-only: an entity is packed only if new or its transform changed since
    // last frame (exact compare — same Lua value → identical bytes). A scene of
    // mostly-static entities streams almost nothing; main keeps the last value.
    let mut ent_bytes = Vec::new();
    let mut skel_changes = Vec::new();
    let mut look_changes = Vec::new();
    // Entities whose own tiles changed: sent with the marks main meshes by
    // (`GridChunk::dirty`), then unmarked here.
    let mut retiled: Vec<silt_lua::userdata::UserDataWrapper> = Vec::new();
    let mut alive: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut removed: std::collections::HashSet<u64> = std::collections::HashSet::new();
    ob.entities.retain(|w| {
        match w.downcast_ref::<LuaEnt, _, _>(|l| {
            if l.skel.is_some() || last_skels.contains_key(&l.get_id()) {
                if last_skels.get(&l.get_id()) != Some(&l.skel) {
                    skel_changes.push((l.get_id(), l.skel.clone()));
                    last_skels.insert(l.get_id(), l.skel.clone());
                }
            }
            // The first sighting counts as a change: Spawn carried the entity
            // as it was at spawn(), and the script may have restyled it since.
            let look = EntLook::of(l);
            let tiles = l.grid.as_ref().is_some_and(|g| g.dirty);
            if tiles || last_looks.get(&l.get_id()) != Some(&look) {
                look_changes.push(l.clone());
                last_looks.insert(l.get_id(), look);
            }
            if tiles {
                retiled.push(w.clone());
            }
            Ok((
                l.is_dead(),
                EntXform {
                    id: l.get_id(),
                    x: l.x as f32,
                    y: l.y as f32,
                    z: l.z as f32,
                    rx: l.rot_x as f32,
                    ry: l.rot_y as f32,
                    rz: l.rot_z as f32,
                    scale: l.scale as f32,
                },
            ))
        }) {
            Ok((true, xf)) => {
                // Killed this frame (DEAD flag): report removal, stop tracking.
                removed.insert(xf.id);
                false
            }
            Ok((false, xf)) => {
                alive.insert(xf.id);
                if last_xforms.get(&xf.id) != Some(&xf) {
                    xf.write_le(&mut ent_bytes);
                    last_xforms.insert(xf.id, xf);
                }
                true
            }
            // Weak upgrade failed → the VM GC'd it; caught by the diff below.
            Err(_) => false,
        }
    });
    // Any id we streamed before but didn't see alive this frame is gone (killed
    // or GC-reaped). Report it and drop its cache entry so ids can't leak.
    for id in last_xforms.keys() {
        if !alive.contains(id) {
            removed.insert(*id);
        }
    }
    last_xforms.retain(|id, _| alive.contains(id));
    last_skels.retain(|id, _| alive.contains(id));
    last_looks.retain(|id, _| alive.contains(id));
    for mut w in retiled {
        let _ = w.downcast_mut(|l: &mut LuaEnt| {
            if let Some(g) = l.grid.as_mut() {
                g.settle();
            }
            Ok(())
        });
    }
    if !look_changes.is_empty() {
        out.push(VmToHost::EntProps(look_changes));
    }
    if !skel_changes.is_empty() {
        out.push(VmToHost::EntSkel(skel_changes));
    }
    if !removed.is_empty() {
        out.push(VmToHost::EntRemove(removed.into_iter().collect()));
    }
    (out, ent_bytes)
}

/// Build the VM the way `LuaCore::start` does, but with worker-local plumbing
/// (its own channels, self-provisioned resources, no InitBack — the worker owns
/// the gui/sky pixels and posts Raster instead).
fn build_worker_vm(
    bundle_id: u8,
    width: u32,
    height: u32,
    policy: crate::host::Policy,
    privileged: bool,
) -> Result<WorkerVm, P64Error> {
    let size = [width.max(1), height.max(1)];

    // Resources: the font atlas loads from the embedded fallback on wasm.
    let mut res_loggy = Loggy::new();
    let letters_img = Gui::letter_init(&mut res_loggy);
    let morsel = GuiMorsel::new(letters_img, size);
    let letters = morsel.letters.clone(); // Arc<RgbaImage>
    let gui_handle = Rc::new(RefCell::new(morsel));

    // Worker-local channels; receivers stay in WorkerVm.
    let (pitcher_tx, catcher) = channel::<(u8, Outgoing)>();
    let outbox = Rc::new(RefCell::new(Outbox {
        catcher,
        entities: Vec::new(),
        loops: Vec::new(),
    }));
    let asking = Rc::clone(&outbox);
    let pitcher = crate::command::Pitcher::new(
        pitcher_tx,
        Rc::new(move |id, ask| ask_main(&asking, id, ask)),
        policy.clone(),
    );
    let (loggy_tx, loggy_rx) = channel::<(LogType, String)>();
    let world = WorldSender::new();
    #[cfg(feature = "audio")]
    let (audio_tx, audio_rx) = channel::<crate::sound::SoundCommand>();
    // Each bundle's VM is its own worker, all feeding one entity table on
    // main: a bundle's ids start in a range of their own.
    let ent_counter = Rc::new(Mutex::new(((bundle_id as u64) << 40) + 2));
    let pads = Rc::new(RefCell::new(Pad::new()));
    let shared = SharedPool::new();
    let host_inbox = crate::host::HostInbox::default();

    let main_im = RgbaImage::new(size[0], size[1]);
    let sky_im = RgbaImage::new(size[0], size[1]);

    let mut lua = Lua::new_with_standard();

    // Setup runs inside one enter; mutexes/compiler/scripts are created here so
    // they're closure-locals (movable into ctx), not moves out of an FnMut
    // capture. Senders are cloned in.
    let ctx = lua.enter::<_, Result<LuaContext, P64Error>>(|vm, mc| {
        let mut compiler = Compiler::new();
        let keys_mutex = Rc::new(RefCell::new([false; 256]));
        let diff_keys_mutex = Rc::new(RefCell::new([false; 256]));
        let mice_mutex = Rc::new(RefCell::new([0f32; crate::types::MICE_LEN]));

        let main_rast = LuaImg::new(
            bundle_id,
            main_im.clone(),
            size[0],
            size[1],
            letters.clone(),
        );
        let sky_rast = LuaImg::new(bundle_id, sky_im.clone(), size[0], size[1], letters.clone());
        let (main_val, main_ref) = vm.create_userdata_tuple(mc, main_rast);
        let (sky_val, sky_ref) = vm.create_userdata_tuple(mc, sky_rast);
        // Kept so the loop can publish each finished frame and we can ship it
        // (see VmToHost::Raster), and so Resize can resize the rasters.
        let gui_ref = main_ref.upgrade().map(|w| WeakWrapper::from_wrapper(&w));
        let sky_ref = sky_ref.upgrade().map(|w| WeakWrapper::from_wrapper(&w));
        {
            let mut g = vm.globals.borrow_mut(mc);
            g.set(vm.new_string(mc, "gui"), main_val);
            g.set(vm.new_string(mc, "sky"), sky_val);
        }
        // No InitBack: the main thread can't hold Gc refs into this worker's
        // arena. The worker owns the pixels and posts Raster when they change.

        init_lua_sys(
            vm,
            mc,
            bundle_id,
            // A tool's VM (`HostToVm::Init`'s `privileged`) gets the `app.*`
            // table, answered by main through the ask buffer (ask.rs).
            privileged,
            &policy,
            host_inbox.clone(),
            pitcher.clone(),
            world.clone(),
            Rc::clone(&gui_handle),
            #[cfg(feature = "audio")]
            audio_tx.clone(),
            Rc::clone(&keys_mutex),
            Rc::clone(&diff_keys_mutex),
            Rc::clone(&mice_mutex),
            Rc::clone(&pads),
            Rc::clone(&ent_counter),
            loggy_tx.clone(),
            LocalPool::new(),
            WORKER_RIG.with(std::sync::Arc::clone),
        )?;

        Ok(LuaContext {
            bundle_id,
            compiler,
            scripts: Vec::new(),
            loggy: loggy_tx.clone(),
            keys_mutex,
            diff_keys_mutex,
            mice_mutex,
            async_sender: pitcher.clone(),
            // The loop publishes into these; dispatch ships what it published.
            gui_ref,
            sky_ref,
        })
    })?;

    Ok(WorkerVm {
        lua,
        ctx,
        shared,
        outbox,
        loggy_rx,
        world,
        #[cfg(feature = "audio")]
        audio_rx,
        last_xforms: std::collections::HashMap::new(),
        last_skels: std::collections::HashMap::new(),
        last_looks: std::collections::HashMap::new(),
        policy,
        host_inbox,
    })
}

/// Run `f` on the gui or sky raster, if it's still alive.
fn with_raster<T>(r: &Option<WeakWrapper>, f: impl FnOnce(&mut LuaImg) -> T) -> Option<T> {
    let mut ud = r.as_ref()?.upgrade()?;
    let mut f = Some(f);
    let mut out = None;
    let _ = ud.downcast_mut(|img: &mut LuaImg| {
        if let Some(f) = f.take() {
            out = Some(f(img));
        }
        Ok(())
    });
    out
}
