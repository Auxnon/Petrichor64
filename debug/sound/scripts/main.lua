-- Sound: every waveform, the envelope and each channel effect, with what the
-- synth says it is doing. Run it with `chor debug/sound`.
--
-- Play on the keys Z to M (and S D G H J for the black ones), or click the
-- piano. Everything goes to channel 1. The bars at the bottom are sounds().

PIANO = { "z", "s", "x", "d", "c", "v", "g", "b", "h", "n", "j", "m" }
WHITE = { 1, 3, 5, 6, 8, 10, 12 }
BLACK = { { 2, 1 }, { 4, 2 }, { 7, 4 }, { 9, 5 }, { 11, 6 } }
CH = 1
A = {
	wave = "square", oct = 0, len = 0.5,
	wid = 0.25, atk = 0.004, dec = 0, sus = 1, rel = 0.1,
	filt = "off", cut = 1200, q = 2, echo = 0, back = 0.4, verb = 0,
	grit = 0, mode = "soft", bits = 0, rate = 0,
}
SENT = {}
PEAK = {}
MIC = false
LAST = 0

function main()
	attr { crisp = true, lanes = { 8, 8 } }
	apply()
end

function draw(w, h)
	sky:fill("123")
end

-- send what changed since the last send, so a held slider isn't a flood
function send(name, sig, f)
	if SENT[name] ~= sig then
		SENT[name] = sig
		f()
	end
end

function sig(...)
	local s = ""
	for _, v in ipairs({ ... }) do
		s = s .. v .. " "
	end
	return s
end

function apply()
	send("instr", sig(A.wave, A.wid, A.atk, A.dec, A.sus, A.rel), send_instr)
	send("filt", sig(A.filt, A.cut, A.q), send_filt)
	send("echo", sig(A.echo, A.back), send_echo)
	send("verb", sig(A.verb), send_verb)
	send("grit", sig(A.grit, A.mode), send_grit)
	send("crsh", sig(A.bits, A.rate), send_crsh)
end

function send_instr()
	instr(1, A.wave, { wid = A.wid, atk = A.atk, dec = A.dec, sus = A.sus, rel = A.rel })
end

function send_filt()
	filt(CH, A.filt, A.cut, A.q)
end

function send_echo()
	echo(CH, A.echo, A.back)
end

function send_verb()
	verb(CH, A.verb)
end

function send_grit()
	grit(CH, A.grit, A.mode)
end

function send_crsh()
	crsh(CH, A.bits < 1 and 0 or flr(A.bits), A.rate)
end

function play(i)
	LAST = 261.63 * 2 ^ ((i - 1) / 12 + A.oct)
	note(LAST, A.len, CH, 1)
end

function piano(x, y)
	local hit = nil
	for i, n in ipairs(WHITE) do
		local kx = x + (i - 1) * 16
		gui:rect(kx, y, 15, 40, key(PIANO[n]) and "fd4" or "eee")
		gui:text(PIANO[n], kx + 4, y + 30, "456")
		if UI.click and inside(kx, y, 15, 40) then
			hit = n
		end
	end
	for _, b in ipairs(BLACK) do
		local kx = x + b[2] * 16 - 5
		gui:rect(kx, y, 9, 24, key(PIANO[b[1]]) and "fd4" or "234")
		if UI.click and inside(kx, y, 9, 24) then
			hit = b[1]
		end
	end
	for i, k in ipairs(PIANO) do
		if tap(k) then
			play(i)
		end
	end
	if hit then
		play(hit)
	end
end

function meters(x, y, w)
	S = sounds(S)
	local nch, nseq, nv = S[3], S[4], S[5]
	gui:text("VOICES " .. nv .. "  LAST " .. flr(LAST) .. "HZ", x, y, "9ab")
	for c = 0, 7 do
		local v = S[6 + c] or 0
		local p = PEAK[c] or 0
		PEAK[c] = v > p and v or p * 0.92
		local bw = clamp(PEAK[c], 0, 1) * (w - 16)
		gui:text("" .. c, x, y + 10 + c * 8, c == CH and "fd4" or "567")
		gui:rect(x + 12, y + 12 + c * 8, w - 16, 4, "234")
		bar(x + 12, y + 12 + c * 8, bw, 4, v > 0.95 and "f43" or "4d8")
	end
end

function loop()
	kit_begin()
	local x, y, w = 6, 4, 148
	A.wave = choose(x, y, { "square", "pulse", "saw", "tri", "sine", "noise" }, A.wave)
	y = 20
	gui:text("INSTRUMENT", x, y, "fd4")
	A.len = slider(x, y + 10, w, "LEN", A.len, 0.05, 3)
	A.oct = flr(slider(x, y + 22, w, "OCT", A.oct, -3, 3) + 0.5)
	A.wid = slider(x, y + 34, w, "WIDTH", A.wid, 0.02, 0.98)
	A.atk = slider(x, y + 46, w, "ATK", A.atk, 0, 1)
	A.dec = slider(x, y + 58, w, "DEC", A.dec, 0, 1)
	A.sus = slider(x, y + 70, w, "SUS", A.sus, 0, 1)
	A.rel = slider(x, y + 82, w, "REL", A.rel, 0, 2)
	local rx = x + w + 8
	gui:text("CHANNEL 1", rx, y, "fd4")
	A.cut = slider(rx, y + 10, w, "CUT", A.cut, 60, 8000)
	A.q = slider(rx, y + 22, w, "Q", A.q, 0.5, 12)
	A.echo = slider(rx, y + 34, w, "ECHO", A.echo, 0, 1)
	A.back = slider(rx, y + 46, w, "BACK", A.back, 0, 0.9)
	A.verb = slider(rx, y + 58, w, "VERB", A.verb, 0, 1)
	A.grit = slider(rx, y + 70, w, "GRIT", A.grit, 0, 1)
	A.bits = slider(rx, y + 82, w, "BITS", A.bits, 0, 12)
	A.rate = slider(rx, y + 94, w, "RATE", A.rate, 0, 12000)
	A.filt = choose(x, y + 110, { "off", "low", "high", "band", "notch" }, A.filt)
	A.mode = choose(x, y + 189, { "soft", "hard", "fold" }, A.mode)
	piano(x, y + 128)
	local hit, nx = button(x, y + 174, "STOP", false)
	if hit then
		mute()
	end
	hit = button(nx, y + 174, "MIC", MIC)
	if hit then
		if MIC then
			hear()
			MIC = false
		else
			-- headphones: near a speaker this howls
			MIC = hear(CH)
		end
	end
	meters(x + 128, y + 128, 176)
	apply()
	if TEST_HOOK ~= nil then
		TEST_HOOK()
	end
end
