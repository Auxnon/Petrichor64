use std::{
    collections::HashMap,
    fs::{self, read_dir},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    vec,
};

use image::{DynamicImage, ImageBuffer, Rgba, RgbaImage};
use imageproc::drawing::draw_filled_rect_mut;
use regex::Regex;
#[cfg(feature = "headed")]
use wgpu::Device;

#[cfg(feature = "headed")]
use crate::texture::TexManager;
use crate::{error::P64Error, model::ModelManager};
use crate::{
    global::Global,
    log::{LogType, Loggy},
    lua_define::{LuaCore, LuaResponse},
    world::World,
};

pub type SourceEntry<'a> = (&'a str, &'a str, &'a str, Option<&'a Vec<u8>>);
pub type SourceMap<'a, 'b> = HashMap<&'b str, SourceEntry<'a>>;

// 1.0.0 Applesauce
// 2.1.0 Avocado
pub fn get_codex_version_string() -> String {
    "-- Codex 4.0.0 \"Asparagus\"".to_owned()
}

pub async fn pack(
    #[cfg(feature = "headed")] tex_manager: &mut TexManager,
    model_manager: &mut ModelManager,
    world: &mut World,
    bundle_id: u8,
    lua_master: &LuaCore,
    // name: &String,
    // directory: Option<String>,
    // cart_pic: Option<String>,
    com_hash: HashMap<String, String>,
    regular_com: Vec<String>,
    current_game_dir: Option<&str>,
    loggy: &mut Loggy,
    debug: bool,
) -> Result<(), P64Error> {
    let dir: Option<&str> = match com_hash.get("i") {
        Some(path) => Some(path),
        None => {
            if regular_com.len() > 0 {
                Some(regular_com[0].as_str())
            } else {
                match current_game_dir {
                    Some(dir) => Some(dir),
                    None => None,
                }
            }
        }
    };
    let path = determine_path(dir);

    let pack_name = bundle_output_name(com_hash.get("n").map(|s| s.as_str()), &path);
    println!("pack name: {}", pack_name);

    let asset_items = get_asset_items(&path, loggy)?;
    let script_items = get_script_items(&path, loggy)?;
    let sound_items = get_sound_items(&path);

    // Packing never activates scripts (see the `if activate` guard in
    // walk_files), so no `--! 0xNN` header is ever parsed here — discard it.
    let (sources, _header) = walk_files(
        #[cfg(feature = "headed")]
        None,
        #[cfg(feature = "headed")]
        tex_manager,
        model_manager,
        false,
        world,
        bundle_id,
        lua_master,
        &asset_items,
        &script_items,
        &sound_items,
        loggy,
        debug,
    );

    let icon = path.join(match com_hash.get("c") {
        Some(pic) => pic.to_owned(),
        None => "icon.png".to_string(),
    });
    crate::file_util::pack_zip(&path, sources, icon, &pack_name, loggy).await
}

/// Lightweight, engine-free CLI bundler. Zips a folder's `assets/` and
/// `scripts/` files with `icon.png` as the PNG header into `<name>.game.png`,
/// producing the same entry layout the runtime unpacker expects (entries keyed
/// by their parent dir, e.g. `<dir>/assets/foo.png`, `<dir>/scripts/main.lua`).
/// Unlike [`pack`], it needs no running Core/GPU — it enumerates files and calls
/// `pack_zip` directly, so it can run from a plain CLI invocation.
#[cfg(not(target_arch = "wasm32"))]
pub async fn pack_folder(dir: &str, out: Option<&str>, loggy: &mut Loggy) -> Result<(), P64Error> {
    let path = PathBuf::from(dir);
    let asset_items = get_asset_items(&path, loggy)?;
    let script_items = get_script_items(&path, loggy)?;
    let sound_items = get_sound_items(&path);

    // Same file set the engine's walk_files bundles, via the shared collector.
    let sources = collect_packable_sources(&asset_items, &script_items, &sound_items);
    if sources.is_empty() {
        loggy.log(
            LogType::ConfigError,
            "no packable assets/scripts found (expected assets/ and scripts/ subfolders)",
        );
        return Err(P64Error::MissingAssets);
    }

    let pack_name = bundle_output_name(out, &path);
    let icon = path.join("icon.png");
    loggy.log(
        LogType::Config,
        &format!("packing {} files -> {}", sources.len(), pack_name),
    );
    crate::file_util::pack_zip(&path, sources, icon, &pack_name, loggy).await
}

/// Pack an app folder for sending to someone: `<name>.game.png` (the icon
/// with the files zipped behind it, which loads as a game) or a plain
/// `<name>.zip`, written beside the folder. Returns the file. Entries are
/// `<name>/assets/..`, `<name>/scripts/..`, `<name>/sounds/..`, which is the
/// layout the unpacker reads and what a person expects on unzipping. An app
/// with no `icon.png` gets the engine's own.
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(not(feature = "studio"), allow(dead_code))]
pub fn export_app(dir: &Path, zip: bool, loggy: &mut Loggy) -> Result<PathBuf, P64Error> {
    let dir = dir.to_path_buf();
    let asset_items = get_asset_items(&dir, loggy)?;
    let script_items = get_script_items(&dir, loggy)?;
    let sound_items = get_sound_items(&dir);
    let sources = collect_packable_sources(&asset_items, &script_items, &sound_items);
    if sources.is_empty() {
        return Err(P64Error::MissingAssets);
    }
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("app")
        .to_string();
    let mut entries = Vec::with_capacity(sources.len());
    for source in sources {
        let p = Path::new(source);
        let rel = p.strip_prefix(&dir).unwrap_or(p);
        let rel = rel.to_string_lossy().replace('\\', "/");
        entries.push((
            format!("{}/{}", name, rel),
            crate::file_util::get_file_buffer(source)?,
        ));
    }
    let header = if zip {
        None
    } else {
        let own = crate::file_util::get_file_buffer_from_path(dir.join("icon.png"))
            .ok()
            .filter(|b| !b.is_empty());
        Some(own.unwrap_or_else(|| include_bytes!("../petrichor-icon.png").to_vec()))
    };
    let out = dir.with_file_name(format!("{}.{}", name, if zip { "zip" } else { "game.png" }));
    crate::file_util::write_bundle(entries, header, &out)?;
    Ok(out)
}

pub fn super_pack(name: &str) -> Result<&str, P64Error> {
    // let sources = walk_files(None);
    // crate::zip_pal::pack_zip(sources, &"icon.png".to_string(), &name)
    // create::
    crate::file_util::pack_game_bin(name)
}

pub async fn unpack(
    #[cfg(feature = "headed")] device: &Device,
    #[cfg(feature = "headed")] tex_manager: &mut TexManager,
    model_manager: &mut ModelManager,
    world: &mut World,
    bundle_id: u8,
    lua_master: &LuaCore,
    name: &str,
    file: Vec<u8>,
    #[cfg(feature = "audio")] singer: &std::sync::mpsc::Sender<crate::sound::SoundCommand>,
    loggy: &mut Loggy,
    debug: bool,
) -> Option<(u8, u8)> {
    if debug {
        loggy.log(LogType::Config, &format!("unpack {}", name));
    }
    let mut archive = match crate::file_util::get_archive(file, loggy).await {
        Ok(a) => a,
        Err(e) => {
            loggy.log(
                LogType::ConfigError,
                &format!("couldn't retrieve archive {} -> {}", name, e),
            );
            return None;
        }
    };
    let map = match crate::file_util::unpack_and_walk(
        &mut archive,
        vec!["assets", "scripts", "sounds"],
        loggy,
    )
    .await
    {
        Ok(a) => a,
        Err(e) => {
            loggy.log(
                LogType::ConfigError,
                &format!("failed to unpack {} -> {}", name, e),
            );
            return None;
        }
    };

    let mut sources: SourceMap = HashMap::new();
    #[cfg(feature = "headed")]
    let mut configs = vec![];

    #[cfg(not(feature = "headed"))]
    if let Some(dir) = map.get("assets") {
        for (item_name, item_buffer) in dir {
            if item_name.ends_with(".glb") || item_name.ends_with(".gltf") {
                register_skeleton_source(
                    &model_manager.rig,
                    item_name,
                    "",
                    Some(item_buffer.as_slice()),
                    loggy,
                );
            }
        }
    }

    if let Some(dir) = map.get("assets") {
        for (item_name, item_buffer) in dir {
            if item_name.ends_with(".chunk") {
                load_chunk(
                    &model_manager.rig.chunks,
                    item_name,
                    Ok(item_buffer.as_slice()),
                    loggy,
                );
            }
        }
    }

    #[cfg(feature = "headed")]
    match map.get("assets") {
        Some(dir) => {
            if debug {
                loggy.log(LogType::Config, &format!("unpacking {} assets", dir.len()));
            }
            for (item_name, item_buffer) in dir {
                let path = Path::new(item_name);

                match path.extension() {
                    Some(e) => {
                        let ext = e.to_str().unwrap_or_default();
                        if is_valid_type(&ext) {
                            let name: &str = match path.file_stem() {
                                Some(s) => s.to_str().unwrap_or_default(),
                                _ => item_name,
                            };
                            let chonk = (name, ext, "", Some(item_buffer));
                            // println!("unpack🤡chonk {:?}", chonk.0);
                            if ext == "ron" || ext == "json" {
                                configs.push(chonk);
                            } else {
                                sources.insert(name, chonk);
                            }
                        }
                    }
                    _ => {}
                };
            }
        }
        _ => {}
    }
    #[cfg(feature = "headed")]
    let _ = parse_assets(
        tex_manager,
        model_manager,
        world,
        bundle_id,
        Some(device),
        configs,
        &mut sources,
        loggy,
        debug,
    );

    let mut header = None;
    if let Some(dir) = map.get("scripts") {
        loggy.log(LogType::Config, &format!("unpacking {} scripts", dir.len()));
        for (item_name, item_buffer) in dir {
            match Path::new(&item_name).extension() {
                Some(e) => {
                    let file_name = &item_name;
                    // TODO is it still worth checking for invalid utf8
                    // let buffer = match std::str::from_utf8(&item_buffer.as_slice()) {
                    //     Ok(v) => v,
                    //     Err(e) => panic!("Invalid UTF-8 sequence: {}", e),
                    // };
                    let mut bufreader = BufReader::new(item_buffer.as_slice());
                    if e.to_str().is_some_and(is_script_ext) {
                        if debug {
                            loggy.log(
                                LogType::LuaSys,
                                &format!("loading script {}", file_name), //buffer.to_string()),
                            );
                        }
                        let (_, h) =
                            handle_script(file_name.to_string(), &mut bufreader, lua_master);
                        if h.is_some() {
                            header = h;
                        }
                    } else {
                        if debug {
                            loggy.log(
                                LogType::Config,
                                &format!("skipping file type {}", file_name),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Decode any bundled sounds/*.ogg into the audio name bank (mirror of the
    // directory path's load_sounds_from_dir).
    #[cfg(feature = "audio")]
    if let Some(dir) = map.get("sounds") {
        let sounds: Vec<(String, Vec<u8>)> = dir
            .iter()
            .filter(|(item_name, _)| item_name.ends_with(".ogg"))
            .map(|(item_name, buf)| (item_name.clone(), buf.clone()))
            .collect();
        load_sounds_from_buffers(sounds, singer, loggy);
    }
    header
}

/// Returns (codex version, chip/monitor header if the first line declared one).
fn handle_script<F>(
    name: String,
    buffer: &mut BufReader<F>,
    lua_master: &LuaCore,
) -> ([u16; 3], Option<(u8, u8)>)
where
    F: Read + Send,
{
    let mut ver = [0, 0, 0];
    let l = buffer.lines();
    let reg = Regex::new(r"[0-9]+").unwrap();
    let mut i = 0;
    let _ = l.take_while(|l| {
        i += 1;
        if i > 5 {
            false
        } else if let Ok(line) = l {
            if line.starts_with("--") && line.to_lowercase().contains("codex") {
                let v = line.split(".").collect::<Vec<&str>>();
                ver[0] = to_num(&v, 0, &reg);
                ver[1] = to_num(&v, 1, &reg);
                ver[2] = to_num(&v, 2, &reg);
                false
            } else {
                true
            }
        } else {
            false
        }
    });
    let header = parse_chip_header(buffer);
    let _ = lua_master.async_load(name, buffer);
    (ver, header)
}

/// Peek at the first line for a `--! 0xNN` chip+monitor header (see
/// `guide/mon.md`) and, if present, consume exactly that line so Lua never sees
/// it — line 2 becomes line 1 as far as the parser is concerned. Leaves the
/// buffer completely untouched on any non-match (no header, `0x00`, or a
/// malformed line), so every existing script parses exactly as it does today.
fn parse_chip_header<F: Read>(buffer: &mut BufReader<F>) -> Option<(u8, u8)> {
    let reg = Regex::new(r"^--!\s*0x([0-9A-Fa-f]{1,2})\s*$").unwrap();
    let buf = buffer.fill_buf().ok()?;
    // A header line is a handful of bytes; BufReader's default fill is far
    // larger, so a genuine header's newline is always inside this peek.
    let newline_at = buf.iter().position(|&b| b == b'\n')?;
    let line = std::str::from_utf8(&buf[..newline_at]).ok()?.trim_end();
    let caps = reg.captures(line)?;
    let byte = u8::from_str_radix(&caps[1], 16).ok()?;
    let consume_len = newline_at + 1;
    buffer.consume(consume_len);
    let chip = match byte >> 4 {
        1 => 1,
        2 => 2,
        _ => 0,
    };
    let monitor = match byte & 0x0F {
        1 => 1,
        2 => 2,
        _ => 0,
    };
    Some((chip, monitor))
}

fn to_num(s: &Vec<&str>, n: usize, reg: &Regex) -> u16 {
    match s.get(n) {
        Some(m) => match reg.find(m) {
            Some(mm) => {
                let ss = mm.as_str();
                ss.parse::<u16>().unwrap_or(0)
            }
            None => 0,
        },
        None => 0,
    }
}

pub fn show_config() {
    let p = determine_path(Some(".petrichor64/config.lua"));
    if !p.exists() {
        println!("config not found, creating one");
        make_config();
    }
    open_dir_from_path(&p)
}

pub fn make_config() {
    let p = determine_path(Some(".petrichor64"));
    if !p.exists() {
        fs::create_dir_all(p).unwrap();
    }
    let p = determine_path(Some(".petrichor64/config.lua"));
    if !p.exists() {
        fs::write(
            p,
            r#"
-- dev = true
-- alias = {
--   a = "load apps/tillys-silly-uwu-quest",
--   crt = "attr{modernize=0}",
-- }"#,
        )
        .unwrap();
    }
}

pub fn check_config() -> bool {
    let p = determine_path(Some(".petrichor64/config.lua"));
    p.exists()
}
/// Read `.petrichor64/config.lua` (`dev`, `alias`, `init`) into `globals`, and
/// return `init`, a console command to run.
///
/// The config is evaluated in its own throwaway VM on this thread. It used to be
/// loaded into whichever app was the main bundle, with a blocking `load` that
/// waits up to 10 s for that app's Lua thread — and an app still inside `main()`,
/// calling `tex`/`mod()`, is itself waiting on this thread, so boot deadlocked
/// for the full timeout (and the config's globals leaked into the app's VM). It
/// only defines plain values, so it needs no engine natives.
#[cfg(feature = "silt")]
pub fn parse_config(globals: &mut Global, loggy: &mut Loggy) -> Option<String> {
    let p = determine_path(Some(".petrichor64/config.lua"));
    if !p.exists() {
        return None;
    }
    let src = match fs::read_to_string(&p) {
        Ok(s) => s,
        Err(e) => {
            loggy.log(LogType::LuaError, &format!("config: {}", e));
            return None;
        }
    };
    // One evaluation per value: the source is tiny, and a bare `return name`
    // hands back exactly the shapes the old per-global lookups did.
    let read = |name: &str| -> Result<LuaResponse, String> {
        let mut vm = silt_lua::Lua::new_with_standard();
        let mut comp = silt_lua::Compiler::new();
        let code = format!("{}\nreturn {}", src, name);
        vm.run(Some(".petrichor64/config.lua"), &code, &mut comp)
            .map_err(|e| e.to_string())
    };

    let mut result = None;
    match read("dev") {
        Ok(v) => globals.debug = eval_bool::<()>(Ok(v)),
        Err(e) => {
            loggy.log(LogType::LuaError, &format!("config: {}", e));
            return None;
        }
    }
    if let Ok(LuaResponse::Table(t)) = read("alias") {
        if globals.debug {
            loggy.log(LogType::Config, &format!("{} aliases", t.len()));
        }
        for (k, v) in t {
            if globals.debug {
                loggy.log(LogType::Config, &format!("{} -> {}", k, v));
            }
            globals.aliases.insert(k.coerce_string(), v.coerce_string());
        }
    }
    if let Ok(LuaResponse::String(s)) = read("init") {
        result = Some(s);
    }
    if globals.debug {
        loggy.log(LogType::Config, "dev is enabled");
    }
    result
}

fn eval_bool<T>(res: Result<LuaResponse, T>) -> bool {
    match res {
        Ok(r) => match r {
            LuaResponse::String(s) => s == "true",
            LuaResponse::Number(n) => n == 1.0,
            LuaResponse::Integer(i) => i != 0,
            LuaResponse::Bool(b) => b,
            _ => false,
        },
        _ => false,
    }
}

/// Register a glb/gltf file's skeleton without building a mesh, so bone
/// queries (`ent:bone`) work on builds with no GPU (headless, terminal).
fn register_skeleton_source(
    rig: &crate::skeleton::Rig,
    name: &str,
    path: &str,
    buffer: Option<&[u8]>,
    loggy: &mut Loggy,
) {
    let bytes = match buffer {
        Some(b) => Some(b.to_vec()),
        None => std::fs::read(path).ok(),
    };
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    if let Some(bytes) = bytes {
        if let Err(e) = rig.register_from_bytes(stem, &bytes) {
            loggy.log(
                LogType::ModelError,
                &format!("{}: skeleton not loaded, {}", name, e),
            );
        }
    }
}

/// A script the loader runs: `.lua`, or `.silt` (the same code, named so a silt
/// language server picks it up).
pub fn is_script_ext(e: &str) -> bool {
    e.eq_ignore_ascii_case("lua") || e.eq_ignore_ascii_case("silt")
}

pub fn is_valid_type(s: &str) -> bool {
    s == "gltf" || s == "glb" || s == "png" || s == "ron" || s == "json"
}

/// Derive a bundle output filename: an explicit name is used verbatim if it
/// already carries an extension, otherwise `.game.png` is appended; with no
/// name the source directory's own name is used. Shared by `pack` (console) and
/// `pack_folder` (CLI) so both name bundles identically.
pub fn bundle_output_name(name: Option<&str>, path: &Path) -> String {
    match name {
        Some(n) if n.contains('.') => n.to_string(),
        Some(n) => format!("{}.game.png", n),
        None => {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown");
            format!("{}.game.png", stem)
        }
    }
}

/// A bundled `.chunk` file into the bank `chnk('name')` reads.
fn load_chunk(
    bank: &crate::chnk::Bank,
    name: &str,
    bytes: Result<&[u8], String>,
    loggy: &mut Loggy,
) {
    if let Err(e) = bytes.and_then(|b| bank.load(name, b)) {
        loggy.log(LogType::ConfigError, &format!("{}: {}", name, e));
    }
}

/// The set of files that go into a bundle zip: every recognised asset
/// (`is_valid_type`) plus every `.lua` script except `*ignore.lua`, plus every
/// `.ogg` under `sounds/`. Shared by the engine's `walk_files` and the CLI
/// `pack_folder` so both bundle exactly the same files. Paths are returned
/// verbatim — the parent dir stays `assets`/`scripts`/`sounds`, which the
/// unpacker keys on. Only `.ogg` sounds are bundled: the engine can't decode
/// raw wav/mp3, so those must be converted first (see the `oggify` tool).
pub fn collect_packable_sources<'a>(
    asset_items: &'a [PathBuf],
    script_items: &'a [PathBuf],
    sound_items: &'a [PathBuf],
) -> Vec<&'a str> {
    let mut sources: Vec<&str> = Vec::new();
    for entry in asset_items {
        let ext = entry.extension().and_then(|e| e.to_str()).unwrap_or("");
        if is_valid_type(ext) || ext == "chunk" {
            if let Some(p) = entry.to_str() {
                sources.push(p);
            }
        }
    }
    for entry in script_items {
        let is_lua = entry
            .extension()
            .and_then(|e| e.to_str())
            .map(is_script_ext)
            .unwrap_or(false);
        if is_lua {
            if let Some(p) = entry.to_str() {
                if !p.ends_with("ignore.lua") {
                    sources.push(p);
                }
            }
        }
    }
    for entry in sound_items {
        let is_ogg = entry
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ogg"))
            .unwrap_or(false);
        if is_ogg {
            if let Some(p) = entry.to_str() {
                sources.push(p);
            }
        }
    }
    sources
}

pub fn check_for_auto() -> Option<String> {
    #[cfg(target_os = "macos")]
    let mut p;
    #[cfg(not(target_os = "macos"))]
    let p;
    #[cfg(target_os = "macos")]
    {
        // if it's built it's 2 levels up, if it's bundled it's 4 levels up
        let pp = std::env::current_exe()
            .unwrap()
            .join("..")
            .join("..")
            .join("..");
        let p1 = pp.join("..");
        let absolute = p1.canonicalize().unwrap();
        // println!("checking for auto {:?}", absolute);
        p = absolute.join("auto.game.png");

        // also check one level down into the app bundle
        if !p.exists() {
            let absolute = pp.canonicalize().unwrap();
            p = absolute.join("auto.game.png");
        }
    }

    #[cfg(not(target_os = "macos"))]
    match std::env::current_exe() {
        Ok(pp) => {
            p = pp.join("auto.game.png");
        }
        Err(_) => {
            return None;
        }
    }
    // p = std::env::current_exe().unwrap().join("auto.game.png");
    // let p = dirs::.unwrap().join("auto.game.png");
    // for a in p.read_dir().unwrap() {
    //     println!("checking for auto {:?}", a);
    // }

    // let p = PathBuf::new().join("..").join("auto.game.png");
    // println!("checking for auto {:?}", p);

    // #[cfg(not(target_os = "macos"))]
    // let p = PathBuf::new().join("auto.game.png");

    if p.exists() {
        Some(p.to_str().unwrap().to_owned())
    } else {
        None
    }
}

static APP_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Give apps a home other than the person's home directory: on a phone, the
/// storage the system gives this app (`droid::home`). Set once at startup.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn set_app_home(home: PathBuf) {
    let _ = APP_HOME.set(home);
}

/// The home `set_app_home` gave, if any.
pub fn app_home() -> Option<PathBuf> {
    APP_HOME.get().cloned()
}

pub fn determine_path(directory: Option<&str>) -> PathBuf {
    if let Some(home) = APP_HOME.get() {
        return match directory {
            Some(s) => home.join(s),
            None => home.clone(),
        };
    }
    #[cfg(not(debug_assertions))]
    let current = match dirs::home_dir() {
        Some(cur) => cur,
        None => PathBuf::from(".").to_path_buf(),
    };

    #[cfg(debug_assertions)]
    let current = PathBuf::from(".");

    match directory {
        Some(s) => current.join(s),
        None => current,
    }
}

/// Where a game passed to `load` (or on the command line) lives. A path that
/// exists relative to the working directory wins, so `chor .` or
/// `load ../game` source the folder (or `name.game.png`) beside where the app
/// was run; anything else falls back to `determine_path`, which in release
/// builds is the home directory.
pub fn resolve_app_path(s: &str) -> PathBuf {
    let local = match std::env::current_dir() {
        Ok(cwd) => cwd.join(s),
        Err(_) => PathBuf::from(s),
    };
    let packed = local.with_file_name(format!(
        "{}.game.png",
        local.file_name().and_then(|f| f.to_str()).unwrap_or("")
    ));
    if local.exists() || packed.is_file() {
        local
    } else {
        determine_path(Some(s))
    }
}

pub fn make_directory(
    directory: &str,
    command_map: Option<&HashMap<String, (String, String)>>,
    loggy: &mut Loggy,
) {
    let root = determine_path(Some(directory));
    if !root.exists() {
        fs::create_dir_all(&root).unwrap();
    }
    let assets = root.join("assets").to_path_buf();
    let scripts = root.join("scripts").to_path_buf();
    if !assets.exists() {
        fs::create_dir_all(&assets).unwrap();
    }
    if !scripts.exists() {
        fs::create_dir_all(&scripts).unwrap();
    }
    // scripts.join("main.lua").write_to_file("main.lua").unwrap();

    fs::write(
        scripts.join("main.lua"),
        get_codex_version_string()
            + "
sky:fill('FF5')

function main()
    example = make('example', rnd() * 3. - 1.5, 12, rnd() * 3. - 1.5)

    local im = img(16, 16, '00F')
    tex('generated', im)
    generated = make('generated', rnd() * 3. - 1.5, 10, rnd() * 3. - 1.5)
    spin = 0

    for i = 0, 6 do
        for j = 0, 6 do
            local t = 'example'
            if (j + i + 1) % 2 == 0 then
                t = 'generated'
            end
            tile(t, i - 3, 9 + j, -3)
        end
    end

    cam { pos = { 0, 0, 0 }, rot = { tau / 4, 0 } }
    cout 'main runs once everything has loaded'
end

function loop()
    example.x = example.x + rnd(-0.05, 0.05)
    example.z = example.z + rnd(-0.05, 0.05)
    spin = spin + 0.1
    generated.z = generated.z + cos(spin) * .04
    generated.x = generated.x + sin(spin) * .04
end",
    )
    .unwrap();

    if let Some(mapper) = command_map {
        let _ = fs::write(scripts.join("ignore.lua"), make_codex_file(mapper));
    }

    simple_square(16, assets.join("example.png"), loggy);
    simple_square(16, root.join("icon.png"), loggy);
}

pub fn get_asset_items(
    current_path: &PathBuf,
    loggy: &mut Loggy,
) -> Result<Vec<PathBuf>, P64Error> {
    let assets_path = current_path.join(Path::new("assets"));
    loggy.log(
        LogType::Config,
        &format!("assets dir is {}", assets_path.display()),
    );
    match read_dir(&assets_path) {
        Ok(dir) => {
            let assets_dir: Vec<PathBuf> = dir
                .filter(Result::is_ok)
                .map(|e| e.unwrap().path())
                .collect();
            Ok(assets_dir)
        }
        // An app that builds everything in Lua needs no assets folder.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            loggy.log(LogType::Config, "no assets directory");
            Ok(vec![])
        }
        Err(e) => {
            loggy.log(
                LogType::ConfigError,
                &format!("assets directory cannot be read: {}", e),
            );
            Err(P64Error::MissingAssets)
        }
    }
}

/// List files under `<path>/sounds`. Unlike assets/scripts this folder is
/// optional, so a missing one is not an error — it just yields an empty list.
pub fn get_sound_items(current_path: &Path) -> Vec<PathBuf> {
    match read_dir(current_path.join("sounds")) {
        Ok(dir) => dir.filter_map(Result::ok).map(|e| e.path()).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn get_script_items(
    current_path: &PathBuf,
    loggy: &mut Loggy,
) -> Result<Vec<PathBuf>, P64Error> {
    let scripts_path = current_path.join(Path::new("scripts"));
    loggy.log(
        LogType::Config,
        &format!("scripts dir is {}", scripts_path.display()),
    );
    match read_dir(&scripts_path) {
        Ok(dir) => {
            let mut scripts_dir: Vec<PathBuf> = dir
                .filter(Result::is_ok)
                .map(|e| e.unwrap().path())
                .collect();
            // Every file's top level runs in this order, so make it the same on
            // every machine: raw read_dir order is whatever the filesystem keeps
            // (creation order on one, hash order on another), and a top-level
            // `K = A * B` using another file's global worked on one disk and was
            // nil on the next.
            scripts_dir.sort();
            Ok(scripts_dir)
        }
        Err(e) => {
            loggy.log(
                LogType::ConfigError,
                &format!("scripts directory cannot be located: {}", e),
            );
            Err(P64Error::MissingScripts)
        }
    }
}

/// Decode an OGG/Vorbis buffer to mono f32 PCM (-1..1). Multi-channel files are
/// downmixed by averaging. Returns None on a malformed/unsupported stream.
/// Runtime decode only ever needs ogg — everything else is converted to ogg by
/// the separate `oggify` tool, so the engine carries just the tiny `lewton`
/// pure-Rust decoder (no C deps).
#[cfg(feature = "audio")]
fn decode_ogg(bytes: Vec<u8>) -> Option<(Vec<f32>, f32)> {
    use lewton::inside_ogg::OggStreamReader;
    let mut reader = match OggStreamReader::new(std::io::Cursor::new(bytes)) {
        Ok(r) => r,
        Err(_) => return None,
    };
    let channels = reader.ident_hdr.audio_channels.max(1) as usize;
    let source_rate = reader.ident_hdr.audio_sample_rate as f32;
    let mut pcm: Vec<f32> = Vec::new();
    // read_dec_packet_itl yields interleaved i16 frames until the stream ends.
    while let Ok(Some(frame)) = reader.read_dec_packet_itl() {
        for chunk in frame.chunks(channels) {
            let sum: i32 = chunk.iter().map(|&s| s as i32).sum();
            pcm.push(sum as f32 / channels as f32 / 32768.0);
        }
    }
    if pcm.is_empty() {
        None
    } else {
        Some((pcm, source_rate))
    }
}

/// Decode each `sounds/*.ogg` under `dir` and stash it in the audio thread's
/// name bank (keyed by the file stem). A later `smpl(id, 'stem')` binds it into
/// an integer instrument slot — the mixer never sees the name. Missing `sounds/`
/// folder is fine (most games have none).
#[cfg(feature = "audio")]
pub fn load_sounds_from_dir(
    dir: &Path,
    singer: &std::sync::mpsc::Sender<crate::sound::SoundCommand>,
    loggy: &mut Loggy,
) {
    let sounds_path = dir.join("sounds");
    let entries = match read_dir(&sounds_path) {
        Ok(d) => d,
        Err(_) => return, // no sounds/ folder — nothing to do
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ogg") {
            continue;
        }
        let stem = match path.file_stem().and_then(|s| s.to_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        match fs::read(&path).ok().and_then(decode_ogg) {
            Some((pcm, rate)) => {
                loggy.log(
                    LogType::Config,
                    &format!(
                        "loaded sound '{}' ({} samples @ {}Hz)",
                        stem,
                        pcm.len(),
                        rate
                    ),
                );
                let _ = singer.send(crate::sound::SoundCommand::LoadSample(stem, pcm, rate));
            }
            None => loggy.log(
                LogType::ConfigError,
                &format!("failed to decode sound {}", path.display()),
            ),
        }
    }
}

/// Decode already-extracted `sounds/` buffers (name -> ogg bytes) from a packed
/// game into the audio thread's name bank. Mirror of `load_sounds_from_dir` for
/// the bundled path.
#[cfg(feature = "audio")]
pub fn load_sounds_from_buffers(
    sounds: Vec<(String, Vec<u8>)>,
    singer: &std::sync::mpsc::Sender<crate::sound::SoundCommand>,
    loggy: &mut Loggy,
) {
    for (name, bytes) in sounds {
        let stem = Path::new(&name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&name)
            .to_string();
        match decode_ogg(bytes) {
            Some((pcm, rate)) => {
                loggy.log(
                    LogType::Config,
                    &format!(
                        "loaded sound '{}' ({} samples @ {}Hz)",
                        stem,
                        pcm.len(),
                        rate
                    ),
                );
                let _ = singer.send(crate::sound::SoundCommand::LoadSample(stem, pcm, rate));
            }
            None => loggy.log(
                LogType::ConfigError,
                &format!("failed to decode packed sound {}", stem),
            ),
        }
    }
}

pub fn walk_files<'a>(
    #[cfg(feature = "headed")] device: Option<&Device>,
    #[cfg(feature = "headed")] tex_manager: &mut TexManager,
    model_manager: &mut ModelManager,
    activate: bool,
    world: &mut World,
    bundle_id: u8,
    lua_master: &LuaCore,
    asset_items: &'a Vec<PathBuf>,
    script_items: &'a Vec<PathBuf>,
    sound_items: &'a [PathBuf],
    loggy: &mut Loggy,
    debug: bool,
) -> (Vec<&'a str>, Option<(u8, u8)>) {
    // loggy.log(
    //     LogType::Config,
    //     &format!("current dir is {}", current_path.display()),
    // );

    let mut sources: SourceMap = HashMap::new();
    let mut configs = vec![];
    let mut version = [0; 3];
    let mut header = None;

    for entry in asset_items.iter() {
        loggy.log(
            LogType::Config,
            &format!("asset to load {}", entry.display()),
        );
        match entry.extension() {
            Some(e) => {
                let ext = e.to_str().unwrap_or_default();

                match entry.file_stem() {
                    Some(name) => {
                        let file_name = name.to_str().unwrap_or_default();
                        let path = entry.to_str().unwrap_or_default();
                        // sources.insert(file_name, (file_name, ext, path, None));
                        // process_asset(device, file_name, ext, buffer)
                        if ext == "chunk" {
                            load_chunk(
                                &model_manager.rig.chunks,
                                file_name,
                                std::fs::read(entry).as_deref().map_err(|e| e.to_string()),
                                loggy,
                            );
                        }
                        if is_valid_type(ext) {
                            let chonk = (file_name, ext, path, None);
                            // println!("load🤡chonk {:?}", chonk.0);
                            if ext == "ron" || ext == "json" {
                                configs.push(chonk);
                            } else {
                                sources.insert(file_name, chonk);
                            }
                        }
                    }
                    _ => {}
                }
            }
            None => {
                loggy.log(LogType::ConfigError, &format!("invalid asset {:?}", entry));
            }
        }
    }

    #[cfg(feature = "headed")]
    let _ = parse_assets(
        tex_manager,
        model_manager,
        world,
        bundle_id,
        device,
        configs,
        &mut sources,
        loggy,
        debug,
    );
    #[cfg(not(feature = "headed"))]
    for (name, ext, path, buffer) in sources.values() {
        if *ext == "glb" || *ext == "gltf" {
            register_skeleton_source(
                &model_manager.rig,
                name,
                path,
                buffer.map(|b| b.as_slice()),
                loggy,
            );
        }
    }

    for entry in script_items {
        match entry.extension() {
            Some(e) => {
                let s = e.to_ascii_lowercase();
                let file_name = entry.to_str().unwrap();
                if s.to_str().is_some_and(is_script_ext) {
                    if file_name.ends_with("ignore.lua") {
                        loggy.log(LogType::Config, "skipping ignore script");
                    } else {
                        loggy.log(LogType::Config, &format!("reading script {}", file_name));

                        let input_path = Path::new("").join(file_name.to_owned());

                        // let name = crate::asset::get_file_name(input_path.to_owned());
                        let reader = fs::File::open(input_path);
                        let mut buffered_reader = std::io::BufReader::new(reader.unwrap());

                        // let st = fs::read_to_string(input_path).unwrap_or_default();

                        // let buffered_string_buffer = std::io::BufReader::new(st.as_bytes());

                        // println!("script item is {}", st);

                        if activate {
                            let (ver, h) = handle_script(
                                file_name.to_owned(),
                                &mut buffered_reader,
                                lua_master,
                            );
                            if ver[0] > version[0] || ver[1] > version[1] || ver[2] > version[2] {
                                version = ver;
                            }
                            if h.is_some() {
                                header = h;
                            }
                        }
                    }
                } else {
                    loggy.log(
                        LogType::ConfigError,
                        &format!("skipping file type {}", file_name),
                    );
                }
            }
            None => {
                loggy.log(LogType::ConfigError, &format!("invalid script {:?}", entry));
            }
        }
    }

    loggy.log(LogType::Config, &format!("app version is {:?}", version));
    //.expect("Scripts directory failed to load")
    // The zip source list is exactly the shared collector's output — the loops
    // above only bake assets/scripts into the live instance (when activate).
    (
        collect_packable_sources(asset_items, script_items, sound_items),
        header,
    )
}

#[cfg(feature = "headed")]
fn parse_assets<'a>(
    tex_manager: &mut TexManager,
    model_manager: &mut ModelManager,
    world: &mut World,
    bundle_id: u8,
    device: Option<&Device>,
    configs: Vec<SourceEntry<'a>>,
    sources: &mut SourceMap<'a, '_>,
    loggy: &mut Loggy,
    debug: bool,
) -> Result<(), P64Error> {
    

    loggy.log(
        LogType::Config,
        &format!("found {} template(s)", configs.len()),
    );
    for con in configs {
        // yes a double match!
        // load direct or apply zipped config buffer to string and interpret to RoN
        match match con.3 {
            Some(buffer) => {
                // TODO handle utf8 error somehow?
                if con.1 == "ron" {
                    crate::template::interpret_ron(&std::str::from_utf8(buffer)?, loggy)
                } else if con.1 == "json" {
                    crate::template::interpret_json(&con.0, &std::str::from_utf8(buffer)?)
                } else {
                    None
                }
            }
            None => {
                if con.1 == "ron" {
                    crate::template::load_ron(con.2, loggy)
                } else if con.1 == "json" {
                    crate::template::load_json(con.0, con.2)
                } else {
                    None
                }
            }
        } {
            Some(template) => {
                // name is either the name field or default to file name without the extension
                loggy.log(
                    LogType::Config,
                    &format!("loaded template {} or {}", con.0, template.name),
                );
                // let name_ref = if template.name.len() > 0 {
                //     template.name.as_ref()
                // } else {
                //     con.0
                // };

                let name = if template.name.len() > 0 {
                    &template.name
                } else {
                    con.0
                };

                // println!("🟢template {}", name);
                // now locate a resource that matches the name and take ownership, if none then there's nothing to do
                // println!("checking {} sources", sources.len());
                match sources.get(name) {
                    Some(o) => {
                        // Entry::Occupied(o) => {
                        // now load the resource with config template stuff

                        let resource = o; // TODO we're removing the entry but only using it if it's a png, this may cause assets to be ignored if they're not png, buggy
                        if resource.1 == "png" {
                            if resource.3.is_some() {
                                tex_manager.load_tex_from_buffer(
                                    world,
                                    &resource.0,
                                    &resource.3.unwrap(),
                                    bundle_id,
                                    Some(&template),
                                    loggy,
                                );
                            } else if device.is_some() {
                                tex_manager.load_tex(
                                    world,
                                    &resource.2,
                                    bundle_id,
                                    Some(&template),
                                    loggy,
                                );
                            }

                            if template.anims.len() > 0 {
                                // println!(
                                //     "🟣we found {} and it has {} animations",
                                //     resource.0,
                                //     template.anims.len()
                                // );
                                for a in template.anims {
                                    let compound = format!("{}.{}", "d", a.0).to_lowercase();
                                    // println!("🟢{:?}", a.1);
                                    let v =
                                        a.1.iter()
                                            .map(|t| tex_manager.get_tex(&t))
                                            .collect::<Vec<glam::Vec4>>();
                                    if v.len() > 0 {
                                        tex_manager.set_anims(&compound, v, 8, a.2);
                                    } else {
                                        loggy.log(
                                            LogType::ConfigError,
                                            &format!(
                                                "0 frames in animation {}, disposing",
                                                compound
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        sources.remove_entry(name);
                    }
                    None => {}
                };
            }
            None => {}
        }
    }

    for source in sources.values() {
        let (file_name, ext, path, buffer) = *source;

        if ext == "glb" || ext == "gltf" {
            loggy.log(
                LogType::Model,
                &format!("loading {} as glb/gltf model", file_name),
            );
            match device {
                Some(d) => match buffer {
                    Some(b) => model_manager.load_from_buffer(
                        d,
                        tex_manager,
                        world,
                        bundle_id,
                        file_name,
                        &b,
                        loggy,
                        debug,
                    ),
                    _ => model_manager.load_from_string(
                        d,
                        tex_manager,
                        world,
                        bundle_id,
                        path,
                        loggy,
                        debug,
                    ),
                },
                // No GPU: no mesh, but still register the skeleton.
                _ => register_skeleton_source(
                    &model_manager.rig,
                    file_name,
                    path,
                    buffer.map(|b| b.as_slice()),
                    loggy,
                ),
            };
        } else if ext == "png" {
            match device {
                Some(_) => {
                    loggy.log(
                        LogType::Texture,
                        &format!("loading {} as png image", file_name),
                    );
                    match buffer {
                        Some(b) => tex_manager.load_tex_from_buffer(
                            world,
                            &file_name.to_string(),
                            &b,
                            bundle_id,
                            None,
                            loggy,
                        ),
                        _ => tex_manager.load_tex(world, path, bundle_id, None, loggy),
                    }
                }
                _ => {}
            };
        } else {
            loggy.log(
                LogType::ConfigError,
                &format!(
                    "unknown file {} with type {} at path {} which is {}",
                    file_name,
                    ext,
                    path,
                    "png".eq_ignore_ascii_case(ext)
                ),
            );
        }
    }
    Ok(())
}

pub fn open_dir(s: &str) {
    let p = determine_path(Some(s));
    let p2 = if p.exists() { p } else { determine_path(None) };
    open_dir_from_path(&p2);
}
pub fn open_dir_from_path(p: &Path) {
    use std::process::Command;
    let _ = Command::new("open").arg(p).spawn();
}

pub fn get_logo() -> Vec<u8> {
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

    // A build with its game compiled in only shows this between loads: "no
    // signal". Any other build starts here and needs a way to be given a
    // game, which is the console app: drop a file on it, or click it for the
    // file dialog.
    #[cfg(all(feature = "include_auto", not(feature = "studio")))]
    {
        include_bytes!(concat!("..", sp!(), "nil.game.png")).to_vec()
    }
    #[cfg(not(all(feature = "include_auto", not(feature = "studio"))))]
    {
        include_bytes!(concat!("..", sp!(), "logo.game.png")).to_vec()
    }
}
pub fn load_img(str: &str, loggy: &mut Loggy) -> Result<DynamicImage, image::ImageError> {
    let text = Path::new("assets").join(str).to_str().unwrap().to_string();
    //Path::new(".").join("entities");
    load_img_nopath(&text, loggy)
}

pub fn load_img_nopath(str: &str, loggy: &mut Loggy) -> Result<DynamicImage, image::ImageError> {
    loggy.log(LogType::Texture, &format!("loading image {}", str));

    let img = image::open(str);

    // The dimensions method returns the images width and height.
    //println!("dimensions height {:?}", img.height());

    img
}

pub fn load_img_from_buffer(buffer: &[u8]) -> Result<DynamicImage, image::ImageError> {
    let img = image::load_from_memory(buffer);
    img
}

pub fn simple_square(size: u32, path: PathBuf, loggy: &mut Loggy) {
    let mut img: RgbaImage = ImageBuffer::new(size, size);
    let magenta = Rgba([255u8, 0u8, 255u8, 255u8]);
    draw_filled_rect_mut(
        &mut img,
        imageproc::rect::Rect::at(0, 0).of_size(size, size),
        magenta,
    );
    match image::save_buffer_with_format(
        path,
        &img,
        size,
        size,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    ) {
        Err(err) => loggy.log(
            LogType::TextureError,
            &format!("could not save example image: {}", err),
        ),
        _ => {}
    }
}

// fn process_image_asset(path,file_name,buffer:Option<ec<u8>>){
//     // walk files, is device
//     log(format!("loading {} as png image", file_name));
//                                 crate::texture::load_tex(&path);
//     //unpack

//                                 log(format!("loading {} as png image", file_name));
//                             crate::texture::load_tex_from_buffer(&file_name.to_string(), &item.1);

// }

// pub fn get_file_name(str: String) -> String {
//     let path = Path::new(&str);

//     match path.file_stem() {
//         Some(o) => match o.to_os_string().into_string() {
//             Ok(n) => n,
//             Err(_) => str,
//         },
//         None => str,
//     }
// }

// fn log(str: String) {
//     crate::log::log(format!("📦assets::{}", str));
//     println!("📦assets::{}", str);
// }
pub fn make_codex_file<'a>(
    command_map: impl IntoIterator<Item = (&'a String, &'a (String, String))>,
) -> String {
    let mut s = get_codex_version_string()
        + "
---@diagnostic disable: duplicate-doc-field, missing-return
---@meta

---@class mouse
---@field x number
---@field y number
---@field dx number delta x
---@field dy number delta y
---@field m1 boolean mouse 1
---@field m2 boolean mouse 2
---@field m3 boolean mouse 3
-- @field scroll number scroll delta
---@field vx number unprojection x
---@field vy number unprojection y
---@field vz number unprojection z
---@return mouse

---@class attributes
---@field resolution number artificial resolution
---@field lock boolean
---@field fog number 0 is off
---@field fullscreen boolean
---@field mouse_grab boolean
---@field size integer[] width, height of window
---@field title string
---@field gui_px number one gui pixel is this many logical (CSS, dp) pixels: a bigger window, a finer gui, never coarser than 320x240; 0 (default) keeps 320x240
---@field crisp boolean on unless set false: gui pixels cover a whole number of window pixels, all the same size; the last row and column may be cut short (the app's, an overlay can't set it)
---@field gui_scale number read only: window pixels a gui pixel
---@field cell integer read only: window pixels a cell of the CRT, 1 with it off
---@field modernize boolean must be false or 0 for the remainder to work
---@field warp number 0 to 1: how far the CRT bends the picture
---@field noise number 0 to 1: static, colour drift and a rolling band
---@field glow number 0 to 1: light spilling round bright things and onto the CRT's frame
---@field gain number the CRT's brightness, 1 is as it comes
---@field inset {top:number, right:number, bottom:number, left:number} read only: window pixels the system draws over at each edge (status and navigation bars); 0 on desktop
---@field scale number read only: physical pixels a logical one (dp)
---@field form string read only: the kind of screen, desk, phone or tablet
---@field touch boolean read only: fingers first, true on a phone or tablet

---@class cam_params
---@field pos number[]? x, y, z
---@field rot number[]? azimuth, altitude
---@field ortho (number|boolean)? orthographic half-height in world units; 0 or false for perspective

--- @class model_data
--- @field t (string|string[])? texture asset(s)
--- @field q number[][]? quads
--- @field v number[][]? vertices
--- @field u number[][]? uvs
--- @field i integer[]? indices

--- @class entity
--- @field x number x position
--- @field y number y position
--- @field z number z position
--- @field rx number rotation x
--- @field ry number rotation y
--- @field rz number rotation z
--- @field vx number velocity x
--- @field vy number velocity y
--- @field vz number velocity z
--- @field flipped number texture flip x axis
--- @field scale number uniform scale factor 1 is 100%
--- @field offset number[]? x, y, z position to offset model
--- @field id integer assigned by engine, used for destroying
--- @field tex string texture asset
--- @field asset string model or blocked texture asset
--- @field anim fun(self:entity,animation:string,force?:boolean) change animation, force marks change even if already playing
--- @field kill fun(self:entity) destroy entity

--- @alias gunit number | integer | string
--- @alias rgb number[] | integer[] | string | integer

--- @class image
--- @field line fun(self:image, x:gunit, y:gunit, x2:gunit, y2:gunit, rgb?:rgb) draw line on image
--- @field rect fun(self:image, x:gunit, y:gunit, w:gunit, h:gunit, rgb?:rgb) draw rectangle on image
--- @field rrect fun(self:image ,x:gunit, y:gunit, w:gunit, h:gunit,ro:gunit, rgb?:rgb) draw rounded rectangle on image
--- @field text fun(self:image, txt:string, x?:gunit, y?:gunit, rgb?:rgb) draw text on image
--- @field img fun(self:image, im:image, x?:gunit, y?:gunit) draw another image on image
--- @field pixel fun(self:image, x:integer, y:integer,rgb?:rgb) draw pixel directly on image
--- @field clr fun(self:image) clear image
--- @field fill fun(self:image, rgb?:rgb) fill image with color
--- @field raw fun(self:image):integer[] image return raw pixel data
--- @field copy fun(self:image):image clones to new image

--- @class connection
--- @field send fun(self:connection, data:string) send data to connection
--- @field recv fun(self:connection):string | nil receive data from connection
--- @field test fun(self:connection):string | nil test if connection is still alive, returns string for error, 'safe close' for no error
--- @field kill fun(self:connection) close connection


--- @type number ~3.1457
pi = nil
--- @type number ~6.2914
tau = nil
--- @type image image raster for the front screen
gui = nil
--- @type image image raster for the back screen or 'sky'
sky = nil

--- shorthand for gui:text
function text(...) end

--- shorthand for gui:line
function line(...) end

--- shorthand for gui:rect
function rect(...) end

--- shorthand for gui:rrect
function rrect(...) end

--- shorthand for gui:pixel
function pixel(...) end

--- shorthand for gui:blit
function blit(...) end

--- shorthand for gui:fill
function fill(...) end

--- shorthand for gui:clr
function clr(...) end



";
    for (_name, (desc, examp)) in command_map {
        s += &format!("-- {}\n{}\n\n\n", desc.trim(), examp.trim());
    }
    s
}

#[cfg(test)]
mod chip_header_tests {
    use super::parse_chip_header;
    use std::io::{BufReader, Read};

    fn parse(src: &str) -> (Option<(u8, u8)>, String) {
        let mut r = BufReader::new(src.as_bytes());
        let header = parse_chip_header(&mut r);
        let mut rest = String::new();
        r.read_to_string(&mut rest).unwrap();
        (header, rest)
    }

    #[test]
    fn valid_header_is_parsed_and_consumed() {
        // 0x21: high nibble 2 = R30, low nibble 1 = Slot.
        let (header, rest) = parse("--! 0x21\nprint('hi')\n");
        assert_eq!(header, Some((2, 1)));
        assert_eq!(rest, "print('hi')\n", "the header line must not reach Lua");
    }

    #[test]
    fn no_header_leaves_the_buffer_untouched() {
        let (header, rest) = parse("print('hi')\nprint('bye')\n");
        assert_eq!(header, None);
        assert_eq!(rest, "print('hi')\nprint('bye')\n");
    }

    #[test]
    fn malformed_header_falls_back_cleanly() {
        let (header, rest) = parse("--! not_hex\nprint('hi')\n");
        assert_eq!(header, None);
        assert_eq!(
            rest, "--! not_hex\nprint('hi')\n",
            "a malformed header line must not be eaten"
        );
    }

    #[test]
    fn zero_byte_maps_to_r00_and_lcd() {
        let (header, _) = parse("--! 0x00\nprint('hi')\n");
        assert_eq!(header, Some((0, 0)));
    }

    #[test]
    fn out_of_range_nibbles_fall_back_to_zero() {
        // 0xFF: neither nibble is 1 or 2, so both fall back to 0.
        let (header, _) = parse("--! 0xFF\nprint('hi')\n");
        assert_eq!(header, Some((0, 0)));
    }

    #[test]
    fn ordinary_comment_is_not_mistaken_for_a_header() {
        let (header, rest) = parse("-- codex 1.0.0\nprint('hi')\n");
        assert_eq!(header, None);
        assert_eq!(rest, "-- codex 1.0.0\nprint('hi')\n");
    }
}
