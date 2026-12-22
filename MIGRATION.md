# Migrating a cart to Codex 4.0.0 "Asparagus"

Codex 4 renames part of the Lua API. The old names are gone: there are no
aliases, so a cart written for Codex 3 that uses them stops with an error like
`attempt to call a nil value` at the first old call.

`chor --version` prints the engine's codex. A cart records the one it was
written for in the first lines of a script (`-- Codex 4.0.0 "Asparagus"`);
update that line once the cart is migrated.

This file covers what has changed so far: images, textures, models,
tiles and the screen. Some sound and input names are still to be renamed under the same codex; this file will gain a
section for each when they land.

## What changed

| Codex 3 | Codex 4 | notes |
|---|---|---|
| `nimg(w, h)` | `img(w, h)` | Same result: a blank image that is not a texture. |
| `gimg('name')` | `tex('name')` | Same result, and the image now remembers `name`. |
| `gmod('search')` | `mod('search')` | Same list of matching model names. |
| `image:img(other, x, y, scale)` | `image:blit(other, x, y, scale)` | The method that draws one image onto another. Applies to `gui` and `sky` too. |
| `img(image, x, y, scale)` | `blit(image, x, y, scale)` | The global shorthand for `gui:blit`. |
| `gtile(x, y, z)` | `tile(x, y, z)` | Returns `nil` for an empty cell, where `gtile` returned `""`. |
| `istile(x, y, z)` | `tile(x, y, z)` | Truthy when there is a tile: the name, not `true`. |
| `dtile()` | `tile()` | Removes every tile. (`dtile()` never did, despite its guide: it dropped the block at the origin.) |
| `dtile(x, y, z)` | `tile(nil, x, y, z, w, h, d)` | A box you size yourself, not a storage block. |
| `ftile(name, x, y, z, dx, dy, dz)` | `hit.ray(name, x, y, z, dx, dy, dz)` | Returns a `vec3` (`.x`, `.y`, `.z`, not `[1]`, `[2]`, `[3]`), and `nil` when nothing is found, where `ftile` returned `{}`. |
| `tileset(name, tiles, opts)` | `tset(name, tiles, opts)` | Same arguments. |
| `ent:gtile`, `ent:istile` | `ent:tile(x, y, z)` | As the global. |
| `ent:dtile()` | `ent:tile()` | |
| `ent:dtile(x, y, z)` | `ent:tile(nil, x, y, z, w, h, d)` | |
| `ent:ftile(name, x, y, z, dx, dy, dz)` | `ent:ray(name, {x, y, z}, {dx, dy, dz}, true)` | The `true` keeps it in the grid's own cells, as `ftile` was. Without it the line is in world space. Always a true ray; returns a `vec3`, or `nil` on a miss. |
| `attr{curvature=, flatness=}` | `attr{warp=}` | 0 to 1. The old defaults look like about 0.4. |
| `attr{glitch={a, b, c}}` | `attr{noise=}` | One number, 0 to 1. |
| `attr{bleed=}` | `attr{glow=}` | 0 to 1, and a real glow. |
| `attr{dark=, low=, high=}` | `attr{gain=}` | Brightness, 1 as it comes. |
| a gui stretched to fit the window | `attr{crisp=false}` | Gui pixels are now whole window pixels unless you say so: `gui.w` and `gui.h` are a little bigger, so lay out from them. |

The old `attr` names print a line in the console naming the new one, and do
nothing.

`tex('name', image)`, `mod('name', data)` and `tile(what, x, y, z, rot)` are
unchanged.

## What is new (nothing to migrate, but worth using)

- `img(w, h, color)` starts the image filled. `color` is anything
  `image:fill` takes: a hex string (`'F00'`, `'#ff0000'`, with optional
  alpha) or an `{r, g, b, a}` table.
- `img('name', w, h, color)` makes the image and registers it as the texture
  `name` in one call.
- `tex(image)` writes an image back under the name it remembers. Images from
  `img('name', ...)` and `tex('name')` have one; images from `img(w, h)` and
  `image:copy()` do not, and `tex(image)` on those is an error.
- Writing a named image back under its own name sends only the box that was
  drawn in since the last time, or nothing if nothing was drawn. Calling
  `tex(image)` every frame while painting is cheap.
- `tex('name')` works on the web.
- `tile` and `ent:tile` take a `vec3` in place of `x, y, z` in every form, so
  a `hit.ray` result goes straight in: `tile(nil, hit.ray('brick', player, 1, 0, 0))`.
- `ent:ray` searches an entity's grid with a line given in world space.
- `hit.ray` takes an entity, a `vec3` or an `{x, y, z}` table in place of
  `x, y, z`, and a `vec3` or table in place of `dx, dy, dz`:
  `hit.ray('brick', player, vec3(0.6, 0.8, 0))`. A direction that is not
  whole numbers is a true ray: every cell the line passes through is looked
  at, where whole numbers step by that many cells as `ftile` did.

## Behaviour that differs

1. **`img` no longer draws.** In Codex 3 `img(image, x, y)` drew on the
   screen. In Codex 4 `img` with an image as its first argument is an error.
   Use `blit`.
2. **A named image assumes it is the only writer of its texture.** If you
   replace a texture with a different image and then call `tex(old_image)`,
   only the parts of `old_image` drawn since its last send go out. To send
   all of it, use a copy: `tex('name', image:copy())`.
3. **`tex('name', image)` with the image's own name is also partial.** It is
   the same call as `tex(image)`.
4. **On the web, `tex('name')` for a name that is not a texture** gives a
   blank 1x1 image with no name. On desktop it gives the whole atlas, as
   `gimg` did.

5. **An empty cell reads as `nil`, not `""`.** Code that compared
   `gtile(x, y, z) == ""` must test for `nil` (or just `not tile(x, y, z)`),
   and code that concatenated the result needs `tostring` or a default.
6. **`istile` returned a boolean; `tile(x, y, z)` returns the name.** It works
   in `if` and `not`, but `istile(...) == true` no longer matches.
7. **`hit.ray` returns a `vec3`, not a table.** Read it as `c.x, c.y, c.z`;
   its parts are floats, so `flr(c.x)` when showing one. And it returns `nil` on a miss. `ftile` returned an empty table, so
   `#ftile(...) == 0` checks become `not hit.ray(...)`.
8. **A number as the tile's asset is a read.** `tile(5, x, y, z)` used to
   clear the cell (anything that wasn't a name did). Use `nil` or `""`.
9. **`tile()` and `tile(nil)` clear the world.** A call whose arguments are
   all `nil` by mistake wipes every tile; a call with an asset but missing
   coordinates is an error.
10. **`ent:ray` is in world space unless told otherwise**, and never steps
    by whole cells: `ent:ftile(name, 0, 0, 0, 2, 0, 0)` looked at every other
    cell, `ent:ray` looks at every one.
11. **Whole floats print with `.0`** (silt 0.4, as Lua 5.4 does): `2.0 .. ""`
    is `"2.0"`, where it was `"2"`. An entity's `x`, a `rnd()` result and
    anything divided are floats, so a score or coordinate shown with `..` or
    `tostring` may grow a `.0`; wrap it in `flr()` to show an integer.
12. **`local x = x` now reads the outer `x`** (it read the new, empty local),
    and `print` writes plain tab-separated values with no `> ` prefix.

## Steps

1. Replace the constructor: `nimg(` becomes `img(`.
2. Replace the getter: `gimg(` becomes `tex(`.
3. Replace the model search: `gmod(` becomes `mod(`.
4. Replace the draw method: `:img(` becomes `:blit(`.
5. Find global draw calls, `img(` with an image as the first argument, and
   make them `blit(`. Do this **before** step 1 if you are scripting it:
   afterwards the old draws and the new constructors are both spelled `img(`.
6. Tiles: `gtile(` and `istile(` become `tile(`; `ftile(` becomes
   `hit.ray(`; `dtile()` becomes `tile()`. A `dtile(x, y, z)` has no
   one-for-one replacement: decide the box it should clear and write
   `tile(nil, x, y, z, w, h, d)`. On entities, `:gtile(` and `:istile(`
   become `:tile(`, and `:dtile(` follows the same rule as `dtile`. An
   `:ftile(n, x, y, z, dx, dy, dz)` becomes
   `:ray(n, {x, y, z}, {dx, dy, dz}, true)`. `tileset(` becomes `tset(`.
7. Check every use of a tile read against "Behaviour that differs" 5 to 7.
8. Update the codex line at the top of the cart's scripts.
9. Regenerate the editor stubs: `chor ignore` in the cart's folder.

## For agents

Do the edits in this order, on `*.lua` and `*.silt` under `scripts/`,
skipping `ignore.lua` (it is generated; regenerate it instead).

```sh
# 1. Global draws first, while `img(` can only mean "draw". Review each hit:
#    a table field (`F.img`) or a local named `img` is not a call to change.
grep -rnE '(^|[^A-Za-z0-9_.:])img\(' scripts --include='*.lua' --include='*.silt'

# 2. Then the mechanical ones.
sed -i -E 's/:img\(/:blit(/g; s/\bgimg\(/tex(/g; s/\bnimg\(/img(/g; s/\bgmod\(/mod(/g' FILE
sed -i -E 's/\b(gtile|istile)\(/tile(/g; s/\bftile\(/hit.ray(/g; s/\bdtile\(\)/tile()/g; s/\btileset\(/tset(/g' FILE

# 3. By hand: every dtile with arguments, and every place a tile read's
#    result is compared, concatenated or measured with #.
grep -rnE '\bdtile\(|\btile\([^)]*\) *(==|~=|\.\.)|#hit\.tile' scripts --include='*.lua' --include='*.silt'

# 4. Nothing old should be left.
grep -rnE '\b(gimg|nimg|gmod|gtile|istile|dtile|ftile|tileset)\b|:img\(' scripts --include='*.lua' --include='*.silt'
```

The second `sed` also rewrites `ent:gtile(` and `ent:istile(` to `ent:tile(`,
which is right, and would turn `ent:ftile(` into `ent:hit.ray(`, which is
not: find those first (`grep -rn ':ftile('`) and rewrite them by hand as
`ent:ray` (see the table).

Checks after editing:

- Every remaining `img(` has a number or a string as its first argument.
- Every `tex(x)` with one argument is either a name (a read) or an image that
  came from `img('name', ...)` or `tex('name')`. A `tex(copy)` where `copy`
  came from `image:copy()` or `img(w, h)` needs a name: `tex('name', copy)`.
- Code that keeps undo snapshots with `image:copy()` and restores one as the
  working image still works with `tex('name', image)`; it sends the whole
  image after a restore, since a copy has no history.
- Strings and comments that mention the old names (help text, highlighter
  tables of command names) are not caught by the calls above; search for the
  bare words.

Follow the silt-safe Lua style in `AGENTS.md` when touching the scripts.
