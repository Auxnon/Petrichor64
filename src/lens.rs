//! `lens(f)`: a Lua function run by the gpu, once for every pixel of the
//! finished picture (guide/lens.md).
//!
//! silt turns the function, and every Lua function it calls, into WGSL
//! (`silt_lua::wgsl`). What is here is what only the engine knows: what a lens
//! is handed and may call (`options`), the module around it (`HEAD`), and on
//! main the pipeline (`Glass`). Only the wgsl and its numbers go to main
//! (`LensLook`).
//!
//! The numbers it uses from outside are inputs: `tick` reads them after every
//! `loop()` and sends the ones that changed, with nothing compiled again.

use silt_lua::{
    gc_arena::Gc,
    lua::VM,
    value::Value,
    wgsl::{self, Options, Shader, Ty},
};
use std::sync::LazyLock;

/// The most turns any one loop takes: a loop that never ends would hang the
/// gpu, and take the desktop with it.
pub const LOOP_CAP: u32 = 256;
/// How many numbers, vectors or switches from outside a lens may use.
pub const MAX_VALS: usize = 64;

/// What main needs to draw through a lens.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LensLook {
    Off,
    Set { wgsl: String, vals: Vec<[f32; 4]> },
    /// New numbers for the one that's set.
    Vals(Vec<[f32; 4]>),
}

// ---------------------------------------------------------------- the Lua side

/// What a lens is: `f(p, pic, size)` giving a colour, and the engine's own
/// functions it may call, each one in `HEAD`.
static OPTIONS: LazyLock<Options> = LazyLock::new(|| {
    let (n, v2, v3) = (Ty::Num, Ty::Vec(2), Ty::Vec(3));
    let mut o = Options::new()
        .entry("lens_main")
        .param(v2)
        .param_function("pic")
        .param(v2)
        .returns(v3)
        .inputs("u.v")
        .max_inputs(MAX_VALS)
        .max_turns(LOOP_CAP)
        .function("pic", &[v2], v3, "pic")
        .function("pic", &[n, n], v3, "pic_xy")
        .function("now", &[], n, "now")
        .function("rou", &[n], n, "rou")
        .function("pow", &[n, n], n, "lens_pow")
        .function("rnd", &[], n, "rnd")
        .function("rnd", &[n], n, "rnd_to")
        .function("rnd", &[n, n], n, "rnd_in")
        .function("math.random", &[], n, "rnd");
    for (name, math) in [
        ("flr", "floor"),
        ("ceil", "ceil"),
        ("abs", "abs"),
        ("sin", "sin"),
        ("cos", "cos"),
        ("sqrt", "sqrt"),
        ("atan2", "atan"),
        ("log", "log"),
    ] {
        o = o.alias(name, &format!("math.{math}"));
    }
    o
});

/// A compiled lens: the whole module, and how to read its numbers again.
pub struct Built {
    pub wgsl: String,
    shader: Shader,
}

/// Compile `f`, and all it calls, where it lives.
pub fn build<'gc>(vm: &VM<'gc>, f: &Value<'gc>) -> Result<Built, String> {
    let shader = wgsl::compile(vm, f, &OPTIONS).map_err(|e| e.to_string())?;
    let wgsl = format!("{HEAD}\n{}\n{FOOT}", shader.code);
    Ok(Built { wgsl, shader })
}

/// The lens a VM has on, kept on its thread.
struct Worn {
    /// The function is global `name`: looked up again, so that a script saved
    /// while it runs changes the lens. Else it's kept in the global `KEPT`.
    name: Option<String>,
    built: Built,
    vals: Vec<[f32; 4]>,
    /// Said once, not sixty times a second.
    failed: Option<String>,
}

thread_local! {
    static WORN: std::cell::RefCell<Option<Worn>> = const { std::cell::RefCell::new(None) };
}

/// The global an unnamed lens is kept under.
pub const KEPT: &str = "_lens";

fn same<'gc>(a: &Value<'gc>, b: &Value<'gc>) -> bool {
    matches!((a, b), (Value::Closure(a), Value::Closure(b))
        if Gc::ptr_eq(*a, *b))
}

/// `lens(f)`: compile it and remember it.
pub fn wear<'gc>(vm: &VM<'gc>, f: &Value<'gc>) -> Result<LensLook, String> {
    let built = build(vm, f)?;
    let vals = built.shader.read(vm, f).unwrap_or_default();
    let name = vm.globals.borrow().iter().find_map(|(k, v)| match k {
        Value::String(k) if k.as_str() != KEPT && same(v, f) => Some(k.as_str().to_string()),
        _ => None,
    });
    let look = LensLook::Set {
        wgsl: built.wgsl.clone(),
        vals: vals.clone(),
    };
    WORN.with(|w| {
        *w.borrow_mut() = Some(Worn {
            name,
            built,
            vals,
            failed: None,
        })
    });
    Ok(look)
}

/// `lens()`.
pub fn doff() {
    WORN.with(|w| *w.borrow_mut() = None);
}

/// After a `loop()`: the numbers that changed. When the shader no longer fits
/// (a function it calls was replaced, a number became a vector), or `swapped`,
/// after a script was swapped in, it is compiled again; one that no longer can
/// be is left as it was, with why.
pub fn tick(vm: &VM, swapped: bool) -> Result<Option<LensLook>, String> {
    WORN.with(|w| {
        let mut w = w.borrow_mut();
        let Some(worn) = w.as_mut() else {
            return Ok(None);
        };
        let key = worn.name.as_deref().unwrap_or(KEPT);
        let Some(f) = vm.globals.borrow().get_str(key).copied() else {
            return Ok(None);
        };
        let done = (|| {
            let now = if swapped { None } else { worn.built.shader.read(vm, &f) };
            if let Some(now) = now {
                if now == worn.vals {
                    return Ok(None);
                }
                worn.vals = now.clone();
                return Ok(Some(LensLook::Vals(now)));
            }
            let built = build(vm, &f)?;
            let vals = built.shader.read(vm, &f).unwrap_or_default();
            if built.wgsl == worn.built.wgsl && vals == worn.vals {
                worn.built = built;
                return Ok(None);
            }
            worn.built = built;
            worn.vals = vals.clone();
            Ok(Some(LensLook::Set {
                wgsl: worn.built.wgsl.clone(),
                vals,
            }))
        })();
        match done {
            Err(e) if worn.failed.as_ref() == Some(&e) => Ok(None),
            Err(e) => {
                worn.failed = Some(e);
                Err(worn.failed.clone().unwrap())
            }
            ok => {
                worn.failed = None;
                ok
            }
        }
    })
}

// ------------------------------------------------------------------ the module

/// Before the compiled functions: the bindings, and the engine's functions a
/// lens can call.
const HEAD: &str = r#"struct U {
	size: vec2<f32>,
	time: f32,
	pad: f32,
	v: array<vec4<f32>, 64>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var t_pic: texture_2d<f32>;
@group(0) @binding(2) var s_pic: sampler;
var<private> seed: f32;

struct Frag {
	@builtin(position) pos: vec4<f32>,
	@location(0) uv: vec2<f32>,
};
@vertex
fn vs(@builtin(vertex_index) i: u32) -> Frag {
	let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
	var out: Frag;
	out.pos = vec4<f32>(p * 2. - 1., 0., 1.);
	out.uv = vec2<f32>(p.x, 1. - p.y);
	return out;
}
fn pic(at: vec2<f32>) -> vec3<f32> {
	let c = textureSampleLevel(t_pic, s_pic, at, 0.).rgb;
	if (!SRGB) { return c; }
	return select(1.055 * pow(c, vec3<f32>(1. / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}
fn pic_xy(x: f32, y: f32) -> vec3<f32> {
	return pic(vec2<f32>(x, y));
}
fn shown(c: vec3<f32>) -> vec3<f32> {
	let s = clamp(c, vec3<f32>(0.), vec3<f32>(1.));
	if (!SRGB) { return c; }
	return select(pow((s + 0.055) / 1.055, vec3<f32>(2.4)), s / 12.92, s <= vec3<f32>(0.04045));
}
fn now() -> f32 {
	return u.time;
}
fn rnd() -> f32 {
	seed = fract(sin(seed * 78.233 + 12.9898) * 43758.547);
	return seed;
}
fn rnd_to(a: f32) -> f32 {
	return rnd() * a;
}
fn rnd_in(a: f32, b: f32) -> f32 {
	return a + rnd() * (b - a);
}
fn rou(a: f32) -> f32 {
	return floor(a + 0.5);
}
fn lens_pow(a: f32, b: f32) -> f32 {
	if (b == 0.) { return 1.; }
	let odd = abs(b) % 2. == 1.;
	return pow(abs(a), b) * select(1., -1., a < 0. && odd);
}
"#;

/// After them: the pixel.
const FOOT: &str = "@fragment
fn fs(in: Frag) -> @location(0) vec4<f32> {
	seed = fract(sin(dot(in.pos.xy, vec2<f32>(12.9898, 78.233)) + fract(u.time) * 91.7) * 43758.547);
	return vec4<f32>(shown(lens_main(in.uv, u.size)), 1.0);
}
";

/// A lens on the gpu: the finished picture is drawn into `target`, and from
/// there through the function onto the window.
#[cfg(feature = "headed")]
pub struct Glass {
    wgsl: String,
    pub pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    buf: wgpu::Buffer,
    pub target: wgpu::TextureView,
    pub group: wgpu::BindGroup,
    size: (u32, u32),
}

#[cfg(feature = "headed")]
const UNIFORM_BYTES: u64 = 16 + 16 * MAX_VALS as u64;

/// The whole module, for a target of this format. A lens sees colours as
/// `'808080'` spells them, half way; an sRGB target reads and takes them in
/// light, where that is a fifth.
#[cfg(feature = "headed")]
fn module(wgsl: &str, format: wgpu::TextureFormat) -> String {
    format!("const SRGB = {};\n{wgsl}", format.is_srgb())
}

#[cfg(feature = "headed")]
impl Glass {
    /// The glass for `wgsl` at this size, keeping what it can of `old`.
    pub fn fit(
        old: Option<Glass>,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        wgsl: &str,
    ) -> Result<Glass, String> {
        match old {
            Some(g) if g.wgsl == wgsl && g.size == size => Ok(g),
            Some(mut g) if g.wgsl == wgsl => {
                (g.target, g.group) = Self::target(device, &g.layout, &g.buf, format, size);
                g.size = size;
                Ok(g)
            }
            _ => Self::new(device, format, size, wgsl),
        }
    }

    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        wgsl: &str,
    ) -> Result<Glass, String> {
        // On the web the answer would only come later, and the translation is
        // the same one that is checked here.
        #[cfg(not(target_arch = "wasm32"))]
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lens"),
            source: wgpu::ShaderSource::Wgsl(module(wgsl, format).into()),
        });
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lens"),
            entries: &[
                entry(
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let pipeline = crate::post::pipeline(
            device,
            &shader,
            "lens",
            &[Some(&layout)],
            ("vs", "fs"),
            format,
        );
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lens"),
            size: UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(e.to_string());
        }
        let (target, group) = Self::target(device, &layout, &buf, format, size);
        Ok(Glass {
            wgsl: wgsl.to_string(),
            pipeline,
            layout,
            buf,
            target,
            group,
            size,
        })
    }

    fn target(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buf: &wgpu::Buffer,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> (wgpu::TextureView, wgpu::BindGroup) {
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("lens"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        // clamped to the edge, and smooth between pixels
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lens"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        (view, group)
    }

    /// This frame's clock and numbers.
    pub fn load(&self, queue: &wgpu::Queue, time: f32, vals: &[[f32; 4]]) {
        let mut all = vec![[self.size.0 as f32, self.size.1 as f32, time, 0.]];
        all.extend(vals.iter().take(MAX_VALS));
        queue.write_buffer(&self.buf, 0, bytemuck::cast_slice(&all));
    }
}

/// The wgsl of a lens as naga sees it, for the tests.
#[cfg(test)]
mod tests {
    use super::*;
    use silt_lua::{lua::Lua, prelude::Compiler, value::ExVal};

    /// Run `src`, which defines a global `f`, and translate it.
    fn lens(src: &str) -> Result<(Built, Vec<[f32; 4]>), String> {
        let mut lua = Lua::new_with_standard();
        let mut c = Compiler::new();
        lua.run(Some("t"), src, &mut c).map_err(|e| format!("{e:?}"))?;
        let mut got = Err("never ran".to_string());
        let _: Result<(), silt_lua::error::SiltError> = lua.enter(|vm, _| {
            let f = vm.globals.borrow().get_str("f").copied().unwrap();
            got = build(vm, &f).map(|b| {
                let v = b.shader.read(vm, &f).unwrap();
                (b, v)
            });
            Ok(())
        });
        got
    }

    #[cfg(feature = "headed")]
    fn check(wgsl: &str) {
        use wgpu::naga;
        let wgsl = &module(wgsl, wgpu::TextureFormat::Rgba8UnormSrgb);
        let m = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|e| panic!("{}\n{wgsl}", e.emit_to_string(wgsl)));
        naga::valid::Validator::new(Default::default(), naga::valid::Capabilities::empty())
            .validate(&m)
            .unwrap_or_else(|e| panic!("{e:?}\n{wgsl}"));
    }

    #[cfg(feature = "headed")]
    #[test]
    fn what_a_lens_can_say_is_good_wgsl() {
        for body in [
            "return pic(p)",
            "return 1",
            "return p.x, p.y, 0",
            "return vec4(p.x, 1, 0, 1)",
            "return pic(p.x, 1 - p.y) * 0.5 + vec3(0.1, 0, 0)",
            "local a, b = 1, 2.5 a, b = b, a a += p.x return a - b",
            "local c = 1 if p.x > 0.5 and p.y < 2 then c = 2 elseif p.x < 0.1 then c = 3 else local d = 5 c = d end return c",
            "local s = 0 for i = 1, 4 do local k = i * 2 if k > 3 then break end s = s + k end return s",
            "local s = 0 for x = -2, 2 do for y = 2, -2, -1 do s = s + pic(p + vec2(x, y) / size).x end end return s / 25",
            "local s = 0 while s < 5 do s = s + 1 if s == 3 then break end end return s",
            "local s = 0 while true do if s > 3 then break else s = s + 1 end end return s",
            "if p.x > 1 then return pic(p) end local h = p.x > 0 and 1 or 2 return math.sin(h) * 2",
            "if p.x > 1 and p.y > 1 or p.x < 0 then return 1 else return 0 end",
            "local x, y = p:unpack() return math.max(math.sin(x), math.abs(y), 0.5)",
            "local v = vec3(1, 2, 3) return pic(p):dot(v:normalize()) * v:length()",
            "local c = pic(p) return c:lerp(vec3(1, 1, 1) * c:dot(vec3(.3, .6, .1)), 0.5)",
            "local on = not (p.x == p.y or p.x ~= 2) return on and p.x or p.y",
            "return p.x < .3 and 0 or p.x < .6 and .5 or 1",
            "return (p.x % 0.1) * 10 // 1 + p.y ^ 2 + p.y ^ -1.5 + 7 % 3 + 2 ^ 8",
            "local step = p.x - 0.5 local s = 0 for i = 0, 1, step do s = s + i end return s",
            "p = p * 2 return pic(p)",
            "return math.min(pic(p), vec3(.5, .5, .5))",
            "return p.x > .5 and pic(p) or pic(p) * .2",
            "return math.pi / math.fmod(p.x, 2) + math.atan(p.y, p.x) + math.random()",
        ] {
            let src = format!("function f(p, pic, size) {body} end");
            match lens(&src) {
                Ok((b, _)) => check(&b.wgsl),
                Err(e) => panic!("{body}\n{e}"),
            }
        }
    }

    #[cfg(feature = "headed")]
    #[test]
    fn it_calls_the_carts_functions_and_reads_its_numbers() {
        let (b, v) = lens(
            "amt = 3 on = true tint = vec3(1, 2, 3)
             local depth = 0.5
             function wave(x, k) return math.sin(x * k) * amt end
             function blur(q, get) return (get(q) + get(q + vec2(depth, 0))) / 2 end
             function f(p, pic)
                 local c = blur(p, pic) * tint
                 if on then c = c * wave(p.x, 2) + c * wave(1, 2) end
                 return c
             end",
        )
        .unwrap();
        check(&b.wgsl);
        assert_eq!(v.len(), 4);
        for want in [[3., 0., 0., 0.], [1., 0., 0., 0.], [1., 2., 3., 0.], [0.5, 0., 0., 0.]] {
            assert!(v.contains(&want), "{want:?} in {v:?}");
        }
        // `wave` is used with one set of types, so it's there once
        assert_eq!(b.wgsl.matches("_wave(").count(), 3);
    }

    /// Draw through `b` onto an 8x8 target of floats, and read it back.
    #[cfg(feature = "headed")]
    fn drawn(device: &wgpu::Device, queue: &wgpu::Queue, b: &Built, v: &[[f32; 4]]) -> Vec<[f32; 3]> {
        let format = wgpu::TextureFormat::Rgba16Float;
        let g = Glass::fit(None, device, format, (8, 8), &b.wgsl).unwrap();
        g.load(queue, 1.5, v);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&g.pipeline);
            pass.set_bind_group(0, &g.group, &[]);
            pass.draw(0..4, 0..1);
        }
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buf.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: usize, y: usize, c: usize| {
            let i = y * 256 + x * 8 + c * 2;
            // a half float
            let h = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
            let (exp, frac) = ((h >> 10) as i32 & 31, (h & 1023) as f32 / 1024.);
            let n = if exp == 0 { frac * 2f32.powi(-14) } else { (1. + frac) * 2f32.powi(exp - 15) };
            if h >> 15 == 1 { -n } else { n }
        };
        (0..64).map(|i| [0, 1, 2].map(|c| at(i % 8, i / 8, c))).collect()
    }

    /// The same functions in Lua and on the gpu, at every pixel of a small
    /// target: a translation can be good WGSL and still say something else.
    #[cfg(feature = "headed")]
    #[test]
    fn the_gpu_says_what_lua_says() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("no GPU adapter: skipping");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        for body in [
            "return p.x, p.y, p.x * p.y",
            "local a, b = p.x, p.y a, b = b, a if a > b then a, b = b, a + 1 end return a, b, a - b",
            "local c = 1 if p.x > 0.5 and p.y < .4 then c = 2 elseif p.x < 0.2 or p.y > .8 then c = 3 else local d = 5 c = d end return c",
            "local s = 0 for i = 1, 9 do local k = i * p.x if k > 3 then break end s = s + k end return s",
            "local s = 0 for i = 1, 3 do for j = i, 1, -1 do if j == 2 then s = s + p.y else s = s * 2 + 1 end end end return s",
            "local s, n = p.x, 0 while s < 5 do s = s * 1.5 + .1 n = n + 1 if n == 6 then break end end return s, n, 0",
            "local n = 0 while true do if n > p.x * 8 then break else n = n + 1 end end return n",
            "for i = 0, 1, .125 do if i > p.x then return i end end return 7",
            "return (p.x - .5) % .3, (p.y - .5) // .2, (p.x - .5) ^ 3",
            "return (p.x - .5) ^ 2, p.y ^ 2.5, -p.x ^ 2",
            "return p.x > .3 and p.y or p.x > .1 and 2 or 3",
            "local on = p.x > .5 or not (p.y > .5) if not on then return 0 end return on and 1 or 2",
            "local v = vec3(p.x, p.y, 1) return v:dot(vec3(1, 2, 3)), v:length(), v:normalize().x",
            "local v = vec2(p.x, 1):lerp(p, .25) local x, y = v:unpack() return x, y, v:distance(p)",
            "local v = p * 2 - vec2(1, 1) return v.x, (-v).y, v == p and 1 or 0",
            "return math.max(p.x, p.y, .4), math.min(p.x, .3), math.floor(p.x * 5)",
            "return math.sin(p.x * 9), math.cos(p.y * 9), math.abs(p.x - .5) / math.sqrt(p.y)",
            "return tri(p.x * 3) * amt, tri(p.y * 2), on and tint.y or 0",
            "local q = p q = q * 2 local r = q q = q + p return q.x, r.x, r.y",
            "local a = p.x local b = a a = a + 1 for i = 1, 2 do b = a a = a * 2 end return a, b, 0",
            "return vec3(p.y, p.x, 1):unpack()",
            "local v = vec3(p:unpack()) return v.y, v.x, v.z",
            "local s = 0 for i = 1, 9 do if i > 2 then if i > p.x * 9 then continue end s += i end end return s",
            "local n = 0 repeat local k = n * .1 n = n + 1 until k > p.x return n",
            "local function g(x) return x * 2, x + 1 end local a, b = g(p.x) return a, b, 0",
            "local q = quat.axis(vec3(0, 0, 1), p.x * 3) local v = q * vec3(1, p.y, 0) return v.x, v.y, v.z",
        ] {
            let src = format!(
                "amt = 0.75 on = true tint = vec3(0, 2.5, 0)
                 function tri(x) local f = x % 1 if f < .5 then return f * 2 end return 2 - f * 2 end
                 function f(p, pic, size) {body} end"
            );
            let (b, v) = lens(&src).unwrap_or_else(|e| panic!("{body}\n{e}"));
            let got = drawn(&device, &queue, &b, &v);
            let mut lua = Lua::new_with_standard();
            let mut c = Compiler::new();
            lua.run(Some("t"), &src, &mut c).unwrap();
            for (i, got) in got.iter().enumerate() {
                let (x, y) = ((i % 8) as f64 / 8. + 0.0625, (i / 8) as f64 / 8. + 0.0625);
                let ask = format!(
                    "local a, b, c = f(vec2({x}, {y}), nil, vec2(8, 8)) if b == nil then b, c = a, a end return vec3(a, b, c)"
                );
                let want = match lua.run(None, &ask, &mut c) {
                    Ok(ExVal::Vec3(v)) => v.0.to_array(),
                    other => panic!("{body}: {other:?}"),
                };
                for k in 0..3 {
                    let off = (got[k] - want[k]).abs();
                    assert!(off < 0.004 * want[k].abs().max(1.), "{body}\nat {x}, {y}: gpu {got:?}, lua {want:?}\n{}", b.wgsl);
                }
            }
        }
    }

    #[test]
    fn what_it_cant_is_said_plainly() {
        for (src, want) in [
            ("function f(p) return {1} end", "tables"),
            ("function f(p) return 'a' end", "strings"),
            ("function f(p) z = 1 return 1 end", "sets a global"),
            ("function f(p) return zip end", "'zip' is nil"),
            ("function f(p) return g(p) end function g(q) return f(q) end", "calls itself"),
            ("function g(x) return x.q end function f(p) return g(p) end", "in 'g': 'q' is not a field of vec2"),
            ("function f(p) if p.x > 1 then return 1 end end", "returns nothing"),
            ("function f(p) local c if p.x > 1 then c = 1 end return c end", "may still be nil"),
            ("local t = {f = f} function f(p) return t end", "table"),
            ("function f(p) return p + vec3(1, 2, 3) end", "between a vec2 and a vec3"),
            ("function f(p) for k, v in pairs(p) do end return 1 end", "for i = a, b"),
            ("function f(p) print(p) return 1 end", "'print' can't be called"),
            ("function f(p) p.x = 1 return 1 end", "make a new vector"),
            ("function f(p) return p.x > 1 and 1 end", "'or y'"),
            ("function f(p) for i = 1, 300 do end return 1 end", "more than 256 times"),
            ("function f(p, pic, size, more) return 1 end", "takes 4 arguments"),
            ("function f(p) return pic(1, 2, 3) end", "'pic' takes a vec2 or a number, a number"),
            ("function f(p)\n local a = 1\n return a .. 'x'\nend", "line 3: in 'f': strings"),
        ] {
            match lens(src) {
                Ok((b, _)) => panic!("{src} was taken:\n{}", b.wgsl),
                Err(e) => assert!(e.contains(want), "{src}\n said: {e}\n want: {want}"),
            }
        }
    }
}
