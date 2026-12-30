# Petrichor64 — notes for agents

Building a game or app *with* the engine (not changing the engine)? Read
`AGENTS.md`: the silt-safe Lua style, mesh/camera/picking recipes, and how to
playtest headlessly with a `TEST_HOOK` on a hidden monitor.

## Lua command naming (core `lua!` natives in `src/command.rs`)

Core Lua command names should be **3–4 letters**. This keeps the scripting API
terse and console-friendly (it's a fantasy-console engine).

- **Prefer a real word** at 3–4 letters: `cam`, `key`, `tex`, `note`, `tile`,
  `make`, `mute`, `lamp`, `fog`, `song`, `anim`, `attr`.
- **Fun / rootword shortcuts are fine** when they read well: `mus` = mouse
  (Latin *mūs*), `flr` = floor, `rnd` = random, `img` families, etc.
- **One noun, and the arguments say read or write**, not a `g`/`n` prefixed
  twin: `tex('name', image)` sets and `tex('name')` gets, `img(w, h)` makes,
  `mod('name', data)` sets and `mod('search')` lists (as `chnk` does). The
  old `gimg`, `nimg` and `gmod` are gone (Codex 4), with no aliases: the
  engine has one user, so a rename is a clean break plus a line in
  `MIGRATION.md` and a codex bump (`asset::get_codex_version_string`).
- If you genuinely can't find a good 3–4 letter name, make it **as short as
  possible and get the user's approval before adding it** — don't ship a long
  name silently.

New commands: add the `lua!("name", …)` native in `src/command.rs` **and** a
matching `guide/<name>.md` (the macro `include_bytes!`s it in debug builds, so a
missing doc fails the build).

Long names predating this rule (candidates to shorten with approval):
`chord`, `instr`, `sounds`, `touches`, `unwrap`, `mgrab`.

## Images can carry a texture name (`LuaImg::name`)

`img('name', w, h)` and `tex('name')` set it, and `tex(image)` writes the image
back under it. `image:copy()` drops it (`LuaImg::clone`). It lives on the Lua
thread only: nothing sends it to the main thread or the web worker, and an
image is never uploaded by drawing on it, only by a `tex` call.

A named image also tracks the box drawn in since it last went out under its
name (`LuaImg::touch`, `pending`, `sent_as`), and `command::push_tex` sends
just that box (`MainCommmand::SetImgPart`, `VmToHost::SetImgPart` on the web,
`TexManager::patch_texture` + `upload_rect`), or nothing. A new image method
that writes pixels must call `touch` (or `touch_all`), not set `dirty` itself,
or its edits never reach the texture. Uploads read their rows straight out of
the CPU atlas (`upload_rect`); don't crop to a temporary image first.

Drawing an image onto another is the `blit` method, with a global `blit` short
for `gui:blit` (the Lua patch at the end of `init_lua_sys`). `img` is only
the native that makes an image.

On the web `tex('name')` can't wait on main, so the worker keeps its own copy
of every texture (`texture::Mirror` in `Rig::textures`): main posts them all
once before the scripts (`HostToVm::Textures`), and `push_tex` applies the
VM's own writes to it. Textures main gains later by another route (a model
loaded after boot) are not in it.

## World axis convention

This engine is **Z-up**: x,y are the ground plane, z is height. (See
`compute_shade` in `shader.wgsl` — the hemisphere-ambient mix uses the
surface normal's `z` component as "up".) An example app building terrain
should place height along `z`, not `y` — mixing the two makes the world
render sideways.

## `tile()` accepts a bare texture, not just a model/asset name

`tile(asset, x, y, z, rot)` first looks for a model matching `asset`; if none
exists, it looks for a **texture** of that name and — if found — auto-builds
a cube tile textured with it on every face (see `guide/tile.md`). So a
terrain tile doesn't need a dedicated model or a call to `mod()`: registering
a texture with `tex(name, image)` and then calling `tile(name, ...)` is
enough. An asset that resolves to neither a model nor a texture still places
a cube, textured with the engine's fallback checker.

## Sound & audio (`src/sound.rs`, natives in `src/command.rs`)

Audio is a **native-only, non-default feature** (`--features audio`, pulls
`cpal`). All sound code and the sound `lua!` natives are `#[cfg(feature =
"audio")]`; the natives compile as no-op stubs otherwise (`init_lua_sys`
allows unused variables in a no-audio build for that reason; the default and
host builds compile with no warnings, so a new one is yours).

Architecture: a single cpal output stream owns all synth state on the audio
thread; the engine talks to it one-way over an `mpsc` `Sender<SoundCommand>`
(`core.singer`). The stream **outlives Lua reloads**, so state must be reset
explicitly — `SoundCommand::Reset` (sent from `async_load_app` on every load)
clears instruments, samples, the loaded-file bank, and all voices. If you add
persistent audio state, clear it in the `Reset` arm too.

- **Instruments and samples are keyed by integer id — keep it that way.** The
  mixer hot path is a fast index lookup (`FxHashMap<usize, …>`); do **not**
  move it to string keys. Names only exist in the load/bind staging.
- **`instr(id, spec, cfg?)`** — oscillator (waveform-name string) or additive
  (harmonic-amplitude table). **`smpl(id, data, cfg?)`** — sampler: `data` is
  either a PCM table (raw `-1..1`) or a **name string** binding a loaded file.
- **Envelope lives on the instrument, not the note** (keeps note/chord/song
  terse with `instrument` trailing). The `cfg` table on `instr`/`smpl` carries
  the ADSR (`atk`/`dec`/`sus`/`rel`) plus the type scalar (`wid` pulse duty /
  `base` sample pitch). A bare number `cfg` is the legacy scalar. Defaults
  reproduce the old fixed 4ms/12ms envelope. Parsed by `parse_sound_cfg`; the
  synth runs a per-voice ADSR state machine (`EnvStage`/`Voice::advance_env`).
- **Master bus**: `master_volume` into a `tanh` soft limiter (not a hard clamp),
  so single notes stay loud while dense polyphony compresses instead of clipping.
- **Waveforms** live in `WaveType` + `osc()`; **samples** go through
  `voice_out()` (pitch-resampled by `freq/base_freq`, linear interp, one-shots
  self-release). New sample buffers are loudness-matched via `normalize_pcm`.
- **Silt `Table`→`Vec` used to have a hash-order bug** (`to_vec` walked the
  hashmap). Fixed in silt PR Auxnon/silt-lua#16 — it now reads the 1..n sequence
  (`ipairs` semantics: stops at the first hole, ignores non-integer keys).
  The existing `getn(i)` loops for PCM/chord/song, and `ordered_list` in
  `command.rs`, are still correct and safe to keep.

### Loading sound files (`sounds/` folder)

Games may have a `sounds/` folder alongside `assets/`/`scripts/`. `.ogg` files
there are decoded at boot (pure-Rust `lewton`, no C deps), normalized, and
stashed in a name→PCM bank keyed by filename stem (extensionless, like
textures/models). `smpl(id, 'name')` binds one into an integer slot — the
string lookup happens once, at bind time, never in the mixer. Buffers are
`Arc`-shared so binding one file to several slots doesn't copy.

The engine only **decodes** ogg. Converting `.wav`/`.mp3` → `.ogg` is the job
of the separate **`oggify`** CLI crate (keeps the Vorbis *encoder*'s C
dependency out of the size-optimized engine binary). See PLAN.md → Sound System.

Wiring lives in `src/asset.rs` (`decode_ogg`, `load_sounds_from_dir`,
`load_sounds_from_buffers`) and the load funnel `command.rs::async_load_app`.
Directory games load from disk; packed `.game.png` games decode the bundled
`sounds/` entries in `asset::unpack` (whitelist `["assets","scripts","sounds"]`).
The packer (`collect_packable_sources`, used by `chor pack` and the share
button) bundles `sounds/*.ogg` and `assets/*.chunk` too; a packed game's
sounds and chunks load back (checked end to end). Bundle entries are named
relative to the game folder (`file_util::bundle_entry_name`).

## Meshes from tools: `mod()` polygon/line forms and `glb()`

Besides the `v`/`i`, `q` and cube forms, `mod()` takes a **polygon form** (`p`
points, `f` faces as **1-based** index lists, `fu` one uv per face) and a **line
form** (`l` endpoint pairs, `lw` width(s), `lu` one uv per segment), both built in
Rust by `gltf_io::MeshData::{from_polygons, from_lines}`, and both with an optional
`scale` (model vertices pack at 1/16 unit — build fine meshes larger and scale the
entity down). Use these for anything rebuilt often: Lua-side triangle generation
was ~10x slower. `glb(path, data)` writes the same tables (or `v`/`i`) as
`.glb`/`.gltf`, `glb(path)` reads one back; see `guide/glb.md`. The modeller that
drove these lives outside the repo at `~/projects/model-chor`.

## `mod()` and `tex()` don't wait for the main thread

They used to block on a rendezvous ack, which cost a full main-loop pass per call.
Commands from one Lua thread reach the main thread in order over one channel, so
a following `make()`/`mod()` already sees the result; the ack slot is now
buffered and unread. If you add a native that must observe main-thread state,
give it its own reply channel and wait on that — don't reintroduce the ack here.

## Parenting and skeletons (`lot`, `ent_manager::Tree`, `skeleton.rs`)

`lot` writes `parent`/`bone`/`wear` onto the child `LuaEnt` on the Lua thread;
there is no main-thread command and no ordering of the entity list. Each frame
`check_bundle_ents` builds every entity's own matrix, then `Tree` resolves
parents, bone frames (`Skeleton::attach`: joint origin, bind-pose axes), worn
poses (`Skeleton::worn`, by joint name) and `ik` on demand, memoized. On the web
these fields ride `EntLook`/`EntProps`; anything new that changes how an entity
is placed has to be added to `EntLook` or the mirror never hears of it. A pose
is `SkelState::pose(skel, now, world)`; `world` is needed because `ik` goals are
world points. `ent:bone()` on the Lua thread only knows the entity's own
matrix, so it's off for an entity that rides a parent.

## Function-scoped reload (`app.swap`)

`Core::app_swap` hands the old and new source of one script to the app's Lua
thread (`LuaTalk::Swap`), which calls silt's `hotswap_functions`: changed
function bodies are replaced in place (globals rebound with their upvalues
kept, nested prototypes redirected), and anything else comes back as "root
changed" with nothing run, which `app_swap` answers by reloading the app.
`Core::live_src` remembers what each script's VM is really running, since the
file on disk may be newer; `command::reload` clears it for the bundle.

The swap is given the script's file name as its chunk name, while the loader
names chunks by full path. `make` stamps entities with the file name only
(`LuaEnt::origin`, from `vm.call_site()`) so both agree.

silt's `hotswap` (no `_functions`) would rerun the file's top level over the
live globals instead of reloading. It isn't used: an app's `main()` wouldn't
run again, so entities and tiles made there would be stale.

`command::reload` (and so a `"root"` swap) drops only the reloaded bundle's
models (`ModelManager::owners`, `reset_bundle`) and repacks only the apps'
textures: an overlay's pack up from the bottom of the atlas
(`TexManager::overlay_pos`, `set_overlay`, `drop_overlay`) and keep their
slots, since a mesh's uvs are baked in. An overlay driving the view keeps its
camera (`soft_reset`). So an open overlay's 3D lives through the app's
reload untouched; don't reintroduce a global model or atlas reset there.

## Whole pixels (`src/crisp.rs`, `attr{crisp}`)

Two separate things. `attr{crisp}`, on unless an app sets it false, sizes the gui raster to
`ceil(window / n)` for a whole n (`Gfx::crisp_gui_size`) and `gui_fs_main`
shows only the part inside the window (`Core::gui_shown`, in `chip.yz`), so a
0..1 pointer position times the gui's size must also be scaled by `gui_shown`.
It is the app's alone: the raster is shared with its overlays.

`ent.crisp` sprites (`look.z`) are left out of the scene (`vs_common` throws
them past the far plane) and drawn from `crisp::quads`, before the gui: in the
post pass, or with the CRT on into the scene, so the tube bends them.
`crisp::rect` is the one place their rectangle is worked out: `pick.rs` uses it
too.

With the CRT on, the tube's cells are the grid. `Gfx::cell_px` is a whole number
of window pixels, the scene renders at a pixel a cell (`crt_size`, rounded up),
`monitor` reads it with `textureLoad`, and a crisp gui pixel is a whole number
of cells (`Gfx::crisp_px`). `Gfx::grid` has the sizes; the scene can reach past
the window by part of a cell, so its projection goes through `Grid::fit` while
`last_cam_matrices` stays the window's. `crisp::bend` is `bend` in
`crt.wgsl` in Rust, and `Instance::input` puts every pointer position through it
(`Core::glass`): change the two together (`crisp_lines_up_with_the_crt` in
`tests/host.rs` compares them).

The CRT is `src/shaders/crt.wgsl`, a module of its own (`post.rs`), with
`attr{warp, noise, glow, gain}` kept in range by `ScreenBinds::look`. `glow_fs`
first blurs the scene onto a target 112 pixels wide, which `monitor` reads once
a pixel for both the halo and the light on the frame; it's skipped at `glow=0`.

`debug/` holds apps for looking at the engine itself, run by path and never
built in (`chor debug/monitor`): `monitor` (the CRT's settings, crisp, resolution),
`light` (`lum`, `shdw`, `fog`, `gour`), `chip`, `sound`, `input` and `lens`. All but
`monitor` share `kit.lua` (buttons, sliders), a copy in each: change them
together.

## Shaders in Lua (`lens`, `src/lens.rs`)

`lens(f)` compiles a Lua function to WGSL on the Lua thread, and silt does it
(`silt_lua::wgsl`, its `wgsl` feature): don't translate bytecode here. The
engine's side is `OPTIONS` (what a lens is handed, and each engine function it
may call, by Lua name and argument types) and `HEAD`/`FOOT`, the module around
silt's functions. A new function for lenses is a line in `OPTIONS` and a WGSL
function in `HEAD`; an engine name that is a `math` function is an `alias`.
`the_gpu_says_what_lua_says` runs every case in the VM and on the gpu and
compares; `the_debug_lenses_compile` (tests/host.rs) has the engine's own
globals. Numbers from outside are inputs (`Shader::read`), read after each
`loop()` by `tick`, which compiles again when `read` says the shader no longer
fits, or a script was swapped. Only text and numbers
reach main (`LensLook`, `VmToHost::Lens` on the web), kept in
`ScreenBinds::lens`, which every load resets; `Gfx::fit_lens` builds the
pipeline from it each frame it differs. The post pass then draws into
`Glass::target` and the lens onto the window, but not while the console is open.

## Overlays hand over and borrow resolution (`app.tool`, `Core::overlay_res`)

`app.tool(name, asset)` (`command::open_tool`) finds a tool by name
(`command::tool_key`: an overlay already loaded, built in or from disk, then a
built-in one this build has), sleeps the caller and calls the tool's
`wake('open', asset)`; a freshly loaded tool hears that right after `main()`,
before it has a camera. It returns the name, or nil. The tools are separate
apps a build may leave out, so never assume one exists: a missing one opens
the "no signal" stand-in (`open_nil_tool`, `src/nil_tool.lua`, `builtin:nil`)
from `app.tool`, the tool keys and the strip alike, and closing it wakes the
tool that was up (`Core::nil_return`). An
overlay's `attr{resolution}` goes to `Core::overlay_res`, not the app's
`crt_resolution`, and `Core::render_resolution` uses it only while that
overlay is awake (the render loop and the post pass's uniform both read it).

## Commands mean what they can on the web

Don't add web-only commands: give an existing one its web meaning.
`new <name>` on wasm is `Request::New` (the element fires a `new` event; the
site makes a project). `reload` (console, Ctrl+R, a page's `command`) sets
`Core::web_reload`, and the web `App` fetches the cart again and sends the
worker a second `Init`, which rebuilds its VM. `run_con_sys_single` answers
`reload` and the web's `new` before it looks for a bundle: on the web there is
none on main (the VM is in the worker), and the lookup panicked. A page runs
a console line with the element's `command(line)` (`Engine::command`). The
engine's files load beside its module wherever it's served
(`__petrichor64_base`, the worker's relative import), so a site can put the
studio and player builds under any path (`just web-site <dir>`). `chor new
<dir>` is `new` from the command line, which the site uses as its template.
See PLAN.md, "The web studio".

## What a native's command becomes on the web (`src/ask.rs`)

Natively a `MainCommmand` goes down a channel, and one that needs main's answer
carries a reply `SyncSender` its native blocks on. In the web worker
`command::Pitcher` is `ask::Pitcher`, whose `send` turns the command into what
it is there with `ask::cross`. That is one match over every command with no
`_`, so a new one doesn't compile until it's listed as one of:

- `asks`: main answers it. It is posted as an `Ask` (the command without its
  sender) after everything the VM sent before it (`worker.rs`, `Outbox`,
  `ask_main`), and the worker blocks in `Atomics.wait` on a SharedArrayBuffer.
  Main `build`s the command again with its own sender, sends it through
  `Core::update` like any other (`Core::web_ask`), and after the tick writes the
  answer into the buffer (`WorkerHandle::answer`); no loop is posted to a
  waiting worker. The reply type needs serde (a `&'static str` field takes
  `#[serde(with = "crate::ask::stat")]`), and the reply channel room for one
  (`sync_channel(1)`), as the answer is in it before the native reads.
- `tells`: main acts on it and doesn't answer (`app.close`, `app.pause`...).
- `posts`: it has a `VmToHost` of its own.
- `never`: it means nothing there, with the reason beside it.

A reply sender is dropped inside `send` unless it was answered, so a native's
`recv` always returns there and can't hang the worker. Keep that: don't queue
a `MainCommmand` in the worker to look at later.

Only the `wasm-ultra` build makes the buffer (`web_worker.rs`), and only on a
cross-origin isolated page (COOP/COEP). The drop-in `wasm` build must run from
a CDN with no isolation headers, so there every ask reads nil. So before making
something an ask, see whether the Lua thread can know it by itself: what it
needs can be shared through the `Rig`, as skeletons, chunks, saves, textures
and model boxes are. Then it works in both builds and waits on nothing.

## Tiles and names (`TileWorld`, `Mapper` in `world.rs`)

A bundle's tiles are a `TileWorld`: on a thread of its own natively, in the VM's
worker on the web (`WorldSender`, whose `send` answers on the spot there). The
same `TileWorld::answer` serves both; add a `TileCommand` there once. Its reply
channels need room for one.

Only the tile world hands out numbers, one a name, when a tile is first set by
it (`Names`). It doesn't know whether the name is a texture or a model, and
nothing tells it: main hears the names with the chunks that use them
(`TileChanges`: `WorldSync` on both platforms) and looks them up when it meshes
(`Mapper`), so tiles, textures and models may arrive in any order. A name that
gets its texture or model after its tiles marks the bundle `stale`, and
`refresh_stale` meshes it again once that frame. A model built again doesn't,
as a tool may do that every frame.

## Collisions (`hit.rs`, `collide.rs`)

`hit.all/cell/grid/pair` run on the Lua thread on every platform: over the
entities the VM made (`hit::Ents`), its tile world, and `hit::Boxes` in the
`Rig`, the models' sizes by name. `mod` puts its box in from the Lua thread;
`ModelManager` puts in those it loads from files, and the web posts them on
(`HostToVm::Boxes`). Anything else on main that builds a model an entity can
wear must call `boxes.set` too, or it collides as a sprite.

## The tools on the web (`web_vm.rs`, `file_util::web`)

On wasm `LuaCore::start` doesn't spawn a thread: it leaves its `LuaTalk`
channel in `lua_define::WEB_STARTED`, and `Core::pump_web_vms` (each tick,
before `update`) gives the bundle a worker and posts each `LuaTalk` as the
`HostToVm` that means the same. So a tool loads through `async_load_app` and
sleeps, wakes and closes through the native bundle code. Worker messages are
applied by bundle id (`Core::apply_vm_message(id, ..)`), so anything new there
must use the id, not 0. The cart is bundle 0 on main as well, with a closed Lua
line: its worker is still the web host's (`App` in lib.rs), which posts its
loop and holds it while a tool pauses the app or has the input.

The cart's files are mounted in memory (`file_util::web::mount`, by the bundle
0 name); every `*_scrubbed` file function uses them on wasm, and writes become
`Request::File`. `root::app_folder` is how a handler asks whether the edited
app's files can be written (a folder natively, mounted on the web): don't
check `is_dir()` directly. `app.swap` on the web is asynchronous
(`Core::web_swap`, `HostToVm::Swap`, `swap_done`); `reload` there drops bundle
0 by `soft_reset` and the host rebuilds the VM from the mounted files. See
PLAN.md, "The tools on the web", for what's left.

## The gear and command strip (`src/strip.rs`, `src/droid.rs`)

Studio builds draw a gear in the bottom right corner of the system gui layer
(the console's), and a strip of tool icons along the bottom while the console
is open. `strip.rs` is layout, hit testing and pixels with no engine in it
(unit-tested); the `impl Core` at its end holds the behaviour:

- `strip_press` is called from `Instance::input` for a left press or a finger
  landing, before the app's input state changes. True means the strip took it.
- `strip_tick` runs once a tick after `controls_evaluate`. The strip has no
  open flag of its own: it is out exactly when `global.console` is, so the
  backtick, a load closing the console and `Policy` all carry it along.
- The gui paints it at the end of `apply_console_out_text` and after
  notifications clear the layer; `get_console_size` keeps the console's rows
  above it.

What needs a window or a phone goes out as a `Request`: `Keyboard(bool)` and
`Share { path, mime }`. On Android `App::grant` answers them through
`droid.rs`, which is JNI into the framework (the app is a `NativeActivity`
with no Java of its own): the input method manager, the IME's window inset
(`strip.keyboard_px`, polled while the console is open), and a copy into
MediaStore Downloads followed by an `ACTION_SEND` chooser. `droid::home()` is
the app's external files folder; `android_main` makes it the working directory
and `asset::set_app_home`, so `new` and `load` use it.

Two things only reach a Java object: a drag from another app (a View's drag
listener) and the document picker's answer (`onActivityResult`). The APK has
no dex, so `android/Bridge.java` is compiled by build.rs (`javac` + `d8` from
the SDK) into `OUT_DIR/bridge.dex`, embedded, and loaded at startup through
`InMemoryDexClassLoader`; its one native method, `onFile(path)`, is registered
from Rust. Both paths copy the content URI into the app's cache and queue the
path, which `App` drains each frame into `Input::Drop`. With no SDK or JDK at
build time the dex is empty and both do nothing (a cargo warning says so;
`PETRICHOR_BRIDGE=require`, set in CI, makes it an error).

None of `droid.rs` has run on a device. It type-checks (`just check-android`),
and CI compiles the Java.

## The file dialog (`io.open`, `Request::Open`)

`io.open()` sends `MainCommmand::Open`, which becomes `Request::Open`. `App`
answers with native-dialog on a thread (inline on macOS) or `droid::pick()`,
and feeds the chosen path back as `Input::Drop`, so there is one way a file
arrives. It is gated on `Policy::load_apps`. The boot app (`apps/logo`, packed
to `logo.game.png` and embedded: repack it after editing, `tests/host.rs`
runs the packed copy) calls it when its console is clicked.

## Tile regions, chunks and saves (`chnk.rs`, `stow.rs`)

`tile` takes a name, a nested region table (`command::tile_batch`, sent as one
`TileCommand::Fill`) or a `chnk` userdata (`TileCommand::Place`). None of the
tile writes are answered by the world thread: commands from a Lua thread arrive
in order, so a read after them is already right. Don't add an ack back.

A `chnk` (`chnk::Chnk`, userdata `lua_chnk::LuaChnk`) is a box of any size
stored as runs over a name palette; `SKIP` cells are holes, `CLEAR` cells empty
what they land on. Its file form is `Chnk::encode` (`.chunk`). Bundled ones
are `.chunk` files in `assets/` (not a folder of their own, so the packer,
unpacker and web loader needed nothing new): the asset loaders decode them
into `Rig::chunks`, which the Lua threads already share, and on the web main
posts them to the worker (`HostToVm::Chunks`).

`stow`/`pull` (`stow.rs`) keep every slot of the running cart encoded in
`Rig::saves`, so `pull` never waits; `async_load_app` fills it
(`Core::open_saves`) for the cart itself, not for overlays. `stow` also sends
`MainCommmand::Stow`, and `Core::keep_save` writes the slot's file or pushes
`Request::Stow`, by `Policy::saves` (`host::SaveTo`). Not done: the web keeps
nothing between sessions (the plan is IndexedDB read before `Main` and posted
to the worker like chunks, written on `VmToHost` from the worker's `Stow`),
and `app.chnk` can't reach the app's tiles there, which are another worker's.

`tile` is also the reader and the eraser (`gtile`, `istile` and `dtile` are
gone): a number first reads a cell, `nil` with a size clears a box
(`command::clear_box`, a one-run `chnk` of `CLEAR` sent as a `Place`), and no
arguments clears everything. `ent:tile` takes the same forms on its own grid.
`ftile` became `hit.ray` and `ent:ftile` became `ent:ray` (world space in, a
grid cell out; a last `true` for grid space in). `hit.ray` reads its start
and direction with `command::point_arg` (three numbers, a `vec3`, a table, or
for the start an entity's position); a whole-number direction is the old
stepping search (`TileCommand::First`), anything else a ray whose cells are
worked out on the Lua thread (`world::cells_on_ray`) and checked in one
`TileCommand::Along`. Both return the cell as a `vec3` (`command::cell_value`), and
`tile`/`ent:tile` take a `vec3` wherever x, y, z go (`command::spread_point`
writes it out before the forms are told apart).

`app.chnk` is the overlay's door to the app's tiles: `MainCommmand::AppWorld`
hands the overlay's Lua thread the *app's* world sender once (kept, and
asked for again if that world has gone), and from then on it reads
(`Grab`, `TileCommand::Bounds`) and places (`Place`) on the world thread
directly, never through main. Textures are mapped per bundle's world, so a
name only draws in the app's world if the app registered it.

`snap(path)` sets `Core::snap_next`; the next `render_loop` leaves the gui
out of every pass and copies the post texture (scene and front pass, before
the CRT shader) out with `snap::record`, the same as `CHOR_SNAP`, then writes
it through `write_file_bytes_scrubbed`.

A debug build moves whole 32³ storage chunks (a quarter megabyte each) through
the stack when meshing; a test that places tiles needs a bigger stack than a
test thread's (see `tile_regions` in `tests/host.rs`).

## Built-in tools (`src/builtin.rs`, `build.rs` `editors`)

Only one overlay is awake at a time. A tool's key or strip icon puts it to
**sleep** and wakes it (`Core::sleep_overlay`, `wake_overlay`,
`Bundle::asleep`); opening another puts the rest to sleep. A sleeping overlay
keeps its VM but is left out of `layer_order` (so no gui layer, no entities
drawn), `input_owner` and `call_loop`, gives the view back (`drove`) and lets
go of the app's pause (`holds_pause`, `BundleManager::sync_pause`: the app is
frozen exactly while an awake overlay holds it). An overlay hears of both
ends: `Core::doze_overlay` runs its `doze(now)` global (`LuaTalk::Doze`), and
on its own key a `false` answer leaves it up (`Bundle::dozing`) until it calls
`app.doze()`, so it can animate out; `wake(why)` gets `'wake'` or `'reload'`.
Call `sleep_overlay` directly only where the overlay must not be asked. It closes for good by
`app.close()`, the console's `overlay off`, or when the app is left.

Ctrl+R (`command::reload`, a soft reset) keeps overlays; awake ones get their
`wake()` global called after it, sleeping ones when they wake, since a reload
drops their models. Leaving the app (quit, `quit(1)`, console `load`, `exit`,
`reset`, `new`) goes through `Core::may_leave(Leave)`: every overlay is asked
on its Lua thread (`LuaTalk::Close` runs its `close()` global, answered by
`MainCommmand::CloseAnswer`, never waited on), and the leave is kept in
`core.leaving` until none refuses. A refuser is woken to ask its question and
ends it with `app.close()` (the leave carries on, `Core::leave_step`) or
`app.stay()` (dropped). A new way out of the app must call `may_leave` first;
a new `Leave` variant needs an arm in `leave_step`. A second quit while one is
held goes through. A host's `Instance::load` and the boot-time loads don't ask.

image-chor (Ctrl+P), model-chor (Ctrl+M), edit-chor (Ctrl+E), sound-chor
(Ctrl+N) and tile-chor (Ctrl+T) are separate repos compiled in as overlays. Adding one is an entry in
`editors::ALL` (build.rs), a module and match arm in `builtin.rs`, a
`*_OVERLAY` constant and toggle in `command.rs`, and a key in
`controls_evaluate`. Only `scripts/` ships: no assets, no sounds.

## Scripts load in sorted order

`asset::get_script_items` sorts, so every file's top level runs in the same order
on every filesystem. Still, keep top-level code free of other files' globals
(compute those in `main()`): packed games and future loaders needn't sort.

## The engine is a library; `chor` is one host (`src/host.rs`, `src/instance.rs`)

`Instance` is the engine without a window: one cart, its VM threads, a `Core`.
A host hands it `Input`, calls `frame(now)` / `render()`, samples `texture()`,
and takes `requests()`. `App` in `lib.rs` is the winit host `chor` uses: it
translates `WindowEvent`s to `Input` and grants every `Request` (`App::grant`).
`examples/two_carts.rs` is a second host; `tests/host.rs` runs two instances on a
windowless device.

- **Nothing below `App` may touch a window.** `Gfx` has a `Target` (a window's
  surface, or a texture on the host's device) and no window calls: title,
  fullscreen, size, pointer grab, quit and clipboard are `Request`s
  (`core.requests`, `Gfx::request`). A new window-ish feature is a new `Request`
  variant plus an arm in `App::grant`.
- **Input goes through `Instance::input`**, not into `core.global` from `App`.
  Positions are the instance's own physical pixels.
- **No process-wide state for anything a cart can see.** Two instances share a
  process: skeletons and the clock live in `skeleton::Rig` on the `Core`. What's
  still process-wide: `gpu_loss.rs` (only `chor`'s own device is watched; a
  host's device is the host's to watch), `midi.rs`, and the synth's
  `SOUND_STATE` behind `sounds()`.
- **`Policy` is enforced by construction** in `init_lua_sys` (a forbidden global
  is never registered) and again by `MainCommmand::allowed_by` on the main
  thread. A new native that reaches outside the instance needs both.
- **A host calls cart globals by name** (`Instance::call`, the element's
  `el.call`; `host.call` the other way), riding the host channel and its
  `host_messages` policy. It is `call_global` on the cart's Lua thread
  (`LuaTalk::Call`), queued ahead of the next loop, so don't add a per-event
  native or dispatcher for host events: define a global. Arguments are
  `host::Arg` (nil, bool, number, string).
- **`host::Options` gets no new fields**: hosts write it out in full, so a
  field breaks every one of them. A new setting is a method on `Instance`
  (`set_resolution`, kept in `Global::host_resolution` through loads).
- `Instance::rebuild` is `Core::restore_gpu` on a `host_link`; `wait_ready`
  and the `MainCommmand::Mained` behind it exist only with the `testing`
  feature, which a host lists under dev-dependencies.
- Typed text (`Input::Text`) goes to the console while it's open, else to the
  cart with the keys as `LuaTalk::Text`, read by `cin(true)` from the Lua
  thread's `TYPED` and emptied after each loop. On the web the cart's has no
  Lua line on main, so it waits in `Core::web_typed` for `App` to post.
- `hit.pick` is `MainCommmand::AppPick` from a bundle that isn't an overlay:
  main then picks that bundle's own entities and tiles.
- A hosted instance's texture is remade at once on `resize` (the host
  re-binds it); a window's resize stays debounced.
- `Instance::new` is native-only: on the web the VM runs in a worker that `App`
  drives, and a page gets several engines by starting several module copies.
