use std::collections::HashMap;

use crate::{
    asset::load_img_nopath,
    log::{LogType, Loggy},
    template::AssetTemplate,
    world::World,
};
use glam::{vec4, UVec2, UVec4, Vec4};
use image::{ImageBuffer, RgbaImage};
use imageproc::drawing::draw_filled_rect;
use itertools::Itertools;
use rustc_hash::{FxHashMap, FxHashSet};
#[cfg(feature = "headed")]
use wgpu::{Queue, Sampler, Texture, TextureView};

#[cfg(target_os = "windows")]
const SLASH: char = '\\';
#[cfg(not(target_os = "windows"))]
const SLASH: char = '/';

const MAX_WIDTH: u32 = 2048;
const MAX_HEIGHT: u32 = 2048;
/// Pixels of padding around every texture in the atlas, filled with copies of
/// its edge pixels. Minified samples are bilinear (`set_filter_mode`) with no
/// mipmaps, so a sample at a texture's edge blends in the next texel over; without
/// this that's a neighbouring texture, which shows as dotted lines along block
/// edges that thicken into the distance. One pixel covers the 2x2 footprint.
const GUTTER: u32 = 1;

/// The engine's fallback texture, occupying the first slot of the atlas.
///
/// A model built without a texture gets this instead of not being built, so
/// `mod("flat", {q={...}})` is a complete call and a texture can be attached later
/// through the entity's setter. An app is free to ship its own `default` image, which
/// simply lands in the dictionary under the same name and wins.
pub const DEFAULT_TEX: &str = "default";
const DEFAULT_TEX_SIZE: u32 = 16;

/// A neutral grey checker, opaque so it can't be mistaken for a hole — the 3D shader
/// discards fragments under 0.1 alpha, and an invisible fallback would be no better
/// than the missing model it replaces. Generated rather than shipped as a file: it has
/// to exist before any app loads, and it must not be something an app can delete.
/// Where the fallback sits in the atlas: the first slot, inside its gutter
/// (a test holds `reset` to this). What a tile wears when its name is no
/// texture, without the mesher needing the texture manager.
pub fn default_tex_uv() -> Vec4 {
    Vec4::new(
        GUTTER as f32 / MAX_WIDTH as f32,
        GUTTER as f32 / MAX_HEIGHT as f32,
        DEFAULT_TEX_SIZE as f32 / MAX_WIDTH as f32,
        DEFAULT_TEX_SIZE as f32 / MAX_HEIGHT as f32,
    )
}

fn default_tex_image() -> RgbaImage {
    let mut img = RgbaImage::new(DEFAULT_TEX_SIZE, DEFAULT_TEX_SIZE);
    let half = DEFAULT_TEX_SIZE / 2;
    for y in 0..DEFAULT_TEX_SIZE {
        for x in 0..DEFAULT_TEX_SIZE {
            let dark = ((x < half) as u8) ^ ((y < half) as u8) == 1;
            let v = if dark { 90 } else { 170 };
            img.put_pixel(x, y, image::Rgba([v, v, v, 255]));
        }
    }
    img
}

#[cfg(feature = "headed")]
pub struct TexTuple {
    pub view: TextureView,
    pub sampler: Sampler,
    pub texture: Texture,
}
#[cfg(feature = "headed")]
impl TexTuple {
    pub fn new(view: TextureView, sampler: Sampler, texture: Texture) -> TexTuple {
        TexTuple {
            view,
            sampler,
            texture,
        }
    }
}

pub struct TexManager {
    pub atlas: RgbaImage,
    /** Last position of a locatated section for a texture, x y, the last   */
    pub atlas_pos: UVec4,
    /// The overlays' shelves, packed up from the bottom of the atlas: x is
    /// the next free column, y the current shelf's floor, w its height.
    /// Kept apart from the app's (`atlas_pos`, packed down from the top) so
    /// an app's reload repacks its own textures and never moves an
    /// overlay's, whose meshes have their places baked in.
    pub overlay_pos: UVec4,
    /// Bundles whose textures go in the overlay region (`set_overlay`).
    pub overlays: FxHashSet<u8>,
    /** Current dimensions of the atlas image, likely stays the same in most cases */
    pub atlas_dim: UVec2,
    /** Our wonderful string to uv coordinate map, give us a texture name and we'll give you a position on the atlas of that texture! */
    pub dictionary: HashMap<String, Vec4>,
    pub animations: HashMap<String, Anim>,
    pub bundle_lookup: FxHashMap<u8, Vec<(String, glam::Vec4)>>,
    /// Where a texture loaded from an image file came from, so an overlay's
    /// edits can be written back (`save_to_source`). Only `load_tex` (a file on
    /// disk) records one: packed games load from buffers and have no file.
    /// Survives `reset`/`rebuild_atlas`, which re-pack the same textures.
    pub sources: HashMap<String, TexSource>,
}

/// A texture's place in the image file it was loaded from: the whole file, or
/// one tile of a sheet (`name.16.png` tiles are `name0`, `name1`, ...).
#[derive(Clone, Debug)]
pub struct TexSource {
    pub path: String,
    pub bundle: u8,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// The sheet's tile size when this is one tile of a sheet, else 0.
    pub tile: u32,
    pub kind: SourceKind,
}

/// What sort of file a texture is saved into.
#[derive(Clone, Debug)]
pub enum SourceKind {
    Png,
    /// The one image embedded in a glb the engine wrote itself (`glb()` or a
    /// saved NEW). Saving rewrites the glb around the same mesh.
    Glb,
    /// Made by the paint overlay's NEW and not written yet: the first save
    /// creates the png, refusing to overwrite a file that appeared meanwhile.
    NewPng,
    /// NEW on a mesh: the first save writes this mesh (with its new uvs) and
    /// the image together as a glb.
    NewGlb(Box<crate::gltf_io::MeshData>),
}

impl SourceKind {
    pub fn is_new(&self) -> bool {
        matches!(self, SourceKind::NewPng | SourceKind::NewGlb(_))
    }
}

pub struct Anim {
    pub frames: Vec<Vec4>,
    pub speed: u32,
    pub once: bool,
}

impl Anim {
    // pub fn empty() -> Anim {
    //     Anim {
    //         frames: vec![],
    //         speed: 16,
    //         once: false,
    //     }
    // }
}
impl Clone for Anim {
    fn clone(&self) -> Anim {
        Anim {
            frames: self.frames.clone(),
            speed: self.speed,
            once: self.once,
        }
    }
}

impl TexManager {
    pub fn new() -> TexManager {
        let mut t = TexManager {
            atlas: ImageBuffer::new(MAX_WIDTH, MAX_HEIGHT),
            atlas_pos: UVec4::new(0, 0, 0, 0),
            overlay_pos: UVec4::new(0, MAX_HEIGHT, 0, 0),
            overlays: FxHashSet::default(),
            atlas_dim: UVec2::new(MAX_WIDTH, MAX_HEIGHT),
            dictionary: HashMap::new(),
            animations: HashMap::default(),
            bundle_lookup: FxHashMap::default(),
            sources: HashMap::new(),
        };
        // Through reset so there is one place that installs the fallback.
        t.reset();
        t
    }
    pub fn reset(&mut self) {
        // Replace the buffer rather than allocating a second 2048x2048 image and
        // copying it over the first. `imageops::replace` walked 4.2M pixels to
        // achieve "all zeroes", which a fresh allocation already is — 121ms of a cold
        // start once `new` began going through here to install the fallback texture.
        self.atlas = ImageBuffer::new(MAX_WIDTH, MAX_HEIGHT);

        self.atlas_dim.x = MAX_WIDTH;
        self.atlas_dim.y = MAX_HEIGHT;
        self.atlas_pos.x = 0;
        self.atlas_pos.y = 0;
        self.atlas_pos.z = 0;
        self.atlas_pos.w = 0;
        self.overlay_pos = UVec4::new(0, self.atlas_dim.y, 0, 0);
        self.overlays.clear();
        self.dictionary.clear();

        // The fallback takes the first slot, before any app texture is packed, so it
        // survives an app load and every `rebuild_atlas` (which resets and re-sorts).
        // It is not registered per-bundle, so unloading an app cannot take it away.
        let pos = self.locate(default_tex_image());
        self.dictionary.insert(DEFAULT_TEX.to_string(), pos);
    }

    pub fn save_atlas(&mut self, loggy: &mut Loggy) {
        let dim = self.atlas.dimensions();
        match image::save_buffer_with_format(
            "atlas.png",
            &self.atlas,
            MAX_WIDTH,
            MAX_HEIGHT,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        ) {
            Ok(_) => loggy.log(
                LogType::Texture,
                &format!("saved atlas {}x{}", dim.0, dim.1),
            ),
            Err(err) => loggy.log(
                LogType::TextureError,
                &format!("failed to save atlas:{}", err),
            ),
        }
    }

    #[cfg(feature = "headed")]
    pub fn finalize(&self, device: &wgpu::Device, queue: &Queue) -> TexTuple {
        make_tex(device, queue, &self.atlas)
    }

    #[cfg(feature = "headed")]
    pub fn refinalize(&self, queue: &Queue, texture: &Texture) {
        // for (k, v) in self.dictionary.iter() {
        //     println!("tex>>{}>>{}", k, v);
        // }
        write_tex(queue, texture, &self.atlas);
    }

    /// Upload just one texture's slot (and its extruded gutter) instead of the
    /// whole atlas. False if the name isn't in the atlas.
    #[cfg(feature = "headed")]
    pub fn refinalize_tex(&self, queue: &Queue, texture: &Texture, name: &str) -> bool {
        let Some((x, y, w, h)) = self.slot(name) else {
            return false;
        };
        self.upload_rect(queue, texture, self.with_gutter([x, y, x + w, y + h]))
    }

    /// Upload one box of the atlas (x0, y0, x1, y1, ends exclusive). The rows
    /// are read where they lie in the atlas: nothing is copied out first.
    #[cfg(feature = "headed")]
    pub fn upload_rect(&self, queue: &Queue, texture: &Texture, [x0, y0, x1, y1]: [u32; 4]) -> bool {
        let (aw, ah) = self.atlas.dimensions();
        let (x1, y1) = (x1.min(aw), y1.min(ah));
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfoBase {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            self.atlas.as_raw(),
            wgpu::TexelCopyBufferLayout {
                offset: 4 * (y0 as u64 * aw as u64 + x0 as u64),
                bytes_per_row: Some(4 * aw),
                rows_per_image: Some(y1 - y0),
            },
            wgpu::Extent3d {
                width: x1 - x0,
                height: y1 - y0,
                depth_or_array_layers: 1,
            },
        );
        true
    }

    /// A texture's place in the atlas, in pixels: x, y, w, h.
    pub fn slot(&self, name: &str) -> Option<(u32, u32, u32, u32)> {
        let pos = self.get_tex_or_not(name)?;
        let (aw, ah) = (self.atlas_dim.x as f32, self.atlas_dim.y as f32);
        Some((
            (pos.x * aw).round() as u32,
            (pos.y * ah).round() as u32,
            (pos.z * aw).round() as u32,
            (pos.w * ah).round() as u32,
        ))
    }

    /// A box grown by the gutter, kept inside the atlas.
    fn with_gutter(&self, [x0, y0, x1, y1]: [u32; 4]) -> [u32; 4] {
        [
            x0.saturating_sub(GUTTER),
            y0.saturating_sub(GUTTER),
            (x1 + GUTTER).min(self.atlas_dim.x),
            (y1 + GUTTER).min(self.atlas_dim.y),
        ]
    }

    /// Write `part` into an existing texture at `px`, `py` of it, clipped to
    /// its slot. Returns the box of the atlas that changed (the gutter too, if
    /// the part reached the texture's edge), or None if there is no such
    /// texture or the part lies outside it.
    pub fn patch_texture(&mut self, name: &str, px: u32, py: u32, part: &RgbaImage) -> Option<[u32; 4]> {
        let (x, y, w, h) = self.slot(name)?;
        if px >= w || py >= h {
            return None;
        }
        let pw = part.width().min(w - px);
        let ph = part.height().min(h - py);
        if pw == 0 || ph == 0 {
            return None;
        }
        blit(&mut self.atlas, part, x + px, y + py, pw, ph);
        let rect = [x + px, y + py, x + px + pw, y + py + ph];
        if px == 0 || py == 0 || px + pw == w || py + ph == h {
            extrude(&mut self.atlas, x, y, w, h);
            return Some(self.with_gutter(rect));
        }
        Some(rect)
    }

    /**locate a position in the  master texture atlas, return a v4 of the tex coord x y offset and the scaleX scaleY to multiply the uv by to get the intended texture */
    /// Pack an image into the app's region of the atlas.
    pub fn locate(&mut self, source: RgbaImage) -> Vec4 {
        self.locate_in(source, false)
    }

    /// Pack an image on a shelf: the app's run down from the top, the
    /// overlays' (`low`) up from the bottom, and neither crosses the other.
    pub fn locate_in(&mut self, source: RgbaImage, low: bool) -> Vec4 {
        let w = source.width();
        let h = source.height();
        // the slot holds the texture and its gutter all round
        let sw = w + GUTTER * 2;
        let sh = h + GUTTER * 2;
        let adim = self.atlas_dim;
        assert!(
            sw <= adim.x && sh <= adim.y,
            "Texture atlas isnt big enough for this image :("
        );
        // the app's region ends where the overlays' highest shelf starts
        let ceiling = self.overlay_pos.y - self.overlay_pos.w;
        let floor = self.atlas_pos.y + self.atlas_pos.w;
        let cpos = if !low {
            let p = &mut self.atlas_pos;
            if p.x + sw > adim.x {
                p.y += p.w;
                p.x = 0;
                p.w = 0;
            }
            assert!(p.y + sh <= ceiling, "Texture atlas is full");
            let at = UVec2::new(p.x, p.y);
            p.x += sw;
            p.w = p.w.max(sh);
            at
        } else {
            let p = &mut self.overlay_pos;
            if p.x + sw > adim.x {
                p.y -= p.w;
                p.x = 0;
                p.w = 0;
            }
            assert!(p.y >= floor + sh, "Texture atlas is full");
            let at = UVec2::new(p.x, p.y - sh);
            p.x += sw;
            p.w = p.w.max(sh);
            at
        };
        let x = cpos.x + GUTTER;
        let y = cpos.y + GUTTER;
        stich(&mut self.atlas, source, x, y);
        extrude(&mut self.atlas, x, y, w, h);
        Vec4::new(
            x as f32 / adim.x as f32,
            y as f32 / adim.y as f32,
            w as f32 / adim.x as f32,
            h as f32 / adim.y as f32,
        )
    }

    /** Locates all tiles within a single provided image, indexing by provided tile dimension, 16x16 by default.
     * Each tile iterates starting at 0. An image named Example with 3 tiles will be accessed via Example0,Example1,Example2.
     * Returns the tile referenced at index 0 so accessing this texture named Example is still possible without calling Example0.
     * Each tile is packed on its own, so each gets its own gutter (see GUTTER). */
    fn tile_locate(
        &mut self,
        world: &mut World,
        bundle_id: u8,
        name: &String,
        img: &RgbaImage,
        mut tile_dim: u32,
        rename: Option<HashMap<u32, String>>,
    ) -> Vec4 {
        if tile_dim == 0 {
            tile_dim = 16;
        }
        let dw = img.width() / tile_dim;
        let dh = img.height() / tile_dim;

        let mut first_complete = false;
        let mut first = vec4(0., 0., 1., 1.);
        let can_rename = if rename.is_some() { true } else { false };
        for y in 0..dh {
            for x in 0..dw {
                let n = x + (y * dw);
                let tile =
                    image::imageops::crop_imm(img, x * tile_dim, y * tile_dim, tile_dim, tile_dim)
                        .to_image();
                let p = self.locate_in(tile, self.overlays.contains(&bundle_id));
                let key = format!("{}{}", name, n);
                // println!("🟠made texture {} at {}", key, p);
                // Key to our texture

                if !first_complete {
                    first = p.clone();
                    first_complete = true;
                }
                let index_key = world.index_texture(bundle_id, key.clone(), p);

                // log(format!(
                //     "made tile tex {} at {} {} {} {}",
                //     key, p.x, p.y, p.z, p.w
                // ));
                self.dictionary.insert(key, p);
                if can_rename {
                    match rename {
                        Some(ref r) => {
                            match r.get(&n) {
                                Some(name) => {
                                    self.dictionary.insert(name.clone(), p);
                                    if index_key > 0 {
                                        world.index_texture_alias(
                                            bundle_id,
                                            name.clone(),
                                            index_key,
                                        );
                                    }
                                }
                                _ => {}
                            };
                        }
                        _ => {}
                    }
                }
            }
        }
        first
        //dictionary.lock().insert(name, pos);
    }

    fn sort_image(
        &mut self,
        world: &mut World,
        name_like: &str,
        img: RgbaImage,
        bundle_id: u8,
        template: Option<&AssetTemplate>,
        from_unpack: bool,
        loggy: &mut Loggy,
    ) {
        let (name, mut is_tile) = get_name(name_like, from_unpack);
        let mut rename = None;
        let mut tile_dim = if is_tile > 0 { is_tile } else { 16u32 };
        match template {
            Some(t) => {
                if t.tiles.len() > 0 || t.size > 0 {
                    is_tile = 16;
                }
                rename = Some(t.tiles.clone());
                tile_dim = t.size;
            }
            _ => {}
        }
        let pos = if is_tile > 0 {
            self.tile_locate(world, bundle_id, &name, &img, tile_dim, rename)
        } else {
            self.locate_in(img, self.overlays.contains(&bundle_id))
        };
        // TODO
        match self.bundle_lookup.get_mut(&bundle_id) {
            Some(b) => {
                b.push((name.clone(), pos));
            }
            None => {
                let b = vec![(name.clone(), pos)];
                self.bundle_lookup.insert(bundle_id, b);
            }
        }

        loggy.log(
            LogType::Texture,
            &format!("sort_image name {} pos {} tile_size {}", name, pos, is_tile),
        );
        self.dictionary.insert(name.clone(), pos);
        world.index_texture(bundle_id, name, pos);
    }

    /** Load image from a buffer, likely from a game bin, zip or game image zip */
    pub fn load_tex_from_buffer(
        &mut self,
        world: &mut World,
        name_like: &str,
        buffer: &Vec<u8>,
        bundle_id: u8,
        template: Option<&AssetTemplate>,
        loggy: &mut Loggy,
    ) {
        // println!("🟢load_tex_from_buffer{} is {}", str, buffer.len());
        match image::load_from_memory(buffer.as_slice()) {
            Ok(img) => self.sort_image(
                world,
                name_like,
                img.into_rgba8(),
                bundle_id,
                template,
                true,
                loggy,
            ),
            Err(err) => {
                loggy.log(
                    LogType::TextureError,
                    &format!("failed to load texture {}", err),
                );
            }
        }
    }

    /** Load image directly from file system and apply to atlas */
    pub fn load_tex(
        &mut self,
        world: &mut World,
        name_like: &str,
        bundle_id: u8,
        template: Option<&AssetTemplate>,
        loggy: &mut Loggy,
    ) {
        loggy.log(LogType::Texture, &format!("apply texture {}", name_like));

        match load_img_nopath(name_like, loggy) {
            Ok(img) => {
                let img = img.into_rgba8();
                self.record_sources(name_like, &img, bundle_id, template);
                self.sort_image(world, name_like, img, bundle_id, template, false, loggy)
            }
            Err(err) => {
                loggy.log(
                    LogType::TextureError,
                    &format!("failed to load texture {}", err),
                );
            }
        }
    }

    /** Loads images from a gltf into dictionary and returns array of uv rects for each resource */
    pub fn load_tex_from_data(
        &mut self,
        short_name: String,
        _path: String,
        images: &Vec<gltf::image::Data>,
        loggy: &mut Loggy,
    ) -> Vec<Vec4> {
        images
            .iter()
            .map(|imm| {
                // println!("w {} h{}", imm.width, imm.height);
                let im = imm.pixels.as_slice().to_owned();

                let pos = match image::RgbaImage::from_raw(imm.width, imm.height, im) {
                    Some(o) => self.locate(o),
                    None => {
                        loggy.log(LogType::TextureError, &"Failed to load texture from mesh");
                        vec4(0., 0., 1., 1.)
                    }
                };

                self.dictionary.insert(short_name.clone(), pos);
                pos
            })
            .collect::<Vec<Vec4>>()
    }

    pub fn overwrite_texture(
        &mut self,
        name: &str,
        source: RgbaImage,
        world: &mut World,
        bundle_id: u8,
        loggy: &mut Loggy,
    ) {
        match self.get_tex_or_not(name) {
            Some(pos) => {
                // overlay(master_img, &source, x as i64, y as i64);
                let x = (pos.x * self.atlas_dim.x as f32).round() as u32;
                let y = (pos.y * self.atlas_dim.y as f32).round() as u32;
                let w = (pos.z * self.atlas_dim.x as f32).round() as u32;
                let h = (pos.w * self.atlas_dim.y as f32).round() as u32;
                // only within its slot: a bigger image would paint over neighbours
                blit(&mut self.atlas, &source, x, y, w, h);
                extrude(&mut self.atlas, x, y, w, h);
                // image::imageops::overlay(master_img, &source, x as i64, y as i64);
            }
            None => {
                // println!("brand new texture {}", name);
                self.sort_image(world, name, source, bundle_id, None, true, loggy)
                // self.load_tex_from_buffer(world, name, &source.to_vec(), bundle_id, None, loggy)
            }
        }
    }

    /** return texture uv coordinates from a given texture name */
    pub fn get_tex(&self, str: &str) -> Vec4 {
        match self.dictionary.get(str) {
            Some(v) => v.clone(),
            None => Vec4::new(0., 0., 1., 1.),
        }
    }
    pub fn get_tex_or_not(&self, str: &str) -> Option<Vec4> {
        match self.dictionary.get(str) {
            Some(v) => Some(v.clone()),
            None => None,
        }
    }

    /** return the actual image buffer data from a given texture name */
    pub fn get_img(&self, str: &String) -> (u32, u32, RgbaImage) {
        let im = match self.dictionary.get(str) {
            Some(v) => image::imageops::crop_imm(
                &self.atlas,
                (v.x * self.atlas_dim.x as f32) as u32,
                (v.y * self.atlas_dim.y as f32) as u32,
                (v.z * self.atlas_dim.x as f32) as u32,
                (v.w * self.atlas_dim.y as f32) as u32,
            )
            .to_image(),
            None => self.atlas.clone(),
        };

        (im.width(), im.height(), im)
    }

    fn get_img_from_pos(&self, pos: &Vec4) -> RgbaImage {
        image::imageops::crop_imm(
            &self.atlas,
            (pos.x * self.atlas_dim.x as f32) as u32,
            (pos.y * self.atlas_dim.y as f32) as u32,
            (pos.z * self.atlas_dim.x as f32) as u32,
            (pos.w * self.atlas_dim.y as f32) as u32,
        )
        .to_image()
    }

    pub fn _list_keys(&self) -> String {
        self.dictionary
            .keys()
            .map(|k| k.clone())
            .collect::<Vec<String>>()
            .join(",")
    }

    pub fn set_anims(
        &mut self,
        name: &String,
        frames: Vec<Vec4>,
        animation_speed: u32,
        once: bool,
    ) {
        println!("set anims {} {:?}", name, frames);
        self.animations.insert(
            name.clone(),
            Anim {
                frames,
                speed: animation_speed,
                once,
            },
        );
    }
    pub fn remove_bundle_content(&mut self, bundle_id: u8) {
        self.bundle_lookup.remove(&bundle_id);
        self.sources.retain(|_, s| s.bundle != bundle_id);
    }

    /// Bundle `id` is an overlay: its textures pack in the overlay region,
    /// which an app's `rebuild_atlas` leaves where it is.
    pub fn set_overlay(&mut self, id: u8) {
        self.overlays.insert(id);
    }

    /// An overlay closed: its names go, and once no overlay is left the
    /// region is empty again. While others are open its slots stay taken,
    /// since packing the rest down would move theirs.
    pub fn drop_overlay(&mut self, id: u8) {
        if let Some(names) = self.bundle_lookup.remove(&id) {
            for (name, _) in names {
                self.dictionary.remove(&name);
            }
        }
        self.sources.retain(|_, s| s.bundle != id);
        self.overlays.remove(&id);
        if self.overlays.is_empty() {
            self.overlay_pos = UVec4::new(0, self.atlas_dim.y, 0, 0);
        }
    }

    /// Note which file (and which part of it) each texture `sort_image` is
    /// about to make from `path` comes from. Mirrors its naming: the whole
    /// image under its stem, or a sheet's tiles as `stem0`, `stem1`, ... plus
    /// any template renames.
    fn record_sources(
        &mut self,
        path: &str,
        img: &RgbaImage,
        bundle: u8,
        template: Option<&AssetTemplate>,
    ) {
        let (name, mut is_tile) = get_name(path, false);
        let mut tile_dim = if is_tile > 0 { is_tile } else { 16u32 };
        let mut rename = None;
        if let Some(t) = template {
            if t.tiles.len() > 0 || t.size > 0 {
                is_tile = 16;
            }
            rename = Some(&t.tiles);
            tile_dim = t.size;
        }
        let d = if tile_dim == 0 { 16 } else { tile_dim };
        let at = |x, y, w, h| TexSource {
            path: path.to_string(),
            bundle,
            x,
            y,
            w,
            h,
            tile: if is_tile == 0 { 0 } else { d },
            kind: SourceKind::Png,
        };
        if is_tile == 0 {
            self.sources
                .insert(name, at(0, 0, img.width(), img.height()));
            return;
        }
        let dw = img.width() / d;
        for y in 0..img.height() / d {
            for x in 0..dw {
                let n = x + y * dw;
                let src = at(x * d, y * d, d, d);
                if let Some(alias) = rename.and_then(|r| r.get(&n)) {
                    self.sources.insert(alias.clone(), src.clone());
                }
                self.sources.insert(format!("{}{}", name, n), src);
            }
        }
    }

    /// The glb's embedded image as a saveable texture, when the glb is one the
    /// engine wrote (a single mesh and image, so rewriting it loses nothing).
    pub fn record_glb_source(&mut self, name: &str, path: &str, bundle: u8, w: u32, h: u32) {
        self.sources.insert(
            name.to_string(),
            TexSource {
                path: path.to_string(),
                bundle,
                x: 0,
                y: 0,
                w,
                h,
                tile: 0,
                kind: SourceKind::Glb,
            },
        );
    }

    /// A texture the paint overlay just made, to be written to `path` (not
    /// there yet) on the first save.
    pub fn record_new_source(
        &mut self,
        name: &str,
        path: &str,
        bundle: u8,
        w: u32,
        h: u32,
        kind: SourceKind,
    ) {
        self.sources.insert(
            name.to_string(),
            TexSource {
                path: path.to_string(),
                bundle,
                x: 0,
                y: 0,
                w,
                h,
                tile: 0,
                kind,
            },
        );
    }

    /// The file a texture can be saved back to, if it was loaded from one by
    /// `bundle` and the file sits inside `dir` (the app's own folder).
    pub fn saveable_source(&self, name: &str, bundle: u8, dir: &str) -> Result<&TexSource, String> {
        let src = self
            .sources
            .get(name)
            .ok_or_else(|| "made by code".to_string())?;
        if src.bundle != bundle {
            return Err("not loaded by this app".into());
        }
        let root = std::fs::canonicalize(dir).map_err(|e| format!("{}: {}", dir, e))?;
        let path = std::path::Path::new(&src.path);
        let file = if src.kind.is_new() {
            if path.exists() {
                return Err(format!("{} appeared since", src.path));
            }
            // the folder may not exist yet either; the name was checked when made
            let parent = path.parent().unwrap_or(std::path::Path::new(dir));
            let mut up = parent;
            while !up.exists() {
                up = up.parent().unwrap_or(std::path::Path::new(dir));
            }
            std::fs::canonicalize(up).map_err(|e| format!("{}: {}", src.path, e))?
        } else {
            std::fs::canonicalize(path).map_err(|e| format!("{}: {}", src.path, e))?
        };
        if !file.starts_with(&root) {
            return Err("file is outside the app's folder".into());
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let want = match src.kind {
            SourceKind::Png | SourceKind::NewPng => "png",
            SourceKind::Glb | SourceKind::NewGlb(_) => "glb",
        };
        if ext != want {
            return Err(format!("not a {}", want));
        }
        Ok(src)
    }

    /// Write a texture's current pixels back into the image file it came from,
    /// leaving the rest of the file (other tiles of a sheet) untouched, or into
    /// the new file NEW planned for it. The file is replaced via a temp file and
    /// rename, so a failed write can't leave it half written. Returns the path
    /// written.
    pub fn save_to_source(&mut self, name: &str, bundle: u8, dir: &str) -> Result<String, String> {
        let src = self.saveable_source(name, bundle, dir)?.clone();
        // checked first: get_img hands back the whole atlas for an unknown name
        if self.get_tex_or_not(name).is_none() {
            return Err("no such texture".into());
        }
        let (w, h, pixels) = self.get_img(&name.to_string());
        if (w, h) != (src.w, src.h) {
            return Err(format!(
                "size changed ({}x{}, file has {}x{})",
                w, h, src.w, src.h
            ));
        }
        let path = std::path::Path::new(&src.path);
        let bytes = match &src.kind {
            SourceKind::Png | SourceKind::NewPng => {
                let mut file = match src.kind {
                    SourceKind::NewPng => RgbaImage::new(w, h),
                    _ => image::open(&src.path)
                        .map_err(|e| format!("{}: {}", src.path, e))?
                        .into_rgba8(),
                };
                if src.x + w > file.width() || src.y + h > file.height() {
                    return Err("the file changed size since it was loaded".into());
                }
                image::imageops::replace(&mut file, &pixels, src.x as i64, src.y as i64);
                let mut png = vec![];
                image::DynamicImage::ImageRgba8(file)
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|e| format!("{}: {}", src.path, e))?;
                png
            }
            SourceKind::Glb => {
                let old = std::fs::read(path).map_err(|e| format!("{}: {}", src.path, e))?;
                let mesh = crate::gltf_io::read(&old)?;
                crate::gltf_io::to_glb(&mesh, Some(&pixels))?
            }
            SourceKind::NewGlb(mesh) => crate::gltf_io::to_glb(mesh, Some(&pixels))?,
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {}", parent.display(), e))?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".saving");
        let tmp = std::path::PathBuf::from(tmp);
        std::fs::write(&tmp, &bytes).map_err(|e| format!("{}: {}", tmp.display(), e))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {}", src.path, e)
        })?;
        // written once, it's an ordinary file from now on
        if let Some(s) = self.sources.get_mut(name) {
            s.kind = match s.kind {
                SourceKind::NewPng => SourceKind::Png,
                SourceKind::NewGlb(_) => SourceKind::Glb,
                _ => return Ok(src.path),
            };
        }
        Ok(src.path)
    }

    /// Repack the apps' textures after one was dropped. The overlay region
    /// is left as it is, pixels and names, so an overlay's models still
    /// point at their textures through an app's reload.
    pub fn rebuild_atlas(&mut self, world: &mut World, loggy: &mut Loggy) {
        let overlays = self.overlays.clone();
        let mut kept_lookup = FxHashMap::default();
        let mut kept_names = HashMap::new();
        let mut images = vec![];
        for (id, v) in self.bundle_lookup.drain().collect_vec() {
            if overlays.contains(&id) {
                for (name, _) in &v {
                    if let Some(pos) = self.dictionary.get(name) {
                        kept_names.insert(name.clone(), *pos);
                    }
                }
                kept_lookup.insert(id, v);
            } else {
                let vv = v
                    .iter()
                    .map(|(s, pos)| (s.clone(), self.get_img_from_pos(pos)))
                    .collect_vec();
                images.push((id, vv));
            }
        }
        // clear the app region only, then pack the apps' textures again
        let top = (self.overlay_pos.y - self.overlay_pos.w).min(self.atlas_dim.y);
        let end = (top * self.atlas_dim.x * 4) as usize;
        let raw: &mut [u8] = &mut self.atlas;
        raw[..end].fill(0);
        self.atlas_pos = UVec4::new(0, 0, 0, 0);
        self.dictionary = kept_names;
        self.bundle_lookup = kept_lookup;
        let pos = self.locate(default_tex_image());
        self.dictionary.insert(DEFAULT_TEX.to_string(), pos);
        for (bundle_id, v) in images {
            for (name, img) in v {
                self.sort_image(world, &name, img, bundle_id, None, true, loggy);
            }
        }
    }
}

#[allow(dead_code)]
pub fn save_audio_buffer(buffer: &Vec<u8>, loggy: &mut Loggy) {
    // println!("🟣buffer {} {}", buffer.len(), 512);
    let w = buffer.len() as u32;
    let h = 512;
    let img: RgbaImage = ImageBuffer::new(w, h);

    let yellow = image::Rgba::from([255, 255, 0, 255]);
    let black = image::Rgba::from([0, 0, 0, 255]);
    let rect = imageproc::rect::Rect::at(0, 0).of_size(w, h);
    let mut new_img = draw_filled_rect(&img, rect, yellow);
    for (i, c) in buffer.iter().enumerate() {
        new_img.put_pixel(i as u32, *c as u32, black);
    }

    match image::save_buffer_with_format(
        "sound.png",
        &new_img,
        w,
        h,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    ) {
        Err(err) => {
            loggy.log(
                LogType::TextureError,
                &format!("unable to save image: {}", err),
            );
        }
        _ => {}
    }
}

#[cfg(feature = "headed")]
pub fn render_sampler(
    device: &wgpu::Device,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> (TextureView, Sampler, Texture) {
    let img: RgbaImage = ImageBuffer::new(size.0, size.1);
    make_render_tex(device, &img, format)
}

fn get_name(str: &str, from_unpack: bool) -> (String, u32) {
    if from_unpack {
        //TODO we can assume hopefully that no file extension was provided in an unpack call of this func, this should be fixed but it's complicated
        let bits = str.split(".").collect::<Vec<_>>();
        match bits.get(0) {
            Some(o) => {
                if bits.len() > 1 {
                    let b = bits.get(bits.len() - 1).unwrap();
                    return (o.to_string(), check_tile_size(b));
                }
                (o.to_string(), 0)
            }
            None => (str.to_string(), 0),
        }
    } else {
        let smol = str.split(SLASH).collect::<Vec<_>>();
        let actual = smol.last().unwrap();
        let bits = actual.split(".").collect::<Vec<_>>();
        match bits.get(0) {
            Some(o) => {
                // println!("compare {} for {} ", bits.len(), actual);
                if bits.len() > 2 {
                    let b = bits.get(1).unwrap();
                    // println!("compare {} for {} ", bits.len(), actual);
                    return (o.to_string(), check_tile_size(b));
                }
                (o.to_string(), 0)
            }
            None => (str.to_string(), 0),
        }
    }
}

fn check_tile_size(str: &str) -> u32 {
    match if str.starts_with("tile") {
        // cuts string to just the number
        str[4..].parse::<u32>()
    } else {
        str.parse::<u32>()
    } {
        Ok(o) => o,
        _ => 16,
    }
}
/// Fill the GUTTER around the w x h texture at (x, y) with copies of its edge
/// pixels, corners included.
fn extrude(atlas: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32) {
    if w == 0 || h == 0 {
        return;
    }
    let (aw, ah) = atlas.dimensions();
    let (x, y, w, h) = (x as i64, y as i64, w as i64, h as i64);
    let g = GUTTER as i64;
    let mut ring = |gx: i64, gy: i64| {
        if gx < 0 || gy < 0 || gx >= aw as i64 || gy >= ah as i64 {
            return;
        }
        let sx = gx.clamp(x, x + w - 1) as u32;
        let sy = gy.clamp(y, y + h - 1) as u32;
        let p = *atlas.get_pixel(sx, sy);
        atlas.put_pixel(gx as u32, gy as u32, p);
    };
    // only the ring is walked, not the texture inside it
    for gy in (y - g)..(y + h + g) {
        if gy < y || gy >= y + h {
            for gx in (x - g)..(x + w + g) {
                ring(gx, gy);
            }
        } else {
            for d in 1..=g {
                ring(x - d, gy);
                ring(x + w - 1 + d, gy);
            }
        }
    }
}

/// Copy the top left `w` x `h` of `src` (or as much of that as it has) into
/// `dst` at `dx`, `dy`, a row at a time, clipped to `dst`.
fn blit(dst: &mut RgbaImage, src: &RgbaImage, dx: u32, dy: u32, w: u32, h: u32) {
    let (dw, dh) = dst.dimensions();
    if dx >= dw || dy >= dh {
        return;
    }
    let w = w.min(src.width()).min(dw - dx) as usize;
    let h = h.min(src.height()).min(dh - dy);
    let (sw, dw) = (src.width() as usize, dw as usize);
    let (from, to) = (src.as_raw(), &mut **dst);
    for row in 0..h as usize {
        let s = 4 * row * sw;
        let d = 4 * ((dy as usize + row) * dw + dx as usize);
        to[d..d + 4 * w].copy_from_slice(&from[s..s + 4 * w]);
    }
}

/// Texture images kept beside a Lua VM that can't ask the main thread for
/// them: the web worker, where `tex('name')` can't wait on a reply. Main sends
/// every texture once before the scripts run (`HostToVm::Textures`), and the
/// VM's own `tex` writes are applied here as they are sent, the same way
/// `TexManager` applies them, so a read after a write is right. Off (and
/// empty) everywhere else.
#[derive(Default)]
pub struct Mirror {
    on: std::sync::atomic::AtomicBool,
    images: std::sync::Mutex<HashMap<String, RgbaImage>>,
}

impl Mirror {
    /// Reads are answered from here from now on.
    pub fn enable(&self) {
        self.on.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn on(&self) -> bool {
        self.on.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// A texture as main holds it. False if the bytes aren't `w` x `h` RGBA.
    pub fn load(&self, name: &str, w: u32, h: u32, px: Vec<u8>) -> bool {
        match RgbaImage::from_raw(w, h, px) {
            Some(im) => {
                self.images.lock().unwrap().insert(name.to_string(), im);
                true
            }
            None => false,
        }
    }
    pub fn get(&self, name: &str) -> Option<RgbaImage> {
        self.images.lock().unwrap().get(name).cloned()
    }
    /// A whole image sent as `name`: new, or over the one there, which keeps
    /// its size as its atlas slot does (`TexManager::overwrite_texture`).
    pub fn set(&self, name: &str, image: &RgbaImage) {
        let mut images = self.images.lock().unwrap();
        match images.get_mut(name) {
            Some(old) => {
                let (w, h) = old.dimensions();
                blit(old, image, 0, 0, w, h);
            }
            None => {
                images.insert(name.to_string(), image.clone());
            }
        }
    }
    /// A box of `name` (`TexManager::patch_texture`).
    pub fn patch(&self, name: &str, x: u32, y: u32, part: &RgbaImage) {
        if let Some(old) = self.images.lock().unwrap().get_mut(name) {
            blit(old, part, x, y, part.width(), part.height());
        }
    }
}

/** Apply an image on to a main image such as the atlas */
pub fn stich(master_img: &mut RgbaImage, source: RgbaImage, x: u32, y: u32) {
    image::imageops::overlay(master_img, &source, x as i64, y as i64);
}

#[cfg(feature = "headed")]
pub fn write_tex(queue: &Queue, texture: &Texture, img: &RgbaImage) {
    let dimensions = img.dimensions();

    let texture_size = wgpu::Extent3d {
        width: dimensions.0,
        height: dimensions.1,
        depth_or_array_layers: 1,
    };

    queue.write_texture(
        // Tells wgpu where to copy the pixel data
        wgpu::TexelCopyTextureInfoBase {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        // wgpu::ImageCopyTexture {
        //     texture: texture,
        //     mip_level: 0,
        //     origin: wgpu::Origin3d::ZERO,
        //     aspect: wgpu::TextureAspect::All,
        // },
        // The actual pixel data
        img,
        // The layout of the texture
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * dimensions.0),
            rows_per_image: Some(dimensions.1),
        },
        // wgpu::ImageDataLayout {
        //     offset: 0,
        //     bytes_per_row: Some(4 * dimensions.0),
        //     rows_per_image: Some(dimensions.1),
        // },
        texture_size,
    );
}

#[cfg(feature = "headed")]
pub fn make_tex(device: &wgpu::Device, queue: &Queue, img: &RgbaImage) -> TexTuple {
    // lg!("make master texture");
    let rgba = img; //img.as_rgba8().unwrap();
    let dimensions = img.dimensions();
    let texture_size = wgpu::Extent3d {
        width: dimensions.0,
        height: dimensions.1,
        depth_or_array_layers: 1,
    };

    let tex = device.create_texture(&wgpu::TextureDescriptor {
        // All textures are stored as 3D, we represent our 2D texture
        // by setting depth to 1.
        size: texture_size,
        mip_level_count: 1, // We'll talk about this a little later
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Most images are stored using sRGB so we need to reflect that here.
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        // TEXTURE_BINDING tells wgpu that we want to use this texture in shaders
        // COPY_DST means that we want to copy data to this texture
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        label: Some("diffuse_texture"),
        view_formats: &[],
    });

    queue.write_texture(
        // Tells wgpu where to copy the pixel data
        wgpu::TexelCopyTextureInfoBase {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        // The actual pixel data
        rgba,
        // The layout of the texture
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * dimensions.0),
            rows_per_image: Some(dimensions.1),
        },
        texture_size,
    );
    let diffuse_texture_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let diffuse_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    TexTuple {
        view: diffuse_texture_view,
        sampler: diffuse_sampler,
        texture: tex,
    }
}

#[cfg(feature = "headed")]
pub fn make_render_tex(
    device: &wgpu::Device,
    img: &RgbaImage,
    format: wgpu::TextureFormat,
) -> (TextureView, Sampler, Texture) {
    let dimensions = img.dimensions();
    let texture_size = wgpu::Extent3d {
        width: dimensions.0,
        height: dimensions.1,
        depth_or_array_layers: 1,
    };

    let tex = device.create_texture(&wgpu::TextureDescriptor {
        // All textures are stored as 3D, we represent our 2D texture
        // by setting depth to 1.
        size: texture_size,
        mip_level_count: 1, // We'll talk about this a little later
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Most images are stored using sRGB so we need to reflect that here.
        format,
        // TEXTURE_BINDING tells wgpu that we want to use this texture in shaders
        // COPY_DST means that we want to copy data to this texture
        // COPY_SRC so a test grab (src/snap.rs) can read the frame back.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC,
        label: Some("post_texture"),
        view_formats: &[],
    });

    let diffuse_texture_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let diffuse_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    (diffuse_texture_view, diffuse_sampler, tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("p64-save-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("assets")).unwrap();
        d
    }

    /// A tile's edits land in its own square of the sheet; nothing else in the
    /// file changes.
    #[test]
    fn saving_a_tile_writes_only_its_square_of_the_sheet() {
        let dir = scratch_dir("tile");
        let path = dir.join("assets").join("sheet.16.png");
        let sheet = RgbaImage::from_pixel(32, 16, image::Rgba([10, 20, 30, 255]));
        sheet.save(&path).unwrap();
        let path = path.to_str().unwrap().to_string();

        let mut tm = TexManager::new();
        tm.record_sources(&path, &sheet, 3, None);
        let src = tm.sources.get("sheet1").unwrap();
        assert_eq!((src.x, src.y, src.w, src.h), (16, 0, 16, 16));

        // stand in for the atlas slot sort_image would have made
        let pos = tm.locate(RgbaImage::from_pixel(16, 16, image::Rgba([200, 0, 0, 255])));
        tm.dictionary.insert("sheet1".into(), pos);

        let dir_s = dir.to_str().unwrap();
        tm.save_to_source("sheet1", 3, dir_s).unwrap();
        let out = image::open(&path).unwrap().into_rgba8();
        assert_eq!(out.get_pixel(20, 5).0, [200, 0, 0, 255], "tile 1 written");
        assert_eq!(out.get_pixel(5, 5).0, [10, 20, 30, 255], "tile 0 untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only the edited app's own files: not another app's, not a file outside
    /// its folder, and not a texture its code drew.
    #[test]
    fn only_the_edited_apps_own_image_files_are_saveable() {
        let dir = scratch_dir("guard");
        let other = scratch_dir("guard-other");
        let inside = dir.join("assets").join("wall.png");
        let outside = other.join("assets").join("wall.png");
        let img = RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        img.save(&inside).unwrap();
        img.save(&outside).unwrap();
        let dir_s = dir.to_str().unwrap();

        let mut tm = TexManager::new();
        tm.record_sources(inside.to_str().unwrap(), &img, 1, None);
        assert!(tm.saveable_source("wall", 1, dir_s).is_ok());
        assert!(
            tm.saveable_source("wall", 2, dir_s).is_err(),
            "another app's texture"
        );
        assert!(
            tm.saveable_source("codey", 1, dir_s).is_err(),
            "made by code"
        );

        tm.record_sources(outside.to_str().unwrap(), &img, 1, None);
        assert!(
            tm.saveable_source("wall", 1, dir_s).is_err(),
            "outside the app's folder"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// NEW's png is created on the first save and is an ordinary file after;
    /// a file that turned up under its name meanwhile is never overwritten.
    #[test]
    fn a_new_image_is_created_once_and_never_over_a_stranger() {
        let dir = scratch_dir("new");
        let dir_s = dir.to_str().unwrap();
        let path = dir.join("assets").join("fresh.png");
        let mut tm = TexManager::new();
        let pos = tm.locate(RgbaImage::from_pixel(8, 8, image::Rgba([9, 8, 7, 255])));
        tm.dictionary.insert("fresh".into(), pos);
        tm.record_new_source("fresh", path.to_str().unwrap(), 1, 8, 8, SourceKind::NewPng);

        tm.save_to_source("fresh", 1, dir_s).unwrap();
        assert_eq!(
            image::open(&path).unwrap().into_rgba8().get_pixel(3, 3).0,
            [9, 8, 7, 255]
        );
        assert!(matches!(tm.sources["fresh"].kind, SourceKind::Png));
        tm.save_to_source("fresh", 1, dir_s)
            .expect("then saves like any png");

        let other = dir.join("assets").join("taken.png");
        tm.record_new_source(
            "taken",
            other.to_str().unwrap(),
            1,
            8,
            8,
            SourceKind::NewPng,
        );
        std::fs::write(&other, b"someone else's").unwrap();
        assert!(tm.saveable_source("taken", 1, dir_s).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// NEW on a mesh writes a glb holding the mesh and the image; later saves
    /// keep the mesh and swap the image.
    #[test]
    fn a_new_mesh_image_saves_as_a_glb_that_keeps_its_mesh() {
        let dir = scratch_dir("glb");
        let dir_s = dir.to_str().unwrap();
        let path = dir.join("assets").join("crate.glb");
        let mesh = crate::gltf_io::MeshData {
            pos: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.]],
            norm: vec![[0., 0., 1.]; 3],
            uv: vec![[0., 0.], [1., 0.], [1., 1.]],
            ind: vec![0, 1, 2],
            tex: vec![],
        };
        let mut tm = TexManager::new();
        let pos = tm.locate(RgbaImage::from_pixel(4, 4, image::Rgba([50, 60, 70, 255])));
        tm.dictionary.insert("crate".into(), pos);
        let kind = SourceKind::NewGlb(Box::new(mesh.clone()));
        tm.record_new_source("crate", path.to_str().unwrap(), 1, 4, 4, kind);
        tm.save_to_source("crate", 1, dir_s).unwrap();
        assert_eq!(
            crate::gltf_io::read(&std::fs::read(&path).unwrap())
                .unwrap()
                .uv,
            mesh.uv
        );

        let pos = tm.locate(RgbaImage::from_pixel(4, 4, image::Rgba([1, 1, 1, 255])));
        tm.dictionary.insert("crate".into(), pos);
        tm.save_to_source("crate", 1, dir_s).unwrap();
        let again = crate::gltf_io::read(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(again.pos, mesh.pos);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The fallback has to be present before any app loads and has to occupy the first
    /// slot, so app textures pack after it and can never displace it. `rebuild_atlas`
    /// goes through `reset`, so covering `reset` covers the repack too.
    #[test]
    fn the_fallback_texture_owns_the_first_atlas_slot() {
        let mut tm = TexManager::new();
        let pos = *tm
            .dictionary
            .get(DEFAULT_TEX)
            .expect("fallback must exist on a fresh manager");
        // the first slot, inside its gutter
        assert_eq!(
            (pos.x, pos.y),
            (
                GUTTER as f32 / MAX_WIDTH as f32,
                GUTTER as f32 / MAX_HEIGHT as f32
            ),
            "must be the first slot"
        );
        assert_eq!(pos, default_tex_uv(), "tiles find it by this");
        assert_eq!(pos.z, DEFAULT_TEX_SIZE as f32 / MAX_WIDTH as f32);
        assert_eq!(pos.w, DEFAULT_TEX_SIZE as f32 / MAX_HEIGHT as f32);

        // An app load resets the atlas; the fallback is not a bundle's asset and must
        // come back rather than vanish with it.
        tm.dictionary
            .insert("game_art".to_string(), vec4(0.5, 0.5, 0.1, 0.1));
        tm.reset();
        assert!(tm.dictionary.contains_key(DEFAULT_TEX), "survives a reset");
        assert!(!tm.dictionary.contains_key("game_art"), "app art does not");

        // Opaque: the 3D shader discards under 0.1 alpha, so a transparent fallback
        // would be as invisible as the missing model it stands in for.
        let img = default_tex_image();
        for p in img.pixels() {
            assert_eq!(p.0[3], 255, "every pixel opaque");
        }
    }

    fn px(tm: &TexManager, pos: Vec4, dx: i64, dy: i64) -> [u8; 4] {
        let x = (pos.x * MAX_WIDTH as f32).round() as i64 + dx;
        let y = (pos.y * MAX_HEIGHT as f32).round() as i64 + dy;
        tm.atlas.get_pixel(x as u32, y as u32).0
    }

    /// A sample at a texture's edge may blend the texel beyond it (bilinear
    /// minification): that texel must be a copy of the edge, never a neighbour.
    #[test]
    fn every_texture_is_ringed_by_copies_of_its_own_edge() {
        let mut tm = TexManager::new();
        let red = RgbaImage::from_pixel(4, 3, image::Rgba([255, 0, 0, 255]));
        let mut blue = RgbaImage::from_pixel(4, 3, image::Rgba([0, 0, 255, 255]));
        blue.put_pixel(0, 0, image::Rgba([0, 255, 0, 255]));
        let a = tm.locate(red);
        let b = tm.locate(blue);
        let (w, h) = (4i64, 3i64);
        for (pos, edge) in [(a, [255, 0, 0, 255]), (b, [0, 0, 255, 255])] {
            assert_eq!(px(&tm, pos, w, 1), edge, "right gutter");
            assert_eq!(px(&tm, pos, 1, h), edge, "bottom gutter");
            assert_eq!(px(&tm, pos, w, h), edge, "corner");
        }
        assert_eq!(px(&tm, a, -1, 1), [255, 0, 0, 255], "left gutter");
        // b's top-left corner pixel is green: its gutter copies that, not red
        assert_eq!(px(&tm, b, -1, 0), [0, 255, 0, 255]);
        assert_eq!(px(&tm, b, -1, -1), [0, 255, 0, 255]);
        assert_eq!(px(&tm, b, 0, -1), [0, 255, 0, 255]);
    }

    /// A patch lands at its offset inside the texture, reports only its own
    /// box when it stays clear of the edge, and redoes the gutter when it
    /// doesn't. One that overhangs is clipped to the texture.
    #[test]
    fn a_patch_touches_only_its_box_of_the_texture() {
        let mut tm = TexManager::new();
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let pos = tm.locate(RgbaImage::from_pixel(8, 6, image::Rgba(red)));
        let other = tm.locate(RgbaImage::from_pixel(8, 6, image::Rgba([0, 0, 255, 255])));
        tm.dictionary.insert("red".to_string(), pos);
        let (x, y, w, h) = tm.slot("red").unwrap();
        assert_eq!((w, h), (8, 6));
        let before = tm.atlas.clone();

        let dab = RgbaImage::from_pixel(2, 2, image::Rgba(green));
        assert_eq!(tm.patch_texture("red", 3, 2, &dab), Some([x + 3, y + 2, x + 5, y + 4]));
        for (ax, ay, p) in tm.atlas.enumerate_pixels() {
            let inside = (x + 3..x + 5).contains(&ax) && (y + 2..y + 4).contains(&ay);
            let want = if inside { green } else { before.get_pixel(ax, ay).0 };
            assert_eq!(p.0, want, "at {ax},{ay}");
        }

        // on the right edge, and hanging over it: clipped, gutter redone
        let rect = tm.patch_texture("red", 7, 0, &dab).unwrap();
        assert_eq!(rect, [x + 7 - GUTTER, y.saturating_sub(GUTTER), x + 8 + GUTTER, y + 2 + GUTTER]);
        assert_eq!(px(&tm, pos, 7, 1), green);
        assert_eq!(px(&tm, pos, 8, 1), green, "the gutter follows the new edge");
        assert_eq!(px(&tm, other, 0, 0), [0, 0, 255, 255], "the neighbour is untouched");
        assert_eq!(px(&tm, other, 7, 5), [0, 0, 255, 255]);

        assert_eq!(tm.patch_texture("red", 8, 0, &dab), None, "outside the texture");
        assert_eq!(tm.patch_texture("nope", 0, 0, &dab), None, "no such texture");
    }

    /// The worker's copy answers reads and follows writes as the atlas does:
    /// an existing texture keeps its size, a patch lands at its offset.
    #[test]
    fn the_mirror_follows_writes_like_the_atlas() {
        let m = Mirror::default();
        assert!(!m.on());
        assert!(m.load("a", 4, 2, vec![9; 32]));
        assert!(!m.load("bad", 4, 2, vec![9; 5]));
        assert!(m.get("bad").is_none());
        // a bigger image over it is cut to the size it has
        m.set("a", &RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 4])));
        let a = m.get("a").unwrap();
        assert_eq!(a.dimensions(), (4, 2));
        assert_eq!(a.get_pixel(3, 1).0, [1, 2, 3, 4]);
        // a patch, hanging over the edge
        m.patch("a", 3, 1, &RgbaImage::from_pixel(2, 2, image::Rgba([7, 7, 7, 7])));
        let a = m.get("a").unwrap();
        assert_eq!(a.get_pixel(3, 1).0, [7, 7, 7, 7]);
        assert_eq!(a.get_pixel(2, 1).0, [1, 2, 3, 4]);
        // a new name is taken whole; a patch to a name it hasn't is dropped
        m.set("b", &RgbaImage::new(3, 3));
        assert_eq!(m.get("b").unwrap().dimensions(), (3, 3));
        m.patch("c", 0, 0, &RgbaImage::new(1, 1));
        assert!(m.get("c").is_none());
    }

    /// Tiles cut from one sheet are packed apart, each with its own gutter, so
    /// neighbouring tiles in the sheet don't bleed into each other.
    #[test]
    fn sheet_tiles_are_packed_apart() {
        let mut tm = TexManager::new();
        let mut world = World::new(std::sync::mpsc::channel().0);
        let mut sheet = RgbaImage::from_pixel(32, 16, image::Rgba([255, 0, 0, 255]));
        for y in 0..16 {
            for x in 16..32 {
                sheet.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
            }
        }
        tm.tile_locate(&mut world, 0, &"sheet".to_string(), &sheet, 16, None);
        let t0 = tm.get_tex("sheet0");
        let t1 = tm.get_tex("sheet1");
        assert_eq!(t0.z, 16. / MAX_WIDTH as f32);
        assert_eq!(px(&tm, t0, 16, 8), [255, 0, 0, 255], "red's gutter is red");
        assert_eq!(
            px(&tm, t1, -1, 8),
            [0, 0, 255, 255],
            "blue's gutter is blue"
        );
    }

    /// An overlay's textures pack from the bottom, apart from the app's, so
    /// an app's repack (its reload) leaves them where they were, pixels and
    /// all; closing the last overlay frees the region.
    #[test]
    fn an_apps_repack_leaves_overlay_textures_in_place() {
        let mut tm = TexManager::new();
        let mut world = World::new(std::sync::mpsc::channel().0);
        let mut loggy = Loggy::new();
        let (app, tool) = (0u8, 3u8);
        tm.set_overlay(tool);
        let red = RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255]));
        tm.overwrite_texture("app_art", red.clone(), &mut world, app, &mut loggy);
        tm.overwrite_texture("pane", blue, &mut world, tool, &mut loggy);
        let pane = tm.get_tex("pane");
        assert!(pane.y > 0.5, "overlays pack from the bottom");

        // the app reloads: its textures go, the atlas is repacked
        tm.remove_bundle_content(app);
        tm.rebuild_atlas(&mut world, &mut loggy);
        assert_eq!(tm.get_tex("pane"), pane, "the overlay's slot stays");
        assert_eq!(px(&tm, pane, 4, 4), [0, 0, 255, 255], "and its pixels");
        assert!(tm.get_tex_or_not("app_art").is_none());
        assert_eq!(tm.get_tex(DEFAULT_TEX), default_tex_uv());
        // the app's textures come back in its own region
        tm.overwrite_texture("app_art", red, &mut world, app, &mut loggy);
        assert!(tm.get_tex("app_art").y < 0.5);

        tm.drop_overlay(tool);
        assert!(tm.get_tex_or_not("pane").is_none());
        assert_eq!(tm.overlay_pos, UVec4::new(0, MAX_HEIGHT, 0, 0), "region freed");
    }
}
