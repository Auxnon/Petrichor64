//! Serializable message protocol for the wasm web-worker VM boundary.
//!
//! On native the Lua VM runs on its own thread and talks to the main thread via
//! the mpsc `LuaTalk` (host→VM) and `MainCommmand` (VM→host) enums directly.
//! Those enums carry reply channels (`SyncSender`) and GPU/Rust-native payloads
//! that can't cross a web worker's `postMessage`, so on wasm we translate to and
//! from the plain, serde-serializable messages defined here.
//!
//! This first cut covers the fire-and-forget subset that needs no reply
//! (see WASM.md §2): `Loop`/`Resize`/`Drop` host→VM, and `Spawn`/`SetImg`/`Cam`/
//! `Globals`/`LoopComplete` VM→host. Request/response calls (func, get_img,
//! get_global, read/write, die) are added with the read-back phase.
//!
//! The module compiles on every target (it's pure data + serde) so the contract
//! is type-checked everywhere; it is only *used* by the wasm worker bridge.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::lua_ent::LuaEnt;
use crate::types::{ControlState, ValueMap};

/// Main thread → VM worker.
#[derive(Serialize, Deserialize, Debug)]
pub enum HostToVm {
    /// Build the VM (once, before any other message): create the arena, register
    /// natives, load the main/loop/draw/drop entry points. `width`/`height` size
    /// the gui/sky rasters.
    Init {
        bundle_id: u8,
        width: u32,
        height: u32,
        /// What the cart may reach (`host::Policy`), which decides what the VM
        /// registers. Missing (an older main) means open, as before.
        #[serde(default)]
        policy: crate::host::Policy,
        /// An engine-marked overlay (a tool): its VM gets the `app.*` table.
        #[serde(default)]
        privileged: bool,
    },
    /// An overlay's `doze(now)` global (`LuaTalk::Doze`): put away by its key.
    Doze(bool),
    /// An overlay's `close()` global (`LuaTalk::Close`): the app is being left.
    Close,
    /// `app.swap`'s swap in the cart's VM (`LuaTalk::Swap`): chunk name, the
    /// source it runs, the new source. Answered by `VmToHost::Swapped`.
    Swap {
        name: String,
        old: String,
        new: String,
    },
    /// Text typed since the last loop, for `cin(true)` (`LuaTalk::Text`).
    Text(String),
    /// A host → cart message for the cart's `host.recv()` (`Core::host_post`).
    Host(String),
    /// A host → cart call of one of the cart's globals by name
    /// (`Core::call_post`), run ahead of the next `Loop`.
    Call(String, Vec<crate::host::Arg>),
    /// Compile + run a script into the VM (e.g. a bundle's main.lua).
    Load { name: String, content: String },
    /// Call the app's `main()` once (after scripts are loaded).
    Main,
    /// Run one game loop with this input snapshot. `keys` is one byte per key
    /// (0/1) — a Vec, not `[u8; 256]`, because serde's derive only covers arrays
    /// up to 32 elements. `serde_bytes` sends it as a single `Uint8Array` rather
    /// than a 256-element JS number array (this is a per-frame message). `analog`
    /// is the mouse/scroll/cursor floats (only 11, left as a small array).
    Loop {
        #[serde(with = "serde_bytes")]
        keys: Vec<u8>,
        analog: Vec<f32>,
        /// Main's animation clock (its `skeleton::Rig::clock`), so clips
        /// sampled in the worker line up with the ones the renderer draws.
        #[serde(default)]
        clock: f64,
    },
    /// Skeletons main has loaded since the last batch, for `ent:bone` in the VM.
    Skeletons(Vec<(String, crate::skeleton::Skeleton)>),
    /// Every texture main holds (name, width, height, RGBA), for `tex('name')`
    /// in the VM, which can't wait on main for one.
    Textures(Vec<(String, u32, u32, serde_bytes::ByteBuf)>),
    /// Name, low and high corner of the models main has loaded since the last
    /// batch, for the VM's colliders (`hit::Boxes`).
    Boxes(Vec<(String, [f32; 3], [f32; 3])>),
    /// The cart's bundled `.chunk` files (stem, bytes), for `chnk('name')`.
    Chunks(Vec<(String, serde_bytes::ByteBuf)>),
    /// Viewport resized.
    Resize(u32, u32),
    /// A file/app was dropped or requested for load-in-place.
    Drop(String),
}

/// VM worker → main thread.
#[derive(Serialize, Deserialize, Debug)]
pub enum VmToHost {
    /// Create a render entity from this VM-owned entity (the VM already minted
    /// the id and owns the handle; this just tells the GPU side to build it).
    Spawn(LuaEnt),
    /// `mod(name, {...})` mesh data: build or replace the model `asset`.
    /// Must reach main before a Spawn that uses it; both travel in VM order.
    Model {
        asset: String,
        textures: Vec<String>,
        vecs: Vec<[f32; 3]>,
        norms: Vec<[f32; 3]>,
        inds: Vec<u32>,
        uvs: Vec<[f32; 2]>,
        style: crate::model::TextureStyle,
    },
    /// `mod(name, {t = ...})` texture-cube form, in `MainCommmand::Make`'s
    /// order: name, then the six face textures.
    Make(Vec<String>),
    /// Entities whose look changed in the VM (asset, tex, size, offset, tint,
    /// parent, flip, their own tiles). `EntUpdate` only streams transforms; main replaces its
    /// mirror with these and re-resolves model and texture.
    EntProps(Vec<LuaEnt>),
    /// Upload/replace a named texture's pixels (RGBA8, row-major).
    SetImg {
        name: String,
        w: u32,
        h: u32,
        px: Vec<u8>,
    },
    /// Replace a `w` x `h` box of an existing texture, at `x`, `y` of it.
    SetImgPart {
        name: String,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        px: Vec<u8>,
    },
    /// Move/rotate the camera. `pos` is xyz, `rot` is the simple yaw/pitch pair.
    Cam {
        pos: Option<[f32; 3]>,
        rot: Option<[f32; 2]>,
        /// Orthographic half-height, world units; 0 is perspective.
        ortho: Option<f32>,
    },
    /// The one light `lum{}` sets. Each field optional so a call can set just
    /// one aspect; `ambient` is flat fill. `shape`: 0=sun (default), 1=cone,
    /// 2=sphere. `pos`/`range`/`angle` are cone/sphere-only.
    Light {
        dir: Option<[f32; 3]>,
        color: Option<[f32; 3]>,
        ambient: Option<f32>,
        sky: Option<[f32; 3]>,
        ground: Option<[f32; 3]>,
        shape: Option<u8>,
        pos: Option<[f32; 3]>,
        range: Option<f32>,
        angle: Option<f32>,
    },
    /// Distance fog: rgb + w = far distance (w=0 disables).
    Fog([f32; 4]),
    /// Capture/release the mouse (FPS look). Web defers the actual pointer-lock
    /// to the next canvas click; native grabs the cursor immediately.
    MouseGrab(bool),
    /// `chip()` / `mon()` presets (see `root::apply_chip`/`apply_monitor`).
    Chip(u8),
    Monitor(u8),
    /// `lens(f)` (`lens::LensLook`).
    Lens(crate::lens::LensLook),
    /// Set engine globals (screen effects, window props, …).
    Globals(Vec<(String, ValueWire)>),
    /// The VM finished a `Loop`; `gui`/`sky` flag which rasters changed so the
    /// host re-uploads them.
    LoopComplete {
        gui: bool,
        sky: bool,
    },
    /// A finished gui (`sky: false`) or sky frame from the VM. The worker owns
    /// these pixels — main can't reach into its arena the way native reads the
    /// shared LuaImg — so each changed frame is shipped whole.
    Raster {
        sky: bool,
        w: u32,
        h: u32,
        #[serde(with = "serde_bytes")]
        px: Vec<u8>,
    },
    /// Per-frame live transforms of the worker's entities (the VM mutates them;
    /// this mirrors the changes to the main-thread render copies). Since the VM
    /// lives in a separate wasm instance there's no shared memory — this is the
    /// no-SAB movement channel. (Ultra tier will replace it with a
    /// SharedArrayBuffer; a transferable Float32Array is the drop-in optimisation.)
    EntUpdate(Vec<EntXform>),
    /// Entity ids that died (killed or GC'd in the VM). Main drops their render
    /// mirrors — without this a dirty-only stream just stops updating a dead
    /// entity, leaving it frozen on screen.
    EntRemove(Vec<u64>),
    /// Dirty world chunks the worker's VM built (bulk terrain edits stay local
    /// to the VM and sync as whole chunks — the "phantom chunk" batching). Main
    /// rebuilds the GPU chunk models via World::process_sync.
    WorldSync {
        names: Vec<(String, u32)>,
        chunks: Vec<ChunkWire>,
        dropped: bool,
    },
    /// A `tset(...)` definition; main meshes its members on the dual grid.
    Tileset(crate::tileset::TilesetDef),
    /// A runtime/async error to surface in the engine console.
    Error(String),
    /// Changed skeletal animation state per entity id (clip, start, overrides);
    /// main copies it onto its mirror so the renderer poses the same way.
    EntSkel(Vec<(u64, Option<crate::skeleton::SkelState>)>),
    /// A sound command the VM issued (note/instr/smpl/…). The VM worker has no
    /// audio device (AudioContext is main-thread only), so it forwards these to
    /// the main thread, which replays them into its cpal stream.
    #[cfg(feature = "audio")]
    Sound(crate::sound::SoundCommand),
    /// `host.send(msg)`: a cart → host message (`Core::host_take`).
    Host(String),
    /// `host.call(name, ...)`: a cart → host call (`Core::call_take`).
    Call(String, Vec<crate::host::Arg>),
    /// A command the VM waits on main's answer to (`ask.rs`), from bundle
    /// `.0`. The worker is blocked until main writes the answer into the
    /// reply buffer, so this is always the last message of its batch.
    Ask(u8, crate::ask::Ask),
    /// A command main acts on with no answer (`ask::Tell`), from bundle `.0`.
    Tell(u8, crate::ask::Tell),
    /// What `HostToVm::Swap` did.
    Swapped(crate::lua_define::SwapReply),
}

impl VmToHost {
    /// Whether the main thread acts on this, under the instance's policy: the
    /// worker's VM was built without the natives that send the forbidden ones,
    /// and this drops them anyway (see `MainCommmand::allowed_by`, which the
    /// worker's own commands pass through first).
    pub fn allowed_by(&self, policy: &crate::host::Policy) -> bool {
        match self {
            VmToHost::Host(_) | VmToHost::Call(..) => policy.host_messages,
            #[cfg(feature = "audio")]
            VmToHost::Sound(_) => policy.audio,
            _ => true,
        }
    }
}

/// Serializable form of a world [`Chunk`]. Its `cells` are a fixed 32³ array of
/// `(u32 type, u8 meta)`; we pack them into one flat byte buffer (5 bytes/cell,
/// little-endian type + meta) carried as `#[serde(with = "serde_bytes")]` so
/// serde-wasm-bindgen ships it as a `Uint8Array` (byte-level structured clone),
/// not a JS array of 65k boxed numbers. A transferable ArrayBuffer would make
/// this zero-copy — the next optimisation (needs a postMessage transfer list).
#[derive(Serialize, Deserialize, Debug)]
pub struct ChunkWire {
    pub key: String,
    pub pos: [i32; 3],
    #[serde(with = "serde_bytes")]
    pub cells: Vec<u8>,
}

/// Bytes per packed cell: u32 type (LE) + u8 meta.
const CELL_BYTES: usize = 5;

impl ChunkWire {
    pub fn from_chunk(c: &crate::tile::Chunk) -> Self {
        let mut cells = Vec::with_capacity(c.cells.len() * CELL_BYTES);
        for (t, m) in c.cells.iter() {
            cells.extend_from_slice(&t.to_le_bytes());
            cells.push(*m);
        }
        ChunkWire {
            key: c.key.clone(),
            pos: [c.pos.x, c.pos.y, c.pos.z],
            cells,
        }
    }
    pub fn into_chunk(self) -> crate::tile::Chunk {
        let mut chunk = crate::tile::Chunk::new(self.key, self.pos[0], self.pos[1], self.pos[2]);
        for (i, cell) in self.cells.chunks_exact(CELL_BYTES).enumerate() {
            if i < chunk.cells.len() {
                let t = u32::from_le_bytes([cell[0], cell[1], cell[2], cell[3]]);
                chunk.cells[i] = (t, cell[4]);
            }
        }
        chunk.dirty = true;
        chunk
    }
}

/// One entity's transform, streamed each frame (see [`VmToHost::EntUpdate`]).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct EntXform {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub rx: f32,
    pub ry: f32,
    pub rz: f32,
    pub scale: f32,
}

/// Bytes per entity in the packed `EntUpdate` buffer: u64 id + 7×f32, LE.
/// This is the per-frame hot path — a flat buffer transferred zero-copy beats a
/// serde array of N eight-field objects (no per-entity JS object churn/GC).
pub const ENT_STRIDE: usize = 8 + 7 * 4;

impl EntXform {
    /// Append this transform to a packed little-endian buffer (`ENT_STRIDE` bytes).
    pub fn write_le(&self, buf: &mut Vec<u8>) {
        buf.extend_from_slice(&self.id.to_le_bytes());
        buf.extend_from_slice(&self.x.to_le_bytes());
        buf.extend_from_slice(&self.y.to_le_bytes());
        buf.extend_from_slice(&self.z.to_le_bytes());
        buf.extend_from_slice(&self.rx.to_le_bytes());
        buf.extend_from_slice(&self.ry.to_le_bytes());
        buf.extend_from_slice(&self.rz.to_le_bytes());
        buf.extend_from_slice(&self.scale.to_le_bytes());
    }
}

/// Unpack a packed `EntUpdate` buffer (see [`EntXform::write_le`]) back into
/// transforms. A trailing partial record (shouldn't happen) is ignored.
pub fn unpack_ent_xforms(bytes: &[u8]) -> Vec<EntXform> {
    let n = bytes.len() / ENT_STRIDE;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let b = &bytes[i * ENT_STRIDE..];
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let f32_at = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        out.push(EntXform {
            id: u64_at(0),
            x: f32_at(8),
            y: f32_at(12),
            z: f32_at(16),
            rx: f32_at(20),
            ry: f32_at(24),
            rz: f32_at(28),
            scale: f32_at(32),
        });
    }
    out
}

/// Serializable mirror of [`ValueMap`] (which isn't itself `Serialize`).
#[derive(Serialize, Deserialize, Debug)]
pub enum ValueWire {
    Str(String),
    Int(i32),
    Float(f32),
    Bool(bool),
    Array(Vec<ValueWire>),
    Null,
}

impl HostToVm {
    /// Pack a `ControlState` into a `Loop` message (bools → 0/1 bytes).
    pub fn loop_from(cs: &ControlState, clock: f64) -> Self {
        HostToVm::Loop {
            keys: cs.0.iter().map(|b| *b as u8).collect(),
            analog: cs.1.to_vec(),
            clock,
        }
    }
}

/// Rebuild a `ControlState` from the wire representation (0/1 bytes → bools).
/// Extra/short input is clamped to the fixed engine sizes.
pub fn control_state_from_wire(keys: &[u8], analog: &[f32]) -> ControlState {
    let mut k = [false; 256];
    for (slot, b) in k.iter_mut().zip(keys.iter()) {
        *slot = *b != 0;
    }
    let mut a = [0f32; crate::types::ANALOG_LEN];
    for (slot, v) in a.iter_mut().zip(analog.iter()) {
        *slot = *v;
    }
    ControlState(k, a)
}

impl From<&ValueMap> for ValueWire {
    fn from(v: &ValueMap) -> Self {
        match v {
            ValueMap::String(s) => ValueWire::Str(s.clone()),
            ValueMap::Integer(i) => ValueWire::Int(*i),
            ValueMap::Float(f) => ValueWire::Float(*f),
            ValueMap::Bool(b) => ValueWire::Bool(*b),
            ValueMap::Array(a) => ValueWire::Array(a.iter().map(ValueWire::from).collect()),
            ValueMap::Null() => ValueWire::Null,
        }
    }
}

impl From<&ValueWire> for ValueMap {
    fn from(v: &ValueWire) -> Self {
        match v {
            ValueWire::Str(s) => ValueMap::String(s.clone()),
            ValueWire::Int(i) => ValueMap::Integer(*i),
            ValueWire::Float(f) => ValueMap::Float(*f),
            ValueWire::Bool(b) => ValueMap::Bool(*b),
            ValueWire::Array(a) => ValueMap::Array(a.iter().map(ValueMap::from).collect()),
            ValueWire::Null => ValueMap::Null(),
        }
    }
}
