//! Whole-pixel sprites (`ent.crisp`): every texel exactly n by n window pixels,
//! or with the CRT on, the nearest whole number of its cells.
//!
//! The scene renders at its own resolution and is stretched to the window, so
//! a sprite's texels land one wide here and two wide there. A crisp sprite
//! skips both steps: its centre is projected as usual, its size is its
//! texture's times n, its corner is rounded to a pixel, and it's drawn onto the
//! finished frame, after the scene is stretched. That is all arithmetic on
//! matrices the frame already has; nothing is read back from the gpu.
//!
//! `render.rs` draws from `rect` and `pick.rs` hits it, so a click lands on
//! the texel that is on screen. Only camera-facing sprites can be crisp.
//!
//! The CRT reads the scene a cell at a time, each a whole number of window
//! pixels before the tube bends them, and the scene is rendered at a pixel a
//! cell (`Gfx::grid`). There the sprites go into the scene, on its pixels, and
//! are bent with it. `bend` is that bend, for the pointer to follow.

use bytemuck::{Pod, Zeroable};
use glam::{vec2, vec4, Mat4, Vec2, Vec4, Vec4Swizzles};

use crate::{ent::EntityUniforms, root::Core};

/// One crisp sprite, as `crisp_vs_main` takes it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Quad {
    /// x, y, w, h as shares of the target, from its top left. Whole pixels.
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

/// The pixels everything lines up on: the window's own, or the CRT's cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// How many the window is across and down: with the CRT maybe not whole,
    /// as the last may hang off its edge.
    pub across: Vec2,
    /// The size of what is drawn on, `across` rounded up.
    pub target: Vec2,
}

impl Grid {
    /// How far the target reaches past the window, 1 when it doesn't.
    pub fn reach(&self) -> Vec2 {
        self.target / self.across
    }

    /// A projection for the whole target, from one for the window: what was at
    /// a point of the window still is, and what hangs off is drawn too.
    pub fn fit(&self, persp: Mat4) -> Mat4 {
        let r = self.reach();
        if r == Vec2::ONE {
            return persp;
        }
        let (x, y) = (1. / r.x, 1. / r.y);
        Mat4::from_cols(
            vec4(x, 0., 0., 0.),
            vec4(0., y, 0., 0.),
            vec4(0., 0., 1., 0.),
            vec4(x - 1., 1. - y, 0., 1.),
        ) * persp
    }
}

/// Where in the picture the tube shows at a point of the window, both 0..1
/// from the top left: `monitor` in shader.wgsl, which bends it twice. `harsh`
/// and `ease` are `attr{curvature, flatness}`. Points off the glass come out
/// on its edge.
pub fn bend(p: Vec2, harsh: f32, ease: f32) -> Vec2 {
    let mut uv = p;
    let xx = (p.x - 0.5).abs() * harsh;
    for _ in 0..2 {
        let yy = (uv.y - 0.5).abs() * harsh;
        let r = 1. + (xx * xx + yy * yy).powf(ease);
        uv = ((uv - 0.5) * r + 0.5).clamp(Vec2::ZERO, Vec2::ONE);
    }
    uv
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

/// Where a sprite lands on the grid (x, y, w, h in its pixels) and how deep its
/// centre is, or None behind the camera. `clip` is projection * view, `win` the
/// window in window pixels, `across` in the grid's.
pub fn rect(
    clip: Mat4,
    u: &EntityUniforms,
    atlas: Vec2,
    win: Vec2,
    across: Vec2,
) -> Option<(Vec4, f32)> {
    let c = clip * Mat4::from_cols_array_2d(&u.model) * vec4(0., 0., 0., 1.);
    if c.w <= 0. {
        return None;
    }
    let centre = (c.xy() / c.w * vec2(0.5, -0.5) + 0.5) * across;
    // a flipped sprite has a negative width in the atlas
    let texels = (vec2(u.uv_mod[2], u.uv_mod[3]).abs() * atlas).round();
    let size = texels * (scale(u) * across.x / win.x).round().max(1.);
    let at = (centre - size * 0.5).round();
    Some((vec4(at.x, at.y, size.x, size.y), c.z / c.w))
}

/// Every crisp sprite of these bundles, in drawing order: bundle by bundle,
/// far to near.
pub fn quads(core: &Core, bundles: impl Iterator<Item = u8>, clip: Mat4) -> Vec<Quad> {
    let dim = core.tex_manager.atlas_dim;
    let atlas = vec2(dim.x as f32, dim.y as f32);
    let win = vec2(core.gfx.size.width as f32, core.gfx.size.height as f32);
    let grid = core.gfx.grid();
    let t = grid.target;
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
            if let Some((r, depth)) = rect(clip, &u, atlas, win, grid.across) {
                let quad = Quad {
                    rect: (r / vec4(t.x, t.y, t.x, t.y)).to_array(),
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
                let (r, _) = rect(clip, &u, atlas, win, win).unwrap();
                assert_eq!((r.z, r.w), (48., 24.), "three pixels a texel");
                assert_eq!((r.x.fract(), r.y.fract()), (0., 0.), "on the grid");
            }
        }
    }

    #[test]
    fn it_is_centred_on_its_point_and_gone_behind_the_camera() {
        let win = vec2(800., 600.);
        let clip = Mat4::perspective_rh(0.785398, win.x / win.y, 1., 24800.);
        let at = |v| rect(clip, &sprite(v, 2.), vec2(256., 256.), win, win);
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

    #[test]
    fn under_the_crt_it_is_whole_cells() {
        let (atlas, win) = (vec2(256., 256.), vec2(1244., 764.));
        let clip = Mat4::perspective_rh(0.785398, win.x / win.y, 1., 24800.);
        let u = |n| sprite(vec3(1.37, -2.11, -33.), n);
        // four window pixels a cell: 5 is nearest one, 6 two, 1 still one
        for (n, cells) in [(5., 1.), (6., 2.), (1., 1.), (12., 3.)] {
            let (r, _) = rect(clip, &u(n), atlas, win, win / 4.).unwrap();
            assert_eq!((r.z, r.w), (16. * cells, 8. * cells));
            assert_eq!((r.x.fract(), r.y.fract()), (0., 0.));
        }
    }

    #[test]
    fn a_target_past_the_window_keeps_everything_in_place() {
        let grid = Grid { across: vec2(311., 191. / 1.5), target: vec2(311., 128.) };
        let persp = Mat4::perspective_rh(0.785398, 1.6, 1., 24800.);
        let at = vec3(3., -4., -30.);
        let px = |m: Mat4, size: Vec2| {
            let p = m.project_point3(at);
            (vec2(p.x, -p.y) * 0.5 + 0.5) * size
        };
        let (a, b) = (px(persp, grid.across), px(grid.fit(persp), grid.target));
        assert!((a - b).length() < 0.001, "{a} {b}");
    }

    #[test]
    fn the_bend_leaves_the_middle_and_pulls_the_corners_out() {
        let mid = vec2(0.5, 0.5);
        assert_eq!(bend(mid, 1.2, 4.), mid);
        let p = vec2(0.1, 0.1);
        assert!((bend(p, 0., 4.) - p).length() < 1e-6, "flat");
        let b = bend(p, 1.2, 4.);
        assert!(b.x < p.x && b.y < p.y, "{b}");
    }
}
