## app.stay

_call off the leave this overlay was asked to close for_

```lua
---@type fun()
function app.stay()
```

When an overlay's `close()` hook has returned false, the engine is holding a
quit, load or reset until the overlay closes itself. `app.stay()` drops that
held action: the app keeps running and every overlay stays as it is. Use it
for the "cancel" answer of an unsaved-changes question. See `app.close`.
Only exists inside an overlay.
