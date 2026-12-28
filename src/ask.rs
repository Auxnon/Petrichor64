//! A Lua native's commands to main (`MainCommmand`), across the web worker.
//!
//! Natively a native sends a command down a channel, and one that needs main's
//! answer puts a reply `SyncSender` in it and blocks on the receiver. On the
//! web the VM runs in a worker with one thread, and only `postMessage` between
//! it and main: the command has to become a message, and a reply can't be
//! waited for unless main can write it where the worker sees it.
//!
//! `cross` says what each command becomes, when it is sent (`Pitcher::send`).
//! It names every one, so a new command doesn't compile until it has a place:
//!
//! - an **ask** (`Ask`) is one main answers. The worker posts it after
//!   everything the VM sent before it and waits on a SharedArrayBuffer
//!   (`Atomics.wait`, worker.rs). Main makes the command again with a sender of
//!   its own (`build`), puts it through `Core::update` like any other, and
//!   writes the answer into the buffer. So the natives and main's handlers are
//!   the native ones, unchanged.
//! - a **tell** (`Tell`) is the same with no answer.
//! - a **post** has a `VmToHost` of its own, as a page may see many a frame.
//! - the rest have no meaning there, each with its reason.
//!
//! Whatever a command becomes, its reply sender doesn't outlive the call to
//! `send` unless the answer was put in it, so the native's `recv` always
//! returns: a value, or an error it reads as nil. None can hang the worker.
//!
//! Only the `wasm-ultra` build makes a buffer, and only on a cross-origin
//! isolated page (COOP/COEP): without one every ask reads nil.
// Only the web worker asks this way; natively it is here to be type-checked.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
use std::sync::mpsc::{sync_channel, SyncSender, TryRecvError};

use serde::{Deserialize, Serialize};

use crate::command::{
    AppInfoOut, CamOut, EntOut, MainCommmand, MeshIn, MeshOut, NewTexIn, NewTexOut, PickOut,
    SwapOut, TexInfoOut,
};
use crate::gltf_io::MeshData;
use crate::model::ModelPacket;
use crate::types::GlobalMap;
use crate::worker_protocol::{ValueWire, VmToHost};

/// Hands an answer to the native's receiver; `None` closes it (the native
/// reads nil or false).
pub type Answer = Box<dyn FnOnce(Option<&[u8]>)>;
/// Main's side: `None` while unanswered, then the encoded answer (`None` if
/// the handler dropped the sender without one).
pub type Poll = Box<dyn FnMut() -> Option<Option<Vec<u8>>>>;

/// Through a `serde_json::Value`, which can be read for any lifetime: the
/// answers' `&'static str` fields make their `Deserialize` want `'static`.
pub(crate) fn decode<T: Deserialize<'static>>(bytes: &[u8]) -> Option<T> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    T::deserialize(v).ok()
}

fn decode_into<T: Deserialize<'static> + 'static>(tx: SyncSender<T>) -> Answer {
    Box::new(move |bytes| {
        if let Some(v) = bytes.and_then(decode::<T>) {
            let _ = tx.try_send(v);
        }
    })
}

fn sender_for<T: Serialize + 'static>() -> (SyncSender<T>, Poll) {
    let (tx, rx) = sync_channel::<T>(1);
    let poll: Poll = Box::new(move || match rx.try_recv() {
        Ok(v) => Some(serde_json::to_vec(&v).ok()),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(None),
    });
    (tx, poll)
}

/// What a command becomes on its way out of the web's worker.
pub enum Crossing {
    /// Posted, and waited for: what to do with the answer.
    Ask(Ask, Answer),
    /// Posted with what else the VM sends (`worker::Outbox`).
    Out(Outgoing),
    /// Nothing: there is no such thing on the web.
    Never,
}

pub enum Outgoing {
    Msg(VmToHost),
    Tell(Tell),
    /// A new entity, which the worker keeps to stream from.
    Spawn(silt_lua::userdata::UserDataWrapper),
    /// A finished loop, whose rasters go with it.
    Loop(crate::bundle::BundleMutations),
}

macro_rules! commands {
    (
        asks { $( $var:ident ( $($a:ident : $t:ty),* ) -> $r:ty ;)* }
        tells { $( $tvar:ident $( ( $($ta:ident : $tt:ty),* ) )? ;)* }
        posts { $( $pp:pat => $pe:expr ;)* }
        never { $( $(#[$nm:meta])* $np:pat ,)* }
    ) => {
        /// A command main answers, without its reply sender.
        #[derive(Serialize, Deserialize)]
        pub enum Ask { $( $var($($t),*) ),* }

        /// A command main acts on and doesn't answer, with no message of its own.
        #[derive(Serialize, Deserialize, Debug)]
        pub enum Tell { $( $tvar $( ( $($tt),* ) )? ),* }

        /// What `cmd` becomes. Every command is named and there is no `_`:
        /// keep it so.
        pub fn cross(cmd: MainCommmand) -> Crossing {
            match cmd {
                $( MainCommmand::$var($($a,)* tx) => {
                    Crossing::Ask(Ask::$var($($a),*), decode_into::<$r>(tx))
                } )*
                $( MainCommmand::$tvar $( ( $($ta),* ) )? => {
                    Crossing::Out(Outgoing::Tell(Tell::$tvar $( ( $($ta),* ) )?))
                } )*
                $( $pp => Crossing::Out($pe), )*
                $( $(#[$nm])* $np => Crossing::Never, )*
            }
        }

        /// Main's half of an ask: the command again, with a sender whose
        /// answer `Poll` encodes.
        pub fn build(ask: Ask) -> (MainCommmand, Poll) {
            match ask {
                $( Ask::$var($($a),*) => {
                    let (tx, poll) = sender_for::<$r>();
                    (MainCommmand::$var($($a,)* tx), poll)
                } )*
            }
        }

        /// Main's half of a tell: the command again.
        pub fn build_tell(t: Tell) -> MainCommmand {
            match t {
                $( Tell::$tvar $( ( $($ta),* ) )? => MainCommmand::$tvar $( ( $($ta),* ) )?, )*
            }
        }
    };
}

commands! {
    asks {
        GetChip() -> u8;
        GetMonitor() -> u8;
        ListModel(s: String, b: Option<u8>) -> Vec<String>;
        GetGlobal() -> GlobalMap;
        Read(p: String) -> Option<String>;
        Write(p: String, s: String) -> bool;
        WriteBytes(p: String, b: Vec<u8>) -> bool;
        GlbRead(p: String) -> Option<MeshData>;
        AppRead(p: String) -> Option<String>;
        AppWrite(p: String, s: String) -> bool;
        AppList() -> Vec<String>;
        AppReload() -> bool;
        AppPick(own: bool, at: Option<(f32, f32)>) -> Option<PickOut>;
        AppPng(t: String, p: String) -> bool;
        IoPng(t: String, p: String) -> bool;
        AppBytes(p: String, b: Vec<u8>) -> bool;
        Snap(p: String, app: bool) -> bool;
        AppMesh(m: MeshIn) -> Result<MeshOut, String>;
        AppHide(m: MeshIn, on: bool) -> bool;
        AppCam() -> Option<CamOut>;
        AppColors(t: String) -> Vec<[u8; 4]>;
        AppProject(p: [f32; 3]) -> Option<[f32; 3]>;
        AppTool(n: String, a: Option<String>) -> Option<String>;
        AppSource(t: String) -> Result<String, String>;
        AppSave(t: String) -> Result<String, String>;
        AppSwap(p: String, s: String) -> SwapOut;
        AppNames() -> Option<[Vec<String>; 3]>;
        AppEnts() -> Vec<EntOut>;
        AppPut(id: u64, at: [Option<f64>; 7]) -> bool;
        AppInfo() -> Option<AppInfoOut>;
        AppTexInfo(t: String) -> Option<TexInfoOut>;
        AppNewTex(n: Box<NewTexIn>) -> Result<NewTexOut, String>;
    }
    tells {
        AppPause(on: bool);
        AppDrive(on: bool);
        AppClose;
        AppStay;
        AppDoze;
        CloseAnswer(yes: bool);
        DozeAnswer(yes: bool);
        Shdw(on: bool, size: Option<f32>, range: Option<f32>);
        Gour(on: bool);
        Anim(name: String, frames: Vec<String>, speed: u32);
        Copy(s: String);
    }
    posts {
        MainCommmand::Cam(pos, rot, ortho) => Outgoing::Msg(VmToHost::Cam {
            pos: pos.map(|v| v.to_array()),
            rot: rot.map(|v| v.to_array()),
            ortho,
        });
        MainCommmand::Light(dir, color, ambient, sky, ground, shape, pos, range, angle) => {
            Outgoing::Msg(VmToHost::Light {
                dir: dir.map(|v| v.to_array()),
                color: color.map(|v| v.to_array()),
                ambient,
                sky: sky.map(|v| v.to_array()),
                ground: ground.map(|v| v.to_array()),
                shape,
                pos: pos.map(|v| v.to_array()),
                range,
                angle,
            })
        };
        MainCommmand::Fog(v) => Outgoing::Msg(VmToHost::Fog(v.to_array()));
        MainCommmand::Tileset(def) => Outgoing::Msg(VmToHost::Tileset(def));
        MainCommmand::MouseGrab(on) => Outgoing::Msg(VmToHost::MouseGrab(on));
        MainCommmand::SetChip(id) => Outgoing::Msg(VmToHost::Chip(id));
        MainCommmand::SetMonitor(id) => Outgoing::Msg(VmToHost::Monitor(id));
        MainCommmand::Lens(look) => Outgoing::Msg(VmToHost::Lens(look));
        MainCommmand::Globals(table) => Outgoing::Msg(VmToHost::Globals(
            table.iter().map(|(k, v)| (k.clone(), ValueWire::from(v))).collect(),
        ));
        MainCommmand::AsyncError(s) => Outgoing::Msg(VmToHost::Error(s));
        MainCommmand::HostSend(s) => Outgoing::Msg(VmToHost::Host(s));
        MainCommmand::HostCall(k, v) => Outgoing::Msg(VmToHost::Call(k, v));
        MainCommmand::SetImg(name, img, _) => Outgoing::Msg(VmToHost::SetImg {
            name,
            w: img.width(),
            h: img.height(),
            px: img.into_raw(),
        });
        MainCommmand::SetImgPart(name, x, y, img) => Outgoing::Msg(VmToHost::SetImgPart {
            name,
            x,
            y,
            w: img.width(),
            h: img.height(),
            px: img.into_raw(),
        });
        MainCommmand::Model(m) => {
            let ModelPacket { asset, textures, vecs, norms, inds, uvs, style, sender: _ } = *m;
            Outgoing::Msg(VmToHost::Model { asset, textures, vecs, norms, inds, uvs, style })
        };
        MainCommmand::Make(m, _) => Outgoing::Msg(VmToHost::Make(m));
        MainCommmand::Spawn(ent) => Outgoing::Spawn(ent);
        MainCommmand::LoopComplete(m) => Outgoing::Loop(m);
    }
    never {
        // the worker has its own copy of every texture (`texture::Mirror`)
        MainCommmand::GetImg(..),
        // the tiles are in the app's worker, out of the tool's reach
        MainCommmand::AppWorld(_),
        // no folder to write a file in, and no microphone yet
        MainCommmand::GlbWrite(..),
        MainCommmand::MicRecord(..),
        MainCommmand::MicLive(..),
        // a page keeps no saves yet; `pull` reads the worker's own
        MainCommmand::Stow(..),
        // the page decides what runs in it
        MainCommmand::Reload(),
        MainCommmand::Load(_),
        MainCommmand::Subload(..),
        MainCommmand::Quit(_),
        MainCommmand::Open,
        // main's own, or a native VM thread's: a worker sends none of them
        // (its tiles go as `VmToHost::WorldSync`)
        MainCommmand::WorldSync(_),
        MainCommmand::BundleDropped(_),
        MainCommmand::InitBack(_),
        MainCommmand::LuaClose(),
        MainCommmand::Stats(),
        MainCommmand::Null(),
        #[cfg(feature = "testing")]
        MainCommmand::Mained,
    }
}

impl std::fmt::Debug for Ask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ask")
    }
}

/// For the `&'static str` fields of the answers (a kind, a source): they're
/// always one of a few literals, so the decoded string is matched back to its
/// literal, and only an unknown one is leaked.
pub(crate) mod stat {
    use serde::{Deserialize, Deserializer, Serializer};

    const KNOWN: &[&str] = &[
        "", "ent", "tile", "model", "cube", "sprite", "file", "code", "texture", "packed",
        "engine", "same", "fn", "root", "err", "desk", "phone", "tablet", "web", "linux",
        "windows", "macos", "android", "ios",
    ];

    pub fn serialize<S: Serializer>(s: &&'static str, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
        let s = String::deserialize(d)?;
        Ok(KNOWN
            .iter()
            .find(|k| **k == s)
            .copied()
            .unwrap_or_else(|| Box::leak(s.into_boxed_str())))
    }
}

/// The worker's sender for the VM's commands (`command::Pitcher` on wasm).
/// Each is what it becomes (`cross`) before `send` returns: an ask is answered
/// by then, and the rest wait in the worker's `Outbox`.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct Pitcher {
    out: std::sync::mpsc::Sender<(u8, Outgoing)>,
    asker: Asker,
    policy: crate::host::Policy,
}

/// The worker's ask function. Userdata that holds a `Pitcher` (a `chnk`)
/// must be `Send`; a wasm build without atomics has one thread per wasm
/// instance (each worker is its own), so nothing can cross.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
struct Asker(std::rc::Rc<dyn Fn(u8, Ask) -> Option<Vec<u8>>>);
#[cfg(target_arch = "wasm32")]
unsafe impl Send for Asker {}
#[cfg(target_arch = "wasm32")]
unsafe impl Sync for Asker {}

#[cfg(target_arch = "wasm32")]
impl Pitcher {
    pub fn new(
        out: std::sync::mpsc::Sender<(u8, Outgoing)>,
        asker: std::rc::Rc<dyn Fn(u8, Ask) -> Option<Vec<u8>>>,
        policy: crate::host::Policy,
    ) -> Self {
        Self {
            out,
            asker: Asker(asker),
            policy,
        }
    }

    pub fn send(
        &self,
        (id, cmd): crate::lua_define::MainPacket,
    ) -> Result<(), std::sync::mpsc::SendError<(u8, Outgoing)>> {
        if !cmd.allowed_by(&self.policy) {
            return Ok(());
        }
        match cross(cmd) {
            Crossing::Ask(ask, answer) => {
                answer((self.asker.0)(id, ask).as_deref());
                Ok(())
            }
            Crossing::Out(out) => self.out.send((id, out)),
            Crossing::Never => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the worker's half sends and main's half answers meet in the
    /// native's receiver, as natively.
    #[test]
    fn an_ask_is_answered_through_the_natives_own_receiver() {
        let (tx, rx) = sync_channel::<Option<String>>(1);
        let Crossing::Ask(ask, answer) = cross(MainCommmand::AppRead("scripts/a.lua".into(), tx))
        else {
            panic!("AppRead is an ask")
        };
        let wire = serde_json::to_vec(&ask).unwrap();
        let (cmd, mut poll) = build(serde_json::from_slice(&wire).unwrap());
        assert!(poll().is_none(), "nothing answered yet");
        match cmd {
            MainCommmand::AppRead(path, reply) => {
                assert_eq!(path, "scripts/a.lua");
                reply.send(Some("print(1)".into())).unwrap();
            }
            _ => panic!("came back as another command"),
        }
        let bytes = poll().expect("answered").expect("encoded");
        answer(Some(&bytes));
        assert_eq!(rx.try_recv().unwrap(), Some("print(1)".into()));
    }

    /// A handler that drops the sender: the native reads a closed channel.
    #[test]
    fn a_dropped_reply_reads_as_none() {
        let (cmd, mut poll) = build(Ask::AppList());
        drop(cmd);
        assert_eq!(poll(), Some(None));
        let (tx, rx) = sync_channel::<Vec<String>>(1);
        let Crossing::Ask(_, answer) = cross(MainCommmand::AppList(tx)) else {
            panic!()
        };
        answer(None);
        assert!(rx.recv().is_err());
    }

    #[test]
    fn a_static_kind_survives_the_trip() {
        let (cmd, mut poll) = build(Ask::AppSwap("a".into(), "b".into()));
        let MainCommmand::AppSwap(_, _, tx) = cmd else {
            panic!()
        };
        tx.send(SwapOut {
            kind: "fn",
            msg: String::new(),
            names: vec!["loop".into()],
        })
        .unwrap();
        let bytes = poll().unwrap().unwrap();
        let back: SwapOut = decode(&bytes).unwrap();
        assert_eq!(back.kind, "fn");
        assert_eq!(back.names, vec!["loop".to_string()]);
    }

    #[test]
    fn a_tell_crosses_and_comes_back_the_same_command() {
        let Crossing::Out(Outgoing::Tell(t)) = cross(MainCommmand::DozeAnswer(true)) else {
            panic!()
        };
        let wire = serde_json::to_vec(&t).unwrap();
        let back = build_tell(serde_json::from_slice(&wire).unwrap());
        assert!(matches!(back, MainCommmand::DozeAnswer(true)));
        assert!(matches!(build_tell(Tell::AppClose), MainCommmand::AppClose));
    }

    /// A native waiting on a command the web gives another message, or none,
    /// is let go when it's sent, with nothing.
    #[test]
    fn no_other_command_keeps_its_native_waiting() {
        let (tx, rx) = sync_channel::<u8>(1);
        assert!(matches!(
            cross(MainCommmand::Make(vec!["crate".into()], tx)),
            Crossing::Out(Outgoing::Msg(VmToHost::Make(m))) if m == ["crate"]
        ));
        assert!(rx.recv().is_err());
        let (tx, rx) = sync_channel(1);
        assert!(matches!(cross(MainCommmand::GetImg("a".into(), tx)), Crossing::Never));
        assert!(rx.recv().is_err());
    }
}
