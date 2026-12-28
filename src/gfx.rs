use crate::host::Request;
use crate::{ent::EntityUniforms, global::GuiStyle, post::Post, texture::TexTuple};
use crate::{global::GuiParams, render, texture::TexManager};
use bytemuck::{Pod, Zeroable};
use glam::{vec2, vec3, Mat4};
use std::mem;
use std::sync::Arc;
use wgpu::{util::DeviceExt, BindGroup, Buffer, CompositeAlphaMode, RenderPipeline, Texture};
use wgpu::{BackendOptions, ExperimentalFeatures, Features, Trace};
use winit::{dpi::PhysicalSize, window::Window};

const MAX_ENTS: u64 = 10000;

pub struct Gfx<'w> {
    pub uniform_buf: Buffer,
    pub uniform_alignment: u64,
    pub entity_bind_group: BindGroup,
    #[allow(dead_code)]
    entity_uniform_buf: Buffer,
    pub main_bind_group: BindGroup,
    pub master_texture: Texture,
    pub post: Post,
    /// The cart's `lens`, while it has one on.
    pub lens: Option<crate::lens::Glass>,
    pub main_layout: wgpu::BindGroupLayout,
    pub gui_aux_layout: wgpu::BindGroupLayout,
    pub render_pipeline: wgpu::RenderPipeline,
    /// The shadow map (guide/shdw.md): a square depth target rendered from
    /// the lum{} light's POV, sampled by fs_main. Not resized with the window;
    /// `shdw{size=}` sets its edge length (see `set_shadow_size`).
    pub shadow_view: wgpu::TextureView,
    pub shadow_bind_group: wgpu::BindGroup,
    shadow_layout: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    /// Current edge length of the shadow map in texels.
    pub shadow_size: u32,
    pub shadow_pipeline: wgpu::RenderPipeline,
    /// Skinned-mesh variants of the two pipelines above (src/skeleton.rs).
    pub skinned_pipeline: wgpu::RenderPipeline,
    pub skinned_shadow_pipeline: wgpu::RenderPipeline,
    pub palette_layout: wgpu::BindGroupLayout,
    /// Where a finished frame goes: a window's swapchain, or a texture a host
    /// samples.
    pub target: Target<'w>,
    /// The target's colour format: what the post and gui-overlay pipelines
    /// were built for.
    pub format: wgpu::TextureFormat,
    /// Physical pixels per logical point on the display the target is shown
    /// on. Whoever owns the window keeps it current (`set_scale`).
    pub scale: f64,
    /// What a window would be asked to do (title, fullscreen, size). `Gfx`
    /// has no window to ask: the host takes these and decides.
    requests: std::cell::RefCell<Vec<Request>>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub depth_texture: wgpu::TextureView,
    /// The window's (surface's) size in physical pixels: what the post pass
    /// draws, and the aspect ratio everything uses.
    pub size: winit::dpi::PhysicalSize<u32>,
    /// What the scene renders at (`post` and `depth_texture`): `crt_resolution`
    /// pixels wide, never wider than the window, at the window's aspect. The
    /// look is low-res anyway, and rendering every physical pixel made the
    /// cost grow with the display: 4x on a 2x (Retina) screen, 7x at 5K
    /// fullscreen, for detail the CRT pass throws away. See `internal_size`.
    pub render_size: winit::dpi::PhysicalSize<u32>,
    /// The gui drawn straight onto the window in the post pass (no depth), so
    /// with the LCD monitor it stays sharp at full resolution instead of being
    /// squeezed through the scene's internal resolution. The CRT monitor still
    /// draws it in the scene, so it curves and scanlines with everything else.
    pub gui_overlay_pipeline: wgpu::RenderPipeline,
    /// Whole-pixel sprites onto the finished frame (crisp.rs).
    pub crisp_pipeline: wgpu::RenderPipeline,
    /// The same into the scene, for the CRT pass to bend with the rest.
    pub crisp_scene_pipeline: wgpu::RenderPipeline,
    /// The `crt_resolution` that `render_size` was last derived from.
    render_res: f32,
    /// The CRT pass is on, so the scene's pixels are the tube's cells: a whole
    /// number of window pixels each (`grid`).
    crt: bool,
    /// The atlas's (mag, min) nearest filtering as `set_filter_mode` last set
    /// it, so a restored device gets the same chip look.
    filter: Option<(bool, bool)>,
    /// A frame was submitted since the last `flush_unsubmitted`.
    pub submitted: std::cell::Cell<bool>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalUniforms {
    view: [[f32; 4]; 4],
    persp: [[f32; 4]; 4],
    adjustments: [[f32; 4]; 4],
    specs: [f32; 4],
    // L0 retro lighting: directional sun. `light_color.w` carries ambient.
    light_dir: [f32; 4],
    light_color: [f32; 4],
    // L2 distance fog: rgb + w = far distance (w=0 disables).
    fog_color: [f32; 4],
    // L2 hemisphere ambient: sky rgb (w>0 enables) + ground rgb. Sun shape only.
    amb_sky: [f32; 4],
    amb_ground: [f32; 4],
    // lum{} shape state: xyz = world pos (cone/sphere), w = falloff range.
    light_pos: [f32; 4],
    // x = shape (0=sun,1=cone,2=sphere), y = cone half-angle (radians).
    light_shape: [f32; 4],
    // Light-space view*proj for the shadow map.
    light_view_proj: [[f32; 4]; 4],
    // x = shdw() on/off.
    shadow_on: [f32; 4],
    // Chip-owned render state: x = 3-point texture filtering (R43).
    chip: [f32; 4],
}
// pub const OPENGL_TO_WGPU_MATRIX: Mat4 = Mat4:new()
//     1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.5, 1.0,
// };

fn create_depth_texture(
    size: PhysicalSize<u32>,
    device: &wgpu::Device,
) -> (wgpu::Texture, wgpu::TextureView, wgpu::Sampler) {
    let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
        size: wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        label: Some("depth"),
        view_formats: &[],
    });

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        // 4.
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        compare: Some(wgpu::CompareFunction::LessEqual), // 5.
        lod_min_clamp: 0.0,
        lod_max_clamp: 100.0,
        ..Default::default()
    });

    let view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());
    (depth_texture, view, sampler)
}

/// Where a finished frame goes.
pub enum Target<'w> {
    /// A window's swapchain, acquired and presented each frame (`chor`).
    Surface {
        window: Arc<Window>,
        /// `None` only between `release_surface` and the `Gfx` that replaces
        /// this one.
        surface: Option<wgpu::Surface<'w>>,
        config: wgpu::SurfaceConfiguration,
        /// Kept so the surface can be rebuilt without tearing down the device,
        /// the pipelines, or the running game — Android destroys the native
        /// window when the app is backgrounded (screen sleep) and hands back a
        /// *new* one on resume, at which point the old surface is dead. See
        /// `recreate_surface`.
        instance: wgpu::Instance,
    },
    /// A texture of the engine's own on a host's device. The host samples
    /// `view`; it's remade on resize.
    Texture {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
}

/// A device to build a `Gfx` on, and where its frames will go: from
/// `Gfx::connect` (a window) or `Gfx::host_link` (a host's device).
pub struct GpuLink<'w> {
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: PhysicalSize<u32>,
    scale: f64,
    to: LinkTarget<'w>,
}

enum LinkTarget<'w> {
    Surface {
        window: Arc<Window>,
        instance: wgpu::Instance,
        surface: wgpu::Surface<'w>,
        adapter: wgpu::Adapter,
    },
    Host {
        format: wgpu::TextureFormat,
    },
}

/// The texture a hosted instance draws its finished frame into. `COPY_SRC`
/// so the host (and `CHOR_SNAP`) can read it back.
fn host_texture(
    device: &wgpu::Device,
    size: PhysicalSize<u32>,
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("petrichor instance target"),
        size: wgpu::Extent3d {
            width: size.width.max(1),
            height: size.height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

impl<'w> Gfx<'w> {
    /// A surface on the window and a device to draw it with: the half of
    /// `Core::new` that a lost GPU has to redo (`gpu_loss.rs`). Fails rather than exits, so
    /// a restore can try again later. `instance` reuses one: natively a second
    /// instance on the same window crashes the driver (seen on NVIDIA), and on
    /// the web a new one can settle on another backend than the canvas has.
    pub async fn connect(
        rwindow: Arc<Window>,
        instance: Option<wgpu::Instance>,
    ) -> Result<GpuLink<'w>, String> {
        // On the web the canvas often isn't laid out yet at init, so
        // inner_size() reports 0x0 — which makes the surface config and every
        // texture derived from it 0x0 and Dawn/WebGPU rejects them. Start from a
        // sane default; the first Resized event reconfigures to the real size.
        let size = {
            let s = rwindow.inner_size();
            if s.width == 0 || s.height == 0 {
                winit::dpi::PhysicalSize::new(640, 548)
            } else {
                s
            }
        };

        // The instance is a handle to our GPU
        // BackendBit::PRIMARY => Vulkan + Metal + DX12 + Browser WebGPU
        // Chrome on Linux exposes `navigator.gpu` without a WebGPU adapter;
        // the detection drops WebGPU there so WebGL2 gets used instead.
        let instance = match instance {
            Some(i) => i,
            None => {
                wgpu::util::new_instance_with_webgpu_detection(wgpu::InstanceDescriptor {
                    backends: default_backends(),
                    memory_budget_thresholds: wgpu::MemoryBudgetThresholds {
                        for_resource_creation: None,
                        for_device_loss: None,
                    },
                    backend_options: BackendOptions::from_env_or_default(),
                    flags: wgpu::InstanceFlags::empty(),
                    display: None,
                })
                .await
            }
        };
        // let arc_window = std::sync::Arc::new(window);
        // arc_window.inn

        // wgpu::Backends::all());
        let surface = instance
            .create_surface(rwindow.clone())
            .map_err(|e| format!("could not create a surface: {e}"))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| format!("no graphics adapter: {e}"))?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                trace: Trace::Off, // TODO make this on, where should it save?
                experimental_features: ExperimentalFeatures::disabled(),
                label: None,
                required_features: Features::empty(),
                required_limits: wgpu::Limits {
                    // No shader uses storage textures today; capped at what the
                    // adapter offers so devices with fewer (e.g. SwiftShader's 4)
                    // still get a device instead of failing outright.
                    max_storage_textures_per_shader_stage: adapter
                        .limits()
                        .max_storage_textures_per_shader_stage
                        .min(8),
                    ..base_limits(&adapter)
                },
                memory_hints: wgpu::MemoryHints::Performance, // TODO try setting this to manual, how much memory do we need?
            })
            .await
            .map_err(|e| format!("no graphics device: {e}"))?;
        crate::gpu_loss::watch(&device);
        Ok(GpuLink {
            device,
            queue,
            size,
            scale: rwindow.scale_factor(),
            to: LinkTarget::Surface {
                window: rwindow,
                instance,
                surface,
                adapter,
            },
        })
    }

    /// A link onto a host's device: frames go to a texture of `size` physical
    /// pixels in the host's `format`, which the host samples. The device is
    /// the host's to watch: no loss callback or error handler is installed.
    pub fn host_link(gpu: &crate::host::HostGpu, size: (u32, u32), scale: f64) -> GpuLink<'w> {
        GpuLink {
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            size: PhysicalSize::new(size.0.max(1), size.1.max(1)),
            scale,
            to: LinkTarget::Host { format: gpu.format },
        }
    }

    /// Everything on the device: pipelines, the atlas (from `tex_manager`'s
    /// CPU copy), the scene targets. Returns the gui and sky pipelines for `Gui`.
    pub fn build(
        link: GpuLink<'w>,
        tex_manager: &TexManager,
    ) -> (Self, RenderPipeline, RenderPipeline) {
        let GpuLink {
            device,
            queue,
            size,
            scale,
            to,
        } = link;
        let backend = device.adapter_info().backend;

        //this order is important, since models can load their own textures we need assets to init first

        let TexTuple {
            view: diffuse_texture_view,
            sampler: diffuse_sampler,
            texture: diff_tex,
        } = tex_manager.finalize(&device, &queue);

        let (target, format) = match to {
            LinkTarget::Surface {
                window,
                instance,
                surface,
                adapter,
            } => {
                let surface_caps = surface.get_capabilities(&adapter);
                // Prefer sRGB surface formats; fall back to first available
                let surface_format = surface_caps
                    .formats
                    .iter()
                    .copied()
                    .find(|f| f.is_srgb())
                    .unwrap_or(surface_caps.formats[0]);

                // CHOR_SNAP test grabs read the presented frame back, which needs
                // COPY_SRC on the swapchain; only asked for when grabbing.
                #[cfg(not(target_arch = "wasm32"))]
                let snap_usage = if crate::snap::enabled()
                    && surface_caps.usages.contains(wgpu::TextureUsages::COPY_SRC)
                {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                };
                #[cfg(target_arch = "wasm32")]
                let snap_usage = wgpu::TextureUsages::empty();
                let config = wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | snap_usage,
                    desired_maximum_frame_latency: 1,
                    format: surface_format,
                    width: size.width,
                    height: size.height,
                    // present_mode: wgpu::PresentMode::Immediate, TODO used to be immediate, what have we
                    // lost? can we check if immediate is better?
                    present_mode: wgpu::PresentMode::Fifo,
                    // Ask for what the surface actually supports. `Opaque` was hardcoded,
                    // which is fine on desktop and the web but fatal on Android, where the
                    // surface reports only `[Inherit]` — `Surface::configure` fails
                    // validation and the app dies before drawing a frame. Opaque is still
                    // preferred where it exists (the engine draws a full-screen opaque
                    // image, and letting the compositor blend costs work for nothing).
                    alpha_mode: if surface_caps
                        .alpha_modes
                        .contains(&CompositeAlphaMode::Opaque)
                    {
                        CompositeAlphaMode::Opaque
                    } else {
                        surface_caps.alpha_modes[0]
                    },
                    view_formats: vec![],
                    color_space: wgpu::SurfaceColorSpace::Auto,
                };
                surface.configure(&device, &config);
                let format = config.format;
                (
                    Target::Surface {
                        window,
                        surface: Some(surface),
                        config,
                        instance,
                    },
                    format,
                )
            }
            LinkTarget::Host { format } => {
                let (texture, view) = host_texture(&device, size, format);
                (Target::Texture { texture, view }, format)
            }
        };

        let entity_uniform_size = mem::size_of::<EntityUniforms>() as wgpu::BufferAddress;

        let uniform_alignment =
            device.limits().min_uniform_buffer_offset_alignment as wgpu::BufferAddress;
        assert!(entity_uniform_size <= uniform_alignment);

        let entity_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: MAX_ENTS * uniform_alignment,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // let index_format = wgpu::IndexFormat::Uint16;

        let entity_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(entity_uniform_size),
                },
                count: None,
            }],
            label: Some("entity bind group layout"),
        });
        let entity_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &entity_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &entity_uniform_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(entity_uniform_size),
                }),
            }],
            label: Some("entity bind group"),
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader"),
            source: wgpu::ShaderSource::Wgsl(main_shader_source(backend).into()),
        });

        let main_uniform_size = mem::size_of::<GlobalUniforms>() as wgpu::BufferAddress;

        let main_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("main bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(main_uniform_size), //wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true }, //wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // let gui_uniform_size = mem::size_of::<GuiUniforms>() as wgpu::BufferAddress;
        let gui_aux_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gui secondary bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true }, //wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true }, //wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true }, //wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });

        let (mx_view, mx_persp, _mx_model) = render::generate_matrix(
            size.width as f32 / size.height as f32,
            vec3(0., 0., 0.),
            vec2(0., 0.),
            0.,
        );

        let render_uniforms = GlobalUniforms {
            view: mx_view.to_cols_array_2d(),
            persp: mx_persp.to_cols_array_2d(),
            adjustments: Mat4::ZERO.to_cols_array_2d(),
            specs: [0.0, 0.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, -1.0, 0.0],
            light_color: [0.0, 0.0, 0.0, 1.0], // fullbright: color 0 + ambient 1
            fog_color: [0.0, 0.0, 0.0, 0.0],   // fog off
            amb_sky: [0.0, 0.0, 0.0, 0.0],     // w=0 => flat ambient
            amb_ground: [0.0, 0.0, 0.0, 0.0],
            light_pos: [0.0, 0.0, 0.0, 0.0],
            light_shape: [0.0, 0.0, 0.0, 0.0], // shape=0 => sun
            light_view_proj: Mat4::ZERO.to_cols_array_2d(),
            shadow_on: [0.0, 0.0, 0.0, 0.0],
            chip: [0.0, 0.0, 0.0, 0.0],
        };

        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Uniform Buffer"),
            contents: bytemuck::bytes_of(&render_uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        // ============ Shadow map (guide/shdw.md) ============
        // A small, deliberately low-resolution depth target by default — not
        // tied to the window size; shdw{size=} rebuilds it — rendered from the
        // lum{} light's point of view (shadow_vs_main) and sampled with a
        // hardware comparison sampler in fs_main. Off by default (shdw());
        // when off the pass still runs (a handful of triangles into an
        // unsampled target) rather than branching pipeline setup itself.
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(wgpu::CompareFunction::LessEqual),
            lod_min_clamp: 0.0,
            lod_max_clamp: 1.0,
            ..Default::default()
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let shadow_size = SHADOW_MAP_SIZE;
        let (shadow_view, shadow_bind_group) =
            make_shadow_target(&device, &shadow_layout, &shadow_sampler, shadow_size);
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Shadow Pipeline Layout"),
                bind_group_layouts: &[Some(&main_layout)],
                ..Default::default()
            });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None,
            label: Some("Shadow Pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("shadow_vs_main"),
                buffers: &[
                    Some(crate::model::Vertex::desc()),
                    Some(crate::ent::EntityUniforms::desc()),
                ],
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: SHADOW_DEPTH_BIAS,
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
        });

        let render_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Render Pipeline Layout"),
                bind_group_layouts: &[
                    Some(&main_layout),
                    Some(&entity_layout),
                    Some(&shadow_layout),
                ],
                ..Default::default()
            });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None, // TODO will this save us startup time?
            label: Some("Render Pipeline"),
            layout: Some(&render_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("vs_main"),
                //targets:&[wgpu::],
                buffers: &[
                    Some(crate::model::Vertex::desc()),
                    Some(crate::ent::EntityUniforms::desc()),
                ], //&vertex_buffers, //,
            },

            fragment: Some(wgpu::FragmentState {
                module: &shader,
                compilation_options: Default::default(),
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    // blend: Some(wgpu::BlendState {
                    //     color: wgpu::BlendComponent::OVER,
                    //     alpha: wgpu::BlendComponent::OVER,
                    // }),
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    // blend: Some(wgpu::Blend {
                    //     src_factor: wgpu::BlendFactor::One,
                    //     dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    //     operation: wgpu::BlendOperation::Add,
                    // }),
                    // write_mask: wgpu::ColorWrites::ALL,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None, // Some(wgpu::Face::Back), //DEV front face cull mode should be lua controlled?
                // Setting this to anything other than Fill requires Features::NON_FILL_POLYGON_MODE
                polygon_mode: wgpu::PolygonMode::Fill,
                // Requires Features::DEPTH_CLAMPING
                //clamp_depth: false,
                // Requires Features::CONSERVATIVE_RASTERIZATION
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less), // 1.
                stencil: wgpu::StencilState::default(),           // 2.
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
        });

        let palette_layout = crate::skeleton::palette_layout(&device);
        let (skinned_pipeline, skinned_shadow_pipeline) = skinned_pipelines(
            &device,
            &shader,
            [
                &main_layout,
                &entity_layout,
                &shadow_layout,
                &palette_layout,
            ],
            format,
        );

        let depth = create_depth_texture(size, &device);

        // let switch_board = Arc::new(RwLock::new(switch_board::SwitchBoard::new()));

        //Gui

        // Create main bind group
        let main_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &main_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&diffuse_texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&diffuse_sampler),
                },
            ],
            label: None,
        });

        // =================== GUI Pipeline ===================

        let gui_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Gui Render Pipeline Layout"),
            bind_group_layouts: &[Some(&main_layout), Some(&gui_aux_layout)],
            ..Default::default()
        });

        let gui_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None,
            label: Some("Gui Pipeline"),
            layout: Some(&gui_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("gui_vs_main"),
                buffers: &[], //&vertex_buffers, //,
            },

            fragment: Some(wgpu::FragmentState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("gui_fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                // Setting this to anything other than Fill requires Features::NON_FILL_POLYGON_MODE
                polygon_mode: wgpu::PolygonMode::Fill,
                // Requires Features::DEPTH_CLAMPING
                //clamp_depth: false,
                // Requires Features::CONSERVATIVE_RASTERIZATION
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less), // 1.
                stencil: wgpu::StencilState::default(),           // 2.
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
        });

        let gui_overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None,
            label: Some("Gui Overlay Pipeline"),
            layout: Some(&gui_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("gui_vs_main"),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("gui_fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            // the post pass has no depth attachment
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
        });

        // =================== Sky Pipeline ===================

        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Sky Render Pipeline Layout"),
            bind_group_layouts: &[Some(&main_layout)],
            ..Default::default()
        });

        let crisp_pipeline_for = |depth_stencil: Option<wgpu::DepthStencilState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None,
            label: Some("Crisp Sprite Pipeline"),
            layout: Some(&sky_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("crisp_vs_main"),
                buffers: &[Some(crate::crisp::Quad::desc())],
            },
            fragment: Some(wgpu::FragmentState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("crisp_fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
        })
        };
        // the post pass has no depth attachment, the scene's passes do
        let crisp_pipeline = crisp_pipeline_for(None);
        let crisp_scene_pipeline = crisp_pipeline_for(Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }));

        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            cache: None,
            label: Some("Sky Pipeline"),
            layout: Some(&sky_pipeline_layout),
            vertex: wgpu::VertexState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("sky_vs_main"),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                compilation_options: Default::default(),
                module: &shader,
                entry_point: Some("sky_fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
        });

        let post = Post::new(
            (size.width, size.height),
            format,
            &device,
            &main_layout,
            &uniform_buf,
        );

        (
            Self {
                target,
                format,
                scale,
                requests: std::cell::RefCell::new(Vec::new()),
                device,
                queue,
                size,
                render_size: size,
                render_res: 0.,
                crt: false,
                filter: None,
                submitted: std::cell::Cell::new(false),
                gui_overlay_pipeline,
                crisp_pipeline,
                crisp_scene_pipeline,
                depth_texture: depth.1,
                uniform_buf,
                uniform_alignment,
                // view_matrix: mx_view,
                // perspective_matrix: mx_persp,
                render_pipeline,
                skinned_pipeline,
                skinned_shadow_pipeline,
                palette_layout,
                shadow_view,
                shadow_bind_group,
                shadow_layout,
                shadow_sampler,
                shadow_size,
                shadow_pipeline,
                // switch_board: Arc::clone(&switch_board),
                post,
                lens: None,
                main_bind_group,
                main_layout,
                gui_aux_layout,
                entity_bind_group,
                entity_uniform_buf,

                master_texture: diff_tex,
            },
            gui_pipeline,
            sky_pipeline,
        )
    }
    /// The gui raster's size for a window of `new_size` physical pixels at
    /// `scale` physical pixels a logical one, no side over `max` (the largest
    /// texture the device holds).
    pub fn compute_gui_size(
        gui_params: &GuiParams,
        new_size: PhysicalSize<u32>,
        scale: f64,
        cell: u32,
        max: u32,
    ) -> (u32, u32) {
        let (w, h) = Self::uncapped_gui_size(gui_params, new_size, scale, cell);
        // The gui keeps the window's shape at a least size, so a sliver of a
        // window (640x1, a pane sliding shut) asks for a raster no gpu holds,
        // or one with no height. It's squashed there, where nothing shows.
        (w.clamp(1, max), h.clamp(1, max))
    }

    fn uncapped_gui_size(
        gui_params: &GuiParams,
        new_size: PhysicalSize<u32>,
        scale: f64,
        cell: u32,
    ) -> (u32, u32) {
        if gui_params.crisp {
            // Rounded up: the last column and row may hang off the right and
            // bottom edges, cut short there, so no other pixel is uneven.
            let n = Self::crisp_px(gui_params, new_size, scale, cell);
            let (w, h) = (new_size.width.max(1), new_size.height.max(1));
            (w.div_ceil(n), h.div_ceil(n))
        } else {
            Self::stretched_gui_size(gui_params, new_size, scale)
        }
    }

    /// Window pixels a crisp gui pixel: the largest whole number that still
    /// gives at least the stretched size, and with the CRT on a whole number
    /// of its cells (`cell` window pixels each, 1 without it). A gui finer than
    /// the tube couldn't be drawn evenly, so there it is never under one cell,
    /// though that can leave it smaller than the stretched size.
    pub fn crisp_px(
        gui_params: &GuiParams,
        window: PhysicalSize<u32>,
        scale: f64,
        cell: u32,
    ) -> u32 {
        let size = Self::stretched_gui_size(gui_params, window, scale);
        let n = (window.width / size.0.max(1)).min(window.height / size.1.max(1));
        let cell = cell.max(1);
        (n / cell).max(1) * cell
    }

    /// Window pixels a cell of the CRT, at the middle of the tube: `resolution`
    /// cells across, to the nearest whole pixel. 1 with the CRT off.
    pub fn cell_px(crt: bool, crt_resolution: f32, window: PhysicalSize<u32>) -> u32 {
        if crt && crt_resolution.is_finite() && crt_resolution >= 1. {
            ((window.width.max(1) as f32 / crt_resolution).round() as u32).max(1)
        } else {
            1
        }
    }

    /// The largest texture side the device holds.
    pub fn max_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// `cell_px` as things stand.
    pub fn cell(&self) -> u32 {
        Self::cell_px(self.crt, self.render_res, self.size)
    }

    /// The pixels the scene, the gui and crisp sprites line up on.
    pub fn grid(&self) -> crate::crisp::Grid {
        let win = glam::vec2(self.size.width.max(1) as f32, self.size.height.max(1) as f32);
        if !self.crt {
            return crate::crisp::Grid { across: win, target: win };
        }
        let target = glam::vec2(self.render_size.width as f32, self.render_size.height as f32);
        let across = win / self.cell() as f32;
        // Mid-resize the scene is still the old window's: stretched till then.
        let across = if across.ceil() == target { across } else { target };
        crate::crisp::Grid { across, target }
    }

    fn stretched_gui_size(
        gui_params: &GuiParams,
        new_size: PhysicalSize<u32>,
        scale: f64,
    ) -> (u32, u32) {
        let fixed = Self::fixed_gui_size(gui_params, new_size);
        if !(gui_params.px > 0.) || !(scale > 0.) {
            return fixed;
        }
        // the window's own aspect, as `Aspect` keeps it; the larger of the two
        let per = gui_params.px as f64 * scale;
        let w = (new_size.width as f64 / per) as u32;
        let h = (new_size.height as f64 / per) as u32;
        if w > fixed.0 && h > fixed.1 {
            (w.min(new_size.width), h.min(new_size.height))
        } else {
            fixed
        }
    }

    fn fixed_gui_size(gui_params: &GuiParams, new_size: PhysicalSize<u32>) -> (u32, u32) {
        let gui_size = gui_params.resolution;
        match gui_params.style {
            GuiStyle::Aspect => {
                let aspect = new_size.width as f32 / new_size.height as f32;
                let gaspect = gui_size.0 as f32 / gui_size.1 as f32;
                // preserve aspect ratio
                if aspect > gaspect {
                    //wider
                    let new_width = (gui_size.1 as f32 * aspect) as u32;
                    (new_width, gui_size.1)
                } else {
                    //taller
                    let new_height = (gui_size.0 as f32 / aspect) as u32;
                    (gui_size.0, new_height)
                }
            }
            GuiStyle::Width => {
                let aspect = new_size.width as f32 / new_size.height as f32;
                let new_height = (gui_size.0 as f32 / aspect) as u32;
                (gui_size.0, new_height)
            }
            GuiStyle::Height => {
                let aspect = new_size.width as f32 / new_size.height as f32;
                let new_width = (gui_size.1 as f32 * aspect) as u32;
                (new_width, gui_size.1)
            }
        }
    }

    pub fn set_config_size(&mut self, new_size: winit::dpi::PhysicalSize<u32>) {
        // Clamp to the device's max 2D texture dimension. On the web a canvas can
        // enter a client-size <-> backing-buffer×DPR feedback loop and request a
        // surface larger than the GPU allows, which aborts the wasm module
        // ("Texture size exceeded maximum"). Clamping keeps it alive; the canvas
        // CSS pin (attach_canvas_to_dom) is what actually stops the growth.
        let max = self.device.limits().max_texture_dimension_2d;
        let w = new_size.width.clamp(1, max);
        let h = new_size.height.clamp(1, max);
        self.size = winit::dpi::PhysicalSize::new(w, h);
        if let Target::Surface { config, .. } = &mut self.target {
            config.width = w;
            config.height = h;
        }
    }

    /// The display's scale changed (or the instance moved to another display).
    pub fn set_scale(&mut self, scale: f64) {
        if scale > 0. {
            self.scale = scale;
        }
    }

    /// The finished frame, for a host to sample. `None` on a window target.
    pub fn target_view(&self) -> Option<&wgpu::TextureView> {
        match &self.target {
            Target::Texture { view, .. } => Some(view),
            Target::Surface { .. } => None,
        }
    }

    /// What the engine wanted of a window since the last call.
    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.requests.borrow_mut())
    }

    fn request(&self, r: Request) {
        self.requests.borrow_mut().push(r);
    }

    /// Rebuild the surface against the window's *current* native handle, keeping the
    /// device, pipelines, textures and the running game intact.
    ///
    /// Android destroys the native window whenever the app leaves the foreground (a
    /// screen sleep is enough) and supplies a new one on resume. The old surface
    /// refers to the window that no longer exists, so every frame after that draws
    /// nowhere — the app comes back black. Only the surface is stale, which is why
    /// this exists instead of rebuilding `Core` and losing the game's state.
    pub fn recreate_surface(&mut self) -> bool {
        let Target::Surface {
            window,
            surface: slot,
            config,
            instance,
        } = &mut self.target
        else {
            return false;
        };
        match instance.create_surface(window.clone()) {
            Ok(surface) => {
                // The new window can be a different size (rotation, a fold opening),
                // so trust it over the config we were holding.
                let s = window.inner_size();
                if s.width > 0 && s.height > 0 {
                    self.size = s;
                    config.width = s.width;
                    config.height = s.height;
                }
                surface.configure(&self.device, config);
                *slot = Some(surface);
                self.rebuild_scene_targets();
                true
            }
            Err(e) => {
                // Not fatal: without a surface we simply don't draw, and the next
                // resume gets another go. Aborting here would kill a running game
                // over a transient window handle.
                ::log::error!("could not recreate the surface: {}", e);
                false
            }
        }
    }

    /// Once a tick: if no frame was submitted since the last call, submit
    /// nothing, which still sends the uploads queued meanwhile. Every
    /// `create_buffer_init` and `write_buffer` parks a staging buffer (and its
    /// target) on the queue until the next submit, and the game keeps making
    /// them (entity batches, uniforms) while no frame draws: a window that's
    /// hidden, occluded or asleep, or a surface that won't give a texture. On
    /// a Mac left asleep for hours that grew until wgpu reported out of memory.
    pub fn flush_unsubmitted(&self) {
        if !self.submitted.replace(false) {
            self.queue.submit(std::iter::empty());
        }
    }

    /// Let go of the window's surface ahead of a new `Gfx` making its own: a
    /// native window can only carry one swapchain. Returns the instance, for
    /// the new one to be made from.
    pub fn release_surface(&mut self) -> Option<wgpu::Instance> {
        if let Target::Surface { surface, .. } = &mut self.target {
            *surface = None;
        }
        self.instance()
    }

    /// The instance this device came from, for a replacement to come from too.
    /// `None` on a host's device: the host made it.
    pub fn instance(&self) -> Option<wgpu::Instance> {
        match &self.target {
            Target::Surface { instance, .. } => Some(instance.clone()),
            Target::Texture { .. } => None,
        }
    }

    /// Carry what isn't GPU state over from the `Gfx` this one replaces after a
    /// lost device, then size everything to match it. Returns the gui size.
    pub fn adopt(&mut self, old: &Gfx, gui_params: &GuiParams) -> (u32, u32) {
        self.set_config_size(old.size);
        self.render_res = old.render_res;
        self.crt = old.crt;
        if let Some((mag, min)) = old.filter {
            self.set_filter_mode(mag, min);
        }
        self.set_shadow_size(old.shadow_size);
        self.resize(gui_params)
    }

    pub fn resize(&mut self, gui_params: &GuiParams) -> (u32, u32) {
        let new_size = self.size;
        match &mut self.target {
            Target::Surface {
                surface: Some(surface),
                config,
                ..
            } => surface.configure(&self.device, config),
            Target::Surface { .. } => {}
            Target::Texture { texture, view } => {
                if texture.width() != new_size.width || texture.height() != new_size.height {
                    (*texture, *view) = host_texture(&self.device, new_size, self.format);
                }
            }
        }
        self.rebuild_scene_targets();
        Self::compute_gui_size(gui_params, new_size, self.scale, self.cell(), self.max_side())
    }

    /// Have the lens a cart asked for ready at the window's size. One the gpu
    /// refuses is dropped, so it isn't tried again every frame.
    pub fn fit_lens(&mut self, want: &mut Option<(String, Vec<[f32; 4]>)>) -> Result<(), String> {
        let Some((wgsl, _)) = want else {
            self.lens = None;
            return Ok(());
        };
        let size = (self.size.width, self.size.height);
        match crate::lens::Glass::fit(self.lens.take(), &self.device, self.format, size, wgsl) {
            Ok(g) => self.lens = Some(g),
            Err(e) => {
                *want = None;
                return Err(e);
            }
        }
        Ok(())
    }

    /// The scene's resolution for a `crt_resolution` and a window size:
    /// `crt_resolution` wide (the CRT pass quantises to that many columns),
    /// capped at the window's width, at the window's aspect ratio.
    pub fn internal_size(crt_resolution: f32, window: PhysicalSize<u32>) -> PhysicalSize<u32> {
        let ww = window.width.max(1);
        let wh = window.height.max(1);
        let w = if crt_resolution.is_finite() && crt_resolution >= 1. {
            (crt_resolution.round() as u32).min(ww)
        } else {
            ww
        };
        let h = ((w as u64 * wh as u64 + ww as u64 / 2) / ww as u64).max(1) as u32;
        PhysicalSize::new(w, h)
    }

    /// Size the scene's targets for this `crt_resolution`; a no-op unless it
    /// changed (called every frame, as `attr`/`chip` can change it any time).
    /// Rebuild the shadow map at `size` texels square if it changed
    /// (`shdw{size=}`), clamped to what the device can hold. Returns the size
    /// actually in use.
    pub fn set_shadow_size(&mut self, size: u32) -> u32 {
        let max = self.device.limits().max_texture_dimension_2d;
        let size = size.clamp(SHADOW_MAP_MIN, max.min(SHADOW_MAP_MAX));
        if size != self.shadow_size {
            let (view, bind_group) = make_shadow_target(
                &self.device,
                &self.shadow_layout,
                &self.shadow_sampler,
                size,
            );
            self.shadow_view = view;
            self.shadow_bind_group = bind_group;
            self.shadow_size = size;
        }
        size
    }

    /// True when it changed the size of the CRT's cells, which a crisp gui is
    /// sized by.
    pub fn set_render_resolution(&mut self, crt_resolution: f32, crt: bool) -> bool {
        if crt_resolution == self.render_res && crt == self.crt {
            return false;
        }
        let cell = self.cell();
        self.render_res = crt_resolution;
        self.crt = crt;
        self.rebuild_scene_targets();
        self.cell() != cell
    }

    /// The scene's resolution under the CRT: a pixel a cell, rounded up, so
    /// the last column and row may hang off the window's edges.
    fn crt_size(cell: u32, window: PhysicalSize<u32>) -> PhysicalSize<u32> {
        PhysicalSize::new(
            window.width.max(1).div_ceil(cell),
            window.height.max(1).div_ceil(cell),
        )
    }

    /// Re-make the scene's colour (`post`) and depth targets at `render_size`,
    /// recomputed from the window size and `render_res`.
    fn rebuild_scene_targets(&mut self) {
        let rs = if self.crt {
            Self::crt_size(self.cell(), self.size)
        } else {
            Self::internal_size(self.render_res, self.size)
        };
        if rs != self.render_size {
            let msg = format!(
                "scene renders at {}x{} for a {}x{} window",
                rs.width, rs.height, self.size.width, self.size.height
            );
            #[cfg(target_arch = "wasm32")]
            ::log::info!("{}", msg);
            #[cfg(not(target_arch = "wasm32"))]
            println!("{}", msg);
        }
        self.render_size = rs;
        let d = create_depth_texture(rs, &self.device);
        self.depth_texture = d.1;
        self.post
            .resize(&self.device, rs, &self.uniform_buf, &self.main_layout);
    }

    // The three below are a window's business, and `Gfx` has none: they
    // queue a `Request` for whoever does (`take_requests`). `chor` grants
    // them all; another host decides.

    pub fn set_fullscreen(&self, enable: bool) {
        self.request(Request::Fullscreen(enable));
    }

    /// `attr{size={w, h}}`, in logical points; a missing one keeps the current
    /// size.
    pub fn set_window_size(&self, x: Option<&f32>, y: Option<&f32>) {
        self.request(Request::Size(x.copied(), y.copied()));
    }

    pub fn set_title(&self, title: &str) {
        self.request(Request::Title(title.to_string()));
    }

    /// Swap the main scene/GUI texture sampler's filter mode and rebuild the one
    /// `main_bind_group` that every draw call reads — the whole engine has exactly
    /// one sampler for the master texture (see `chip.md`), so a chip change only
    /// costs this, not a pipeline rebuild. R00 (today's default) is
    /// `mag_nearest=true, min_nearest=false`; R43 wants both `false` (full
    /// bilinear, the characteristic N64 blur); R30 wants both `true` (PS1 had no
    /// texture filtering at all).
    pub fn set_filter_mode(&mut self, mag_nearest: bool, min_nearest: bool) {
        self.filter = Some((mag_nearest, min_nearest));
        let filter = |nearest: bool| {
            if nearest {
                wgpu::FilterMode::Nearest
            } else {
                wgpu::FilterMode::Linear
            }
        };
        let view = self
            .master_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: filter(mag_nearest),
            min_filter: filter(min_nearest),
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        self.main_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &self.main_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buf.as_entire_binding(),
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
            label: None,
        });
    }
}

/// The skinned render and shadow pipelines: the plain ones plus the skin
/// vertex buffer and the palette at group 3. Kept in step with the plain
/// descriptors in `Gfx::new` by hand.
/// Default edge length of the shadow map (guide/shdw.md), in texels. Small on
/// purpose: shadows are meant to read as blocky. `shdw{size=}` changes it
/// within SHADOW_MAP_MIN..=SHADOW_MAP_MAX.
pub const SHADOW_MAP_SIZE: u32 = 128;
pub const SHADOW_MAP_MIN: u32 = 16;
pub const SHADOW_MAP_MAX: u32 = 4096;

/// The shadow depth target and the bind group fs_main samples it through.
fn make_shadow_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    size: u32,
) -> (wgpu::TextureView, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        label: Some("shadow depth"),
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shadow bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (view, bind_group)
}

/// Hardware depth bias for the shadow passes. Each of the map's few texels
/// covers a lot of ground, so a surface's own depth varies across one texel by
/// more than any fixed offset, and a constant bias alone leaves it shadowing
/// itself in stripes (acne). The slope term grows the bias with how steeply a
/// surface faces away from the light; the constant covers the flat-on case.
const SHADOW_DEPTH_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 1,
    slope_scale: 1.0,
    clamp: 0.0,
};

fn skinned_pipelines(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    [main, entity, shadow, palette]: [&wgpu::BindGroupLayout; 4],
    format: wgpu::TextureFormat,
) -> (wgpu::RenderPipeline, wgpu::RenderPipeline) {
    let buffers = [
        Some(crate::model::Vertex::desc()),
        Some(crate::ent::EntityUniforms::desc()),
        Some(crate::skeleton::SkinVertex::desc()),
    ];
    let primitive = wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: None,
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
        unclipped_depth: false,
    };
    let depth = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Less),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });
    let multisample = wgpu::MultisampleState {
        count: 1,
        mask: !0,
        alpha_to_coverage_enabled: false,
    };

    let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Skinned Pipeline Layout"),
        bind_group_layouts: &[Some(main), Some(entity), Some(shadow), Some(palette)],
        ..Default::default()
    });
    let render = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        cache: None,
        label: Some("Skinned Pipeline"),
        layout: Some(&render_layout),
        vertex: wgpu::VertexState {
            compilation_options: Default::default(),
            module: shader,
            entry_point: Some("vs_skinned"),
            buffers: &buffers,
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            compilation_options: Default::default(),
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive,
        depth_stencil: depth.clone(),
        multisample,
        multiview_mask: None,
    });

    let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Skinned Shadow Pipeline Layout"),
        bind_group_layouts: &[Some(main), None, None, Some(palette)],
        ..Default::default()
    });
    let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        cache: None,
        label: Some("Skinned Shadow Pipeline"),
        layout: Some(&shadow_layout),
        vertex: wgpu::VertexState {
            compilation_options: Default::default(),
            module: shader,
            entry_point: Some("shadow_vs_skinned"),
            buffers: &buffers,
        },
        fragment: None,
        primitive,
        depth_stencil: depth.map(|d| wgpu::DepthStencilState {
            bias: SHADOW_DEPTH_BIAS,
            ..d
        }),
        multisample,
        multiview_mask: None,
    });
    (render, shadow)
}

/// Every backend natively. On the web WebGPU when the page can actually use
/// it, else WebGL2: a browser can hand out a WebGPU canvas context while
/// hiding the `GPUCanvasContext` interface (insecure origins), which wgpu
/// can't recover from, so check up front.
fn default_backends() -> wgpu::Backends {
    #[cfg(target_arch = "wasm32")]
    {
        let global = js_sys::global();
        let secure = js_sys::Reflect::get(&global, &"isSecureContext".into())
            .map(|v| v.as_bool().unwrap_or(false))
            .unwrap_or(false);
        let has_ctx = js_sys::Reflect::has(&global, &"GPUCanvasContext".into()).unwrap_or(false);
        if secure && has_ctx {
            wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
        } else {
            log::warn!("WebGPU unavailable (secure context: {secure}), using WebGL2");
            wgpu::Backends::GL
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    wgpu::Backends::all()
}

/// Limits to ask for: the defaults, or WebGL2's on the GL backend in a
/// browser, which can't meet them.
fn base_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    if cfg!(target_arch = "wasm32") && adapter.get_info().backend == wgpu::Backend::Gl {
        wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
    } else {
        wgpu::Limits::default()
    }
}

/// The main shader. WebGL2's GLSL ES 3.0 has no `noperspective`, so there the
/// R30 affine UVs fall back to perspective-correct ones.
fn main_shader_source(backend: wgpu::Backend) -> std::borrow::Cow<'static, str> {
    let src = include_str!("shaders/shader.wgsl");
    if cfg!(target_arch = "wasm32") && backend == wgpu::Backend::Gl {
        src.replace("@interpolate(linear) ", "").into()
    } else {
        src.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crisp_gui_pixel_is_a_whole_number_of_window_pixels() {
        let mut p = GuiParams::new();
        p.crisp = false;
        let size = |p: &GuiParams, w, h| Gfx::compute_gui_size(p, PhysicalSize::new(w, h), 1., 1, 8192);
        // stretched: 1244 / 390 is 3.19 pixels, some 3 wide and some 4
        assert_eq!(size(&p, 1244, 764), (390, 240));
        p.crisp = true;
        assert_eq!(size(&p, 1244, 764), (415, 255));
        for (w, h) in [(1244, 764), (1920, 1080), (720, 1561), (1000, 333), (200, 100)] {
            let g = size(&p, w, h);
            let n = w.div_ceil(g.0);
            // covers the window, and hangs off it by less than one gui pixel
            assert!(g.0 * n >= w && g.0 * n - w < n, "{w}x{h}: {g:?}");
            assert!(g.1 * n >= h && g.1 * n - h < n, "{w}x{h}: {g:?}");
        }
        // an exact fit has nothing hanging off
        assert_eq!(size(&p, 1280, 960), (320, 240));
        // with gui_px it's the finer gui that is evened out
        p.px = 2.;
        assert_eq!(size(&p, 1244, 764), (622, 382));
    }

    #[test]
    fn a_sliver_of_a_window_gets_a_gui_the_gpu_can_hold() {
        use crate::global::GuiStyle;
        for style in [|| GuiStyle::Aspect, || GuiStyle::Width, || GuiStyle::Height] {
            for crisp in [false, true] {
                for (w, h) in [(640, 1), (1, 640), (1, 1), (8192, 1), (1, 8192)] {
                    let mut p = GuiParams::new();
                    p.style = style();
                    p.crisp = crisp;
                    let g = Gfx::compute_gui_size(&p, PhysicalSize::new(w, h), 1., 1, 2048);
                    assert!((1..=2048).contains(&g.0) && (1..=2048).contains(&g.1), "{w}x{h}: {g:?}");
                }
            }
        }
    }

    #[test]
    fn under_the_crt_everything_is_whole_cells_and_cells_whole_pixels() {
        for (w, h) in [(1244, 764), (1920, 1080), (720, 1561), (2560, 1440), (330, 250)] {
            let win = PhysicalSize::new(w, h);
            for res in [100., 240., 320., 480., 720., 5000.] {
                let cell = Gfx::cell_px(true, res, win);
                let scene = Gfx::crt_size(cell, win);
                // a pixel a cell, covering the window
                assert!(scene.width * cell >= w && scene.width * cell - w < cell);
                assert!(scene.height * cell >= h && scene.height * cell - h < cell);
                let mut p = GuiParams::new();
                p.crisp = true;
                assert_eq!(Gfx::crisp_px(&p, win, 1., cell) % cell, 0, "{w}x{h} {res}");
            }
        }
        let win = PhysicalSize::new(1244, 764);
        assert_eq!(Gfx::cell_px(true, 320., win), 4);
        assert_eq!(Gfx::cell_px(true, 720., win), 2);
        // the LCD has none
        assert_eq!(Gfx::cell_px(false, 320., win), 1);
    }

    #[test]
    fn the_scene_renders_crt_resolution_wide_at_the_windows_aspect() {
        let size = |w, h| PhysicalSize::new(w, h);
        // a 2x (Retina) 640x548 window, and 5K fullscreen: both 720 wide
        assert_eq!(Gfx::internal_size(720., size(1280, 1096)), size(720, 617));
        assert_eq!(Gfx::internal_size(720., size(5120, 2880)), size(720, 405));
        // never wider than the window
        assert_eq!(Gfx::internal_size(720., size(640, 548)), size(640, 548));
        // the chip presets
        assert_eq!(Gfx::internal_size(240., size(1920, 1080)), size(240, 135));
        // nonsense falls back to the window
        assert_eq!(Gfx::internal_size(0., size(800, 600)), size(800, 600));
        assert_eq!(Gfx::internal_size(f32::NAN, size(800, 600)), size(800, 600));
        // and nothing is ever zero
        assert_eq!(Gfx::internal_size(720., size(4000, 1)), size(720, 1));
    }
}
