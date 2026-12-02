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

It has its size as `c.w`, `c.h` and `c.d`, and one method:

- `c:save(path)` writes it as a `.chunk` file, relative to the game folder
  like `io.set`, and returns whether it landed. Without file access it returns
  false. Save into `assets/` and the game loads it by name from then on.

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
