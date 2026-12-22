use crate::{lua_ent::LuaEnt, Core};

use crate::{
    model::{Model, ModelManager},
    texture::{Anim, TexManager},
};
use bytemuck::{Pod, Zeroable};

use glam::{vec4, Mat4, Quat, Vec3, Vec4};
use std::{ops::Mul, rc::Rc};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]

pub struct EntityUniforms {
    pub uv_mod: [f32; 4],
    pub color: [f32; 4],
    pub effects: [f32; 4],
    pub model: [[f32; 4]; 4],
    /// x: `headlamp` (its own ambient, 0 off), y: 1 - `door` (0 solid),
    /// z: `crisp` (window pixels a texel, 0 off).
    pub look: [f32; 4],
}

impl EntityUniforms {
    // 11 and 12 are the skinned vertex's joints and weights (skeleton.rs)
    const ATTRIBS: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
        4=>Float32x4,5=>Float32x4,
    6=>Float32x4,
    7 => Float32x4, 8 => Float32x4, 9=> Float32x4,10=>Float32x4, 13=>Float32x4];
    pub fn desc<'a>() -> wgpu::VertexBufferLayout<'a> {
        // let vertex_attr = ;
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<EntityUniforms>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::ATTRIBS,
        }
    }
}

#[derive(Clone)]
pub struct Ent {
    pub matrix: Mat4,
    pub rotation: f32,
    pub color: wgpu::Color,
    pub model: Rc<Model>,
    pub uniform_offset: wgpu::DynamicOffset,
    pub tex: Vec4,
    /**hold the string name of texture for hot reloads*/
    tex_name: String,
    /**hold the string name of models for hot reloads*/
    model_name: String,
    pub effects: Vec4,
    // pub brain: Option<Function<'lua>>,
    // pub brain_name: Option<String>,
    anim: Option<Anim>,
    anim_it: u64,
    pub pos: Option<Vec3>,
    /// This frame's joint palette (packed x16 space) when the model is skinned;
    /// shared with the bundle's batch so the renderer can upload it.
    pub palette: Rc<std::cell::RefCell<Vec<Mat4>>>,
}

impl<'lua> Ent {
    pub fn new_dynamic(
        tex_manager: &TexManager,
        model_manager: &ModelManager,
        offset: Vec3,
        angle: f32,
        scale: f32,
        rotation: f32,
        asset: String,
        uniform_offset: wgpu::DynamicOffset,
    ) -> Ent {
        // let (model_name,model,tex_name,tex,billboarded)=match tex_manager.get_tex_or_not(&asset.clone()){
        //     Some(t)=>{
        //         ("plane".to_string(),model_manager.PLANE.clone(),asset,t,true)
        //     }
        //     None=>{
        //         let m=model_manager.get_model(&asset);
        //         m.
        //         (asset.clone(),m,"".to_string(),vec4(0.,0.,0.,0.),false)
        //     }
        // };

        let (model_name, billboarded, model, tex) = match model_manager.get_model_or_not(&asset) {
            Some(m) => ("plane".to_string(), false, m, vec4(0., 0., 1., 1.)),
            None => (
                asset.clone(),
                true,
                &model_manager.PLANE,
                tex_manager.get_tex(&asset),
            ),
        };

        Ent::new_pure(
            offset,
            angle,
            scale,
            rotation,
            model_name,
            Rc::clone(model),
            asset.clone(),
            tex,
            uniform_offset,
            billboarded,
        )
    }

    pub fn new(
        core: &Core,
        offset: Vec3,
        angle: f32,
        scale: f32,
        rotation: f32,
        _asset: String,
        tex_name: String,
        model_name: String,
        uniform_offset: wgpu::DynamicOffset,
        billboarded: bool,
    ) -> Ent {
        let model = core.model_manager.get_model(&model_name);
        let tex = core.tex_manager.get_tex(&tex_name);

        Ent::new_pure(
            offset,
            angle,
            scale,
            rotation,
            model_name,
            model,
            tex_name,
            tex,
            uniform_offset,
            billboarded,
        )
    }

    pub fn new_pure(
        offset: Vec3,
        angle: f32,
        scale: f32,
        rotation: f32,
        model_name: String,
        model: Rc<Model>,
        tex_name: String,
        tex: Vec4,
        uniform_offset: wgpu::DynamicOffset,
        billboarded: bool,
        // brain: Option<String>,
    ) -> Ent {
        // println!("make ent with tex {}",tex);
        let quat = Quat::from_axis_angle(offset.normalize(), angle);

        // let f=mlua::Lua::set_warning_function(&self, callback)
        Ent {
            matrix: Mat4::from_scale_rotation_translation(
                Vec3::new(scale, scale, scale),
                quat,
                offset,
            ),
            rotation,
            // Opaque white — a no-op tint. Only `simple_uniforms` (specks)
            // reads this directly; get_uniforms_with_mat reads lua.tint
            // instead (see guide/entity.md). Was GREEN, harmless only
            // because nothing sampled it before vertex-colour tint existed.
            color: wgpu::Color::WHITE,
            model_name,
            model,
            tex,
            tex_name,
            uniform_offset,
            effects: Vec4::new(if billboarded { 1. } else { 0. }, 0., 0., 0.),
            anim: None,
            anim_it: 0,
            pos: None,
            palette: Default::default(),
        }
    }

    pub fn hot_reload(&mut self, core: &Core) {
        self.tex = core.tex_manager.get_tex(&self.tex_name); //crate::texture::get_tex(&self.tex_name);
        println!("hot reload {}", self.tex);
        self.model = core.model_manager.get_model(&self.model_name)
    }

    pub fn reparse(_lua: LuaEnt) {}

    pub fn build_meta(&self, lua: &LuaEnt, parent: Option<&Mat4>) -> Mat4 {
        let m = crate::lua_ent::entity_matrix(lua);
        match parent {
            Some(p) => *p * m,
            None => m,
        }
    }

    /**
     * provide iteration to determine how to animate if applicable
     */
    pub fn get_uniform(
        &self,
        lua: &LuaEnt,
        iteration: u64,
        parent: Option<&Mat4>,
    ) -> EntityUniforms {
        let model = self.build_meta(lua, parent);
        self.get_uniforms_with_mat(lua, iteration, model)
    }

    /**
     * second half of get uniform, callable directly if matrix already available
     */
    pub fn get_uniforms_with_mat(
        &self,
        lua: &LuaEnt,
        iteration: u64,
        model: Mat4,
    ) -> EntityUniforms {
        let flipped = lua.flipped;
        // self.matrix = model;
        // effects.z: dither bands (and cell size), effects.w: 1 draws unlit
        // (fs_main skips shading and fog).
        let effects = [
            self.effects.x * lua.scale as f32,
            lua.rot_z as f32,
            lua.dither as f32,
            if lua.unlit { 1. } else { self.effects.w },
        ];
        let uv_mod = match &self.anim {
            Some(anim) => {
                let diff = match iteration.checked_sub(self.anim_it) {
                    Some(u) => u,
                    _ => 0,
                };
                let a = if anim.once {
                    let iteratee = ((diff / anim.speed as u64) as usize).min(anim.frames.len() - 1);
                    anim.frames[iteratee]
                } else {
                    anim.frames[((diff % (anim.frames.len() as u32 * anim.speed) as u64)
                        / anim.speed as u64) as usize]
                };

                // println!("animating {} {}", self.anim.len(), a);
                // println!("animating {}",flipped);
                if flipped {
                    [a.x + a.z, a.y, -a.z, a.w]
                } else {
                    [a.x, a.y, a.z, a.w]
                }
            }
            None => {
                if flipped {
                    [self.tex.x + self.tex.z, self.tex.y, -self.tex.z, self.tex.w]
                } else {
                    [self.tex.x, self.tex.y, self.tex.z, self.tex.w]
                }
            }
        };

        // Read fresh from LuaEnt every frame, same as position/rotation/scale
        // — no dirty-flag plumbing needed (unlike asset/tex, this never
        // triggers a model/texture lookup, so there's nothing expensive to
        // gate). See guide/entity.md.
        let color = [
            lua.tint[0] as f32,
            lua.tint[1] as f32,
            lua.tint[2] as f32,
            lua.tint[3] as f32,
        ];
        EntityUniforms {
            color,
            uv_mod,
            effects,
            model: model.to_cols_array_2d(),
            look: [lua.headlamp as f32, 1. - lua.door as f32, lua.crisp as f32, 0.],
        }
    }

    /** specks? */
    pub fn simple_unfiforms(&self, iteration: u64) -> EntityUniforms {
        let mat = match self.pos {
            Some(p) => Mat4::from_translation(p).mul(16.),
            _ => self.matrix,
        };
        let effects = [
            self.effects.x,
            self.effects.y,
            self.effects.z,
            self.effects.w,
        ];
        let uv_mod = match &self.anim {
            Some(anim) => {
                let a = anim.frames[((iteration % (anim.frames.len() as u32 * anim.speed) as u64)
                    / anim.speed as u64) as usize];
                [a.x, a.y, a.z, a.w]
            }
            None => {
                let t = [self.tex.x, self.tex.y, self.tex.z, self.tex.w];
                t
            }
        };
        let color = [
            self.color.r as f32,
            self.color.g as f32,
            self.color.b as f32,
            self.color.a as f32,
        ];
        EntityUniforms {
            color,
            uv_mod,
            effects,
            model: mat.to_cols_array_2d(),
            look: [0.; 4],
        }
    }

    pub fn set_anim(&mut self, a: Anim, iteration: u64) {
        self.anim = Some(a);
        self.anim_it = iteration;
    }
    pub fn remove_anim(&mut self) {
        if self.anim.is_some() {
            self.anim = None;
        }
    }
}
