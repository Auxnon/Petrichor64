## app.tool

_hand over to another built-in tool, opened on an asset_

```lua
---@type fun(name:string, asset?:string)
function app.tool(name, asset)
```

Puts the overlay that calls it to sleep and brings up another of the engine's
own tools in its place, as that tool's key would: `"paint"` (Ctrl+P),
`"model"` (Ctrl+M), `"edit"` (Ctrl+E), `"sound"` (Ctrl+N) or `"tile"`
(Ctrl+T). A tool already asleep is woken as it was left; otherwise it is
opened fresh. The caller comes back with its own key.

With `asset`, the other tool is told what to open: its `wake` hook is called
with `'open'` and the name. A freshly opened tool hears it right after its
`main()`, usually before it has a camera or its panes, so it should keep the
name and act on it once it is ready.

```lua
-- in the source editor: shift+enter on a texture name
app.tool("paint", "grass")

-- in the image editor
function wake(why, asset)
	if why == "open" then
		pending = asset
	end
end
```

Nothing happens while the app has `attr{lock=true}`. Only exists inside an
overlay.
