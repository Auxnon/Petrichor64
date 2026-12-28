//! Skeletal animation: skins and clips parsed from glTF, and pose evaluation.
//!
//! A `Skeleton` is pure data (no GPU handles) so it can live in the shared
//! registry the Lua thread reads (and, on the web, be posted to the VM worker).
//! Lua owns each entity's animation state, the same way it owns the entity's
//! transform: it advances the clip time, applies bone overrides, and produces
//! the joint palette the renderer skins with. That keeps `ent:bone(...)` reads
//! exact and synchronous.
//!
//! Conventions:
//! - Vertex data is used as authored, like the static model path: no Y-up to
//!   Z-up conversion. Export skinned models Z-up (Blender: untick "+Y Up").
//! - A skin without inverse bind matrices gets them computed from the rest
//!   pose. The glTF default (identity) would displace every vertex by its
//!   joint's rest transform, which is never what an exporter that omits them
//!   means.
//! - Non-joint nodes between joints (e.g. an "Armature" parent) are folded
//!   into each joint's `link` matrix, so they still move the skeleton.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// Upper bound on joints per skin, fixed by the shader's palette array.
pub const MAX_JOINTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trs {
    pub t: [f32; 3],
    /// quaternion x, y, z, w
    pub r: [f32; 4],
    pub s: [f32; 3],
}

impl Trs {
    pub const IDENTITY: Trs = Trs {
        t: [0., 0., 0.],
        r: [0., 0., 0., 1.],
        s: [1., 1., 1.],
    };
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::from(self.s),
            Quat::from_array(self.r),
            Vec3::from(self.t),
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Joint {
    pub name: String,
    /// Index of the nearest ancestor that is also a joint of this skin.
    pub parent: Option<usize>,
    /// Product of any non-joint node transforms between `parent` (or the
    /// scene root) and this joint.
    pub link: [f32; 16],
    pub rest: Trs,
    pub inverse_bind: [f32; 16],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Path {
    Translation,
    Rotation,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Interp {
    Step,
    Linear,
    /// Cubic spline: `values` holds (in-tangent, value, out-tangent) triplets.
    Cubic,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Channel {
    pub joint: usize,
    pub path: Path,
    pub interp: Interp,
    pub times: Vec<f32>,
    /// Flattened components: 3 per key for T/S, 4 for R (x3 for cubic).
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<Channel>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Skeleton {
    pub joints: Vec<Joint>,
    pub clips: Vec<Clip>,
}

/// A script's adjustment to one bone, applied on top of the animated pose in
/// the bone's local space: rotation multiplies in, translation adds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BoneOverride {
    pub rot: [f32; 3],
    pub pos: [f32; 3],
}

impl BoneOverride {
    pub fn quat(&self) -> Quat {
        Quat::from_euler(EulerRot::ZYX, self.rot[2], self.rot[1], self.rot[0])
    }
}

impl Skeleton {
    pub fn joint_index(&self, name: &str) -> Option<usize> {
        self.joints.iter().position(|j| j.name == name)
    }

    pub fn clip_index(&self, name: &str) -> Option<usize> {
        self.clips.iter().position(|c| c.name == name)
    }

    /// Local poses for `clip` at time `t` (seconds). Channels a clip doesn't
    /// animate keep the rest pose. `t` wraps when `looped`, clamps otherwise.
    pub fn sample(&self, clip: Option<usize>, t: f32, looped: bool) -> Vec<Trs> {
        let mut locals: Vec<Trs> = self.joints.iter().map(|j| j.rest).collect();
        let Some(clip) = clip.and_then(|c| self.clips.get(c)) else {
            return locals;
        };
        let t = if clip.duration <= 0. {
            0.
        } else if looped {
            t.rem_euclid(clip.duration)
        } else {
            t.clamp(0., clip.duration)
        };
        for ch in &clip.channels {
            let Some(local) = locals.get_mut(ch.joint) else {
                continue;
            };
            match ch.path {
                Path::Translation => local.t = sample_vec3(ch, t),
                Path::Scale => local.s = sample_vec3(ch, t),
                Path::Rotation => local.r = sample_quat(ch, t),
            }
        }
        locals
    }

    /// Apply overrides (by joint index) to sampled local poses.
    pub fn apply_overrides(locals: &mut [Trs], overrides: &[(usize, BoneOverride)]) {
        for (i, o) in overrides {
            if let Some(l) = locals.get_mut(*i) {
                let r = (Quat::from_array(l.r) * o.quat()).normalize();
                l.r = r.to_array();
                l.t = (Vec3::from(l.t) + Vec3::from(o.pos)).to_array();
            }
        }
    }

    /// Model-space transform of every joint. Parents always precede children
    /// in `joints` (enforced at load), so one forward pass suffices.
    pub fn globals(&self, locals: &[Trs]) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(self.joints.len());
        for (i, j) in self.joints.iter().enumerate() {
            let parent = j.parent.map(|p| out[p]).unwrap_or(Mat4::IDENTITY);
            out.push(parent * Mat4::from_cols_array(&j.link) * locals[i].matrix());
        }
        out
    }

    /// Cyclic coordinate descent: turn the `chain` joints above the goal's
    /// bone, nearest first, until the bone's origin is on `target` (model
    /// space). Starts from the pose it's given, so the clip decides which way
    /// an elbow or knee bends. Only rotations change.
    pub fn reach(&self, locals: &mut [Trs], goal: &Reach, target: Vec3) {
        let Some(end) = self.joint_index(&goal.bone) else {
            return;
        };
        let mut chain = vec![];
        let mut up = self.joints[end].parent;
        while let Some(p) = up {
            if chain.len() >= goal.chain.max(1) as usize {
                break;
            }
            chain.push(p);
            up = self.joints[p].parent;
        }
        let before: Vec<[f32; 4]> = chain.iter().map(|&c| locals[c].r).collect();
        'solve: for _ in 0..12 {
            for &c in &chain {
                let g = self.globals(locals);
                let tip = g[end].transform_point3(Vec3::ZERO);
                if tip.distance_squared(target) < 1e-6 {
                    break 'solve;
                }
                let (_, grot, pivot) = g[c].to_scale_rotation_translation();
                let (a, b) = (tip - pivot, target - pivot);
                if a.length_squared() < 1e-10 || b.length_squared() < 1e-10 {
                    continue;
                }
                let turn = Quat::from_rotation_arc(a.normalize(), b.normalize());
                // global = above * local, so the turn is taken into the
                // joint's parent space before it's applied
                let local = Quat::from_array(locals[c].r);
                let above = grot * local.inverse();
                locals[c].r = (above.inverse() * turn * above * local)
                    .normalize()
                    .to_array();
            }
        }
        let w = goal.weight.clamp(0., 1.);
        if w < 1. {
            for (&c, b) in chain.iter().zip(before) {
                locals[c].r = Quat::from_array(b)
                    .slerp(Quat::from_array(locals[c].r), w)
                    .to_array();
            }
        }
    }

    /// Where something fixed to joint `index` goes (model space): the origin
    /// is the joint, and the axes are the model's own in its bind pose, so an
    /// attachment is placed the way the mesh was modelled, whichever way the
    /// bone itself happens to point. It moves as a vertex weighted wholly to
    /// that joint would.
    pub fn attach(&self, globals: &[Mat4], index: usize) -> Mat4 {
        let ib = Mat4::from_cols_array(&self.joints[index].inverse_bind);
        let at = ib.inverse().transform_point3(Vec3::ZERO);
        globals[index] * ib * Mat4::from_translation(at)
    }

    /// This skeleton's joint transforms taken from another's pose, joint by
    /// name: clothes cut from a body's rig move with the body. A joint the
    /// other skeleton lacks keeps its rest pose under whatever it hangs from.
    pub fn worn(&self, other: &Skeleton, other_globals: &[Mat4]) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(self.joints.len());
        for (i, j) in self.joints.iter().enumerate() {
            // same rig, same order: the usual case, no search
            let same = other.joints.get(i).filter(|o| o.name == j.name).map(|_| i);
            let m = match same.or_else(|| other.joint_index(&j.name)) {
                Some(o) => other_globals[o],
                None => {
                    let parent = j.parent.map(|p| out[p]).unwrap_or(Mat4::IDENTITY);
                    parent * Mat4::from_cols_array(&j.link) * j.rest.matrix()
                }
            };
            out.push(m);
        }
        out
    }

    /// Skinning matrices: global * inverse bind, one per joint.
    pub fn palette(&self, globals: &[Mat4]) -> Vec<Mat4> {
        self.joints
            .iter()
            .zip(globals)
            .map(|(j, g)| *g * Mat4::from_cols_array(&j.inverse_bind))
            .collect()
    }
}

fn key_span(times: &[f32], t: f32) -> (usize, usize, f32) {
    if times.len() < 2 || t <= times[0] {
        return (0, 0, 0.);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return (last, last, 0.);
    }
    // first key strictly after t
    let hi = times.partition_point(|&k| k <= t);
    let lo = hi - 1;
    let span = times[hi] - times[lo];
    let f = if span > 0. {
        (t - times[lo]) / span
    } else {
        0.
    };
    (lo, hi, f)
}

fn read<const N: usize>(ch: &Channel, key: usize) -> [f32; N] {
    // cubic keys store (in, value, out); the value is the middle one
    let (stride, off) = match ch.interp {
        Interp::Cubic => (N * 3, N),
        _ => (N, 0),
    };
    let mut out = [0.; N];
    let base = key * stride + off;
    out.copy_from_slice(&ch.values[base..base + N]);
    out
}

fn sample_vec3(ch: &Channel, t: f32) -> [f32; 3] {
    let (lo, hi, f) = key_span(&ch.times, t);
    let a = Vec3::from(read::<3>(ch, lo));
    if ch.interp == Interp::Step || lo == hi {
        return a.to_array();
    }
    let b = Vec3::from(read::<3>(ch, hi));
    // Cubic is approximated linearly between the key values: tangents are
    // rarely meaningful in console-scale rigs.
    a.lerp(b, f).to_array()
}

fn sample_quat(ch: &Channel, t: f32) -> [f32; 4] {
    let (lo, hi, f) = key_span(&ch.times, t);
    let a = Quat::from_array(read::<4>(ch, lo)).normalize();
    if ch.interp == Interp::Step || lo == hi {
        return a.to_array();
    }
    let b = Quat::from_array(read::<4>(ch, hi)).normalize();
    a.slerp(b, f).to_array()
}

/// Per-vertex skin data, parallel to a model's vertex array.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
#[derive(bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// Bytes of one instance's palette in the per-batch uniform buffer: the
/// shader's fixed `array<mat4x4<f32>, 64>`, which is also a multiple of the
/// 256-byte dynamic offset alignment.
pub const PALETTE_STRIDE: u64 = (MAX_JOINTS * 64) as u64;

#[cfg(feature = "headed")]
impl SkinVertex {
    const ATTRIBS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![11 => Uint16x4, 12 => Float32x4];
    pub fn desc<'a>() -> wgpu::VertexBufferLayout<'a> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SkinVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBS,
        }
    }
}

/// Bind group 3 of the skinned pipelines: one instance's joint palette,
/// selected with a dynamic offset into the batch's palette buffer.
#[cfg(feature = "headed")]
pub fn palette_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("skin palette layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(PALETTE_STRIDE),
            },
            count: None,
        }],
    })
}

/// Build a `Skeleton` from a glTF skin. Joints are reordered so every parent
/// precedes its children; `remap[gltf_joint_slot]` gives the new index, which
/// vertex JOINTS_0 values must be translated through.
pub fn from_gltf(
    doc: &gltf::Document,
    skin: &gltf::Skin,
    buffers: &[gltf::buffer::Data],
) -> Result<(Skeleton, Vec<u16>), String> {
    let skin_nodes: Vec<usize> = skin.joints().map(|n| n.index()).collect();
    if skin_nodes.len() > MAX_JOINTS {
        return Err(format!(
            "skin has {} joints, the limit is {}",
            skin_nodes.len(),
            MAX_JOINTS
        ));
    }

    let node_count = doc.nodes().count();
    let mut parent_of: Vec<Option<usize>> = vec![None; node_count];
    for n in doc.nodes() {
        for c in n.children() {
            parent_of[c.index()] = Some(n.index());
        }
    }
    let local_of = |i: usize| -> Trs {
        let (t, r, s) = doc.nodes().nth(i).unwrap().transform().decomposed();
        Trs { t, r, s }
    };

    // Parent-first ordering: sort joints by depth in the node tree.
    let depth = |mut i: usize| {
        let mut d = 0;
        while let Some(p) = parent_of[i] {
            d += 1;
            i = p;
        }
        d
    };
    let mut order: Vec<usize> = (0..skin_nodes.len()).collect();
    order.sort_by_key(|&slot| depth(skin_nodes[slot]));
    let mut remap = vec![0u16; skin_nodes.len()];
    for (new, &slot) in order.iter().enumerate() {
        remap[slot] = new as u16;
    }
    let slot_of_node: HashMap<usize, usize> = skin_nodes
        .iter()
        .enumerate()
        .map(|(s, &n)| (n, s))
        .collect();

    let ibms: Option<Vec<[[f32; 4]; 4]>> = skin
        .reader(|b| Some(&buffers[b.index()]))
        .read_inverse_bind_matrices()
        .map(|m| m.collect());

    let mut joints = Vec::with_capacity(order.len());
    for &slot in &order {
        let node = skin_nodes[slot];
        // Walk up to the nearest joint ancestor, folding non-joint nodes in.
        let mut link = Mat4::IDENTITY;
        let mut parent = None;
        let mut cur = parent_of[node];
        while let Some(p) = cur {
            if let Some(&ps) = slot_of_node.get(&p) {
                parent = Some(remap[ps] as usize);
                break;
            }
            link = local_of(p).matrix() * link;
            cur = parent_of[p];
        }
        let n = doc.nodes().nth(node).unwrap();
        joints.push(Joint {
            name: n
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("joint{}", node)),
            parent,
            link: link.to_cols_array(),
            rest: local_of(node),
            inverse_bind: ibms
                .as_ref()
                .map(|m| Mat4::from_cols_array_2d(&m[slot]).to_cols_array())
                .unwrap_or_else(|| Mat4::IDENTITY.to_cols_array()),
        });
    }

    let mut skel = Skeleton {
        joints,
        clips: vec![],
    };
    if ibms.is_none() {
        let rest: Vec<Trs> = skel.joints.iter().map(|j| j.rest).collect();
        let g = skel.globals(&rest);
        for (j, m) in skel.joints.iter_mut().zip(g) {
            j.inverse_bind = m.inverse().to_cols_array();
        }
    }

    for anim in doc.animations() {
        let mut channels = vec![];
        let mut duration = 0f32;
        for ch in anim.channels() {
            let Some(&slot) = slot_of_node.get(&ch.target().node().index()) else {
                continue;
            };
            let reader = ch.reader(|b| Some(&buffers[b.index()]));
            let Some(times) = reader.read_inputs().map(|i| i.collect::<Vec<f32>>()) else {
                continue;
            };
            use gltf::animation::util::ReadOutputs;
            let (path, values): (Path, Vec<f32>) = match reader.read_outputs() {
                Some(ReadOutputs::Translations(v)) => (Path::Translation, v.flatten().collect()),
                Some(ReadOutputs::Scales(v)) => (Path::Scale, v.flatten().collect()),
                Some(ReadOutputs::Rotations(v)) => {
                    (Path::Rotation, v.into_f32().flatten().collect())
                }
                _ => continue,
            };
            let interp = match ch.sampler().interpolation() {
                gltf::animation::Interpolation::Step => Interp::Step,
                gltf::animation::Interpolation::Linear => Interp::Linear,
                gltf::animation::Interpolation::CubicSpline => Interp::Cubic,
            };
            if let Some(&last) = times.last() {
                duration = duration.max(last);
            }
            channels.push(Channel {
                joint: remap[slot] as usize,
                path,
                interp,
                times,
                values,
            });
        }
        if !channels.is_empty() {
            skel.clips.push(Clip {
                name: anim
                    .name()
                    .map(|n| n.to_lowercase())
                    .unwrap_or_else(|| format!("clip{}", anim.index())),
                duration,
                channels,
            });
        }
    }
    Ok((skel, remap))
}

/// An entity's skeletal animation state, owned by its `LuaEnt`. The pose is a
/// pure function of this, the skeleton and the clock, so the renderer and
/// `ent:bone()` always agree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkelState {
    /// Playing clip; empty means the rest pose.
    pub clip: String,
    /// `clock()` when the clip started.
    pub start: f64,
    pub speed: f32,
    pub looped: bool,
    pub bones: Vec<(String, BoneOverride)>,
    /// The clip being faded out of (`ent:anim(name, force, speed, fade)`):
    /// its name, start and speed, kept so it goes on playing under the blend.
    #[serde(default)]
    pub prev: String,
    #[serde(default)]
    pub prev_start: f64,
    #[serde(default)]
    pub prev_speed: f32,
    /// `clock()` when the fade began, and how long it runs; 0 is no fade.
    #[serde(default)]
    pub fade_start: f64,
    #[serde(default)]
    pub fade: f32,
    /// Reverse kinematics goals (`ent:ik`), solved after the clip and overrides.
    #[serde(default)]
    pub reach: Vec<Reach>,
}

/// One reverse kinematics goal: turn the `chain` joints above `bone` so that
/// `bone` lands on `target`, a point in the world (tile units).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reach {
    pub bone: String,
    pub target: [f32; 3],
    pub chain: u8,
    /// 0 leaves the clip's pose, 1 is the full solve.
    pub weight: f32,
}

impl Default for SkelState {
    fn default() -> Self {
        SkelState {
            clip: String::new(),
            start: 0.,
            speed: 1.,
            looped: true,
            bones: vec![],
            prev: String::new(),
            prev_start: 0.,
            prev_speed: 1.,
            fade_start: 0.,
            fade: 0.,
            reach: vec![],
        }
    }
}

impl SkelState {
    /// Local poses at `now`: the clip (blended out of the previous one while
    /// a fade runs), then the bone overrides.
    pub fn locals(&self, skel: &Skeleton, now: f64) -> Vec<Trs> {
        let sample = |clip: &str, start: f64, speed: f32| {
            let index = if clip.is_empty() {
                None
            } else {
                skel.clip_index(clip)
            };
            skel.sample(index, ((now - start) * speed as f64) as f32, self.looped)
        };
        let mut locals = sample(&self.clip, self.start, self.speed);
        let f = if self.fade > 0. {
            ((now - self.fade_start) / self.fade as f64) as f32
        } else {
            1.
        };
        if (0. ..1.).contains(&f) {
            // smoothstep, so the blend eases at both ends
            let f = f * f * (3. - 2. * f);
            let from = sample(&self.prev, self.prev_start, self.prev_speed);
            for (l, a) in locals.iter_mut().zip(from) {
                l.t = Vec3::from(a.t).lerp(Vec3::from(l.t), f).to_array();
                l.s = Vec3::from(a.s).lerp(Vec3::from(l.s), f).to_array();
                l.r = Quat::from_array(a.r)
                    .slerp(Quat::from_array(l.r), f)
                    .to_array();
            }
        }
        let overrides: Vec<(usize, BoneOverride)> = self
            .bones
            .iter()
            .filter_map(|(n, o)| skel.joint_index(n).map(|i| (i, *o)))
            .collect();
        Skeleton::apply_overrides(&mut locals, &overrides);
        locals
    }

    /// Model-space joint transforms at `now`, without the `ik` goals (which
    /// need to know where the entity stands: see `pose`).
    pub fn globals(&self, skel: &Skeleton, now: f64) -> Vec<Mat4> {
        skel.globals(&self.locals(skel, now))
    }

    /// Model-space joint transforms at `now`, `ik` goals solved. `world`
    /// takes a model-space point (tile units) to the world, so the goals,
    /// which are world points, can be brought into the model.
    pub fn pose(&self, skel: &Skeleton, now: f64, world: &Mat4) -> Vec<Mat4> {
        let mut locals = self.locals(skel, now);
        if !self.reach.is_empty() {
            let inv = world.inverse();
            for r in &self.reach {
                if inv.is_finite() {
                    skel.reach(&mut locals, r, inv.transform_point3(Vec3::from(r.target)));
                }
            }
        }
        skel.globals(&locals)
    }

    /// Start `clip` now, fading from what's playing over `fade` seconds.
    pub fn play(&mut self, clip: String, now: f64, fade: f32) {
        self.prev = std::mem::replace(&mut self.clip, clip);
        self.prev_start = self.start;
        self.prev_speed = self.speed;
        self.start = now;
        self.fade_start = now;
        self.fade = fade.max(0.);
    }

    /// Set, replace or (with `None`) clear the goal on `bone`.
    pub fn set_reach(&mut self, bone: &str, r: Option<Reach>) {
        self.reach.retain(|r| r.bone != bone);
        if let Some(r) = r {
            self.reach.push(r);
        }
    }

    pub fn set_bone(&mut self, name: &str, o: Option<BoneOverride>) {
        self.bones.retain(|(n, _)| n != name);
        if let Some(o) = o {
            self.bones.push((name.to_owned(), o));
        }
    }

    pub fn bone(&self, name: &str) -> Option<BoneOverride> {
        self.bones.iter().find(|(n, _)| n == name).map(|(_, o)| *o)
    }
}

/// Skinning matrices in the renderer's packed space: vertex positions and
/// entity translations are both scaled by 16, so each matrix is conjugated by
/// that scale and applies directly to packed positions.
pub fn palette16(skel: &Skeleton, globals: &[Mat4]) -> Vec<Mat4> {
    let up = Mat4::from_scale(Vec3::splat(16.));
    let down = Mat4::from_scale(Vec3::splat(1. / 16.));
    skel.palette(globals)
        .into_iter()
        .map(|p| up * p * down)
        .collect()
}

/// A model-space matrix (tile units) in the renderer's packed x16 space.
pub fn packed(m: Mat4) -> Mat4 {
    Mat4::from_scale(Vec3::splat(16.)) * m * Mat4::from_scale(Vec3::splat(1. / 16.))
}

/// The reverse: a packed matrix in tile units.
pub fn unpacked(m: Mat4) -> Mat4 {
    Mat4::from_scale(Vec3::splat(1. / 16.)) * m * Mat4::from_scale(Vec3::splat(16.))
}

/// One engine instance's skeletons (by model name) and animation clock. Each
/// `Core` owns one (`ModelManager::rig`) and hands a clone of the `Arc` to the
/// Lua threads of its bundles, so two instances in one process keep apart: a
/// model of the same name in two carts doesn't trample the other's skeleton.
/// The model loader fills it; on the web the main thread forwards entries to
/// the VM worker, which keeps its own.
#[derive(Default)]
pub struct Rig {
    skeletons: RwLock<HashMap<String, Arc<Skeleton>>>,
    /// Engine time in seconds, published by the main loop each frame so the Lua
    /// thread and the renderer sample clips against the same clock.
    clock: AtomicU64,
    /// The cart's bundled `.chunk` files, for `chnk('name')`. Here because
    /// this is what an instance already shares with its Lua threads.
    pub chunks: crate::chnk::Bank,
    /// The cart's saved slots, for `pull` (`stow.rs`).
    pub saves: crate::stow::Saves,
    /// How big each model is, for the Lua threads' colliders (`hit.rs`).
    pub boxes: crate::hit::Boxes,
    /// The web worker's copy of main's textures, for `tex('name')`.
    pub textures: crate::texture::Mirror,
}

impl Rig {
    pub fn new() -> Arc<Rig> {
        Arc::new(Rig::default())
    }

    pub fn set_clock(&self, secs: f64) {
        self.clock.store(secs.to_bits(), Ordering::Relaxed);
    }

    pub fn clock(&self) -> f64 {
        f64::from_bits(self.clock.load(Ordering::Relaxed))
    }

    /// Register a model file's skeleton without building any GPU mesh, for
    /// builds with no device (headless, terminal) so `ent:bone()` still works
    /// there. `name` is the model's base name (file stem).
    pub fn register_from_bytes(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let (doc, buffers, _) = gltf::import_slice(bytes).map_err(|e| e.to_string())?;
        let Some((skin, mesh)) = doc.nodes().find_map(|n| Some((n.skin()?, n.mesh()?))) else {
            return Ok(());
        };
        let (skel, _) = from_gltf(&doc, &skin, &buffers)?;
        let base = name.to_lowercase();
        if let Some(mesh_name) = mesh.name() {
            self.register(
                &format!("{}.{}", base, mesh_name.to_lowercase()),
                skel.clone(),
            );
        }
        self.register(&base, skel);
        Ok(())
    }

    /// Model names are stored lowercased, as the model dictionary does.
    pub fn register(&self, name: &str, skel: Skeleton) {
        if let Ok(mut m) = self.skeletons.write() {
            m.insert(name.to_lowercase(), Arc::new(skel));
        }
    }

    /// Registry entries beyond the first `sent`, for forwarding to the web VM
    /// worker; bumps `sent`. Entries are only ever added, never replaced in bulk.
    pub fn take_new(&self, sent: &mut usize) -> Vec<(String, Skeleton)> {
        let Ok(m) = self.skeletons.read() else {
            return vec![];
        };
        if m.len() <= *sent {
            return vec![];
        }
        *sent = m.len();
        m.iter().map(|(k, v)| (k.clone(), (**v).clone())).collect()
    }

    pub fn lookup(&self, name: &str) -> Option<Arc<Skeleton>> {
        self.skeletons
            .read()
            .ok()
            .and_then(|m| m.get(&name.to_lowercase()).cloned())
    }
}

thread_local! {
    /// The rig of the instance whose VM runs on this thread, for entity methods
    /// (`ent:anim`, `ent:bone`, `ent.bones`), which get no handle of their own.
    /// Set by `init_lua_sys`; a VM thread only ever serves one instance.
    static VM_RIG: std::cell::RefCell<Option<Arc<Rig>>> = const { std::cell::RefCell::new(None) };
}

/// Bind this VM thread to its instance's rig (see `VM_RIG`).
pub fn bind_vm(rig: Arc<Rig>) {
    VM_RIG.with(|r| *r.borrow_mut() = Some(rig));
}

/// This VM thread's rig; an unbound thread gets an empty one.
pub fn vm_rig() -> Arc<Rig> {
    VM_RIG.with(|r| r.borrow_mut().get_or_insert_with(Rig::new).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_bone() -> Skeleton {
        // root at origin, child one unit up Z; rest = bind
        let mut s = Skeleton {
            joints: vec![
                Joint {
                    name: "root".into(),
                    parent: None,
                    link: Mat4::IDENTITY.to_cols_array(),
                    rest: Trs::IDENTITY,
                    inverse_bind: Mat4::IDENTITY.to_cols_array(),
                },
                Joint {
                    name: "tip".into(),
                    parent: Some(0),
                    link: Mat4::IDENTITY.to_cols_array(),
                    rest: Trs {
                        t: [0., 0., 1.],
                        ..Trs::IDENTITY
                    },
                    inverse_bind: Mat4::from_translation(Vec3::new(0., 0., -1.)).to_cols_array(),
                },
            ],
            clips: vec![],
        };
        let q = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        s.clips.push(Clip {
            name: "bend".into(),
            duration: 2.,
            channels: vec![Channel {
                joint: 0,
                path: Path::Rotation,
                interp: Interp::Linear,
                times: vec![0., 2.],
                values: [Quat::IDENTITY.to_array(), q.to_array()].concat(),
            }],
        });
        s
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn rest_pose_palette_is_identity() {
        let s = two_bone();
        let pal = s.palette(&s.globals(&s.sample(None, 0., true)));
        for m in pal {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-5));
        }
    }

    #[test]
    fn rotation_propagates_to_children() {
        let s = two_bone();
        // halfway: 45 degrees about X, so the tip (0,0,1) swings toward -Y
        let g = s.globals(&s.sample(Some(0), 1., true));
        let tip = g[1].transform_point3(Vec3::ZERO);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!(close(tip, Vec3::new(0., -h, h)), "{:?}", tip);
    }

    #[test]
    fn time_wraps_when_looped_and_clamps_otherwise() {
        let s = two_bone();
        let a = s.sample(Some(0), 0.5, true);
        let b = s.sample(Some(0), 2.5, true);
        assert_eq!(a, b);
        let end = s.sample(Some(0), 2., false);
        assert_eq!(s.sample(Some(0), 9., false), end);
    }

    #[test]
    fn step_holds_the_previous_key() {
        let mut s = two_bone();
        s.clips[0].channels[0].interp = Interp::Step;
        let a = s.sample(Some(0), 1.9, true);
        assert_eq!(a[0].r, Quat::IDENTITY.to_array());
    }

    #[test]
    fn overrides_compose_on_top_of_the_clip() {
        let s = two_bone();
        let mut locals = s.sample(None, 0., true);
        let o = BoneOverride {
            rot: [std::f32::consts::FRAC_PI_2, 0., 0.],
            pos: [0., 0., 0.],
        };
        Skeleton::apply_overrides(&mut locals, &[(0, o)]);
        let tip = s.globals(&locals)[1].transform_point3(Vec3::ZERO);
        assert!(close(tip, Vec3::new(0., -1., 0.)), "{:?}", tip);
    }

    fn three_bone() -> Skeleton {
        // an arm along Z: shoulder at 0, elbow at 1, hand at 2
        let mut s = two_bone();
        s.joints[1].name = "elbow".into();
        s.joints.push(Joint {
            name: "hand".into(),
            parent: Some(1),
            link: Mat4::IDENTITY.to_cols_array(),
            rest: Trs {
                t: [0., 0., 1.],
                ..Trs::IDENTITY
            },
            inverse_bind: Mat4::from_translation(Vec3::new(0., 0., -2.)).to_cols_array(),
        });
        s
    }

    #[test]
    fn ik_puts_the_hand_on_a_reachable_point() {
        let s = three_bone();
        let mut st = SkelState::default();
        st.set_reach(
            "hand",
            Some(Reach {
                bone: "hand".into(),
                target: [1., 0.5, 1.],
                chain: 2,
                weight: 1.,
            }),
        );
        let hand = |g: &[Mat4]| g[2].transform_point3(Vec3::ZERO);
        let g = st.pose(&s, 0., &Mat4::IDENTITY);
        assert!(
            (hand(&g) - Vec3::new(1., 0.5, 1.)).length() < 1e-2,
            "{:?}",
            hand(&g)
        );
        // bone lengths hold: only rotations changed
        let elbow = g[1].transform_point3(Vec3::ZERO);
        assert!((elbow.length() - 1.).abs() < 1e-4);
        assert!((hand(&g).distance(elbow) - 1.).abs() < 1e-4);
        // the goal is a world point: an entity standing elsewhere reaches the same spot
        let world = Mat4::from_translation(Vec3::new(5., 0., 0.))
            * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
        st.reach[0].target = world.transform_point3(Vec3::new(1., 0.5, 1.)).to_array();
        let g = st.pose(&s, 0., &world);
        assert!((hand(&g) - Vec3::new(1., 0.5, 1.)).length() < 1e-2);
        // weight 0 leaves the pose alone, and an out of reach point stretches toward it
        st.reach[0].weight = 0.;
        let g = st.pose(&s, 0., &world);
        assert!(close(hand(&g), Vec3::new(0., 0., 2.)));
        st.reach[0].weight = 1.;
        st.reach[0].target = world.transform_point3(Vec3::new(9., 0., 0.)).to_array();
        let g = st.pose(&s, 0., &world);
        assert!(
            (hand(&g) - Vec3::new(2., 0., 0.)).length() < 2e-2,
            "{:?}",
            hand(&g)
        );
    }

    #[test]
    fn an_attachment_sits_on_the_joint_with_the_models_axes() {
        let s = three_bone();
        // rest pose: the hand's attachment frame is a plain move to the joint
        let rest = s.globals(&s.sample(None, 0., true));
        assert!(s
            .attach(&rest, 2)
            .abs_diff_eq(Mat4::from_translation(Vec3::new(0., 0., 2.)), 1e-5));
        // bent 90 degrees about X at the root: the joint and anything on it swing to -Y
        let g = s.globals(&s.sample(Some(0), 2., false));
        let m = s.attach(&g, 2);
        assert!(close(
            m.transform_point3(Vec3::ZERO),
            Vec3::new(0., -2., 0.)
        ));
        assert!(close(m.transform_vector3(Vec3::Z), Vec3::new(0., -1., 0.)));
    }

    #[test]
    fn worn_joints_follow_by_name() {
        let body = three_bone();
        // a glove: the hand joint and one of its own, in another order
        let mut glove = three_bone();
        glove.joints[1].name = "cuff".into();
        let g = body.globals(&body.sample(Some(0), 2., false));
        let w = glove.worn(&body, &g);
        assert!(w[0].abs_diff_eq(g[0], 1e-5));
        assert!(w[2].abs_diff_eq(g[2], 1e-5));
        // "cuff" isn't on the body: rest pose under the worn root
        assert!(close(
            w[1].transform_point3(Vec3::ZERO),
            Vec3::new(0., -1., 0.)
        ));
    }

    #[test]
    fn a_fade_blends_out_of_the_last_clip() {
        let s = two_bone();
        let mut st = SkelState::default();
        st.looped = false;
        st.clip = "bend".into();
        st.start = -2.; // at its end by now = 0: tip at -Y
        st.play(String::new(), 0., 1.);
        let tip = |now: f64| st.globals(&s, now)[1].transform_point3(Vec3::ZERO);
        assert!(close(tip(0.), Vec3::new(0., -1., 0.)));
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!(close(tip(0.5), Vec3::new(0., -h, h)), "{:?}", tip(0.5));
        assert!(close(tip(1.), Vec3::new(0., 0., 1.)));
        assert!(close(tip(5.), Vec3::new(0., 0., 1.)));
    }

    #[test]
    fn parses_a_real_blender_rig() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/test/skin/player.glb");
        let (doc, buffers, _) = gltf::import(path).expect("fixture loads");
        let skin = doc.skins().next().expect("has a skin");
        let (s, remap) = from_gltf(&doc, &skin, &buffers).expect("skin parses");
        assert_eq!(s.joints.len(), 21);
        assert_eq!(remap.len(), 21);
        // parents precede children
        for (i, j) in s.joints.iter().enumerate() {
            if let Some(p) = j.parent {
                assert!(p < i, "{} before its parent", j.name);
            }
        }
        let head = s.joint_index("head").unwrap();
        let neck = s.joint_index("neck").unwrap();
        assert_eq!(s.joints[head].parent, Some(neck));
        let mut names: Vec<&str> = s.clips.iter().map(|c| c.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["carry", "idle", "sit"]);
        // no inverse binds in this file: computed, so the rest pose is unskinned
        let rest = s.sample(None, 0., true);
        for m in s.palette(&s.globals(&rest)) {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-4));
        }
        // This rig's clips are single-frame poses: idle is the rest pose, carry
        // and sit hold a pose. So idle stays put and the other two move.
        for c in &s.clips {
            let ci = s.clip_index(&c.name);
            let mut most = 0f32;
            for k in 0..8 {
                let t = c.duration * k as f32 / 8.;
                for m in s.palette(&s.globals(&s.sample(ci, t, true))) {
                    most = most.max(m.transform_point3(Vec3::Y).distance(Vec3::Y));
                }
            }
            if c.name == "idle" {
                assert!(most < 1e-3, "idle should be the rest pose, moved {}", most);
            } else {
                assert!(most > 0.01, "clip {} doesn't move", c.name);
            }
        }
    }

    #[test]
    fn missing_inverse_binds_come_from_the_rest_pose() {
        let mut s = two_bone();
        for j in &mut s.joints {
            j.inverse_bind = Mat4::IDENTITY.to_cols_array();
        }
        let rest: Vec<Trs> = s.joints.iter().map(|j| j.rest).collect();
        let g = s.globals(&rest);
        for (j, m) in s.joints.iter_mut().zip(g) {
            j.inverse_bind = m.inverse().to_cols_array();
        }
        let pal = s.palette(&s.globals(&rest));
        assert!(pal[1].abs_diff_eq(Mat4::IDENTITY, 1e-5));
    }

    #[test]
    fn rigs_do_not_share() {
        // two instances in one process: same model name, separate clocks
        let (a, b) = (Rig::new(), Rig::new());
        a.register("Walker", two_bone());
        assert!(a.lookup("walker").is_some());
        assert!(b.lookup("walker").is_none());
        a.set_clock(2.5);
        assert_eq!(a.clock(), 2.5);
        assert_eq!(b.clock(), 0.);
        let mut sent = 0;
        assert_eq!(a.take_new(&mut sent).len(), 1);
        assert!(a.take_new(&mut sent).is_empty());
    }
}
