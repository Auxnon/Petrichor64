<div align="center">
<h1>Petrichor64</h1>
<h4>The console that never was!</h4>

![An image of the game engine showing an endless white landscape with colorful rain droplets](./assets/preview.png)

<table class="source-tableeditor">
<tbody>
<tr>
<td><img width="640" height="478" alt="mlP5Rl" src="https://github.com/user-attachments/assets/cdeb0cc1-50ea-4fd7-a9ac-a925692d368b" /></td>
<td><img width="640" height="478" alt="mlP5Rl" src="https://github.com/user-attachments/assets/2699eeee-8ca6-4535-a2e5-47063c8607f8" /></td>
</tr>
<tr>
<td><img width="632" height="477" alt="kZBNNq" align="center" src="https://github.com/user-attachments/assets/39f71407-c65f-4b88-aff7-c157994d88ad" /> </td>
<td align="center"><img width="347" height="300" alt="lSt3nn"  src="https://github.com/user-attachments/assets/b1efae7a-dbf2-4e25-942d-16c1173d3da0" /></td>
</tr>
<tr>
<td><img width="812" height="608" alt="LQ76mj" src="https://github.com/user-attachments/assets/3ec977b7-e08a-4737-a1d0-7def9ac060aa" /> </td>
<td><img width="812" height="494" alt="tLRI7Q" src="https://github.com/user-attachments/assets/dbbfe51e-59db-4fa6-9c9b-fdf9d762fedb" /></td>
</tr>
</tbody>
</table>



  <video src="https://github.com/user-attachments/assets/559cef3e-22a3-486e-b083-42cf337d9bf2" width="400" />
</div>


## Build

- As online is very limited it is disabled by default, enable with the `online_capable` flag.
- A headless build is possible as a server option but rather limited right now, build using `--no-default-features --features online_capable`

#### Windows

You'll want to build the resources.res file with something like:
`& "C:\Program Files (x86)\Windows Kits\10\bin\10.0.19041.0\x86\rc.exe" assets\resources.rc`

Currently added to an exe via third party tool so CLI means hasn't been tested

Executable:
`cargo build --release`

Executable with cart bundled:
`cargo build --release --features=include_auto`

##### MacOS (requires xcode)

Prerequisites:
`cargo install cargo-bundle`

**Apple Silicon**

Binary:
`cargo build --release --target aarch64-apple-darwin`

Application:
`cargo bundle --release --target aarch64-apple-darwin`

Application with cart bundled
`cargo bundle --features=include_auto --release --target aarch64-apple-darwin`

**Apple Intel (currently requires nightly)**

Binary:
`cargo build --release --target x86_64-apple-darwin`

Application:
`cargo bundle --profile release-nightly --target x86_64-apple-darwin`

Application with cart bundled:
`cargo bundle --features=include_auto --profile release-nightly --target x86_64-apple-darwin`

#### Linux / SteamDeck

Prerequisites:
`cargo install cargo-appimage`
`sudo apt install libfontconfig1-dev alsa-lib`
may also need pkgconf and systemd-devel depending on distro

Build Standalone:
`cargo appimage`

Build with cart bundled
`cargo appimage --features=include_auto`

## As a library in your own program

The engine is also a crate: `petrichor64::Instance` is one cart with no window
of its own, drawn into a texture on your wgpu device (see `src/host.rs`,
`examples/two_carts.rs` and `HANDOFF-host-library.md`). Leave the defaults
off, since they bring in the `chor` executable, sound, and the built-in
editors, whose build step fetches their repos with git:

```toml
[dependencies]
petrichor64 = { package = "Petrichor64", path = "../petrichor64", default-features = false, features = ["silt", "headed"] }

[dev-dependencies]
# adds Instance::wait_ready for tests; not compiled into your program
petrichor64 = { package = "Petrichor64", path = "../petrichor64", default-features = false, features = ["silt", "headed", "testing"] }
```

Add `audio` for sound. A cart starts at a 720-column scene whatever the size
of your instance: `Instance::set_resolution(Some(0))` renders it at full
width. This repo patches `winit` to a vendored copy that passes Android's
stylus tool type through, and cargo only reads `[patch]` from the workspace
being built, so a host that wants pen data on Android repeats it in its own
`Cargo.toml`:

```toml
[patch.crates-io]
winit = { path = "../petrichor64/vendor/winit" }
```

Without it the stock `winit` works and a pen reads as a finger.

## Links

[Itch.io](https://makeavoy.itch.io/petrichor64)

[Trello](https://trello.com/b/qrrZ2lak)

[Ko-Fi](https://ko-fi.com/makeavoy)

Patreon???
