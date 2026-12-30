//! Two engine instances in one process, on one wgpu device, with no window:
//! the host API end to end. Needs a GPU adapter (any backend, a software one
//! will do); without one the test says so and passes.
#![cfg(all(feature = "headed", not(target_arch = "wasm32")))]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use petrichor64::host::{Arg, Call, Cart, HostGpu, Input, Options, Policy, Request};
use petrichor64::winit::keyboard::KeyCode;
use petrichor64::{wgpu, Instance};

/// Reports what it can reach, echoes host messages, says when `a` goes down,
/// and asks for a window title.
const CART: &str = r#"
function main()
    host.send("reach conn=" .. type(conn) .. " io=" .. type(io) .. " sub=" .. type(sub))
    attr { title = "probe" }
    sky:fill("f00")
end
DOWN = false
function loop()
    local m = host.recv()
    while m do
        host.send("echo " .. m)
        m = host.recv()
    end
    local now = key("a")
    if now ~= DOWN then
        DOWN = now
        host.send(now and "a down" or "a up")
    end
end
"#;

/// Calls by name: each global says when it ran and how many loops had run,
/// the loop after says what it saw, `kinds` reports its argument types and
/// calls the host back, `echo` answers with `host.call`s, and `paint` turns
/// the sky green (seen even where `host` is nil, in a sandbox).
/// silt-safe style (AGENTS.md): calls hoisted out of concatenations.
const CALL_CART: &str = r#"
function main()
    S = { loops = 0, last = 'none', fresh = false }
    sky:fill("f00")
    if host then
        host.send("ready")
    end
end
function said(what)
    S.last = what
    S.fresh = true
    if host then
        local n = tostring(S.loops)
        local m = "call " .. what .. " at " .. n
        host.send(m)
    end
end
function mark(k, v)
    local w = k .. "=" .. v
    said(w)
end
function kinds(s, n, b, z)
    local ts = type(s)
    local tn = type(n)
    local tb = type(b)
    local tz = type(z)
    local w = ts .. " " .. tn .. " " .. tb .. " " .. tz
    said(w)
    local more = n + 1
    local flip = not b
    host.call("kinds", s, more, flip, z)
end
function paint()
    sky:fill("0f0")
    said("paint")
end
function echo(v)
    host.call("echoed", v)
    host.call("bare")
end
function loop()
    S.loops = S.loops + 1
    local typed = cin(true)
    if typed ~= "" and host then
        local m = "typed " .. typed
        host.send(m)
    end
    if S.fresh then
        S.fresh = false
        if host then
            local n = tostring(S.loops)
            local m = "loop " .. n .. " saw " .. S.last
            host.send(m)
        end
    end
end
"#;

fn cart_dir(name: &str) -> PathBuf {
    cart_dir_with(name, CART)
}

fn cart_dir_with(name: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("p64-host-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("scripts/main.lua"), src).unwrap();
    // `pack` wants an icon in the cart's root: the png the zip rides on.
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/petrichor-small-icon.png"
        ),
        dir.join("icon.png"),
    )
    .unwrap();
    dir
}

fn gpu() -> Option<HostGpu> {
    let instance = wgpu::Instance::default();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some(HostGpu {
        device,
        queue,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
    })
}

/// Tick and draw every instance at the engine's pace until `done`, or fail.
fn run(
    insts: &mut [Instance],
    heard: &mut [Vec<String>],
    start: Instant,
    what: &str,
    done: impl Fn(&[Vec<String>]) -> bool,
) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        for (inst, heard) in insts.iter_mut().zip(heard.iter_mut()) {
            if inst.frame(start.elapsed()) {
                inst.render();
            }
            heard.extend(inst.messages());
        }
        if done(heard) {
            return;
        }
        assert!(
            Instant::now() < until,
            "timed out waiting for {what}: heard {heard:?}"
        );
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn has(heard: &[String], msg: &str) -> bool {
    heard.iter().any(|m| m == msg)
}

/// The middle pixel of an instance's texture.
fn middle_pixel(gpu: &HostGpu, inst: &Instance, size: (u32, u32)) -> [u8; 4] {
    pixel_at(gpu, inst, (size.0 / 2, size.1 / 2))
}

fn pixel_at(gpu: &HostGpu, inst: &Instance, at: (u32, u32)) -> [u8; 4] {
    let texture = inst.texture().texture();
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: at.0,
                y: at.1,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..4);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    [data[0], data[1], data[2], data[3]]
}

#[test]
fn two_instances_side_by_side() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the host test");
        return;
    };
    let size = (320, 240);
    let quiet = |policy: Policy| Policy {
        audio: false,
        ..policy
    };
    // An open cart from a folder, and a sandboxed one (but for the host
    // channel, so it can report) from bytes.
    let dir = cart_dir("a");
    let packed = dir.with_extension("game.png");
    petrichor64::pack(&dir.to_string_lossy(), Some(&packed.to_string_lossy()))
        .expect("packing the test cart");
    let bytes = std::fs::read(&packed).unwrap();
    let options = |cart, policy| Options {
        saves: vec![],
        cart,
        size,
        scale: 1.0,
        policy,
    };
    let mut insts = vec![
        Instance::new(
            &gpu,
            options(Cart::Path(dir.clone()), quiet(Policy::open())),
        )
        .unwrap(),
        Instance::new(
            &gpu,
            options(
                Cart::Bytes(bytes),
                quiet(Policy {
                    host_messages: true,
                    ..Policy::sandbox()
                }),
            ),
        )
        .unwrap(),
    ];
    let mut heard = vec![Vec::new(), Vec::new()];
    let start = Instant::now();

    // Each cart reaches what its policy allows.
    run(&mut insts, &mut heard, start, "both carts to start", |h| {
        h.iter().all(|h| h.iter().any(|m| m.starts_with("reach")))
    });
    assert!(
        has(&heard[0], "reach conn=function io=table sub=function"),
        "{heard:?}"
    );
    assert!(has(&heard[1], "reach conn=nil io=nil sub=nil"), "{heard:?}");

    // What a cart wants of a window arrives as a request, to grant or not.
    let mut titled = false;
    for _ in 0..200 {
        insts[0].frame(start.elapsed());
        titled |= insts[0]
            .requests()
            .contains(&Request::Title("probe".into()));
        if titled {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(titled, "the title request never came");

    // Host messages go to the instance they were posted to.
    insts[1].post("ping".into());
    run(&mut insts, &mut heard, start, "the echo", |h| {
        has(&h[1], "echo ping")
    });
    assert!(!has(&heard[0], "echo ping"));

    // Input goes to the instance it was given to, and no other.
    insts[0].input(Input::Key {
        code: KeyCode::KeyA,
        pressed: true,
    });
    run(&mut insts, &mut heard, start, "the key", |h| {
        has(&h[0], "a down")
    });
    insts[0].input(Input::FocusLost);
    run(&mut insts, &mut heard, start, "the key let go", |h| {
        has(&h[0], "a up")
    });
    assert!(!heard[1].iter().any(|m| m.starts_with("a ")), "{heard:?}");

    // Both draw into textures of their own, of the size asked for.
    for inst in &insts {
        let t = inst.texture().texture();
        assert_eq!((t.width(), t.height()), size);
        let px = middle_pixel(&gpu, inst, size);
        assert!(
            px[0] > 200 && px[1] < 60 && px[2] < 60,
            "the red sky, got {px:?}"
        );
    }
    insts[1].resize((200, 100), 1.0);
    let t = insts[1].texture().texture();
    assert_eq!((t.width(), t.height()), (200, 100));

    drop(insts);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&packed);
}

/// A click at a pixel of the instance.
#[cfg(feature = "studio")]
fn click(inst: &mut Instance, x: f32, y: f32) {
    use petrichor64::host::Button;
    inst.input(Input::PointerMoved { x, y });
    for pressed in [true, false] {
        inst.input(Input::Button {
            button: Button::Left,
            pressed,
        });
    }
}

/// Tick and draw a few frames, collecting what the instance asked for.
#[cfg(feature = "studio")]
fn settle(inst: &mut Instance, start: Instant) -> Vec<Request> {
    let mut asked = vec![];
    let until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < until {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        asked.extend(inst.requests());
        std::thread::sleep(Duration::from_millis(4));
    }
    asked
}

/// The gear in the corner opens the console and the command strip and asks
/// for the keyboard; the strip's share button packs the app. A cart with no
/// console gets no gear.
#[cfg(feature = "studio")]
#[test]
fn the_gear_opens_the_console_and_strip() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the strip test");
        return;
    };
    let size = (320u32, 240u32);
    let (w, h) = (size.0 as f32, size.1 as f32);
    let dir = cart_dir("strip");
    let options = |policy| Options {
        saves: vec![],
        cart: Cart::Path(dir.clone()),
        size,
        scale: 1.0,
        policy,
    };
    let quiet = |policy: Policy| Policy {
        audio: false,
        ..policy
    };
    let mut inst = Instance::new(&gpu, options(quiet(Policy::open()))).unwrap();
    let start = Instant::now();
    let mut heard = vec![Vec::new()];
    run(
        std::slice::from_mut(&mut inst),
        &mut heard,
        start,
        "the cart to start",
        |h| h[0].iter().any(|m| m.starts_with("reach")),
    );
    settle(&mut inst, start);
    // The far left of the bottom row is the app's red sky until the strip
    // is out, and the strip's dark bar after.
    let bar = (3, size.1 - 3);
    let red = |px: [u8; 4]| px[0] > 150 && px[1] < 80;
    assert!(red(pixel_at(&gpu, &inst, bar)), "sky before the gear");

    // The gear: bottom right corner.
    click(&mut inst, w - 4., h - 4.);
    let asked = settle(&mut inst, start);
    assert!(
        asked.contains(&Request::Keyboard(true)),
        "the gear asks for the keyboard: {asked:?}"
    );
    let px = pixel_at(&gpu, &inst, bar);
    assert!(!red(px), "the strip's bar is drawn, got {px:?}");

    // Share is the last of five centred tools; its choices are three, with
    // the zip in the middle. Cells are 12 gui pixels: find how wide that is
    // here by trying, since the gui layer needn't be the window's size.
    let mut shared = None;
    for cell in [12., 16., 20., 24., 28.] {
        click(&mut inst, w / 2. + cell * 2., h - 4.);
        settle(&mut inst, start);
        click(&mut inst, w / 2., h - 4.);
        let asked = settle(&mut inst, start);
        shared = asked.into_iter().find_map(|r| match r {
            Request::Share { path, mime } => Some((path, mime)),
            _ => None,
        });
        if shared.is_some() {
            break;
        }
    }
    let (path, mime) = shared.expect("share then zip asks the host to share a file");
    assert_eq!(mime, "application/zip");
    assert_eq!(path, dir.with_extension("zip"));
    let zip = std::fs::read(&path).expect("the zip was written");
    assert_eq!(&zip[..2], b"PK");
    let name = format!(
        "{}/scripts/main.lua",
        dir.file_name().unwrap().to_string_lossy()
    );
    assert!(
        zip.windows(name.len()).any(|w| w == name.as_bytes()),
        "the zip holds {name}"
    );

    // The picture next to it is a game: the icon with the same files zipped
    // behind it, which another instance loads from bytes.
    let cell = (0..5)
        .map(|i| 12. + 4. * i as f32)
        .find(|cell| {
            click(&mut inst, w / 2. + cell * 2., h - 4.);
            settle(&mut inst, start);
            click(&mut inst, w / 2. - cell, h - 4.);
            let asked = settle(&mut inst, start);
            asked
                .iter()
                .any(|r| matches!(r, Request::Share { mime, .. } if *mime == "image/png"))
        })
        .expect("share then picture asks the host to share a png");
    let _ = cell;
    let game = dir.with_extension("game.png");
    let bytes = std::fs::read(&game).expect("the game.png was written");
    assert_eq!(&bytes[1..4], b"PNG");
    let mut loaded = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Bytes(bytes),
            size,
            scale: 1.0,
            policy: quiet(Policy::open()),
        },
    )
    .unwrap();
    let mut heard2 = vec![Vec::new()];
    run(
        std::slice::from_mut(&mut loaded),
        &mut heard2,
        start,
        "the exported game to start",
        |h| h[0].iter().any(|m| m.starts_with("reach")),
    );
    drop(loaded);
    let _ = std::fs::remove_file(&game);

    // The gear again puts it all away.
    click(&mut inst, w - 4., h - 4.);
    let asked = settle(&mut inst, start);
    assert!(asked.contains(&Request::Keyboard(false)), "{asked:?}");
    assert!(red(pixel_at(&gpu, &inst, bar)), "sky after closing");
    drop(inst);

    // No console, no gear: the press goes to the cart and nothing is asked.
    let mut inst = Instance::new(
        &gpu,
        options(quiet(Policy {
            host_messages: true,
            ..Policy::sandbox()
        })),
    )
    .unwrap();
    let mut heard = vec![Vec::new()];
    run(
        std::slice::from_mut(&mut inst),
        &mut heard,
        start,
        "the sandboxed cart to start",
        |h| h[0].iter().any(|m| m.starts_with("reach")),
    );
    click(&mut inst, w - 4., h - 4.);
    let asked = settle(&mut inst, start);
    assert!(
        !asked.iter().any(|r| matches!(r, Request::Keyboard(_))),
        "{asked:?}"
    );
    drop(inst);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&path);
}

/// The console app a build with no game starts on: clicking the console asks
/// the host for its file dialog, clicking beside it doesn't, and an instance
/// that may not load other apps never asks.
#[cfg(feature = "studio")]
#[test]
fn clicking_the_console_asks_for_a_file() {
    use petrichor64::host::Button;
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the console test");
        return;
    };
    let size = (320u32, 240u32);
    let (w, h) = (size.0 as f32, size.1 as f32);
    // The packed copy the engine embeds, not apps/logo it is packed from
    // (`chor pack apps/logo logo.game.png`): a stale pack fails here.
    let packed = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/logo.game.png")).unwrap();
    let options = |policy: Policy| Options {
        saves: vec![],
        cart: Cart::Bytes(packed.clone()),
        size,
        scale: 1.0,
        policy: Policy {
            audio: false,
            ..policy
        },
    };
    // Held across a few ticks: the app reads the button once a tick.
    let press = |inst: &mut Instance, start: Instant, x: f32, y: f32| {
        inst.input(Input::PointerMoved { x, y });
        settle(inst, start);
        inst.input(Input::Button {
            button: Button::Left,
            pressed: true,
        });
        let mut asked = settle(inst, start);
        inst.input(Input::Button {
            button: Button::Left,
            pressed: false,
        });
        asked.extend(settle(inst, start));
        asked
    };

    let mut inst = Instance::new(&gpu, options(Policy::open())).unwrap();
    let start = Instant::now();
    for _ in 0..3 {
        settle(&mut inst, start);
    }
    let asked = press(&mut inst, start, 6., 6.);
    assert!(
        !asked.contains(&Request::Open),
        "a click on the sky asks for nothing: {asked:?}"
    );
    let asked = press(&mut inst, start, w * 0.5, h * 0.6);
    assert_eq!(
        asked.iter().filter(|r| **r == Request::Open).count(),
        1,
        "a click on the console asks once: {asked:?}"
    );

    let mut shut = Instance::new(
        &gpu,
        options(Policy {
            load_apps: false,
            ..Policy::open()
        }),
    )
    .unwrap();
    let start = Instant::now();
    for _ in 0..3 {
        settle(&mut shut, start);
    }
    let asked = press(&mut shut, start, w * 0.5, h * 0.6);
    assert!(
        !asked.contains(&Request::Open),
        "no file dialog without load_apps: {asked:?}"
    );
}

/// Tick and draw one instance until `done` holds for what it said (messages)
/// and called (`calls()`), or fail.
fn run_calls(
    inst: &mut Instance,
    heard: &mut Vec<String>,
    called: &mut Vec<Call>,
    start: Instant,
    what: &str,
    done: impl Fn(&[String], &[Call]) -> bool,
) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        heard.extend(inst.messages());
        called.extend(inst.calls());
        if done(heard, called) {
            return;
        }
        assert!(
            Instant::now() < until,
            "timed out waiting for {what}: heard {heard:?}, called {called:?}"
        );
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// The loop count in "call <what> at <n>", for the call that said `kv`.
fn call_at(heard: &[String], kv: &str) -> Option<u64> {
    let head = format!("call {kv} at ");
    heard
        .iter()
        .find_map(|m| m.strip_prefix(&head))
        .map(|n| n.parse().expect("a loop count"))
}

#[test]
fn calls_both_ways() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the call test");
        return;
    };
    let size = (64, 48);
    let quiet = |policy: Policy| Policy {
        audio: false,
        ..policy
    };
    let options = |cart, policy| Options {
        saves: vec![],
        cart,
        size,
        scale: 1.0,
        policy,
    };
    let call_dir = cart_dir_with("calls", CALL_CART);
    let plain_dir = cart_dir("callless");
    // A cart with no assets folder at all still boots.
    std::fs::remove_dir(plain_dir.join("assets")).unwrap();
    let start = Instant::now();

    let mut inst = Instance::new(
        &gpu,
        options(Cart::Path(call_dir.clone()), quiet(Policy::open())),
    )
    .unwrap();
    // Posted before the cart has run at all: kept for it, and after main().
    assert!(inst.call("mark", ["early".into(), "1".into()]));
    let (mut heard, mut called) = (Vec::new(), Vec::new());
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "the early call",
        |h, _| {
            h.iter()
                .any(|m| m.starts_with("loop ") && m.ends_with(" saw early=1"))
        },
    );
    assert_eq!(
        heard.first().map(String::as_str),
        Some("ready"),
        "{heard:?}"
    );

    // Typed text reaches the cart's next loop as the host made it, once,
    // and a chord's letter doesn't.
    inst.input(Input::Text("H\u{e9}".into()));
    inst.input(Input::Text("!".into()));
    inst.input(Input::Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        logo: false,
    });
    inst.input(Input::Text("e".into()));
    inst.input(Input::Modifiers {
        alt: false,
        ctrl: false,
        shift: false,
        logo: false,
    });
    run_calls(&mut inst, &mut heard, &mut called, start, "typed text", |h, _| {
        h.iter().any(|m| m.starts_with("typed "))
    });
    let typed: Vec<&String> = heard.iter().filter(|m| m.starts_with("typed ")).collect();
    assert_eq!(typed, ["typed H\u{e9}!"], "{heard:?}");

    // One event: the loop right after it sees it.
    assert!(inst.call("mark", ["search".into(), "oak plank".into()]));
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "the search call",
        |h, _| h.iter().any(|m| m.ends_with(" saw search=oak plank")),
    );
    let at = call_at(&heard, "search=oak plank").expect("the call ran");
    let next = format!("loop {} saw search=oak plank", at + 1);
    assert!(heard.contains(&next), "wanted {next:?} in {heard:?}");

    // Several between two frames: all of them, in order, before one loop.
    heard.clear();
    for k in ["a", "b", "c"] {
        assert!(inst.call("mark", [k.into(), k.to_uppercase().into()]));
    }
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "three calls",
        |h, _| h.iter().any(|m| m.ends_with(" saw c=C")),
    );
    let ran: Vec<&String> = heard.iter().filter(|m| m.starts_with("call ")).collect();
    assert_eq!(ran.len(), 3, "{heard:?}");
    let at = call_at(&heard, "a=A").unwrap();
    for (m, kv) in ran.iter().zip(["a=A", "b=B", "c=C"]) {
        assert_eq!(**m, format!("call {kv} at {at}"), "{heard:?}");
    }
    let next = format!("loop {} saw c=C", at + 1);
    assert!(heard.contains(&next), "wanted {next:?} in {heard:?}");

    // Out: `host.call` reaches `calls()`, with or without arguments.
    assert!(inst.call("echo", ["plank".into()]));
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "host.call",
        |_, k| k.len() >= 2,
    );
    assert_eq!(
        called,
        vec![
            ("echoed".to_string(), vec![Arg::Str("plank".into())]),
            ("bare".to_string(), vec![])
        ]
    );

    // Strings, numbers, booleans and nil arrive as themselves, and go back so.
    called.clear();
    assert!(inst.call("kinds", ["s".into(), 3.into(), true.into(), Arg::Nil]));
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "kinds",
        |_, k| !k.is_empty(),
    );
    assert!(
        heard
            .iter()
            .any(|m| m.starts_with("call string number boolean nil at ")),
        "{heard:?}"
    );
    assert_eq!(
        called,
        vec![(
            "kinds".to_string(),
            vec![
                Arg::Str("s".into()),
                Arg::Num(4.0),
                Arg::Bool(false),
                Arg::Nil
            ]
        )]
    );

    // Past the caps, dropped.
    use petrichor64::host::{CALL_ARGS_MAX, CALL_BYTES_MAX, CALL_NAME_MAX};
    assert!(!inst.call("k".repeat(CALL_NAME_MAX + 1), []));
    assert!(!inst.call("mark", ["v".repeat(CALL_BYTES_MAX + 1).into()]));
    assert!(!inst.call("mark", vec![Arg::Nil; CALL_ARGS_MAX + 1]));

    // `paint` turns the sky green: the check the sandbox below relies on.
    assert!(inst.call("paint", []));
    run_calls(
        &mut inst,
        &mut heard,
        &mut called,
        start,
        "paint",
        |h, _| h.iter().any(|m| m.ends_with(" saw paint")),
    );
    for _ in 0..10 {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        std::thread::sleep(Duration::from_millis(17));
    }
    let px = middle_pixel(&gpu, &inst, size);
    assert!(px[1] > 200 && px[0] < 60, "the green sky, got {px:?}");
    drop(inst);

    // Sandboxed: no host channel, so no calls either way.
    let packed = call_dir.with_extension("game.png");
    petrichor64::pack(&call_dir.to_string_lossy(), Some(&packed.to_string_lossy()))
        .expect("packing the call cart");
    let bytes = std::fs::read(&packed).unwrap();
    let mut boxed =
        Instance::new(&gpu, options(Cart::Bytes(bytes), quiet(Policy::sandbox()))).unwrap();
    assert!(!boxed.call("paint", []), "a sandbox took a call");
    let until = Instant::now() + Duration::from_millis(1500);
    let mut out = Vec::new();
    while Instant::now() < until {
        if boxed.frame(start.elapsed()) {
            boxed.render();
        }
        assert!(!boxed.call("paint", []));
        out.extend(boxed.calls());
        assert!(boxed.messages().is_empty());
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(out.is_empty(), "{out:?}");
    let px = middle_pixel(&gpu, &boxed, size);
    assert!(px[0] > 200 && px[1] < 60, "still the red sky, got {px:?}");
    drop(boxed);

    // A cart with no such global doesn't hear them, and carries on.
    let mut plain = Instance::new(
        &gpu,
        options(Cart::Path(plain_dir.clone()), quiet(Policy::open())),
    )
    .unwrap();
    let mut heard = Vec::new();
    let mut called = Vec::new();
    for k in ["search", "show"] {
        assert!(plain.call(k, ["x".into()]));
    }
    plain.post("ping".into());
    run_calls(
        &mut plain,
        &mut heard,
        &mut called,
        start,
        "the echo",
        |h, _| h.iter().any(|m| m == "echo ping"),
    );
    assert!(called.is_empty(), "{called:?}");
    plain.post("pong".into());
    run_calls(
        &mut plain,
        &mut heard,
        &mut called,
        start,
        "a second echo",
        |h, _| h.iter().any(|m| m == "echo pong"),
    );
    drop(plain);

    let _ = std::fs::remove_dir_all(&call_dir);
    let _ = std::fs::remove_dir_all(&plain_dir);
    let _ = std::fs::remove_file(&packed);
}

/// Regions through the table form of `tile`, read back with `tile(x, y, z)`, and
/// the same tiles one call each for the time it takes.
const TILE_CART: &str = r#"
function main()
    local a = img(16, 16)
    a:fill("f00")
    tex("ta", a)
    local b = img(16, 16)
    b:fill("0f0")
    tex("tb", b)
    local c = img(16, 16)
    c:fill("00f")
    tex("tc", c)
    host.send("ready")
end
function say(k, x, y, z)
    local t = tile(x, y, z)
    local ts = tostring(t)
    local m = k .. "=" .. ts
    host.send(m)
end
function go()
    local n = tile({ { "ta", "TB" }, { false, { "tc", 2 } } }, 30, 31, -1)
    local m = "count=" .. tostring(n)
    host.send(m)
    say("rows00", 30, 31, -1)
    say("rows10", 31, 31, -1)
    say("rows01", 30, 32, -1)
    say("rows11", 31, 32, -1)
    tile({ "ta", "ta", "tb" }, 0, 0, 0)
    say("row", 2, 0, 0)
    tile({ { { "ta" } }, { { "tb" } } }, 5, 5, 5)
    say("layer", 5, 5, 6)
    local r = {}
    r[4] = "tc"
    tile(r, 0, 9, 0)
    say("sparse", 3, 9, 0)
    say("hole", 2, 9, 0)
    tile({ "" }, 0, 0, 0)
    say("cleared", 0, 0, 0)
    say("kept", 1, 0, 0)
    local e = make("ta", 0, 0, 0)
    e:tile({ { "ta" }, { "ta", { "tb", 1 } } }, -1, 0, 0)
    local g = e:tile(0, 1, 0)
    local gm = "grid=" .. g
    host.send(gm)
    -- a chnk: built from a table, placed over tiles, copied back out
    local c = chnk({ { "ta", false }, { "", "tb" } })
    local cw, ch, cd = tostring(c.w), tostring(c.h), tostring(c.d)
    local sz = "size=" .. cw .. "x" .. ch .. "x" .. cd
    host.send(sz)
    tile("tc", 51, 50, 0)
    tile("tc", 50, 51, 0)
    local cn = tile(c, 50, 50, 0)
    local cm = "placed=" .. tostring(cn)
    host.send(cm)
    say("c00", 50, 50, 0)
    say("c10", 51, 50, 0)
    say("c01", 50, 51, 0)
    say("c11", 51, 51, 0)
    local grabbed = chnk(50, 50, 0, 2, 2, 1)
    tile(grabbed, 60, 60, 0)
    say("g00", 60, 60, 0)
    say("g10", 61, 60, 0)
    say("g01", 60, 61, 0)
    say("g11", 61, 61, 0)
    local ok = grabbed:save("assets/made.chunk")
    local okm = "saved=" .. tostring(ok)
    host.send(okm)
    local none = chnk("nothere")
    local nm = "none=" .. tostring(none)
    host.send(nm)
    e:tile(c, 5, 5, 5)
    local eg = e:tile(6, 6, 5)
    local egm = "gridchnk=" .. eg
    host.send(egm)
    -- a box emptied, on the entity's grid and in the world
    e:tile(nil, 5, 5, 5, 2, 2, 1)
    local egone = tostring(e:tile(6, 6, 5))
    local egonem = "gridbox=" .. egone
    host.send(egonem)
    tile({ "ta", "ta", "ta", "tb", "ta" }, 70, 70, 0)
    -- the first tb east of 70,70,0, and nothing going west
    local found = hit.ray("tb", 70, 70, 0, 1, 0, 0)
    local fm = "ray=" .. tostring(flr(found.x)) .. "," .. tostring(flr(found.y)) .. "," .. tostring(flr(found.z))
    host.send(fm)
    local miss = hit.ray("tb", 70, 70, 0, -1, 0, 0)
    local mm = "raymiss=" .. tostring(miss)
    host.send(mm)
    -- the start as an entity or a vector, the direction as a vector
    e.x = 70.5
    e.y = 70.5
    e.z = 0.5
    local fe = hit.ray("tb", e, 1, 0, 0)
    local fem = "rayent=" .. tostring(flr(fe.x)) .. "," .. tostring(flr(fe.y))
    host.send(fem)
    local fv = hit.ray("tb", vec3(70, 70, 0), vec3(1, 0, 0))
    local fvm = "rayvec=" .. tostring(flr(fv.x)) .. "," .. tostring(flr(fv.y))
    host.send(fvm)
    -- a slanted one walks cell by cell, past the ta at 72,70
    local fs = hit.ray("tb", { 70.5, 72.5, 0.5 }, { 0.6, -0.4, 0 })
    local fsm = "rayslant=" .. tostring(flr(fs.x)) .. "," .. tostring(flr(fs.y))
    host.send(fsm)
    -- the entity's own grid: a world ray is turned into the grid's space
    e.x = 100
    e.y = 100
    e.z = 0
    e.rz = 1.5707963
    e:tile("tb", 3, 0, 0)
    -- grid +x now points along world +y
    local gw = e:ray("tb", { 99.5, 99.5, 0.5 }, { 0, 1, 0 })
    local gwm = "gridray=" .. tostring(flr(gw.x)) .. "," .. tostring(flr(gw.y)) .. "," .. tostring(flr(gw.z))
    host.send(gwm)
    local gx = e:ray("tb", { 99.5, 99.5, 0.5 }, { 1, 0, 0 })
    local gxm = "gridraymiss=" .. tostring(gx)
    host.send(gxm)
    local gl = e:ray("tb", vec3(0.5, 0.5, 0.5), vec3(1, 0, 0), true)
    local glm = "gridraylocal=" .. tostring(flr(gl.x)) .. "," .. tostring(flr(gl.y)) .. "," .. tostring(flr(gl.z))
    host.send(glm)
    e.rz = 0
    e.x = 70.5
    e.y = 70.5
    e.z = 0.5
    -- a result goes straight back into tile, to read or to write
    local back = tile(found)
    local bkm = "rayback=" .. tostring(back)
    host.send(bkm)
    tile("ta", found + vec3(0, 1, 0))
    say("rayput", 73, 71, 0)
    tile(nil, found + vec3(0, 1, 0))
    say("raycut", 73, 71, 0)
    local fn = hit.ray("tb", e, vec3(0.6, 0.4, 0))
    local fnm = "rayslantmiss=" .. tostring(fn)
    host.send(fnm)
    local bn = tile(nil, 71, 70, 0, 3, 1, 1)
    local bm = "box=" .. tostring(bn)
    host.send(bm)
    say("box left", 70, 70, 0)
    say("box in", 73, 70, 0)
    say("box right", 74, 70, 0)
    -- and all of them
    tile()
    say("wiped", 74, 70, 0)
    local ew = tostring(e:tile(0, 1, 0))
    local ewm = "grid kept=" .. ew
    host.send(ewm)
    e:tile()
    local ew2 = tostring(e:tile(0, 1, 0))
    local ewm2 = "grid wiped=" .. ew2
    host.send(ewm2)
    host.send("checked")
end
function bundled()
    local c = chnk("made")
    if c then
        tile(c, 0, 0, 20)
        say("made", 1, 1, 20)
    else
        host.send("made=missing")
    end
end
function single()
    for z = 0, 7 do
        for y = 0, 63 do
            for x = 0, 63 do
                tile("ta", x + 100, y, z)
            end
        end
    end
    say("single", 163, 63, 7)
end
function build()
    T = {}
    for z = 1, 8 do
        local layer = {}
        for y = 1, 64 do
            local row = {}
            for x = 1, 64 do
                row[x] = "tb"
            end
            layer[y] = row
        end
        T[z] = layer
    end
    host.send("built")
end
function batch()
    tile(T, 100, 100, 0)
    say("batch", 163, 163, 7)
end
"#;

#[test]
fn tile_regions() {
    // A chunk's cells are a quarter megabyte held by value, and a debug
    // build copies a few of them through the stack on the way to a mesh:
    // more than a test thread's 2 MB.
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(tile_regions_body)
        .unwrap()
        .join()
        .unwrap();
}

fn tile_regions_body() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the tile test");
        return;
    };
    let dir = cart_dir_with("tiles", TILE_CART);
    let start = Instant::now();
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size: (64, 48),
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let mut heard = Vec::new();
    let mut called = Vec::new();
    let mut wait = |inst: &mut Instance, heard: &mut Vec<String>, msg: &'static str| {
        let from = Instant::now();
        run_calls(inst, heard, &mut called, start, msg, |h, _| {
            h.iter().any(|m| m == msg)
        });
        from.elapsed()
    };
    wait(&mut inst, &mut heard, "ready");
    // a few frames, for the textures to reach the world thread
    for _ in 0..10 {
        inst.frame(start.elapsed());
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(inst.call("go", []));
    wait(&mut inst, &mut heard, "checked");
    for want in [
        "count=3",
        "rows00=ta",
        "rows10=tb",
        "rows01=nil",
        "rows11=tc",
        "row=tb",
        "layer=tb",
        "sparse=tc",
        "hole=nil",
        "cleared=nil",
        "kept=ta",
        "grid=tb",
        "size=2x2x1",
        "placed=3",
        "c00=ta",
        "c10=tc",
        "c01=nil",
        "c11=tb",
        "g00=ta",
        "g10=tc",
        "g01=nil",
        "g11=tb",
        "saved=true",
        "none=nil",
        "gridchnk=tb",
        "gridbox=nil",
        "ray=73,70,0",
        "raymiss=nil",
        "rayent=73,70",
        "rayvec=73,70",
        "rayslant=73,70",
        "gridray=3,0,0",
        "gridraymiss=nil",
        "gridraylocal=3,0,0",
        "rayback=tb",
        "rayput=ta",
        "raycut=nil",
        "rayslantmiss=nil",
        "box=3",
        "box left=ta",
        "box in=nil",
        "box right=ta",
        "wiped=nil",
        "grid kept=tb",
        "grid wiped=nil",
    ] {
        assert!(heard.iter().any(|m| m == want), "no {want}: {heard:?}");
    }

    assert!(inst.call("single", []));
    let single = wait(&mut inst, &mut heard, "single=ta");
    assert!(inst.call("build", []));
    let build = wait(&mut inst, &mut heard, "built");
    assert!(inst.call("batch", []));
    let batch = wait(&mut inst, &mut heard, "batch=tb");
    eprintln!("32768 tiles: one call each {single:?}, building the table {build:?}, one region {batch:?}");

    drop(inst);

    // The chunk it saved into assets/ ships with the game: from the folder,
    // and packed, in a sandbox with no file access.
    let saved = std::fs::read(dir.join("assets/made.chunk")).expect("the saved chunk");
    assert!(saved.starts_with(b"P64C") && saved.len() < 64, "{} bytes", saved.len());
    let packed = dir.with_extension("game.png");
    petrichor64::pack(&dir.to_string_lossy(), Some(&packed.to_string_lossy()))
        .expect("packing the tile cart");
    let bytes = std::fs::read(&packed).unwrap();
    let quiet = |policy: Policy| Policy {
        audio: false,
        host_messages: true,
        ..policy
    };
    for (what, cart, policy) in [
        ("folder", Cart::Path(dir.clone()), quiet(Policy::open())),
        ("packed", Cart::Bytes(bytes), quiet(Policy::sandbox())),
    ] {
        let mut inst = Instance::new(
            &gpu,
            Options {
                saves: vec![],
                cart,
                size: (64, 48),
                scale: 1.0,
                policy,
            },
        )
        .unwrap();
        let mut heard = Vec::new();
        wait(&mut inst, &mut heard, "ready");
        for _ in 0..10 {
            inst.frame(start.elapsed());
            std::thread::sleep(Duration::from_millis(4));
        }
        assert!(inst.call("bundled", []));
        run_calls(&mut inst, &mut heard, &mut Vec::new(), start, what, |h, _| {
            h.iter().any(|m| m.starts_with("made="))
        });
        assert!(heard.iter().any(|m| m == "made=tb"), "{what}: {heard:?}");
    }

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&packed);
}

/// Saved slots: stowed, pulled in the same run, and again by the next one.
const SAVE_CART: &str = r#"
function main()
    local a = img(16, 16)
    a:fill("f00")
    tex("ta", a)
    local m = "has=" .. type(stow) .. "," .. type(pull)
    host.send(m)
    host.send("ready")
end
function put()
    local c = chnk({ { "ta", "", "ta" } })
    stow("game", { n = 7, name = "bo", list = { 1, 2, 3 }, deep = { ok = true, f = 1.5 }, world = c })
    stow(nil, "plain")
    host.send("stowed")
end
function get(tag)
    local g = pull("game")
    if g then
        local n, name, len = tostring(g.n), g.name, tostring(#g.list)
        local ok, f, w = tostring(g.deep.ok), tostring(g.deep.f), tostring(g.world.w)
        local m = tag .. " game=" .. n .. "," .. name .. "," .. len .. "," .. ok .. "," .. f .. "," .. w
        host.send(m)
        tile(g.world, 0, 0, 0)
        local t = tile(2, 0, 0)
        local tm = tag .. " tile=" .. tostring(t)
        host.send(tm)
    else
        local m = tag .. " game=nil"
        host.send(m)
    end
    local d = tostring(pull())
    local dm = tag .. " default=" .. d
    host.send(dm)
    local x = tostring(pull("missing"))
    local xm = tag .. " missing=" .. x
    host.send(xm)
end
function wipe()
    stow("game", nil)
    host.send("wiped")
end
function bad()
    stow("oops", { f = main })
    host.send("bad saved")
end
"#;

#[test]
fn saves_outlive_a_run() {
    // it places tiles: see `tile_regions`
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(saves_outlive_a_run_body)
        .unwrap()
        .join()
        .unwrap();
}

fn saves_outlive_a_run_body() {
    use petrichor64::host::SaveTo;
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the save test");
        return;
    };
    let dir = cart_dir_with("saves", SAVE_CART);
    let kept = dir.with_extension("kept");
    let _ = std::fs::remove_dir_all(&kept);
    let start = Instant::now();
    let boot = |saves: SaveTo, slots: Vec<(String, Vec<u8>)>| {
        Instance::new(
            &gpu,
            Options {
                cart: Cart::Path(dir.clone()),
                size: (64, 48),
                scale: 1.0,
                policy: Policy {
                    audio: false,
                    saves,
                    ..Policy::open()
                },
                saves: slots,
            },
        )
        .unwrap()
    };
    // call a global, run until `done` is heard, and take the requests made
    let go = |inst: &mut Instance, heard: &mut Vec<String>, name: &str, arg: &str, done: &str| {
        if !name.is_empty() {
            assert!(inst.call(name, [arg.into()]));
        }
        let mut asked = vec![];
        let until = Instant::now() + Duration::from_secs(20);
        while !heard.iter().any(|m| m == done) {
            if inst.frame(start.elapsed()) {
                inst.render();
            }
            heard.extend(inst.messages());
            asked.extend(inst.requests());
            assert!(Instant::now() < until, "waiting for {done}: {heard:?}");
            std::thread::sleep(Duration::from_millis(4));
        }
        // the frame after, for anything the last call asked for
        for _ in 0..5 {
            inst.frame(start.elapsed());
            asked.extend(inst.requests());
            heard.extend(inst.messages());
            std::thread::sleep(Duration::from_millis(4));
        }
        asked
    };
    let want = |heard: &[String], msg: &str| {
        assert!(heard.iter().any(|m| m == msg), "no {msg}: {heard:?}");
    };

    // In a folder.
    let mut heard = vec![];
    let mut inst = boot(SaveTo::Folder(kept.clone()), vec![]);
    go(&mut inst, &mut heard, "", "", "ready");
    want(&heard, "has=function,function");
    go(&mut inst, &mut heard, "get", "fresh", "fresh missing=nil");
    want(&heard, "fresh game=nil");
    want(&heard, "fresh default=nil");
    let asked = go(&mut inst, &mut heard, "put", "", "stowed");
    assert!(
        !asked.iter().any(|r| matches!(r, Request::Stow { .. })),
        "a folder's saves aren't the host's to keep"
    );
    go(&mut inst, &mut heard, "get", "same", "same missing=nil");
    want(&heard, "same game=7,bo,3,true,1.5,3");
    want(&heard, "same tile=ta");
    want(&heard, "same default=plain");
    drop(inst);
    let file = std::fs::read(kept.join("game.stow")).expect("the slot's file");
    assert!(file.starts_with(b"P64S"));
    assert!(kept.join("save.stow").exists());

    let mut heard = vec![];
    let mut inst = boot(SaveTo::Folder(kept.clone()), vec![]);
    go(&mut inst, &mut heard, "", "", "ready");
    go(&mut inst, &mut heard, "get", "next", "next missing=nil");
    want(&heard, "next game=7,bo,3,true,1.5,3");
    want(&heard, "next tile=ta");
    want(&heard, "next default=plain");
    // what can't be saved raises, and saves nothing
    assert!(inst.call("bad", []));
    go(&mut inst, &mut heard, "wipe", "", "wiped");
    assert!(!heard.iter().any(|m| m == "bad saved"), "{heard:?}");
    assert!(!kept.join("oops.stow").exists());
    assert!(!kept.join("game.stow").exists(), "an emptied slot's file is gone");
    assert!(kept.join("save.stow").exists());
    drop(inst);

    // Kept by the host: a request per stow, handed back to the next run.
    let mut heard = vec![];
    let mut inst = boot(SaveTo::Host, vec![]);
    go(&mut inst, &mut heard, "", "", "ready");
    let asked = go(&mut inst, &mut heard, "put", "", "stowed");
    let mut slots = vec![];
    for r in asked {
        if let Request::Stow { slot, data } = r {
            slots.push((slot, data.expect("a stowed value")));
        }
    }
    slots.sort();
    assert_eq!(
        slots.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(),
        ["game", "save"]
    );
    let asked = go(&mut inst, &mut heard, "wipe", "", "wiped");
    assert!(asked.contains(&Request::Stow {
        slot: "game".into(),
        data: None
    }));
    drop(inst);
    let mut heard = vec![];
    let mut inst = boot(SaveTo::Host, slots);
    go(&mut inst, &mut heard, "", "", "ready");
    go(&mut inst, &mut heard, "get", "host", "host missing=nil");
    want(&heard, "host game=7,bo,3,true,1.5,3");
    want(&heard, "host default=plain");
    drop(inst);

    // Nowhere: the natives aren't there.
    let mut heard = vec![];
    let mut inst = boot(SaveTo::Nowhere, vec![]);
    go(&mut inst, &mut heard, "", "", "ready");
    want(&heard, "has=nil,nil");
    drop(inst);

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&kept);
}

/// `tex`, `img` and `mod` in the forms that took over from `gimg`, `nimg`
/// and `gmod`.
const NAMES_CART: &str = r#"
function main()
    local a = img("na", 16, 16, "0F0")
    local b = img(16, 16)
    b:fill("F00")
    tex("nb", b)
    mod("namescard", { q = { { 0, 0, 0 }, { 1, 0, 0 }, { 1, 0, 1 }, { 0, 0, 1 } }, t = "na" })
    host.send("ready")
end
function say(k, v)
    local m = k .. "=" .. tostring(v)
    host.send(m)
end
function look(k, im)
    local w, h = tostring(im.w), tostring(im.h)
    local p = im:get(3, 3)
    local v = w .. "x" .. h .. " " .. p
    say(k, v)
end
function names(k, list)
    local n = tostring(#list)
    local first = tostring(list[1])
    local v = n .. " " .. first
    say(k, v)
end
function go()
    -- img('name', w, h, color) made a texture; tex('name') reads it back
    local a = tex("na")
    look("get", a)
    -- and the image it gives back knows its name
    a:fill("00F")
    tex(a)
    local again = tex("na")
    look("back", again)
    -- a copy has no name to go back under
    local c = again:copy()
    local ok = pcall(tex, c)
    say("copy", ok)
    tex("nc", c)
    local nc = tex("nc")
    look("renamed", nc)
    -- a blank image is no texture until tex names it
    local blank = img(8, 4)
    look("blank", blank)
    local ok2 = pcall(tex, blank)
    say("unnamed", ok2)
    -- models by search, under both names
    local found = mod("namesc")
    names("mod", found)
    local none = mod("no-such-model")
    names("none", none)
    -- only what was drawn goes back: a pixel inside, and a row on the edge
    local d = tex("na")
    d:pixel(3, 3, "F00")
    tex(d)
    local d1 = tex("na")
    look("dab", d1)
    local near = d1:get(4, 3)
    say("beside", near)
    d:line(0, 15, 15, 15, "FF0")
    tex(d)
    local d2 = tex("na")
    local edge = d2:get(9, 15)
    say("edge", edge)
    local kept = d2:get(3, 3)
    say("kept", kept)
    local nb = tex("nb")
    look("neighbour", nb)
    host.send("checked")
end
"#;

#[test]
fn folded_names() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the names test");
        return;
    };
    let dir = cart_dir_with("names", NAMES_CART);
    let start = Instant::now();
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size: (64, 48),
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let mut heard = Vec::new();
    let mut called = Vec::new();
    run_calls(&mut inst, &mut heard, &mut called, start, "ready", |h, _| {
        has(h, "ready")
    });
    assert!(inst.call("go", []));
    run_calls(&mut inst, &mut heard, &mut called, start, "checked", |h, _| {
        has(h, "checked")
    });
    for want in [
        "get=16x16 00ff00ff",
        "back=16x16 0000ffff",
        "copy=false",
        "renamed=16x16 0000ffff",
        "blank=8x4 00000000",
        "unnamed=false",
        "mod=1 namescard",
        "none=0 nil",
        "dab=16x16 ff0000ff",
        "beside=0000ffff",
        "edge=ffff00ff",
        "kept=ff0000ff",
        "neighbour=16x16 ff0000ff",
    ] {
        assert!(has(&heard, want), "missing {want}: {heard:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const PICK_CART: &str = r#"
function main()
    local im = img(8, 8)
    im:fill("f00")
    tex("red", im)
    cam { pos = { 0, -6, 0.5 }, rot = { pi / 2, 0 } }
    E = make("red", 0, 0, 0.5)
    host.send("ready")
end
function go()
    local h = hit.pick(0.5, 0.5)
    local m = "mid=nil"
    if h ~= nil then
        local same = tostring(h.id == E.id)
        m = "mid=" .. h.kind .. " " .. same
    end
    host.send(m)
    local c = hit.pick(0.02, 0.02)
    local n = tostring(c == nil)
    host.send("corner=" .. n)
    -- the line form, a segment as its own pair and a run of three points
    local runs = { { { 0, 0, 0 }, { 1, 0, 0 } }, { { 0, 0, 1 }, { 1, 0, 1 }, { 1, 1, 1 } } }
    local ok = pcall(mod, "pairs", { l = runs, lw = 0.05 })
    local oks = tostring(ok)
    local empty = pcall(mod, "nolines", { l = {} })
    local es = tostring(empty)
    host.send("lines=" .. oks .. " " .. es)
    host.send("checked")
end
function loop() end
"#;

/// A host that lost its device hands the instance a new one: the picture
/// comes back and the cart never restarted.
#[test]
fn rebuild_keeps_the_cart() {
    let (Some(gpu), Some(gpu2)) = (gpu(), gpu()) else {
        eprintln!("no GPU adapter: skipping the rebuild test");
        return;
    };
    let dir = cart_dir_with("rebuild", CALL_CART);
    let start = Instant::now();
    let size = (64, 48);
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size,
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let mut heard = Vec::new();
    let mut called = Vec::new();
    run_calls(&mut inst, &mut heard, &mut called, start, "ready", |h, _| {
        has(h, "ready")
    });
    assert!(inst.call("mark", ["a".into(), "1".into()]));
    run_calls(&mut inst, &mut heard, &mut called, start, "a call", |h, _| {
        call_at(h, "a=1").is_some()
    });
    let px = middle_pixel(&gpu, &inst, size);
    assert!(px[0] > 200 && px[1] < 60, "the red sky, got {px:?}");

    inst.rebuild(&gpu2);
    drop(gpu);
    assert!(inst.call("mark", ["b".into(), "2".into()]));
    run_calls(&mut inst, &mut heard, &mut called, start, "b call", |h, _| {
        call_at(h, "b=2").is_some()
    });
    let px = middle_pixel(&gpu2, &inst, size);
    assert!(px[0] > 200 && px[1] < 60, "the red sky again, got {px:?}");
    // one main(), and the loop count went on from where it was
    assert_eq!(heard.iter().filter(|m| *m == "ready").count(), 1, "{heard:?}");
    assert!(call_at(&heard, "b=2") > call_at(&heard, "a=1"), "{heard:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plain cart ray-picks its own entities (`hit.pick`), and `mod`'s line
/// form takes nested pairs.
#[test]
fn a_cart_picks_its_own_scene() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the pick test");
        return;
    };
    let dir = cart_dir_with("pick", PICK_CART);
    let start = Instant::now();
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size: (64, 48),
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let mut heard = Vec::new();
    let mut called = Vec::new();
    #[cfg(feature = "testing")]
    {
        assert!(inst.wait_ready(Duration::from_secs(20)));
        heard.extend(inst.messages());
        assert!(has(&heard, "ready"), "main() had run: {heard:?}");
    }
    run_calls(&mut inst, &mut heard, &mut called, start, "ready", |h, _| {
        has(h, "ready")
    });
    // a few frames, so the scene has been drawn through the cart's camera
    let until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < until {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(inst.call("go", []));
    run_calls(&mut inst, &mut heard, &mut called, start, "checked", |h, _| {
        has(h, "checked")
    });
    for want in ["mid=ent true", "corner=true", "lines=true false"] {
        assert!(has(&heard, want), "missing {want}: {heard:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool's key puts it to sleep and wakes it, and opening another tool puts
/// the first to sleep: only one is drawn at a time.
#[cfg(feature = "studio")]
#[test]
fn a_tools_key_puts_it_to_sleep_and_only_one_shows() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the sleep test");
        return;
    };
    let size = (320u32, 240u32);
    let dir = cart_dir("sleep");
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size,
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let start = Instant::now();
    let mut heard = vec![Vec::new()];
    run(
        std::slice::from_mut(&mut inst),
        &mut heard,
        start,
        "the cart to start",
        |h| h[0].iter().any(|m| m.starts_with("reach")),
    );
    let chord = |inst: &mut Instance, code: KeyCode| {
        let mods = |ctrl| Input::Modifiers {
            alt: false,
            ctrl,
            shift: false,
            logo: false,
        };
        inst.input(mods(true));
        inst.input(Input::Key {
            code: KeyCode::ControlLeft,
            pressed: true,
        });
        inst.input(Input::Key {
            code,
            pressed: true,
        });
        // long enough for the editor's pane to swing in
        for _ in 0..2 {
            settle(inst, start);
        }
        inst.input(Input::Key {
            code,
            pressed: false,
        });
        inst.input(Input::Key {
            code: KeyCode::ControlLeft,
            pressed: false,
        });
        inst.input(mods(false));
        for _ in 0..3 {
            settle(inst, start);
        }
    };
    let mid = (size.0 / 2, size.1 / 2);
    let red = |px: [u8; 4]| px[0] > 150 && px[1] < 80;
    settle(&mut inst, start);
    assert!(red(pixel_at(&gpu, &inst, mid)), "the app's sky to begin with");

    chord(&mut inst, KeyCode::KeyE);
    let px = pixel_at(&gpu, &inst, mid);
    assert!(!red(px), "the editor's pane is up, got {px:?}");

    chord(&mut inst, KeyCode::KeyE);
    let px = pixel_at(&gpu, &inst, mid);
    assert!(red(px), "asleep, the editor draws nothing, got {px:?}");

    chord(&mut inst, KeyCode::KeyE);
    let px = pixel_at(&gpu, &inst, mid);
    assert!(!red(px), "and it comes back, got {px:?}");

    // Another tool: the editor sleeps under it, so putting that one away
    // shows the app, not the editor.
    chord(&mut inst, KeyCode::KeyP);
    chord(&mut inst, KeyCode::KeyP);
    let px = pixel_at(&gpu, &inst, mid);
    assert!(red(px), "both asleep: the app alone, got {px:?}");

    chord(&mut inst, KeyCode::KeyE);
    let px = pixel_at(&gpu, &inst, mid);
    assert!(!red(px), "the editor again, got {px:?}");
    let _ = std::fs::remove_dir_all(dir);
}

const CRISP_CART: &str = r#"
function main()
    -- eight columns, each its own red
    local im = img(8, 8)
    for x = 0, 7 do
        im:rect(x, 0, 1, 8, { 20 + x * 30, 0, 255 })
    end
    tex("bars", im)
    sky:fill("0f0")
    cam { pos = { 0, -6, 0.5 }, rot = { pi / 2, 0 } }
    -- a wall in front of it: crisp sprites are drawn over the scene
    W = make("example", 0, -2, 0.5)
    E = make("bars", 0.13, 0, 0.57)
    E.crisp = 5
    host.send("crisp " .. tostring(E.crisp))
end
function draw(w, h)
    sky:fill("0f0")
end
function set(on)
    attr { crisp = on }
end
function at(x, y)
    local h = hit.pick(x, y)
    local m = "nil"
    if h ~= nil then
        m = tostring(h.id == E.id) .. " " .. tostring(h.u) .. "," .. tostring(h.v)
    end
    local s = attr()
    host.send("at " .. m)
    host.send("gui " .. tostring(gui.w) .. "x" .. tostring(gui.h) .. " " .. tostring(s.gui_scale))
end
function loop()
    clr()
    for x = 0, gui.w - 1, 2 do
        gui:pixel(x, 2, "fff")
    end
end
"#;

/// One row of an instance's texture.
fn row_at(gpu: &HostGpu, inst: &Instance, y: u32) -> Vec<[u8; 4]> {
    let texture = inst.texture().texture();
    let width = texture.width();
    let size = (width as u64 * 4).next_multiple_of(256);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x: 0, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size as u32),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    data.chunks_exact(4)
        .take(width as usize)
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect()
}

/// Lengths of the stretches of one colour along a row, with where they start.
fn runs(row: &[[u8; 4]]) -> Vec<(usize, usize, [u8; 4])> {
    let mut out: Vec<(usize, usize, [u8; 4])> = Vec::new();
    for (x, p) in row.iter().enumerate() {
        match out.last_mut() {
            Some(r) if r.2 == *p => r.1 += 1,
            _ => out.push((x, 1, *p)),
        }
    }
    out
}

/// `attr{crisp}` and `ent.crisp`: every pixel of the gui, and every texel of
/// the sprite, is the same whole number of window pixels, in a window neither
/// divides; and a pick hits the texel drawn there.
#[test]
fn crisp_pixels_are_all_one_size() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the crisp test");
        return;
    };
    let dir = cart_dir_with("crisp", CRISP_CART);
    let start = Instant::now();
    let size = (1244, 764);
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size,
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let (mut heard, mut called) = (Vec::new(), Vec::new());
    run_calls(&mut inst, &mut heard, &mut called, start, "main", |h, _| {
        has(h, "crisp 5") || has(h, "crisp 5.0")
    });
    let draw = |inst: &mut Instance| {
        let until = Instant::now() + Duration::from_millis(600);
        while Instant::now() < until {
            if inst.frame(start.elapsed()) {
                inst.render();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    draw(&mut inst);
    let widths = |row: &[[u8; 4]]| {
        let r = runs(row);
        let mut w: Vec<usize> = r[..r.len() - 1].iter().map(|r| r.1).collect();
        w.sort();
        w.dedup();
        w
    };
    assert_eq!(widths(&row_at(&gpu, &inst, 7)), [3], "crisp to begin with");

    // the stretched gui: 3.19 pixels each, so threes and fours
    assert!(inst.call("set", [Arg::Bool(false)]));
    draw(&mut inst);
    assert_eq!(widths(&row_at(&gpu, &inst, 8)), [3, 4]);

    assert!(inst.call("set", [Arg::Bool(true)]));
    draw(&mut inst);
    assert_eq!(widths(&row_at(&gpu, &inst, 7)), [3], "gui pixels");

    // the sprite near the middle: eight columns, five pixels each
    let y = size.1 / 2;
    let bars: Vec<_> = runs(&row_at(&gpu, &inst, y))
        .into_iter()
        .filter(|r| r.2[2] == 255 && r.2[1] == 0)
        .collect();
    let w: Vec<usize> = bars.iter().map(|r| r.1).collect();
    assert_eq!(w, [5; 8], "sprite texels: {bars:?}");

    // the first and last pixel of the third column are both texel 2
    for x in [bars[2].0, bars[2].0 + 4] {
        heard.clear();
        let at = |v: usize, of: u32| petrichor64::host::Arg::Num((v as f64 + 0.5) / of as f64);
        let src = [
            at(x, size.0),
            at(y as usize, size.1),
        ];
        assert!(inst.call("at", src));
        run_calls(&mut inst, &mut heard, &mut called, start, "a pick", |h, _| {
            h.iter().any(|m| m.starts_with("gui "))
        });
        assert!(
            heard.iter().any(|m| m.starts_with("at true 2,")),
            "at {x}: {heard:?}"
        );
        assert!(heard.iter().any(|m| m.starts_with("gui 415x255 3")), "{heard:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const CRISP_CRT_CART: &str = r#"
WARP = 0
function look(warp)
    WARP = warp
    attr { modernize = false, resolution = 320, crisp = true, warp = warp, noise = 0, glow = 0 }
end
function main()
    local im = img(8, 8)
    im:fill("00f")
    tex("blue", im)
    sky:fill("0f0")
    cam { pos = { 0, -6, 0.5 }, rot = { pi / 2, 0 } }
    E = make("blue", 0.13, 0, 0.57)
    E.crisp = 7
    look(0)
    host.send("up")
end
function draw(w, h)
    sky:fill("0f0")
end
function at(x, y)
    local h = hit.pick(x, y)
    local s = attr()
    host.send("at " .. tostring(h and h.u) .. " gui " .. gui.w .. "x" .. gui.h .. " " .. s.cell)
end
function where()
    local m = mus()
    local s = attr()
    host.send("mus " .. flr(m.x * s.w / s.gui_scale) .. "," .. flr(m.y * s.h / s.gui_scale))
end
function loop()
    clr()
    if WARP > 0 then
        gui:rect(20, 0, 1, gui.h, "fff")
    else
        for x = 0, gui.w - 1, 2 do
            gui:pixel(x, 2, "fff")
        end
    end
end
"#;

/// Under the CRT, crisp things line up on its cells, which are whole window
/// pixels while the tube is flat; and when it bends, the pointer bends too.
#[test]
fn crisp_lines_up_with_the_crt() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the CRT test");
        return;
    };
    let dir = cart_dir_with("crisp_crt", CRISP_CRT_CART);
    let start = Instant::now();
    let size = (1244, 764);
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size,
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let (mut heard, mut called) = (Vec::new(), Vec::new());
    run_calls(&mut inst, &mut heard, &mut called, start, "main", |h, _| {
        has(h, "up")
    });
    let draw = |inst: &mut Instance, ms| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if inst.frame(start.elapsed()) {
                inst.render();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    // the picture opens over the first second
    draw(&mut inst, 1600);
    // Where a channel is over half its row's brightest. Bright cells glow a
    // pixel into dark neighbours, the same all along the row.
    let lit = |row: &[[u8; 4]], c: usize| {
        let top = row.iter().map(|p| p[c]).max().unwrap();
        assert!(top > 60, "nothing lit");
        let on: Vec<[u8; 4]> = row.iter().map(|p| [(p[c] > top / 2) as u8; 4]).collect();
        runs(&on)
    };

    // 1244 / 320 is 3.9: four pixels a cell, and one cell a gui pixel
    let row = row_at(&gpu, &inst, 2 * 4 + 1);
    let r = lit(&row, 0);
    let steps: Vec<usize> = r.windows(3).map(|w| w[2].0 - w[0].0).collect();
    assert_eq!(r.len(), 311);
    assert!(
        steps[1..].iter().all(|s| *s == 8),
        "every second gui pixel is eight along: {steps:?}"
    );

    // the sprite asked for 7 pixels a texel: two cells, so eight
    let y = size.1 / 2;
    let blue: Vec<_> = lit(&row_at(&gpu, &inst, y + 1), 2)
        .into_iter()
        .filter(|r| r.2[0] == 1)
        .collect();
    assert_eq!(blue.len(), 1, "{blue:?}");
    let (glow, w, _) = blue[0];
    assert!((64..=66).contains(&w), "sprite: {blue:?}");
    let x0 = glow.next_multiple_of(4);
    for (x, texel) in [(x0, 0), (x0 + 7, 0), (x0 + 8, 1), (x0 + 63, 7)] {
        heard.clear();
        let of = |v: usize, n: u32| Arg::Num((v as f64 + 0.5) / n as f64);
        assert!(inst.call("at", [of(x, size.0), of(y as usize, size.1)]));
        run_calls(&mut inst, &mut heard, &mut called, start, "a pick", |h, _| {
            h.iter().any(|m| m.starts_with("at "))
        });
        let want = format!("at {texel} gui 311x191 4");
        assert!(heard.iter().any(|m| m.starts_with(&want)), "at {x}: {heard:?}");
    }

    // bent: a pointer on the drawn line is on gui column 20, near the corner
    // (where the line is far from where a flat screen has it) as in the middle
    assert!(inst.call("look", [Arg::Num(0.8)]));
    draw(&mut inst, 2600);
    let mut seen = Vec::new();
    for y in [85, 381] {
        let line = lit(&row_at(&gpu, &inst, y), 0)
            .into_iter()
            .find(|r| r.2[0] == 1 && r.0 > 0)
            .expect("the line");
        let x = line.0 + line.1 / 2;
        seen.push(x);
        inst.input(Input::PointerMoved {
            x: x as f32 + 0.5,
            y: y as f32 + 0.5,
        });
        draw(&mut inst, 100);
        heard.clear();
        assert!(inst.call("where", []));
        run_calls(&mut inst, &mut heard, &mut called, start, "mus", |h, _| {
            h.iter().any(|m| m.starts_with("mus "))
        });
        assert!(
            heard.iter().any(|m| m.starts_with("mus 20,")),
            "row {y}, x {x}: {heard:?}"
        );
    }
    assert!(seen[0] > seen[1] + 4, "it isn't bent: {seen:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every collision query, on the lines right after what it asks about and
/// again some frames later. The first run writes `ship.glb`, which the second
/// loads.
const HIT_CART: &str = r#"
function num(v)
    local n = flr(v * 100 + 0.5)
    return tostring(flr(n))
end
function hitstr(h)
    local x = num(h.normal[1])
    local y = num(h.normal[2])
    local z = num(h.normal[3])
    local d = num(h.depth)
    return x .. "," .. y .. "," .. z .. " " .. d
end
function cellstr(t)
    local x = num(t[1] / 100)
    local y = num(t[2] / 100)
    local z = num(t[3] / 100)
    return x .. "," .. y .. "," .. z
end
function add(k, v)
    local line = WHEN .. " " .. k .. "=" .. v
    host.send(line)
end
function pairstr(a, b)
    local h = hit.pair(a, b)
    if h then
        return hitstr(h)
    end
    return "nil"
end
function named(id)
    local n = NAMES[tostring(flr(id))]
    if n then
        return n
    end
    return "?"
end
function called(n, e)
    NAMES[tostring(flr(e.id))] = n
    return e
end
function report()
    add("slabs", pairstr(A, B))
    add("sprites", pairstr(C, D))
    add("mixed", pairstr(A, C))
    add("crate", pairstr(K, L))
    add("ship", pairstr(S, T))
    add("shaped", pairstr(P, Q))
    for i, h in ipairs(hit.all()) do
        local a = named(h.a)
        local b = named(h.b)
        local w = a .. b
        if a > b then
            w = b .. a
        end
        add("all", w)
    end
    for i, h in ipairs(hit.cell(A.id)) do
        local w = cellstr(h.tile) .. " " .. hitstr(h)
        add("cell", w)
    end
    for i, h in ipairs(hit.grid(R.id)) do
        local w = named(h.owner) .. " " .. cellstr(h.tile) .. " " .. hitstr(h)
        add("grid", w)
    end
    local none = hit.grid(G.id)
    add("own", tostring(#none))
    add("done", "1")
end
function main()
    NAMES = {}
    FRAMES = 0
    WHEN = "now"
    local im = img(16, 16)
    im:fill("f00")
    tex("face", im)
    local points = { { -1, -1, 0 }, { 1, -1, 0 }, { 1, 1, 0 }, { -1, 1, 1 } }
    mod("Slab", { v = points, i = { 0, 1, 2, 0, 2, 3 } })
    mod("crate", { t = { "face" } })
    glb("assets/ship.glb", { v = { { -3, -1, 0 }, { 3, -1, 0 }, { 3, 1, 2 } }, i = { 0, 1, 2 } })
    A = called("A", make("slab", 0, 0, 0))
    B = called("B", make("slab", 1.5, 0.25, 0))
    C = called("C", make("face", 20, 0, 0))
    D = called("D", make("face", 20.5, 0, 0))
    K = called("K", make("crate", 30, 0, 0))
    L = called("L", make("crate", 30, 0.75, 0))
    S = called("S", make("ship", 0, 40, 0))
    T = called("T", make("ship", 5, 40, 0))
    P = called("P", make("face", -20, 0, 0))
    P.hit_shape = "box"
    P.hit_size = { 2, 1, 1 }
    Q = called("Q", make("slab", -18, 0, 0, 2))
    G = called("G", make("face", 40, 40, 0))
    G.rz = 1.5707963
    G:tile("face", 3, 0, 0)
    R = called("R", make("face", 39.5, 43.5, 0.5))
    X = called("X", make("slab", 0, 0, 0))
    X:kill()
    tile("face", 0, 0, 0)
    tile("face", -1, 0, -1)
    tile("face", 9, 9, 9)
    report()
end
function loop()
    FRAMES = FRAMES + 1
    if FRAMES == 20 then
        WHEN = "later"
        report()
    end
end
"#;

#[test]
fn collisions() {
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(collisions_body)
        .unwrap()
        .join()
        .unwrap();
}

fn collisions_body() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the collision test");
        return;
    };
    let dir = cart_dir_with("hits", HIT_CART);
    for loaded in [false, true] {
        let mut heard = vec![Vec::new()];
        let mut inst = [Instance::new(
            &gpu,
            Options {
                saves: vec![],
                cart: Cart::Path(dir.clone()),
                size: (64, 48),
                scale: 1.0,
                policy: Policy {
                    audio: false,
                    ..Policy::open()
                },
            },
        )
        .unwrap()];
        run(&mut inst, &mut heard, Instant::now(), "the queries", |h| {
            has(&h[0], "later done=1")
        });
        let said = |when: &str| {
            let mut v: Vec<String> =
                heard[0].iter().filter_map(|m| m.strip_prefix(when)).map(String::from).collect();
            v.sort();
            v
        };
        let (now, later) = (said("now "), said("later "));
        assert_eq!(now, later, "a query on the next line sees what a later one does");
        // 6 by 2 by 2 once it's a model, a sprite until then
        let (ship, piled) = match loaded {
            true => ("ship=-100,0,0 1600", "all=ST"),
            false => ("ship=nil", "all=AB"),
        };
        let mut want = vec![
            "all=AB", "all=CD", "all=KL", "all=PQ", piled, "cell=0,0,0 -100,0,0 1600",
            "crate=0,-100,0 400", "done=1", "grid=G 3,0,0 -100,0,0 1600", "mixed=nil", "own=0",
            "shaped=-100,0,0 3200", ship, "slabs=-100,0,0 800", "sprites=-100,0,0 800",
        ];
        want.sort();
        want.dedup();
        assert_eq!(later, want, "loaded={loaded}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const LENS_CART: &str = r#"
amt = 0.25
function half(p, pic)
    if p.x < 0.5 then
        return pic(p)
    end
    return vec3(amt, 0, 0)
end
function main()
    cam { pos = { 0, 0, 0 }, rot = { 0, 0 } }
    lens(half)
    host.send("up")
end
function loop()
    sky:fill("0f0")
end
function set(n)
    amt = n
end
function broken(p)
    return { p }
end
function try()
    lens(broken)
end
function off()
    lens()
end
"#;

/// `lens(f)`: the picture goes through a Lua function on the gpu, follows the
/// globals it reads, outlives a refused one, and comes off.
#[test]
fn a_lens_is_seen_through() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the lens test");
        return;
    };
    let dir = cart_dir_with("lens", LENS_CART);
    let start = Instant::now();
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size: (320, 240),
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let (mut heard, mut called) = (Vec::new(), Vec::new());
    run_calls(&mut inst, &mut heard, &mut called, start, "main", |h, _| {
        has(h, "up")
    });
    let mut look = |inst: &mut Instance| {
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            if inst.frame(start.elapsed()) {
                inst.render();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let row = row_at(&gpu, inst, 120);
        (row[40], row[280])
    };
    let green = [0, 255, 0, 255];
    // a lens deals in colours as hex spells them: 0.25 is 64
    assert_eq!(look(&mut inst), (green, [64, 0, 0, 255]));
    assert!(inst.call("set", [Arg::Num(1.)]));
    assert_eq!(look(&mut inst), (green, [255, 0, 0, 255]));
    assert!(inst.call("try", []));
    assert_eq!(look(&mut inst), (green, [255, 0, 0, 255]), "the last good one");
    assert!(inst.call("off", []));
    assert_eq!(look(&mut inst), (green, green));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every lens of `debug/lens` is one the gpu takes, with the engine's own
/// names in it (`sin`, `now`, `pi`).
#[test]
fn the_debug_lenses_compile() {
    // it places tiles: see `tile_regions`
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(the_debug_lenses_compile_body)
        .unwrap()
        .join()
        .unwrap();
}

fn the_debug_lenses_compile_body() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipping the debug lens test");
        return;
    };
    let from = concat!(env!("CARGO_MANIFEST_DIR"), "/debug/lens/scripts");
    let main = std::fs::read_to_string(format!("{from}/main.lua")).unwrap();
    let dir = cart_dir_with("debug-lens", &main);
    std::fs::copy(format!("{from}/kit.lua"), dir.join("scripts/kit.lua")).unwrap();
    std::fs::write(
        dir.join("scripts/zz.lua"),
        "function probe()
            for _, n in ipairs({ 'wave', 'blur', 'edge', 'dots', 'tube', 'cube' }) do
                local ok, e = pcall(wear, n)
                if not ok then host.send(n .. ': ' .. tostring(e)) end
            end
            host.send('probed')
        end",
    )
    .unwrap();
    let start = Instant::now();
    let mut inst = Instance::new(
        &gpu,
        Options {
            saves: vec![],
            cart: Cart::Path(dir.clone()),
            size: (320, 240),
            scale: 1.0,
            policy: Policy {
                audio: false,
                ..Policy::open()
            },
        },
    )
    .unwrap();
    let (mut heard, mut called) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(inst.call("probe", []));
    run_calls(&mut inst, &mut heard, &mut called, start, "probe", |h, _| {
        has(h, "probed")
    });
    assert_eq!(heard, ["probed"]);
    // and the last one draws
    for _ in 0..30 {
        if inst.frame(start.elapsed()) {
            inst.render();
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
