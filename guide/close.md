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

-- The overlay is on screen again after sleeping (why is 'wake'), or the app
-- reloaded under it (why is 'reload'; Ctrl+R keeps overlays). A reload drops
-- every model: build them again.
function wake(why) end

-- The overlay is being put to sleep. With now false it is being asked (its
-- own key or strip icon): return false to stay up a little longer, say to
-- animate out, and call app.doze() when done. With now true it is already
-- asleep (another tool took its place) and the result is ignored.
function doze(now) end
```

Pressing the tool's key again while it is still putting itself away brings
it back: `wake('wake')` is called and it never slept. See [app.doze](#doze).

Asking to quit a second time while an overlay is still holding the first
goes through.
