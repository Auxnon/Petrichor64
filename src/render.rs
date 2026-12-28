use crate::Core;
use glam::{vec3, Mat4, Vec2, Vec3};
use wgpu::{
    Color, CommandEncoderDescriptor, IndexFormat, LoadOp, Operations, RenderPassColorAttachment,
    RenderPassDepthStencilAttachment, RenderPassDescriptor, StoreOp,
};
/** create rotation matrix from camera position and simple rotation; `ortho` is
the orthographic half-height in world units, 0 for perspective */
pub fn generate_matrix(
    aspect_ratio: f32,
    mut camera_pos: Vec3,
    mouse: Vec2,
    ortho: f32,
) -> (Mat4, Mat4, Mat4) {
    let mx_projection = if ortho > 0. {
        let h = ortho * 16.;
        Mat4::orthographic_rh(-h * aspect_ratio, h * aspect_ratio, -h, h, 1., 24800.0)
    } else {
        Mat4::perspective_rh(0.785398, aspect_ratio, 1., 24800.0)
    };

    camera_pos *= 16.;

    let r = mouse.x; // * pi * 2.; //(1. - mouse.x) * pi * 2.;
    let azimuth = mouse.y; // * pi * 2.;
                           // let pos = vec3(camera_pos.z, 0., 0.);
    let az = azimuth.cos() * 100.;
    let c = vec3(r.cos() * az, r.sin() * az, azimuth.sin() * 100.);

    let _model_mat = Mat4::look_at_rh(
        //vec3(r.cos() * 128., r.sin() * 128., camera_pos.y),
        vec3(0., 0., 0.),
        camera_pos,
        // vec3(10., camera_pos.y, camera_pos.x), //+ camera_pos.z
        //vec3(camera_pos.x, camera_pos.z, camera_pos.y),
        //vec3(camera_pos.x, camera_pos.z - 16., camera_pos.y),
        Vec3::Z,
    );

    // TODO theres no point to the model mat

    let model_mat = Mat4::IDENTITY;

    let mx_view = Mat4::look_at_rh(
        //vec3(r.cos() * 128., r.sin() * 128., camera_pos.y),
        camera_pos,
        c + camera_pos,
        // vec3(10. + camera_pos.z, camera_pos.y, camera_pos.x), //+ camera_pos.z
        //vec3(camera_pos.x, camera_pos.z, camera_pos.y),
        //vec3(camera_pos.x, camera_pos.z - 16., camera_pos.y),
        Vec3::Z,
    );

    // let mx_view = Mat4::from_rotation_z(r) * Mat4::from_rotation_y(azimuth);

    // let mx_view = Mat4::look_at_rh(
    //     //vec3(r.cos() * 128., r.sin() * 128., camera_pos.y),
    //     vec3(camera_pos.x, camera_pos.z, camera_pos.y),
    //     vec3(camera_pos.x, camera_pos.z - 16., camera_pos.y),
    //     Vec3::Z,
    // );

    (mx_view, mx_projection, model_mat)
}

pub enum DrawState {
    Success,
    Skip,
    Resize,
}
/// Light-space view*projection for the shadow map, or `None` if `lum`'s
/// current shape can't shadow (`sphere` — needs a cube map, not supported;
/// see `guide/shdw.md`). `cam_pos_world` is the already-×16 world-space
/// camera position; the sun's frustum sits just ahead of it (see below), so
/// it covers what's actually on screen (this is a small, deliberately blocky shadow map, not a
/// tightly-fit cascade). `Global::light_pos`/`light_range` are tile-space
/// (the same raw-until-render convention as `cam_pos` itself), scaled ×16
/// here — see `Global::light_pos`'s field doc.
fn light_view_proj(global: &crate::global::Global, cam_pos_world: Vec3) -> Option<Mat4> {
    // Push the sun's box ahead of the camera along its heading so it covers
    // what's in view rather than the ground under the lens. With a small
    // shdw{range=} and a camera pulled back from the action, a box centred on
    // the camera itself missed everything on screen.
    let yaw = global.smooth_cam_rot.x;
    let heading = vec3(yaw.cos(), yaw.sin(), 0.);
    let dir = if global.light_dir.length_squared() > 0. {
        global.light_dir.normalize()
    } else {
        vec3(0., 0., -1.)
    };
    // Z is up in this engine (see generate_matrix); pick a fallback up-axis
    // for the rare case a light points straight along Z.
    let up = if dir.z.abs() > 0.99 { Vec3::Y } else { Vec3::Z };
    match global.light_shape {
        0 => {
            // Sun: orthographic, centered on the camera, looking along dir.
            // shdw{range=} is in tiles; the GPU works at ×16
            let radius = global.shadow_range * 16.;
            let center = cam_pos_world + heading * radius * 0.6;
            let eye = center - dir * radius;
            let view = Mat4::look_at_rh(eye, center, up);
            let proj = Mat4::orthographic_rh(-radius, radius, -radius, radius, 1.0, radius * 2.5);
            Some(proj * view)
        }
        1 => {
            // Cone: perspective from light_pos, aimed along dir.
            let pos = global.light_pos * 16.;
            let range = if global.light_range > 0. {
                global.light_range * 16.
            } else {
                400.0
            };
            let fov = (global.light_angle.max(0.05) * 2.0).min(3.0);
            let view = Mat4::look_at_rh(pos, pos + dir, up);
            let proj = Mat4::perspective_rh(fov, 1.0, 1.0, range);
            Some(proj * view)
        }
        _ => None,
    }
}

/// How far fs_main nudges a point along its surface normal before looking it
/// up in the shadow map (world units, ×16 like everything on the GPU): half a
/// shadow texel. Sampling that far off the surface keeps it out of
/// its own shadow on slopes the depth bias alone can't cover. Must match the
/// frustum sizes in `light_view_proj`.
fn shadow_normal_offset(global: &crate::global::Global, map_size: u32) -> f32 {
    let size = map_size as f32;
    match global.light_shape {
        0 => global.shadow_range * 16. / size,
        1 => {
            // a perspective texel grows with distance; size it for mid-range
            let range = if global.light_range > 0. {
                global.light_range * 16.
            } else {
                400.0
            };
            let fov = (global.light_angle.max(0.05) * 2.0).min(3.0);
            0.5 * range * (fov * 0.5).tan() / size
        }
        _ => 0.,
    }
}

pub fn render_loop(core: &mut Core, _iteration: u64) -> DrawState {
    // the scene renders at crt_resolution (see Gfx::render_size), which attr
    // and chip() can change at any time, or at an awake overlay's own
    // (Core::render_resolution)
    let crt = core.global.screen_effects.modernize <= 0.;
    let res = core.render_resolution();
    if core.gfx.set_render_resolution(res, crt) && core.global.gui_params.crisp {
        // a crisp gui pixel is a whole number of the CRT's cells
        core.debounced_resize();
    }
    if let Err(e) = core.gfx.fit_lens(&mut core.global.screen_effects.lens) {
        let msg = format!("!!lens: the gpu refused it: {e}");
        core.loggy.log(crate::log::LogType::LuaError, &msg);
    }
    // LCD (modernize) draws the gui at full resolution over the post pass;
    // the CRT keeps it in the scene so it curves and scanlines with it
    let gui_on_top = !crt;
    // `snap(path)`: this frame is saved, and drawn without the gui layers so
    // the picture is the scene alone. Not on the web, which can't read back.
    #[cfg(not(target_arch = "wasm32"))]
    let shot = core.snap_next.take();
    #[cfg(target_arch = "wasm32")]
    let shot: Option<(String, String)> = None;
    let draw_gui = shot.is_none();
    // frame!("Render");
    // let output = core.surface.get_current_texture()?;

    // TODO is this expensive? only sometimes?
    core.gui.render(
        &mut core.bundle_manager,
        &core.gfx.queue,
        0.,
        // core.global.get("value2".to_string()),
        &mut core.loggy,
    );

    // let instance_buffers = core.ent_manager.render_ents(iteration, &core.device);

    // frame!("ent build::end");

    // TODO smotoh cam is ironically really shaky with a rotated  lookat camera
    core.global.smooth_cam_pos = core.global.cam_pos; // core.global.smooth_cam_pos * 0.1 + core.global.cam_pos * 0.9;
    let cam_pos = if core.global.debug {
        core.global.smooth_cam_pos + core.global.debug_camera_pos
    } else {
        core.global.smooth_cam_pos
    };

    // let v = core.global.get_mut("value".to_string());
    // *v += 0.002;
    // if *v > 1. {
    //     *v = 0.
    // }
    // core.global.smooth_cam_rot =
    //     core.global.smooth_cam_rot * 0.1 + core.global.simple_cam_rot * 0.9;
    core.global.smooth_cam_rot = core.global.simple_cam_rot;

    let (mx_view, mx_persp, _mx_model) = generate_matrix(
        core.gfx.size.width as f32 / core.gfx.size.height as f32,
        // *v * 2. * std::f32::consts::PI,
        cam_pos,
        core.global.smooth_cam_rot,
        core.global.cam_ortho,
    );

    // Cache these so the ray can be re-traced at the top of the next frame, before
    // Lua reads it (see `Core::refresh_cursor_ray`). Tracing only here left the
    // unprojected cursor one frame stale.
    core.global.last_cam_matrices = Some((mx_persp, mx_view));
    crate::ray::trace(core, mx_persp, mx_view);
    // Before `gfx` is borrowed for the pass: app first, then overlays. Bundles
    // that asked for `attr{front=true}` are held back for the front pass.
    let (front_order, draw_order): (Vec<u8>, Vec<u8>) = core
        .bundle_manager
        .layer_order()
        .into_iter()
        .partition(|id| core.bundle_manager.is_front(*id));
    let has_front = front_order.iter().any(|id| {
        core.instance_buffers
            .get(id)
            .map_or(false, |b| !b.is_empty())
    });
    // shdw{size=} may have asked for a new map size; rebuild it before borrowing gfx
    let shadow_size = core.gfx.set_shadow_size(core.global.shadow_size);
    let gfx = &core.gfx;

    let mx_view_ref: &[f32; 16] = mx_view.as_ref();
    let mx_scene = gfx.grid().fit(mx_persp);
    let mx_persp_ref: &[f32; 16] = mx_scene.as_ref();

    let time_ref: [f32; 16] = [
        core.global.iteration as f32 / 30.,
        gfx.size.width as f32,
        gfx.size.height as f32,
        // the CRT's cells across the window
        core.gfx.grid().across.x,
        core.global.screen_effects.warp,
        core.global.screen_effects.noise,
        core.global.screen_effects.glow,
        core.global.screen_effects.gain,
        0.,
        0.,
        0.,
        core.global.screen_effects.modernize,
        core.global.gui_params.resolution.0 as f32,
        core.global.gui_params.resolution.1 as f32,
        0.,
        core.global.screen_effects.vertex_snap,
    ];
    let specs: [f32; 4] = [
        (core.global.cam_pos.x) * 16.,
        (core.global.cam_pos.y) * 16.,
        (core.global.cam_pos.z) * 16.,
        core.global.screen_effects.fog,
    ];
    // println!("specs: {:?}", specs);

    let ld = core.global.light_dir;
    let lc = core.global.light_color;
    let light_dir: [f32; 4] = [ld.x, ld.y, ld.z, 0.];
    // rgb = sun colour, w = ambient (fullbright when color 0 + ambient 1).
    let light_color: [f32; 4] = [lc.x, lc.y, lc.z, core.global.light_ambient];
    let fc = core.global.fog_color;
    let fog_color: [f32; 4] = [fc.x, fc.y, fc.z, fc.w]; // rgb + far dist (w=0 off)
    let ask = core.global.amb_sky;
    let agr = core.global.amb_ground;
    let amb_sky: [f32; 4] = [ask.x, ask.y, ask.z, ask.w]; // rgb + w=hemisphere enable
    let amb_ground: [f32; 4] = [agr.x, agr.y, agr.z, agr.w];

    let lp = core.global.light_pos * 16.;
    let light_pos: [f32; 4] = [lp.x, lp.y, lp.z, core.global.light_range * 16.];
    let light_shape: [f32; 4] = [
        core.global.light_shape as f32,
        core.global.light_angle,
        0.,
        0.,
    ];
    let lvp = light_view_proj(&core.global, cam_pos * 16.);
    let shadow_on: [f32; 4] = [
        if core.global.shadow_on && lvp.is_some() {
            1.
        } else {
            0.
        },
        if core.global.gouraud { 1. } else { 0. },
        shadow_normal_offset(&core.global, shadow_size),
        0.,
    ];
    let light_view_proj_mat: [[f32; 4]; 4] = lvp.unwrap_or(Mat4::ZERO).to_cols_array_2d();
    let mut shown = core.gui_shown();
    if crt {
        // drawn in the scene, whose last cells may hang off the window
        let reach = core.gfx.grid().reach();
        shown = [shown[0] * reach.x, shown[1] * reach.y];
    }
    let chip: [f32; 4] = [
        if core.global.chip == 1 { 1. } else { 0. },
        shown[0],
        shown[1],
        0.,
    ];
    // sprites drawn in whole pixels: after the scene is stretched, or with the
    // CRT into it, on the cells it is read by
    let crisp = if draw_gui {
        let order = draw_order.iter().chain(front_order.iter()).copied();
        crate::crisp::quads(core, order, mx_persp * mx_view)
    } else {
        Vec::new()
    };
    let crisp_buffer = (!crisp.is_empty()).then(|| {
        wgpu::util::DeviceExt::create_buffer_init(
            &gfx.device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("Crisp Sprites"),
                contents: bytemuck::cast_slice(&crisp),
                usage: wgpu::BufferUsages::VERTEX,
            },
        )
    });

    let size1 = bytemuck::cast_slice(mx_view_ref);
    let size2 = bytemuck::cast_slice(mx_persp_ref);
    let size3 = bytemuck::cast_slice(&time_ref);

    let size_specs = bytemuck::cast_slice(&specs);
    gfx.queue.write_buffer(&gfx.uniform_buf, 0, size1);
    gfx.queue.write_buffer(&gfx.uniform_buf, 64, size2);
    gfx.queue.write_buffer(&gfx.uniform_buf, 128, size3);
    gfx.queue.write_buffer(&gfx.uniform_buf, 192, size_specs);
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 208, bytemuck::cast_slice(&light_dir));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 224, bytemuck::cast_slice(&light_color));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 240, bytemuck::cast_slice(&fog_color));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 256, bytemuck::cast_slice(&amb_sky));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 272, bytemuck::cast_slice(&amb_ground));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 288, bytemuck::cast_slice(&light_pos));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 304, bytemuck::cast_slice(&light_shape));
    gfx.queue.write_buffer(
        &gfx.uniform_buf,
        320,
        bytemuck::cast_slice(&light_view_proj_mat),
    );
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 384, bytemuck::cast_slice(&shadow_on));
    gfx.queue
        .write_buffer(&gfx.uniform_buf, 400, bytemuck::cast_slice(&chip));

    // Hoisted above both passes: get_chunk_models() takes &mut core.world
    // (it round-trips a TileCommand::Check to every world thread), so it
    // must only run once a frame — the shadow pass and the main pass below
    // both draw the same chunk set.
    let chunks = core.world.get_chunk_models();

    let mut encoder = gfx
        .device
        .create_command_encoder(&CommandEncoderDescriptor {
            label: Some("Render Encoder"),
        });

    // Shadow pass (guide/shdw.md): only when both shdw()'d on and lum's
    // current shape can cast one (sun/cone — sphere needs a cube map, scoped
    // out). Recorded before "World Render" so the depth data it writes is
    // ready by the time fs_main samples it there.
    if core.global.shadow_on && lvp.is_some() {
        encoder.push_debug_group("Shadow Pass");
        {
            let mut shadow_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("Shadow Pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &gfx.shadow_view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            shadow_pass.set_pipeline(&gfx.shadow_pipeline);
            shadow_pass.set_bind_group(0, &gfx.main_bind_group, &[]);
            for c in chunks.iter() {
                if let Some(b) = c.buffers.as_ref() {
                    shadow_pass.set_index_buffer(b.1.slice(..), IndexFormat::Uint32);
                    shadow_pass.set_vertex_buffer(0, b.0.slice(..));
                    shadow_pass.set_vertex_buffer(1, c.instance_buffer.slice(..));
                    shadow_pass.draw_indexed(0..c.ind_data.len() as u32, 0, 0..1);
                }
            }
            // Entity-owned tile grids (guide/entity.md, src/tile_grid.rs) —
            // one cached ChunkModel per (owner, chunk), transform refreshed
            // every frame by EntManager::check_entity_grids.
            for models in core.ent_manager.entity_grid_models.values() {
                for c in models.values() {
                    if let Some(b) = c.buffers.as_ref() {
                        shadow_pass.set_index_buffer(b.1.slice(..), IndexFormat::Uint32);
                        shadow_pass.set_vertex_buffer(0, b.0.slice(..));
                        shadow_pass.set_vertex_buffer(1, c.instance_buffer.slice(..));
                        shadow_pass.draw_indexed(0..c.ind_data.len() as u32, 0, 0..1);
                    }
                }
            }
            for id in draw_order.iter() {
                if let Some(batches) = core.instance_buffers.get(id) {
                    for (model, instance_buffer, size, palettes) in batches.iter() {
                        shadow_pass.set_vertex_buffer(0, model.vertex_buf.slice(..));
                        shadow_pass.set_vertex_buffer(1, instance_buffer.slice(..));
                        shadow_pass.set_index_buffer(model.index_buf.slice(..), model.index_format);
                        match (model.skin.as_ref(), palettes) {
                            (Some(skin), Some(palettes)) => {
                                // one draw per instance, each with its own palette
                                shadow_pass.set_pipeline(&gfx.skinned_shadow_pipeline);
                                shadow_pass.set_vertex_buffer(2, skin.buf.slice(..));
                                for i in 0..*size as u32 {
                                    let offset = i * crate::skeleton::PALETTE_STRIDE as u32;
                                    shadow_pass.set_bind_group(3, palettes, &[offset]);
                                    shadow_pass.draw_indexed(
                                        0..model.index_count as u32,
                                        0,
                                        i..i + 1,
                                    );
                                }
                                shadow_pass.set_pipeline(&gfx.shadow_pipeline);
                            }
                            _ => {
                                shadow_pass.draw_indexed(
                                    0..model.index_count as u32,
                                    0,
                                    0..*size as _,
                                );
                            }
                        }
                    }
                }
            }
        }
        encoder.pop_debug_group();
    }

    let draw_crisp = |pass: &mut wgpu::RenderPass, pipeline: &wgpu::RenderPipeline| {
        if let Some(b) = crisp_buffer.as_ref() {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &gfx.main_bind_group, &[]);
            pass.set_vertex_buffer(0, b.slice(..));
            pass.draw(0..4, 0..crisp.len() as u32);
        }
    };
    encoder.push_debug_group("World Render");
    {
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Render Pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                depth_slice: None,
                view: &gfx.post.post_texture_view, //&core.post.post_texture_view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color {
                        r: 0.5,
                        g: 0.,
                        b: 0.5,
                        a: 1.,
                    }),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &gfx.depth_texture,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.0),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });

        //skybox space
        {
            render_pass.set_pipeline(&core.gui.sky_pipeline);
            render_pass.set_bind_group(0, &core.gui.sky_group, &[]);
            render_pass.draw(0..4, 0..1);
        }

        //world space
        {
            render_pass.set_pipeline(&gfx.render_pipeline);
            render_pass.set_bind_group(0, &gfx.main_bind_group, &[]);
            render_pass.set_bind_group(1, &gfx.entity_bind_group, &[]);
            // render_pipeline's layout always declares 3 groups now (guide/shdw.md)
            // even when shadows are off — fs_main just won't sample it then.
            render_pass.set_bind_group(2, &gfx.shadow_bind_group, &[]);

            for c in chunks.iter() {
                if c.buffers.is_some() {
                    let b = c.buffers.as_ref().unwrap();
                    render_pass.set_index_buffer(b.1.slice(..), IndexFormat::Uint32);
                    render_pass.set_vertex_buffer(0, b.0.slice(..));
                    render_pass.set_vertex_buffer(1, c.instance_buffer.slice(..));
                    render_pass.draw_indexed(0..c.ind_data.len() as u32, 0, 0..1);
                }
            }

            // Entity-owned tile grids — see the matching shadow-pass loop above.
            for models in core.ent_manager.entity_grid_models.values() {
                for c in models.values() {
                    if let Some(b) = c.buffers.as_ref() {
                        render_pass.set_index_buffer(b.1.slice(..), IndexFormat::Uint32);
                        render_pass.set_vertex_buffer(0, b.0.slice(..));
                        render_pass.set_vertex_buffer(1, c.instance_buffer.slice(..));
                        render_pass.draw_indexed(0..c.ind_data.len() as u32, 0, 0..1);
                    }
                }
            }

            // Entities, one bundle at a time in layer order: the app first, then
            // anything overlaid on it. Batches within a bundle are still grouped by
            // model and iterated in hash order, so their relative order is arbitrary
            // — as it always was — but the app/overlay split above it is now stable,
            // which is what makes an overlay's translucent helpers land on top of a
            // finished scene instead of at a hash-dependent moment inside it.
            for id in draw_order.iter() {
                if let Some(batches) = core.instance_buffers.get(id) {
                    draw_entity_batches(&mut render_pass, gfx, batches);
                }
            }

            if core.ent_manager.specks.len() > 0 {
                // let m = &core.model_manager.PLANE;

                // render_pass.set_vertex_buffer(0, m.vertex_buf.slice(..));
                // render_pass.set_vertex_buffer(1, speck_buffer.slice(..));
                // render_pass.set_index_buffer(m.index_buf.slice(..), m.index_format);
                // render_pass.draw_indexed(0..m.index_count as u32, 0, 0..speck_instances.len() as _);
            }
        }

        //gui space — after the front pass instead, when there is one, so the
        // gui layers stay on top of everything
        if crt && !has_front {
            draw_crisp(&mut render_pass, &gfx.crisp_scene_pipeline);
        }
        if !gui_on_top && !has_front && draw_gui {
            render_pass.set_pipeline(&core.gui.gui_pipeline);
            render_pass.set_bind_group(0, &core.gui.gui_group, &[]);
            render_pass.set_bind_group(1, &core.gui.gui_aux_group, &[]);

            render_pass.draw(0..4, 0..1);
        }
    }
    // drop(render_pass);
    encoder.pop_debug_group();

    // Front pass: `attr{front=true}` bundles (an overlay's 3D panels), through
    // the same camera but over a cleared depth buffer, so they are never buried
    // in the scene they annotate. Skipped entirely when nobody asked.
    if has_front {
        encoder.push_debug_group("Front Render");
        {
            let mut front_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("Front Pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    depth_slice: None,
                    view: &gfx.post.post_texture_view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &gfx.depth_texture,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            front_pass.set_pipeline(&gfx.render_pipeline);
            front_pass.set_bind_group(0, &gfx.main_bind_group, &[]);
            front_pass.set_bind_group(1, &gfx.entity_bind_group, &[]);
            front_pass.set_bind_group(2, &gfx.shadow_bind_group, &[]);
            for id in front_order.iter() {
                if let Some(batches) = core.instance_buffers.get(id) {
                    draw_entity_batches(&mut front_pass, gfx, batches);
                }
            }
            if crt {
                draw_crisp(&mut front_pass, &gfx.crisp_scene_pipeline);
            }
            if !gui_on_top && draw_gui {
                front_pass.set_pipeline(&core.gui.gui_pipeline);
                front_pass.set_bind_group(0, &core.gui.gui_group, &[]);
                front_pass.set_bind_group(1, &core.gui.gui_aux_group, &[]);
                front_pass.draw(0..4, 0..1);
            }
        }
        encoder.pop_debug_group();
    }
    // frame!("pop_debug_group");

    // TODO screen grab
    // let texture_extent = wgpu::Extent3d {
    //     width: core.config.width as u32,
    //     height: core.config.height as u32,
    //     depth_or_array_layers: 1,
    // };

    // encoder.copy_texture_to_texture(
    //     output.texture.as_image_copy(),
    //     core.post.post_texture.as_image_copy(),
    //     texture_extent,
    // );

    // Where the finished frame goes: the window's next swapchain texture
    // (presented below), or the instance's own texture on a host's device.
    let (view, output) = match &gfx.target {
        crate::gfx::Target::Surface { surface, .. } => {
            let Some(surface) = surface.as_ref() else {
                return DrawState::Skip;
            };
            let output = match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(tex) => tex,
                // Usable, but the surface should be reconfigured
                wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
                // Reconfigure the surface and skip this frame
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    return DrawState::Resize;
                }
                wgpu::CurrentSurfaceTexture::Timeout
                | wgpu::CurrentSurfaceTexture::Validation
                | wgpu::CurrentSurfaceTexture::Occluded => {
                    return DrawState::Skip;
                }
            };
            let view = output
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            (view, Some(output))
        }
        crate::gfx::Target::Texture { view, .. } => (view.clone(), None),
    };
    let final_texture = match (&output, &gfx.target) {
        (Some(o), _) => &o.texture,
        (None, crate::gfx::Target::Texture { texture, .. }) => texture,
        (None, _) => &gfx.post.post_texture,
    };
    if crt && core.global.screen_effects.glow > 0. {
        let mut glow_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Glow Pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                depth_slice: None,
                view: &gfx.post.glow_view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        glow_pass.set_pipeline(&gfx.post.glow_pipeline);
        glow_pass.set_bind_group(0, &gfx.post.post_bind_group, &[]);
        glow_pass.draw(0..4, 0..1);
    }
    // Off while the console is open, so a lens that hides everything can still
    // be got out of.
    let lens = gfx.lens.as_ref().filter(|_| !core.global.console);
    if let (Some(l), Some((_, vals))) = (lens, &core.global.screen_effects.lens) {
        l.load(&gfx.queue, core.model_manager.rig.clock() as f32, vals);
    }
    encoder.push_debug_group("Post Render");
    {
        let mut post_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Post Pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                depth_slice: None,
                view: lens.map_or(&view, |l| &l.target),
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });

        {
            post_pass.set_pipeline(&gfx.post.post_pipeline);
            post_pass.set_bind_group(0, &gfx.post.post_bind_group, &[]);
            post_pass.set_bind_group(1, &gfx.post.glow_bind_group, &[]);
            post_pass.draw(0..4, 0..1);
        }
        if !crt {
            draw_crisp(&mut post_pass, &gfx.crisp_pipeline);
        }
        if gui_on_top && draw_gui {
            post_pass.set_pipeline(&gfx.gui_overlay_pipeline);
            post_pass.set_bind_group(0, &core.gui.gui_group, &[]);
            post_pass.set_bind_group(1, &core.gui.gui_aux_group, &[]);
            post_pass.draw(0..4, 0..1);
        }
    }
    encoder.pop_debug_group();

    if let Some(l) = lens {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Lens Pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                depth_slice: None,
                view: &view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(&l.pipeline);
        pass.set_bind_group(0, &l.group, &[]);
        pass.draw(0..4, 0..1);
    }

    // CHOR_SNAP test grabs (src/snap.rs): the presented frame when the
    // swapchain allows copying from it (it has the gui composited on top),
    // otherwise the scene texture.
    #[cfg(not(target_arch = "wasm32"))]
    let snap = crate::snap::wanted(core.global.iteration).map(|path| {
        let src = if final_texture
            .usage()
            .contains(wgpu::TextureUsages::COPY_SRC)
        {
            final_texture
        } else {
            &gfx.post.post_texture
        };
        crate::snap::record(&gfx.device, &mut encoder, src, path)
    });

    // `snap(path)`: the scene texture, before the CRT shader, with no gui
    #[cfg(not(target_arch = "wasm32"))]
    let shot = shot.map(|(dir, path)| {
        (
            dir,
            crate::snap::record(&gfx.device, &mut encoder, &gfx.post.post_texture, path),
        )
    });

    gfx.queue.submit(std::iter::once(encoder.finish()));
    gfx.submitted.set(true);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(p) = snap {
        crate::snap::save(&gfx.device, p);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((dir, p)) = shot {
        let path = p.path.clone();
        match crate::snap::save_into(&gfx.device, p, &dir) {
            Ok(()) => core.loggy.log(crate::log::LogType::Lua, &format!("saved {path}")),
            Err(e) => core.loggy.log(crate::log::LogType::IoError, &format!("!!snap: {path}: {e}")),
        }
    }
    if let Some(output) = output {
        gfx.queue.present(output);
    }

    DrawState::Success
}

/// One bundle's entity batches into a pass that already has `render_pipeline`
/// and the main/entity/shadow bind groups set.
fn draw_entity_batches<'a>(
    render_pass: &mut wgpu::RenderPass<'a>,
    gfx: &'a crate::gfx::Gfx<'_>,
    batches: &'a crate::ent_manager::InstanceBuffer,
) {
    for (model, instance_buffer, size, palettes) in batches.iter() {
        render_pass.set_vertex_buffer(0, model.vertex_buf.slice(..));
        render_pass.set_vertex_buffer(1, instance_buffer.slice(..));
        render_pass.set_index_buffer(model.index_buf.slice(..), model.index_format);
        match (model.skin.as_ref(), palettes) {
            (Some(skin), Some(palettes)) => {
                // one draw per instance, each with its own palette
                render_pass.set_pipeline(&gfx.skinned_pipeline);
                render_pass.set_vertex_buffer(2, skin.buf.slice(..));
                for i in 0..*size as u32 {
                    let offset = i * crate::skeleton::PALETTE_STRIDE as u32;
                    render_pass.set_bind_group(3, palettes, &[offset]);
                    render_pass.draw_indexed(0..model.index_count as u32, 0, i..i + 1);
                }
                render_pass.set_pipeline(&gfx.render_pipeline);
            }
            _ => {
                render_pass.draw_indexed(0..model.index_count as u32, 0, 0..*size as _);
            }
        }
    }
}
