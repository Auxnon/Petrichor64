//! Whole-pixel sprites (`ent.crisp`): every texel exactly n by n window pixels.
//!
//! The scene renders at its own resolution and is stretched to the window, so
//! a sprite's texels land one wide here and two wide there. A crisp sprite
//! skips both steps: its centre is projected as usual, its size is its
//! texture's times n, its corner is rounded to a pixel, and it's drawn onto the
//! finished frame, after the scene is stretched. That is all arithmetic on
//! matrices the frame already has; nothing is read back from the gpu.
//!
//! `render.rs` draws from `rect` and `pick.rs` hits it, so a click lands on
//! the texel that is on screen. Only camera-facing sprites can be crisp, and
//! only while the scene isn't bent by the CRT pass (`on`): there they draw
//! as ordinary sprites.

use bytemuck::{Pod, Zeroable};
use glam::{vec2, vec4, Mat4, Vec2, Vec4, Vec4Swizzles};

use crate::{ent::EntityUniforms, root::Core};

/// One crisp sprite, as `crisp_vs_main` takes it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Quad {
    /// x, y, w, h in window pixels, from the top left. Whole numbers.
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub tint: [f32; 4],
}

impl Quad {
    const ATTRIBS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
    pub fn desc<'a>() -> wgpu::VertexBufferLayout<'a> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Quad>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::ATTRIBS,
        }
    }
}

/// Whether crisp sprites draw as such now: not under the CRT pass.
pub fn on(core: &Core) -> bool {
    core.global.screen_effects.modernize > 0.
}

/// An entity's texels' size in window pixels, 0 if it isn't a crisp sprite.
/// (A hidden one has its billboard flag, effects.x, cleared.)
pub fn scale(u: &EntityUniforms) -> f32 {
    if u.effects[0] > 0. {
        u.look[2]
    } else {
        0.
    }
}

/// Where a sprite lands in the window (x, y, w, h in pixels) and how deep its
/// centre is, or None behind the camera. `clip` is projection * view.
pub fn rect(clip: Mat4, u: &EntityUniforms, atlas: Vec2, win: Vec2) -> Option<(Vec4, f32)> {
    let c = clip * Mat4::from_cols_array_2d(&u.model) * vec4(0., 0., 0., 1.);
    if c.w <= 0. {
        return None;
    }
    let centre = (c.xy() / c.w * vec2(0.5, -0.5) + 0.5) * win;
    // a flipped sprite has a negative width in the atlas
    let texels = (vec2(u.uv_mod[2], u.uv_mod[3]).abs() * atlas).round();
    let size = texels * scale(u);
    let at = (centre - size * 0.5).round();
    Some((vec4(at.x, at.y, size.x, size.y), c.z / c.w))
}

/// Every crisp sprite of these bundles, in drawing order: bundle by bundle,
/// far to near.
pub fn quads(core: &Core, bundles: impl Iterator<Item = u8>, clip: Mat4) -> Vec<Quad> {
    let dim = core.tex_manager.atlas_dim;
    let atlas = vec2(dim.x as f32, dim.y as f32);
    let win = vec2(core.gfx.size.width as f32, core.gfx.size.height as f32);
    let mut out = Vec::new();
    for id in bundles {
        let Some(b) = core.ent_manager.bundles.get(&id) else {
            continue;
        };
        let mut own: Vec<(f32, Quad)> = Vec::new();
        for (_, _, uni) in b.array.iter() {
            let u = uni.borrow();
            if scale(&u) <= 0. {
                continue;
            }
            if let Some((r, depth)) = rect(clip, &u, atlas, win) {
                let quad = Quad {
                    rect: r.to_array(),
                    uv: u.uv_mod,
                    tint: u.color,
                };
                own.push((depth, quad));
            }
        }
        own.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.extend(own.into_iter().map(|(_, q)| q));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec3;

    fn sprite(at: glam::Vec3, crisp: f32) -> EntityUniforms {
        EntityUniforms {
            uv_mod: [0.25, 0.5, 16. / 256., 8. / 256.],
            color: [1.; 4],
            effects: [1., 0., 0., 0.],
            model: Mat4::from_translation(at).to_cols_array_2d(),
            look: [0., 0., crisp, 0.],
        }
    }

    #[test]
    fn a_crisp_sprite_is_whole_pixels_whatever_the_window_or_depth() {
        let atlas = vec2(256., 256.);
        for win in [vec2(1244., 764.), vec2(1523., 685.), vec2(720., 1561.)] {
            let clip = Mat4::perspective_rh(0.785398, win.x / win.y, 1., 24800.);
            for z in [-20., -33.3, -170.] {
                let u = sprite(vec3(1.37, -2.11, z), 3.);
                let (r, _) = rect(clip, &u, atlas, win).unwrap();
                assert_eq!((r.z, r.w), (48., 24.), "three pixels a texel");
                assert_eq!((r.x.fract(), r.y.fract()), (0., 0.), "on the grid");
            }
        }
    }

    #[test]
    fn it_is_centred_on_its_point_and_gone_behind_the_camera() {
        let win = vec2(800., 600.);
        let clip = Mat4::perspective_rh(0.785398, win.x / win.y, 1., 24800.);
        let at = |v| rect(clip, &sprite(v, 2.), vec2(256., 256.), win);
        let (r, _) = at(vec3(0., 0., -50.)).unwrap();
        assert_eq!(r.to_array(), [384., 292., 32., 16.]);
        // up in the world is up on the screen
        assert!(at(vec3(0., 5., -50.)).unwrap().0.y < r.y);
        assert!(at(vec3(0., 0., 50.)).is_none());
        // a mesh, or a hidden sprite, never is
        let mut u = sprite(vec3(0., 0., -50.), 2.);
        u.effects[0] = 0.;
        assert_eq!(scale(&u), 0.);
    }
}
