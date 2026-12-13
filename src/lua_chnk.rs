//! The `chnk` userdata: a box of tiles a script holds, places with
//! `tile(chnk, x, y, z)` and saves with `chnk:save(path)`. See `chnk.rs`.
use std::sync::{mpsc::Sender, Arc};

use silt_lua::prelude::UserData;
use silt_lua::{
    userdata::{UserDataFields, UserDataMethods},
    LuaError,
};

use crate::chnk::Chnk;
use crate::command::MainCommmand;
use crate::lua_define::MainPacket;

pub struct LuaChnk {
    pub data: Arc<Chnk>,
    /// Where `save` sends the file. `None` when the cart has no file access.
    out: Option<(u8, crate::command::Pitcher)>,
    /// The low corner it was copied from, for one copied out of a world
    /// (`chnk(x, y, z, ...)`, `app.chnk()`): its `x`, `y`, `z` fields.
    pub at: Option<glam::IVec3>,
}

impl LuaChnk {
    pub fn new(data: Arc<Chnk>, out: Option<(u8, crate::command::Pitcher)>) -> Self {
        Self {
            data,
            out,
            at: None,
        }
    }
    /// One copied out of a world, which remembers where from.
    pub fn copied(data: Arc<Chnk>, out: Option<(u8, crate::command::Pitcher)>, at: glam::IVec3) -> Self {
        Self {
            data,
            out,
            at: Some(at),
        }
    }
}

impl UserData for LuaChnk {
    fn type_name() -> &'static str {
        "Chnk"
    }
    fn get_id(&self) -> usize {
        3
    }
    fn add_fields<'lua, F: UserDataFields<'lua, Self>>(fields: &mut F) {
        fields.add_field_method_get("w", |_, _, this| this.data.size.x as i64);
        fields.add_field_method_get("h", |_, _, this| this.data.size.y as i64);
        fields.add_field_method_get("d", |_, _, this| this.data.size.z as i64);
        // where a chunk copied out of a world came from; nil for one built
        // from a table or loaded from a file
        fields.add_field_method_get("x", |_, _, this| {
            this.at.map_or(silt_lua::value::Value::Nil, |a| silt_lua::value::Value::Integer(a.x as i64))
        });
        fields.add_field_method_get("y", |_, _, this| {
            this.at.map_or(silt_lua::value::Value::Nil, |a| silt_lua::value::Value::Integer(a.y as i64))
        });
        fields.add_field_method_get("z", |_, _, this| {
            this.at.map_or(silt_lua::value::Value::Nil, |a| silt_lua::value::Value::Integer(a.z as i64))
        });
    }
    fn add_methods<'lua, M: UserDataMethods<'lua, Self>>(methods: &mut M) {
        // every filled cell: {x, y, z, name, rot}, x, y, z counted from the
        // low corner (0, 0, 0); holes and cleared cells are left out
        methods.add_method("list", |vm, mc, this, (): ()| {
            use crate::silt_str::{lstr, TableStr};
            let Some(this) = this else {
                return Err(LuaError::UDBadCast);
            };
            let mut out = vm.raw_table();
            let mut i = 0i64;
            for (at, cell, rot) in this.data.cells() {
                let Some(name) = this.data.name(cell).filter(|n| !n.is_empty()) else {
                    continue;
                };
                let mut t = vm.raw_table();
                t.set_str(mc, "x", at.x as i64);
                t.set_str(mc, "y", at.y as i64);
                t.set_str(mc, "z", at.z as i64);
                t.set_str(mc, "name", lstr(mc, name.to_string()));
                t.set_str(mc, "rot", rot as i64);
                i += 1;
                out.set(i, vm.wrap_table(mc, t));
            }
            Ok(vm.wrap_table(mc, out))
        });
        methods.add_method("save", |_, _, this, path: String| {
            let Some(this) = this else {
                return Err(LuaError::UDBadCast);
            };
            let Some((bundle_id, pitcher)) = &this.out else {
                return Ok(false);
            };
            // The web's VM worker can't wait on the main thread, and a
            // browser has no game folder to write to.
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (bundle_id, pitcher, path);
                Ok(false)
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(0);
                let sent = pitcher.send((
                    *bundle_id,
                    MainCommmand::WriteBytes(path, this.data.encode(), tx),
                ));
                Ok(sent.is_ok() && rx.recv().unwrap_or(false))
            }
        });
    }
}
