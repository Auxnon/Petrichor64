-- Buttons and sliders for the debug apps. Every app in debug/ carries its own
-- copy, as an app can only load its own scripts: change them together.
--
-- Call kit_begin() first in loop(); it clears the gui and reads the pointer
-- (MOUSE_FAKE stands in for mus() in a test).

UI = { drag = nil, was = false, keys = {}, x = 0, y = 0, hide = false }

function kit_begin()
	local m = MOUSE_FAKE or mus()
	local s = attr()
	-- not m.x * gui.w: a crisp gui can hang a little off the window
	UI.x = flr(m.x * s.w / s.gui_scale)
	UI.y = flr(m.y * s.h / s.gui_scale)
	UI.click = m.m1 and not UI.was
	UI.was = m.m1
	UI.m = m
	UI.s = s
	if not m.m1 then
		UI.drag = nil
	end
	clr()
end

function inside(x, y, w, h)
	return UI.x >= x and UI.y >= y and UI.x < x + w and UI.y < y + h
end

function clamp(v, lo, hi)
	return v < lo and lo or (v > hi and hi or v)
end

-- true on the tick a key goes down
function tap(k)
	local now = key(k) and true or false
	local was = UI.keys[k]
	UI.keys[k] = now
	return now and not was
end

function panel(x, y, w, h)
	gui:rect(x, y, w, h, "012d")
end

-- a rect that may have no size: gui:rect draws a pixel even then
function bar(x, y, w, h, c)
	if w >= 1 and h >= 1 then
		gui:rect(x, y, w, h, c)
	end
end

-- true when clicked, then the x to put the next one at
function button(x, y, name, lit)
	local w = #name * 8 + 6
	gui:rect(x, y, w, 12, lit and "fd4" or "345")
	gui:text(name, x + 3, y + 2, lit and "123" or "abc")
	return UI.click and inside(x, y, w, 12), x + w + 2
end

-- a row of buttons, one lit; the value picked, or `at` if none was
function choose(x, y, names, at)
	for _, n in ipairs(names) do
		local hit, nx = button(x, y, n, n == at)
		if hit then
			at = n
		end
		x = nx
	end
	return at
end

-- a named slider `w` wide in all; returns its value
function slider(x, y, w, name, v, lo, hi)
	local sx = x + 48
	local sw = w - 48 - 42
	if UI.click and inside(sx - 3, y, sw + 6, 11) then
		UI.drag = name
	end
	if UI.drag == name then
		v = lo + clamp((UI.x - sx) / (sw - 1), 0, 1) * (hi - lo)
	end
	local at = flr((v - lo) / (hi - lo) * (sw - 1))
	gui:text(name, x, y + 2, "fff")
	gui:rect(sx, y + 5, sw, 2, "456")
	bar(sx, y + 5, at, 2, "fd4")
	gui:rect(sx + at - 1, y + 1, 3, 9, UI.drag == name and "fff" or "fd4")
	gui:text(short(v), sx + sw + 4, y + 2, "9ab")
	return v
end

-- a number in five characters at most
function short(v)
	if v >= 100 or v <= -100 then
		return "" .. flr(v)
	end
	local n = flr((v < 0 and -v or v) * 100 + 0.5)
	local frac = "" .. n % 100
	if #frac < 2 then
		frac = "0" .. frac
	end
	return (v < 0 and n > 0 and "-" or "") .. flr(n / 100) .. "." .. frac
end
