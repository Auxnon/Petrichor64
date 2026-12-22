-- Codex 3.0.0 "Artichoke"
sky:fill('303')
attr { modernize = 0, glitch = { .5, .12 }, resolution = 720 }

function main()
    t = 0
    local m = img(72, 32)
    m:text('no signal', 0, 8)
    tex('m', m)
    e = make('m', 0, 5, 0)
    fit()
    cam { pos = { 0, 0, 0 }, rot = { tau / 4, 0 } }
end

-- whole pixels a letter's pixel, about a third of the window across
function fit()
    local s = attr()
    if s ~= nil and s.w ~= nil then
        e.crisp = s.w * 0.35 / 72
    end
end

function draw()
    sky:fill('303')
    if e then
        fit()
    end
end

function loop()
    t = t + 0.08
    if t > tau then
        t = 0
    end
    e.x = cos(t) * .1
end
