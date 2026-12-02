## image (userdata)

An image instance ties to image raster userdata hosted inside the lua context. Simple draw commands can be used to edit and animate in real time and then rendered on to a texture via the `tex` command. True live editing of a texture is currently only possible by editing the `gui` and `sky` constants. These constants are always in global scope by default and called such as `gui:text("test")` or `sky:fill("F00")`. Additionally a new image can be created via [img](#img) and then set to a texture via `tex` for similar effect.

> Drawing one image onto another is the `blit` method (`gui:blit(image, x, y)`). Before Codex 4 it was called `img`, which is now only the global that makes a new image: see [img](#img)

### Image fields

- `w: integer` - read only, width in pixels
- `h: integer` - read only, height in pixels

`gui.w`/`gui.h` follow the window, so they're how a script lays out pixel-sized text
or works out the screen's aspect ratio.

### Image methods\*\*

### line

draw a 1 pixel thick line from point 1 to point 2 with optional [color](#color)

```lua
--- @field line fun(self:image, x:gunit, y:gunit, x2:gunit, y2:gunit, rgb?:rgb)
im:line(x,y,x2,y2,"f00")
```

### rect

draw a filled square at position x,y with dimensions width height

```lua
--- @field rect fun(self:image, x:gunit, y:gunit, w:gunit, h:gunit, rgb?:rgb)
im:rect(x,y,width,height,"000")
```

### rrect

marginally more expensive filled rectangle with the ability to round the edges

```lua
--- @field rrect fun(self:image ,x:gunit, y:gunit, w:gunit, h:gunit, ro:gunit, rgb?:rgb)
im:rrect(x,y,width,height,ro,"000")
```

### blit

draw another image on this image, optionally zoomed by a whole number (nearest-neighbour, so pixel art stays crisp). The global `blit(...)` is short for `gui:blit(...)`. Before Codex 4 this was `img`

```lua
--- @field blit fun(self:image, source_image:image, x?:gunit, y?:gunit, scale?:integer)
im:blit(source_image,x,y)
gui:blit(sprite,10,10,4) -- 4x bigger
```

### get

read one pixel back as an `rrggbbaa` hex string, which any colour argument accepts. `nil` outside the image

```lua
--- @field get fun(self:image, x:integer, y:integer):string|nil
local c = im:get(3, 4)
im:pixel(5, 5, c)
```

### text

draw text on the image. Font spaces automatically. The font draws `a`-`z` as
capitals unless `cased` is true, which uses its lowercase glyphs: for text
where case carries meaning, such as source code.

```lua
--- @field text fun(self:image, txt:string, x?:gunit, y?:gunit, rgb?:rgb, cased?:boolean)
im:text("message",x,y,"555")
im:text("local x = Foo", x, y, "ddd", true) -- lowercase stays lowercase
```

### pixel

draw a single pixel directly on image. Not efficient. Working on a better mechanism.

```lua
--- @field pixel fun(self:image, x:integer, y:integer,rgb?:rgb)
im:pixel(x,y,{255,255,0})
```

### clr

clears the image

```lua
--- @field clr fun(self:image)
im:clr()
```

### fill

fill the image with a color

```lua
--- @field fill fun(self:image, rgb?:rgb)
im:fill("F0F")
```

### copy

clones image to a new image userdata instance (it used to return nil). The copy has no name, even if the original was made by `img('name', w, h)` or `tex('name')`, so writing it to a texture takes `tex('name', copy)`

```lua
--- @field copy fun(self:image):image
im2=im:copy()
```

### raw

WIP currently just returns raw pixel data, no way to set

```lua
--- @field raw fun(self:image):integer[] image
data=im:raw()
```
