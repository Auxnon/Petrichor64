-- The stand-in for a tool this chor doesn't have: the nil app's "no signal",
-- over the running app, naming what's missing (command::open_nil_tool). The
-- tools are apps of their own, so a build may leave any of them out. Any key
-- or click closes it, and the engine brings back the tool that was up.

NAME = "that tool"
T = 0

function wake(why, name)
	if why == "missing" and name ~= nil then
		NAME = name
		T = 0
	end
end

function main()
	attr({ front = true })
end

function loop()
	T = T + 1
	local w = gui.w
	local h = gui.h
	gui:clr()
	gui:rect(0, 0, w, h, "303")
	-- the nil app's drift
	local dx = flr(cos(T * 0.08) * 2)
	local s = "no signal"
	gui:text(s, (w - #s * 8) // 2 + dx, h // 2 - 14, "FFF", true)
	local m = NAME .. " isn't in this chor"
	gui:text(m, (w - #m * 8) // 2, h // 2 + 2, "C8C", true)
	local k = "any key to go back"
	gui:text(k, (w - #k * 8) // 2, h // 2 + 18, "848", true)
	-- not the key press that opened it
	if T > 20 then
		local m1 = mus().m1
		if #cin() > 0 or key("escape", true) or key("enter", true) or key("space", true) or m1 then
			app.close()
		end
	end
end
