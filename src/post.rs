use wgpu::{BindGroup, Buffer};
use winit::dpi::PhysicalSize;

/// How wide the glow's target is; its height follows the scene's.
const GLOW_W: u32 = 112;

/// The scene's colour target and the passes that read it: `post_pipeline` onto
/// the window, flat or as a CRT, and `glow_pipeline`, which blurs the scene
/// small for the CRT's glow (crt.wgsl).
pub struct Post {
    pub post_bind_group: BindGroup,
    pub post_pipeline: wgpu::RenderPipeline,
    pub post_texture_view: wgpu::TextureView,
    post_sampler: wgpu::Sampler,
    pub post_texture: wgpu::Texture,
    pub format: wgpu::TextureFormat,
    pub glow_pipeline: wgpu::RenderPipeline,
    pub glow_view: wgpu::TextureView,
    pub glow_bind_group: BindGroup,
    glow_layout: wgpu::BindGroupLayout,
}

pub struct ScreenBinds {
    pub modernize: f32,
    /// `attr{warp, noise, glow, gain}`: the CRT's look. Set through `look`,
    /// which keeps them in range.
    pub warp: f32,
    pub noise: f32,
    pub glow: f32,
    pub gain: f32,
    pub crt_resolution: f32,
    pub fog: f32,
    /// R30 chip-only clip-space vertex snap grid size. 0 = off (R00/R43). When
    /// >0, `vs_main` also gates affine texture mapping and dithering on this same
    /// value — see `chip.md` for why the three are coupled.
    pub vertex_snap: f32,
    /// `lens(f)`: the module and its numbers (lens.rs).
    pub lens: Option<(String, Vec<[f32; 4]>)>,
}

impl ScreenBinds {
    pub fn new() -> ScreenBinds {
        ScreenBinds {
            modernize: 1.,
            warp: 0.4,
            noise: 0.1,
            glow: 0.4,
            gain: 1.0,
            crt_resolution: 720.0,
            fog: 0.0,
            vertex_snap: 0.0,
            lens: None,
        }
    }

    /// What a cart's `lens` sent.
    pub fn wear(&mut self, look: crate::lens::LensLook) {
        use crate::lens::LensLook;
        match look {
            LensLook::Off => self.lens = None,
            LensLook::Set { wgsl, vals } => self.lens = Some((wgsl, vals)),
            LensLook::Vals(vals) => {
                if let Some(l) = &mut self.lens {
                    l.1 = vals;
                }
            }
        }
    }

    /// Set one of the CRT's own by its `attr` name; false if it isn't one.
    pub fn look(&mut self, name: &str, v: f32) -> bool {
        let v = if v.is_finite() { v.max(0.) } else { 0. };
        match name {
            "warp" => self.warp = v.min(1.),
            "noise" => self.noise = v.min(1.),
            "glow" => self.glow = v.min(1.),
            "gain" => self.gain = v.min(4.),
            _ => return false,
        }
        true
    }

    /// What a CRT setting of before Codex 4 became, if `name` was one.
    pub fn renamed(name: &str) -> Option<&'static str> {
        match name {
            "curvature" | "flatness" => Some("warp"),
            "glitch" => Some("noise"),
            "bleed" => Some("glow"),
            "dark" | "low" | "high" => Some("gain"),
            _ => None,
        }
    }
}

/// A pass over a whole target, from a module's `(vertex, fragment)`.
pub fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    label: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    (vertex, fragment): (&str, &str),
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: layouts,
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        cache: None, // TODO this might be handy for caching on android, one of the few
        // OSes that support non-GPU managed cache preferences
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            compilation_options: Default::default(),
            module: shader,
            entry_point: Some(vertex),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            compilation_options: Default::default(),
            module: shader,
            entry_point: Some(fragment),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
    })
}

fn scene_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("post bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// The glow's target, for a scene of `size`, and the group that reads it.
fn glow_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> (wgpu::TextureView, BindGroup) {
    let h = (GLOW_W as f32 * size.1 as f32 / size.0.max(1) as f32).round();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("glow_texture"),
        size: wgpu::Extent3d {
            width: GLOW_W,
            height: (h as u32).clamp(1, GLOW_W * 8),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("glow bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    (view, group)
}

impl Post {
    pub fn new(
        size: (u32, u32),
        format: wgpu::TextureFormat,
        device: &wgpu::Device,
        main_layout: &wgpu::BindGroupLayout,
        uniform_buf: &Buffer,
    ) -> Post {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("CRT"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/crt.wgsl").into()),
        });
        let glow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glow layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let both = [Some(main_layout), Some(&glow_layout)];
        let post_pipeline = pipeline(device, &shader, "PostProcess", &both, ("post_vs", "post_fs"), format);
        let glow_pipeline = pipeline(device, &shader, "Glow", &both[..1], ("post_vs", "glow_fs"), format);

        let (post_texture_view, post_sampler, post_texture) =
            crate::texture::render_sampler(device, size, format);
        let post_bind_group = scene_group(
            device,
            main_layout,
            uniform_buf,
            &post_texture_view,
            &post_sampler,
        );
        let (glow_view, glow_bind_group) = glow_target(device, &glow_layout, size, format);
        Post {
            post_bind_group,
            post_pipeline,
            post_texture_view,
            post_texture,
            post_sampler,
            format,
            glow_pipeline,
            glow_view,
            glow_bind_group,
            glow_layout,
        }
    }

    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        size: PhysicalSize<u32>,
        uniform_buf: &Buffer,
        main_group_layout: &wgpu::BindGroupLayout,
    ) {
        let size = (size.width, size.height);
        (self.post_texture_view, self.post_sampler, self.post_texture) =
            crate::texture::render_sampler(device, size, self.format);
        self.post_bind_group = scene_group(
            device,
            main_group_layout,
            uniform_buf,
            &self.post_texture_view,
            &self.post_sampler,
        );
        (self.glow_view, self.glow_bind_group) =
            glow_target(device, &self.glow_layout, size, self.format);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crts_settings_stay_in_range_and_old_names_are_known() {
        let mut s = ScreenBinds::new();
        assert!(s.look("warp", 3.) && s.look("noise", -1.) && s.look("gain", f32::NAN));
        assert_eq!((s.warp, s.noise, s.gain), (1., 0., 0.));
        assert!(!s.look("fog", 1.));
        assert_eq!(ScreenBinds::renamed("glitch"), Some("noise"));
        assert_eq!(ScreenBinds::renamed("warp"), None);
    }
}
