## pull

_get a saved value back_

```lua
---@type fun(slot?:string):any
function pull(slot)
```

Returns what [stow](#stow) last saved under `slot` (the default slot if left
out), or `nil` if nothing has been. It doesn't wait on a disk: the game's slots
are read when it loads.

Every call builds a fresh copy, so two pulls give two separate tables. A
`chnk` saved inside comes back as a `chnk`, ready for `tile`.

```lua
function main()
  local saved = pull('game')
  if saved then
    level = saved.level
    p.x, p.y, p.z = saved.player.x, saved.player.y, saved.player.z
    tile(saved.world, -32, -32, 0)
  end
end
```

A slot that can't be read (damaged, or written by a newer version of the
engine) gives `nil` and a line in the log.
