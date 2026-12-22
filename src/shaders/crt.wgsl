// The last pass: the scene onto the window, flat or through a CRT, and the
// small pass before it that blurs the scene for the tube's glow. A module of
// its own (post.rs): it shares nothing with shader.wgsl but the uniforms.

struct Globals {
	view: mat4x4<f32>,
	proj: mat4x4<f32>,
	// [0] time, window w, window h, cells across
	// [1] warp, noise, glow, gain (attr's, limited by ScreenBinds)
	// [2] w: modernize
	adjustments: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var t_scene: texture_2d<f32>;
@group(0) @binding(2) var s_scene: sampler;
@group(1) @binding(0) var t_glow: texture_2d<f32>;
@group(1) @binding(1) var s_glow: sampler;

struct Frag {
	@builtin(position) pos: vec4<f32>,
	@location(0) uv: vec2<f32>,
};

@vertex
fn post_vs(@builtin(vertex_index) i: u32) -> Frag {
	let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
	var out: Frag;
	out.pos = vec4<f32>(p * 2. - 1., 0., 1.);
	out.uv = vec2<f32>(p.x, 1. - p.y);
	return out;
}

// The tube's cells, across and down (Gfx::grid): the last may hang off.
fn cells() -> vec2<f32> {
	let a = globals.adjustments[0];
	return vec2<f32>(a.w, a.w * a.z / a.y);
}

// The scene has a pixel a cell: read it, not a point between two.
fn cell_at(c: vec2<f32>) -> vec3<f32> {
	let top = vec2<i32>(textureDimensions(t_scene)) - 1;
	return textureLoad(t_scene, clamp(vec2<i32>(c), vec2<i32>(0), top), 0).rgb;
}

fn hash(p: vec2<f32>) -> f32 {
	return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Where in the picture, from its middle, the tube shows at a point of the
// window, from its middle. crisp::bend is the same in Rust: change both.
fn bend(d: vec2<f32>, warp: f32) -> vec2<f32> {
	let r = dot(d, d) * 4.;
	return d * (1. + warp * 0.09 * r * r);
}

fn monitor(at: vec2<f32>) -> vec3<f32> {
	let time = globals.adjustments[0].x;
	let look = globals.adjustments[1];
	let noise = look.y;
	let glow = look.z;

	let d = bend(at - 0.5, look.x);
	let edge = clamp(d, vec2<f32>(-0.5), vec2<f32>(0.5));
	let off = d - edge;
	if (any(off != vec2<f32>(0.))) {
		// the bezel: lit by the picture's edge beside it
		let shape = min(abs(abs(edge.x) - abs(edge.y)), 0.25);
		let lit = textureSampleLevel(t_glow, s_glow, edge + 0.5, 0.).rgb;
		let away = length(off);
		// a dark lip between the glass and the frame
		let lip = 0.25 + 0.75 * smoothstep(0.002, 0.012, away);
		return (vec3<f32>(shape * 0.35) + lit * glow * 2.4 * exp(away * -16.)) * lip;
	}

	// switching on, the first second: the picture opens from a line
	let open = max(pow(2. - min(time, 2.), 16.), 1.);
	let v = d.y * open;
	if (abs(v) > 0.5) {
		return vec3<f32>(0.);
	}
	let uv = vec2<f32>(d.x, v) + 0.5;
	let size = cells();
	var p = uv * size;

	// how far apart, in cells, red and blue land either side of green
	var split = 0.;
	var grain = 0.;
	if (noise > 0.) {
		let frame = floor(time * 30.);
		let line = floor(p.y);
		// a band rolling down the picture, torn sideways line by line
		let band = fract(uv.y - time * 0.13);
		let roll = smoothstep(0., 0.05, band) * (1. - smoothstep(0.05, 0.14, band));
		let tear = hash(vec2<f32>(line, frame)) - 0.5;
		p.x += noise * (tear * (0.3 + roll * 14. * noise) + roll * 1.5);
		split = min(noise * (0.25 + 0.2 * cos(uv.x * 32. + time * 12.) + roll), 0.7);
		let speck = hash(floor(p) + vec2<f32>(frame * 5.588 % 97., frame * 3.119 % 89.));
		grain = (speck - 0.5) * noise * (0.35 + roll * 0.5);
	}

	// a cell, softened into its neighbours along the line
	let c = floor(p);
	let f = p - c;
	let x = f.x + vec3<f32>(split, 0., -split);
	let to_r = clamp((x - 0.75) * 2., vec3<f32>(0.), vec3<f32>(1.));
	let to_l = clamp((0.25 - x) * 2., vec3<f32>(0.), vec3<f32>(1.));
	var col = cell_at(c) * (1. - to_r - to_l)
		+ cell_at(c + vec2<f32>(1., 0.)) * to_r
		+ cell_at(c - vec2<f32>(1., 0.)) * to_l;

	// Scanlines: a bright line is fat, a dark one thin. Cells of a pixel or
	// two have no room for them.
	let lum = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
	let beam = 1. - abs(f.y * 2. - 1.);
	let fat = smoothstep(0.1, 0.8, lum);
	let line = mix(0.15 + beam * 1.5, 0.45 + beam * 1.2, fat);
	let room = clamp(globals.adjustments[0].y / size.x - 1., 0., 2.) * 0.5;
	col = (col + grain * (0.15 + lum)) * mix(1., line, room) * look.w;

	if (glow > 0.) {
		col += textureSampleLevel(t_glow, s_glow, uv, 0.).rgb * glow * 0.5;
	}
	return col;
}

@fragment
fn post_fs(in: Frag) -> @location(0) vec4<f32> {
	if (globals.adjustments[2].w > 0.) {
		return textureSampleLevel(t_scene, s_scene, in.uv, 0.);
	}
	return vec4<f32>(monitor(in.uv), 1.);
}

// The scene blurred onto a target a hundred or so pixels wide: what the glow
// reads, once a pixel. Bright cells count for more.
@fragment
fn glow_fs(in: Frag) -> @location(0) vec4<f32> {
	let size = cells();
	let reach = size.x * 0.045;
	var sum = vec3<f32>(0.);
	var all = 0.;
	for (var y = -5; y <= 5; y++) {
		for (var x = -5; x <= 5; x++) {
			let o = vec2<f32>(f32(x), f32(y)) / 5.;
			let w = exp(dot(o, o) * -2.5);
			let c = cell_at(clamp(in.uv * size + o * reach, vec2<f32>(0.), size - 0.5));
			sum += c * w * max(c.r, max(c.g, c.b));
			all += w;
		}
	}
	return vec4<f32>(sum / all, 1.);
}
