#[cfg(feature = "silt")]
#[allow(unused_imports)]
use crate::silt_str::{lstr, TableStr};

use glam::{vec3, Vec3};

#[cfg(feature = "puc_lua")]
use mlua::{Function, UserData, UserDataFields, UserDataMethods, Value::Nil};
#[cfg(feature = "picc")]
use piccolo::{Function, Value::Nil, Value::UserData};
#[cfg(feature = "silt")]
use silt_lua::userdata::{UserData, UserDataFields, UserDataMethods};
use silt_lua::value::Value;
use silt_lua::LuaError;

//REMEMBER, setting the ent to dirty will hit the entity manager so fast then any other values changed even on the enxt line will be overlooked. The main thread is THAT much faster...
// Serialize/Deserialize let a LuaEnt cross the wasm web-worker postMessage
// boundary (the Spawn message) — see worker_protocol.rs.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct LuaEnt {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub rot_x: f64,
    pub rot_y: f64,
    pub rot_z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub scale: f64,
    id: u64, // pub uuid: String,
    asset: String,
    // ent: Option<Ent>,
    tex: String,
    anim: bool,
    dirty: bool,
    flags: u8,
    pub flipped: bool,
    pub parent: Option<u64>, // pub children: Option<Vec<Arc<Mutex<LuaEnt>>>>,
    pub bundle_id: u8,
    /// Per-axis size multiplier on top of `scale`, so entities can be
    /// rectangular prisms (a piano key, a wall) not just uniform cubes.
    pub size: [f64; 3],
    pub offset: [f64; 3], // pub meta: mlua::Table,
    // pub sender: Option<Sender<(u8, MainCommmand)>>,
    // pub cloned: bool,
    /// Collider shape override for the collision system (`hit.*`, `ent:hit`):
    /// 0 = auto (cylinder for a billboard sprite, baked model AABB otherwise),
    /// 1 = box, 2 = cylinder. See `guide/hit.md`.
    pub hit_shape: u8,
    /// Collider half-extents override, local space: `(x, y, z)` for a box, or
    /// `(radius, radius, half_height)` for a cylinder. `[0,0,0]` (the default)
    /// means "use the computed default" instead of this override.
    pub hit_size: [f64; 3],
    /// Collider center offset override, local space, on top of `hit_size`.
    pub hit_offset: [f64; 3],
    /// Vertex-colour tint, rgba 0..1 — multiplies the entity's shaded output.
    /// Default `[1,1,1,1]` (opaque white) is a no-op. See `guide/entity.md`.
    pub tint: [f64; 4],
    /// Draw at the texture's own colours: no lighting, no fog. For UI that
    /// lives in the 3D scene (an editor's panels, signage). See guide/entity.md.
    #[serde(default)]
    pub unlit: bool,
    /// Where the `make` call that created this entity sits in the app's
    /// source: chunk name, then the call's first line and column (1-based).
    /// For editors (`app.ents`); nothing in the engine reads it.
    #[serde(default)]
    pub origin: Option<(String, u32, u32)>,
    /// Shade in this many flat bands, mixed by an ordered (Bayer) dither in
    /// screen space, for a retro look; 0 (the default) shades smoothly. The
    /// fraction, times 64, is the dither's cell size in the scene's pixels
    /// (0 means 1: the engine's own resolution).
    /// See guide/entity.md.
    #[serde(default)]
    pub dither: f64,
    /// Lit by its own lamp, fixed to the camera up and to the left of the eye,
    /// with this much ambient fill, instead of the scene's light; 0 (the
    /// default) is off. For an editor's model, shaded the same over any app.
    #[serde(default)]
    pub headlamp: f64,
    /// Screen-door opacity, 0..1: below 1, that share of its pixels is drawn,
    /// in an ordered (Bayer) pattern, the rest left out, so what's behind
    /// shows through. 1 (the default) is solid. See guide/entity.md.
    #[serde(default = "solid")]
    pub door: f64,
    /// For a sprite: draw each texel exactly this many window pixels square,
    /// on the pixel grid, over the finished scene (crisp.rs); 0 (the default)
    /// is off. See guide/entity.md.
    #[serde(default)]
    pub crisp: f64,
    /// This entity's own tile grid, if it has one — set by calling `tile`/
    /// `ent:tile(...)` on a grid-less entity, which lazily creates one (see
    /// `TileGrid`, `guide/entity.md`). `Box` keeps this off the common
    /// (grid-less) `LuaEnt` clone path; `None` is one pointer, no allocation.
    pub grid: Option<Box<crate::tile_grid::TileGrid>>,
    /// Skeletal animation state; `None` until `anim`/`bone` is used on an
    /// entity whose model has a skeleton.
    #[serde(default)]
    pub skel: Option<crate::skeleton::SkelState>,
    /// The joint of `parent`'s skeleton this entity rides (`lot(parent, child,
    /// "bone")`); empty rides the parent entity itself.
    #[serde(default)]
    pub bone: String,
    /// Skinned with `parent`'s pose instead of its own (`lot(parent, child,
    /// true)`): clothes on a body.
    #[serde(default)]
    pub wear: bool,
    /// Rotation order. Off: `rz`, then `ry`, then `rx`, each about the world's
    /// axes (the engine's first convention). On: roll `rx`, pitch `ry`, then
    /// heading `rz` last, so a turned body tips about its own axes.
    #[serde(default)]
    pub zyx: bool,
}
pub mod lua_ent_flags {
    // pub const None: u8 = 0b0;
    pub const TEX: u8 = 0b1;
    pub const ASSET: u8 = 0b10;
    pub const DEAD: u8 = 0b100;
}

/// World-space position, local-space pivot offset, and per-axis scale for
/// entity `lua` — the shared subset of `Ent::build_meta`'s transform (used
/// there, with rotation, in the headed-only `ent.rs`) and of the collision
/// system's default collider (`ent_manager::collider_for`, `collide.rs`,
/// which deliberately ignores rotation — see `guide/hit.md`). Lives here
/// rather than in `ent.rs` because collision must work in a headless build
/// too, and `ent.rs`/`Ent` are `#[cfg(feature = "headed")]`-only. Position
/// and offset are both ×16 to match every other world-space quantity in the
/// engine (tile positions, `Chunk` cells); `size` folds `lua.scale` in.
pub fn render_transform(lua: &LuaEnt) -> (Vec3, Vec3, Vec3) {
    let pos = vec3(lua.x as f32, lua.y as f32, lua.z as f32) * 16.;
    let offset = vec3(
        lua.offset[0] as f32,
        lua.offset[1] as f32,
        lua.offset[2] as f32,
    ) * 16.;
    let s: f32 = lua.scale as f32;
    // Per-axis size lets entities be rectangular prisms, not just cubes.
    let sz = vec3(
        s * lua.size[0] as f32,
        s * lua.size[1] as f32,
        s * lua.size[2] as f32,
    );
    (pos, offset, sz)
}

// #[cfg(feature = "silt")]
// impl UserData for LuaEnt {
//     fn by_meta_method<'a>(
//         &mut self,
//         lua: &mut Lua,
//         method: MetaMethod,
//         inputs: Value<'a>,
//     ) -> Result<Value<'a>> {
//         match method {
//             MetaMethod::ToString => Ok(Value::String(format!(
//                 "[entity {}]",
//                 inputs.get::<LuaEnt>()?.get_id()
//             ))),
//             _ => Ok(Value::Nil),
//         }
//     }
// }

/// The entity's model matrix in the renderer's packed (x16) space. Shared by
/// `Ent::build_meta` and the Lua side (`ent:bone`) so both agree.
pub fn entity_matrix(lua: &LuaEnt) -> glam::Mat4 {
    use glam::Mat4;
    let (pos, offset, sz) = render_transform(lua);
    Mat4::from_translation(pos)
        * Mat4::from_scale(sz)
        * Mat4::from_quat(lua.quat())
        * Mat4::from_translation(offset)
}

/// Read up to three numbers from a `{a, b, c}` table.
fn vec3_arg(v: &Value) -> Option<[f32; 3]> {
    if let Value::Table(t) = v {
        // explicit: this file imports std::borrow::Borrow
        let t = silt_lua::gc_arena::lock::RefLock::borrow(&**t);
        let mut out = [0f32; 3];
        for (i, o) in out.iter_mut().enumerate() {
            if let Some(n) = t.getn(i + 1) {
                *o = n.into();
            }
        }
        return Some(out);
    }
    None
}

macro_rules! safe_unwrap {
    ($ud:ident) => {
        if let Some(ud) = $ud {
            ud
        } else {
            return Err(LuaError::UDBadCast);
        }
    };
}
// #[cfg(feature = "puc_lua")]
impl UserData for LuaEnt {
    // fn to_string(&self) -> String {
    //     let t = String::from("ent");
    //     return t;
    // }
    fn type_name() -> &'static str {
        "ent"
    }
    fn get_id(&self) -> usize {
        0
    }

    fn add_methods<'lua, M: UserDataMethods<'lua, Self>>(methods: &mut M) {
        methods.add_meta_method("__tostring", |_, mc, this_res, _: ()| {
            let this = safe_unwrap!(this_res);
            Ok(lstr(mc, format!("[entity {}]", this.get_id())))
        });
        methods.add_meta_method("__concat", |_, mc, this_res, _: ()| {
            let this = safe_unwrap!(this_res);
            Ok(lstr(mc, format!("[entity {}]", this.get_id())))
        });
        methods.add_method_mut("pos", |_, _, this_res, p: (f64, f64, f64)| {
            let this = safe_unwrap!(this_res);
            this.x = p.0;
            this.y = p.1;
            this.z = p.2;

            Ok(Value::Nil)
        });

        methods.add_method_mut(
            "anim",
            |_,
             _,
             this_res,
             (tex, force, speed, fade, once): (
                String,
                Option<bool>,
                Option<f64>,
                Option<f64>,
                Option<bool>,
            )| {
                let this = safe_unwrap!(this_res);
                let force = force.unwrap_or(false);
                // A clip of the entity's skeleton takes precedence over a sprite
                // animation of the same name; "" returns to the rest pose.
                let rig = crate::skeleton::vm_rig();
                if let Some(sk) = rig.lookup(&this.asset) {
                    let clip = tex.to_lowercase();
                    if clip.is_empty() || sk.clip_index(&clip).is_some() {
                        let st = this.skel.get_or_insert_with(Default::default);
                        if st.clip != clip || force {
                            // the outgoing clip keeps its own speed under the fade
                            st.play(clip, rig.clock(), fade.unwrap_or(0.) as f32);
                        }
                        if let Some(sp) = speed {
                            st.speed = sp as f32;
                        }
                        if let Some(once) = once {
                            st.looped = !once;
                        }
                        return Ok(Value::Bool(true));
                    }
                }
                if tex != this.tex || force {
                    this.dirty = true;
                    this.tex = tex;
                }
                this.anim = true;

                Ok(Value::Bool(true))
            },
        );

        // ent:bone(name) -> {x, y, z, rx, ry, rz} or nil: the bone's world
        // position (tile units) and its current override rotation.
        // ent:bone(name, {rx, ry, rz}, {x, y, z}?) sets an override in the
        // bone's local space, on top of the playing clip; `false` clears it.
        methods.add_method_mut(
            "bone",
            |vm, mc, this_res, (name, rot, pos): (String, Option<Value>, Option<Value>)| {
                let this = safe_unwrap!(this_res);
                let rig = crate::skeleton::vm_rig();
                let Some(sk) = rig.lookup(&this.asset) else {
                    return Ok(Value::Nil);
                };
                let Some(index) = sk.joint_index(&name) else {
                    return Ok(Value::Nil);
                };
                match &rot {
                    Some(Value::Bool(false)) => {
                        if let Some(st) = this.skel.as_mut() {
                            st.set_bone(&name, None);
                        }
                    }
                    Some(r) => {
                        let st = this.skel.get_or_insert_with(Default::default);
                        let mut o = st.bone(&name).unwrap_or_default();
                        if let Some(r) = vec3_arg(r) {
                            o.rot = r;
                        }
                        if let Some(p) = pos.as_ref().and_then(vec3_arg) {
                            o.pos = p;
                        }
                        st.set_bone(&name, Some(o));
                    }
                    None => {}
                }
                let st = this.skel.clone().unwrap_or_default();
                let to_world = crate::skeleton::unpacked(entity_matrix(this));
                let g = st.pose(&sk, rig.clock(), &to_world);
                let (_, q, world) = (to_world * g[index]).to_scale_rotation_translation();
                let o = st.bone(&name).unwrap_or_default();
                let mut t = vm.raw_table();
                t.set_str(mc, "x", world.x as f64);
                t.set_str(mc, "y", world.y as f64);
                t.set_str(mc, "z", world.z as f64);
                t.set_str(mc, "rx", o.rot[0] as f64);
                t.set_str(mc, "ry", o.rot[1] as f64);
                t.set_str(mc, "rz", o.rot[2] as f64);
                t.set_str(mc, "qx", q.x as f64);
                t.set_str(mc, "qy", q.y as f64);
                t.set_str(mc, "qz", q.z as f64);
                t.set_str(mc, "qw", q.w as f64);
                Ok(vm.wrap_table(mc, t))
            },
        );

        // ent:ik(bone, {x, y, z}, chain?, weight?): reverse kinematics. Turns
        // the `chain` joints above `bone` (2: a limb) so the bone reaches that
        // world point, on top of the clip and overrides. It holds until set
        // again or cleared with ent:ik(bone, false); ent:ik(false) clears all.
        methods.add_method_mut(
            "ik",
            |_,
             _,
             this_res,
             (name, target, chain, weight): (Value, Option<Value>, Option<f64>, Option<f64>)| {
                let this = safe_unwrap!(this_res);
                let name = match name {
                    Value::String(s) => s.to_string(),
                    _ => {
                        if let Some(st) = this.skel.as_mut() {
                            st.reach.clear();
                        }
                        return Ok(Value::Bool(true));
                    }
                };
                let known = crate::skeleton::vm_rig()
                    .lookup(&this.asset)
                    .is_some_and(|sk| sk.joint_index(&name).is_some());
                if !known {
                    return Ok(Value::Bool(false));
                }
                match target.as_ref().and_then(vec3_arg) {
                    Some(target) => {
                        let st = this.skel.get_or_insert_with(Default::default);
                        st.set_reach(
                            &name,
                            Some(crate::skeleton::Reach {
                                bone: name.clone(),
                                target,
                                chain: chain.unwrap_or(2.).clamp(1., 16.) as u8,
                                weight: weight.unwrap_or(1.) as f32,
                            }),
                        );
                    }
                    None => {
                        if let Some(st) = this.skel.as_mut() {
                            st.set_reach(&name, None);
                        }
                    }
                }
                Ok(Value::Bool(true))
            },
        );

        methods.add_method_mut("copy", |lua, mc, this_res, _: ()| {
            let this = safe_unwrap!(this_res);
            let ent = this.clone();
            // let wrapped = std::sync::Arc::new(std::sync::Mutex::new(ent));
            let wrapped = lua.create_userdata(mc, ent);
            let arr = vec![wrapped.clone()];
            if let Some(Value::NativeFunction(v)) = lua.globals.borrow().get_str("_make") {
                let _ = v.f.call(lua, mc, &arr);
            }

            // if let Ok(fun) = lua.globals).get::<&str, Function>("_make") {
            //     fun.call(wrapped.clone())?;
            // }
            //

            Ok(wrapped)
        });

        methods.add_method_mut("kill", |_, _, this, ()| Ok(this.unwrap().kill()));

        // This entity's own tile grid — mirrors the world's tile() native
        // (command.rs) exactly, just scoped
        // to `self.grid` instead of the world. True colon methods (not a
        // bridge to a channel-backed native): the grid lives on `self`, so
        // there's no main-thread state to reach across to, the same reason
        // `LuaImg`'s `fill`/`rect`/etc. work as plain colon methods. See
        // guide/entity.md and guide/hit.md.
        methods.add_method_mut(
            "tile",
            |_,
             mc,
             this_res,
             args: (Value, Value, Value, Value, Value, Value, Value)| {
                let [asset, a, b, c, d, e, f] = crate::command::spread_point(args);
                let this = safe_unwrap!(this_res);
                let int = |v: &Value| match v {
                    Value::Integer(i) => Some(*i as i32),
                    Value::Number(f) if f.is_finite() => Some(f.floor() as i32),
                    _ => None,
                };
                let bad = |m: &str| LuaError::Custom(m.to_string());
                // ent:tile(x, y, z): a number first reads the cell
                if let Some(x) = int(&asset) {
                    let (Some(y), Some(z)) = (int(&a), int(&b)) else {
                        return Err(bad("tile: reading a cell takes x, y, z"));
                    };
                    return Ok(match this.grid.as_ref().and_then(|g| g.get_tile(x, y, z)) {
                        Some((name, _)) => lstr(mc, name),
                        None => Value::Nil,
                    });
                }
                let clears = match &asset {
                    Value::Nil | Value::Bool(false) => true,
                    Value::String(s) => s.to_string().is_empty(),
                    _ => false,
                };
                let (Some(x), Some(y), Some(z)) = (int(&a), int(&b), int(&c)) else {
                    // ent:tile(): every tile of the grid goes
                    if clears && matches!((&a, &b, &c), (Value::Nil, Value::Nil, Value::Nil)) {
                        if let Some(grid) = this.grid.as_mut() {
                            grid.clear();
                        }
                        return Ok(Value::Nil);
                    }
                    return Err(bad("tile: a place takes x, y, z"));
                };
                let rot = int(&d).map(|r| r as u8);
                let grid = this
                    .grid
                    .get_or_insert_with(|| Box::new(crate::tile_grid::TileGrid::new()));
                // ent:tile(nil, x, y, z, w, h, d): a box of cells emptied
                if clears {
                    if let (Some(w), Some(h), Some(dd)) = (int(&d), int(&e), int(&f)) {
                        let hole = crate::command::clear_box(w, h, dd).map_err(LuaError::Custom)?;
                        for (off, _, _) in hole.cells() {
                            grid.set_tile(String::new(), 0, x + off.x, y + off.y, z + off.z);
                        }
                        return Ok(Value::Nil);
                    }
                }
                let name = match asset {
                    Value::Table(region) => {
                        let batch = crate::command::tile_batch(
                            &region.borrow(),
                            glam::ivec3(x, y, z),
                            rot.unwrap_or(0),
                        )
                        .map_err(|e| LuaError::Custom(e))?;
                        for &(name, r, pos) in &batch.cells {
                            grid.set_tile(batch.names[name as usize].clone(), r, pos.x, pos.y, pos.z);
                        }
                        return Ok(Value::Nil);
                    }
                    Value::UserData(ud) => {
                        let chnk = ud
                            .borrow()
                            .downcast_ref::<crate::lua_chnk::LuaChnk, _, _>(|c| Ok(c.data.clone()))
                            .map_err(|_| {
                                LuaError::Custom(
                                    "tile: that isn't a tile name, a region or a chnk".to_string(),
                                )
                            })?;
                        for (off, cell, r) in chnk.cells() {
                            let name = chnk.name(cell).unwrap_or_default().to_string();
                            grid.set_tile(name, r, x + off.x, y + off.y, z + off.z);
                        }
                        return Ok(Value::Nil);
                    }
                    Value::String(s) => s.to_string(),
                    _ => String::new(),
                };
                grid.set_tile(name, rot.unwrap_or(0), x, y, z);
                Ok(Value::Nil)
            },
        );

        // ent:ray(name, from, dir, grid?): the first tile of this entity's
        // grid on a ray, as a grid cell. The ray is in world space and moved
        // into the grid's (translation and rotation, no scale: see
        // `ent_manager::push_grid_ent`); a trailing `true` says it is in
        // grid space already.
        methods.add_method_mut(
            "ray",
            |_lua, _mc, this_res, (name, a, b, c, d, e, f): (Value, Value, Value, Value, Value, Value, Value)| {
                let this = safe_unwrap!(this_res);
                let bad = |m: &str| LuaError::Custom(m.to_string());
                let name = match name {
                    Value::String(s) if !s.to_string().is_empty() => Some(s.to_string()),
                    _ => None,
                };
                let args = [a, b, c, d, e, f];
                let (mut from, used) = crate::command::point_arg(&args, true).ok_or_else(|| {
                    bad("ent:ray needs a start: x, y, z, a vector or another entity")
                })?;
                let (mut dir, took) = crate::command::point_arg(&args[used..], false)
                    .ok_or_else(|| bad("ent:ray needs a direction: dx, dy, dz or a vector"))?;
                let local = matches!(args.get(used + took), Some(Value::Bool(true)));
                if !local {
                    let back = this.quat().as_dquat().inverse();
                    from = back * (from - glam::dvec3(this.x, this.y, this.z));
                    dir = back * dir;
                }
                let Some(grid) = &this.grid else {
                    return Ok(Value::Nil);
                };
                let cells = crate::world::cells_on_ray(from, dir, 100);
                Ok(match grid.first_among(name.as_deref(), &cells) {
                    Some(v) => crate::command::cell_value(v),
                    None => Value::Nil,
                })
            },
        );
    }

    fn add_fields<'lua, F: UserDataFields<'lua, Self>>(fields: &mut F) {
        fields.add_field_method_get("x", |_, _, this| this.x);
        fields.add_field_method_set("x", |_, _, this: &mut Self, x: f64| this.x = x);

        fields.add_field_method_get("y", |_, _, this| this.y);
        fields.add_field_method_set("y", |_, _, this, y: f64| this.y = y);

        fields.add_field_method_get("z", |_, _, this| this.z);
        fields.add_field_method_set("z", |_, _, this, z: f64| this.z = z);

        fields.add_field_method_get("rx", |_, _, this| this.rot_x);
        fields.add_field_method_get("ry", |_, _, this| this.rot_y);
        fields.add_field_method_get("rz", |_, _, this| this.rot_z);

        fields.add_field_method_set("rz", |_, _, this, rot_z: f64| this.rot_z = rot_z);
        fields.add_field_method_set("ry", |_, _, this, rot_y: f64| this.rot_y = rot_y);
        fields.add_field_method_set("rx", |_, _, this, rot_x: f64| this.rot_x = rot_x);

        fields.add_field_method_get("vx", |_, _, this| this.vx);
        fields.add_field_method_set("vx", |_, _, this, vx: f64| this.vx = vx);
        fields.add_field_method_get("vy", |_, _, this| this.vy);
        fields.add_field_method_set("vy", |_, _, this, vy: f64| this.vy = vy);
        fields.add_field_method_get("vz", |_, _, this| this.vz);
        fields.add_field_method_set("vz", |_, _, this, vz: f64| this.vz = vz);

        fields.add_field_method_get("flipped", |_, _, this| this.flipped);
        fields.add_field_method_get("zyx", |_, _, this| this.zyx);
        fields.add_field_method_set("zyx", |_, _, this, zyx: bool| this.zyx = zyx);

        // Joint names of the model's skeleton (empty if it has none).
        fields.add_field_method_get("bones", |_, mc, this| {
            crate::skeleton::vm_rig()
                .lookup(&this.asset)
                .map(|sk| {
                    sk.joints
                        .iter()
                        .map(|j| lstr(mc, j.name.as_str()))
                        .collect::<Vec<Value>>()
                })
                .unwrap_or_default()
        });
        fields.add_field_method_set("flipped", |_, _, this, flipped: bool| {
            this.flipped = flipped
        });

        fields.add_field_method_get("offset", |_, _, this| Ok(this.offset));
        fields.add_field_method_set("offset", |_, _, this, offset: [f64; 3]| {
            Ok(this.offset = offset)
        });

        // Per-axis size (x, y, z) for rectangular-prism entities.
        fields.add_field_method_get("size", |_, _, this| Ok(this.size));
        fields.add_field_method_set("size", |_, _, this, size: [f64; 3]| Ok(this.size = size));

        // Collider override for the collision system — see guide/hit.md.
        fields.add_field_method_get("hit_shape", |_, _, this| Ok(this.hit_shape));
        fields.add_field_method_set("hit_shape", |_, _, this, hit_shape: u8| {
            Ok(this.hit_shape = hit_shape)
        });
        fields.add_field_method_get("hit_size", |_, _, this| Ok(this.hit_size));
        fields.add_field_method_set("hit_size", |_, _, this, hit_size: [f64; 3]| {
            Ok(this.hit_size = hit_size)
        });
        fields.add_field_method_get("hit_offset", |_, _, this| Ok(this.hit_offset));
        fields.add_field_method_set("hit_offset", |_, _, this, hit_offset: [f64; 3]| {
            Ok(this.hit_offset = hit_offset)
        });

        // Vertex-colour tint, rgba 0..1 — see guide/entity.md.
        fields.add_field_method_get("tint", |_, _, this| Ok(this.tint));
        fields.add_field_method_set("tint", |_, _, this, tint: [f64; 4]| Ok(this.tint = tint));
        fields.add_field_method_get("unlit", |_, _, this| Ok(this.unlit));
        fields.add_field_method_set("unlit", |_, _, this, unlit: bool| Ok(this.unlit = unlit));
        fields.add_field_method_get("dither", |_, _, this| Ok(this.dither));
        fields.add_field_method_set("dither", |_, _, this, dither: f64| Ok(this.dither = dither.max(0.)));
        fields.add_field_method_get("headlamp", |_, _, this| Ok(this.headlamp));
        fields.add_field_method_set("headlamp", |_, _, this, a: f64| Ok(this.headlamp = a.clamp(0., 1.)));
        fields.add_field_method_get("door", |_, _, this| Ok(this.door));
        fields.add_field_method_set("door", |_, _, this, d: f64| Ok(this.door = d.clamp(0., 1.)));

        // Whole pixels only: anything on is at least one.
        fields.add_field_method_get("crisp", |_, _, this| Ok(this.crisp));
        fields.add_field_method_set("crisp", |_, _, this, n: f64| {
            this.crisp = if n > 0. { n.round().max(1.) } else { 0. };
            Ok(())
        });

        fields.add_field_method_set("scale", |_, _, this, scale: f64| Ok(this.scale = scale));

        fields.add_field_method_get("id", |_, _, this| Ok(this.id));
        fields.add_field_method_get("tex", |_, mc, this| Ok(lstr(mc, this.tex.as_str())));
        fields.add_field_method_set("tex", |_, _, this, tex: String| {
            if this.tex != tex {
                this.tex = tex;
                this.dirty = true;
                this.flags |= lua_ent_flags::TEX;
            } else if this.anim {
                this.anim = false;
                this.dirty = true;
                this.flags |= lua_ent_flags::TEX;
            }
            Ok(())
        });
        fields.add_field_method_get("asset", |_, mc, this| Ok(lstr(mc, this.asset.as_str())));
        fields.add_field_method_set("asset", |_, _, this, asset: String| {
            if this.asset != asset {
                this.asset = asset;
                this.flags |= lua_ent_flags::ASSET;
                this.dirty = true;
            }
            Ok(())
        });
    }
}

// impl Drop for LuaEnt {
//     fn drop(&mut self) {
//         println!("dropping lua ent {} && cloned is {}", self.id, self.cloned);
//         self.dirty = true;
//         self.dead = true;
//     }
// }
// impl serde::Serialize for LuaEnt {
//     fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
//     where
//         S: serde::Serializer {
//         todo!()
//     }
// }

impl LuaEnt {
    // pub fn empty() -> LuaEnt {
    //     LuaEnt {
    //         x: 0.,
    //         y: 0.,
    //         z: 0.,
    //         rot_x: 0.,
    //         rot_y: 0.,
    //         rot_z: 0.,
    //         vx: 0.,
    //         vy: 0.,
    //         vz: 0.,
    //         id: 0,
    //         scale: 1.,
    //         // ent: None,
    //         asset: String::new(),
    //         tex: String::new(),
    //         dirty: false,
    //         anim: false,
    //         dead: false,
    //         flipped: false,
    //         parent: None, // children: None,
    //         bundle_id: 0,
    //     }
    // }

    pub fn new(
        // sender: Sender<(u8, MainCommmand)>,
        id: u64,
        asset: String,
        x: f64,
        y: f64,
        z: f64,
        scale: f64,
    ) -> LuaEnt {
        LuaEnt {
            // sender: Some(sender),
            id,
            x,
            y,
            z,
            rot_x: 0.,
            rot_y: 0.,
            rot_z: 0.,
            vx: 0.,
            vy: 0.,
            vz: 0.,
            scale,
            // ent: None,
            asset,
            tex: String::new(),
            dirty: false,
            anim: false,
            flipped: false,
            parent: None, // children: None,
            bundle_id: 0,
            size: [1., 1., 1.],
            offset: [0., 0., 0.], // meta: mlua::Table::new(),
            flags: 0,
            // cloned: false,
            hit_shape: 0,
            hit_size: [0., 0., 0.],
            hit_offset: [0., 0., 0.],
            tint: [1., 1., 1., 1.],
            unlit: false,
            origin: None,
            dither: 0.,
            headlamp: 0.,
            door: 1.,
            crisp: 0.,
            grid: None,
            skel: None,
            bone: String::new(),
            wear: false,
            zyx: false,
        }
    }
    /// The entity's rotation, by its rotation order (see `zyx`).
    pub fn quat(&self) -> glam::Quat {
        let (x, y, z) = (self.rot_x as f32, self.rot_y as f32, self.rot_z as f32);
        if self.zyx {
            glam::Quat::from_euler(glam::EulerRot::ZYX, z, y, x)
        } else {
            glam::Quat::from_euler(glam::EulerRot::XYZ, x, y, z)
        }
    }
    /// Ride `parent` (`lot`): its joint `bone` if named, and in its pose if
    /// `wear`. `None` lets go.
    pub fn attach(&mut self, parent: Option<u64>, bone: String, wear: bool) {
        self.parent = parent;
        self.bone = bone;
        self.wear = wear;
    }
    // pub fn set_id(&mut self, id: u64) {
    //     self.id = id;
    // }
    pub fn get_id(&self) -> u64 {
        // https://stackoverflow.com/questions/39638363/how-can-i-use-a-hashmap-with-f64-as-key-in-rust
        self.id
    }
    pub fn get_asset(&self) -> String {
        self.asset.clone()
    }
    pub fn get_tex(&self) -> &String {
        &self.tex
    }
    pub fn get_flags(&self) -> u8 {
        self.flags
    }
    pub fn is_dead(&self) -> bool {
        self.flags & lua_ent_flags::DEAD != 0
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    pub fn is_anim(&self) -> bool {
        self.anim
    }
    pub fn clear_dirt(&mut self) {
        self.dirty = false;
        self.flags = 0;
    }
    /// Show texture `tex`, as `ent.tex = tex` from Lua would.
    pub fn set_tex(&mut self, tex: String) {
        self.tex = tex;
        self.anim = false;
        self.dirty = true;
        self.flags |= lua_ent_flags::TEX;
    }
    /// Use model (or sprite) `asset`, as `ent.asset = asset` from Lua would.
    pub fn set_asset(&mut self, asset: String) {
        self.asset = asset;
        self.dirty = true;
        self.flags |= lua_ent_flags::ASSET;
    }
    pub fn kill(&mut self) {
        self.flags |= lua_ent_flags::DEAD;
        self.dirty = true;
    }
}

impl Clone for LuaEnt {
    fn clone(&self) -> LuaEnt {
        // MARK by clonging luaents for renderer and then dropping hte clones we're calling the deconstrcutor so this wont work
        // Do we even need to clone lua ents? Can we just pass a reference to the lua ent?
        // This was done to avoid having the lua ent lock up the render frame because the lua context is mutating it.
        // We;re avoiding teh Arc consequences but is it worth it
        LuaEnt {
            x: self.x,
            y: self.y,
            z: self.z,
            vx: self.vx,
            vy: self.vy,
            vz: self.vz,
            rot_x: self.rot_x,
            rot_y: self.rot_y,
            rot_z: self.rot_z,
            id: self.id,
            scale: self.scale,
            // ent: None,
            asset: self.asset.clone(),
            tex: self.tex.clone(),
            dirty: true,
            anim: self.anim,
            flipped: self.flipped,
            parent: self.parent, // children,
            bundle_id: self.bundle_id,
            size: self.size,
            offset: self.offset,
            flags: self.flags,
            // meta: self.meta.clone(),
            // sender: None,
            // cloned: true,
            hit_shape: self.hit_shape,
            hit_size: self.hit_size,
            hit_offset: self.hit_offset,
            tint: self.tint,
            unlit: self.unlit,
            origin: self.origin.clone(),
            dither: self.dither,
            headlamp: self.headlamp,
            door: self.door,
            crisp: self.crisp,
            // Deep clone, same as everything else here — cheap when None
            // (the common case), and grids are expected to be moving-
            // platform-sized (small, sparse), not world-sized, so this
            // isn't expected to matter; revisit if it measures otherwise.
            grid: self.grid.clone(),
            skel: self.skel.clone(),
            bone: self.bone.clone(),
            wear: self.wear,
            zyx: self.zyx,
        }
    }
}

impl ToString for LuaEnt {
    fn to_string(&self) -> String {
        format!(
            "entity(id: {}, asset: {}, tex: {}, x: {}, y: {}, z: {}, vx: {}, vy: {}, vz: {}, rot_x: {}, rot_y: {}, rot_z: {}, scale: {}, dirty: {}, anim: {}, flipped: {}, parent: {:?}, bundle_id: {}, offset: {:?}, flags: {})",
            self.id, self.asset, self.tex, self.x, self.y, self.z, self.vx, self.vy, self.vz, self.rot_x, self.rot_y, self.rot_z, self.scale, self.dirty, self.anim, self.flipped, self.parent.is_some(), self.bundle_id, self.offset, self.flags
        )
    }
}

/// serde's default for `LuaEnt::door`: solid.
fn solid() -> f64 {
    1.
}
