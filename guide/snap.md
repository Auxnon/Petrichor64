## snap

_save a picture of the scene_

```lua
---@type fun(path:string):boolean
function snap(path)
```

Saves the next frame as a png at `path`, relative to the game folder like
`io.set`, and returns whether it was queued. The frame is the 3D scene alone:
the `gui` layers are left out of it (and out of what's on screen for that one
frame), so a HUD never ends up in the picture. It is the scene at the
resolution it renders at, before the monitor's curve and scanlines.

Missing folders are made; the path can't leave the game folder. Without file
access there's no `snap`. Not on the web.

The file lands when the frame has been drawn, a frame after the call. Things
you want out of the picture (a cursor, a grid) should be hidden before the
call and shown again a couple of frames later.

```lua
snap("exports/map.png")
```

### In an overlay

`app.snap(path)` is the same, saving into the app being edited (so
`app.snap("assets/map.png")` gives the app a texture of that name). Like
`app.png` it refuses for a packed app, which has no folder.
