## app.doze

_put this overlay to sleep_

```lua
---@type fun()
function app.doze()
```

Puts the overlay that calls it to sleep, as its own key or strip icon does:
it stays in memory, its `loop` stops being called, it draws nothing and the
app runs again if nothing else holds it. Its key wakes it, and its `wake`
hook hears of it.

An overlay learns it is being put away through its `doze(now)` hook (see
[app.close](#close)). Returning false from `doze(false)` keeps it up, and
`app.doze()` is how it then finishes the job:

```lua
function doze(now)
	if now then
		return true -- already asleep, nothing to play
	end
	leaving = 20 -- frames of swinging away
	return false
end

function wake(why)
	leaving = 0
	if why == 'reload' then
		build_models()
	end
end

function loop()
	if leaving > 0 then
		leaving = leaving - 1
		if leaving == 0 then
			app.doze()
		end
	end
end
```

Only exists inside an overlay.
