-- Lens: Lua functions run by the gpu over the finished picture (guide/lens.md).
-- Run it with `chor debug/lens`, open the source editor (Ctrl+E) and change
-- one: a save shows it without a reload.
--
-- AMOUNT is a global the lenses read. Moving it rebuilds nothing.

amt = 0.5
NOW = "none"
NAMES = { "none", "wave", "blur", "edge", "dots", "tube" }

function wave(p, pic)
	local x = p.x + sin(p.y * 30 + now() * 3) * amt * 0.03
	return pic(vec2(x, p.y))
end

function blur(p, pic, size)
	local sum = vec3(0, 0, 0)
	for y = -3, 3 do
		for x = -3, 3 do
			sum = sum + pic(p + vec2(x, y) * amt * 3 / size)
		end
	end
	return sum / 49
end

function grey(c)
	return c:dot(vec3(0.3, 0.6, 0.1))
end

function edge(p, pic, size)
	local right, down = vec2(1.5, 0) / size, vec2(0, 1.5) / size
	local h = grey(pic(p + right)) - grey(pic(p - right))
	local v = grey(pic(p + down)) - grey(pic(p - down))
	local e = vec2(h, v):length() * amt * 8
	return vec3(0.1, e, e * 0.7)
end

-- newsprint: a dot in every square, bigger where the picture is darker
function dots(p, pic, size)
	local n = 4 + flr(amt * 12)
	local px = p * size
	local cell = vec2(flr(px.x / n), flr(px.y / n))
	local mid = (cell + vec2(0.5, 0.5)) * n
	local dark = 1 - grey(pic(mid / size))
	if px:distance(mid) < sqrt(dark) * n * 0.7 then
		return vec3(0.1, 0.1, 0.2)
	end
	return vec3(0.95, 0.92, 0.85)
end

-- a CRT, start to finish
function tube(p, pic, size)
	local d = p - vec2(0.5, 0.5)
	local r = d:dot(d) * 4
	d = d * (1 + amt * 0.12 * r * r)
	if d.x < -0.5 or d.x > 0.5 or d.y < -0.5 or d.y > 0.5 then
		return 0.03
	end
	local at = d + vec2(0.5, 0.5)
	local off = vec2(amt * 2, 0) / size
	local c = vec3(pic(at + off).x, pic(at).y, pic(at - off).z)
	local line = 0.75 + 0.25 * cos(at.y * size.y * tau / 4)
	return c * line * (1.1 - r * 0.25)
end

function main()
	local im = img(16, 16)
	im:fill("7a6")
	im:rect(0, 0, 8, 8, "9a8")
	im:rect(8, 8, 8, 8, "9a8")
	tex("floor", im)
	im = img(16, 16)
	im:fill("e54")
	im:rect(0, 0, 16, 2, "fff")
	im:rect(0, 0, 2, 16, "fff")
	im:rect(6, 6, 6, 6, "fd4")
	tex("side", im)
	mod("box", { t = { "side" } })
	for x = -8, 8 do
		for y = 0, 16 do
			tile("floor", x, y, -1)
		end
	end
	BOXES = {}
	for i = 1, 3 do
		BOXES[i] = make("box", i * 3 - 6, 5 + i, 0.6)
		BOXES[i].scale = 1.4
	end
	cam { pos = { 0, -5, 3 }, rot = { tau / 4, -0.15 } }
end

function draw(w, h)
	sky:fill("46a")
end

function wear(name)
	NOW = name
	local fns = { wave = wave, blur = blur, edge = edge, dots = dots, tube = tube }
	lens(fns[name])
end

function loop()
	kit_begin()
	for i, b in ipairs(BOXES) do
		b.rz += 0.01 * i
	end
	panel(4, 4, 262, 34)
	local pick = choose(8, 8, NAMES, NOW)
	if pick ~= NOW then
		wear(pick)
	end
	amt = slider(8, 23, 250, "AMOUNT", amt, 0, 1)
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
