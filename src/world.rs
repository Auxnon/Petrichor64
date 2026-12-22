use std::{
    collections::{hash_map::Entry, HashMap},
    rc::Rc,
    sync::mpsc::{channel, sync_channel, Sender, SyncSender},
};

use glam::{ivec3, ivec4, vec4, IVec3, IVec4, Vec4};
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

/*
texture index of 0 is air and not rendered
texture index of 1 is "plain" and unmodifies texture
2..N is any texture index in the atlas
*/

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
    /** Apply a texture string and it's vector uv map to our hash and create new index within the world if it doesn't exist*/
    MapTex(String, u32),
    /** Apply a model string and it's arc<model> to our hash and create new index within the world if it doesn't exist*/
    MapModel(String),
    Clear(),
    Destroy(),
    Stats(),
}

pub enum TileResponse {
    Success(bool),
    Mapped(u32),
    /// As `Mapped`, for a name tiles were already set by.
    Known(u32),
    Found(Option<(String, u8)>),
    Chunks(Vec<Chunk>, bool),
    Location(Option<[i32; 3]>),
    Grabbed(Result<crate::chnk::Chnk, String>),
    /// Low corner and size of the box every tile fits in, `None` for no tiles.
    Bounds(Option<(IVec3, IVec3)>),
}

pub struct WorldInstance {
    pub bundle_id: u8,
    /** a really basic UUID, just incrementing from 0..n is fine internally, can we even go higher then 4294967295 (2^32 -1 is u32 max)?*/
    #[allow(non_snake_case)]
    pub COUNTER: u32,
    /** map our texture strings to their integer value for fast lookup and 3d grid insertion*/
    #[allow(non_snake_case)]
    pub INT_TEX_DICTIONARY: HashMap<String, u32>,
    #[allow(non_snake_case)]
    pub INT_TEX_REVERSE_DICTIONARY: HashMap<u32, String>,
    // pub INT_TEX_MAP: FxHashMap<u32, Vec4>,
    #[allow(non_snake_case)]
    pub INT_MODEL_DICTIONARY: HashMap<String, u32>,
    #[allow(non_snake_case)]
    pub INT_MODEL_REVERSE_DICTIONARY: HashMap<u32, String>,
    // pub INT_MODEL_MAP: FxHashMap<u32, Arc<OnceCell<Model>>>,
}

impl WorldInstance {
    pub fn new(bundle_id: u8) -> WorldInstance {
        WorldInstance {
            bundle_id,
            COUNTER: 2,
            INT_TEX_DICTIONARY: HashMap::new(),
            INT_TEX_REVERSE_DICTIONARY: HashMap::new(),
            // INT_TEX_MAP: FxHashMap::default(),
            INT_MODEL_DICTIONARY: HashMap::new(),
            INT_MODEL_REVERSE_DICTIONARY: HashMap::new(),
            // INT_MODEL_MAP: FxHashMap::default(),
        }
    }

    /** return texture numerical index from a given texture name */
    pub fn get_tex_index(&self, str: &String) -> u32 {
        match self.INT_TEX_DICTIONARY.get(str) {
            Some(n) => n.clone(),
            _ => 1,
        }
    }
    /** return texture uv coordinates and numerical index from a given texture name */
    // pub fn get_tex_and_index(str: &String) {}

    /** Create a simple numerical key for our texture and uv and map it, returning that numerical key*/
    fn index_texture(&mut self, key: String) -> u32 {
        let ind = self.COUNTER;
        self.INT_TEX_DICTIONARY.insert(key.clone(), ind);
        self.INT_TEX_REVERSE_DICTIONARY.insert(ind, key);
        self.COUNTER += 1;
        ind
    }

    /// Map a tile texture name to an int index if not already mapped, returning
    /// `Some(index)` when newly assigned (so a caller like the wasm worker can
    /// sync the mapping to the main thread), or `None` if already mapped.
    pub fn ensure_tex(&mut self, name: &str) -> Option<u32> {
        if self.INT_TEX_DICTIONARY.contains_key(name) {
            None
        } else {
            Some(self.index_texture(name.to_string()))
        }
    }

    /// A tile is being set by a name that may be a texture main hasn't
    /// mapped yet (`tex` doesn't wait, so a `tile` right after it gets here
    /// first). Give the name its index now: the cell keeps it, and main's
    /// `MapTex` finds it and supplies the uv.
    pub fn expect_tex(&mut self, name: &str) {
        if !name.is_empty() && !self.INT_MODEL_DICTIONARY.contains_key(name) {
            self.ensure_tex(name);
        }
    }

    /** We already had a numerical key created in a previous index_texture call and want to add another String->u32 translation*/
    fn index_texture_direct(&mut self, key: String, index: u32) {
        self.INT_TEX_DICTIONARY.insert(key, index);
    }

    /** return model numerical index from a given model name */
    pub fn get_model_index(&self, str: &String) -> Option<u32> {
        match self.INT_MODEL_DICTIONARY.get(str) {
            Some(u) => {
                // log(format!("🟢ye we got {} from {}", u, str));
                Some(u.clone())
            }
            None => None,
        }
    }
    pub fn get_model_by_index(&self, index: u32) -> Option<String> {
        match self.INT_MODEL_REVERSE_DICTIONARY.get(&index) {
            Some(u) => Some(u.clone()),
            None => None,
        }
    }
    pub fn get_tex_by_index(&self, index: u32) -> Option<String> {
        match self.INT_TEX_REVERSE_DICTIONARY.get(&index) {
            Some(u) => Some(u.clone()),
            None => None,
        }
    }

    /** Create a simple numerical key for our model and map it, returning that numerical key.
     * A name already mapped keeps its key: `mod()` maps it from the Lua thread
     * ahead of the model, and tiles placed meanwhile already hold that key. */
    fn index_model(&mut self, key: String) -> u32 {
        if let Some(ind) = self.INT_MODEL_DICTIONARY.get(&key) {
            return *ind;
        }
        let ind = self.COUNTER;
        self.INT_MODEL_DICTIONARY.insert(key.clone(), ind);
        self.INT_MODEL_REVERSE_DICTIONARY.insert(ind, key);
        self.COUNTER += 1;
        ind
    }
    pub fn stats(&self) {
        println!("++World_Instance_{}---------------------", self.bundle_id);
        self.INT_TEX_DICTIONARY.iter().for_each(|(k, v)| {
            println!("---tex2int {}->{}", k, v);
        });
        self.INT_MODEL_DICTIONARY.iter().for_each(|(k, v)| {
            println!("---model2int {}->{}", k, v);
        });
    }
}
pub struct Mapper {
    tex_map: FxHashMap<u32, Vec4>,
    model_map: FxHashMap<u32, Rc<Model>>,
    /// tile texture name -> its int index, so tilesets can name their members
    tex_names: FxHashMap<String, u32>,
    tilesets: Tilesets,
}
impl Mapper {
    pub fn new() -> Mapper {
        Mapper {
            tex_map: FxHashMap::default(),
            model_map: FxHashMap::default(),
            tex_names: FxHashMap::default(),
            tilesets: Tilesets::default(),
        }
    }
    // pub fn get_tex(&self, index: u32) -> Vec4{
    //     match self.tex_map.get(&index){
    //         Some(v) => v.clone(),
    //         None => vec4(0.0, 0.0, 1.0, 1.0),
    //     }
    // }
    // pub fn get_model(&self, index: u32) -> Rc<Model>{
    //     match self.model_map.get(&index){
    //         Some(v) => v.clone(),
    //         None => Rc::new(Model::new()),
    //     }
    // }
    // pub fn set_tex(&mut self, index: u32, uv: Vec4){
    //     self.tex_map.insert(index, uv);
    // }
    // pub fn set_model(&mut self, index: u32, model: Rc<Model>){
    //     self.model_map.insert(index, model);
    // }
}
pub struct World {
    layers: FxHashMap<u8, LayerModel>,
    pub senders: FxHashMap<u8, Sender<(TileCommand, SyncSender<TileResponse>)>>,
    pub local_mappers: FxHashMap<u8, Mapper>,
    /// A read-only mirror of every chunk synced from the world thread so far,
    /// per bundle — built for free out of the existing `WorldSync`/
    /// `process_sync` pipeline (already runs every frame for mesh rebuilds).
    /// The collision system reads this directly instead of round-tripping a
    /// `TileCommand` through the world thread's channel per query — see
    /// `tile::is_tile_in` and `guide/hit.md`. May lag the world thread's true
    /// state by up to one `Check()` cycle; fine for collision, which already
    /// re-checks every frame.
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
            for m in mapper.model_map.values_mut() {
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

    /// Direct (non-channel) solid-tile query for a bundle's collider — reads
    /// `tile_mirror` instead of round-tripping a `TileCommand`.
    pub fn is_tile_local(&self, bundle_id: u8, ix: i32, iy: i32, iz: i32) -> bool {
        match self.tile_mirror.get(&bundle_id) {
            Some(chunks) => crate::tile::is_tile_in(chunks, ix, iy, iz),
            None => false,
        }
    }

    pub fn make(
        &mut self,
        bundle_id: u8,
        pitcher: Sender<(u8, MainCommmand)>,
    ) -> Sender<(TileCommand, SyncSender<TileResponse>)> {
        // On the web a bundle's tiles live in its VM worker, which syncs
        // chunks here: no world thread (none can be spawned), and nothing is
        // sent down the line this returns.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = pitcher;
            self.init_local(bundle_id);
            return std::sync::mpsc::channel().0;
        }
        #[allow(unreachable_code)]
        let sender = World::init(bundle_id, pitcher, self.loggy.clone());
        self.senders.insert(bundle_id, sender.clone());
        self.layers.insert(bundle_id, LayerModel::new());
        self.local_mappers.insert(bundle_id, Mapper::new());
        sender
    }

    /// Set up a bundle's main-side world state (GPU chunk models + tex/model
    /// mapper) WITHOUT spawning a world thread. Used on wasm, where the tile data
    /// lives in the VM worker and only synced chunks are meshed here.
    pub fn init_local(&mut self, bundle_id: u8) {
        self.layers.entry(bundle_id).or_insert_with(LayerModel::new);
        self.local_mappers
            .entry(bundle_id)
            .or_insert_with(Mapper::new);
    }

    /// Record a tile-texture's atlas uv under its int index for a bundle's local
    /// mapper, so `process_sync` can resolve chunk cells. Fed by the worker's
    /// MapTex messages on wasm.
    pub fn set_local_tex(&mut self, bundle_id: u8, name: String, index: u32, uv: glam::Vec4) {
        if let Some(m) = self.local_mappers.get_mut(&bundle_id) {
            m.tex_map.insert(index, uv);
            m.tex_names.insert(name.to_lowercase(), index);
        }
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

    pub fn init(
        bundle_id: u8,
        pitcher: Sender<(u8, MainCommmand)>,
        loggy: Sender<(LogType, String)>,
    ) -> Sender<(TileCommand, SyncSender<TileResponse>)> {
        // add block
        // check block
        // get chunks near point
        // if is dirty, rebuild

        let (sender, reciever) = channel::<(TileCommand, SyncSender<TileResponse>)>();

        std::thread::spawn(move || {
            let mut layer = Layer::new();
            let mut instance = WorldInstance::new(bundle_id);

            // let a_device = Arc::clone(&device);
            for m in reciever {
                match m {
                    // (TileCommand::Make((name, t, w, n, e, s, b)), response) => {
                    //     // log(format!("set tile {}", tiles[0].0));

                    //     // crate::model::edit_cube(name, vec![t, w, n, e, s, b], a_device);
                    //     res_handle(response.send(TileResponse::Success(true)))
                    // }
                    // Not answered, like `Fill`: nothing waits on it.
                    (TileCommand::Set(tiles), _) => {
                        instance.expect_tex(&tiles[0].0.to_lowercase());
                        layer.set_tile(
                            &instance,
                            &tiles[0].0.to_lowercase(),
                            tiles[0].1.x as u8,
                            tiles[0].1.y as i32,
                            tiles[0].1.z as i32,
                            tiles[0].1.w as i32,
                        );
                    }
                    (TileCommand::Fill(batch), _) => {
                        for name in &batch.names {
                            instance.expect_tex(name);
                        }
                        layer.set_tiles(&instance, &batch);
                    }
                    (TileCommand::Place(chnk, at), _) => {
                        for name in &chnk.names {
                            instance.expect_tex(name);
                        }
                        layer.place(&instance, &chnk, at);
                    }
                    (TileCommand::Grab(at, size), response) => res_handle(
                        response.send(TileResponse::Grabbed(layer.grab(&instance, at, size))),
                        &loggy,
                    ),
                    (TileCommand::Bounds, response) => res_handle(
                        response.send(TileResponse::Bounds(layer.bounds())),
                        &loggy,
                    ),
                    (TileCommand::Check(), _response) => {
                        let chunks = layer.get_dirty();
                        let dropped = layer.dropped;
                        if dropped {
                            println!("triggerd drop");
                            layer.dropped = false;
                        }
                        if !chunks.is_empty() || dropped {
                            let _ = pitcher.send((bundle_id, MainCommmand::WorldSync(chunks, dropped)));
                        }
                    }
                    (TileCommand::Is(tile), response) => res_handle(
                        response.send(TileResponse::Success(layer.is_tile(tile.x, tile.y, tile.z))),
                        &loggy,
                    ),
                    (TileCommand::Drop(v), response) => {
                        layer.drop_chunk(v.x as i32, v.y as i32, v.z as i32);
                        res_handle(response.send(TileResponse::Success(true)), &loggy)
                    }
                    (TileCommand::Destroy(), response) => {
                        layer.destroy_it_all();
                        res_handle(response.send(TileResponse::Success(true)), &loggy);
                        break;
                    }
                    (TileCommand::Clear(), response) => {
                        layer.destroy_it_all();
                        res_handle(response.send(TileResponse::Success(true)), &loggy);
                    }
                    (TileCommand::MapTex(name, direct), response) => {
                        let mut known = false;
                        let i = if direct <= 0 {
                            // a tile may have asked for it first (`expect_tex`)
                            match instance.INT_TEX_DICTIONARY.get(&name) {
                                Some(i) => {
                                    known = true;
                                    *i
                                }
                                None => instance.index_texture(name),
                            }
                        } else {
                            instance.index_texture_direct(name, direct);
                            direct
                        };
                        let answer = if known {
                            TileResponse::Known(i)
                        } else {
                            TileResponse::Mapped(i)
                        };
                        res_handle(response.send(answer), &loggy);
                    }
                    (TileCommand::MapModel(name), response) => {
                        let i = instance.index_model(name);
                        res_handle(response.send(TileResponse::Mapped(i)), &loggy);
                    }
                    (TileCommand::Stats(), response) => {
                        instance.stats();
                        layer.stats();
                        res_handle(response.send(TileResponse::Success(true)), &loggy);
                    }
                    (TileCommand::Get(tile), response) => {
                        let res =
                            layer.get_tile(&instance, tile.x as i32, tile.y as i32, tile.z as i32);
                        res_handle(response.send(TileResponse::Found(res)), &loggy)
                    }
                    (TileCommand::First(tile, pos, dir, limit), response) => {
                        let res = layer.first_tile(
                            &instance, tile, pos.x, pos.y, pos.z, dir.x, dir.y, dir.z, limit,
                        );
                        res_handle(response.send(TileResponse::Location(res)), &loggy)
                    }
                    (TileCommand::Along(tile, cells), response) => {
                        let res = layer.first_among(&instance, tile, &cells);
                        res_handle(response.send(TileResponse::Location(res)), &loggy)
                    }
                    _ => {
                        todo!("world command")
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
        chunks: Vec<Chunk>,
        dropped: bool,
        model_manager: &ModelManager,
    ) {
        if dropped && chunks.is_empty() {
            if let Some(mirror) = self.tile_mirror.get_mut(&bundle_id) {
                mirror.clear();
            }
            if let Some(layer) = self.layers.get_mut(&bundle_id) {
                layer.chunks.clear();
            }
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
            mapper.tilesets.resolve(&mapper.tex_names);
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
        let (tx, _rx) = sync_channel::<TileResponse>(0);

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
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        t: String,
        x: i32,
        y: i32,
        z: i32,
        r: u8,
    ) {
        // No wait for the world thread: its commands arrive in order, so a
        // read that follows this already sees the tile.
        let (tx, _rx) = sync_channel::<TileResponse>(0);
        let _ = sender.send((TileCommand::Set(vec![(t, ivec4(r as i32, x, y, z))]), tx));
    }
    /// Send a region of tiles. Doesn't wait: see `TileCommand::Fill`.
    pub fn set_tiles(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        batch: crate::tile::TileBatch,
    ) {
        let (tx, _rx) = sync_channel::<TileResponse>(0);
        let _ = sender.send((TileCommand::Fill(batch), tx));
    }
    /// Place a chunk. Doesn't wait: see `TileCommand::Fill`.
    pub fn place(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        chnk: std::sync::Arc<crate::chnk::Chnk>,
        at: IVec3,
    ) {
        let (tx, _rx) = sync_channel::<TileResponse>(0);
        let _ = sender.send((TileCommand::Place(chnk, at), tx));
    }
    /// Copy a box of the world out as a chunk.
    pub fn grab(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        at: IVec3,
        size: IVec3,
    ) -> Result<crate::chnk::Chnk, String> {
        // The web's VM worker applies tile commands after the script has
        // run, so nothing can be read back while it does.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (sender, at, size);
            return Err("chnk: reading tiles back isn't supported on the web yet".to_string());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = sync_channel::<TileResponse>(0);
            match sender.send((TileCommand::Grab(at, size), tx)) {
                Ok(_) => match rx.recv() {
                    Ok(TileResponse::Grabbed(c)) => c,
                    _ => Err("chnk: the world didn't answer".to_string()),
                },
                _ => Err("chnk: the world is gone".to_string()),
            }
        }
    }
    /// The low corner and size of the box holding every tile, `None` when
    /// there are none. Like `grab`, not on the web.
    pub fn bounds(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
    ) -> Result<Option<(IVec3, IVec3)>, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = sender;
            return Err("reading tiles back isn't supported on the web yet".to_string());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = sync_channel::<TileResponse>(0);
            match sender.send((TileCommand::Bounds, tx)) {
                Ok(_) => match rx.recv() {
                    Ok(TileResponse::Bounds(b)) => Ok(b),
                    _ => Err("the world didn't answer".to_string()),
                },
                _ => Err("the world is gone".to_string()),
            }
        }
    }
    pub fn drop_chunk(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        x: i32,
        y: i32,
        z: i32,
    ) {
        let (tx, rx) = sync_channel::<TileResponse>(0);
        match sender.send((TileCommand::Drop(ivec3(x, y, z)), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Success(true)) => {}
                _ => {}
            },
            _ => {}
        }
    }

    pub fn is_tile(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        x: i32,
        y: i32,
        z: i32,
    ) -> bool {
        let (tx, rx) = sync_channel::<TileResponse>(0);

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
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<(String, u8)> {
        let (tx, rx) = sync_channel::<TileResponse>(0);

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
    pub fn first_tile(
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        tile: Option<String>,
        x: i32,
        y: i32,
        z: i32,
        dx: i32,
        dy: i32,
        dz: i32,
        limit: u32,
    ) -> Option<[i32; 3]> {
        let (tx, rx) = sync_channel::<TileResponse>(0);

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
        sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
        tile: Option<String>,
        from: glam::DVec3,
        dir: glam::DVec3,
        limit: usize,
    ) -> Option<[i32; 3]> {
        let cells = cells_on_ray(from, dir, limit);
        if cells.is_empty() {
            return None;
        }
        let (tx, rx) = sync_channel::<TileResponse>(0);
        match sender.send((TileCommand::Along(tile, cells), tx)) {
            Ok(_) => match rx.recv() {
                Ok(TileResponse::Location(l)) => l,
                _ => None,
            },
            _ => None,
        }
    }

    // pub fn make(
    //     sender: &Sender<(TileCommand, SyncSender<TileResponse>)>,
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
    pub fn clear_tiles(sender: &Sender<(TileCommand, SyncSender<TileResponse>)>) {
        let (tx, rx) = sync_channel::<TileResponse>(0);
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
    //             let (tx, rx) = sync_channel::<TileResponse>(0);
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
                let (tx, rx) = sync_channel::<TileResponse>(0);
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
        let (tx, rx) = sync_channel::<TileResponse>(0);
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
        // wait for all threads to end before completing function syncronously
        for _ in rx {
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
        self.local_mappers.clear();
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

    /** index the texture uv by name  within the world, and the world instance generates an index by name to store on it's own thread*/
    pub fn index_texture(&mut self, bundle_id: u8, name: String, uv: Vec4) -> u32 {
        match self.senders.get(&bundle_id) {
            Some(sender) => {
                let (tx, rx) = sync_channel::<TileResponse>(0);
                match sender.send((TileCommand::MapTex(name.to_lowercase(), 0), tx)) {
                    Ok(_) => match rx.recv() {
                        Ok(r @ (TileResponse::Mapped(_) | TileResponse::Known(_))) => {
                            let i = match r {
                                TileResponse::Known(i) => {
                                    // tiles are already out under this index,
                                    // meshed (or about to be) without its uv
                                    self.stale.insert(bundle_id);
                                    i
                                }
                                TileResponse::Mapped(i) => i,
                                _ => 0,
                            };
                            match self.local_mappers.get_mut(&bundle_id) {
                                Some(m) => {
                                    m.tex_map.insert(i, uv);
                                    m.tex_names.insert(name.to_lowercase(), i);
                                }
                                _ => {
                                    let _ = self.loggy.send((
                                        LogType::WorldError,
                                        format!("no world tex mapper for bundle {}", bundle_id),
                                    ));
                                } // self.local_tex_map.insert(i, uv);
                            }
                            i
                        }
                        _ => 0,
                    },
                    _ => 0,
                }
            }
            _ => {
                // On wasm the world (and its tile-texture mapping) lives in the
                // VM worker; main has no world sender here, which is expected —
                // the worker supplies the mapping via MapTex. Only a real error
                // on native.
                #[cfg(not(target_arch = "wasm32"))]
                let _ = self.loggy.send((
                    LogType::WorldError,
                    format!("err::no world tex mapper for bundle {}", bundle_id),
                ));
                0
            }
        }
    }

    /** We already have an index for a texture we're just providing a string alias */
    pub fn index_texture_alias(&mut self, bundle_id: u8, name: String, direct: u32) {
        if let Some(sender) = self.senders.get(&bundle_id) {
            let (tx, rx) = sync_channel::<TileResponse>(0);
            match sender.send((TileCommand::MapTex(name.to_lowercase(), direct), tx)) {
                Ok(_) => {
                    if let Ok(TileResponse::Mapped(i)) = rx.recv() {
                        // println!("mapped tex {} to {}", name, i);
                        match self.local_mappers.get_mut(&bundle_id) {
                            Some(m) => {
                                m.tex_map.insert(
                                    i,
                                    m.tex_map
                                        .get(&direct)
                                        .unwrap_or(&vec4(0., 0., 1., 1.))
                                        .clone(),
                                );
                                m.tex_names.insert(name.to_lowercase(), i);
                            }
                            _ => {
                                let _ = self.loggy.send((
                                    LogType::WorldError,
                                    format!("no world tex mapper for bundle {}", bundle_id),
                                ));
                            }
                        }

                        // self.local_tex_map
                        //     .insert(i, self.local_tex_map.get(&direct).unwrap().clone());
                    }
                }
                _ => {
                    let _ = self.loggy.send((
                        LogType::WorldError,
                        format!("err::no world tex mapper for bundle {}", bundle_id),
                    ));
                }
            }
        }
    }

    /** index the model by name within the world, and the world instance generates an index by name to store on it's own thread*/
    pub fn index_model(&mut self, bundle_id: u8, name: &str, model: Rc<Model>) {
        let (tx, rx) = sync_channel::<TileResponse>(0);
        if let Some(sender) = self.senders.get(&bundle_id) {
            if let Ok(_) = sender.send((TileCommand::MapModel(name.to_lowercase()), tx)) {
                if let Ok(TileResponse::Mapped(i)) = rx.recv() {
                    // println!("mapped model {} to {}", name, i);
                    // self.local_model_map.insert(i, model);
                    match self.local_mappers.get_mut(&bundle_id) {
                        Some(m) => {
                            m.model_map.insert(i, model);
                        }
                        _ => {
                            let _ = self.loggy.send((
                                LogType::WorldError,
                                format!("no world model mapper for bundle {}", bundle_id),
                            ));
                        }
                    };
                }
            }
        }
    }
    // TODO should we get mapper every time?
    /** return texture uv coordinates from a given texture numerical index */
    // pub fn get_tex_from_index(&self, bundle_id: u8, ind: u32) -> Vec4 {
    //     match self.local_mappers.get(&bundle_id) {
    //         Some(m) => match m.tex_map.get(&ind) {
    //             Some(uv) => uv.clone(),
    //             _ => vec4(1., 1., 0., 0.),
    //         },
    //         _ => {
    //             lg!("err::no world tex mapper for bundle {}", bundle_id);
    //             vec4(1., 1., 0., 0.)
    //         }
    //     }
    // }

    // TODO should we get mapper every time?
    // pub fn get_model_from_index(&self, bundle_id: u8, index: u32) -> Option<Rc<Model>> {
    //     match self.local_mappers.get(&bundle_id) {
    //         Some(m) => match m.model_map.get(&index) {
    //             Some(model) => Some(Rc::clone(model)),
    //             None => None,
    //         },
    //         None => None,
    //     }
    // }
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
            let (tx, rx) = sync_channel::<TileResponse>(0);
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
