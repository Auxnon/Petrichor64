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
    out: Option<(u8, Sender<MainPacket>)>,
}

impl LuaChnk {
    pub fn new(data: Arc<Chnk>, out: Option<(u8, Sender<MainPacket>)>) -> Self {
        Self { data, out }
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
    }
    fn add_methods<'lua, M: UserDataMethods<'lua, Self>>(methods: &mut M) {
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
