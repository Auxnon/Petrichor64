use std::{borrow::Borrow, fmt::Display, sync::Arc};

use atomicell::AtomicCell;
use glam::{vec4, Vec4};

use crate::{
    bundle::BundleManager, global::GuiParams, log::Loggy, lua_define::LuaResponse, pool::SharedPool,
};

#[cfg(feature = "headed")]
use crate::texture::TexTuple;

use image::{imageops::ColorMap, ImageBuffer, Rgba, RgbaImage};
use imageproc::drawing::draw_filled_rect_mut;
#[cfg(feature = "headed")]
use wgpu::{BindGroup, Device, Queue};

const LETTER_SIZE: u32 = 8;
// const NOTIF_WIDTH: u32 = 320;

pub enum ScreenIndex {
    System = 0,
    Primary = 1,
    Secondary = 2,
    Trinary = 3,
    Sky = 4,
}

impl Display for ScreenIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScreenIndex::Sky => write!(f, "SkyIndex"),
            ScreenIndex::Primary => write!(f, "PrimaryIndex"),
            ScreenIndex::Secondary => write!(f, "SecondaryIndex"),
            ScreenIndex::Trinary => write!(f, "TrinaryIndex"),
            ScreenIndex::System => write!(f, "SystemIndex"),
        }
    }
}

#[cfg(feature = "headed")]
struct ScreenLayer {
    pub texture: TexTuple,
    pub image: Arc<AtomicCell<RgbaImage>>,
    /// Which bundle's raster this layer shows, or `None` when no bundle occupies it.
    ///
    /// Was a bare `u8` hardcoded to 0 on every layer, which is why Secondary and
    /// Trinary existed in the shader but never showed anything. `None` matters: a
    /// closed overlay has to leave its layer *cleared*, or its last frame would hang
    /// over the app forever.
    pub bundle_target: Option<u8>,
    pub index: ScreenIndex,
    pub dirty: bool,
    /// The texture was remade (a lost GPU): upload the raster's last frame
    /// even though it hasn't changed.
    pub reupload: bool,
    /// wasm: the last raster the VM worker sent (`write_bundle_raster`). It
    /// goes straight to the texture, so this is the only copy a lost GPU can
    /// be given back.
    #[cfg(target_arch = "wasm32")]
    pub last: Option<RgbaImage>,
}
#[cfg(feature = "headed")]
impl ScreenLayer {
    pub fn resize(
        &mut self,
        bundle_manager: &mut BundleManager,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: &[u32; 2],
    ) {
        match self
            .bundle_target
            .and_then(|id| bundle_manager.get_pool(id))
        {
            Some(pool) => {
                // Get the weak ref for this screen index
                let weak_ref = match self.index {
                    ScreenIndex::Primary
                    | ScreenIndex::Secondary
                    | ScreenIndex::Trinary
                    | ScreenIndex::System => pool.gui.as_ref(),
                    ScreenIndex::Sky => pool.sky.as_ref(),
                };

                // Try to upgrade and resize the LuaImg
                if let Some(weak) = weak_ref {
                    if let Some(mut lua_img) = weak.upgrade() {
                        let _ = lua_img.downcast_mut(|img: &mut crate::lua_img::LuaImg| {
                            img.resize(size[0], size[1]);
                            Ok(())
                        });
                    }
                }
            }
            None => {
                println!("no pool");
            }
        }

        // The CPU-side image just grew/shrank; the GPU texture is a fixed-size
        // allocation from make_tex, so it must be recreated to match. Otherwise
        // check_render's write_tex copies the new (larger) image onto the old
        // (smaller) texture and wgpu rejects it as an out-of-bounds copy.
        self.texture = crate::texture::make_tex(device, queue, &RgbaImage::new(size[0], size[1]));
        // wasm: the VM worker only resends a raster it was told to resize, so a
        // rebuild at the same size (a resize the gui scale absorbed) would
        // otherwise blank a layer the cart drew once, like a sky filled in main().
        #[cfg(target_arch = "wasm32")]
        if let Some(img) = self
            .last
            .as_ref()
            .filter(|i| i.dimensions() == (size[0], size[1]))
        {
            crate::texture::write_tex(queue, &self.texture.texture, img);
        }

        // Keep the Rust-owned buffer (used directly by the System/console layer)
        // sized to the texture so its upload can't overrun either.
        if let Some(mut im) = self.image.try_borrow_mut() {
            *im = RgbaImage::new(size[0], size[1]);
        }

        self.dirty = true;
    }
    pub fn check_render(&mut self, bundle_manager: &mut BundleManager, queue: &wgpu::Queue) {
        if !self.dirty {
            return;
        }

        match self.index {
            // System/console layer: upload directly from the Rust-owned image
            // (written by apply_console_out_text). Does not need the pool.
            ScreenIndex::System => {
                // try_borrow() fails only if apply_console_out_text holds a mutable
                // borrow concurrently, which is impossible on the main thread.
                // If it does fail we leave dirty=true to retry on the next frame.
                if let Some(img) = self.image.try_borrow() {
                    crate::texture::write_tex(queue, &self.texture.texture, &*img);
                    self.dirty = false;
                }
            }
            // Lua-driven layers: upload from the shared LuaImg.
            // No pool.gui_dirty gate — we upload whenever the layer is marked
            // dirty and the LuaImg is available. The dirty flag is only cleared
            // after a successful upload so that the attempt is retried if the
            // pool or weak-ref is not yet ready.
            // Every Lua-driven layer sources its own bundle's `gui` raster (or `sky`
            // for the sky layer). Secondary and Trinary used to bail out here with no
            // data source, which is why they existed in the shader and never showed
            // anything; they source exactly like Primary now, the only difference
            // being which bundle they point at.
            _ => {
                // Unoccupied layer — an overlay that closed, or one never used. Clear
                // it once, or its last frame hangs over the app indefinitely (the
                // earlier hazard here was the opposite mistake: sourcing pool.gui
                // regardless, which froze a stale white gui over the sky).
                let target = match self.bundle_target {
                    Some(t) => t,
                    None => {
                        let blank = RgbaImage::new(
                            self.texture.texture.width(),
                            self.texture.texture.height(),
                        );
                        crate::texture::write_tex(queue, &self.texture.texture, &blank);
                        self.dirty = false;
                        return;
                    }
                };
                if let Some(pool) = bundle_manager.get_pool(target) {
                    let weak_ref = match self.index {
                        ScreenIndex::Sky => pool.sky.as_ref(),
                        _ => pool.gui.as_ref(),
                    };
                    if let Some(weak) = weak_ref {
                        if let Some(mut lua_img) = weak.upgrade() {
                            // Upload the frame the Lua thread *finished*, never the one
                            // it is drawing into. Reading `image` directly caught the
                            // repaint in progress — about 10% of uploads landed after
                            // a clr() and before anything was drawn back, flashing an
                            // empty panel. Publishing happens under this same lock, so
                            // a frame is either wholly old or wholly new.
                            //
                            // Nothing to take means nothing changed, so a still screen
                            // costs one lock instead of re-uploading a megabyte.
                            if let Err(e) =
                                lua_img.downcast_mut(|img: &mut crate::lua_img::LuaImg| {
                                    if self.reupload {
                                        img.present_again();
                                    }
                                    if let Some(frame) = img.take_presented() {
                                        crate::texture::write_tex(
                                            queue,
                                            &self.texture.texture,
                                            frame,
                                        );
                                    } else if self.reupload {
                                        // a bundle that has never drawn its gui
                                        // (a 3D-only tool): show nothing, not the
                                        // last owner's frame
                                        let blank = RgbaImage::new(
                                            self.texture.texture.width(),
                                            self.texture.texture.height(),
                                        );
                                        crate::texture::write_tex(
                                            queue,
                                            &self.texture.texture,
                                            &blank,
                                        );
                                    }
                                    Ok(())
                                })
                            {
                                eprintln!("image downcast err: {}", e);
                            };
                            self.dirty = false;
                            self.reupload = false;
                        }
                        // LuaImg not yet available — keep dirty for retry next frame
                    }
                    // No weak-ref yet (before InitBack) — keep dirty for retry
                }
                // Pool not ready yet — keep dirty for retry
            }
        }
        // Ok(())
    }
}

pub struct Gui {
    #[cfg(feature = "headed")]
    pub gui_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "headed")]
    pub sky_pipeline: wgpu::RenderPipeline,
    #[cfg(feature = "headed")]
    pub gui_group: wgpu::BindGroup,
    #[cfg(feature = "headed")]
    pub gui_aux_group: wgpu::BindGroup,
    #[cfg(feature = "headed")]
    pub sky_group: wgpu::BindGroup,
    #[cfg(feature = "headed")]
    system_layer: ScreenLayer,
    #[cfg(feature = "headed")]
    primary_layer: ScreenLayer,
    #[cfg(feature = "headed")]
    secondary_layer: ScreenLayer,
    #[cfg(feature = "headed")]
    trinary_layer: ScreenLayer,
    #[cfg(feature = "headed")]
    sky_layer: ScreenLayer,
    // primary_texture: TexTuple,
    // secondary_texture: TexTuple,
    // trinary_texture: TexTuple,
    // system_texture: TexTuple,
    // pub sky_texture: TexTuple,
    console_string: String,
    /** main game rendered gui raster to stay in memory if toggled to console */
    // primary_image: RgbaImage,
    // secondary_image: RgbaImage,
    // trinary_image: RgbaImage,
    /** console or notifications raster with current output to stay in memory*/
    // system_image: RgbaImage,
    /** skybox raster */
    // sky_image: RgbaImage,
    time: f32,
    pub letters: RgbaImage,
    pub size: [u32; 2],
    console_background_color: image::Rgba<u8>,
    // console_dity: bool,
    // main_dirty: bool,
    // dirty: bool,
    // dirty_sky: bool,
    // target_sky: bool,
    /** output console to gui */
    output_console: bool,
    active_notifs: Vec<Notif>,
    notifcations_enabled: bool,
    notifications_dirty: bool,
    pub local_gui_params: GuiParams,
    /// The gear and command strip to draw over the system layer (strip.rs),
    /// when this instance shows them.
    chrome: Option<crate::strip::Frame>,
}

impl Gui {
    #[cfg(feature = "headed")]
    pub fn new(
        gfx: &crate::gfx::Gfx,
        gui_pipeline: wgpu::RenderPipeline,
        sky_pipeline: wgpu::RenderPipeline,
        gui_scaled: (u32, u32),
        loggy: &mut Loggy,
    ) -> Gui {
        let (system_texture, system_image) = init_image(&gfx.device, &gfx.queue, gui_scaled);
        let (primary_texture, primary_image) = init_image(&gfx.device, &gfx.queue, gui_scaled);
        let (secondary_texture, secondary_image) = init_image(&gfx.device, &gfx.queue, gui_scaled);
        let (trinary_texture, trinary_image) = init_image(&gfx.device, &gfx.queue, gui_scaled);

        let (sky_bundle, sky_image) = init_image(&gfx.device, &gfx.queue, gui_scaled);

        let (gui_group, gui_aux_group, sky_group) = rebuild_group(
            [
                &system_texture,
                &primary_texture,
                &secondary_texture,
                &trinary_texture,
                &sky_bundle,
            ],
            &gfx.device,
            &gfx.main_layout,
            &gfx.gui_aux_layout,
            &gfx.uniform_buf,
        );

        let d = system_image.dimensions();

        let letters = Self::letter_init(loggy);

        // let raster: RgbaImage = ImageBuffer::new(1024, 1024);

        Gui {
            gui_pipeline,
            sky_pipeline,
            gui_group,
            gui_aux_group,
            sky_group,
            system_layer: ScreenLayer {
                // index: ScreenIndex::System,
                texture: system_texture,
                image: Arc::new(AtomicCell::new(system_image)),
                index: ScreenIndex::System,
                bundle_target: Some(0),
                dirty: true,
                reupload: false,
                #[cfg(target_arch = "wasm32")]
                last: None,
            },
            primary_layer: ScreenLayer {
                // index: ScreenIndex::Primary,
                texture: primary_texture,
                image: Arc::new(AtomicCell::new(primary_image)),
                index: ScreenIndex::Primary,
                bundle_target: Some(0),
                dirty: true,
                reupload: false,
                #[cfg(target_arch = "wasm32")]
                last: None,
            },
            secondary_layer: ScreenLayer {
                // index: ScreenIndex::Secondary,
                texture: secondary_texture,
                image: Arc::new(AtomicCell::new(secondary_image)),
                index: ScreenIndex::Secondary,
                // Assigned by `sync_layer_targets` when an overlay is up.
                bundle_target: None,
                dirty: true,
                reupload: false,
                #[cfg(target_arch = "wasm32")]
                last: None,
            },
            trinary_layer: ScreenLayer {
                // index: ScreenIndex::Trinary,
                texture: trinary_texture,
                image: Arc::new(AtomicCell::new(trinary_image)),
                index: ScreenIndex::Trinary,
                bundle_target: None,
                dirty: true,
                reupload: false,
                #[cfg(target_arch = "wasm32")]
                last: None,
            },
            sky_layer: ScreenLayer {
                // index: ScreenIndex::Sky,
                texture: sky_bundle,
                image: Arc::new(AtomicCell::new(sky_image)),
                index: ScreenIndex::Sky,
                bundle_target: Some(0),
                dirty: true,
                reupload: false,
                #[cfg(target_arch = "wasm32")]
                last: None,
            },

            console_string: "".to_string(),
            letters,
            time: 0.,
            size: [d.0, d.1],
            output_console: false,
            console_background_color: image::Rgba([47, 47, 47, 255]),
            local_gui_params: GuiParams::new(),
            chrome: None,
            active_notifs: vec![],
            notifcations_enabled: true,
            notifications_dirty: true,
        }
    }

    #[cfg(not(feature = "headed"))]
    pub fn new(gui_scaled: (u32, u32), loggy: &mut Loggy) -> Gui {
        Gui {
            console_string: "".to_string(),
            letters: Gui::letter_init(loggy),
            time: 0.,
            size: [gui_scaled.0, gui_scaled.1],
            output_console: false,
            console_background_color: image::Rgba([47, 47, 47, 255]),
            local_gui_params: GuiParams::new(),
            chrome: None,
            active_notifs: vec![],
            notifcations_enabled: false,
            notifications_dirty: true,
        }
    }

    pub(crate) fn letter_init(loggy: &mut Loggy) -> RgbaImage {
        match crate::asset::load_img(&"6x6-8unicode.png".to_string(), loggy) {
            Ok(img) => img.into_rgba8(),
            Err(_) => {
                #[cfg(not(windows))]
                macro_rules! sp {
                    () => {
                        "/"
                    };
                }

                #[cfg(windows)]
                macro_rules! sp {
                    () => {
                        r#"\"#
                    };
                }

                let d = include_bytes!(concat!("..", sp!(), "assets", sp!(), "6x6-8unicode.png"));
                crate::asset::load_img_from_buffer(d).unwrap().into_rgba8()
            }
        }
    }

    pub fn add_text(&mut self, str: String) {
        self.console_string = format!("{}\n{}", self.console_string, str);
        #[cfg(feature = "headed")]
        self.apply_console_out_text();
    }

    // DEV is this still useful? it numbers tiles on a 16x16 grid
    // pub fn add_img(&self, str: &String, loggy: &mut Loggy) {
    //     match crate::asset::load_img(str, loggy) {
    //         Ok(t) => {
    //             let mut im = t.to_rgba8();
    //             let w = im.width() / 16;
    //             let h = im.height() / 16;
    //             for x in 0..w {
    //                 for y in 0..h {
    //                     let n = x + y * w;
    //                     let digits: Vec<_> = n
    //                         .to_string()
    //                         .chars()
    //                         .map(|d| d.to_digit(10).unwrap())
    //                         .collect();
    //                     for (i, d) in digits.into_iter().enumerate() {
    //                         let sub = image::imageops::crop_imm(
    //                             &self.letters,
    //                             d * LETTER_SIZE,
    //                             12,
    //                             LETTER_SIZE,
    //                             LETTER_SIZE,
    //                         );
    //                         // let imm: &ImageBuffer<Rgba<u8>, Vec<u8>> = sub.inner();
    //                         image::imageops::replace(
    //                             &mut im,
    //                             &mut sub.to_image(),
    //                             (x * 16 + i as u32 * (LETTER_SIZE + 1)).into(),
    //                             (y * 16).into(),
    //                         );
    //                     }

    //                     //image::imageops::overlay(&mut self.img, &sub, x, y);
    //                 }
    //             }
    //         }
    //         Err(e) => {
    //             loggy.log(LogType::TextureError, &e.to_string());
    //         }
    //     }
    // }

    pub fn set_console_background_color(&mut self, r: u8, g: u8, b: u8, a: u8) {
        self.console_background_color = image::Rgba([r, g, b, a])
    }

    /// What the gear and strip look like now, or `None` for neither. Repaints
    /// the system layer when it changed.
    #[cfg(feature = "headed")]
    pub fn set_chrome(&mut self, chrome: Option<crate::strip::Frame>) {
        if self.chrome != chrome {
            self.chrome = chrome;
            self.apply_console_out_text();
        }
    }

    #[cfg(feature = "headed")]
    pub fn apply_console_out_text(&mut self) {
        let im = RgbaImage::new(self.size[0], self.size[1]);
        if let Some(mut sys_im) = self.system_layer.image.try_borrow_mut() {
            let sys_ref = &mut *sys_im;
            image::imageops::replace(sys_ref, &im, 0, 0);

            // below the status bar and right of a cutout
            let (left, top) = self.bars();
            for (i, line) in self.console_string.lines().enumerate() {
                let y = top as i64 + i as i64 * (LETTER_SIZE as i64 + 2);
                let mut x = left as i64 + (LETTER_SIZE) as i64;
                for c in line.chars() {
                    let mut ind = c as u32;

                    if ind > 255 {
                        ind = 255;
                    }
                    let index_x = ind % 16;
                    let index_y = ind / 16;
                    //println!("c{} ind{} x {} y{}", c, ind, index_x, index_y);
                    let sub = image::imageops::crop_imm(
                        &self.letters,
                        index_x * LETTER_SIZE,
                        index_y * LETTER_SIZE,
                        LETTER_SIZE,
                        LETTER_SIZE,
                    );

                    draw_filled_rect_mut(
                        sys_ref,
                        imageproc::rect::Rect::at((x) as i32, (y - 1) as i32)
                            .of_size(LETTER_SIZE + 1, LETTER_SIZE + 2 as u32),
                        self.console_background_color,
                    );
                    image::imageops::overlay(sys_ref, &mut sub.to_image(), x, y);
                    x += (LETTER_SIZE - 1) as i64;
                }
            }
            if let Some(chrome) = &self.chrome {
                crate::strip::paint(sys_ref, chrome);
            }
        }

        // self.console =
        //     image::imageops::huerotate(&mut self.console, rand::thread_rng().gen_range(0..360));
        self.system_layer.dirty = true;
    }

    /// The system's bars at the left and top edges in gui pixels, which text
    /// on the system layer starts clear of. Zero off a phone.
    fn bars(&self) -> (u32, u32) {
        self.chrome.as_ref().map_or((0, 0), |c| (c.left, c.top))
    }

    pub fn get_console_size(&self) -> (u32, u32) {
        let (left, top) = self.bars();
        let right = self.chrome.as_ref().map_or(0, |c| c.right);
        let rows = (self.size[1].saturating_sub(top) / (LETTER_SIZE + 1)).saturating_sub(8);
        // With the strip out (and maybe a keyboard under it) the console
        // keeps to the rows above it. Lines are LETTER_SIZE + 2 apart.
        let rows = match &self.chrome {
            Some(c) if c.open => {
                let fit = crate::strip::top(c).saturating_sub(top) / (LETTER_SIZE + 2);
                rows.min(fit.saturating_sub(1))
            }
            _ => rows,
        };
        // a small window still has a line of log and the prompt
        let rows = rows.max(2);
        let wide = self.size[0].saturating_sub(left + right);
        ((wide / (LETTER_SIZE + 1)).saturating_sub(2).max(1), rows)
    }

    #[cfg(feature = "headed")]
    pub fn enable_console(&mut self, loggy: &Loggy) {
        self.console_string = loggy.get();
        self.output_console = true;
        self.apply_console_out_text();
    }
    #[cfg(feature = "headed")]
    pub fn disable_console(&mut self) {
        self.console_string = "".to_string();
        self.output_console = false;
        self.apply_console_out_text();
    }

    // #[cfg(feature = "headed")]
    // pub fn replace_image(&mut self, img: RgbaImage, index: ScreenIndex) {
    //     // println!("replacing image of size {:?}", img.dimensions());
    //     match index {
    //         ScreenIndex::System => {
    //             self.system_layer.image = img;
    //             self.system_layer.dirty = true;
    //         }
    //         ScreenIndex::Primary => {
    //             self.primary_layer.image = img;
    //             self.primary_layer.dirty = true;
    //         }
    //         ScreenIndex::Secondary => {
    //             self.secondary_layer.image = img;
    //             self.secondary_layer.dirty = true;
    //         }
    //         ScreenIndex::Trinary => {
    //             self.trinary_layer.image = img;
    //             self.trinary_layer.dirty = true;
    //         }
    //         ScreenIndex::Sky => {
    //             self.sky_layer.image = img;
    //             self.sky_layer.dirty = true;
    //         }
    //     }
    // }

    #[cfg(feature = "headed")]
    /// A bundle finished a loop having drawn: mark whichever layer it actually owns.
    ///
    /// It used to be told the layer, and every caller said `Primary` — so an overlay
    /// drawing to `secondary` never marked anything and its texture was only ever
    /// re-uploaded when something else forced it (resizing the window, which rebuilds
    /// every layer). The cursor moved in the raster and never reached the GPU.
    ///
    /// It also used to *assign* `bundle_target` from the reporting bundle, which put
    /// two writers on that field: an overlay's report re-pointed `primary` at the
    /// overlay, and `sync_layer_targets` pointed it back at the app on the next
    /// frame. Assignment belongs to `sync_layer_targets` alone — it derives the whole
    /// mapping from `layer_order()` every frame — so this only sets the dirty bit.
    /// A bundle with no layer yet needs no mark: the frame that assigns it one marks
    /// it dirty as part of the assignment.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Upload a frame of a bundle's gui or sky raster that arrived from
    /// elsewhere (the web VM worker) rather than through its shared LuaImg.
    /// Frames from before the latest resize are dropped; the worker resends.
    #[cfg(feature = "headed")]
    pub fn write_bundle_raster(
        &mut self,
        bundle_id: u8,
        sky: bool,
        img: RgbaImage,
        queue: &wgpu::Queue,
    ) {
        let layers = if sky {
            vec![&mut self.sky_layer]
        } else {
            vec![
                &mut self.primary_layer,
                &mut self.secondary_layer,
                &mut self.trinary_layer,
            ]
        };
        #[allow(unused_mut, unused_variables, unused_assignments)]
        let mut shown = None;
        for layer in layers.into_iter() {
            let t = &layer.texture.texture;
            if layer.bundle_target == Some(bundle_id) && (t.width(), t.height()) == img.dimensions()
            {
                crate::texture::write_tex(queue, t, &img);
                layer.dirty = false;
                shown = Some(layer);
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(layer) = shown {
            layer.last = Some(img);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = shown;
    }

    #[cfg(feature = "headed")]
    pub fn mark_bundle_dirty(&mut self, bundle_id: u8, sky: bool) {
        if sky {
            if self.sky_layer.bundle_target == Some(bundle_id) {
                self.sky_layer.dirty = true;
            }
            return;
        }
        let layers = [
            &mut self.primary_layer,
            &mut self.secondary_layer,
            &mut self.trinary_layer,
        ];
        for layer in layers {
            if layer.bundle_target == Some(bundle_id) {
                layer.dirty = true;
            }
        }
    }

    #[cfg(feature = "headed")]
    /// A new device after a lost one (`gpu_loss.rs`): new layer textures at the
    /// current size, all dirty, so they re-upload from the rasters they show.
    pub fn restore_gpu(
        &mut self,
        gfx: &crate::gfx::Gfx,
        gui_pipeline: wgpu::RenderPipeline,
        sky_pipeline: wgpu::RenderPipeline,
    ) {
        self.gui_pipeline = gui_pipeline;
        self.sky_pipeline = sky_pipeline;
        let blank = RgbaImage::new(self.size[0], self.size[1]);
        for layer in [
            &mut self.system_layer,
            &mut self.primary_layer,
            &mut self.secondary_layer,
            &mut self.trinary_layer,
            &mut self.sky_layer,
        ] {
            layer.texture = crate::texture::make_tex(&gfx.device, &gfx.queue, &blank);
            layer.dirty = true;
            layer.reupload = true;
            #[cfg(target_arch = "wasm32")]
            if let Some(img) = layer
                .last
                .as_ref()
                .filter(|i| i.dimensions() == (self.size[0], self.size[1]))
            {
                crate::texture::write_tex(&gfx.queue, &layer.texture.texture, img);
                layer.dirty = false;
                layer.reupload = false;
            }
        }
        let (gui_group, gui_aux_group, sky_group) = rebuild_group(
            [
                &self.system_layer.texture,
                &self.primary_layer.texture,
                &self.secondary_layer.texture,
                &self.trinary_layer.texture,
                &self.sky_layer.texture,
            ],
            &gfx.device,
            &gfx.main_layout,
            &gfx.gui_aux_layout,
            &gfx.uniform_buf,
        );
        self.gui_group = gui_group;
        self.sky_group = sky_group;
        self.gui_aux_group = gui_aux_group;
        self.notifications_dirty = true;
    }

    #[cfg(feature = "headed")]
    pub fn resize(&mut self, bm: &mut BundleManager, size: (u32, u32), gfx: &crate::gfx::Gfx) {
        let device = &gfx.device;
        let queue = &gfx.queue;
        self.size = [size.0, size.1];
        // resize all layer fields
        self.system_layer.resize(bm, device, queue, &self.size);
        self.primary_layer.resize(bm, device, queue, &self.size);
        self.secondary_layer.resize(bm, device, queue, &self.size);
        self.trinary_layer.resize(bm, device, queue, &self.size);
        self.sky_layer.resize(bm, device, queue, &self.size);

        let (gui_group, gui_aux_group, sky_group) = rebuild_group(
            [
                &self.system_layer.texture,
                &self.primary_layer.texture,
                &self.secondary_layer.texture,
                &self.trinary_layer.texture,
                &self.sky_layer.texture,
            ],
            device,
            &gfx.main_layout,
            &gfx.gui_aux_layout,
            &gfx.uniform_buf,
        );
        self.gui_group = gui_group;
        self.sky_group = sky_group;
        self.gui_aux_group = gui_aux_group;

        if self.output_console {
            self.apply_console_out_text();
        }
    }

    // pub fn change_layout(&mut self, gui_params: GuiParams) {
    //     self.local_gui_params = gui_params;
    // }

    #[cfg(feature = "headed")]
    /// Point each Lua-driven layer at the bundle that should be drawing it.
    ///
    /// Derived from the bundle manager every frame rather than assigned when a bundle
    /// loads: there's no wiring to keep in step, and a layer can't be left pointing at
    /// a bundle that has gone away. The app takes Primary, overlays stack above it on
    /// Secondary then Trinary, and anything left over is cleared.
    ///
    /// Sky stays with the app deliberately — an overlay is a surface *in front of* the
    /// scene, and letting it replace the sky would blank the world behind it.
    #[cfg(feature = "headed")]
    fn sync_layer_targets(&mut self, bm: &BundleManager) {
        let order = bm.layer_order();
        let pick = |i: usize| order.get(i).copied();
        let want = [pick(0), pick(1), pick(2)];
        let layers = [
            &mut self.primary_layer,
            &mut self.secondary_layer,
            &mut self.trinary_layer,
        ];
        for (layer, target) in layers.into_iter().zip(want) {
            if layer.bundle_target != target {
                layer.bundle_target = target;
                // Force an upload: either new content to show, or a clear to do.
                // The new owner's frame may have been uploaded before (it was
                // on this layer, slept, and is back) and so isn't new: send it
                // again, or the last owner's frame stays up.
                layer.dirty = true;
                layer.reupload = true;
            }
        }
        if let Some(app) = pick(0) {
            if self.sky_layer.bundle_target != Some(app) {
                self.sky_layer.bundle_target = Some(app);
                self.sky_layer.dirty = true;
            }
        }
    }

    #[cfg(feature = "headed")]
    pub fn render(&mut self, bm: &mut BundleManager, queue: &Queue, time: f32, loggy: &mut Loggy) {
        self.time = time;
        #[cfg(feature = "headed")]
        self.sync_layer_targets(bm);
        if loggy.is_dirty_and_listen() && self.output_console {
            self.console_string = loggy.get();
            self.apply_console_out_text();
            loggy.clean();
        }
        self.process_notifications(false);

        self.system_layer.check_render(bm, queue);
        self.primary_layer.check_render(bm, queue);
        self.secondary_layer.check_render(bm, queue);
        self.trinary_layer.check_render(bm, queue);
        self.sky_layer.check_render(bm, queue);
    }

    pub fn make_morsel(&self) -> PreGuiMorsel {
        //DEV debug
        println!("morsel size {:?} ", self.size);
        (
            self.letters.clone(),
            RgbaImage::new(self.size[0], self.size[1]),
            RgbaImage::new(self.size[0], self.size[1]),
            self.size,
        )
    }

    pub fn make_shared_pool(&self) -> SharedPool {
        SharedPool::new(
            // self.primary_layer.image.clone(),
            // self.sky_layer.image.clone(),
        )
    }

    #[cfg(feature = "headed")]
    pub fn process_notifications(&mut self, force: bool) {
        let mut should = false;
        let mut i = 0;
        if self.notifcations_enabled {
            let (bar_left, bar_top) = self.bars();
            self.active_notifs.retain_mut(|n| {
                n.lifetime -= 1;
                if force || n.dest != n.position {
                    n.position -= (n.position - n.dest) / 20;

                    if !self.output_console {
                        if let Some(mut sys_im) = self.system_layer.image.try_borrow_mut() {
                            let sys_ref = &mut *sys_im;
                            if !should {
                                image::imageops::replace(
                                    sys_ref,
                                    &RgbaImage::new(self.size[0], self.size[1]),
                                    0,
                                    0,
                                );
                                should = true;
                            }
                            // if n.image.is_none() {
                            //     n.render(&self.letters, self.size);
                            // }

                            // //guaranteed to be Some so unwrap ref
                            // if let Some(im) = &n.image {
                            //     image::imageops::replace(&mut self.notif, im, 0, n.position as i64);
                            //     // image::imageops::overlay(&mut self.notif, im, 0, n.position as i64);
                            // }

                            direct_text_raw(
                                sys_ref,
                                &self.letters,
                                &n.message,
                                bar_left as i32,
                                n.position as i32 + bar_top as i32,
                                if i % 2 == 0 {
                                    vec4(1., 0., 1., 1.)
                                } else {
                                    vec4(1., 0., 0., 1.)
                                },
                                false,
                            );
                        }
                    }

                    // println!("notif pos {} dest {}", n.position, n.dest);
                } else {
                    // println!("still");
                }
                i += 1;
                n.lifetime > 0
            });
        }

        if should {
            // the notifications cleared the layer: put the gear back
            if let (Some(chrome), Some(mut sys_im)) =
                (&self.chrome, self.system_layer.image.try_borrow_mut())
            {
                crate::strip::paint(&mut *sys_im, chrome);
            }
            self.system_layer.dirty = true;
            self.notifications_dirty = true;
            // self.main.dr(&self.notif, 0, 0);
        }
    }

    pub fn push_notif(&mut self, s: &str) {
        let mut n = Notif::new(s);
        n.position = -20;
        self.active_notifs.push(n);
        let len = self.active_notifs.len();
        // remove first element if there are more than 5
        if len > 5 {
            self.active_notifs.remove(0);
        }
        self.active_notifs
            .iter_mut()
            .enumerate()
            .for_each(|(i, no)| {
                no.dest = ((len - i) * 10) as i32;
            });
        // for (i, no) in self.active_notifs.iter_mut().enumerate() {
        //     if i > 2 {
        //         no.expired = true;
        //     }

        // }
        // if self.active_notifs.len() > 1 {
        //     self.queued_notifs.push(n);
        // } else {
        //     self.active_notifs.push(n);
        // }
    }
}

struct Notif {
    message: String,
    lifetime: u16,
    #[allow(dead_code)]
    error: bool,
    dest: i32,
    position: i32,
    #[allow(dead_code)]
    expired: bool,
    #[allow(dead_code)]
    image: Option<RgbaImage>,
}

impl Notif {
    pub fn new(s: &str) -> Notif {
        Notif {
            message: s.to_string(),
            lifetime: 360,
            error: false,
            position: 0,
            dest: 0,
            expired: false,
            image: None,
        }
    }
    // pub fn render(&mut self, letters: &RgbaImage, size: [u32; 2]) {
    //     println!("rendering notif: {}", self.message);
    //     let mut img = RgbaImage::new(NOTIF_WIDTH, 64);
    //     let count = direct_text_raw(
    //         &mut img,
    //         &letters,
    //         size[0],
    //         size[1],
    //         &self.message,
    //         0,
    //         0,
    //         vec4(1., 1., 0., 1.),
    //     );
    //     crop_imm(&mut img, 0, 0, NOTIF_WIDTH, count * 16);
    //     self.image = Some(img);
    // }
}

pub type PreGuiMorsel = (RgbaImage, RgbaImage, RgbaImage, [u32; 2]);
pub struct GuiMorsel {
    pub letters: Arc<RgbaImage>,
    #[allow(dead_code)]
    pub size: [u32; 2],
}

impl GuiMorsel {
    pub fn new(letters: RgbaImage, size: [u32; 2]) -> Self {
        // letters: Rc<RgbaImage>, main: RgbaImage, sky: RgbaImage, size: [u32; 2]
        let letters = Arc::new(letters);
        Self { letters, size }
    }

    // pub fn fill(&mut self, c: Vec4) {
    //     let width = self.size[0];
    //     let height = self.size[1];
    //     direct_fill(self.get_targ(), width, height, c);
    // }

    // pub fn rect(
    //     &mut self,
    //     x: LuaResponse,
    //     y: LuaResponse,
    //     w: LuaResponse,
    //     h: LuaResponse,
    //     c: Vec4,
    //     corner: Option<LuaResponse>,
    // ) {
    //     let width = self.size[0];
    //     let height = self.size[1];

    //     direct_rect(self.get_targ(), width, height, x, y, w, h, c, corner)
    // }

    // pub fn line(
    //     &mut self,
    //     x1: LuaResponse,
    //     y1: LuaResponse,
    //     x2: LuaResponse,
    //     y2: LuaResponse,
    //     c: Vec4,
    // ) {
    //     let width = self.size[0];
    //     let height = self.size[1];

    //     direct_line(self.get_targ(), width, height, x1, y1, x2, y2, c)
    // }

    // pub fn text(&mut self, txt: &str, x: LuaResponse, y: LuaResponse, c: Vec4) {
    //     let targ = if self.target_sky {
    //         self.dirty_sky = true;
    //         &mut self.sky
    //     } else {
    //         self.dirty = true;
    //         &mut self.main
    //     };

    //     direct_text(
    //         targ,
    //         &self.letters,
    //         self.size[0],
    //         self.size[1],
    //         txt,
    //         x,
    //         y,
    //         c,
    //     );
    // }

    // pub fn pixel(&mut self, x: u32, y: u32, rgb: Vec4) {
    //     let s = self.size;
    //     println!("morself gui {} {}", s[0], s[1]);

    //     direct_pixel(self.get_targ(), s[0], s[1], x, y, rgb.to_array());

    // }
    #[allow(dead_code)]
    pub fn resize(&mut self, w: u32, h: u32) {
        self.size = [w, h];
        println!("morself gui {} {}", w, h);
        // self.main = image::imageops::resize(&self.main, w, h, image::imageops::FilterType::Nearest);
        // self.sky = image::imageops::resize(&self.sky, w, h, image::imageops::FilterType::Nearest);
        // self.dirty = true;
        // self.dirty_sky = true;
    }

    // pub fn draw_image(&mut self, image: &RgbaImage, x: LuaResponse, y: LuaResponse) {
    //     let xx = eval(x, self.size[0]);
    //     let yy = eval(y, self.size[1]);
    //     image::imageops::overlay(self.get_targ(), image, xx as i64, yy as i64);
    // }

    /* Clean off the main raster */
    // pub fn clean(&mut self) {
    //     let sx = self.size[0];
    //     let sy = self.size[1];
    //     // clear image to transparent
    //     self.get_targ().copy_from(&RgbaImage::new(sx, sy), 0, 0);
    // }

    // pub fn target_gui(&mut self) {
    //     self.target_sky = false;
    // }
    // pub fn target_sky(&mut self) {
    //     self.target_sky = true;
    // }

    // fn get_targ(&mut self) -> &mut RgbaImage {
    //     if self.target_sky {
    //         self.dirty_sky = true;
    //         &mut self.sky
    //     } else {
    //         self.dirty = true;
    //         &mut self.main
    //     }
    // }

    pub fn new_image(w: u32, h: u32) -> RgbaImage {
        RgbaImage::new(w, h)
    }
    //     pub fn send_state(&mut self) -> (Option<RgbaImage>, Option<RgbaImage>) {
    //         if self.dirty {
    //             self.dirty = false;
    //             if self.dirty_sky {
    //                 self.dirty_sky = false;
    //                 (Some(self.main.clone()), Some(self.sky.clone()))
    //             } else {
    //                 (Some(self.main.clone()), None)
    //             }
    //         } else if self.dirty_sky {
    //             self.dirty_sky = false;
    //             (None, Some(self.sky.clone()))
    //         } else {
    //             (None, None)
    //         }
    //     }
}

pub fn eval(val: LuaResponse, l: u32) -> i32 {
    match val {
        LuaResponse::Integer(i) => i.clamp(i32::MIN as i64, i32::MAX as i64) as i32,

        LuaResponse::Number(f) => {
            let ff = (f * l as f64) as i32;
            if f < 0. {
                // l as i32 - ff
                ff
            } else {
                ff
            }
        }
        LuaResponse::String(s) => {
            let st = s.trim();
            if st.starts_with("=") {
                let mut add_op = true;
                let mut res = 0;
                st[1..st.len()].split_inclusive(['-', '+']).for_each(|p| {
                    let op = add_op;
                    let seg = if p.ends_with("-") {
                        add_op = false;
                        p[0..p.len() - 1].trim()
                    } else if p.ends_with("+") {
                        add_op = true;
                        p[0..p.len() - 1].trim()
                    } else {
                        p.trim()
                    };

                    let n = adeval(seg, l);
                    if op {
                        println!("{} {} + {}", p, res, n);
                        res += n;
                    } else {
                        println!("{} {} - {}", p, res, n);
                        res -= n;
                    }
                });
                return res;
            } else {
                adeval(st, l)
            }
        }
        _ => 0,
    }
}

#[cfg(feature = "headed")]
pub fn rebuild_group(
    gui_bundles: [&TexTuple; 5],
    device: &Device,
    main_layout: &wgpu::BindGroupLayout,
    gui_aux_layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
) -> (BindGroup, BindGroup, BindGroup) {
    let gui_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        layout: &main_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&gui_bundles[0].view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&gui_bundles[0].sampler),
            },
        ],
        label: None,
    });
    let gui_aux_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        layout: &gui_aux_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&gui_bundles[1].view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&gui_bundles[2].view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&gui_bundles[3].view),
            },
        ],
        label: None,
    });

    let sky_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        layout: &main_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&gui_bundles[4].view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&gui_bundles[4].sampler),
            },
        ],
        label: None,
    });
    (gui_group, gui_aux_group, sky_group)
}

fn adeval(st: &str, l: u32) -> i32 {
    if st.ends_with("%") {
        if st.ends_with("@%") {
            // let n = st[0..st.len() - 2].parse::<f32>().unwrap_or(0.);
            // (l as f32 * (n / 100.)) as i32
            0
        } else {
            let n = st[0..st.len() - 1].parse::<f32>().unwrap_or(0.);
            (l as f32 * (n / 100.)) as i32
        }
    } else if st.ends_with("@") {
        let _n = st[0..st.len() - 1].parse::<u32>().unwrap_or(0);
        0
    } else {
        st.parse::<i32>().unwrap_or(0)
    }
}

#[cfg(feature = "headed")]
pub fn init_image(device: &Device, queue: &Queue, size: (u32, u32)) -> (TexTuple, RgbaImage) {
    // println!("aspect {}", h);
    let img: RgbaImage = ImageBuffer::new(size.0, size.1);
    // img.put_pixel(1, 1, image::Rgba([0, 255, 0, 255]));
    let out = crate::texture::make_tex(device, queue, &img);
    (out, img)
}

/// Write `color` over the pixel at (x, y), if it's on the image. Translucent
/// colours blend over what's there, like text and images do; opaque ones
/// replace it; fully transparent ones replace it too, so drawing with alpha 0
/// still erases. (Shapes used to always replace: a translucent box drawn over
/// another shape punched a see-through hole in it.)
fn plot(target: &mut RgbaImage, x: i32, y: i32, color: image::Rgba<u8>) {
    if x < 0 || y < 0 || x >= target.width() as i32 || y >= target.height() as i32 {
        return;
    }
    let p = target.get_pixel_mut(x as u32, y as u32);
    match color.0[3] {
        0 | 255 => *p = color,
        _ => image::Pixel::blend(p, &color),
    }
}

fn to_rgba(c: Vec4) -> image::Rgba<u8> {
    image::Rgba([
        (c.x * 255.).floor() as u8,
        (c.y * 255.).floor() as u8,
        (c.z * 255.).floor() as u8,
        (c.w * 255.).floor() as u8,
    ])
}

pub fn direct_rect(
    target: &mut RgbaImage,
    width: u32,
    height: u32,
    x: LuaResponse,
    y: LuaResponse,
    w: LuaResponse,
    h: LuaResponse,
    c: Vec4,
    corner: Option<LuaResponse>,
) {
    let xx = eval(x, width);
    let yy = eval(y, height);
    let ww = eval(w, width).max(1);
    let hh = eval(h, height).max(1);
    let color = to_rgba(c);
    let radius = match corner {
        Some(c) => {
            let maxa = ww.min(hh) / 2;
            eval(c, maxa as u32).clamp(0, maxa)
        }
        None => 0,
    };
    // corner circle centres; every pixel is set once, so a translucent
    // rounded box blends evenly (it used to be four circles and two
    // overlapping rects)
    let cx1 = xx + radius;
    let cx2 = xx + ww - radius - 1;
    let cy1 = yy + radius;
    let cy2 = yy + hh - radius - 1;
    let r2 = radius * radius;
    let x0 = xx.max(0);
    let y0 = yy.max(0);
    let x1 = (xx + ww).min(target.width() as i32);
    let y1 = (yy + hh).min(target.height() as i32);
    for py in y0..y1 {
        let dy = (cy1 - py).max(py - cy2).max(0);
        for px in x0..x1 {
            let dx = (cx1 - px).max(px - cx2).max(0);
            if dx * dx + dy * dy <= r2 {
                plot(target, px, py, color);
            }
        }
    }
}

pub fn direct_line(
    target: &mut RgbaImage,
    width: u32,
    height: u32,
    x1: LuaResponse,
    y1: LuaResponse,
    x2: LuaResponse,
    y2: LuaResponse,
    c: Vec4,
) {
    let xx1 = eval(x1, width);
    let yy1 = eval(y1, height);
    let xx2 = eval(x2, width);
    let yy2 = eval(y2, height);
    let color = to_rgba(c);
    for (px, py) in imageproc::drawing::BresenhamLineIter::new(
        (xx1 as f32, yy1 as f32),
        (xx2 as f32, yy2 as f32),
    ) {
        plot(target, px, py, color);
    }
}

/** evaluate position with GuiUnits then draw letters over image. Returns the line count */
pub fn direct_text(
    target: &mut RgbaImage,
    letters: &Arc<RgbaImage>,
    width: u32,
    height: u32,
    txt: &str,
    x: LuaResponse,
    y: LuaResponse,
    c: Vec4,
    cased: bool,
) -> u32 {
    let xx = eval(x, width);
    let yy = eval(y, height);
    direct_text_raw(target, letters.borrow(), txt, xx, yy, c, cased)
}

/// The font is one sheet of 256 glyphs, so typographic punctuation from
/// pasted or generated text is drawn as its plain keyboard spelling instead
/// of all falling on the last glyph. An ellipsis becomes three dots, so it
/// is three cells wide.
pub fn plain_glyphs(c: char) -> impl Iterator<Item = char> {
    let s: &'static str = match c {
        '\u{2010}'..='\u{2015}' | '\u{2212}' => "-",
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => "'",
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => "\"",
        '\u{2026}' => "...",
        '\u{2022}' | '\u{2023}' | '\u{25CF}' | '\u{25E6}' | '\u{2219}' => "*",
        '\u{2190}' => "<",
        '\u{2192}' => ">",
        '\u{2191}' => "^",
        '\u{2193}' => "v",
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' => " ",
        // zero-width space, joiners and the byte order mark draw nothing
        '\u{200B}'..='\u{200D}' | '\u{FEFF}' => "",
        _ => "",
    };
    let own = match c {
        '\u{200B}'..='\u{200D}' | '\u{FEFF}' => None,
        _ if s.is_empty() => Some(c),
        _ => None,
    };
    s.chars().chain(own)
}

/** Even rawer! Just hand us the i32 positions. Returns the line count */
pub fn direct_text_raw(
    target: &mut RgbaImage,
    letters: &RgbaImage,
    txt: &str,
    xx: i32,
    yy: i32,
    color: Vec4,
    // Draw a-z with the font's own lowercase glyphs (kept in the sheet's last
    // two rows, at the letter's code + 0x80) instead of as capitals.
    cased: bool,
) -> u32 {
    let map = TextMap {
        new_color: image::Rgba([
            (color.x * 255.) as u8,
            (color.y * 255.) as u8,
            (color.z * 255.) as u8,
            (color.w * 255.) as u8,
        ]),
    };
    let mut count: u32 = 0;
    for (i, line) in txt.lines().enumerate() {
        let ly = yy + i as i32 * (LETTER_SIZE as i32 + 2);
        let mut lx = xx + (0) as i32;
        for c in line.chars().flat_map(plain_glyphs) {
            let mut ind = c as u32;
            if ind > 255 {
                ind = 255;
            }
            if cased && c.is_ascii_lowercase() {
                ind += 0x80;
            }
            let index_x = ind % 16;
            let index_y = ind / 16;
            let sub: image::SubImage<&RgbaImage> = image::imageops::crop_imm(
                letters,
                index_x * LETTER_SIZE,
                index_y * LETTER_SIZE,
                LETTER_SIZE,
                LETTER_SIZE,
            );
            // change color of sub to red
            let mut im = sub.to_image();
            // image::imageops::colorops::index_colors(image, color_map)
            // subi.pixels().for_each(|p| {
            //     let mut p = p.0;
            //     p[0] = (c.x * 255.) as u8;
            //     p[1] = (c.y * 255.) as u8;
            //     p[2] = (c.z * 255.) as u8;
            //     p[3] = (c.w * 255.) as u8;
            // });
            // image::imageops::colorops::rep lace(&mut subi, c.into());
            // let mut indices: RgbaImage = ImageBuffer::new(im.width(), im.height());
            for pixel in im.pixels_mut() {
                map.map_color(pixel);
                //*idx = Luma(
            }

            // let r: RgbaImage = image::imageops::colorops::index_colors(&mut subi, &map);

            image::imageops::overlay(target, &im, lx.into(), ly.into());
            lx += (LETTER_SIZE + 0) as i32;
        }
        count += 1;
    }
    count
}

/** Directly draw pixel to image position */
pub fn direct_pixel(
    target: &mut RgbaImage,
    x: u32,
    y: u32,
    iwidth: u32,
    iheight: u32,
    rgb: [f32; 4],
) {
    target
        .get_pixel_mut(x.min(iwidth - 1), y.min(iheight - 1))
        .0 = [
        (rgb[0] * 255.) as u8,
        (rgb[1] * 255.) as u8,
        (rgb[2] * 255.) as u8,
        (rgb[3] * 255.) as u8,
    ];
}

/** Directly draw image to image using GuiUnits for position. Uses source image dimensions */
pub fn direct_image(
    target: &mut RgbaImage,
    source: &RgbaImage,
    x: LuaResponse,
    y: LuaResponse,
    width: u32,
    height: u32,
) {
    let xx = eval(x, width);
    let yy = eval(y, height);

    image::imageops::overlay(target, source, xx as i64, yy as i64);
}

pub fn direct_fill(target: &mut RgbaImage, width: u32, height: u32, c: Vec4, map: Option<Vec4>) {
    let color = image::Rgba([
        (c.x * 255.).floor() as u8,
        (c.y * 255.).floor() as u8,
        (c.z * 255.).floor() as u8,
        (c.w * 255.).floor() as u8,
    ]);
    //     pixel
    // let pix=Pixel::from(color);
    match map {
        Some(mv) => {
            let mapper = image::Rgba([
                (mv.x * 255.).floor() as u8,
                (mv.y * 255.).floor() as u8,
                (mv.z * 255.).floor() as u8,
                (mv.w * 255.).floor() as u8,
            ]);
            // println!("map {:?} to {:?}", mapper, mv);
            imageproc::map::map_pixels_mut(target, |p| {
                if mapper == p {
                    color
                } else {
                    // println!("ignored {:?} ", p);
                    p
                }
            });
        }
        None => {
            draw_filled_rect_mut(
                target,
                imageproc::rect::Rect::at(0, 0).of_size(width, height),
                color,
            );
        }
    }
}

struct TextMap {
    new_color: Rgba<u8>,
}
impl ColorMap for TextMap {
    fn index_of(&self, _color: &Self::Color) -> usize {
        // color.
        todo!()
    }

    fn map_color(&self, color: &mut Self::Color) {
        if color.0[3] > 0 {
            *color = self.new_color;
        }
    }

    type Color = Rgba<u8>;
}

/** Mutate the image provided to the dimensions */
pub fn resizer(im: &mut RgbaImage, w: u32, h: u32) {
    *im = image::imageops::resize(im, w, h, image::imageops::FilterType::Nearest);
}

#[cfg(test)]
mod blend_tests {
    use super::*;

    fn px(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        img.get_pixel(x, y).0
    }

    /// A translucent box over another shape tints it; it used to replace its
    /// pixels, punching a see-through hole (a name tag over a speech bubble).
    #[test]
    fn a_translucent_box_blends_over_what_is_drawn() {
        let mut img = RgbaImage::new(8, 8);
        let i = |v: i64| LuaResponse::Integer(v);
        direct_rect(
            &mut img,
            8,
            8,
            i(0),
            i(0),
            i(8),
            i(8),
            Vec4::new(1., 1., 1., 1.),
            None,
        );
        direct_rect(
            &mut img,
            8,
            8,
            i(2),
            i(2),
            i(4),
            i(4),
            Vec4::new(0., 0., 0., 0.6),
            Some(i(1)),
        );
        let inside = px(&img, 4, 4);
        assert_eq!(inside[3], 255, "still opaque: no hole");
        assert!(
            inside[0] > 80 && inside[0] < 120,
            "white tinted dark, got {:?}",
            inside
        );
        assert_eq!(px(&img, 0, 0), [255, 255, 255, 255], "outside untouched");
        // rounded: the box's own corner pixel is left alone
        assert_eq!(px(&img, 2, 2), [255, 255, 255, 255]);
        // one coverage per pixel: the middle of an edge matches the centre
        assert_eq!(px(&img, 4, 2), inside);
    }

    #[test]
    fn opaque_replaces_and_alpha_zero_still_erases() {
        let mut img = RgbaImage::new(4, 4);
        let i = |v: i64| LuaResponse::Integer(v);
        direct_rect(
            &mut img,
            4,
            4,
            i(0),
            i(0),
            i(4),
            i(4),
            Vec4::new(1., 0., 0., 1.),
            None,
        );
        direct_rect(
            &mut img,
            4,
            4,
            i(0),
            i(0),
            i(2),
            i(2),
            Vec4::new(0., 0., 1., 1.),
            None,
        );
        assert_eq!(px(&img, 0, 0), [0, 0, 255, 255]);
        direct_rect(
            &mut img,
            4,
            4,
            i(0),
            i(0),
            i(2),
            i(2),
            Vec4::new(0., 0., 0., 0.),
            None,
        );
        assert_eq!(px(&img, 1, 1), [0, 0, 0, 0]);
        assert_eq!(px(&img, 3, 3), [255, 0, 0, 255]);
        // off the edge is clipped, not a panic
        direct_rect(
            &mut img,
            4,
            4,
            i(-5),
            i(2),
            i(20),
            i(9),
            Vec4::new(0., 1., 0., 1.),
            Some(i(3)),
        );
    }
}

#[cfg(test)]
mod plain_tests {
    #[test]
    fn typographic_punctuation_is_spelled_plainly() {
        let plain = |t: &str| t.chars().flat_map(super::plain_glyphs).collect::<String>();
        assert_eq!(
            plain("a\u{2014}b\u{2026} \u{201C}hi\u{201D} it\u{2019}s"),
            "a-b... \"hi\" it's"
        );
        assert_eq!(plain("\u{2022}\u{00A0}x\u{200B}y \u{2192}"), "* xy >");
        assert_eq!(plain("plain ~ \u{00E9}"), "plain ~ \u{00E9}");
    }
}
