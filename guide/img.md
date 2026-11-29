## img

_new image_

```lua
---@type fun(width:integer, height:integer, color?:color):image
---@type fun(name:string, width:integer, height:integer, color?:color):image
function img(...)
```

Makes an [image](#image): a raster you draw on with `fill`, `rect`, `pixel`,
`text` and the rest. Two ways to call it:

- `img(w, h)` is a blank (fully transparent) image of that size. It isn't a
  texture and nothing shows it until `tex('name', image)` names it.
- `img('name', w, h)` makes the image and registers it as the texture `name`
  in the same call. The image remembers its name, so after drawing on it
  `tex(image)` writes it back with no name given.

Either takes a [color](#color) last, and the image starts filled with it: a
hex string (`'F00'`, `'ff000080'`) or an `{r, g, b, a}` table, the same as
`image:fill`.

Drawing on an image never changes a texture by itself, named or not. Call
`tex` when the drawing is done: the texture is uploaded once, and never half
drawn.

```lua
-- an image, drawn on, then made a texture
local card = img(16, 16)
card:fill("F00")
card:rect(4, 4, 8, 8, "FFF")
tex("card", card)

-- the same in fewer steps: a red texture straight away
local red = img("red", 16, 16, "F00")
tile("red", 0, 0, 0)

-- change it later; the image knows its name
red:rect(4, 4, 8, 8, "FFF")
tex(red)
```

To get the image of a texture that already exists, loaded from `assets/` or
made earlier, use [tex](#tex)`('name')`. `image:copy()` gives a copy with no
name.

`img(w, h)` was `nimg(w, h)`.

Drawing one image onto another is `blit`: `gui:blit(image, x, y, scale)`, or
`blit(image, x, y, scale)` for short (see [image](#image)). Before Codex 4
that was called `img` too.
