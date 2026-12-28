use std::{
    collections::hash_map::Entry,
    rc::Rc,
    sync::mpsc::{sync_channel, Sender, SyncSender},
};

use glam::{ivec3, ivec4, IVec3, IVec4, Vec4};
use rustc_hash::FxHashMap;
#[cfg(feature = "headed")]
use wgpu::Device;

use crate::{
    command::MainCommmand,
    log::LogType,
    model::{Model, ModelManager},
    tile::{apron_in, chunk_key, chunks_below, Chunk, ChunkModel, Layer, LayerModel},
    tileset::{TilesetDef, Tilesets},
};

pub enum TileCommand {
    // Make((String, String, String, String, String, String, String)),
    Set(Vec<(String, IVec4)>),
    /// A region of tiles in one message. Not answered: commands from one Lua
    /// thread arrive in order, so a later `istile` already sees it.
    Fill(crate::tile::TileBatch),
    /// `tile(chnk, x, y, z)`. Not answered, like `Fill`.
    Place(std::sync::Arc<crate::chnk::Chnk>, IVec3),
    /// `chnk(x, y, z, w, h, d)`: low corner and size.
    Grab(IVec3, IVec3),
    /// The box every tile fits in (`app.chnk()`), answered with `Bounds`.
    Bounds,
    Drop(IVec3),
    /** Retrieve changes before rendering */
    Check(),
    /** Get string model asset at position if any */
    Get(IVec3),
    /** Simply get whether a tile is present at position or not, slightly cheaper then Get */
    Is(IVec3),
    /** Find first occurence in a direction until limit is reached*/
    First(Option<String>, IVec3, IVec3, u32),
    /** The first of these cells, in order, holding the tile (or empty, for None) */
    Along(Option<String>, Vec<IVec3>),
    /* Compute a path from point A to B with a integer gravity (0,0,0 for none) a step size, 0 for flat, and a limit to search before giving up */
    Path(IVec3, IVec3, IVec3, u32, u32),
    /** Apply a mobility score for a block type */
    MapScore(String, u32),
    //WFC()
    /// The cells between two corners (both counted) that hold a tile.
    Solid(IVec3, IVec3),
    Clear(),
    Destroy(),
    Stats(),
}

pub enum TileResponse {
    Success(bool),
    Found(Option<(String, u8)>),
    Location(Option<[i32; 3]>),
    Cells(Vec<IVec3>),
    Grabbed(Result<crate::chnk::Chnk, String>),
    /// Low corner and size of the box every tile fits in, `None` for no tiles.
    Bounds(Option<(IVec3, IVec3)>),
}

/// The numbers a bundle's tiles store instead of their names, one per name in
/// the order they were first used; 0 is air. A name's number never changes and
/// says nothing about what the name is: main decides that when it meshes
/// (`Mapper`), so a tile can be set before its texture or model has loaded.
#[derive(Default)]
pub struct Names {
    numbers: FxHashMap<String, u32>,
    names: Vec<String>,
    /// How many of `names` main has been told of (`TileChanges::names`).
    told: usize,
}

impl Names {
    /// The name's number, a new one if it has none. `""` is air.
    pub fn number(&mut self, name: &str) -> u32 {
        if name.is_empty() {
            return 0;
        }
        if let Some(n) = self.numbers.get(name) {
            return *n;
        }
        self.names.push(name.to_string());
        let n = self.names.len() as u32;
        self.numbers.insert(name.to_string(), n);
        n
    }

    /// The name's number if a tile has ever been set by it.
    pub fn find(&self, name: &str) -> Option<u32> {
        self.numbers.get(name).copied()
    }

    pub fn name(&self, number: u32) -> Option<&String> {
        self.names.get((number as usize).checked_sub(1)?)
    }

    /// The names numbered since the last call.
    fn untold(&mut self) -> Vec<(String, u32)> {
        let from = std::mem::replace(&mut self.told, self.names.len());
        (from..self.names.len())
            .map(|i| (self.names[i].clone(), i as u32 + 1))
            .collect()
    }
}

/// What a tile world tells main, on every platform: `MainCommmand::WorldSync`
/// natively, `VmToHost::WorldSync` from the web's worker.
#[derive(Default)]
pub struct TileChanges {
    /// Names new to main, with the numbers the chunks hold them by.
    pub names: Vec<(String, u32)>,
    /// Whole chunks to mesh again.
    pub chunks: Vec<Chunk>,
    /// Everything before these chunks is gone.
    pub dropped: bool,
}

/// A bundle's tiles: what a `TileCommand` is about. Natively a thread owns one
/// (`World::init`); on the web the VM's own worker does (`WorldSender`).
#[derive(Default)]
pub struct TileWorld {
    layer: Layer,
    names: Names,
}

impl TileWorld {
    /// What main has to hear, or `None` when nothing changed since last time.
    pub fn changes(&mut self) -> Option<TileChanges> {
        let c = TileChanges {
            names: self.names.untold(),
            chunks: self.layer.get_dirty(),
            dropped: std::mem::take(&mut self.layer.dropped),
        };
        (c.dropped || !c.chunks.is_empty() || !c.names.is_empty()).then_some(c)
    }

    /// Do what `cmd` asks. `None` for the writes, which nothing waits on.
    pub fn answer(&mut self, cmd: TileCommand) -> Option<TileResponse> {
        Some(match cmd {
            TileCommand::Set(tiles) => {
                for (name, v) in tiles {
                    // v = ivec4(rot, x, y, z)
                    let kind = self.names.number(&name.to_lowercase());
                    self.layer.set_tile(kind, v.x as u8, v.y, v.z, v.w);
                }
                return None;
            }
            TileCommand::Fill(batch) => {
                self.layer.set_tiles(&mut self.names, &batch);
                return None;
            }
            TileCommand::Place(chnk, at) => {
                self.layer.place(&mut self.names, &chnk, at);
                return None;
            }
            TileCommand::Grab(at, size) => {
                TileResponse::Grabbed(self.layer.grab(&self.names, at, size))
            }
            TileCommand::Bounds => TileResponse::Bounds(self.layer.bounds()),
            TileCommand::Is(t) => TileResponse::Success(self.layer.is_tile(t.x, t.y, t.z)),
            TileCommand::Solid(lo, hi) => TileResponse::Cells(self.layer.solid(lo, hi)),
            TileCommand::Drop(v) => {
                self.layer.drop_chunk(v.x, v.y, v.z);
                TileResponse::Success(true)
            }
            TileCommand::Clear() | TileCommand::Destroy() => {
                self.layer.destroy_it_all();
                TileResponse::Success(true)
            }
            TileCommand::Stats() => {
                for (i, name) in self.names.names.iter().enumerate() {
                    println!("---tile2int {}->{}", name, i + 1);
                }
                self.layer.stats();
                TileResponse::Success(true)
            }
            TileCommand::Get(t) => {
                TileResponse::Found(self.layer.get_tile(&self.names, t.x, t.y, t.z))
            }
            TileCommand::First(tile, pos, dir, limit) => {
                TileResponse::Location(self.layer.first_tile(
                    &self.names, tile, pos.x, pos.y, pos.z, dir.x, dir.y, dir.z, limit,
                ))
            }
            TileCommand::Along(tile, cells) => {
                TileResponse::Location(self.layer.first_among(&self.names, tile, &cells))
            }
            // the owner's own business (`changes`), or never built
            TileCommand::Check() | TileCommand::Path(..) | TileCommand::MapScore(..) => {
                return None
            }
        })
    }
}

type WorldPacket = (TileCommand, SyncSender<TileResponse>);

/// Where the natives send their tile commands: the world's thread.
#[cfg(not(target_arch = "wasm32"))]
pub type WorldSender = Sender<WorldPacket>;

/// Where the natives send their tile commands on the web: straight into the
/// worker's own tiles. The answer is in the receiver before `send` returns, so
/// a native that waits for it works as it does natively. (A channel here would
/// be read by this same thread, after the native, which would wait forever.)
/// Reply channels need room for one, as nobody is receiving yet.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct WorldSender(std::sync::Arc<std::sync::Mutex<TileWorld>>);

#[cfg(target_arch = "wasm32")]
impl WorldSender {
    pub fn new() -> Self {
        WorldSender(Default::default())
    }

    pub fn world(&self) -> std::sync::MutexGuard<'_, TileWorld> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, (cmd, reply): WorldPacket) -> Result<(), std::sync::mpsc::SendError<WorldPacket>> {
        if let Some(answer) = self.world().answer(cmd) {
            let _ = reply.try_send(answer);
        }
        Ok(())
    }
}

/// What a bundle's tiles look like: its textures and models by name, and by the
/// number its chunks hold them by. The bundle's loaders fill the first two and
/// its tile world the numbers (`TileChanges::names`), in either order.
#[derive(Default)]
pub struct Mapper {
    /// Name -> number, for every name tiles were set by.
    numbers: FxHashMap<String, u32>,
    uvs: FxHashMap<String, Vec4>,
    models: FxHashMap<String, Rc<Model>>,
    /// The same two by number, which is what meshing looks up. A name that is
    /// both is the model.
    tex_map: FxHashMap<u32, Vec4>,
    model_map: FxHashMap<u32, Rc<Model>>,
    tilesets: Tilesets,
}

impl Mapper {
    fn number(&mut self, name: String, n: u32) {
        if let Some(uv) = self.uvs.get(&name) {
            self.tex_map.insert(n, *uv);
        }
        if let Some(m) = self.models.get(&name) {
            self.model_map.insert(n, Rc::clone(m));
        }
        self.numbers.insert(name, n);
    }

    /// True if tiles were already out by this name, looking otherwise.
    fn texture(&mut self, name: String, uv: Vec4) -> bool {
        let n = self.numbers.get(&name).copied();
        self.uvs.insert(name, uv);
        n.is_some_and(|n| self.tex_map.insert(n, uv) != Some(uv))
    }

    /// True if tiles were already out by this name before it had a model. (A
    /// model built again leaves them until their chunk changes: a tool may
    /// build one every frame.)
    fn model(&mut self, name: String, model: Rc<Model>) -> bool {
        let n = self.numbers.get(&name).copied();
        self.models.insert(name, Rc::clone(&model));
        n.is_some_and(|n| self.model_map.insert(n, model).is_none())
    }
}

pub struct World {
    layers: FxHashMap<u8, LayerModel>,
    pub senders: FxHashMap<u8, WorldSender>,
    pub local_mappers: FxHashMap<u8, Mapper>,
    /// A read-only mirror of every chunk synced from the world thread so far,
    /// per bundle — built for free out of the existing `WorldSync`/
    /// `process_sync` pipeline, for meshing one again without asking for it. May
    /// lag the world thread's true state by up to one `Check()` cycle.
    pub tile_mirror: FxHashMap<u8, FxHashMap<String, Chunk>>,
    /// Tiles an overlay has hidden (`app.hide`), emptied in their bundle's
    /// world until shown again: (bundle, cell, asset, rotation).
    pub hidden: Vec<(u8, [i32; 3], String, u8)>,
    /// Bundles whose tiles need meshing again: a texture they were set by
    /// got its uv afterwards. See `refresh_stale`.
    stale: rustc_hash::FxHashSet<u8>,
    loggy: Sender<(LogType, String)>,
}

impl World {
    /// A new device after a lost one (`gpu_loss.rs`): every chunk's buffers
    /// again, and the tile models repointed at their new selves.
    #[cfg(feature = "headed")]
    pub fn restore_gpu(&mut self, device: &wgpu::Device, remap: &mut crate::model::ModelRemap) {
        for layer in self.layers.values_mut() {
            for chunk in layer.chunks.values_mut() {
                chunk.restore_gpu(device, false);
            }
        }
        for mapper in self.local_mappers.values_mut() {
            for m in mapper.models.values_mut().chain(mapper.model_map.values_mut()) {
                *m = remap.get(m, device);
            }
        }
    }

    pub fn new(loggy: Sender<(LogType, String)>) -> World {
        // let senders = FxHashMap::default();
        // senders.insert(k, v)
        World {
            layers: FxHashMap::default(),
            senders: FxHashMap::default(),
            local_mappers: FxHashMap::default(),
            tile_mirror: FxHashMap::default(),
            hidden: vec![],
            stale: Default::default(),
            loggy,
        }
    }

    pub fn make(
        &mut self,
        bundle_id: u8,
        pitcher: Sender<(u8, MainCommmand)>,
    ) -> WorldSender {
        self.init_local(bundle_id);
        // On the web a bundle's tiles live in its VM worker, which syncs
        // chunks here: no world thread (none can be spawned), and nothing is
        // sent down the line this returns.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = pitcher;
            WorldSender::new()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let sender = World::init(bundle_id, pitcher, self.loggy.clone());
            self.senders.insert(bundle_id, sender.clone());
            sender
        }
    }

    /// Set up what main keeps of a bundle's tiles: the chunk models and the
    /// names' textures and models. All there is of it here on the web, where
    /// the tiles are in the VM's worker.
    pub fn init_local(&mut self, bundle_id: u8) {
        self.layers.entry(bundle_id).or_insert_with(LayerModel::new);
        self.local_mappers
            .entry(bundle_id)
            .or_default();
    }

    /// Add, replace or remove (no tiles) one of a bundle's tilesets, and
    /// re-mesh every chunk it has.
    pub fn define_tileset(
        &mut self,
        #[cfg(feature = "headed")] device: &Device,
        bundle_id: u8,
        def: TilesetDef,
        model_manager: &ModelManager,
    ) {
        match self.local_mappers.get_mut(&bundle_id) {
            Some(m) => m.tilesets.define(def),
            None => return,
        }
        // everything, and the chunks below that tileset pieces may have
        // reached into (or now reach into)
        let (keys, below) = match self.tile_mirror.get(&bundle_id) {
            Some(mirror) => (
                mirror.keys().cloned().collect(),
                mirror.values().flat_map(chunks_below).collect(),
            ),
            None => return,
        };
        self.remesh(
            #[cfg(feature = "headed")]
            device,
            bundle_id,
            keys,
            below,
            model_manager,
        );
    }

    /// Mesh again every chunk of the bundles a late texture touched
    /// (`index_texture`). Once a frame, after the commands are drained.
    pub fn refresh_stale(
        &mut self,
        #[cfg(feature = "headed")] device: &Device,
        model_manager: &ModelManager,
    ) {
        if self.stale.is_empty() {
            return;
        }
        for bundle_id in std::mem::take(&mut self.stale) {
            let (keys, below) = match self.tile_mirror.get(&bundle_id) {
                Some(mirror) => (
                    mirror.keys().cloned().collect(),
                    mirror.values().flat_map(chunks_below).collect(),
                ),
                None => continue,
            };
            self.remesh(
                #[cfg(feature = "headed")]
                device,
                bundle_id,
                keys,
                below,
                model_manager,
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn init(
        bundle_id: u8,
        pitcher: Sender<(u8, MainCommmand)>,
        loggy: Sender<(LogType, String)>,
    ) -> WorldSender {
        // add block
        // check block
        // get chunks near point
        // if is dirty, rebuild

        let (sender, reciever) = std::sync::mpsc::channel::<(TileCommand, SyncSender<TileResponse>)>();

        std::thread::spawn(move || {
            let mut world = TileWorld::default();
            for (cmd, response) in reciever {
                match cmd {
                    TileCommand::Check() => {
                        if let Some(changes) = world.changes() {
                            let _ = pitcher.send((bundle_id, MainCommmand::WorldSync(changes)));
                        }
                    }
                    TileCommand::Destroy() => {
                        res_handle(response.send(TileResponse::Success(true)), &loggy);
                        break;
                    }
                    cmd => {
                        if let Some(answer) = world.answer(cmd) {
                            res_handle(response.send(answer), &loggy);
                        }
                    }
                }
            }
        });
        sender
    }

    pub fn process_sync(
        &mut self,
        #[cfg(feature = "headed")] device: &Device,
        bundle_id: u8,
        TileChanges { names, chunks, dropped }: TileChanges,
        model_manager: &ModelManager,
    ) {
        if !names.is_empty() {
            let mapper = self.local_mappers.entry(bundle_id).or_default();
            for (name, n) in names {
                mapper.number(name, n);
            }
        }
        // Everything went; `chunks` is what has been set since.
        if dropped {
            if let Some(mirror) = self.tile_mirror.get_mut(&bundle_id) {
                mirror.clear();
            }
            if let Some(layer) = self.layers.get_mut(&bundle_id) {
                layer.chunks.clear();
            }
        }
        if chunks.is_empty() {
            return;
        }
        let tilesets = self
            .local_mappers
            .get(&bundle_id)
            .map_or(false, |m| !m.tilesets.is_empty());
        let mirror = self.tile_mirror.entry(bundle_id).or_default();
        let mut keys = vec![];
        // chunks below a changed one whose dual cubes reach into it, by origin
        let mut below = vec![];
        for chunk in chunks {
            if tilesets {
                below.extend(chunks_below(&chunk));
                if let Some(old) = mirror.get(&chunk.key) {
                    below.extend(chunks_below(old));
                }
            }
            keys.push(chunk.key.clone());
            mirror.insert(chunk.key.clone(), chunk);
        }
        self.remesh(
            #[cfg(feature = "headed")]
            device,
            bundle_id,
            keys,
            below,
            model_manager,
        );
    }

    /// Rebuild the chunk models for `keys` (chunks in the mirror) and the
    /// chunks with lowest tile in `below`, mirrored or not: a tileset's dual
    /// cubes belong to the chunk of their lowest cell, so the chunk below an
    /// edit can need a model even with no tiles of its own.
    fn remesh(
        &mut self,
        #[cfg(feature = "headed")] device: &Device,
        bundle_id: u8,
        keys: Vec<String>,
        below: Vec<IVec3>,
        model_manager: &ModelManager,
    ) {
        let (Some(layer), Some(mapper), Some(mirror)) = (
            self.layers.get_mut(&bundle_id),
            self.local_mappers.get_mut(&bundle_id),
            self.tile_mirror.get(&bundle_id),
        ) else {
            return;
        };
        let tilesets = !mapper.tilesets.is_empty();
        if tilesets {
            let Mapper { tilesets, numbers, model_map, .. } = mapper;
            // a member that is a model is drawn as that
            tilesets.resolve(|name| numbers.get(name).copied().filter(|n| !model_map.contains_key(n)));
        }
        let mut todo: Vec<(String, IVec3)> = vec![];
        for key in keys {
            if let Some(c) = mirror.get(&key) {
                todo.push((key, c.pos));
            }
        }
        for pos in below {
            let key = chunk_key(pos.x, pos.y, pos.z);
            if !todo.iter().any(|(k, _)| *k == key) {
                todo.push((key, pos));
            }
        }
        for (key, pos) in todo {
            let empty;
            let chunk = match mirror.get(&key) {
                Some(c) => c,
                None => {
                    empty = Chunk::new(key.clone(), pos.x, pos.y, pos.z);
                    &empty
                }
            };
            let apron = if tilesets {
                Some(apron_in(mirror, pos))
            } else {
                None
            };
            let model = match layer.chunks.entry(key.clone()) {
                Entry::Occupied(o) => o.into_mut(),
                Entry::Vacant(v) => v.insert(ChunkModel::new(
                    #[cfg(feature = "headed")]
                    device,
                    key,
                    pos.x,
                    pos.y,
                    pos.z,
                    #[cfg(feature = "headed")]
                    false,
                )),
            };
            model.build_chunk_with(
                &mapper.tex_map,
                &mapper.model_map,
                model_manager,
                chunk,
                &mapper.tilesets,
                apron.as_ref(),
            );
            #[cfg(feature = "headed")]
            model.cook(device);
        }
    }

    pub fn get_chunk_models(&mut self) -> Vec<&ChunkModel> {
        let (tx, _rx) = sync_channel::<TileResponse>(1);

        // ping all instances asyncronously
        self.senders.values().for_each(|sender| {
            match sender.send((TileCommand::Check(), tx.clone())) {
                Ok(_) => {}
                Err(_e) => {
                    // println!("error sending check command: {}", e);
                }
            }
        });
        // println!("layers #{}", self.layers.len());
        // return the current layer layout
        self.layers
            .values()
            .flat_map(|l| l.chunks.values())
            .collect::<Vec<&ChunkModel>>()
        // self.layer.chunks.values()
    }

    /// One bundle's meshed chunks, without pinging the world threads — for
    /// reading what was last drawn (`pick`), not for driving a rebuild.
    pub fn chunk_models_for(&self, bundle: u8) -> Vec<&ChunkModel> {
        self.layers
            .get(&bundle)
            .map(|l| l.chunks.values().collect())
            .unwrap_or_default()
    }

    pub fn set_tile(
        sender: &WorldSender,
        t: String,
        x: i32,
        y: i32,
        z: i32,
        r: u8,
    ) {
        // No wait for the world thread: its commands arrive in order, so a
        // read that follows this already sees the tile.
        let (tx, _rx) = sync_channel::<TileResponse>(1);
        let _ = sender.send((TileCommand::Set(vec![(t, ivec4(r as i32, x, y, z))]), tx));
    }
    /// Send a region of tiles. Doesn't wait: see `TileCommand::Fill`.
    pub fn set_tiles(
        sender: &WorldSender,
        batch: crate::tile::TileBatch,
    ) {
        let (tx, _rx) = sync_channel::<TileResponse>(1);
        let _ = sender.send((TileCommand::Fill(batch), tx));
    }
    /// Place a chunk. Doesn't wait: see `TileCommand::Fill`.
    pub fn place(
        sender: &WorldSender,
        chnk: std::sync::Arc<crate::chnk::Chnk>,
        at: IVec3,
    ) {
        let (tx, _rx) = sync_channel::<TileResponse>(1);
        let _ = sender.send((TileCommand::Place(chnk, at), tx));
    }
    /// Copy a box of the world out as a chunk.
    pub fn grab(
        sender: &WorldSender,
        at: IVec3,
        size: IVec3,
    ) -> Result<crate::chnk::Chnk, String> {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Grab(at, size), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Grabbed(c)) => c,
                _ => Err("chnk: the world didn't answer".to_string()),
            },
            _ => Err("chnk: the world is gone".to_string()),
        }
    }
    /// The low corner and size of the box holding every tile, `None` when
    /// there are none.
    pub fn bounds(
        sender: &WorldSender,
    ) -> Result<Option<(IVec3, IVec3)>, String> {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Bounds, tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Bounds(b)) => Ok(b),
                _ => Err("the world didn't answer".to_string()),
            },
            _ => Err("the world is gone".to_string()),
        }
    }
    pub fn drop_chunk(
        sender: &WorldSender,
        x: i32,
        y: i32,
        z: i32,
    ) {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Drop(ivec3(x, y, z)), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Success(true)) => {}
                _ => {}
            },
            _ => {}
        }
    }

    pub fn is_tile(
        sender: &WorldSender,
        x: i32,
        y: i32,
        z: i32,
    ) -> bool {
        let (tx, rx) = sync_channel::<TileResponse>(1);

        match sender.send((TileCommand::Is(ivec3(x, y, z)), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Success(b)) => {
                    // println!("is tile {} {} {} {}", x, y, z, b);
                    b
                }
                _ => false,
            },
            _ => false,
        }
    }
    pub fn get_tile(
        sender: &WorldSender,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<(String, u8)> {
        let (tx, rx) = sync_channel::<TileResponse>(1);

        match sender.send((TileCommand::Get(ivec3(x, y, z)), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Found(s)) => {
                    // println!("is tile {} {} {} {}", x, y, z, b);
                    s
                }
                _ => None,
            },
            _ => None,
        }
    }
    /// The cells from `lo` to `hi` (both counted) that hold a tile.
    pub fn solid(sender: &WorldSender, lo: IVec3, hi: IVec3) -> Vec<IVec3> {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Solid(lo, hi), tx)).map(|_| rx.recv()) {
            Ok(Ok(TileResponse::Cells(cells))) => cells,
            _ => vec![],
        }
    }
    pub fn first_tile(
        sender: &WorldSender,
        tile: Option<String>,
        x: i32,
        y: i32,
        z: i32,
        dx: i32,
        dy: i32,
        dz: i32,
        limit: u32,
    ) -> Option<[i32; 3]> {
        let (tx, rx) = sync_channel::<TileResponse>(1);

        match sender.send((
            TileCommand::First(tile, ivec3(x, y, z), ivec3(dx, dy, dz), limit),
            tx,
        )) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Location(l)) => {
                    // println!("is tile {} {} {} {}", x, y, z, b);
                    l
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The first cell on a ray holding `tile` (or empty, for None): the ray
    /// starts at the point `from`, and up to `limit` cells after the one it
    /// starts in are looked at.
    pub fn ray_tile(
        sender: &WorldSender,
        tile: Option<String>,
        from: glam::DVec3,
        dir: glam::DVec3,
        limit: usize,
    ) -> Option<[i32; 3]> {
        let cells = cells_on_ray(from, dir, limit);
        if cells.is_empty() {
            return None;
        }
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Along(tile, cells), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Location(l)) => l,
                _ => None,
            },
            _ => None,
        }
    }

    // pub fn make(
    //     sender: &WorldSender,
    //     name: String,
    //     t: String,
    //     b: String,
    //     e: String,
    //     w: String,
    //     s: String,
    //     n: String,
    // ) {
    // }

    /** Clear a world instance of it's tiles and models but keep active */
    pub fn clear_tiles(sender: &WorldSender) {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        match sender.send((TileCommand::Clear(), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Success(true)) => {
                    // crate::lg!("cleared tiles")
                }
                _ => {}
            },
            _ => {}
        }
    }

    // pub fn clear(&mut self, bundle_id: u8) {
    //     match self.senders.remove(&bundle_id) {
    //         Some(sender) => {
    //             let (tx, rx) = sync_channel::<TileResponse>(1);
    //             match sender.send((TileCommand::Clear(), tx)) {
    //                 Ok(_) => match rx.recv() {
    //                     Ok(TileResponse::Success(true)) => {
    //                         crate::lg!("destroyed world instance {}", bundle_id)
    //                     }
    //                     _ => {}
    //                 },
    //                 _ => {}
    //             }
    //         }
    //         _ => {}
    //     }
    //     if let Some(layer) = self.layers.get(&bundle_id) {
    //         layer.chunks.clear();
    //     }
    // }

    /** Destroy a world instance and clear models as well as end the instance thread*/
    pub fn destroy(&mut self, bundle_id: u8) {
        match self.senders.remove(&bundle_id) {
            Some(sender) => {
                let (tx, rx) = sync_channel::<TileResponse>(1);
                match sender.send((TileCommand::Destroy(), tx)) {
                    Ok(_) => match rx.recv() {
                        Ok(TileResponse::Success(true)) => {
                            let _ = self.loggy.send((
                                LogType::World,
                                format!("destroyed world instance {}", bundle_id),
                            ));
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            _ => {}
        }
        self.local_mappers.remove(&bundle_id);
        self.layers.remove(&bundle_id);
        self.tile_mirror.remove(&bundle_id);
    }

    /** Destroy all world instances and clear all models. End all threads*/
    pub fn destroy_it_all(&mut self) {
        let (tx, rx) = sync_channel::<TileResponse>(1);
        let mut remaining = self.senders.len();
        for (_b, sender) in self.senders.drain() {
            match sender.send((TileCommand::Destroy(), tx.clone())) {
                Ok(_) => {}
                Err(_e) => {
                    remaining -= 1;
                    // println!("error sending destroy command: {}", e);
                }
            }
        }
        // Wait for all threads to end. Our own `tx` goes first, so a thread
        // that is gone already (or none at all) can't leave this waiting.
        drop(tx);
        for _ in rx.iter().take(remaining) {}
        self.local_mappers.clear();
        self.tile_mirror.clear();
        self.layers.clear()
    }

    // pub fn build_chunk_from_pos(&mut self, ix: i32, iy: i32, iz: i32) {
    //     let c = self.get_chunk_mut(ix, iy, iz);
    //     self.build_chunk2(c);
    // }

    // pub fn build_dirty_chunks(&mut self, device: &Device) {
    //     let mut d = vec![];
    //     for c in self.layer.get_all_chunks() {
    //         if c.dirty {
    //             d.push(c.key.clone());
    //         }
    //     }
    //     println!("we found {} dirty chunk(s)", d.len());
    //     for k in d {
    //         match self.layer.get_chunk_mut(k) {
    //             Some(c) => {
    //                 c.build_chunk();
    //                 c.cook(device);
    //             }
    //             _ => {}
    //         }
    //     }
    // }

    // pub fn add_tile_model(&mut self, texture: &String, model: &String, ix: i32, iy: i32, iz: i32) {
    //     let c = self.get_chunk_mut(ix, iy, iz);
    //     _add_tile_model(c, texture, model, ix, iy, iz);
    // }

    /// A bundle has a texture at `uv` in the atlas: what its tiles by that name
    /// wear from now on, those already out included.
    pub fn index_texture(&mut self, bundle_id: u8, name: &str, uv: Vec4) {
        let mapper = self.local_mappers.entry(bundle_id).or_default();
        if mapper.texture(name.to_lowercase(), uv) {
            self.stale.insert(bundle_id);
        }
    }

    /// The same for a model, which its tiles by that name are.
    pub fn index_model(&mut self, bundle_id: u8, name: &str, model: Rc<Model>) {
        let mapper = self.local_mappers.entry(bundle_id).or_default();
        if mapper.model(name.to_lowercase(), model) {
            self.stale.insert(bundle_id);
        }
    }

    pub fn stats(&self) {
        println!("+World====================");
        self.local_mappers.iter().for_each(|(k, v)| {
            println!("--mapper id {}", k);
            println!("---#int2models {}", v.model_map.len());
            v.model_map.iter().for_each(|(k, v)| {
                println!("---int2model {}->{}", k, v.name);
            });
            println!("---#int2tex {}", v.tex_map.len());
            v.tex_map.iter().for_each(|(k, v)| {
                println!("---int2tex {}->{}", k, v);
            });
        });

        println!("--#render_layers {}", self.layers.len());
        self.layers.iter().for_each(|(k, v)| {
            println!("---render_layer [{}] -> #{}", k, v.chunks.len());
            v.chunks.iter().enumerate().for_each(|(i, (ck, cv))| {
                println!(
                    "----render_chunk {} [{}] -> p:{}, v#:{}, i#:{}",
                    i,
                    ck,
                    cv.pos,
                    cv.vert_data.len(),
                    cv.ind_data.len()
                );
            });
        });
        self.senders.iter().for_each(|(_k, v)| {
            let (tx, rx) = sync_channel::<TileResponse>(1);
            if let Ok(_r) = v.send((TileCommand::Stats(), tx)) {
                // we don't have to wait this is just to preserve output order
                let _ = rx.recv();
            }
            // println!("--sender id{}-> #{}", k, v.len());
        });
    }
}

fn res_handle(
    res: Result<(), std::sync::mpsc::SendError<TileResponse>>,
    loggy: &Sender<(LogType, String)>,
) {
    match res {
        Ok(_) => {}
        Err(er) => {
            let _ = loggy.send((
                LogType::WorldError,
                format!("Failed to respond::{}", er.to_string()),
            ));
        }
    }
}

// pub fn log(s: String) {
//     println!("World::{}", s);
//     crate::log::log(format!("World::{}", s));
// }

/// The cells a ray passes through after the one it starts in, nearest first.
/// Crossing exactly through an edge or corner takes one axis at a time (x,
/// then y, then z), so no cell is skipped diagonally.
pub fn cells_on_ray(from: glam::DVec3, dir: glam::DVec3, limit: usize) -> Vec<IVec3> {
    let mut out = Vec::new();
    if dir == glam::DVec3::ZERO || !dir.is_finite() || !from.is_finite() {
        return out;
    }
    let mut cell = from.floor().as_ivec3();
    let mut step = [0i32; 3];
    // how far along the ray the next wall on each axis is, and the gap between walls
    let mut next = [f64::INFINITY; 3];
    let mut gap = [f64::INFINITY; 3];
    for a in 0..3 {
        let d = dir[a];
        if d > 0. {
            step[a] = 1;
            next[a] = (cell[a] as f64 + 1. - from[a]) / d;
            gap[a] = 1. / d;
        } else if d < 0. {
            step[a] = -1;
            next[a] = (cell[a] as f64 - from[a]) / d;
            gap[a] = -1. / d;
        }
    }
    while out.len() < limit {
        let a = if next[0] <= next[1] && next[0] <= next[2] {
            0
        } else if next[1] <= next[2] {
            1
        } else {
            2
        };
        cell[a] += step[a];
        next[a] += gap[a];
        out.push(cell);
    }
    out
}

#[cfg(test)]
mod ray_tests {
    use super::cells_on_ray;
    use glam::{dvec3, ivec3};

    #[test]
    fn a_ray_along_an_axis_visits_each_cell_after_its_own() {
        let c = cells_on_ray(dvec3(0.5, 0.5, 0.5), dvec3(-2., 0., 0.), 3);
        assert_eq!(c, vec![ivec3(-1, 0, 0), ivec3(-2, 0, 0), ivec3(-3, 0, 0)]);
    }

    #[test]
    fn a_slanted_ray_never_jumps_a_corner() {
        let c = cells_on_ray(dvec3(0.5, 0.5, 0.5), dvec3(1., 0.5, 0.), 4);
        assert_eq!(
            c,
            vec![ivec3(1, 0, 0), ivec3(1, 1, 0), ivec3(2, 1, 0), ivec3(3, 1, 0)]
        );
        // each step changes one axis by one
        let all = cells_on_ray(dvec3(0.2, 0.9, 0.4), dvec3(0.3, -0.8, 0.5), 50);
        assert_eq!(all.len(), 50);
        let mut last = ivec3(0, 0, 0);
        for c in all {
            assert_eq!((c - last).abs().element_sum(), 1);
            last = c;
        }
    }

    #[test]
    fn no_direction_is_no_cells() {
        assert!(cells_on_ray(dvec3(0., 0., 0.), dvec3(0., 0., 0.), 9).is_empty());
    }
}

#[cfg(test)]
mod tile_world_tests {
    use glam::vec4;

    use super::*;

    fn set(w: &mut TileWorld, name: &str, x: i32) {
        assert!(w.answer(TileCommand::Set(vec![(name.into(), ivec4(0, x, 0, 0))])).is_none());
    }

    /// In a stack of its own, as a debug build moves whole chunks through it.
    fn deep(f: fn()) {
        let t = std::thread::Builder::new().stack_size(64 << 20).spawn(f);
        t.unwrap().join().unwrap();
    }

    /// What the web's natives do inside one script call: write, read back,
    /// clear, all answered on the spot.
    #[test]
    fn a_world_answers_reads_right_after_writes() {
        deep(|| {
            let mut w = TileWorld::default();
            set(&mut w, "Grass", 1);
            set(&mut w, "grass", 2);
            set(&mut w, "tree", 3);
            let get = |w: &mut TileWorld, x| match w.answer(TileCommand::Get(ivec3(x, 0, 0))) {
                Some(TileResponse::Found(f)) => f.map(|(n, _)| n),
                _ => panic!("no answer"),
            };
            assert_eq!(get(&mut w, 2).as_deref(), Some("grass"));
            assert_eq!(get(&mut w, 3).as_deref(), Some("tree"));
            assert_eq!(get(&mut w, 4), None);
            assert!(matches!(
                w.answer(TileCommand::Bounds),
                Some(TileResponse::Bounds(Some((lo, size))))
                    if lo == ivec3(1, 0, 0) && size == ivec3(3, 1, 1)
            ));
            // each name is told once, with the chunk that holds it
            let c = w.changes().unwrap();
            assert_eq!(c.names, [("grass".to_string(), 1), ("tree".to_string(), 2)]);
            assert_eq!((c.chunks.len(), c.dropped), (1, false));
            assert!(w.changes().is_none());

            // a search stepping over a chunk's edge looks at its first cell
            set(&mut w, "floor", 32);
            set(&mut w, "floor", -1);
            for (from, dir, at) in [(30, 1, 32), (3, -1, -1), (30, 2, 32)] {
                let step = (ivec3(from, 0, 0), ivec3(dir, 0, 0));
                assert!(matches!(
                    w.answer(TileCommand::First(Some("floor".into()), step.0, step.1, 100)),
                    Some(TileResponse::Location(Some(p))) if p == [at, 0, 0]
                ));
            }
            // a name no tile has is found nowhere
            assert!(matches!(
                w.answer(TileCommand::First(Some("lava".into()), IVec3::ZERO, IVec3::X, 100)),
                Some(TileResponse::Location(None))
            ));
            // the box is of cells, whichever chunks they are in, in order
            match w.answer(TileCommand::Solid(ivec3(-5, 0, 0), ivec3(32, 3, 3))) {
                Some(TileResponse::Cells(c)) => {
                    let x: Vec<i32> = c.iter().map(|c| c.x).collect();
                    assert_eq!(x, [-1, 1, 2, 3, 32]);
                }
                _ => panic!("no answer"),
            }
            w.changes();

            // cleared, then set again before anyone looked: both are told
            w.answer(TileCommand::Clear());
            set(&mut w, "grass", 40);
            let c = w.changes().unwrap();
            assert_eq!((c.chunks.len(), c.dropped), (1, true));
            assert!(c.names.is_empty(), "known names aren't told again");
            assert_eq!(get(&mut w, 2), None);
        });
    }

    /// A name's texture and its tiles can reach main in either order, and only
    /// what changes how placed tiles look asks for them to be meshed again.
    #[test]
    fn names_and_textures_meet_in_either_order() {
        let (a, b) = (vec4(0., 0., 0.5, 0.5), vec4(0.5, 0., 0.5, 0.5));
        let mut m = Mapper::default();
        assert!(!m.texture("grass".into(), a), "no tiles yet");
        m.number("grass".into(), 1);
        assert_eq!(m.tex_map[&1], a);
        assert!(!m.texture("grass".into(), a), "drawn on again, in place");
        assert!(m.texture("grass".into(), b), "moved in the atlas");
        assert_eq!(m.tex_map[&1], b);
        m.number("late".into(), 2);
        assert!(!m.tex_map.contains_key(&2));
        assert!(m.texture("late".into(), a), "its tiles were out already");
        assert_eq!(m.tex_map[&2], a);
    }
}
