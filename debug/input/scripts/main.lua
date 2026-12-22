-- Input: everything that comes in, as a cart hears it. Run it with
-- `chor debug/input`.
--
-- Keys and buttons are bright while down and stay tinted once they've been
-- seen, so a pass over the keyboard or pad shows what never arrives. The red
-- edge is attr().inset, where a phone draws its bars. Every finger gets a box
-- with its id, bigger the harder it presses. Click CLEAR to start again.

ROWS = {
	{ { "escape", "ESC", 2 }, "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "=", { "back", "BK", 2 } },
	{ { "tab", "TAB", 2 }, "q", "w", "e", "r", "t", "y", "u", "i", "o", "p", { "lbracket", "(", 1 }, { "rbracket", ")", 1 }, { "\\", "\\", 2 } },
	{ { "capital", "CAP", 2 }, "a", "s", "d", "f", "g", "h", "j", "k", "l", ";", "'", { "enter", "ENT", 3 } },
	{ { "shift", "SHIFT", 3 }, "z", "x", "c", "v", "b", "n", "m", ",", ".", "/", { "up", "UP", 2 }, { "del", "DEL", 2 } },
	{ { "ctrl", "CTL", 2 }, { "super", "SUP", 2 }, { "alt", "ALT", 2 }, { "space", "SPACE", 5 }, { "left", "L", 2 }, { "down", "DN", 2 }, { "right", "R", 2 } },
}
PAD = {
	{ "ltrigger", "LT", 0, 0 }, { "lbumper", "LB", 0, 12 }, { "rtrigger", "RT", 120, 0 }, { "rbumper", "RB", 120, 12 },
	{ "dup", "U", 14, 28 }, { "dleft", "L", 0, 40 }, { "dright", "R", 28, 40 }, { "ddown", "D", 14, 52 },
	{ "north", "N", 120, 28 }, { "west", "W", 106, 40 }, { "east", "E", 134, 40 }, { "south", "S", 120, 52 },
	{ "select", "SEL", 46, 28 }, { "start", "STA", 76, 28 }, { "lstick", "LS", 46, 40 }, { "rstick", "RS", 82, 40 },
}

function main()
	attr { crisp = true }
	clear_all()
end

function clear_all()
	SEEN = {}
	TYPED = ""
	CIN = ""
	COUNT = { m1 = 0, m2 = 0, m3 = 0 }
	WAS = {}
	WHEEL = 0
	MOST = 0
end

function draw(w, h)
	sky:fill("123")
end

function lamp(x, y, w, h, id, label, on)
	if on then
		SEEN[id] = true
	end
	gui:rect(x, y, w, h, on and "fd4" or (SEEN[id] and "375" or "345"))
	gui:text(label, x + flr((w - #label * 8) / 2) + 1, y + flr((h - 8) / 2), on and "123" or "cde")
end

function keyboard(x, y)
	for r, row in ipairs(ROWS) do
		local kx = x
		for _, k in ipairs(row) do
			local name, label, w = k, k, 1
			if type(k) == "table" then
				name, label, w = k[1], k[2], k[3]
			end
			local pw = w * 18 - 1
			lamp(kx, y + (r - 1) * 14, pw, 13, "k" .. name, label, key(name))
			kx += w * 18
		end
	end
end

function mouse(x, y)
	local m = UI.m
	for i, b in ipairs({ "m1", "m2", "m3" }) do
		if m[b] and not WAS[b] then
			COUNT[b] += 1
		end
		WAS[b] = m[b]
		lamp(x + (i - 1) * 40, y, 38, 13, b, b .. " " .. COUNT[b] % 10, m[b])
	end
	WHEEL += m.scroll
	gui:text("X " .. short(m.x) .. " Y " .. short(m.y), x, y + 17, "cde")
	gui:text("MOVE " .. short(m.dx) .. " " .. short(m.dy), x, y + 27, "cde")
	gui:text("WHEEL " .. short(WHEEL), x, y + 37, "cde")
	gui:text("RAY " .. short(m.vx) .. " " .. short(m.vy) .. " " .. short(m.vz), x, y + 47, "9ab")
	local hit = button(x, y + 58, "CLEAR", false)
	if hit then
		clear_all()
	end
end

function stick(x, y, ax, ay)
	gui:rect(x, y, 25, 25, "345")
	gui:rect(x + 12, y, 1, 25, "567")
	gui:rect(x, y + 12, 25, 1, "567")
	-- up on the stick is positive
	gui:rect(x + 11 + flr(abtn(ax) * 11 + 0.5), y + 11 - flr(abtn(ay) * 11 + 0.5), 3, 3, "fd4")
end

function pad(x, y)
	for _, b in ipairs(PAD) do
		local w = #b[2] * 8 + 4
		if b[3] == 120 and #b[2] == 2 then
			w = 26
		end
		lamp(x + b[3], y + b[4], w, 11, "b" .. b[1], b[2], btn(b[1]))
	end
	-- how far each trigger is squeezed
	gui:rect(x + 24, y + 4, 20, 3, "345")
	bar(x + 24, y + 4, flr(abtn("ltrigger") * 20), 3, "fd4")
	gui:rect(x + 96, y + 4, 20, 3, "345")
	bar(x + 96, y + 4, flr(abtn("rtrigger") * 20), 3, "fd4")
	stick(x + 44, y + 54, "laxisx", "laxisy")
	stick(x + 76, y + 54, "raxisx", "raxisy")
end

function tail(s, n)
	return #s > n and string.sub(s, -n) or s
end

function insets()
	local i = UI.s.inset
	local px = UI.s.gui_scale
	local t, r, b, l = flr(i.top / px), flr(i.right / px), flr(i.bottom / px), flr(i.left / px)
	bar(0, 0, gui.w, t, "f436")
	bar(0, gui.h - b, gui.w, b, "f436")
	bar(0, 0, l, gui.h, "f436")
	bar(gui.w - r, 0, r, gui.h, "f436")
	return t, l
end

function fingers()
	local t = TOUCH_FAKE or touches()
	if #t > MOST then
		MOST = #t
	end
	for _, f in ipairs(t) do
		local fx = flr(f.x * UI.s.w / UI.s.gui_scale)
		local fy = flr(f.y * UI.s.h / UI.s.gui_scale)
		local r = 12 + flr(f.pressure * 8)
		local c = f.pen and "4df" or "f4a"
		gui:rect(fx - r, fy - r, r * 2, 1, c)
		gui:rect(fx - r, fy + r, r * 2, 1, c)
		gui:rect(fx - r, fy - r, 1, r * 2, c)
		gui:rect(fx + r, fy - r, 1, r * 2 + 1, c)
		gui:text((f.pen and "PEN " or "") .. f.id, fx - 3, fy - r - 9, c)
	end
	return #t
end

function loop()
	kit_begin()
	TYPED = tail(TYPED .. cin(true), 30)
	CIN = tail(CIN .. cin(), 30)
	local top, left = insets()
	local x, y = left + 7, top + 5
	local s = UI.s
	gui:text(s.os .. " " .. s.form .. " " .. s.w .. "X" .. s.h .. " AT " .. short(s.scale) .. (s.touch and " TOUCH" or ""), x, y, "fd4")
	keyboard(x, y + 12)
	mouse(x, y + 88)
	pad(x + 152, y + 88)
	gui:text("TYPED " .. TYPED, x, y + 172, "cde")
	gui:text("KEYS  " .. CIN, x, y + 182, "cde")
	local n = fingers()
	gui:text("FINGERS " .. n .. "  MOST AT ONCE " .. MOST, x, y + 194, "9ab")
	gui:rect(UI.x - 4, UI.y, 9, 1, "f0f")
	gui:rect(UI.x, UI.y - 4, 1, 9, "f0f")
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
