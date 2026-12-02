//! A box of tiles as a value: what `chnk()` makes, `tile(chnk, x, y, z)`
//! places, and a `.chunk` file holds. Any size, nothing to do with the
//! world's own 32³ storage chunks (`tile::Chunk`).
//!
//! Cells run x fastest, then y, then z, and are stored as runs. A cell is
//! `SKIP` (placing leaves the world's cell alone), `CLEAR` (placing empties
//! it), or a name by index.
//!
//! The file: `P64C`, a version byte, then a zlib stream of
//! varints: w, h, d; the name count and each name (length, utf-8); the run
//! count and each run (length, cell, rotation byte).

use glam::{ivec3, IVec3};
use rustc_hash::FxHashMap;
use std::sync::Arc;

use crate::tile::TileBatch;

pub const MAGIC: &[u8; 4] = b"P64C";
pub const VERSION: u8 = 1;
/// The most cells one chunk may hold (256³), so a file can't ask for the
/// moon.
pub const MAX_CELLS: u64 = 1 << 24;
/// The most a file may inflate to.
const MAX_BODY: usize = 64 << 20;

pub const SKIP: u16 = 0;
pub const CLEAR: u16 = 1;
/// The cell value of `names[0]`.
pub const FIRST: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    pub len: u32,
    pub cell: u16,
    pub rot: u8,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chnk {
    pub size: IVec3,
    /// Lowercased tile names; cell `FIRST + i` is `names[i]`.
    pub names: Vec<String>,
    pub runs: Vec<Run>,
}

/// Bundled chunks by file stem (`assets/cave.chunk` is `cave`), filled as a
/// cart's assets load and read by `chnk('cave')` on the Lua thread.
#[derive(Default)]
pub struct Bank {
    chunks: parking_lot::RwLock<FxHashMap<String, Arc<Chnk>>>,
}

impl Bank {
    pub fn get(&self, name: &str) -> Option<Arc<Chnk>> {
        self.chunks.read().get(&name.to_lowercase()).cloned()
    }
    pub fn set(&self, name: &str, chunk: Arc<Chnk>) {
        self.chunks.write().insert(name.to_lowercase(), chunk);
    }
    /// Decode a `.chunk` file's bytes under its stem.
    pub fn load(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let stem = std::path::Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(name);
        self.set(stem, Arc::new(Chnk::decode(bytes)?));
        Ok(())
    }
    /// Every chunk as its file's bytes, for the web's VM worker.
    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        self.chunks
            .read()
            .iter()
            .map(|(name, c)| (name.clone(), c.encode()))
            .collect()
    }
}

fn cell_count(size: IVec3) -> Result<u64, String> {
    if size.min_element() < 0 {
        return Err("a chunk can't have a negative size".to_string());
    }
    let n = size.x as u64 * size.y as u64 * size.z as u64;
    if n > MAX_CELLS {
        return Err(format!(
            "a chunk holds at most {MAX_CELLS} cells, this is {}x{}x{}",
            size.x, size.y, size.z
        ));
    }
    Ok(n)
}

impl Chnk {
    /// From every cell in order (x fastest, then y, then z).
    pub fn from_cells(
        size: IVec3,
        names: Vec<String>,
        cells: impl Iterator<Item = (u16, u8)>,
    ) -> Result<Chnk, String> {
        let want = cell_count(size)?;
        let mut runs: Vec<Run> = vec![];
        let mut got = 0u64;
        for (cell, rot) in cells {
            // rotation means nothing where there's no tile
            let rot = if cell < FIRST { 0 } else { rot };
            got += 1;
            match runs.last_mut() {
                Some(r) if r.cell == cell && r.rot == rot && r.len < u32::MAX => r.len += 1,
                _ => runs.push(Run { len: 1, cell, rot }),
            }
        }
        if got != want {
            return Err(format!("a chunk of {want} cells was given {got}"));
        }
        Ok(Chnk { size, names, runs })
    }

    /// From the cells of a region table (`command::tile_batch` read from the
    /// origin): as big as the furthest cell, everything unmentioned `SKIP`.
    pub fn from_batch(batch: &TileBatch) -> Result<Chnk, String> {
        let mut size = IVec3::ZERO;
        for &(_, _, pos) in &batch.cells {
            if pos.min_element() >= 0 {
                size = size.max(pos + IVec3::ONE);
            }
        }
        let count = cell_count(size)? as usize;
        // batch name index -> cell value, and the names that are tiles
        let mut names = vec![];
        let cell_of: Vec<u16> = batch
            .names
            .iter()
            .map(|n| {
                if n.is_empty() {
                    CLEAR
                } else {
                    names.push(n.clone());
                    FIRST + names.len() as u16 - 1
                }
            })
            .collect();
        let mut dense = vec![(SKIP, 0u8); count];
        for &(name, rot, pos) in &batch.cells {
            if pos.min_element() < 0 {
                continue;
            }
            let i = pos.x + size.x * (pos.y + size.y * pos.z);
            if let Some(&cell) = cell_of.get(name as usize) {
                dense[i as usize] = (cell, rot);
            }
        }
        Chnk::from_cells(size, names, dense.into_iter())
    }

    /// The name a cell value stands for; `None` for `SKIP`, `""` for `CLEAR`.
    pub fn name(&self, cell: u16) -> Option<&str> {
        match cell {
            SKIP => None,
            CLEAR => Some(""),
            n => self.names.get((n - FIRST) as usize).map(|s| s.as_str()),
        }
    }

    /// Every cell that isn't `SKIP`: (offset from the low corner, cell, rot).
    pub fn cells(&self) -> impl Iterator<Item = (IVec3, u16, u8)> + '_ {
        let (w, h) = (self.size.x.max(1) as u32, self.size.y.max(1) as u32);
        let mut start = 0u32;
        self.runs.iter().flat_map(move |r| {
            let from = start;
            start += r.len;
            let len = if r.cell == SKIP { 0 } else { r.len };
            let (cell, rot) = (r.cell, r.rot);
            (from..from + len).map(move |i| {
                (
                    ivec3((i % w) as i32, ((i / w) % h) as i32, (i / (w * h)) as i32),
                    cell,
                    rot,
                )
            })
        })
    }

    /// How many cells placing this would write.
    pub fn count(&self) -> u64 {
        self.runs
            .iter()
            .filter(|r| r.cell != SKIP)
            .map(|r| r.len as u64)
            .sum()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut body = vec![];
        for n in [self.size.x, self.size.y, self.size.z] {
            put(&mut body, n as u64);
        }
        put(&mut body, self.names.len() as u64);
        for name in &self.names {
            put(&mut body, name.len() as u64);
            body.extend_from_slice(name.as_bytes());
        }
        put(&mut body, self.runs.len() as u64);
        for r in &self.runs {
            put(&mut body, r.len as u64);
            put(&mut body, r.cell as u64);
            body.push(r.rot);
        }
        let mut out = MAGIC.to_vec();
        out.push(VERSION);
        out.extend(miniz_oxide::deflate::compress_to_vec_zlib(&body, 8));
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Chnk, String> {
        if bytes.len() < 5 || &bytes[..4] != MAGIC {
            return Err("not a .chunk file".to_string());
        }
        if bytes[4] != VERSION {
            return Err(format!(
                "a version {} chunk, and this build reads version {VERSION}",
                bytes[4]
            ));
        }
        let body = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes[5..], MAX_BODY)
            .map_err(|_| "a damaged .chunk file".to_string())?;
        let mut at = &body[..];
        let short = || "a .chunk file that ends early".to_string();
        let mut dim = || -> Result<i32, String> {
            i32::try_from(take(&mut at).ok_or_else(short)?)
                .map_err(|_| "a chunk too big to read".to_string())
        };
        let size = ivec3(dim()?, dim()?, dim()?);
        let cells = cell_count(size)?;
        let count = take(&mut at).ok_or_else(short)?;
        if count > (u16::MAX - FIRST) as u64 {
            return Err("a chunk with too many tile names".to_string());
        }
        let mut names = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let len = take(&mut at).ok_or_else(short)? as usize;
            if len > at.len() {
                return Err(short());
            }
            let (name, rest) = at.split_at(len);
            at = rest;
            names.push(
                std::str::from_utf8(name)
                    .map_err(|_| "a chunk with a tile name that isn't text".to_string())?
                    .to_lowercase(),
            );
        }
        let count = take(&mut at).ok_or_else(short)?;
        if count > cells {
            return Err("a chunk with more runs than cells".to_string());
        }
        let mut runs = Vec::with_capacity(count as usize);
        let mut total = 0u64;
        for _ in 0..count {
            let len = take(&mut at).ok_or_else(short)?;
            let cell = take(&mut at).ok_or_else(short)?;
            let (&rot, rest) = at.split_first().ok_or_else(short)?;
            at = rest;
            if len == 0 || len > cells || cell >= FIRST as u64 + names.len() as u64 {
                return Err("a chunk with a run that makes no sense".to_string());
            }
            total += len;
            runs.push(Run {
                len: len as u32,
                cell: cell as u16,
                rot,
            });
        }
        if total != cells {
            return Err(format!("a chunk of {cells} cells that holds {total}"));
        }
        Ok(Chnk { size, names, runs })
    }
}

/// A LEB128 varint.
pub(crate) fn put(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub(crate) fn take(at: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = at.split_first()?;
        *at = rest;
        n |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Chnk {
        let mut b = TileBatch::default();
        let grass = b.name("grass").unwrap();
        let brick = b.name("Brick").unwrap();
        let air = b.name("").unwrap();
        for x in 0..40 {
            b.cells.push((grass, 0, ivec3(x, 0, 0)));
        }
        b.cells.push((brick, 3, ivec3(2, 1, 1)));
        b.cells.push((air, 2, ivec3(39, 1, 1)));
        // a table index below 1: not in a chunk
        b.cells.push((grass, 0, ivec3(-1, 0, 0)));
        Chnk::from_batch(&b).unwrap()
    }

    #[test]
    fn a_batch_becomes_runs() {
        let c = sample();
        assert_eq!(c.size, ivec3(40, 2, 2));
        assert_eq!(c.names, ["grass", "brick"]);
        assert_eq!(c.count(), 42);
        // 40 grass, skip to (2,1,1), brick, skip, clear
        assert_eq!(c.runs.len(), 5);
        assert_eq!(c.runs[0], Run { len: 40, cell: FIRST, rot: 0 });
        let cells: Vec<_> = c.cells().collect();
        assert_eq!(cells.len(), 42);
        assert_eq!(cells[39], (ivec3(39, 0, 0), FIRST, 0));
        assert_eq!(cells[40], (ivec3(2, 1, 1), FIRST + 1, 3));
        // a cleared cell keeps no rotation
        assert_eq!(cells[41], (ivec3(39, 1, 1), CLEAR, 0));
        assert_eq!(c.name(FIRST + 1), Some("brick"));
        assert_eq!(c.name(CLEAR), Some(""));
        assert_eq!(c.name(SKIP), None);
    }

    #[test]
    fn a_file_round_trips_and_is_small() {
        let c = sample();
        let bytes = c.encode();
        assert_eq!(Chnk::decode(&bytes).unwrap(), c);
        assert!(bytes.len() < 64, "{} bytes", bytes.len());

        // a flat 32x32 floor
        let floor =
            Chnk::from_cells(ivec3(32, 32, 1), vec!["stone".into()], (0..1024).map(|_| (FIRST, 0)))
                .unwrap();
        assert_eq!(floor.runs.len(), 1);
        assert!(floor.encode().len() < 32, "{} bytes", floor.encode().len());

        let empty = Chnk::default();
        assert_eq!(Chnk::decode(&empty.encode()).unwrap(), empty);
        assert_eq!(empty.cells().count(), 0);
    }

    #[test]
    fn bad_files_are_refused() {
        let good = sample().encode();
        assert!(Chnk::decode(b"nope").is_err());
        assert!(Chnk::decode(&good[..good.len() - 3]).is_err());
        let mut versioned = good.clone();
        versioned[4] = 9;
        assert!(Chnk::decode(&versioned).is_err());

        let body = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut b = vec![];
            f(&mut b);
            let mut out = MAGIC.to_vec();
            out.push(VERSION);
            out.extend(miniz_oxide::deflate::compress_to_vec_zlib(&b, 6));
            out
        };
        // more cells than allowed
        let huge = body(&|b| {
            for _ in 0..3 {
                put(b, 4096);
            }
        });
        assert!(Chnk::decode(&huge).unwrap_err().contains("at most"));
        // a run naming a tile that isn't in the names
        let stray = body(&|b| {
            for n in [1, 1, 1, 0, 1, 1, 5] {
                put(b, n);
            }
            b.push(0);
        });
        assert!(Chnk::decode(&stray).is_err());
        // runs that don't add up to the size
        let thin = body(&|b| {
            for n in [2, 1, 1, 0, 1, 1, 1] {
                put(b, n);
            }
            b.push(0);
        });
        assert!(Chnk::decode(&thin).is_err());
    }

    #[test]
    fn varints() {
        for n in [0u64, 1, 127, 128, 300, u32::MAX as u64, u64::MAX] {
            let mut b = vec![];
            put(&mut b, n);
            let mut at = &b[..];
            assert_eq!(take(&mut at), Some(n));
            assert!(at.is_empty());
        }
    }
}
