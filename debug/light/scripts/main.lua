-- Light: lum, shdw, fog, gour and an entity's own shading, on one scene.
-- Run it with `chor debug/light`. H hides the panel.
--
-- The small bright box marks a cone or sphere light. A sphere casts no
-- shadow (guide/shdw.md), so SHADOW does nothing there.

L = {
	shape = "sun", yaw = 0.9, tilt = 0.9, power = 0.9, warm = 0.3, fill = 0.3,
	range = 14, angle = 0.5, height = 6,
	shadow = true, size = 512, reach = 14, gour = false, sky = false, fog = false, dist = 30,
	bands = 0, lamp = false, spin = true,
}

function main()
	local im = img(16, 16)
	im:fill("bbb")
	im:rect(0, 0, 8, 8, "999")
	im:rect(8, 8, 8, 8, "999")
	tex("tiles", im)
	im = img(8, 8)
	im:fill("fff")
	tex("plain", im)
	for x = -12, 12 do
		for y = -4, 20 do
			tile("tiles", x, y, -1)
		end
	end
	mod("ball", ball(24, 12))
	mod("box", { t = { "plain" } })
	THINGS = {}
	add("ball", -2.4, 5, 0.7, 1.2, { 1, 0.6, 0.5 })
	add("box", 2.6, 6, 0.4, 1.8, { 0.6, 0.8, 1 })
	add("ball", 5, 9, 1.5, 2, { 0.7, 1, 0.6 })
	-- a wall and a step: long shadows and a corner
	for i = 0, 4 do
		add("box", i - 1, 10, 0, 1, { 0.9, 0.9, 0.8 })
		add("box", i - 1, 10, 1, 1, { 0.9, 0.9, 0.8 })
	end
	BULB = make("box", 0, 0, -100, 0.25)
	BULB.unlit = true
	attr { crisp = true }
	cam { pos = { 0, -5, 4 }, rot = { tau / 4, -0.28 } }
end

-- built 4 times over, as vertices pack at 1/16 unit
function ball(n, rings)
	local p, f = {}, {}
	for r = 0, rings do
		local a = pi * r / rings
		for i = 0, n - 1 do
			local b = tau * i / n
			p[#p + 1] = { sin(a) * cos(b) * 2, sin(a) * sin(b) * 2, cos(a) * 2 }
		end
	end
	for r = 0, rings - 1 do
		for i = 0, n - 1 do
			local j = (i + 1) % n
			local a, b = r * n + i + 1, r * n + j + 1
			f[#f + 1] = { a, a + n, b + n, b }
		end
	end
	return { p = p, f = f, t = "plain" }
end

function add(name, x, y, z, size, c)
	local e = make(name, x, y, z, name == "ball" and size / 4 or size)
	e.tint = { c[1], c[2], c[3], 1 }
	THINGS[#THINGS + 1] = e
	return e
end

function draw(w, h)
	sky:fill("356")
end

function apply()
	local flat = cos(L.tilt)
	local dir = { cos(L.yaw) * flat, sin(L.yaw) * flat, -sin(L.tilt) }
	local pw = L.power
	local col = { pw, pw * (1 - L.warm * 0.4), pw * (1 - L.warm) }
	local f = L.fill
	-- once lum has a sky it keeps one, so "no sky" is the same grey both ways
	local up, down = { f, f, f }, { f, f, f }
	if L.sky then
		up, down = { f * 0.7, f, f * 1.5 }, { f * 1.1, f * 0.7, f * 0.4 }
	end
	-- a lamp sits back along its own aim, over the middle of the scene
	local back = L.height / max_of(sin(L.tilt), 0.2)
	local pos = { -dir[1] * back, 6 - dir[2] * back, L.height }
	lum {
		shape = L.shape, dir = dir, pos = pos, color = col, ambient = f,
		sky = up, ground = down, range = L.range, angle = L.angle,
	}
	shdw { on = L.shadow, size = flr(L.size), range = L.reach }
	gour(L.gour)
	fog { color = { 0.2, 0.33, 0.4 }, dist = L.fog and L.dist * 16 or 0 }
	if L.shape == "sun" then
		BULB.z = -100
	else
		BULB.x = pos[1]
		BULB.y = pos[2]
		BULB.z = pos[3]
	end
	for _, e in ipairs(THINGS) do
		e.dither = L.bands
		e.headlamp = L.lamp and 0.3 or 0
	end
end

function max_of(a, b)
	return a > b and a or b
end

function controls()
	local x, y, w = 8, 8, 176
	panel(4, 4, w + 8, 206)
	L.shape = choose(x, y, { "sun", "cone", "sphere" }, L.shape)
	L.yaw = slider(x, y + 16, w, "YAW", L.yaw, 0, tau)
	L.tilt = slider(x, y + 28, w, "TILT", L.tilt, 0.05, pi / 2)
	L.power = slider(x, y + 40, w, "POWER", L.power, 0, 2)
	L.warm = slider(x, y + 52, w, "WARM", L.warm, 0, 1)
	L.fill = slider(x, y + 64, w, "FILL", L.fill, 0, 1)
	L.range = slider(x, y + 76, w, "RANGE", L.range, 1, 40)
	L.angle = slider(x, y + 88, w, "ANGLE", L.angle, 0.05, 1.4)
	L.height = slider(x, y + 100, w, "HIGH", L.height, 1, 14)
	L.size = slider(x, y + 112, w, "MAP", L.size, 16, 2048)
	L.reach = slider(x, y + 124, w, "REACH", L.reach, 2, 40)
	L.dist = slider(x, y + 136, w, "FOG", L.dist, 4, 80)
	L.bands = flr(slider(x, y + 148, w, "BANDS", L.bands, 0, 8))
	local nx = toggle(x, y + 162, "SHADOW", "shadow")
	nx = toggle(nx, y + 162, "FOG", "fog")
	toggle(nx, y + 162, "SKY", "sky")
	nx = toggle(x, y + 176, "GOUR", "gour")
	nx = toggle(nx, y + 176, "LAMP", "lamp")
	toggle(nx, y + 176, "SPIN", "spin")
	gui:text("H HIDES THIS", x, y + 192, "678")
end

function toggle(x, y, name, k)
	local hit, nx = button(x, y, name, L[k])
	if hit then
		L[k] = not L[k]
	end
	return nx
end

function loop()
	kit_begin()
	if tap("h") then
		UI.hide = not UI.hide
	end
	if L.spin then
		THINGS[2].rz += 0.01
	end
	if not UI.hide then
		controls()
	end
	apply()
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
