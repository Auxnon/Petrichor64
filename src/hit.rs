//! What `hit.all`, `hit.cell`, `hit.grid` and `hit.pair` find (guide/hit.md):
//! entities' colliders against each other, the world's tiles and other
//! entities' own. The geometry is `collide.rs`.
//!
//! All of it runs on the Lua thread, natively and in the web's worker alike:
//! the entities are the VM's own (`Ents`), the tiles a `TileCommand` away, and
//! the size of a model by name is shared through the `Rig` (`Boxes`). So a
//! query sees what the script has done up to that line, and waits on nothing
//! of main's.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::RwLock;

use glam::{ivec3, vec3, IVec3, Mat4, Vec3};
use rustc_hash::FxHashMap;
use silt_lua::userdata::UserDataWrapper;

use crate::collide::{self, Collider, Hit, TILE_SIZE};
use crate::lua_ent::LuaEnt;
use crate::tile::CHUNK_SIZE;
use crate::world::{World, WorldSender};

/// A model's box in its own space: low and high corner.
pub type ModelBox = (Vec3, Vec3);

/// The boxes of an instance's models by name, for colliders. A name that isn't
/// here has no mesh, and an entity made with it is a sprite; nor is `plane`,
/// which is one.
///
/// `mod()` puts its model's box in from the Lua thread, so a query on the next
/// line has it. Main puts in the ones it loads from files (`ModelManager`), and
/// on the web posts those to the workers (`since`, `HostToVm::Boxes`).
#[derive(Default)]
pub struct Boxes(RwLock<Table>);

#[derive(Default)]
struct Table {
    /// Name -> box, and the count of `set`s when it was put in.
    boxes: HashMap<String, (ModelBox, u64)>,
    sets: u64,
}

impl Boxes {
    fn table(&self) -> std::sync::RwLockWriteGuard<'_, Table> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, name: &str, b: ModelBox) {
        let mut t = self.table();
        t.sets += 1;
        let at = t.sets;
        t.boxes.insert(name.to_string(), (b, at));
    }

    pub fn remove(&self, name: &str) {
        self.table().boxes.remove(name);
    }

    pub fn clear(&self) {
        self.table().boxes.clear();
    }

    pub fn get(&self, name: &str) -> Option<ModelBox> {
        let t = self.0.read().unwrap_or_else(|e| e.into_inner());
        match t.boxes.get(name) {
            Some((b, _)) => Some(*b),
            None => (name == "cube").then(crate::model::cube_box),
        }
    }

    /// Those put in since `sent`, which moves up to now.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn since(&self, sent: &mut u64) -> Vec<(String, [f32; 3], [f32; 3])> {
        let t = self.0.read().unwrap_or_else(|e| e.into_inner());
        let from = std::mem::replace(sent, t.sets);
        if from == t.sets {
            return vec![];
        }
        t.boxes
            .iter()
            .filter(|(_, (_, at))| *at > from)
            .map(|(name, ((lo, hi), _))| (name.clone(), lo.to_array(), hi.to_array()))
            .collect()
    }
}

/// The entities a VM has made and not killed, oldest first. Handles on the
/// same entities main draws, or, on the web, that the worker streams to it.
#[derive(Clone, Default)]
pub struct Ents(Rc<RefCell<Kept>>);

#[derive(Default)]
struct Kept {
    ents: Vec<UserDataWrapper>,
    /// How long the list may get before the dead are looked for.
    sweep_at: usize,
}

fn alive(w: &UserDataWrapper) -> bool {
    w.downcast_ref::<LuaEnt, _, _>(|l| Ok(!l.is_dead()))
        .unwrap_or(false)
}

impl Ents {
    /// Keep a new entity. The dead go each time the list has doubled, so a
    /// script that spawns and kills all day without a query holds on to
    /// no more than it has alive.
    pub fn add(&self, ent: UserDataWrapper) {
        let mut kept = self.0.borrow_mut();
        if kept.ents.len() >= kept.sweep_at {
            kept.ents.retain(alive);
            kept.sweep_at = (kept.ents.len() * 2).max(64);
        }
        kept.ents.push(ent);
    }

    fn each(&self, mut f: impl FnMut(&LuaEnt)) {
        self.0.borrow_mut().ents.retain(|w| {
            w.downcast_ref::<LuaEnt, _, _>(|l| {
                if l.is_dead() {
                    return Ok(false);
                }
                f(l);
                Ok(true)
            })
            .unwrap_or(false)
        });
    }

    fn collider(&self, id: u64, boxes: &Boxes) -> Option<Collider> {
        let mut found = None;
        self.each(|l| {
            if l.get_id() == id {
                found = Some(collider_for(l, boxes));
            }
        });
        found
    }
}

/// World-space collider for entity `l` — the collision system's default
/// shape derivation, overrideable via `hit_shape`/`hit_size`/`hit_offset`
/// (see `guide/hit.md`). Rotation is deliberately ignored: only
/// `lua_ent::render_transform`'s position/offset/scale terms are applied.
///
/// Units: `pos`/`offset` (from `render_transform`) are already ×`TILE_SIZE`
/// (the engine's tile-to-world scale), as packed `Vertex._pos` are. A model's
/// box is in real units (`model::bounds_of` divides that packing back out), so
/// it needs the same ×`TILE_SIZE` again here.
pub fn collider_for(l: &LuaEnt, boxes: &Boxes) -> Collider {
    let (pos, offset, sz) = crate::lua_ent::render_transform(l);
    let model = boxes.get(&l.get_asset());
    let use_cyl = match l.hit_shape {
        1 => false,
        2 => true,
        _ => model.is_none(),
    };
    let v = |a: [f64; 3]| vec3(a[0] as f32, a[1] as f32, a[2] as f32);
    let given = (l.hit_size != [0., 0., 0.]).then(|| (v(l.hit_size), v(l.hit_offset)));
    let at = |center: Vec3| pos + sz * offset + sz * center * TILE_SIZE;

    if use_cyl {
        // No model data exists for a billboard plane to derive a size from;
        // assume a roughly unit-sized sprite. First-pass default, not final
        // art direction — override with hit_size as needed.
        let (size, center) = given.unwrap_or((Vec3::splat(0.5), Vec3::ZERO));
        Collider::Cyl {
            center: at(center),
            radius: size.x * sz.x.max(sz.y) * TILE_SIZE,
            half_height: size.z * sz.z * TILE_SIZE,
        }
    } else {
        let (half, center) = given.unwrap_or_else(|| {
            let (lo, hi) = model.unwrap_or_else(crate::model::cube_box);
            ((hi - lo) * 0.5, (hi + lo) * 0.5)
        });
        Collider::Box {
            center: at(center),
            half: sz * half * TILE_SIZE,
        }
    }
}

/// The world tile a world-space point is in.
fn cell_at(p: Vec3) -> IVec3 {
    (p / TILE_SIZE).floor().as_ivec3()
}

/// Every overlapping pair of entities. Broad phase: entities are bucketed by
/// the tile chunk their collider's center is in, and only pairs in the same
/// bucket are tested. A chunk is 512 world units an axis, far larger than any
/// collider likely to be in this engine, so missing a pair that straddles a
/// chunk's border is an accepted simplification; see `guide/hit.md`.
pub fn all(ents: &Ents, boxes: &Boxes) -> Vec<(u64, u64, Hit)> {
    let mut list = vec![];
    let mut buckets: FxHashMap<IVec3, Vec<usize>> = FxHashMap::default();
    ents.each(|l| {
        let c = collider_for(l, boxes);
        let key = cell_at(c.center()).div_euclid(IVec3::splat(CHUNK_SIZE));
        buckets.entry(key).or_default().push(list.len());
        list.push((l.get_id(), c));
    });
    let mut out = vec![];
    for near in buckets.values() {
        for (i, &a) in near.iter().enumerate() {
            for &b in &near[i + 1..] {
                if let Some(hit) = collide::test(&list[a].1, &list[b].1) {
                    out.push((a, b, hit));
                }
            }
        }
    }
    // oldest first, not as the buckets happen to be hashed
    out.sort_unstable_by_key(|&(a, b, _)| (a, b));
    out.into_iter()
        .map(|(a, b, hit)| (list[a].0, list[b].0, hit))
        .collect()
}

/// Every world tile entity `id`'s collider overlaps.
pub fn cell(ents: &Ents, boxes: &Boxes, tiles: &WorldSender, id: u64) -> Vec<(IVec3, Hit)> {
    let Some(c) = ents.collider(id, boxes) else {
        return vec![];
    };
    let (lo, hi) = c.aabb();
    World::solid(tiles, cell_at(lo), cell_at(hi))
        .into_iter()
        .filter_map(|p| Some((p, collide::test(&c, &collide::tile_box(p.x, p.y, p.z))?)))
        .collect()
}

/// Every tile of any *other* entity's own grid that entity `id`'s collider
/// overlaps, with its owner. A grid turns and moves with its owner but doesn't
/// take its `size`/`scale` (see `collide::test_grid`).
pub fn grid(ents: &Ents, boxes: &Boxes, id: u64) -> Vec<(u64, IVec3, Hit)> {
    let Some(c) = ents.collider(id, boxes) else {
        return vec![];
    };
    let mut out = vec![];
    ents.each(|l| {
        let Some(grid) = l.grid.as_ref().filter(|_| l.get_id() != id) else {
            return;
        };
        let pos = vec3(l.x as f32, l.y as f32, l.z as f32) * TILE_SIZE;
        let turned = Mat4::from_translation(pos) * Mat4::from_quat(l.quat());
        for (x, y, z, hit) in collide::test_grid(&c, &turned, grid) {
            out.push((l.get_id(), ivec3(x, y, z), hit));
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(id: u64, asset: &str, x: f64) -> LuaEnt {
        LuaEnt::new(id, asset.into(), x, 0., 0., 1.)
    }

    fn unit() -> ModelBox {
        (Vec3::splat(-0.5), Vec3::splat(0.5))
    }

    #[test]
    fn a_model_is_a_box_its_own_size_and_a_sprite_a_cylinder() {
        let boxes = Boxes::default();
        boxes.set("ship", (vec3(-2., -1., 0.), vec3(2., 1., 3.)));
        match collider_for(&ent(1, "ship", 1.), &boxes) {
            Collider::Box { center, half } => {
                assert_eq!(center, vec3(16., 0., 24.));
                assert_eq!(half, vec3(32., 16., 24.));
            }
            c => panic!("{c:?}"),
        }
        for sprite in ["plane", "face"] {
            assert!(matches!(
                collider_for(&ent(1, sprite, 0.), &boxes),
                Collider::Cyl { radius, .. } if radius == 8.
            ));
        }
        assert!(matches!(collider_for(&ent(1, "cube", 0.), &boxes), Collider::Box { .. }));
    }

    #[test]
    fn pairs_come_oldest_first_and_without_the_dead() {
        let boxes = Boxes::default();
        boxes.set("b", unit());
        let ents = Ents::default();
        for id in 1..=4 {
            // 1, 2 and 3 in a pile, 4 far off
            let mut e = ent(id, "b", if id == 4 { 100. } else { id as f64 * 0.1 });
            if id == 2 {
                e.kill();
            }
            ents.add(UserDataWrapper::new(e));
        }
        ents.add(UserDataWrapper::new(ent(5, "b", 0.)));
        let ids: Vec<_> = all(&ents, &boxes).iter().map(|(a, b, _)| (*a, *b)).collect();
        assert_eq!(ids, [(1, 3), (1, 5), (3, 5)]);
        assert_eq!(ents.0.borrow().ents.len(), 4, "the dead one is let go");
    }

    #[test]
    fn spawning_and_killing_without_a_query_keeps_nothing() {
        let ents = Ents::default();
        for id in 0..10_000 {
            let mut e = ent(id, "b", 0.);
            e.kill();
            ents.add(UserDataWrapper::new(e));
        }
        assert!(ents.0.borrow().ents.len() <= 64);
    }

    #[test]
    fn boxes_are_sent_on_once() {
        let boxes = Boxes::default();
        let mut sent = 0;
        boxes.set("a", unit());
        assert_eq!(boxes.since(&mut sent).len(), 1);
        assert!(boxes.since(&mut sent).is_empty());
        boxes.set("a", unit());
        boxes.set("b", unit());
        assert_eq!(boxes.since(&mut sent).len(), 2);
    }
}
