## UNRELEASED

- **`lens(f)`: shaders in Lua.** The gpu runs `f` for every pixel of the finished picture: `lens(function(p, pic) return vec3(1, 1, 1) - pic(p) end)`. It is ordinary Lua (numbers, vectors, `if`, loops, your own global functions) turned into WGSL. The globals it reads keep up as they change, with nothing rebuilt, and saving one in the source editor shows it at once. What a gpu can't do is an error that says so. See `guide/lens.md`, and `chor debug/lens` for six to try
- **Guis are crisp unless an app says otherwise.** `attr{crisp}` is on by default; `attr{crisp=false}` stretches the gui to the window as before
- **The CRT has four settings, 0 to 1 (`gain` to 4): `attr{warp, noise, glow, gain}`**, in place of `curvature`, `flatness`, `glitch`, `bleed`, `dark`, `low` and `high`, which now print the new name. The glow is new: bright things spill light, and the frame is lit by the colours at the picture's edge. The picture is about as bright as the LCD's, where it used to be much darker, and it takes 4 texture reads a pixel, not 10. See `MIGRATION.md`
- A hosted instance's gui is laid out for its own size from the first frame: it was sized for a 1280x960 window until something resized it. A window too short for the console no longer panics
- **Pixels that line up.** `attr{crisp=true}` makes every gui pixel a whole number of window pixels: the gui used to stretch to the window, so some of its columns and rows came out wider than others. `ent.crisp = n` does the same for a sprite in the scene, each texel n window pixels square, drawn over the finished frame rather than through the scene's own resolution; `app.pick` and `hit.pick` hit the texel that is on screen. Both are off by default. `attr().gui_scale` is the window pixels a gui pixel. See `guide/attr.md` and `guide/entity.md`
- **Crisp works with the CRT on.** The tube's cells are now a whole number of window pixels (the nearest to `resolution` across) before it bends them, and crisp gui pixels and sprite texels are whole cells, so they curve and scanline evenly with the picture. The CRT reads the middle of each cell rather than the line between two, so its picture is a little cleaner, and the number of cells can differ slightly from `resolution`
- `attr().cell`: the window pixels each of the CRT's cells covers, 1 with it off
- With the CRT on, `mus()`, `touches()` and clicks follow the tube's curve: near a corner they used to land beside what was under the pointer
- Debug apps, run from the repo and in no build: `chor debug/monitor` (the CRT, with a warp slider and a crisp switch), `debug/light`, `debug/chip`, `debug/sound` and `debug/input`
- The tools and the apps in `apps/` use the new pieces: whole-pixel guis where they own the screen (the boot screen too), pointers exact over a crisp gui or a CRT, and names and source typed in the person's own keyboard layout. `?` opens the model editor's help
- `btn` and `abtn` see the bumpers, triggers (0 to 1 as they're squeezed), stick clicks and select, which were documented but never arrived
- `key("backspace")` and `key("delete")` work, as well as `back` and `del`
- `chip('r43')` shows its scene again: its fog hid everything past four tiles, and now starts at about sixty
- `attr{gui_px=}` no longer carries over into the next app
- **The image editor's (Ctrl+P) panel drags**, stays whole on screen (clear of a phone's bars, the gear and SAVE), and is smaller, with icons in place of words. The eraser swatch no longer drops off the palette
- **`hit.pick(x, y)`: any app ray-picks its own scene.** The entity or tile under the pointer (or a screen point), as the table `app.pick` gives an overlay. See `guide/pick.md`
- **`cin(true)`: the text that was typed**, as the system made it (layout, shift, key repeat), for a text field. `cin()` is unchanged. A host's `Input::Text` now reaches the cart this way while the console is closed
- `text` draws typographic punctuation as its keyboard spelling (dashes, curly quotes, `…` as `...`, bullets, arrows, odd spaces) instead of one wrong glyph for all of them
- `mod`'s line form also takes each segment as its own pair, and a longer list as a run joined end to end: `l = { { a, b }, { c, d, e } }`
- An app with no `assets/` folder loads (one that makes everything in Lua)
- For hosts: `Instance::rebuild(&HostGpu)` moves a running instance onto a new device after the host lost its own, with the cart's VM, entities and tiles kept; `Instance::set_resolution` (the scene's columns without a Lua call); and a `testing` feature with `Instance::wait_ready` for tests that raced the cart's `main()`. The README says which features a host should build with
- **The tools run on the web.** In the `wasm-ultra` build on a cross-origin isolated page the studio opens edit-chor, image-chor and the other tools over the cart (each in a worker of its own), with the cart's files held in memory: edit-chor reads and saves them, its save swaps the changed functions in, a reload runs what was saved, and every write is a `file` event on `<petrichor-64>` for the page to keep
- `mod(name, data)` no longer hangs the web worker the first time a name is used
- **On the web, natives that wait for the engine's answer get one** in the `wasm-ultra` build on a cross-origin isolated page (COOP/COEP, as `chor -w` serves): `attr()`, `chip()`, `mon()`, `hit.all/cell/grid`, `read`, `glb(path)` and the tools' `app.*` calls. They read nil there before. The worker waits on a SharedArrayBuffer the page answers in
- **The web build runs under any path, and a page drives it with the engine's own commands.** `<petrichor-64>` loads the worker, synth worklet and synth wasm from beside its module, so a site can serve the engine from `/engine/studio/`. `el.command(line)` runs a console line as if typed. `reload` on the web fetches the cart again and rebuilds the VM (it read a folder that isn't there). `new <name>` on the web fires a `new` event for the page to make the app, as petrichor64.app's `/new` does
- Typing a built-in console command on the web no longer panics ("No bundles loaded!")
- `chor new <dir>`: the console's `new` from the command line
- `just web-player-build`: the web build without the tools (about 7% smaller), for pages that only play; `just web-site <dir>` puts both builds in a site
- A touchpad tap clicks: its press and release often land inside one tick, and the button was only ever seen up. A press now shows as down for at least the tick that reads it (`Global::take_buttons`)
- **An open tool lives through the app's reload untouched.** Reloading the app (a save that changes top-level code, Ctrl+R) used to drop every model and repack every texture, the tools' included, and reset the camera, so the source editor's pane flashed while it rebuilt. Models now belong to the bundle that made them and only the reloaded one's go; tools' textures pack in their own region of the atlas that an app's repack leaves alone; a tool driving the view keeps its camera
- `--features kitchensink` builds again (the embedded web build broke on the overlay resolution)
- `chor pack` names a bundle's files relative to the game (`witch/assets/cat.png`), as sharing does. It used to store each file's full path on the packing machine, home folder and user name included, in every `.game.png` it made
- `chor pack` uses the engine's icon for a game with no `icon.png`, instead of failing
- **`app.tool(name, asset)`: one tool hands over to another**, opened on an asset, and returns the tool's name or `nil`. Tools are found by name, not from a fixed list: an overlay already loaded (built in or from disk; `model`, `model-chor` and `builtin:model` all match), else one built into this chor. The one found wakes (or opens) and hears `wake('open', asset)`. The source editor uses it for Shift+Enter on a texture or model name; the image editor opens a texture flat in its canvas, the model editor the app's nearest entity of that model. See `guide/tool.md`
- **A tool this chor doesn't have shows "no signal"** instead of only a console line: its key, its strip icon and `app.tool` all open a built-in stand-in naming what's missing. Any key or click dismisses it and the tool that was up comes back
- A gui layer that changes hands no longer keeps its last owner's frame: a tool that draws only in 3D, coming back after another, showed that one's gui over itself
- An overlay's `attr{resolution=N}` lasts only while that overlay is awake: the app's own resolution comes back when it sleeps or closes, and it never overwrites the app's. The source editor renders at the window's width while it's up, so its letters are sharp instead of squeezed through a 720-wide scene
- **The source editor (Ctrl+E) reads better on big windows**: letters sized for reading rather than stretched, the pane in the left half with the app turned into the right half, a slight tilt as you move through lines, Petrichor colour themes (F6), and `tex`/`mod` name hints
- **`hear(ch)`: the microphone, live, through a channel.** The default input device streams into channel `ch` as it's spoken, ahead of the channel's effects, so `crsh`, `grit`, `filt`, `echo`, `verb` and `fade` all apply to a voice. `hear()` stops it and releases the mic; so does loading another app. The input callback writes a lock-free ring and the mixer reads it ~30ms behind, resampling when the input and output rates differ. Gated by `Policy.mic` like `mic`. `sounds()` gains two values after the voices: the channel `hear` plays into (`-1` for none) and the mic's level. Use headphones: a live mic next to speakers feeds back. Native only for now
- **Ctrl+T: a tile editor over the running app.** [tile-chor](https://github.com/Auxnon/tile-chor) is built in like the other tools (and has a strip icon): it draws into the app's own tiles, live, one layer at a time across the axis the camera faces, and saves them into the app's `assets/` as a `.chunk`, a png of the tiles, or a png of the scene. It also runs on its own as a tile canvas with preset tiles and maps
- **`app.chnk`: an overlay reads and writes the app's tiles.** `app.chnk()` copies every tile the app has placed (the tight box, as a `chnk`), `app.chnk(x, y, z, w, h, d)` one box, `app.chnk(c, x, y, z)` puts a chunk into the app's world, and `app.chnk(c, path)` saves one as a `.chunk` in the app's folder. See `guide/chnk.md`
- A chunk copied out of a world knows where it came from (`c.x`, `c.y`, `c.z`), and `c:list()` gives its filled cells as `{x, y, z, name, rot}`
- **`snap(path)`: a png of the scene**, saved from the next frame with the gui layers left out (`app.snap` for an overlay, into the app's folder). See `guide/snap.md`
- `io.png(texture, path)`: `app.png` for an app's own folder
- `io.open()`: ask for a file with the system's own file dialog (the desktop's, or Android's document picker). What's chosen arrives at the app's `drop(path)`, as if it had been dragged in
- The console app a build starts on when it has no game asks for one when its console is clicked or tapped, as well as taking a dropped file. Builds without `studio` start on it too now (they showed "no signal")
- **A standalone player for Android** (`just android-player`): no game and no studio. Drag a `.game.png` or `.bin` onto it from another app, or tap the console to pick one. Android drags reach the studio build the same way. This needs a little Java (`android/Bridge.java`), compiled by build.rs and loaded from memory since the APK carries none. Type-checked and built in CI only: not run on a device yet
- `include_auto` no longer turns `studio` on, so a build with a game compiled in really has no gear, strip or editors unless `studio` is asked for too
- Packages built by GitHub Actions (`.github/workflows/packages.yml`): the Android studio APK, an Android player APK with one game baked in, the studio as a Linux AppImage, and the terminal `chor` as a Flatpak (`flatpak run com.makeavoy.petrichor64.tui <game dir>`). It runs on demand, and pushing a `v*` tag publishes the files as a GitHub release with that version's section of this file as the notes. `just appimage` and `just flatpak-tui` make the Linux ones locally
- `just android-apk` finds a JDK on Linux
- Calls by name between a host and its cart. The host calls any global function of the cart, with arguments, the way the engine calls `main` and `loop`: `Instance::call(name, args)` in Rust, `el.call(name, ...args)` on a `<petrichor-64>` element (`Engine.call`). They run in order before that frame's `loop()` (no polling), and a cart with no such global ignores them. `host.call(name, ...)` calls the host back (`Instance::calls()`, a `call` event with `detail` `{name, args}`). Arguments are strings, numbers, booleans or nil; names up to 256 bytes, 16 arguments and 64 KiB of string per call, 1024 queued per direction; gated by `host_messages` like `host.send`/`host.recv`, which are unchanged
- **Tiles by the region.** `tile(region, x, y, z, rot)` takes a nested table in place of a name and sets every cell in it in one call: a list of cells is a row along x, a list of rows adds y, a list of those adds z. A cell is a name, `''` to clear, `{name, rot}`, or `false`/missing to leave alone, so a region can be sparse and start anywhere. `ent:tile` takes the same. See `guide/tile.md`
- A single `tile()` no longer waits for the world thread to answer, which made it about four times cheaper. Reads (`istile`, `gtile`, `ftile`) still see every tile set before them
- **`chnk`: a box of tiles as a value.** `chnk(region)` builds one from the same nested table, `chnk(x, y, z, w, h, d)` copies one out of the world, and `tile(chnk, x, y, z)` puts it down anywhere (`ent:tile` too). `chnk:save(path)` writes a `.chunk` file: names stored once, runs of the same tile a few bytes, then compressed (a flat 32x32 floor is under 32 bytes). `.chunk` files in `assets/` load with the game, pack into `.game.png`, and are had by name with `chnk('cave')`. Copying out of the world isn't on the web yet
- **Saved game data: `stow(slot, value)` and `pull(slot)`.** A slot holds one value: numbers, strings, booleans, vectors, `chnk`s and tables of those. `chor` keeps a folder per game under the user's data folder (the app's storage on Android), one small compressed `<slot>.stow` file per slot, written beside itself and renamed over. For a host, `Policy::saves` says where: `SaveTo::Engine`, `Folder(path)`, `Host` (slots start as `Options::saves`, each `stow` is a `Request::Stow`; what `Policy::sandbox()` uses) or `Nowhere`. `Options` has a new `saves` field. On the web a save lasts the session only for now
- **Codex 4.0.0 "Asparagus".** The renames below are a clean break: the old names are gone, with no aliases. `MIGRATION.md` lists every change
- silt-lua 0.4.0: whole floats print with `.0` as in Lua 5.4 (`2.0`, not `2`), `local x = x` reads the outer `x`, `table.sort`, `os.clock`/`os.time`, hex and exponent number literals, table constructors past 255 entries, and `vec.ray_plane`/`ray_sphere`/`ray_box`/`ray_triangle`, `reflect` and `lerp` on vectors
- `tileset` is now `tset`, with the same arguments
- **`tile` reads and clears as well as sets; `gtile`, `istile`, `dtile` and `ftile` are gone.** `tile(x, y, z)` returns the name in a cell or `nil` (was `gtile` and `istile`), `tile(nil, x, y, z, w, h, d)` empties a box of any size and place, and `tile()` removes every tile (was `dtile`, which dropped a storage-aligned block and, despite its guide, never cleared everything). `ent:tile` takes the same forms. `ftile` is now `hit.ray(name, x, y, z, dx, dy, dz)` and returns the cell as a `vec3`, or `nil` (not an empty table) when it finds nothing; `tile` and `ent:tile` take a `vec3` in place of `x, y, z`, so the result goes straight back in. Its start can be an entity, a `vec3` or a table in place of `x, y, z`, and its direction a `vec3` or table; a direction that isn't whole numbers is a ray that visits every cell on the line. `ent:ftile` is now `ent:ray(name, from, dir)`, which takes its line in world space and follows the entity's position and rotation (a last `true` keeps it in the grid's own cells)
- **Drawing an image is `blit`.** `gui:blit(image, x, y, scale)` and the global `blit(image, x, y, scale)` replace the `img` method and the `img(image, ...)` shorthand, leaving `img` as only the call that makes an image
- **`tex('name')` works on the web.** The worker keeps its own copy of the textures, sent once at load and kept up with the cart's own `tex` writes, so reading a texture no longer comes back as a blank 1x1
- **Editing a texture sends only what changed.** An image that has a name (from `img('name', w, h)` or `tex('name')`) tracks the box it was drawn in, and writing it back under that name uploads that box alone, or nothing if nothing was drawn; a brush dab on a 256x256 texture used to copy and upload the whole megabyte. Whole-image writes also lost three intermediate copies, and on the web an existing texture no longer re-uploads the entire atlas. The image assumes nothing else wrote the texture meanwhile: `tex('name', image:copy())` sends all of it. See `guide/tex.md`
- **`tex`, `img` and `mod` read as well as write; `gimg`, `nimg` and `gmod` are folded into them.** `tex('name')` returns a texture's image (was `gimg`), `img(w, h)` makes a blank image (was `nimg`), and `mod('search')` lists the models whose names start with it (was `gmod`). New with them: `img(w, h, color)` starts filled, `img('name', w, h, color)` makes the image and registers it as that texture in one call, and an image from `img('name', ...)` or `tex('name')` remembers its name, so `tex(image)` writes it back (an image with no name is an error; `image:copy()` has none). `tex('name', image)`, `mod('name', data)` and `img(image, x, y)` (short for `gui:img`) are unchanged. The old three names are removed. See `guide/img.md`, `guide/tex.md`, `guide/mod.md`

## 0.5.0

- **A gear and a command strip, for working without a keyboard.** Studio builds show a small gear in the bottom right corner. Pressing it opens the console and a strip of icons along the bottom: the image, model, source and sound tools, and share. Pressing a tool puts the console and strip away and opens that tool; the backtick key brings the strip up with the console too. Share packs the open app into a `.game.png` or a `.zip` beside its folder. Builds without `studio` have neither, and the backtick opens the console alone as before
- **A studio for Android** (`just android-studio`): no game baked in, it starts at the console. The gear brings up the system keyboard, the strip rests on top of it, apps made with `new` live in the app's own storage (where `load` looks), and share copies the packed app to Downloads and opens the share sheet. `just android-apk <game>` now builds a player without the studio. Type-checked only: this has not been run on a device yet

- **Ctrl+E: a source editor over the running app.** [edit-chor](https://github.com/Auxnon/edit-chor) is built in like the image and model editors: the app's scripts on a pane floating in front of the camera, with plain or vim keys, highlighting and problems from the engine's own analysis, asset names and colours recognised in strings, and a move mode that drags entities and writes constant positions back into the source. The old `editor/` folder moved there
- **Saving reloads only what changed.** `app.swap(path, source)` writes a script and, when only function bodies changed, replaces them in place with silt's hot swap: globals, captured locals, entities and the camera are untouched, closures already handed out pick up the new body, and `main()` doesn't run again. Anything else reloads the app as before, and a script that doesn't compile is written but not applied
- silt moves to `beffd55`: `string.gmatch`, `t[6/2]` is `t[3]`, `[==[ long strings ]==]`, and a native can ask where it was called from. `make` uses that to stamp each entity with the file, line and column of the call that created it (`app.ents` reports them), so the editor's move mode knows which of two identical `make` calls an entity came from
- Fixed: Ctrl+R, `app.reload()` and the console's `reload` left `app.swap` comparing the next save against source the app was no longer running
- Overlay natives for editors: `app.lex` (semantic tokens) and `app.lint` (diagnostics) for a source string, `app.names` (the app's textures, models and sound files), `app.ents` / `app.put` (list and place the app's entities)
- `image:text(txt, x, y, rgb, cased)`: with `cased` true, `a`-`z` draw as the font's new lowercase glyphs instead of capitals. Off by default, so existing text looks the same
- Ctrl+N opens [sound-chor](https://github.com/Auxnon/sound-chor) as a built-in overlay. It was written as a standalone app and isn't adapted to sitting over another one yet
- **Petrichor64 as a library.** A host app can run the engine inside its own window: `petrichor64::Instance::new(&HostGpu, Options)` makes an instance on the host's wgpu device that runs one cart and draws into a texture of its own (`texture()`), takes input from the host (`input(Input)`, in the instance's own pixels), advances with `frame(now)` and draws with `render()`. Several run side by side (`cargo run --example two_carts -- cart-a cart-b`). Whatever a cart wants of a window (title, fullscreen, size, pointer grab, quit, clipboard) arrives as a `Request` the host grants or ignores. `chor` is now one such host: its winit window around a single instance
- `Policy`: what a cart may reach beyond its instance (network, files, clipboard, console, loading other carts, audio, the host channel). What's off isn't registered in Lua at all (`conn`, `io`, `sub`... are `nil`), and the main thread drops the commands too. `Policy::sandbox()` for a cart from someone else
- `host.send(str)` / `host.recv()`: a channel of strings between a cart and the app hosting it (`Instance::post` / `messages`)
- Carts load from memory (`Cart::Bytes`, a `.game.png`), with nothing written to disk; `petrichor64::pack(dir, out)` makes one
- wgpu 29 -> 30
- Skeletons and the animation clock are per instance (they were process-wide: two carts with a model of the same name shared a skeleton)
- Fix: the terminal build (`--no-default-features --features silt,render-tui,bin`) compiles again

- **A lost GPU comes back without losing the game.** When the browser reclaims a backgrounded tab's WebGL2 context, WebGPU loses its device, or a native driver resets, the engine stops drawing, gets a new device, and re-uploads everything from the copies it keeps: the atlas, the gui and sky rasters (a one-off `sky:fill` survives), models, tile chunks and entities. The VM keeps running throughout. It used to freeze on the purple clear colour (web) or exit (native). The page gets `petrichor-gpu-lost` / `petrichor-gpu-restored` events on `window`; a device that keeps dying is retried less often (1s, 2s, 4s... to 30s). Natively the restored device gets a fresh window (a new device on the old one hangs NVIDIA's Wayland driver). `CHOR_GPU_LOSE=secs` loses the device on purpose, for testing
- Fix (web): a GPU error no longer exits the engine; it's logged
- Fix: out of memory after a long time with no frames drawn (a Mac left asleep for hours running sound-chor). Uploads made while nothing draws (entity batches every Lua loop, uniforms) wait on the GPU queue for the next frame's submit, and with no frame they piled up for good: sound-chor gained ~600 GPU allocations every 5 seconds, roughly 800 MB an hour. The engine now sends them every tick a frame didn't

- `sounds(t?)`: what's sounding, as one flat number array a few ms old: the transport beat and bpm, each channel's peak level, every running sequence (id, channel, pass, step, a hit counter that ticks on each note, phase through its pass, state) and every voice (channel, lane, instrument, freq, level, oscillator/sample/sung, releasing). Pass the last result back to refill it without garbage. For live views like a sequence list that pulses on the beat. The audio thread publishes it with a `try_lock` every 256 frames and never waits on a reader. Native only for now (the web build returns an empty snapshot)
- `seq(nil, steps, cfg)` pushes: the sequence gets a fresh id (returned) and plays after the last sequence sent to its channel, so a song is a list of `seq(nil, ...)` calls. `at`, `after = id` or `after = false` (start now) opt out. `seq` returns the id either way
- `seq` cfg `bpm = n`: the sequence sets the tempo on its first beat (sequences without one keep whatever tempo they find); `bpm()` still changes it at once, over any sequence's
- Fix: changing `bpm()` while sequences played moved them to a different beat: speeding up fired every step between the old beat and the new one at once, slowing down went silent until the clock caught up. The transport now carries on from the beat it's on, for `cue` too
- `seq(id, steps, cfg)`: a sequencer on the audio thread. Steps (notes, chords, rests, sample hits, sung syllables with `say=`) play against the sample clock once, a counted number of times (`loop = 4`) or forever (`loop = true`); `after = id` chains one sequence onto the end of another, the same id swaps the pattern at the end of the current pass, `choke = true` cuts the last hit for chopped breaks. `seq(id)` / `seq()` stop
- `smpl(id, 'name', { from, to })`: bind a slice of a loaded sound (0..1), sharing the decoded buffer, so a break chops into slots
- `sing`: English vowels `ee`/`oo`/`ae` and the short vowels `ih`/`uh`/`eh`; `c`/`q`/`x`/`j` sound; consonants shrink to fit short syllables instead of hissing over them
- `sing`/`say=`: a sung note is as loud as an instrument note at the same volume (it was ~12 dB quieter than a saw, and sank in any mix). Games that turned their singing channel up to compensate will want to turn it back down
- `sing`/`say=`: a syllable's unvoiced onset (s, sh, f, t, k, p...) starts up to 60ms before its beat, so the vowel lands on the beat and the consonant keeps its length instead of being squeezed into a click; the syllable before closes toward it and fades as it starts
- Fix: every note played its voice twice in the sample it was released, a one-sample spike heard as a faint click at the end of each note (most audible on smooth sung vowels). A sung syllable carrying on the previous one's voice also no longer steps its filters when the pitch changes. `s`/`sh` swell in and thin out under the vowel instead of switching on and off like a valve, broader and ~4 dB quieter
- `sing`/`say=`: syllables join up like speech instead of beeping one at a time. A voiced syllable carries on the previous one's voice (no restart: the pitch slides over and the formants glide on from where they were); vowels slide out of and into each consonant's place in the mouth (p/t/k now differ by more than their noise); p/t/k are followed by a breath before the voice comes in, and h is that breath through the vowel; stops snap and decay, hisses swell in and fade out; a vowel closes as it reaches a final consonant
- `sing`/`say=`: the voice stops sounding whispered. Every vowel comes out equally loud at every pitch (they swung up to 10× as a melody moved, and high ee/oo nearly vanished); consonants sit 10–16 dB under the vowel instead of level with it; the glottal source is band-limited (no aliasing hiss); breath pulses with the voice; short syllables give consonants at most a fifth (onset) and a seventh (coda) of the note
- Fix: `fade(ch, secs, x)` stopped one step short of `x`, so `fade(ch, 0, x)` left the channel at full volume
- `CHOR_WAV=path` records the master bus to a WAV and `CHOR_MUTE=1` keeps the device silent meanwhile, for checking sound in tests without playing it aloud
- **Ctrl+M model editor overlay**: over any app that isn't `attr{lock=true}`, pauses it and opens [model-chor](https://github.com/Auxnon/model-chor), the polygon modeller, starting from the app's camera angle with a bare grid over the scene. Esc (with nothing selected) or Ctrl+M closes it and the app's camera comes back. Saves land in the app's `models/`, exports in its `assets/`. Built in with `studio` like the image editor: `MODEL_CHOR_DIR` / `MODEL_CHOR_REF`, and `chor --version` names the commit
- `app.drive(on)` (overlays): draw the scene through the overlay's own `cam`; the app's camera is kept and put back when it lets go or closes
- Fix: `key("tab")`, `key("home")`, `key("insert")` and the punctuation keys (`"lbracket"`, `"rbracket"`, `"."`, `","`, `"-"`, `"="`, `";"`, `"/"`, `"\\"`, `"'"`) were always false: they had names but nothing mapped the keyboard to them. They work now, and `cin()` includes them
- `studio` clones the editors into `./image-chor` and `./model-chor` (gitignored) on the first build and compiles those clones from then on, instead of fetching the latest `main` on every rebuild. `just editors` pulls them
- Model editor (Ctrl+M) edits the app's own tiles and entities: point at one and it's outlined, click and it opens in place with its textures (a tile's textured box, a `mod()` cube's six textures, a glb straight from its file, a sprite's quad), hidden from the scene meanwhile. SAVE AS writes it into the app as `assets/<name>.glb`/`.gltf` or a `scripts/<name>.lua`/`.silt` `mod()` call
- `app.mesh(hit)`, `app.hide(hit, on)`, `app.png(texture, path)` for overlays; `app.pick` also reports the thing's box (`x0`..`z1`), and an entity wins over a tile at the same depth
- `mod()` and `glb()` polygon form: `ft` gives each face its own texture and `fc` a uv per corner; `glb()` bakes the textures into the one image a glb carries
- Fix: a `tile()` placed right after `mod()` made its model drew the fallback texture instead of the model (a cube textured six ways came out as grey stripes)
- Fix: `lot()` from an overlay could attach one of the app's entities instead of its own, since entity ids are counted per VM. It only looks in the caller's bundle now
- `atan2(y, x)`: the angle of a point from the +x axis, in radians (-pi to pi). Games no longer need their own fitted version for facing and aiming
- **Ctrl+P paint overlay**: over any app that isn't `attr{lock=true}`, pauses it, lets you click a mesh, sprite or tile and paint its texture in place, with a tool panel floating beside it in 3D and a zoomed pixel canvas mode. Built into the engine with the `studio` feature
- Paint overlay: a dithered frame while it's open, and a SAVE button (lower right, once something's painted) that confirms, then writes the edits back into the app's image files. `app.source`/`app.save` for overlays
- Paint overlay: the SAVE button says when edits can't be saved (`CAN'T SAVE`, `SAVE 2 (1 CAN'T)`), and a packed game shows READ ONLY from the start
- Paint overlay: NEW (panel button, or N) gives the focused thing a fresh image, 16x16 or its sheet's tile size, starting from how it looks now. A mesh is unwrapped onto it; saving writes `assets/name.png`, or `assets/name.glb` (mesh with its new uvs) for a mesh
- `unwrap(mesh, {w, h, pad, mode})`: lay a mesh's triangles flat onto an image, for passing straight to `mod()`. Overlays also get `app.info`, `app.texinfo`, `app.newtex`
- `chip('r43')` filters textures the way the N64 did, 3-point instead of bilinear: magnified texels smear into diamonds instead of round blobs
- Fix (web): `chip()` and `mon()` did nothing in the browser (the worker dropped them), and asking for the current one always said r00/lcd
- Web: the game fills its container (`#petrichor64-root`, `<petrichor-64>`, or the page) instead of a fixed 640x548 box, and its render size follows when the container resizes. Size it by sizing the container
- Fix (web): the engine didn't start until the first mouse move or key press after the page loaded, and a resize during startup was lost, leaving the picture stretched
- Web: `?lat` on the page URL measures key-to-sound latency per stage (`web/latency.js`; numbers in PLAN.md)
- `apps/synth` moved to its own repo, [sound-chor](https://github.com/Auxnon/sound-chor) (history kept), to grow into a sound-making tool. It's a standalone app for now, not built into `chor`: `chor ~/projects/sound-chor`
- The image editor (the paint overlay) moved to its own repo, [image-chor](https://github.com/Auxnon/image-chor). `studio` builds fetch its latest `main` and compile it in; `IMAGE_CHOR_DIR` builds a local checkout instead, `IMAGE_CHOR_REF` picks another branch or commit, and `chor --version` names the commit built in
- glbs the engine wrote itself keep their image saveable: painting one and saving rewrites the glb
- Overlay `app.*` additions: `pick` (what's under the pointer, down to the texture and texel), `pause`, `view` (the app's camera and the pointer ray), `colors`, `project`, `close`
- `attr{front=true}`: a bundle's entities draw over the scene instead of inside it
- Entity `unlit` field: draw at the texture's own colours, no lighting or fog
- Image `get(x, y)` reads a pixel back; `img(src, x, y, scale)` zooms; `copy()` now actually returns the copy
- `tex()` on an existing texture uploads just that texture's atlas slot, not the whole atlas
- Opening an overlay no longer resets the app's sounds or unlocks it
- `CHOR_SNAP=prefix CHOR_SNAP_AT=frames` saves frames to PNG, for testing on a locked or headless session
- `chor` with no display (e.g. over SSH) says so and suggests `chor -t <game>`, instead of exiting silently
- `bin-tui` feature and `just install-tui`: a terminal-only `chor` (~5MB), installed beside the normal one as `chor-tui`
- Terminal mode: sound works (it was never started, so the first `instr()` broke the app's `main()`), engine output and Lua errors show in a strip under the picture instead of scrolling over it, fps counter fixed

- Public repo! More documentation!
- `No signal` app as basic runtime default
- io.get and io.set to load and save utf8 to local file
- io.copy to push content to clipboard
- trying to paste in an app passes content to the `drop` function if it's defined
- Fixed bad irnd math now preferring a standard library function
- Ability to map a color via color mask with the fill command on an image
- Nil console returns at least give a ~
- Copy command on ents
- Initial work to get alternative Lua runtimes working to allow for different build targets
- A large portion of string cloning reduction passing string readers buffer refs directly
- New lua library: Piccolo

## 0.4.0

- New `conn` command to make a tcp connection to an ip or address! Very early version only works with sending strings with a carriage return indicating termination. Should work with a ping pong server if you check for '\r'. More to come!
- Headless binary now available for server like setup without a render pipeline. Just have an app run on init
- In accordance with shorthand command names: `spawn` is now `make`, `mouse` is now `mus`, `button` is now `btn`, `analog` is now `abtn`, `sound` is now `note`, `silence` is now `mute`, `model` is now `mod`, `lmodel` is now `lmod`, `group` is now `lot`. `subload` is now simply `sub` (Would someone mistake a subprocess command as subtract? Time will tell. ), `overload` is now `over`, `input` is now `cin`, `dchunk` and `dtiles` are now merged into a single method `dtile`.
- `log` which acts like `print` which it also overrides, is now called by `cout` so no one is confused thinking it's logarithm. Is it worth saving a single character? Yes. `print` still works too.
- `print`/`cout` now works with variable number of arguments (including images and entities) as it normally should without having to concat first. `print('test',1,2)` yields _test, 1, 2_
- Added `pow` for exponents, `log` is now for base 10 logarithms as you'd expect
- `rou` to round a value instead of just floor or ceiling
- New notification system as a direct overlay for spammed errors. More usage coming soon!
- Much smaller error output, hopefully easier to read in console or notifications
- New system font!
- Testing a cross platform error popup, should work even if render pipeline fails.
- Text can now be colored!
- `gtile` command to get asset/texture at tile position, use for checking what's placed where
- Disabled "smooth" camera movement as it was ironically shaky
- Added bad quad data failsafes
- Models with quads can have optional uvs and indexes changed directly just like triangle based models. 4 UV coords per quad. Indexes still optional.
- Initial work for lighting systems, able to include normals in model data
- Mouse command has scroll delta `mus().scroll`
- Img raster can use pixel command to set individual pixels, not super efficient
- Bug prevented sky raster from updating at the same time as the main raster
- Major change to how image rasters are layered on to the draw target. Now uses the GPU for hella quick overlaying
- Adding a `draw` function to your app or game will be called every time the the windows resizes. Builtin debounce. This is useful if you don't desire to constantly redraw every loop
- Clearing sky raster actually works now too
- Corrected precision error with some math functions using 32 bit floats instead of 64 bit
- Camera now defaults to 0 azimuth like you'd expect
- `tex` function is now synchronous to prevent unexpected texturing behavior
- New example app is a little more fleshed out
- New window icon (on windows anyway)
- Codex 3.0

## 0.3.0

- First big update!
- Sound is on again, oops. Sound libraries were literally not included in previous versions. 🤦‍♂️
- Building inline models with quad arrays will smart unwrap provided texture assets to align to the first 2 vectors of a quad. A skewed quad will still align to this first segment and simply cut into the texture. It will assume aspect ratio for UVs coordinates from the larger of the xy axis to be 1 and the smaller a ratio of their lengths. It'll make more sense if you see it action. Inline models can also have UVs sent in directly if you're hardcore about it or not getting what you want.
- Changed entity.tex to a smart field, not a function, to match up with other properties of an entity. Entities already smartly update the engine with their properties, so encapsulating a texture change into a function was unnecessary. Just say `entity.tex="new texture"`. Easy!
- entity.asset similarly allows changing the model of an entity, if none are found it will default to a blocked version of a texture of the same name ( assuming there is one ). This behavior matches how assets are provided in the spawn function. Keep in mind models will apply their own stored texture mapping when this is used, so if the texture is intended to be overriden you will want to set entity.tex to that new texture after setting the asset
- Codex updated with image userdata type information, all custom types are lowercase to match the aesthetic
- Any codex change like this that's not backwards compatible, no matter how small, means a version bump. Codex is now at 2.0.0 "avacado". The Codex naming is just for dev users to track more easily

## 0.2.4

- removed some unnecessary console printing
- ent offset for better rotation
- some codex bad params
- codex lsp diagnostics to allow lowercase globals
- auto game loader works with new console app

## 0.2.1 - 0.2.3

- various patches to get realease working with new test cases confirming or denying working status
- new render cycle immensely more performant then previous iterations, decoupled user input from renderer ( like it should have been )
- still forming a better system for distributing updates for each OS, initial local CI scripts

## 0.2

- first standalone release

## 0.1

- Only released bundled in the Potion Commotion game
