## hit.ray

_the first tile along a line_

```lua
---@type fun(name: string?, x, y, z, dx, dy, dz): vec3?
function hit.ray(name, x, y, z, dx, dy, dz)
```

Starts in the cell at `x, y, z`, moves along `dx, dy, dz` for up to 100 cells
and returns the first cell holding the tile `name` as a `vec3`, or `nil` if
it finds none. With `nil` for the name it returns the first empty cell
instead. The cell it starts in is not looked at. This was `ftile`.

The start can be one value in place of `x, y, z`: an [entity](#entity) (its
position), a `vec3` or an `{x, y, z}` table. So can the direction: a `vec3` or
a table in place of `dx, dy, dz`.

```lua
local floor = hit.ray("grass", px, py, pz, 0, 0, -1) -- the grass below
if floor then player.z = floor.z + 1 end

local wall = hit.ray("brick", player, vec3(cos(a), sin(a), 0)) -- ahead of the player
```

A direction of whole numbers steps by that many cells each time, so
`1, 1, 0` goes corner to corner and `2, 0, 0` looks at every other cell. Any
other direction is a ray from the exact start point: it visits every cell the
line passes through, in order, and its length doesn't matter. For a ray from
the middle of a cell, start at `x + 0.5, y + 0.5, z + 0.5`.

The result is a `vec3`, so it goes straight back into [tile](#tile) or
another `hit.ray`, and takes vector maths. Its parts are floats: use `flr`
when showing one as text.

```lua
local wall = hit.ray("brick", player, 1, 0, 0)
if wall then
  tile(nil, wall)                    -- knock it out
  tile("rubble", wall - vec3(0, 0, 1)) -- and leave some below
end
```

`hit.ray` looks at the world's tiles only. An entity given as the start
supplies its position and nothing else.

### ent:ray

```lua
---@type fun(self: entity, name: string?, from, dir, grid: boolean?): vec3?
function entity:ray(name, from, dir, grid)
```

The same search through an entity's own tile grid (`ent:tile`). It takes the
start and direction in the same forms and returns a cell **of the grid**, the
numbers `ent:tile(x, y, z)` takes, or `nil`. It is always a ray, whole-number
direction or not, and an entity with no grid gives `nil`.

The start and direction are in world space: the engine moves them into the
grid's own space, following the entity's position and rotation (not its
`size`, `scale` or `offset`, which a grid ignores).

```lua
local cell = ship:ray("hull", shot, vec3(shot.vx, shot.vy, shot.vz))
if cell then ship:tile(nil, cell) end
```

A last argument of `true` says the start and direction are already in the
grid's space, in cells. Use it for something that rides the entity (a child
set with `lot`, whose `x, y, z` are relative to it), or for points you keep in
grid cells yourself:

```lua
local ahead = ship:ray("door", crew, vec3(1, 0, 0), true)
```

There is no room for the `true` after six plain numbers: give the start or the
direction as a vector or table.

The world-space form reads the entity's own position and rotation, so it is
off for a grid entity that itself rides a parent.
