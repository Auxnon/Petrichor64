//! Saved game data: `stow(slot, value)` and `pull(slot)`.
//!
//! A slot holds one Lua value (nil, booleans, numbers, strings, vectors,
//! `chnk`s and tables of those) as a small binary file, `<slot>.stow`:
//! `P64S`, a version byte, then a zlib stream of tagged values.
//!
//! Every slot of the running cart sits encoded in memory in `Saves`, which the
//! instance shares with its Lua threads, so `pull` never waits on anything.
//! What keeps them between runs is the host's business (`host::SaveTo`): a
//! folder, or `Request::Stow` for a host with its own storage.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustc_hash::FxHashMap;
use silt_lua::gc_arena::Mutation;
use silt_lua::{prelude::Value, VM};

use crate::chnk::{put, take, Chnk};
use crate::lua_chnk::LuaChnk;

pub const MAGIC: &[u8; 4] = b"P64S";
pub const VERSION: u8 = 1;
/// The slot `stow(nil, v)` and `pull()` use.
pub const DEFAULT_SLOT: &str = "save";
/// The biggest a slot may be, encoded.
pub const MAX_BYTES: usize = 16 << 20;
/// The most a slot may inflate to.
const MAX_BODY: usize = 256 << 20;
const MAX_DEPTH: usize = 32;
pub const EXT: &str = "stow";

const NIL: u8 = 0;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const INT: u8 = 3;
const NUM: u8 = 4;
const STR: u8 = 5;
const TABLE: u8 = 6;
const CHNK: u8 = 7;
const VEC2: u8 = 8;
const VEC3: u8 = 9;
const VEC4: u8 = 10;

/// The running cart's slots, encoded. Shared by the main thread, which fills
/// it when a cart loads, and the Lua threads.
#[derive(Default)]
pub struct Saves {
    slots: parking_lot::RwLock<FxHashMap<String, Arc<Vec<u8>>>>,
}

impl Saves {
    pub fn get(&self, slot: &str) -> Option<Arc<Vec<u8>>> {
        self.slots.read().get(slot).cloned()
    }
    /// `None` forgets the slot.
    pub fn set(&self, slot: &str, data: Option<Arc<Vec<u8>>>) {
        match data {
            Some(d) => self.slots.write().insert(slot.to_string(), d),
            None => self.slots.write().remove(slot),
        };
    }
    pub fn clear(&self) {
        self.slots.write().clear();
    }
    /// Every slot, for the web's VM worker.
    pub fn all(&self) -> Vec<(String, Vec<u8>)> {
        self.slots
            .read()
            .iter()
            .map(|(k, v)| (k.clone(), v.to_vec()))
            .collect()
    }
    /// Replace everything with the `.stow` files in `dir`.
    pub fn load_dir(&self, dir: &Path) {
        let mut slots = self.slots.write();
        slots.clear();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(EXT) {
                continue;
            }
            let Some(slot) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if slot_name(Some(slot)).is_err() {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                slots.insert(slot.to_string(), Arc::new(bytes));
            }
        }
    }
}

/// A slot's name as given to `stow`/`pull`: short, and safe as a file name
/// everywhere. `None` is the default slot.
pub fn slot_name(slot: Option<&str>) -> Result<String, String> {
    let slot = slot.unwrap_or(DEFAULT_SLOT);
    let ok = !slot.is_empty()
        && slot.len() <= 32
        && slot
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if ok {
        Ok(slot.to_string())
    } else {
        Err(format!(
            "'{slot}' can't name a slot: use up to 32 of a-z, 0-9, _ and -"
        ))
    }
}

/// A folder name for a cart's saves, from the cart's name.
pub fn cart_folder(name: &str) -> String {
    let stem = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    // `town.game.png` and the folder `town` are the same game
    let stem = stem.split('.').next().unwrap_or(stem);
    let clean: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if clean.is_empty() {
        "game".to_string()
    } else {
        clean
    }
}

/// Where the engine keeps a cart's saves when the host leaves it to the
/// engine: the app's own storage on a phone (`asset::set_app_home`), the
/// user's data folder elsewhere.
pub fn default_dir(cart: &str) -> Option<PathBuf> {
    let base = match crate::asset::app_home() {
        Some(home) => home,
        None => dirs::data_dir()?.join("petrichor64"),
    };
    Some(base.join("saves").join(cart_folder(cart)))
}

/// Write a slot's file, or remove it. Written beside itself and renamed
/// over, so a save that fails leaves the old one.
pub fn write_slot(dir: &Path, slot: &str, data: Option<&[u8]>) -> std::io::Result<()> {
    let path = dir.join(format!("{slot}.{EXT}"));
    match data {
        Some(bytes) => {
            std::fs::create_dir_all(dir)?;
            let tmp = dir.join(format!("{slot}.{EXT}.tmp"));
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(&tmp, &path)
        }
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

pub fn encode(v: &Value) -> Result<Vec<u8>, String> {
    let mut body = vec![];
    write(v, &mut body, 0)?;
    let mut out = MAGIC.to_vec();
    out.push(VERSION);
    out.extend(miniz_oxide::deflate::compress_to_vec_zlib(&body, 6));
    if out.len() > MAX_BYTES {
        return Err(format!(
            "that's {} bytes saved, and a slot holds {MAX_BYTES}",
            out.len()
        ));
    }
    Ok(out)
}

fn write(v: &Value, out: &mut Vec<u8>, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "tables nested more than {MAX_DEPTH} deep (or one that holds itself)"
        ));
    }
    match v {
        Value::Nil => out.push(NIL),
        Value::Bool(false) => out.push(FALSE),
        Value::Bool(true) => out.push(TRUE),
        Value::Integer(i) => {
            out.push(INT);
            // zigzag, so small negatives stay small
            put(out, ((i << 1) ^ (i >> 63)) as u64);
        }
        Value::Number(n) => {
            out.push(NUM);
            out.extend_from_slice(&n.to_le_bytes());
        }
        Value::Infinity(neg) => {
            out.push(NUM);
            let n = if *neg { f64::NEG_INFINITY } else { f64::INFINITY };
            out.extend_from_slice(&n.to_le_bytes());
        }
        Value::String(s) => {
            out.push(STR);
            put(out, s.as_str().len() as u64);
            out.extend_from_slice(s.as_str().as_bytes());
        }
        Value::Vec2(v) => {
            out.push(VEC2);
            for f in [v.x, v.y] {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        Value::Vec3(v) => {
            out.push(VEC3);
            for f in [v.x, v.y, v.z] {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        Value::Vec4(v) => {
            out.push(VEC4);
            for f in [v.x, v.y, v.z, v.w] {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        Value::Table(t) => {
            let t = t.borrow();
            out.push(TABLE);
            let pairs: Vec<_> = t.iter().collect();
            put(out, pairs.len() as u64);
            for (k, v) in pairs {
                match k {
                    Value::String(_) | Value::Integer(_) | Value::Number(_) | Value::Bool(_) => {
                        write(&k, out, depth + 1)?
                    }
                    _ => return Err("a table key that isn't a string, number or boolean".into()),
                }
                write(v, out, depth + 1)?;
            }
        }
        Value::UserData(ud) => {
            let bytes = ud
                .borrow()
                .downcast_ref::<LuaChnk, _, _>(|c| Ok(c.data.encode()))
                .map_err(|_| "an entity, image or connection can't be saved".to_string())?;
            out.push(CHNK);
            put(out, bytes.len() as u64);
            out.extend(bytes);
        }
        _ => return Err("a function can't be saved".to_string()),
    }
    Ok(())
}

/// A saved slot back into a Lua value. `chnk` wraps a chunk as the userdata
/// this cart's `chnk()` makes.
pub fn decode<'v>(
    vm: &mut VM<'v>,
    mc: &Mutation<'v>,
    bytes: &[u8],
    chnk: &dyn Fn(Arc<Chnk>) -> LuaChnk,
) -> Result<Value<'v>, String> {
    if bytes.len() < 5 || &bytes[..4] != MAGIC {
        return Err("that isn't saved data".to_string());
    }
    if bytes[4] != VERSION {
        return Err(format!(
            "saved by version {} of the format, and this build reads version {VERSION}",
            bytes[4]
        ));
    }
    let body = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes[5..], MAX_BODY)
        .map_err(|_| "the saved data is damaged".to_string())?;
    let mut at = &body[..];
    read(vm, mc, &mut at, chnk, 0)
}

fn read<'v>(
    vm: &mut VM<'v>,
    mc: &Mutation<'v>,
    at: &mut &[u8],
    chnk: &dyn Fn(Arc<Chnk>) -> LuaChnk,
    depth: usize,
) -> Result<Value<'v>, String> {
    let short = || "the saved data ends early".to_string();
    if depth > MAX_DEPTH {
        return Err("the saved data nests too deep".to_string());
    }
    fn bytes<'a>(at: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        if n > at.len() {
            return None;
        }
        let (head, rest) = at.split_at(n);
        *at = rest;
        Some(head)
    }
    fn floats<const N: usize>(at: &mut &[u8]) -> Option<[f32; N]> {
        let mut out = [0.; N];
        for f in &mut out {
            *f = f32::from_le_bytes(bytes(at, 4)?.try_into().ok()?);
        }
        Some(out)
    }
    let tag = bytes(at, 1).ok_or_else(short)?[0];
    Ok(match tag {
        NIL => Value::Nil,
        FALSE => Value::Bool(false),
        TRUE => Value::Bool(true),
        INT => {
            let n = take(at).ok_or_else(short)?;
            Value::Integer(((n >> 1) as i64) ^ -((n & 1) as i64))
        }
        NUM => {
            let n = f64::from_le_bytes(bytes(at, 8).ok_or_else(short)?.try_into().unwrap());
            if n.is_infinite() {
                Value::Infinity(n < 0.)
            } else {
                Value::Number(n)
            }
        }
        STR => {
            let len = take(at).ok_or_else(short)? as usize;
            let s = std::str::from_utf8(bytes(at, len).ok_or_else(short)?)
                .map_err(|_| "the saved data has text that isn't text".to_string())?;
            vm.new_string(mc, s.to_string())
        }
        VEC2 => {
            let [x, y] = floats(at).ok_or_else(short)?;
            Value::Vec2(silt_lua::Vec2::new(x, y))
        }
        VEC3 => {
            let [x, y, z] = floats(at).ok_or_else(short)?;
            Value::Vec3(silt_lua::Vec3::new(x, y, z))
        }
        VEC4 => {
            let [x, y, z, w] = floats(at).ok_or_else(short)?;
            Value::Vec4(silt_lua::Vec4::new(x, y, z, w))
        }
        TABLE => {
            let count = take(at).ok_or_else(short)?;
            let mut t = vm.raw_table();
            for _ in 0..count {
                let k = read(vm, mc, at, chnk, depth + 1)?;
                let v = read(vm, mc, at, chnk, depth + 1)?;
                t.set(k, v);
            }
            vm.wrap_table(mc, t)
        }
        CHNK => {
            let len = take(at).ok_or_else(short)? as usize;
            let c = Chnk::decode(bytes(at, len).ok_or_else(short)?)?;
            vm.create_userdata(mc, chnk(Arc::new(c)))
        }
        _ => return Err("the saved data has something this build doesn't know".to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_names() {
        assert_eq!(slot_name(None).unwrap(), DEFAULT_SLOT);
        assert_eq!(slot_name(Some("world-2_a")).unwrap(), "world-2_a");
        for bad in ["", "Caps", "a/b", "..", "a.b", &"x".repeat(33)] {
            assert!(slot_name(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn cart_folders() {
        assert_eq!(cart_folder("/home/me/games/Town Two"), "town_two");
        assert_eq!(cart_folder("town.game.png"), "town");
        assert_eq!(cart_folder(""), "game");
        assert_eq!(cart_folder("../.."), "game");
    }

    #[test]
    fn slots_on_disk() {
        let dir = std::env::temp_dir().join(format!("p64-stow-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_slot(&dir, "a", Some(b"one")).unwrap();
        write_slot(&dir, "a", Some(b"two")).unwrap();
        write_slot(&dir, "b", Some(b"bee")).unwrap();
        std::fs::write(dir.join("Not A Slot.stow"), b"x").unwrap();
        std::fs::write(dir.join("other.txt"), b"x").unwrap();
        let saves = Saves::default();
        saves.set("stale", Some(Arc::new(vec![1])));
        saves.load_dir(&dir);
        assert_eq!(saves.get("a").unwrap().as_slice(), b"two");
        assert_eq!(saves.get("b").unwrap().as_slice(), b"bee");
        assert!(saves.get("stale").is_none());
        assert_eq!(saves.all().len(), 2);
        assert!(!dir.join("a.stow.tmp").exists());
        write_slot(&dir, "a", None).unwrap();
        write_slot(&dir, "a", None).unwrap();
        saves.load_dir(&dir);
        assert!(saves.get("a").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
