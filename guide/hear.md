## hear

_play the microphone live through a channel_

```lua
---@type fun(ch?: integer|false): boolean
function hear(ch)
```

Streams the default audio **input** device into channel `ch` while you talk,
sing or play into it. It goes in ahead of the channel's effects, so everything
set on that channel applies to the voice: `crsh` for a robot, `filt` for a
radio, `echo` and `verb` for a hall, `grit` for a megaphone, `fade` for its level.
Notes played on the same channel mix with it.

- `hear(ch)` opens the mic (if it isn't open) and plays it into `ch`. Calling it
  again with another channel moves it there.
- `hear()` or `hear(false)` stops it and **releases the microphone**. Loading
  another app does too.
- Returns `true` while the mic is live; `false` if there's no input device, the
  host doesn't allow the mic (`Policy.mic`), or it was stopped.

```lua
grit(3, 0.6, 'hard')
filt(3, 'band', 1500, 4)
hear(3)            -- talk through a megaphone

if key('m', true) then
    hear()         -- mic off
end
```

It plays about 30ms behind what the mic hears, which is close enough to speak
along with. **Use headphones**: a live mic near the speakers feeds back into
itself and howls.

`sounds()` reports which channel the mic plays into and how loud it is (see
`sounds`). To record a snippet and play it back as notes instead, see `mic`.
Native only for now: on the web, `hear` returns `false`.
