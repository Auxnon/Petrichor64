## tex

_set or get a texture_

```lua
---@type fun(name:string, image:image)
---@type fun(name:string):image
---@type fun(image:image)
function tex(...)
```

A texture is an image the engine draws with: on models, tiles and sprites, by
name. `tex` moves [images](#image) in and out of them:

- `tex('name', image)` sets the image as the texture `name`, new or replacing
  the one there. Everything drawn with that texture shows the change. This is
  also how to save an image under another name.
- `tex('name')` returns the image of the texture `name`: a copy to read or draw
  on, which remembers the name it came from. The texture doesn't change until
  the image is written back.
- `tex(image)` writes an image back under the name it remembers, from
  `tex('name')` or [img](#img)`('name', w, h)`. An image with no name (from
  `img(w, h)` or `image:copy()`) is an error: give it one with
  `tex('name', image)`.

```lua
-- from an image made in code
local red = img(16, 16, "F00")
tex("red", red)

-- edit a texture that was loaded from assets/
local wall = tex("wall")
wall:rect(0, 0, 4, 4, "000")
tex(wall)

-- keep the original and save the edit under another name
tex("wall2", wall)
```

### Editing a texture as it's shown

An image that has a name keeps track of where it was drawn on. Writing it back
under that name (`tex(image)`, or `tex('name', image)` with the same name) sends
only the box around what changed since the last time, and nothing at all if
nothing was drawn. So painting a few pixels a frame onto a large texture costs
a few pixels, and calling `tex(image)` every frame is fine.

```lua
local canvas = img("canvas", 256, 256, "FFF")
function loop()
    local m = mus()
    if m.m1 then
        canvas:pixel(flr(m.x * 256), flr(m.y * 256), "000")
        tex(canvas)
    end
end
```

The image assumes it is the only thing writing that texture. If something
else replaced it meanwhile (another image sent under the same name), send all
of it once with a copy, which has no history: `tex('name', image:copy())`.
`text`, `fill` and `clr` count as changing the whole image.

`tex('name')` was `gimg('name')`. A name that isn't a texture gives the whole
texture atlas, as `gimg` did.
