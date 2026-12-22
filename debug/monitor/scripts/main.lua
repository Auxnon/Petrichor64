-- Monitor: the CRT pass and whole pixels, side by side with a scene to judge
-- them by. Run it with `chor debug/monitor`.
--
--   WARP    how far the picture bends, 0 to 100%
--   GLOW    light round bright things and on the frame
--   NOISE   static, colour drift and the rolling band (with STILL off)
--   GAIN    brightness, 0 to 200%
--   CRISP   attr{crisp} for the gui, ent.crisp for the three sprites
--   CRT     the CRT pass on, or the flat LCD
--   STILL   no noise, so pixels can be compared
--   GRID    a line every 16 gui pixels
--   - +     attr{resolution}: how many cells the tube is across, and the
--           window pixels each one is (before it bends)
--
-- Keys: left/right warp, c crisp, m CRT, f still, g grid, up/down cells.
-- The cross is drawn at mus(): it should sit under the real pointer however
-- far the picture bends.

V = { warp = 0.5, glow = 0.5, noise = 0.2, gain = 1, crisp = true, crt = true, still = true, grid = true, res = 3 }
RES = { 160, 240, 320, 480, 720, 1080 }
UI = { drag = nil, was = false, keys = {}, m = nil }
function apply()
	attr {
		modernize = not V.crt,
		warp = V.warp,
		noise = V.still and 0 or V.noise,
		glow = V.glow,
		gain = V.gain,
		resolution = RES[V.res],
		crisp = V.crisp,
	}
	for i, e in ipairs(CARDS) do
		e.crisp = V.crisp and i + 1 or 0
	end
end

-- 24x24: a one-texel checker, one-texel stripes both ways, and a border
function card()
	local im = img(24, 24)
	im:fill("123")
	for y = 0, 10 do
		for x = 0, 10 do
			if (x + y) % 2 == 0 then
				im:pixel(x + 1, y + 1, "fff")
			end
			if x % 2 == 0 then
				im:pixel(x + 12, y + 1, "fd4")
			end
			if y % 2 == 0 then
				im:pixel(x + 1, y + 12, "4df")
			end
		end
	end
	im:rect(13, 13, 9, 9, "e44")
	im:rect(16, 16, 3, 3, "fff")
	im:rect(0, 0, 24, 1, "fff")
	im:rect(0, 23, 24, 1, "fff")
	im:rect(0, 0, 1, 24, "fff")
	im:rect(23, 0, 1, 24, "fff")
	tex("card", im)
end

function floor_tex(name, a, b)
	local im = img(16, 16)
	im:fill(a)
	im:rect(0, 0, 8, 8, b)
	im:rect(8, 8, 8, 8, b)
	tex(name, im)
end

function main()
	card()
	floor_tex("light", "9a8", "7a6")
	floor_tex("dark", "465", "354")
	for x = -8, 8 do
		for y = 0, 16 do
			tile((x + y) % 2 == 0 and "light" or "dark", x, y, -1)
		end
	end
	-- the same card on a model: crisp has no say there
	mod("box", { t = { "card", "card", "card", "card", "card", "card" } })
	CUBES = {}
	for i = 1, 2 do
		CUBES[i] = make("box", i * 3.4 - 5.1, 6, 0.4)
		CUBES[i].scale = 1.2
	end
	CARDS = {}
	for i = 1, 3 do
		CARDS[i] = make("card", (i - 2) * 2.6, 3, 0.4)
	end
	cam { pos = { 0, -6, 3 }, rot = { tau / 4, -0.12 } }
	apply()
end

function draw(w, h)
	sky:fill("68a")
end

-- a label's box, lit when it's on; true when it was clicked
function button(x, y, name, lit)
	local w = #name * 8 + 6
	gui:rect(x, y, w, 12, lit and "fd4" or "345")
	gui:text(name, x + 3, y + 2, lit and "123" or "9ab")
	return UI.click and inside(x, y, w, 12), x + w + 3
end

function inside(x, y, w, h)
	return UI.x >= x and UI.y >= y and UI.x < x + w and UI.y < y + h
end

-- true on the tick a key goes down
function tap(k)
	local now = key(k) and true or false
	local was = UI.keys[k]
	UI.keys[k] = now
	return now and not was
end

function step_res(by)
	V.res = mid_of(V.res + by, 1, #RES)
	apply()
end

function mid_of(v, lo, hi)
	return v < lo and lo or (v > hi and hi or v)
end

function flip(k)
	V[k] = not V[k]
	apply()
end

function set(k, v)
	v = mid_of(v, 0, 1)
	if k == "gain" then
		v = v * 2
	end
	if v ~= V[k] then
		V[k] = v
		if k == "noise" then
			V.still = false
		end
		apply()
	end
end

function pointer()
	local m = MOUSE_FAKE or mus()
	local s = attr()
	-- not m.x * gui.w: a crisp gui can hang a little off the window
	UI.x = flr(m.x * s.w / s.gui_scale)
	UI.y = flr(m.y * s.h / s.gui_scale)
	UI.click = m.m1 and not UI.was
	UI.was = m.m1
	UI.m = m
	UI.s = s
end

function keys()
	if key("left") then
		set("warp", V.warp - 0.01)
	end
	if key("right") then
		set("warp", V.warp + 0.01)
	end
	if tap("up") then
		step_res(1)
	end
	if tap("down") then
		step_res(-1)
	end
	if tap("c") then
		flip("crisp")
	end
	if tap("m") then
		flip("crt")
	end
	if tap("f") then
		flip("still")
	end
	if tap("g") then
		flip("grid")
	end
end

function grid_lines()
	for x = 0, gui.w - 1, 16 do
		gui:rect(x, 0, 1, gui.h, "fff3")
	end
	for y = 0, gui.h - 1, 16 do
		gui:rect(0, y, gui.w, 1, "fff3")
	end
end

function slider(k, x, y, w)
	gui:text(string.upper(k), x, y + 2, "fff")
	local sx = x + 46
	local sw = w - 46 - 38
	if UI.click and inside(sx - 4, y - 1, sw + 8, 14) then
		UI.drag = k
	end
	if not UI.m.m1 then
		UI.drag = nil
	end
	if UI.drag == k then
		set(k, (UI.x - sx) / (sw - 1))
	end
	local share = k == "gain" and V.gain / 2 or V[k]
	local at = flr(share * (sw - 1))
	gui:rect(sx, y + 5, sw, 2, "345")
	gui:rect(sx, y + 5, at, 2, "fd4")
	gui:rect(sx + at - 2, y, 5, 12, UI.drag == k and "fff" or "fd4")
	gui:text(flr(V[k] * 100 + 0.5) .. "%", sx + sw + 6, y + 2, "fff")
end

function panel()
	local x, y, w = 24, 24, 200
	gui:rect(x - 6, y - 6, w + 12, 116, "012d")
	for _, k in ipairs({ "warp", "glow", "noise", "gain" }) do
		slider(k, x, y, w)
		y = y + 14
	end
	y = y - 14
	local hit, nx = button(x, y + 17, "CRISP", V.crisp)
	if hit then
		flip("crisp")
	end
	hit, nx = button(nx, y + 17, "CRT", V.crt)
	if hit then
		flip("crt")
	end
	hit, nx = button(nx, y + 17, "STILL", V.still)
	if hit then
		flip("still")
	end
	hit, nx = button(nx, y + 17, "GRID", V.grid)
	if hit then
		flip("grid")
	end
	hit, nx = button(x, y + 34, "-", false)
	if hit then
		step_res(-1)
	end
	hit, nx = button(nx, y + 34, "+", false)
	if hit then
		step_res(1)
	end
	local cell = flr(UI.s.cell)
	gui:text(flr((UI.s.w + cell - 1) / cell) .. "X" .. cell .. "PX", nx + 3, y + 36, "fff")
	local px = UI.s.gui_scale
	px = px == flr(px) and flr(px) or flr(px * 100) / 100
	gui:text("GUI " .. gui.w .. "X" .. gui.h .. " X" .. px .. "PX", x, y + 53, "9ab")
	-- one-pixel checker: any uneven pixel shows up as a seam
	for cy = 0, 11 do
		for cx = cy % 2, 47, 2 do
			gui:pixel(x + w - 48 + cx, y + 34 + cy, "fff")
		end
	end
end

function loop()
	pointer()
	keys()
	for i, c in ipairs(CUBES) do
		c.rz += 0.004 * i
	end
	clr()
	if V.grid then
		grid_lines()
	end
	panel()
	gui:rect(UI.x - 4, UI.y, 9, 1, "f0f")
	gui:rect(UI.x, UI.y - 4, 1, 9, "f0f")
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
