## chnk

_a box of tiles as a value_

```lua
---@type fun(region:table):chnk
---@type fun(x:integer, y:integer, z:integer, w?:integer, h?:integer, d?:integer):chnk
---@type fun(name:string):chnk|nil
function chnk(...)
```

A `chnk` is a box of tiles you can hold in a variable: build one, copy one out
of the world, or load one that ships with the game, then put it down anywhere
with `tile(chnk, x, y, z)`. It can be any size and sits anywhere; it has
nothing to do with the world's own storage chunks. Three ways to get one:

- `chnk(region)` builds it from the same nested table `tile` takes (a row, rows
  as `[y][x]`, or layers as `[z][y][x]`; see [tile](#tile)). The world isn't
  touched. Cells that are `false` or missing stay holes: placing the chunk
  leaves the world alone there. `''` cells clear what they land on.
- `chnk(x, y, z, w, h, d)` copies the box `w` by `h` by `d` (each 1 if left
  out) whose lowest corner is `x,y,z` out of the world. Empty cells are copied
  as cleared, so placing it puts back exactly what was there. Not on the web
  yet.
- `chnk('cave')` gets `assets/cave.chunk`, loaded with the game's other
  assets (and packed with them into a `.game.png`). `nil` if there's none.

It has its size as `c.w`, `c.h` and `c.d`, and two methods:

- `c:save(path)` writes it as a `.chunk` file, relative to the game folder
  like `io.set`, and returns whether it landed. Without file access it returns
  false. Save into `assets/` and the game loads it by name from then on.
- `c:list()` returns every filled cell as `{x, y, z, name, rot}`, with
  `x, y, z` counted from the chunk's low corner (0, 0, 0). Holes and cleared
  cells are left out. It's how to look inside a chunk: to draw a map of it,
  count its tiles, or find a door.

The file is small: tile names are stored once and runs of the same tile take a
few bytes however long, then the whole thing is compressed. A flat 32x32 floor
is under 32 bytes.

```lua
-- stamp a hut around the map
local hut = chnk({
  { { 'wood', 'wood', 'wood' }, { 'wood', false, 'wood' }, { 'wood', 'wood', 'wood' } },
  { { 'thatch', 'thatch', 'thatch' }, { 'thatch', 'thatch', 'thatch' }, { 'thatch', 'thatch', 'thatch' } },
})
tile(hut, 0, 0, 1)
tile(hut, 10, 4, 1)

-- keep what the player built, and ship it with the game
local built = chnk(-16, -16, 0, 32, 32, 8)
built:save('assets/town.chunk')

-- next time
tile(chnk('town'), -16, -16, 0)
```

The rotation argument of `tile` doesn't turn a chunk; each cell keeps its own.
An entity's grid takes one too: `ent:tile(chnk, x, y, z)`.

### Where it came from

A chunk copied out of a world knows its low corner: `c.x`, `c.y` and `c.z`
are where it was copied from, so `tile(c, c.x, c.y, c.z)` puts it back. They
are `nil` for one built from a table or loaded from a file.

### In an overlay: app.chnk

An overlay reads and writes the tiles of the app it's opened over with
`app.chnk`, the same way `chnk` and `tile` work on its own world:

```lua
---@overload fun():chnk|nil
---@overload fun(x:integer, y:integer, z:integer, w?:integer, h?:integer, d?:integer):chnk
---@overload fun(c:chnk, x:integer, y:integer, z:integer):integer
---@overload fun(c:chnk, path:string):boolean
function app.chnk(...)
```

- `app.chnk()` copies every tile the app has placed right now, the smallest
  box that holds them all, with its low corner as `c.x`, `c.y`, `c.z`. `nil`
  when the app has no tiles.
- `app.chnk(x, y, z, w, h, d)` copies one box of the app's world.
- `app.chnk(c, x, y, z)` puts a chunk into the app's world, live: the app sees
  the tiles at once, as if it had placed them. Its holes leave the app's
  tiles alone and its cleared cells empty them. Returns how many cells it set.
- `app.chnk(c, path)` saves a chunk as a `.chunk` file in the app's folder,
  and returns whether it landed. Save into `assets/` and the app loads it as
  `chnk('name')`. A packed app has no folder, so this refuses.

A tile name only draws in the app's world if the app knows it: one of the
app's own textures or models (`app.names()`), not one the overlay made.
The tile editor (Ctrl+T) is built on these.

```lua
local all = app.chnk()
if all then
  -- into the app's folder (c:save would write into the overlay's own)
  app.chnk(all, "assets/level.chunk")
end
app.chnk(chnk({ "grass" }), 4, 2, 0) -- one tile, placed in the app
```

Not on the web yet, like copying a box out of a world.
