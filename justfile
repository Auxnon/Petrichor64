# Petrichor64 build recipes. `just` (https://github.com/casey/just).
# Run `just` with no args to list everything.
#
# Feature map (see Cargo.toml):
#   default        = silt + headed   (Lua VM + wgpu window)
#   audio          = cpal synth (native only, opt-in)
#   render-tui     = software renderer for terminals (no GPU/window)
#   wasm           = browser build (no shared memory; CDN-friendly)
#   wasm-ultra     = wasm + SharedArrayBuffer (needs COOP/COEP headers)
#   studio         = the logo boot and the editors, cloned into ./image-chor and
#                    ./model-chor by the first build (see build.rs): image editor
#                    (Ctrl+P) github.com/Auxnon/image-chor, model editor (Ctrl+M)
#                    github.com/Auxnon/model-chor
#   include_auto   = bake auto.game.png into the binary (implies studio)
#   online_capable = networking (used by the headless server build)

# List recipes (default when you run `just`).
default:
    @just --list

# ---------------------------------------------------------------------------
# Native — run
# ---------------------------------------------------------------------------

# Run the engine (debug). Optionally pass a game dir/.game.png: `just run sounder`.
run game='':
    cargo run -- {{game}}

# Run with audio enabled (needed to hear sound): `just play sounder`.
play game='':
    cargo run --features audio -- {{game}}

# Run the terminal (software) renderer — no GPU/window.
tui game='':
    cargo run --no-default-features --features silt,render-tui,bin -- {{game}}

# ---------------------------------------------------------------------------
# Native — build
# ---------------------------------------------------------------------------

# Release binary.
build:
    cargo build --release

# Release binary with audio.
build-audio:
    cargo build --release --features audio

# Release binary with a game baked in (reads ./auto.game.png).
build-cart:
    cargo build --release --features include_auto

# Headless server build (no GPU/window/Lua-default; networking only).
build-headless:
    cargo build --release --no-default-features --features online_capable,bin

# macOS .app bundles (needs `cargo install cargo-bundle`).
bundle-mac-silicon:
    cargo bundle --release --target aarch64-apple-darwin

bundle-mac-intel:
    cargo bundle --profile release-nightly --target x86_64-apple-darwin

# macOS bundle with a game baked in.
bundle-mac-cart:
    cargo bundle --release --features include_auto --target aarch64-apple-darwin

# Full signed macOS dist (Silicon + Intel + headless), per build.sh.
dist-mac:
    ./build.sh

# Linux/SteamDeck AppImage of the studio, in target/appimage. Fetches
# appimagetool on first use unless one is on PATH.
appimage:
    build-tools/appimage.sh

# The terminal `chor` as a Flatpak bundle, in target/flatpak. Needs `flatpak`
# and the runtime (see the script).
flatpak-tui:
    build-tools/flatpak-tui.sh

# ---------------------------------------------------------------------------
# Web (wasm) — via Trunk. Output name is fixed (filehash=false) so worker.js
# can import the bundle. `wasm` feature comes from web/index.html.
# ---------------------------------------------------------------------------

# Build the synth's own wasm module for the AudioWorklet, into web/.
#
# Separate from the Trunk build on purpose: the worklet needs a SMALL module (the
# engine's is ~3.4MB), and AudioWorkletGlobalScope has no fetch, so the main thread
# compiles this and hands it over by postMessage. `host-io` stays OFF here — the
# worklet is its own host, and none of the cpal/mic glue belongs in it.
# Trunk copies the two emitted files into dist (see web/index.html).
# Needs `cargo install wasm-pack`. Output goes to its own web/synth/ subdir
# because wasm-pack drops a catch-all .gitignore in its out-dir — pointed at
# web/ directly that would ignore index.html and worker.js too.
synth-wasm:
    wasm-pack build synth --release --target web --out-dir ../web/synth \
        -- --no-default-features --features worklet

# Dev server with live reload at http://localhost:8080.
# NOTE: Trunk.toml sets filehash=false (worker.js imports a fixed bundle name),
# so the browser caches petrichor64_bg.wasm across rebuilds. After changing
# features/protocol, hard-reload with DevTools "Disable cache" on — otherwise
# the main thread and VM worker can run different vintages of the bundle (e.g.
# "unknown variant `Sound`" if one has audio and the other doesn't).
web: synth-wasm
    trunk serve

# Re-run to pick up game edits (the bundle is baked at build time); engine-source
# edits hot-reload on their own.
# Bundle a game as the embedded default, then start the dev server immediately.
web-serve game: synth-wasm
    cargo run -- pack {{game}} web/default.game.png
    trunk serve

# Release web build into web/dist.
web-build: synth-wasm
    trunk build --release

# Release player build into web/dist-player: the web build without `studio`
# (no tools, strip or gear), for pages that only play. Its page is made from
# web/index.html with `studio` taken out, so the two can't drift.
web-player-build: synth-wasm
    sed 's/,studio,/,/' web/index.html > web/player.html
    trunk build web/player.html --release --dist web/dist-player
    rm web/player.html

# Both web builds, for a site: the studio under <out>/studio and the player
# under <out>/player (e.g. site-delta's petrichor-dist/engine). The studio is
# the ultra build, so its tools get their answers: the site must serve it,
# and the page it runs on, with COOP/COEP. The player stays drop-in.
web-site out: web-ultra-build web-player-build
    mkdir -p {{out}}/studio {{out}}/player
    cp -r web/dist-ultra/. {{out}}/studio/
    cp -r web/dist-player/. {{out}}/player/

# SharedArrayBuffer build. REQUIRES cross-origin isolation: the page must be
# served with COOP `same-origin` + COEP `require-corp` headers, or
# SharedArrayBuffer is unavailable and it fails at runtime. `trunk serve` does
# not set these by default — put it behind a proxy or a header-capable server.
# The page's own feature list is what trunk builds with, so the ultra builds
# are made from web/index.html with `wasm` swapped for `wasm-ultra`.
# wasm-ultra dev server (needs COOP/COEP cross-origin isolation).
web-ultra: synth-wasm
    sed 's/,wasm,/,wasm-ultra,/' web/index.html > web/ultra.html
    trunk serve web/ultra.html

# Release wasm-ultra build into web/dist-ultra (the studio with its tools
# answered; `just serve web/dist-ultra` sends the headers it needs).
web-ultra-build: synth-wasm
    sed 's/,wasm,/,wasm-ultra,/' web/index.html > web/ultra.html
    trunk build web/ultra.html --release --dist web/dist-ultra
    rm web/ultra.html

# Packs the whole game (scripts + assets + sounds/*.ogg) into web/default.game.png,
# which the engine unzips at boot when no /game.game.png is deployed.
# Bake a game into the wasm build as the embedded default bundle, then build.
web-app game:
    cargo run --release -- pack {{game}} web/default.game.png
    trunk build --release

# The engine fetches /game.game.png at runtime, so games swap without a rebuild.
# Deploy build: release wasm + the packed game placed beside it in web/dist.
web-deploy game:
    trunk build --release
    cargo run --release -- pack {{game}} web/dist/game.game.png

# Serve a built web dir with chor's own static server (no trunk needed; sends
# COOP/COEP so wasm-ultra works). `dir` can also be a game folder: it's served
# as /game.game.png on top of web/dist, repacked on every reload. Pass `--lan`
# to bind 0.0.0.0, e.g. `just serve apps/paint --lan`.
serve dir='web/dist' *flags='':
    cargo run --release -- --web {{dir}} {{flags}}

# Install `chor` with everything (`kitchensink`), including the web build
# embedded so `chor -w <game dir>` works anywhere. Runs the web build first
# (needs trunk, wasm-pack, wasm32-unknown-unknown). Builds in target/ rather
# than cargo install's throwaway temp dir, so a reinstall only recompiles what
# changed (the nested web and TUI builds keep target/web-embed, target/tui-embed).
install:
    cargo install --locked --path . --features kitchensink --target-dir target

# Install `chor` fast, for trying a change: the default features (no `-w` or
# `-t`) and no LTO. Extra flags go to cargo install.
quick *flags='':
    cargo install --locked --path . --profile quick --target-dir target {{flags}}

# `quick` with everything `install` has. The web and terminal versions inside
# are the last ones built, so `chor -w` and `chor -t` can run older engine code:
# `just install` (or `just web-build`, for `-w`) renews them. One that was never
# built is built now, which is slow.
quick-kitchen *flags='':
    #!/usr/bin/env bash
    set -euo pipefail
    newest() { ls -t "$@" 2>/dev/null | head -n 1 || true; }
    if [ -z "${CHOR_WEB_DIST:-}" ]; then
        web=$(newest web/dist/index.html target/*/build/*/out/web-dist/index.html)
        [ -z "$web" ] || export CHOR_WEB_DIST="$PWD/$(dirname "$web")"
    fi
    if [ -z "${CHOR_TUI_BIN:-}" ]; then
        tui=$(newest target/tui-embed/*/release/chor)
        [ -z "$tui" ] || export CHOR_TUI_BIN="$PWD/$tui"
    fi
    echo "web version: ${CHOR_WEB_DIST:-building it}"
    echo "terminal version: ${CHOR_TUI_BIN:-building it}"
    cargo install --locked --path . --features kitchensink --profile quick --target-dir target {{flags}}

# Terminal-only build, beside the normal `chor`: cargo can only install it as
# `chor`, so it goes in its own root and is linked in as `chor-tui`.
install-tui:
    cargo install --path . --no-default-features --features bin-tui --root ~/.local/chor-tui
    ln -sf ~/.local/chor-tui/bin/chor ~/.local/bin/chor-tui
    @echo "Installed as chor-tui"

# Pull the latest editors into their clones (./image-chor, ./model-chor,
# ./edit-chor, ./sound-chor, ./tile-chor); the
# next build compiles them in. A missing clone is made by the next build. To
# build with another checkout instead: IMAGE_CHOR_DIR=~/projects/image-chor or
# MODEL_CHOR_DIR=~/projects/model-chor cargo build
editors:
    for d in image-chor model-chor edit-chor sound-chor tile-chor; do if [ -d $d ]; then git -C $d pull --ff-only; fi; done

# Old name for `editors`.
image-chor: editors

# ---------------------------------------------------------------------------
# Tools
# ---------------------------------------------------------------------------

# Convert wav/mp3 under a dir to .ogg (for a game's sounds/ folder).
oggify dir='.':
    cargo run -p oggify -- {{dir}}

# Pack a game dir into <name>.game.png. `just pack sounder out.game.png`.
pack dir out='':
    cargo run --release -- pack {{dir}} {{out}}

# ---------------------------------------------------------------------------
# Quality
# ---------------------------------------------------------------------------

# Type-check the main feature combos + the wasm target.
check:
    cargo check
    cargo check --features audio
    cargo check --no-default-features --features silt,render-tui
    cargo check --target wasm32-unknown-unknown --features wasm

fmt:
    cargo fmt

test:
    cargo test

clean:
    cargo clean

# ---------------------------------------------------------------------------
# Android
# ---------------------------------------------------------------------------
# Nothing machine-specific is committed: the SDK comes from $ANDROID_HOME (falling
# back to the Android Studio default) and the NDK is whichever version is newest
# under it. Override either with `ANDROID_HOME=... ANDROID_NDK_HOME=... just android`.
#
# API 26 is a floor, not a preference: cpal's Android backend links `-laaudio`, and
# AAudio only exists from Android 8.0. Below that the link fails outright with
# "unable to find library -laaudio". If audio is ever made optional on Android, 24
# becomes possible again.
android_api := "26"

# Build the engine as an Android shared library (.so).
# `just android` for debug, `just android release` for a shippable one.
android profile="debug":
    #!/usr/bin/env bash
    set -euo pipefail
    SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    [ -d "$SDK" ] || { echo "no Android SDK at $SDK (set ANDROID_HOME)"; exit 1; }
    NDK="${ANDROID_NDK_HOME:-$(ls -1d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)}"
    [ -n "$NDK" ] && [ -d "$NDK" ] || { echo "no NDK under $SDK/ndk (install one in Android Studio)"; exit 1; }
    HOSTDIR="$(ls -1d "$NDK"/toolchains/llvm/prebuilt/* | head -1)"
    TC="$HOSTDIR/bin"
    TRIPLE=aarch64-linux-android
    echo "SDK $SDK"
    echo "NDK $NDK (API {{android_api}})"
    # The cc crate needs CC/CXX/AR per-target for any C/C++ dependency; rustc needs
    # the linker. The versioned clang wrapper bakes in the API level and sysroot,
    # which is why it's used rather than bare clang plus flags.
    export ANDROID_HOME="$SDK" ANDROID_NDK_HOME="$NDK"
    export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TC/${TRIPLE}{{android_api}}-clang"
    export CC_aarch64_linux_android="$TC/${TRIPLE}{{android_api}}-clang"
    export CXX_aarch64_linux_android="$TC/${TRIPLE}{{android_api}}-clang++"
    export AR_aarch64_linux_android="$TC/llvm-ar"
    FLAG=""; [ "{{profile}}" = "release" ] && FLAG="--release"
    # --lib only: the `chor` bin has no meaning on Android (the activity
    # loads the cdylib and calls android_main), and building it just wastes time.
    cargo build --target "$TRIPLE" --lib $FLAG
    OUT="target/$TRIPLE/{{profile}}/libpetrichor64.so"
    ls -la "$OUT"
    # The activity resolves these by name; if either is missing the app dies at
    # startup with no useful message, so check rather than assume.
    "$TC/llvm-nm" --defined-only --dynamic "$OUT" | grep -qE ' T android_main' \
      && echo "ok: android_main exported" || { echo "MISSING android_main"; exit 1; }
    "$TC/llvm-nm" --defined-only --dynamic "$OUT" | grep -qE ' T ANativeActivity_onCreate' \
      && echo "ok: ANativeActivity_onCreate exported" || { echo "MISSING ANativeActivity_onCreate"; exit 1; }

# Build an installable APK with a game baked in: `just android-apk sounder`.
#
# Needs `cargo install cargo-apk`. Two environment quirks it handles for you:
#
#  * **Java.** cargo-apk shells out to `keytool`/`apksigner`, and macOS's
#    /usr/bin/java is a stub that reports no runtime unless a JDK is installed.
#    Android Studio ships one (its JetBrains Runtime), so that's used if present —
#    no separate JDK install needed. A system JDK works too and takes precedence.
#
#  * **The SDK platform.** cargo-apk's ndk-build only recognises platforms named
#    `android-<integer>` that are within the NDK's supported range
#    (NDK_MAX_PLATFORM_LEVEL in the NDK's build/core/platforms.mk). Newer SDKs
#    install minor-versioned names like `android-37.0`, which it can't parse — and
#    API 37 is past NDK 30's max of 36 anyway, so it would be filtered out even if
#    it could. When no usable platform exists, this builds a shim SDK under target/
#    (symlinks to the real one, plus an in-range platform name) rather than editing
#    your SDK. Install any platform in range via Android Studio's SDK Manager
#    (API 33-36) and the shim stops being used.
#
# The game is compiled *into* the library via `include_auto`, so the APK needs no
# assets and no AssetManager work. `just android-apk -` builds the studio
# instead (see `android-studio`), which loads apps from its own storage, and
# `just android-apk +` the standalone player (see `android-player`), which
# has no game either and plays what it is given.
android-apk game profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-apk >/dev/null || { echo "needs: cargo install cargo-apk"; exit 1; }
    SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    NDK="${ANDROID_NDK_HOME:-$(ls -1d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)}"
    [ -n "$NDK" ] && [ -d "$NDK" ] || { echo "no NDK under $SDK/ndk"; exit 1; }

    # A JDK: system first, else Android Studio's bundled runtime. (macOS has a
    # `java` stub on PATH even with no JDK, hence java_home there.)
    if [ "$(uname)" != Darwin ] && command -v keytool >/dev/null; then
      echo "java: $(command -v java)"
    elif ! /usr/libexec/java_home >/dev/null 2>&1; then
      JBR="/Applications/Android Studio.app/Contents/jbr/Contents/Home"
      [ -d "$JBR" ] || { echo "no JDK found; install one or Android Studio"; exit 1; }
      export JAVA_HOME="$JBR"
      export PATH="$JAVA_HOME/bin:$PATH"
      echo "java: Android Studio's bundled JDK"
    fi

    # cargo-apk wants exactly `platforms/android-<target_sdk_version>`, and that
    # value lives in Cargo.toml — read it rather than duplicating it here.
    TSDK="$(sed -n 's/^target_sdk_version *= *//p' Cargo.toml | head -1 | tr -dc 0-9)"
    MAX="$(sed -n 's/^NDK_MAX_PLATFORM_LEVEL := //p' "$NDK/build/core/platforms.mk")"
    [ "$TSDK" -le "$MAX" ] || { echo "target_sdk_version $TSDK exceeds NDK max $MAX"; exit 1; }
    if [ -d "$SDK/platforms/android-$TSDK" ]; then
      echo "sdk platform: android-$TSDK"
      export ANDROID_HOME="$SDK"
    else
      # The newest whole-numbered platform the NDK supports, else the newest of
      # any kind (a CI runner also carries betas like `android-37.2-beta3`).
      NEWEST="$(for d in "$SDK"/platforms/android-*; do
          n="${d##*/android-}"
          case "$n" in *[!0-9]*) ;; *) [ "$n" -le "$MAX" ] && echo "$d" ;; esac
        done | sort -V | tail -1)"
      [ -n "$NEWEST" ] || NEWEST="$(ls -1d "$SDK"/platforms/* | sort -V | tail -1)"
      SHIM="$PWD/target/android-sdk-shim"
      echo "no platforms/android-$TSDK; shimming $(basename "$NEWEST") under target/ (install API $TSDK in Android Studio to stop needing this)"
      rm -rf "$SHIM"; mkdir -p "$SHIM/platforms/android-$TSDK"
      for d in build-tools platform-tools ndk licenses emulator; do
        [ -e "$SDK/$d" ] && ln -s "$SDK/$d" "$SHIM/$d"
      done
      # A real directory with linked contents: read_dir reports a symlinked
      # directory as a symlink, not a dir, and the scan skips those.
      for f in "$NEWEST"/*; do ln -s "$f" "$SHIM/platforms/android-$TSDK/$(basename "$f")"; done
      export ANDROID_HOME="$SHIM"
    fi
    export ANDROID_NDK_HOME="$NDK"
    # cargo-apk prefers the deprecated ANDROID_SDK_ROOT when it is set (GitHub's
    # runners set it), which would point it past the shim.
    unset ANDROID_SDK_ROOT

    # A release build must be signed, and cargo-apk only auto-generates a key for
    # dev profiles. This makes a throwaway one under target/ (gitignored, not a
    # secret, good only for sideloading) via the env override, so no keystore path
    # is committed. For a real release, export CARGO_APK_RELEASE_KEYSTORE and
    # CARGO_APK_RELEASE_KEYSTORE_PASSWORD pointing at a key you keep safe.
    if [ "{{profile}}" = "release" ] && [ -z "${CARGO_APK_RELEASE_KEYSTORE:-}" ]; then
      KS="$PWD/target/android-dev.keystore"
      if [ ! -f "$KS" ]; then
        echo "generating a throwaway signing key at $KS"
        keytool -genkeypair -v -keystore "$KS" -storepass android -alias androiddebugkey \
          -keypass android -dname "CN=Petrichor64 Dev,O=Petrichor64,C=US" \
          -keyalg RSA -keysize 2048 -validity 10000 >/dev/null
      fi
      export CARGO_APK_RELEASE_KEYSTORE="$KS"
      export CARGO_APK_RELEASE_KEYSTORE_PASSWORD=android
    fi

    FLAG=""; [ "{{profile}}" = "release" ] && FLAG="--release"
    if [ "{{game}}" = "-" ]; then
      # The studio: no game baked in. It starts at the console, with the gear
      # and command strip, and keeps the apps it makes in its own storage.
      cargo apk build --lib $FLAG
    elif [ "{{game}}" = "+" ]; then
      # The standalone player: no game and no studio. It starts on the console
      # app and plays what is dragged onto it, or chosen by tapping the console.
      cargo apk build --lib --no-default-features --features silt,headed,audio $FLAG
    else
      # A player: one game baked in (include_bytes! needs the file present at
      # compile time) and no studio, so no gear, strip or editors.
      cargo run --release -- pack {{game}} auto.game.png
      cargo apk build --lib --no-default-features --features silt,headed,audio,include_auto $FLAG
    fi
    find target/{{profile}}/apk -name '*.apk' -exec ls -la {} \;
    # android/Bridge.java, compiled by build.rs. Empty means it found no SDK
    # platform, d8 or javac, and the APK takes no drags and has no file picker.
    # (PETRICHOR_BRIDGE=require makes that a build failure instead.)
    DEX="$(find target/aarch64-linux-android/{{profile}}/build -name bridge.dex -size +0 | head -1)"
    [ -n "$DEX" ] || echo "warning: built without the Java bridge (see cargo's warnings above)"

# The studio on a phone: make and edit apps on the device. No game is baked in;
# it opens at the console. The gear in the bottom right corner brings up the
# keyboard, the console and the command strip (the editors, and share).
android-studio profile="release": (android-apk "-" profile)
    @just android-install {{profile}}

# The standalone player on a phone: no game baked in and no studio. Drag a
# `.game.png` onto it from another app, or tap the console to pick one.
android-player profile="release": (android-apk "+" profile)
    @just android-install {{profile}}

# Build, install and launch a game in one step: `just android-run sounder`.
# The game is baked into the APK, so switching games is a rebuild — this is the
# recipe you actually want day to day.
android-run game profile="release": (android-apk game profile)
    @just android-install {{profile}}

# Install and launch whatever APK was built last (`adb devices` should list it).
android-install profile="release":
    #!/usr/bin/env bash
    set -euo pipefail
    SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    ADB="$SDK/platform-tools/adb"
    APK="$(find target/{{profile}}/apk -name '*.apk' | head -1)"
    [ -n "$APK" ] || { echo "no APK — run `just android-apk <game>` first"; exit 1; }
    "$ADB" install -r "$APK"
    # Force-stop first: `install -r` replaces the APK but leaves a running process
    # on the old code, and launching just brings that stale instance to the front —
    # so you test the previous build and can't tell.
    "$ADB" shell am force-stop com.makeavoy.petrichor64 || true
    "$ADB" shell monkey -p com.makeavoy.petrichor64 -c android.intent.category.LAUNCHER 1

# Type-check for Android without needing the NDK (checking doesn't link, so this
# works with only `rustup target add aarch64-linux-android`). Kept out of `just
# check` so that recipe still works for anyone who hasn't added the target.
check-android:
    cargo check --target aarch64-linux-android --lib
    cargo check --target aarch64-linux-android --lib --no-default-features --features silt,headed,audio

# Add the other ABIs (32-bit phones, and the x86_64 emulator).
android-targets:
    rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android

# Tail the engine's logcat output. Android has no stdout, so this is where
# `log::info!` and any panic actually surface.
android-log:
    #!/usr/bin/env bash
    SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    exec "$SDK/platform-tools/adb" logcat -v color petrichor64:V RustStdoutStderr:V '*:S'

# Print the shell exports worth having on PATH (adb, sdkmanager, emulator).
# Eval it or paste it into your shell rc: `just android-env >> ~/.zshrc`
android-env:
    #!/usr/bin/env bash
    SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    NDK="$(ls -1d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1)"
    echo "export ANDROID_HOME=\"$SDK\""
    echo "export ANDROID_NDK_HOME=\"$NDK\""
    echo "export PATH=\"\$PATH:$SDK/platform-tools:$SDK/emulator:$SDK/cmdline-tools/latest/bin\""
