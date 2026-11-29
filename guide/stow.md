## stow

_save a value between runs_

```lua
---@type fun(slot:string|nil, value:any):boolean
function stow(slot, value)
```

Keeps `value` under the name `slot` so [pull](#pull) can get it back, in this
run or the next. A slot holds one value, and a value can be a whole table, so
most games want one slot per thing saved separately: `stow('options', opts)`,
`stow('world', world)`.

- `slot` is up to 32 of `a-z`, `0-9`, `_` and `-`. `nil` is the default slot.
- `value` is a number, string, boolean, vector, [chnk](#chnk), or a table of
  those, nested up to 32 deep. Table keys are strings, numbers or booleans.
  Functions, entities, images and connections can't be saved: `stow` raises an
  error naming the first one it meets, and saves nothing.
- `nil` as the value empties the slot.

Stowing replaces what the slot held; there is no merging. The value is copied
as it is at the call, so changing the table afterwards changes nothing saved
until you `stow` again.

Tiles save compactly as a `chnk`:

```lua
function save()
  stow('game', {
    level = level,
    player = { x = p.x, y = p.y, z = p.z, hp = hp },
    world = chnk(-32, -32, 0, 64, 64, 16),
  })
end
```

Where it goes depends on what runs the game. `chor` keeps a folder per game,
named after the game, under your data folder (on Android, in the app's own
storage); each slot is a small compressed `<slot>.stow` file there. An app
embedding the engine decides for itself. A slot holds at most 16 MB once
compressed.
