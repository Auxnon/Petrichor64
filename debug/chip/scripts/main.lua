-- Chip: the three chip() presets and the mon() displays on a scene that shows
-- what each one does. Run it with `chor debug/chip`. H hides the panel,
-- 1 2 3 pick a chip.
--
--   the floor    two triangles a side, with a checker: the R30 bends it (affine)
--   the posts    slow and close together: the R30's vertices wobble
--   the ramps    smooth shades: the R30 dithers them to 15-bit colour
--   the big card a few huge texels: hard edges, or the R43's 3-point smear

C = { chip = "r00", mon = "lcd", crisp = false, move = true, auto = false, t = 0, slow = 0 }

function main()
	local im = img(32, 32)
	for y = 0, 7 do
		for x = 0, 7 do
			im:rect(x * 4, y * 4, 4, 4, (x + y) % 2 == 0 and "ddc" or "465")
		end
	end
	tex("check", im)
	im = img(64, 16)
	for x = 0, 63 do
		local v = x * 4
		im:rect(x, 0, 1, 4, { v, v, v })
		im:rect(x, 4, 1, 4, { v, 0, 0 })
		im:rect(x, 8, 1, 4, { 0, v, 0 })
		im:rect(x, 12, 1, 4, { 0, 0, v })
	end
	tex("ramp", im)
	im = img(8, 8)
	im:fill("e64")
	im:rect(0, 0, 4, 4, "fd4")
	im:rect(4, 4, 4, 4, "fd4")
	im:rect(3, 3, 2, 2, "fff")
	im:pixel(1, 6, "123")
	im:pixel(6, 1, "123")
	tex("big", im)
	sheet("floor", "check", { { -4, 0, 0 }, { 4, 0, 0 }, { 4, 12, 0 }, { -4, 12, 0 } })
	sheet("ramps", "ramp", { { -2, 0, 0 }, { 2, 0, 0 }, { 2, 0, 1 }, { -2, 0, 1 } })
	sheet("card", "big", { { -1, 0, -1 }, { 1, 0, -1 }, { 1, 0, 1 }, { -1, 0, 1 } })
	mod("post", { t = { "check" } })
	make("floor", 0, 0, 0)
	make("ramps", 2, 10, 2.6, 1.6)
	CARD = make("card", 2.4, 4, 1.3)
	POSTS = {}
	for i = 1, 4 do
		POSTS[i] = make("post", i * 1.1 - 4, 5 + i * 0.4, 0.3, 0.6)
	end
	pick(C.chip)
end

function sheet(name, t, v)
	mod(name, { v = v, i = { 0, 1, 2, 0, 2, 3 }, u = { { 0, 1 }, { 1, 1 }, { 1, 0 }, { 0, 0 } }, t = t })
end

function draw(w, h)
	sky:fill("235")
end

-- a chip sets the resolution and fog, so the display goes on after it
function pick(c)
	C.chip = c
	chip(c)
	mon(C.mon)
	attr { crisp = C.crisp }
end

function controls()
	local x, y = 8, 8
	panel(4, 4, 184, 66)
	local c = choose(x, y, { "r00", "r43", "r30" }, C.chip)
	local m = choose(x, y + 15, { "lcd", "slot", "grille" }, C.mon)
	if c ~= C.chip or m ~= C.mon then
		C.mon = m
		pick(c)
	end
	local hit, nx = button(x, y + 30, "MOVE", C.move)
	if hit then
		C.move = not C.move
	end
	hit, nx = button(nx, y + 30, "AUTO", C.auto)
	if hit then
		C.auto = not C.auto
	end
	hit, nx = button(nx, y + 30, "CRISP", C.crisp)
	if hit then
		C.crisp = not C.crisp
		pick(C.chip)
	end
	gui:text("ENGINE SAYS " .. C.says, x, y + 47, "9ab")
end

function loop()
	kit_begin()
	if tap("h") then
		UI.hide = not UI.hide
	end
	for i, c in ipairs({ "r00", "r43", "r30" }) do
		if tap("" .. i) then
			pick(c)
		end
	end
	C.t += 1
	if C.auto and C.t % 120 == 0 then
		local after = { r00 = "r43", r43 = "r30", r30 = "r00" }
		pick(after[C.chip])
	end
	-- asked for now and then: each call waits on the engine
	if C.t % 30 == 1 then
		C.says = chip() .. " " .. mon()
	end
	if C.move then
		C.slow += 0.004
	end
	for i, p in ipairs(POSTS) do
		p.rz = C.slow * i
	end
	CARD.rz = sin(C.slow) * 0.5
	cam { pos = { sin(C.slow * 0.7) * 1.2, -4, 2.2 }, rot = { tau / 4, -0.14 } }
	if not UI.hide then
		controls()
	end
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
