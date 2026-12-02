## tile

_set, read or clear tiles_

```lua
tile(asset_name,x,y,z,rotation) -- set one
tile(x,y,z)                     -- read one: its name, or nil
tile(nil,x,y,z)                 -- clear one
tile(nil,x,y,z,w,h,d)           -- clear a box
tile()                          -- clear them all
```

What comes first says what the call does: a name (or a region or a
[chnk](#chnk), below) sets, a number reads, `nil` clears.

Set a cube or defined model in the world at a position x,y,z. The provided asset string will first check for a model with the matching name that was either preloaded or defined by the the script before this method was called. If this it will then check for a texture that was preloaded or defined by script. If it only finds a texture it will create a cube textured on each side with the image.

Regardless of the asset chosen it will place it within the world with 0 rotation applied. If you desire a different orientation it's limited to facing 1 of 6 directions by providing a 4th integer to the command

0. default
1. 90 degrees on z axis
2. 180 degrees on z axis
3. 270 degrees on z axis
4. TODO
5. TODO

```lua
tile("example",1,2,3,2) --- place example asset at position 1,2,3 and rotated 180 degrees
```

### Reading a cell

```lua
---@type fun(x:integer, y:integer, z:integer):string|nil
local name = tile(1, 2, 3)
if tile(x, y, z) then ... end
```

`tile(x, y, z)` gives the name of the tile in that cell, or `nil` if it is
empty, so it also answers "is there a tile here". To look along a line for
the first tile, see [hit.ray](#hitray).

### Clearing

```lua
tile(nil, 1, 2, 3)               -- one cell (an empty string does too)
tile(nil, 0, 0, 0, 16, 16, 4)    -- a box: low corner, then width, depth, height
tile()                           -- every tile in the world
```

The box form takes any corner and size; it isn't tied to how the world stores
tiles. It returns how many cells it covered.

### A region at once

```lua
---@type fun(region:table, x:integer, y:integer, z:integer, rot?:integer):integer
tile(region, x, y, z, rot)
```

Hand `tile` a table instead of a name and it sets every cell in it with one
call, starting at `x,y,z`. This is the fast way to build a map: the whole
region crosses to the world in one message, and each tile name is looked up
once however many cells use it. It returns how many cells it set.

How deep the table nests says what shape it is:

- a list of cells is a row along x: `{ 'grass', 'grass', 'dirt' }`
- a list of rows adds y: `rows[y][x]`
- a list of those adds z (height): `layers[z][y][x]`

Index 1 lands on `x,y,z` itself. The region can start anywhere and be any size;
it has nothing to do with chunks. A cell is:

- a name, as for a single tile
- `''` to clear whatever is there
- `{ name, rot }` for a cell with its own rotation (the `rot` argument is for
  the rest)
- `false`, or nothing at that index, to leave the cell as it is. Rows can be
  different lengths and indices can skip, so a sparse table is fine

```lua
-- a 3x2 patch of ground at 10,20, one tile up
tile({
  { 'grass', 'grass', 'dirt' },
  { 'grass', false,   'dirt' }, -- the middle of this row is left alone
}, 10, 20, 1)

-- a floor with a wall on top of its far edge, the wall turned a quarter
local floor, wall = {}, {}
for y = 1, 16 do
  floor[y] = {}
  for x = 1, 16 do floor[y][x] = 'stone' end
end
wall[16] = {}
for x = 1, 16 do wall[16][x] = { 'brick', 1 } end
tile({ floor, wall }, -8, -8, 0)
```

An entity's own grid takes the same table: `ent:tile(region, x, y, z, rot)`.

A [chnk](#chnk) goes where the table does, `tile(chnk, x, y, z)`: a box of
tiles kept as a value, which can also be loaded from a file or saved.

### A vector for the place

Wherever `x, y, z` go, one `vec3` can go instead, in the read, the write and
the clear: `tile(v)`, `tile('grass', v, rot)`, `tile(nil, v, w, h, d)`. Its
parts are rounded down to a cell. [hit.ray](#hitray) returns one.
