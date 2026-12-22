## lens

_look at the picture through a function_

```lua
---@type fun(f?: fun(p: vec2, pic: fun(p: vec2): vec3, size: vec2): vec3|number)
function lens(f)
```

`f` is run by the gpu, for every pixel of the finished picture (the scene, the gui and the CRT if it's on), every frame. It is handed a place and gives back the colour to show there. `lens()` takes it off.

- `p`: vec2 - where this pixel is, 0 to 1 from the top left
- `pic(p)`: vec3 - the picture's colour at a place, red, green and blue as `x`, `y`, `z`, 0 to 1. `pic(x, y)` too. Read it as often as you like; past an edge it repeats the edge
- `size`: vec2 - the window in pixels, so `p + vec2(1, 0) / size` is one pixel along

Give back a `vec3`, one number for a grey, or `r, g, b`.

```lua
lens(function(p, pic)
	return vec3(1, 1, 1) - pic(p) -- negative
end)
```

```lua
amt = 0.01
function wobble(p, pic)
	local x = p.x + sin(p.y * 40 + now() * 3) * amt
	return pic(vec2(x, p.y))
end

function main()
	lens(wobble)
end

function loop()
	amt = mus().x * 0.05 -- the lens follows, with nothing rebuilt
end
```

It is Lua, turned into a shader when `lens` is called. Inside it:

- **Works:** numbers, true and false, `vec2`, `vec3`, `vec4` and their methods, locals, `if`, `and`/`or`, `while`, `for i = a, b, step`, `break`, `return`, and global Lua functions of your own. `now()`, `rnd()`, `sin`, `cos`, `abs`, `flr`, `ceil`, `rou`, `sqrt`, `pow`, `atan2`, and most of `math`
- **Outside numbers:** globals and locals it reads (numbers, vectors, true or false, up to 64) keep up as they change. Only the lens itself can't change them
- **Doesn't work:** tables, strings, `repeat`, `for k, v in`, functions made inside it or kept in locals, a function calling itself. `lens` stops with an error that says which

Every loop stops after 256 turns, as one that never ends would freeze the screen.

Both sides of an `and`/`or` are worked out for every pixel. To skip the work, use `if`.

Pass a function by its global name, as `lens(wobble)`, and saving the script in the source editor changes the picture without a reload. The lens is off while the console is open, so one that hides everything can still be taken off, and it goes when another app loads. The pointer isn't bent by it: `mus()` is where the pointer is in the window. Only the app can wear one, not a tool.
