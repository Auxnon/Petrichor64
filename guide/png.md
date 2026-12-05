## app.png

_write a texture out as a png file_

```lua
---@type fun(texture:string, path:string):boolean
function app.png(texture, path)
```

Writes the texture's current pixels to `path` in the app being edited, as a
png, and returns whether it landed. Missing folders are created; the path
can't leave the app's folder. Save it under `assets/` and the app loads it as
a texture of that name on its next start.

The model editor uses this to ship its palette next to a model saved as code.

Only exists inside an overlay, over an app loaded from a folder.

```lua
if app.png("chor_pal", "assets/crate_pal.png") then cout("saved") end
```

### Outside an overlay: io.png

```lua
---@type fun(texture:string, path:string):boolean
function io.png(texture, path)
```

The same for an app's own textures, written relative to its own folder like
`io.set`. Draw an image, `tex` it under a name, then write it out:

```lua
local im = img(64, 64)
im:rect(0, 0, 64, 64, "3a6")
tex("export", im)
io.png("export", "exports/export.png")
```

Without file access there's no `io` table, so no `io.png`.
