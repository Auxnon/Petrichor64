## app.close

_dismiss this overlay_

```lua
---@type fun()
function app.close()
```

Closes the overlay that calls it for good, and resumes the app if no other
overlay holds it. Only exists inside an overlay.

A tool's own key (Ctrl+E and the like) or the strip does not close it: it is
put to **sleep**, kept in memory and brought back as it was left. Only one
overlay is awake at a time; opening another puts the rest to sleep. A
sleeping overlay's `loop` is not called and it draws nothing.

**Hooks an overlay may define**

```lua
-- The engine is about to drop the app this overlay edits (the window is
-- closing, another app is loading, the console's `load`, `exit` or `reset`).
-- Return false to hold that up: the overlay is brought on screen so it can
-- ask its question, and the engine carries on with what it was doing once
-- the overlay calls app.close(). app.stay() calls it off instead.
-- No close(), or any other result, lets the engine shut the overlay down.
function close()
	if not dirty then
		return true
	end
	asking = true
	return false
end

-- The overlay is on screen again after sleeping, or the app reloaded under
-- it (Ctrl+R keeps overlays). A reload drops every model: build them again.
function wake() end
```

Asking to quit a second time while an overlay is still holding the first
goes through.
