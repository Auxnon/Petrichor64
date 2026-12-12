## app.tool

_hand over to another built-in tool, opened on an asset_

```lua
---@type fun(name:string, asset?:string):string|nil
function app.tool(name, asset)
```

Puts the overlay that calls it to sleep and brings up another tool in its
place, as that tool's key would. The tools are apps of their own and a chor
may be built without any of them, so nothing about which exist is fixed:

1. An overlay already up or asleep is found by name, whether built in or
   loaded from disk (`--overlay ~/projects/model-chor`): `"model"`,
   `"model-chor"` and `"builtin:model"` all find it. `"image"` is the same
   as `"paint"`.
2. Otherwise a tool built into this chor is opened: today `"paint"`
   (Ctrl+P), `"model"` (Ctrl+M), `"edit"` (Ctrl+E), `"sound"` (Ctrl+N) and
   `"tile"` (Ctrl+T), when the build has them.

It returns the tool's short name (`"model"`), or `nil` when there is no such
tool. A missing tool still shows something: the nil app's "no signal" opens in
its place, naming it, and any key or click dismisses it and brings the caller
back. A tool's own key and the command strip's icon do the same for a tool
this chor doesn't have. `nil` also comes back, with nothing changed, when the
tool failed to load or the app has `attr{lock=true}`. A tool asleep is woken as it was left; otherwise it is opened fresh. The
caller comes back with its own key.

With `asset`, the other tool is told what to open: its `wake` hook is called
with `'open'`, the name, and the caller's own name (`"edit"`), so it can hand
back with `app.tool(from)`. What `asset` means is up to the tool: a texture
for `"paint"`, a model for `"model"`, `"file:line"` for `"edit"`. A freshly opened tool hears it right after its
`main()`, usually before it has a camera or its panes, so it should keep the
name and act on it once it is ready.

```lua
-- in the source editor: shift+enter on a texture name
if app.tool("paint", "grass") == nil then
	say("no image editor in this chor")
end

-- in the image editor
function wake(why, asset, from)
	if why == "open" then
		pending = asset
		back_to = from
	end
end

-- back to the code: the caller as it was left, or the line that made an
-- entity (app.ents gives its file and line)
app.tool("edit", "main.lua:16")
```

Only exists inside an overlay.
