## cin

_character input_

```lua
--- @type fun(typed:boolean?):string
function cin(typed)
```

`cin()` returns the keys that went down between the last loop and this one as
a string of their unshifted characters on an English keyboard: `a` whether or
not shift is held, once per press, with no repeat. Keys that aren't a
character (escape, the function keys) are left out.

```lua
message = message .. cin()
```

`cin(true)` returns the text that was typed instead, as the system made it:
the keyboard's layout, shift and caps lock applied, a held key repeating, and
whatever an input method committed. Use it for a text field. Nothing comes
through while ctrl, alt or the logo key is held, or while the console is
open, and backspace, enter and the arrows are still `key()`.

```lua
function loop()
    name = name .. cin(true)
    if key("backspace", true) then
        name = name:sub(1, -2)
    end
end
```
