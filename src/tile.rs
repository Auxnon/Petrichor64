use rustc_hash::FxHashMap;
use std::{collections::hash_map::Entry, ops::Mul, rc::Rc};

#[cfg(feature = "headed")]
use crate::gpu_loss::BufferInit;
#[cfg(feature = "headed")]
use glam::Mat4;
use glam::{ivec3, IVec3, Vec4};
#[cfg(feature = "headed")]
use wgpu::{Buffer, Device};

#[cfg(feature = "headed")]
use crate::ent::EntityUniforms;
use crate::{
    model::{Model, ModelManager, Vertex},
    tileset::{Apron, Tilesets},
    world::Names,
};

pub const CHUNK_SIZE: i32 = 32;

/// Many tiles for one `tile(table, x, y, z)` call. A cell names its tile by
/// index into `names` (already lowercased; `""` is air), so a region of a
/// thousand cells carries a handful of strings.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TileBatch {
    pub names: Vec<String>,
    /// (index into `names`, rotation, world position)
    pub cells: Vec<(u16, u8, IVec3)>,
}

impl TileBatch {
    /// The index for `name`, adding it if it is new. `None` once there are
    /// more names than a cell can index.
    pub fn name(&mut self, name: &str) -> Option<u16> {
        if name.chars().any(char::is_uppercase) {
            return self.name(&name.to_lowercase());
        }
        // A region uses few names and repeats the last one most: look there
        // first, then through the rest.
        if let Some(last) = self.names.last() {
            if last == name {
                return Some(self.names.len() as u16 - 1);
            }
        }
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return Some(i as u16);
        }
        if self.names.len() >= u16::MAX as usize {
            return None;
        }
        self.names.push(name.to_string());
        Some(self.names.len() as u16 - 1)
    }
}
#[derive(Default)]
pub struct Layer {
    /** if all world tiles were cleared */
    pub dropped: bool,
    chunks: FxHashMap<String, Chunk>,
}

impl Layer {
    pub fn get_dirty(&mut self) -> Vec<Chunk> {
        let mut v: Vec<Chunk> = vec![];
        for c in self.get_all_chunks_mut() {
            if c.dirty {
                v.push(c.clone());
                c.dirty = false;
            }
        }
        v
    }

    /** get a mutatable chunk, and create a new one if does not exist */
    pub fn get_chunk_mut(&mut self, x: i32, y: i32, z: i32) -> &mut Chunk {
        self.get_chunk_mut_from_pos(x, y, z)
    }

    /** read-only chunk, may not exist, will not create a new one if so */
    pub fn get_chunk(&self, x: i32, y: i32, z: i32) -> Option<&Chunk> {
        self.get_chunk_from_pos(x, y, z)
    }

    /** Set 1 tile (its name's number, 0 for none) in a chunk, if chunk doesn't exist it will create it and set the new tile */
    pub fn set_tile(
        &mut self,
        cell_type: u32,
        meta: u8,
        ix: i32,
        iy: i32,
        iz: i32,
    ) {
        let c = self.get_chunk_mut(ix, iy, iz);
        let index = ((((ix.rem_euclid(CHUNK_SIZE) * CHUNK_SIZE) + iy.rem_euclid(CHUNK_SIZE))
            * CHUNK_SIZE)
            + iz.rem_euclid(CHUNK_SIZE)) as usize;
        // let index = ((((ix / 16).rem_euclid(16)) * 16 + ((iy / 16).rem_euclid(16))) * 16
        //     + ((iz / 16).rem_euclid(16))) as usize;
        c.cells[index] = (cell_type, meta);
        // println!(
        //     "cell {:?} {} {} {} --- {} {} {}",
        //     index,
        //     ix.rem_euclid(16) * 256,
        //     iy.rem_euclid(16) * 16,
        //     iz.rem_euclid(16),
        //     ix,
        //     iy,
        //     iz
        // );
        c.dirty = true;
    }
    pub fn get_tile(
        &self,
        instance: &Names,
        ix: i32,
        iy: i32,
        iz: i32,
    ) -> Option<(String, u8)> {
        let t = match self.get_chunk(ix, iy, iz) {
            Some(c) => {
                let index = ((((ix.rem_euclid(CHUNK_SIZE) * CHUNK_SIZE)
                    + iy.rem_euclid(CHUNK_SIZE))
                    * CHUNK_SIZE)
                    + iz.rem_euclid(CHUNK_SIZE)) as usize;
                c.cells[index]
            }
            _ => (0, 0),
        };

        if t.0 == 0 {
            None
        } else {
            instance.name(t.0).map(|name| (name.clone(), t.1))
        }
    }

    /// Set a whole batch at once: every name is looked up once, and a chunk
    /// is only looked up again when the next cell leaves it. Returns how many
    /// cells were written.
    pub fn set_tiles(&mut self, names: &mut Names, batch: &TileBatch) -> usize {
        let kinds: Vec<u32> = batch
            .names
            .iter()
            .map(|name| names.number(name))
            .collect();
        self.write_cells(batch.cells.iter().filter_map(|&(name, rot, pos)| {
            kinds.get(name as usize).map(|&kind| (kind, rot, pos))
        }))
    }

    /// Write (cell type, rotation, position)s. A chunk is only looked up
    /// again when the next cell leaves it.
    fn write_cells(&mut self, cells: impl Iterator<Item = (u32, u8, IVec3)>) -> usize {
        let mut at = IVec3::MAX;
        let mut chunk: Option<&mut Chunk> = None;
        let mut count = 0;
        for (kind, rot, pos) in cells {
            let key = ivec3(
                pos.x.div_euclid(CHUNK_SIZE),
                pos.y.div_euclid(CHUNK_SIZE),
                pos.z.div_euclid(CHUNK_SIZE),
            );
            if key != at || chunk.is_none() {
                at = key;
                let c = self.get_chunk_mut(pos.x, pos.y, pos.z);
                c.dirty = true;
                chunk = Some(c);
            }
            if let Some(c) = chunk.as_mut() {
                c.cells[cell_index(pos)] = (kind, rot);
                count += 1;
            }
        }
        count
    }

    /// Place a `chnk` with its low corner at `at`. Cells it skips are left.
    pub fn place(&mut self, names: &mut Names, chnk: &crate::chnk::Chnk, at: IVec3) -> usize {
        let kinds: Vec<u32> = chnk
            .names
            .iter()
            .map(|n| names.number(n))
            .collect();
        self.write_cells(chnk.cells().map(|(off, cell, rot)| {
            let kind = match cell {
                crate::chnk::CLEAR => 0,
                n => kinds
                    .get((n - crate::chnk::FIRST) as usize)
                    .copied()
                    .unwrap_or(0),
            };
            (kind, rot, at.wrapping_add(off))
        }))
    }

    /// Copy the box of `size` whose low corner is `at` into a `chnk`. Empty
    /// cells are captured as cleared, so placing it puts back exactly this.
    pub fn grab(
        &self,
        instance: &Names,
        at: IVec3,
        size: IVec3,
    ) -> Result<crate::chnk::Chnk, String> {
        use crate::chnk::{CLEAR, FIRST};
        let mut names: Vec<String> = vec![];
        let mut cell_of: FxHashMap<u32, u16> = FxHashMap::default();
        let mut key = IVec3::MAX;
        let mut chunk: Option<&Chunk> = None;
        let size = size.max(IVec3::ZERO);
        let cells = (0..size.z).flat_map(|z| {
            (0..size.y).flat_map(move |y| (0..size.x).map(move |x| ivec3(x, y, z)))
        });
        let cells = cells.map(|off| {
            let pos = at.wrapping_add(off);
            let k = ivec3(
                pos.x.div_euclid(CHUNK_SIZE),
                pos.y.div_euclid(CHUNK_SIZE),
                pos.z.div_euclid(CHUNK_SIZE),
            );
            if k != key {
                key = k;
                chunk = self.get_chunk(pos.x, pos.y, pos.z);
            }
            let (kind, rot) = chunk.map_or((0, 0), |c| c.cells[cell_index(pos)]);
            if kind == 0 {
                return (CLEAR, 0);
            }
            let cell = *cell_of.entry(kind).or_insert_with(|| {
                match instance.name(kind).cloned() {
                    Some(name) if names.len() < (u16::MAX - FIRST) as usize => {
                        names.push(name);
                        FIRST + names.len() as u16 - 1
                    }
                    // a cell of nothing the cart can name
                    _ => CLEAR,
                }
            });
            (cell, rot)
        });
        // the size is checked before the cells are walked
        let runs = crate::chnk::Chnk::from_cells(size, vec![], cells)?;
        Ok(crate::chnk::Chnk { names, ..runs })
    }

    /// The smallest box holding every tile: its low corner and size, or
    /// `None` when there are no tiles (`app.chnk()`, which copies out
    /// everything an app has placed).
    pub fn bounds(&self) -> Option<(IVec3, IVec3)> {
        let mut lo = IVec3::MAX;
        let mut hi = IVec3::MIN;
        for c in self.chunks.values() {
            for (i, cell) in c.cells.iter().enumerate() {
                if cell.0 == 0 {
                    continue;
                }
                // the inverse of `cell_index`: x, then y, then z, z fastest
                let i = i as i32;
                let local = ivec3(
                    i / (CHUNK_SIZE * CHUNK_SIZE),
                    (i / CHUNK_SIZE) % CHUNK_SIZE,
                    i % CHUNK_SIZE,
                );
                let p = c.pos + local;
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        (lo.x <= hi.x).then(|| (lo, hi - lo + IVec3::ONE))
    }

    /** Check if tile exists, if chunk is empty then default to false, do not create a new chunk */
    pub fn is_tile(&self, ix: i32, iy: i32, iz: i32) -> bool {
        match self.get_chunk(ix, iy, iz) {
            Some(c) => {
                let index = ((((ix.rem_euclid(CHUNK_SIZE) * CHUNK_SIZE)
                    + iy.rem_euclid(CHUNK_SIZE))
                    * CHUNK_SIZE)
                    + iz.rem_euclid(CHUNK_SIZE)) as usize;
                c.cells[index].0 > 0
            }
            _ => false,
        }
    }
    /// The cells from `lo` to `hi` (both counted) that hold a tile, by x, then
    /// y, then z. Only chunks that exist are looked through, so the box may be
    /// any size.
    pub fn solid(&self, lo: IVec3, hi: IVec3) -> Vec<IVec3> {
        let mut out = vec![];
        for c in self.chunks.values() {
            let (a, b) = (lo.max(c.pos), hi.min(c.pos + IVec3::splat(CHUNK_SIZE - 1)));
            for x in a.x..=b.x {
                for y in a.y..=b.y {
                    for z in a.z..=b.z {
                        let p = ivec3(x, y, z);
                        if c.cells[cell_index(p)].0 > 0 {
                            out.push(p);
                        }
                    }
                }
            }
        }
        out.sort_unstable_by_key(|p| p.to_array());
        out
    }

    /// The first of `cells`, in order, that holds `tile`; with no name (or an
    /// empty one), the first that holds nothing.
    pub fn first_among(
        &self,
        instance: &Names,
        tile: Option<String>,
        cells: &[IVec3],
    ) -> Option<[i32; 3]> {
        let target = match tile {
            Some(t) if !t.is_empty() => instance.find(&t.to_lowercase())?,
            _ => 0,
        };
        cells.iter().find_map(|c| {
            let found = match self.get_chunk(c.x, c.y, c.z) {
                Some(chunk) => {
                    let index = ((((c.x.rem_euclid(CHUNK_SIZE) * CHUNK_SIZE)
                        + c.y.rem_euclid(CHUNK_SIZE))
                        * CHUNK_SIZE)
                        + c.z.rem_euclid(CHUNK_SIZE)) as usize;
                    chunk.cells[index].0
                }
                None => 0,
            };
            (found == target).then(|| [c.x, c.y, c.z])
        })
    }
    /// The first cell holding `tile` (as `first_among`) stepping by `dx, dy,
    /// dz` from a cell, which isn't looked at itself, `limit` steps at most.
    pub fn first_tile(
        &self,
        instance: &Names,
        tile: Option<String>,
        x: i32,
        y: i32,
        z: i32,
        dx: i32,
        dy: i32,
        dz: i32,
        limit: u32,
    ) -> Option<[i32; 3]> {
        let (from, step) = (ivec3(x, y, z), ivec3(dx, dy, dz));
        if step == IVec3::ZERO {
            return None;
        }
        let cells: Vec<IVec3> = (1..=limit as i32).map(|i| from + step * i).collect();
        self.first_among(instance, tile, &cells)
    }

    /** If a chunk exists */
    pub fn drop_chunk(&mut self, x: i32, y: i32, z: i32) -> Option<String> {
        let key = format!(
            "{}:{}:{}",
            x.div_euclid(CHUNK_SIZE),
            y.div_euclid(CHUNK_SIZE),
            z.div_euclid(CHUNK_SIZE)
        );
        match self.chunks.remove_entry(&key) {
            Some(pair) => Some(pair.0),
            None => None,
        }
    }

    pub fn _get_chunk_mut(&mut self, key: String) -> Option<&mut Chunk> {
        match self.chunks.entry(key.clone()) {
            Entry::Occupied(o) => Some(o.into_mut()),
            _ => None,
        }
    }

    pub fn get_chunk_mut_from_pos(&mut self, x: i32, y: i32, z: i32) -> &mut Chunk {
        let key = format!(
            "{}:{}:{}",
            x.div_euclid(CHUNK_SIZE),
            y.div_euclid(CHUNK_SIZE),
            z.div_euclid(CHUNK_SIZE)
        );
        // println!("hash chunk at {} {} {} {}",x,y,z,key);
        match self.chunks.entry(key.clone()) {
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => {
                let ix = x.div_euclid(CHUNK_SIZE) * CHUNK_SIZE;
                let iy = y.div_euclid(CHUNK_SIZE) * CHUNK_SIZE;
                let iz = z.div_euclid(CHUNK_SIZE) * CHUNK_SIZE;
                // println!("get new chunk {} {} {} {}", key, ix, iy, iz);
                v.insert(Chunk::new(key, ix, iy, iz))
            }
        }
    }
    pub fn get_chunk_from_pos(&self, x: i32, y: i32, z: i32) -> Option<&Chunk> {
        let key = format!(
            "{}:{}:{}",
            x.div_euclid(CHUNK_SIZE),
            y.div_euclid(CHUNK_SIZE),
            z.div_euclid(CHUNK_SIZE)
        );
        self.chunks.get(&key)
    }

    #[allow(dead_code)]
    pub fn get_all_chunks(&self) -> std::collections::hash_map::Values<'_, String, Chunk> {
        self.chunks.values()
    }

    /** get all chunks, big! Used by renderer, ideally it will only show visible chunks */
    pub fn get_all_chunks_mut(&mut self) -> std::collections::hash_map::ValuesMut<'_, String, Chunk> {
        self.chunks.values_mut()
    }

    pub fn destroy_it_all(&mut self) {
        self.dropped = true;
        self.chunks.clear();
    }

    pub fn stats(&self) {
        println!("--global_layer -> global_chunks#:{} ", self.chunks.len());
        self.chunks.iter().enumerate().for_each(|(i, (k, v))| {
            println!("---chunk {} [{}] -> p:{}", i, k, v.pos);
        });
    }
}

/// Where a tile sits in its chunk's `cells`.
fn cell_index(pos: IVec3) -> usize {
    ((pos.x.rem_euclid(CHUNK_SIZE) * CHUNK_SIZE + pos.y.rem_euclid(CHUNK_SIZE)) * CHUNK_SIZE
        + pos.z.rem_euclid(CHUNK_SIZE)) as usize
}

/// The chunk-grid key for tile index `(ix,iy,iz)` — the same
/// `div_euclid(CHUNK_SIZE)`/`"{rx}:{ry}:{rz}"` convention every chunk lookup
/// in this file uses (see e.g. `Layer::first_tile`).
pub fn chunk_key(ix: i32, iy: i32, iz: i32) -> String {
    format!(
        "{}:{}:{}",
        ix.div_euclid(CHUNK_SIZE),
        iy.div_euclid(CHUNK_SIZE),
        iz.div_euclid(CHUNK_SIZE)
    )
}

/// A chunk's cells plus one more on each high side, from `chunks` (absent
/// chunks are air): what `tileset::mesh` needs to mesh the dual cubes whose
/// lowest cell is in it. `origin` is the chunk's lowest tile.
pub fn apron_in(chunks: &FxHashMap<String, Chunk>, origin: IVec3) -> Apron {
    let n = CHUNK_SIZE;
    // this chunk and the 7 above it on some axis, looked up once
    let mut near: [Option<&Chunk>; 8] = [None; 8];
    for (i, c) in near.iter_mut().enumerate() {
        let o = origin + ivec3((i & 1) as i32, ((i >> 1) & 1) as i32, (i >> 2) as i32) * n;
        *c = chunks.get(&chunk_key(o.x, o.y, o.z));
    }
    Apron::new(n, |x, y, z| {
        let i = (x / n) as usize | ((y / n) as usize) << 1 | ((z / n) as usize) << 2;
        match near[i] {
            Some(c) => {
                let (lx, ly, lz) = (x % n, y % n, z % n);
                c.cells[((lx * n + ly) * n + lz) as usize].0
            }
            None => 0,
        }
    })
}

/// The chunks below `chunk` (on any of x, y, z) whose dual cubes reach into
/// it: those its lowest layers touch, by their lowest tile. A neighbour is
/// listed when any non-empty cell lies on the faces it shares.
pub fn chunks_below(chunk: &Chunk) -> Vec<IVec3> {
    let n = CHUNK_SIZE;
    // bit a of the key set when the cell is on the low face of axis a
    let mut touched = [false; 8];
    for x in 0..n {
        for y in 0..n {
            for z in 0..n {
                let on = (x == 0) as usize | ((y == 0) as usize) << 1 | ((z == 0) as usize) << 2;
                if on == 0 {
                    continue;
                }
                if chunk.cells[((x * n + y) * n + z) as usize].0 != 0 {
                    // every combination of the faces this cell is on
                    for d in 1..8usize {
                        if d & on == d {
                            touched[d] = true;
                        }
                    }
                }
            }
        }
    }
    (1..8usize)
        .filter(|&d| touched[d])
        .map(|d| chunk.pos - ivec3((d & 1) as i32, ((d >> 1) & 1) as i32, (d >> 2) as i32) * n)
        .collect()
}

pub struct Chunk {
    pub dirty: bool,
    pub cells: [(u32, u8); (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize],
    /** Unmodified position within world space, index postion would be position divided by 16 */
    pub pos: IVec3,
    pub key: String,
    // DEV `pub ind_pos` it might be worth storing the index position rather then dividing by 16 all the time?
}

impl Chunk {
    pub fn new(key: String, x: i32, y: i32, z: i32) -> Chunk {
        Chunk {
            dirty: false,
            cells: [(0, 0); (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize],
            pos: ivec3(x, y, z),
            key,
        }
    }

    pub fn clone(&self) -> Chunk {
        Chunk {
            dirty: true,
            cells: self.cells.clone(),
            pos: self.pos.clone(),
            key: self.key.clone(),
        }
    }

    pub fn zero_cells(&mut self) {
        self.cells = [(0, 0); (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize];
    }

}

pub struct LayerModel {
    pub chunks: FxHashMap<String, ChunkModel>,
}

impl LayerModel {
    pub fn new() -> LayerModel {
        let l = LayerModel {
            chunks: FxHashMap::default(),
        };
        // let x: i32 = 100;
        // let y: i32 = 100;
        // let z: i32 = 100;
        // let key = format!(
        //     "{}:{}:{}",
        //     x.div_euclid(16),
        //     y.div_euclid(16),
        //     z.div_euclid(16)
        // );
        // let mut c = ChunkModel::new(key.clone(), x, y, z);
        // c.cook(device);
        // l.chunks.insert(key.clone(), c);
        l
        // world.get_chunk_mut(100, 100, 100).cook(device);
    }

    #[allow(dead_code)]
    pub fn destroy_it_all(&mut self) {
        self.chunks.clear();
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn names_are_shared_and_lowercased() {
        let mut b = TileBatch::default();
        assert_eq!(b.name("grass"), Some(0));
        assert_eq!(b.name("dirt"), Some(1));
        assert_eq!(b.name("Grass"), Some(0));
        assert_eq!(b.name(""), Some(2));
        assert_eq!(b.names, ["grass", "dirt", ""]);
    }

    /// A batch lands where one `set_tile` per cell would have put it,
    /// across chunk borders and below zero.
    #[test]
    fn a_batch_matches_single_sets() {
        let mut names = Names::default();
        let mut b = TileBatch::default();
        let mut one = Layer::default();
        for (i, pos) in [
            ivec3(0, 0, 0),
            ivec3(31, 31, 31),
            ivec3(32, 0, 0),
            ivec3(-1, -1, -1),
            ivec3(-33, 5, 64),
            ivec3(0, 0, 0),
        ]
        .into_iter()
        .enumerate()
        {
            let name = if i == 5 { "" } else { "plain" };
            let n = b.name(name).unwrap();
            b.cells.push((n, i as u8, pos));
            one.set_tile(names.number(name), i as u8, pos.x, pos.y, pos.z);
        }
        let mut all = Layer::default();
        assert_eq!(all.set_tiles(&mut names, &b), 6);
        assert_eq!(all.chunks.len(), one.chunks.len());
        for (key, chunk) in &one.chunks {
            let other = all.chunks.get(key).expect("the same chunks");
            assert!(other.dirty);
            assert!(chunk.cells == other.cells, "chunk {key} differs");
        }
        assert!(!all.is_tile(0, 0, 0), "the last cell cleared the first");
        assert!(all.is_tile(-33, 5, 64));
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;

    /// `app.chnk()` copies the box `bounds` gives: the tight box round every
    /// tile, across chunks and below zero, and none for an empty world.
    #[test]
    fn bounds_hold_every_tile() {
        let mut names = Names::default();
        let mut layer = Layer::default();
        assert_eq!(layer.bounds(), None);
        for p in [ivec3(-33, 5, 64), ivec3(40, -2, 3), ivec3(0, 0, 0)] {
            layer.set_tile(names.number("plain"), 0, p.x, p.y, p.z);
        }
        assert_eq!(
            layer.bounds(),
            Some((ivec3(-33, -2, 0), ivec3(74, 8, 65)))
        );
        // a cleared cell no longer counts, though its chunk stays
        layer.set_tile(0, 0, -33, 5, 64);
        assert_eq!(layer.bounds(), Some((ivec3(0, -2, 0), ivec3(41, 3, 4))));
    }
}

#[cfg(test)]
mod chunk_key_tests {
    use super::*;

    /// A cell below zero or past the first chunk is found again by every way
    /// of looking, and its neighbours aren't.
    #[test]
    fn a_far_cell_is_where_it_was_put() {
        assert_eq!(chunk_key(40, 3, -5), "1:0:-1");
        let mut layer = Layer::default();
        layer.set_tile(7, 0, 40, 3, -5);
        assert!(layer.is_tile(40, 3, -5));
        assert!(!layer.is_tile(41, 3, -5));
        assert!(!layer.is_tile(0, 0, 0), "nor in a chunk there isn't");
        let all = layer.solid(IVec3::splat(i32::MIN), IVec3::splat(i32::MAX));
        assert_eq!(all, [ivec3(40, 3, -5)]);
    }
}

pub struct ChunkModel {
    pub vert_data: Vec<Vertex>,
    pub ind_data: Vec<u32>,
    #[cfg(feature = "headed")]
    pub buffers: Option<(Buffer, Buffer)>,
    #[cfg(feature = "headed")]
    pub instance_buffer: Buffer,
    pub pos: IVec3,
    pub key: String,
}

impl ChunkModel {
    /// `updatable` picks the instance buffer's usage flags: the world's own
    /// chunks never move, so `false` (plain `VERTEX`, matches every chunk
    /// before the entity-grid feature existed) is both correct and slightly
    /// cheaper than a `COPY_DST` buffer. An entity-grid chunk's owner can
    /// move/rotate every frame, so its chunks need `true` — `update_transform`
    /// calls `queue.write_buffer` on it, which silently hangs the GPU queue
    /// (not an error!) against a non-`COPY_DST` buffer; see `guide/hit.md`'s
    /// grid section and `QA.md` for how that was found.
    pub fn new(
        #[cfg(feature = "headed")] device: &Device,
        key: String,
        x: i32,
        y: i32,
        z: i32,
        #[cfg(feature = "headed")] updatable: bool,
    ) -> ChunkModel {
        let pos = ivec3(x, y, z);
        #[cfg(feature = "headed")]
        let t = ChunkModel::create_transform(pos);
        #[cfg(feature = "headed")]
        let instance_buffer = ChunkModel::create_buffer(
            #[cfg(feature = "headed")]
            device,
            t,
            updatable,
        );

        ChunkModel {
            vert_data: vec![],
            ind_data: vec![],
            #[cfg(feature = "headed")]
            buffers: None,
            #[cfg(feature = "headed")]
            instance_buffer,
            pos,
            key,
        }
    }

    /* Piece together the chunk with either tilemap cubes, or gltf/glb model instances based on tile index number */
    pub fn build_chunk(
        &mut self,
        tex_map: &FxHashMap<u32, Vec4>,
        model_map: &FxHashMap<u32, Rc<Model>>,
        model_manager: &ModelManager,
        chunk: Chunk,
    ) {
        self.build_chunk_with(
            tex_map,
            model_map,
            model_manager,
            &chunk,
            &Tilesets::default(),
            None,
        );
    }

    /// `build_chunk`, with tileset members meshed on the dual grid
    /// (`tileset::mesh`) instead of as cubes. `apron` is the chunk's cells
    /// plus one more on each high side; without it there are no tilesets.
    pub fn build_chunk_with(
        &mut self,
        tex_map: &FxHashMap<u32, Vec4>,
        model_map: &FxHashMap<u32, Rc<Model>>,
        model_manager: &ModelManager,
        chunk: &Chunk,
        sets: &Tilesets,
        apron: Option<&Apron>,
    ) {
        #[cfg(feature = "headed")]
        {
            self.buffers = None;
        }
        self.vert_data = vec![];
        self.ind_data = vec![];

        for (i, cell) in chunk.cells.iter().enumerate() {
            if (*cell).0 > 0u32 && (apron.is_none() || sets.member(cell.0).is_none()) {
                _add_tile_model(
                    tex_map,
                    model_map,
                    model_manager,
                    self,
                    (*cell).0,
                    (*cell).1,
                    (i as i32 / (CHUNK_SIZE * CHUNK_SIZE)) % CHUNK_SIZE,
                    (i as i32 / CHUNK_SIZE) % CHUNK_SIZE,
                    i as i32 % CHUNK_SIZE,
                );
            }
        }
        if let Some(apron) = apron {
            // a cell's centre sits at 16 * its index in the chunk mesh, as
            // _add_tile_model's cube spans it -8..8
            crate::tileset::mesh(
                sets,
                apron,
                tex_map,
                model_manager,
                IVec3::ZERO,
                &mut self.vert_data,
                &mut self.ind_data,
            );
        }
    }

    /// Builds this `ChunkModel`'s mesh from an entity-owned grid chunk
    /// (`tile_grid::GridChunk`) instead of the static world's dense `Chunk`.
    /// Grid cells are sparse and keyed by asset *name* (not the world's
    /// index-registry `u32`), so each one is resolved straight against
    /// `ModelManager`/`TexManager` — the same lookup `ent_manager.rs`'s
    /// `check_bundle_ents` already does for a normal entity's own asset —
    /// rather than through a `Mapper`'s `tex_map`/`model_map`. See
    /// `tile_grid.rs`'s module doc for why this split exists.
    pub fn build_grid_chunk(
        &mut self,
        tex_manager: &crate::texture::TexManager,
        model_manager: &ModelManager,
        chunk: &crate::tile_grid::GridChunk,
    ) {
        #[cfg(feature = "headed")]
        {
            self.buffers = None;
        }
        self.vert_data = vec![];
        self.ind_data = vec![];

        for (&idx, cell) in chunk.cells.iter() {
            let (ix, iy, iz) = crate::tile_grid::unpack_local_index(idx);
            _add_named_tile_model(
                tex_manager,
                model_manager,
                self,
                &cell.asset,
                cell.meta,
                ix,
                iy,
                iz,
            );
        }
    }

    #[cfg(feature = "headed")]
    fn create_buffer(device: &Device, e: EntityUniforms, updatable: bool) -> Buffer {
        let usage = if updatable {
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST
        } else {
            wgpu::BufferUsages::VERTEX
        };
        device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Instance Buffer"),
            contents: bytemuck::cast_slice(&[e]),
            usage,
        })
    }
    #[cfg(feature = "headed")]
    fn create_transform(pos: IVec3) -> EntityUniforms {
        let offset = (pos.clone()).as_vec3();
        // + ivec3(-CHUNK_SIZE / 2, -CHUNK_SIZE / 2, -CHUNK_SIZE / 2).as_vec3();

        // println!("offset {:?}", offset);
        // let model =
        //     Mat4::from_scale_rotation_translation(vec3(16., 16., 16.), Quat::IDENTITY, offset);
        let model = Mat4::from_translation(offset.mul(16.));
        // let model = Mat4::IDENTITY;

        EntityUniforms {
            // (1,1,1,1), not (0,0,0,0): `fs_main` multiplies the sampled texel by
            // this as a vertex-colour tint (`rgb * shade * tint.rgb`), so a zero
            // tint here rendered every world tile pitch black regardless of
            // lighting the moment that multiply was added — see guide/entity.md.
            color: [1., 1., 1., 1.],
            uv_mod: [0., 0., 1., 1.],
            effects: [0.; 4],
            model: model.to_cols_array_2d(),
            look: [0.; 4],
        }
    }

    /// Overwrites this chunk's instance-buffer transform in place — no new
    /// buffer, no mesh rebuild. The world's own chunks never move, so their
    /// `create_transform` only ever runs once at `new()`; an entity-grid
    /// chunk's owner can move/rotate every frame, so `EntManager::
    /// check_entity_grids` calls this unconditionally each frame regardless
    /// of whether the mesh itself is dirty.
    #[cfg(feature = "headed")]
    pub fn update_transform(&mut self, queue: &wgpu::Queue, mat: Mat4) {
        let e = EntityUniforms {
            // See `create_transform`: must stay a no-op (1,1,1,1) tint, not (0,0,0,0).
            color: [1., 1., 1., 1.],
            uv_mod: [0., 0., 1., 1.],
            effects: [0.; 4],
            model: mat.to_cols_array_2d(),
            look: [0.; 4],
        };
        queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&[e]));
    }

    /// Its buffers again on a new device (`gpu_loss.rs`), from the mesh it
    /// keeps; `updatable` as `new` took it.
    #[cfg(feature = "headed")]
    pub fn restore_gpu(&mut self, device: &Device, updatable: bool) {
        let t = ChunkModel::create_transform(self.pos);
        self.instance_buffer = ChunkModel::create_buffer(device, t, updatable);
        self.cook(device);
    }

    #[cfg(feature = "headed")]
    pub fn cook(&mut self, device: &Device) {
        // A chunk with nothing left in it (its last tile removed, or only
        // ever cleared) draws nothing; zero-length buffers would panic when
        // bound ("buffer slices can not be empty").
        if self.ind_data.is_empty() {
            self.buffers = None;
            return;
        }
        let vertex_buf = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Chunk Vertex Buffer"),
            contents: bytemuck::cast_slice(&self.vert_data),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let index_buf = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Chunk Index Buffer"),
            contents: bytemuck::cast_slice(&self.ind_data),
            usage: wgpu::BufferUsages::INDEX,
        });
        // log(format!(
        //     "cooked with tile indicie data: {}",
        //     self.ind_data.len()
        // ));
        self.buffers = Some((vertex_buf, index_buf));
        // self.dirty = false;
    }

    pub fn is_empty(&self) -> bool {
        self.vert_data.len() < 3
    }
}

fn _add_tile_model(
    tex_map: &FxHashMap<u32, Vec4>,
    model_map: &FxHashMap<u32, Rc<Model>>,
    model_manager: &ModelManager,
    c: &mut ChunkModel,
    model_index: u32,
    meta: u8,
    ix: i32,
    iy: i32,
    iz: i32,
) {
    let current_count = c.vert_data.len() as u32;
    //println!("index bit adjustment {}", current_count);
    let offset = ivec3(ix as i32, iy as i32, iz as i32).mul(16) - ivec3(8, 8, 8);
    // + c.pos.clone()).mul(CHUNK_SIZE)
    //     + ivec3(-CHUNK_SIZE / 2, -CHUNK_SIZE / 2, -CHUNK_SIZE / 2);

    // println!(
    //     "model offset {} {} {} offset:{} key:{}",
    //     ix, iy, iz, offset, c.key
    // );

    let method = match meta {
        1 => |v: &mut Vertex| v.rotp90(),
        2 => |v: &mut Vertex| v.rotp180(),
        3 => |v: &mut Vertex| v.rotp270(),
        _ => |_: &mut Vertex| {},
    };

    let (mut verts, mut inds) = match model_map.get(&model_index) {
        Some(m) => {
            // let uv = crate::texture::get_tex_from_index(model_index);
            let modl = Rc::clone(m);
            let data = modl.data.as_ref().unwrap().clone();
            // print!("c{} {}", model_index, modl.name);
            // print!("🟢🟣uv{} {}", uv, modl.name);

            // log(format!("tile with {}",  meta));
            let verts = data
                .0
                .iter()
                .map(|v| {
                    let mut v2 = v.clone();
                    method(&mut v2);
                    // match meta {
                    //     1 => v2.rotp90(),
                    //     2 => v2.rotp180(),
                    //     3 => v2.rotp270(),
                    //     _ => {}
                    // }
                    v2.trans(offset);
                    // v2.texture(uv);

                    // v2.rotp90();
                    v2
                })
                .collect::<Vec<Vertex>>();

            let inds = data
                .1
                .iter()
                .map(|i| i.clone() + current_count)
                .collect::<Vec<u32>>();
            (verts, inds)
        }
        None => {
            let uv = match tex_map.get(&model_index) {
                Some(uv) => uv.clone(),
                _ => crate::texture::default_tex_uv(),
            };
            let cube = model_manager.cube_model();
            let data = cube.data.as_ref().unwrap().clone();

            let verts = data
                .0
                .iter()
                .map(|v| {
                    let mut v2 = v.clone();
                    method(&mut v2);
                    v2.trans(offset);
                    v2.texture(uv);
                    v2
                })
                .collect::<Vec<Vertex>>();

            let inds = data
                .1
                .iter()
                .map(|i| i.clone() + current_count)
                .collect::<Vec<u32>>();
            (verts, inds)
        }
    };

    c.vert_data.append(&mut verts);

    // let ind2 = i
    c.ind_data.append(&mut inds);
}

/// `_add_tile_model`'s counterpart for an entity-owned grid chunk
/// (`ChunkModel::build_grid_chunk`): resolves `asset` straight against
/// `ModelManager`/`TexManager` by name instead of the world's `u32`
/// index-registry maps — see `tile_grid.rs`'s module doc.
fn _add_named_tile_model(
    tex_manager: &crate::texture::TexManager,
    model_manager: &ModelManager,
    c: &mut ChunkModel,
    asset: &str,
    meta: u8,
    ix: i32,
    iy: i32,
    iz: i32,
) {
    let current_count = c.vert_data.len() as u32;
    let offset = ivec3(ix, iy, iz).mul(16) - ivec3(8, 8, 8);

    let method = match meta {
        1 => |v: &mut Vertex| v.rotp90(),
        2 => |v: &mut Vertex| v.rotp180(),
        3 => |v: &mut Vertex| v.rotp270(),
        _ => |_: &mut Vertex| {},
    };

    let name = asset.to_string();
    let (mut verts, mut inds) = match model_manager.get_model_or_not(&name) {
        Some(m) => {
            let modl = Rc::clone(m);
            let data = modl.data.as_ref().unwrap().clone();
            let verts = data
                .0
                .iter()
                .map(|v| {
                    let mut v2 = v.clone();
                    method(&mut v2);
                    v2.trans(offset);
                    v2
                })
                .collect::<Vec<Vertex>>();
            let inds = data
                .1
                .iter()
                .map(|i| i.clone() + current_count)
                .collect::<Vec<u32>>();
            (verts, inds)
        }
        None => {
            let uv = tex_manager
                .get_tex_or_not(&name)
                .unwrap_or(crate::texture::default_tex_uv());
            let cube = model_manager.cube_model();
            let data = cube.data.as_ref().unwrap().clone();
            let verts = data
                .0
                .iter()
                .map(|v| {
                    let mut v2 = v.clone();
                    method(&mut v2);
                    v2.trans(offset);
                    v2.texture(uv);
                    v2
                })
                .collect::<Vec<Vertex>>();
            let inds = data
                .1
                .iter()
                .map(|i| i.clone() + current_count)
                .collect::<Vec<u32>>();
            (verts, inds)
        }
    };

    c.vert_data.append(&mut verts);
    c.ind_data.append(&mut inds);
}

// fn default_tile_size() -> u16 {}
// fn log(str: String) {
//     crate::log::log(format!("🪴tile::{}", str));
//     println!("🪴tile::{}", str);
// }

/* TEST
fn test(ix: i32, iy: i32, iz: i32) {
    let i = ((((ix.rem_euclid(16) * 16) + iy.rem_euclid(16)) * 16) + iz.rem_euclid(16)) as usize;
    let nx = ((i / 256) % 16) as i32;
    let ny = ((i / 16) % 16) as i32;
    let nz = (i % 16) as i32;
    assert_eq!(ix.rem_euclid(16), nx);
    assert_eq!(iy.rem_euclid(16), ny);
    assert_eq!(iz.rem_euclid(16), nz);
}

fn main() {
    for i in -100..100 {
        for j in -100..100 {
            for k in -100..100 {
                test(i, j, k);
            }
        }
    }
}
*/
