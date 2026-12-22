## attr

_set attribute_

```lua
---@type fun(table:table)
function attr(table)
```

Tweak monitor properties, lock mouse, disable console, etc. If there's a global attribute to be set to define, it's likely by this method. Attributes can be set by a number or a boolean. A boolean is interpreted as 1 or 0, and a number can be evalated as true if not 0, etc. Unless specified otherwise they are single values not arrays.

**Monitor**

- resolution: number - CRT screen resolution works off a single value to auto determine aspect ratio based on window size. Can differ from render pipeline's resolution. With the CRT on it is about how many cells the tube is across: each is the nearest whole number of window pixels, before the tube bends them (320 in a 1244 pixel window: 311 cells, 4 pixels each). From an overlay it holds only while that overlay is awake: the app's own comes back when the overlay sleeps or closes, or when it sets `resolution=0`. The source editor uses this to render at the window's own width, so its letters stay sharp.
- warp: number - how far the CRT bends the picture, 0 (flat) to 1. The pointer (`mus()`, clicks) bends with it
- noise: number - 0 to 1: static, red and blue drifting apart, and past about a half a band that rolls down tearing the lines. 0 is perfectly still
- glow: number - 0 to 1: light spilling round bright things, and onto the frame round the tube in the colours of the picture beside it. 0 costs nothing
- gain: number - brightness, 0 to 4; 1 is about as bright as the LCD
- modernize: boolean - swap out CRT for an LED monitor. The default; `warp`, `noise`, `glow` and `gain` need `modernize=0` (or a `mon`)

**Window**

- title: string - set the window's name
- fullscreen: boolean - fullscreen the window, can still be windowed again with ctrl/cmd + enter
- mouse_grab: boolean - First person style mouse grab, ungrabs while console is open
- size: integer[] - Integer array. Force the window to a certain size, this is logically based and not physically
- gui_px: number - one gui pixel is this many logical pixels (CSS pixels on the web, dp on Android), so a bigger window gets a finer gui (`gui.w`, `gui.h` follow); never coarser than the default 320x240. 0, the default, keeps 320x240 at any window size
- crisp: boolean - make every gui pixel the same size. The gui is normally stretched to fit the window, so where the two don't divide evenly some of its pixels come out a window pixel wider or taller than their neighbours. With `crisp` a gui pixel is the largest whole number of window pixels that still leaves at least the size it would have had, and what doesn't divide is cut off the last column and row. `gui.w` and `gui.h` are a little bigger than 320x240 to suit (a 1244x764 window: 415x255 rather than 390x240), so lay out from them. The app's to set; from an overlay it does nothing. With the CRT on a gui pixel is also a whole number of its cells, never less than one, so a coarse `resolution` can leave the gui smaller than its usual 320x240, and a cell of two or more pixels can make it a good deal finer. On by default, and back on when another app loads: `crisp=false` stretches the gui instead, for one laid out for exactly 240 rows, say. For a sprite in the 3D scene see `crisp` in [entity](#entity)

**Misc**

- lock: boolean - Prevent the console from being open, and the Ctrl+P / Ctrl+M / Ctrl+E / Ctrl+N / Ctrl+T tool overlays from opening. Technically an anti-cheat but probably not
- front: boolean - draw *this app's* entities after the rest of the scene, over a cleared depth buffer, so nothing in the scene can hide them. Meant for overlays, whose 3D panels should float over the app they edit rather than poke through its walls
- fog: number - sets a simple draw distance based fog that fades into the skybox raster

**Sound**

- lanes: integer[] - per-channel **polyphony**. A sound channel is a "track": it
  can sound several notes at once (a chord) up to its lane count. The array is
  positional — the 1st entry is channel 0, the 2nd is channel 1, … (channels are
  0-based, as in `note`/`fade`). So `lanes = {4, 3, 5}` gives channel 0 four
  lanes, channel 1 three, channel 2 five; channels you don't list keep the
  default (8). A chord plays across one channel's lanes, so its voice character
  (`vox`) and effects (`fade`) stay consistent. Different simultaneous
  timbres/singers = different channels.

**Reading**

Called with no table, `attr()` returns what the engine knows about the screen:

- `w`, `h`: integer - window size in physical pixels
- `aspect`: number - `w / h`, the aspect the 3D view is projected with (its vertical
  field of view is a fixed 45°), so a script can place things against the screen
  edges in 3D
- `gw`, `gh`: integer - the gui raster's actual size, which stretches with the
  window's aspect
- `os`: string, `hz`: number
- `scale`: number - physical pixels a logical one (a dp on Android): `w / scale`
  is the window's width in logical pixels, the measure of how big things look
- `gui_scale`: number - window pixels a gui pixel, a whole number unless `crisp=false`.
  The gui pixel under the pointer is `flr(mus().x * s.w / s.gui_scale)`; with
  `crisp`, `mus().x * gui.w` can be a pixel out near the right edge
- `cell`: integer - window pixels a cell of the CRT, before it bends; 1 with the
  CRT off. An entity's `crisp` is rounded to a whole number of these, so to
  know the size a crisp sprite comes out, pick a multiple of it
- `form`: string - `"desk"`, `"phone"` or `"tablet"`. A phone is a touch
  screen whose short side is under 600 logical pixels. With `aspect` (under 1
  is portrait) and `inset` it is enough to lay a screen out for a hand
- `touch`: boolean - fingers first: no hover, maybe no keyboard. True on a
  phone or tablet
- `inset`: table - `top`, `right`, `bottom`, `left`: how many of the window's
  pixels the system draws over at each edge, such as a phone's status bar and
  navigation bar. The game is still drawn under them, edge to edge; keep buttons
  and text inside. Zero on desktop. It changes when the phone rotates.

```lua
local s = attr()
local half_h = 0.41421356 -- tan(45° / 2): the view's half-height at distance 1
local half_w = half_h * s.aspect
```

```lua
local s = attr()
if s.form == "phone" then
	-- fewer, bigger columns: aim for letters about 9 logical pixels wide
	cols = flr(s.w / s.scale / 9)
end
```

```lua
local s = attr()
local top = s.inset.top / s.h -- the fraction of the screen's height under the status bar
```

```lua
attr({title="Your Game Or App Name Goes Here"})
attr{modernize=0} -- try default crt monitor settings
attr{modernize=0, warp=0.6, glow=0.8, noise=0.2} -- an old living room set
attr{fullscreen=true}
attr{fog=100.0}
attr{lanes={4,3,5}} -- channel 0: 4-note poly, channel 1: 3, channel 2: 5
```
