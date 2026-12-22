//! Answers for the commands a Lua native waits on, across the web worker.
//!
//! Natively a native that needs main's answer sends a `MainCommmand` carrying
//! a reply `SyncSender` and blocks on the receiver. On the web the VM runs in
//! a worker, and a `postMessage` can't be waited on, so those commands used to
//! reach main without their sender and the native read nil.
//!
//! Each such command has a wire form here, an `Ask`: the command without its
//! sender. The worker's `Pitcher` (wasm) turns the command into an `Ask`
//! (`split`), posts it after everything the VM sent before it, and waits on a
//! SharedArrayBuffer (`Atomics.wait`, worker.rs). Main rebuilds the command
//! with a sender of its own (`build`), puts it through `Core::update` like any
//! other, and writes the answer into the buffer. So the natives and main's
//! handlers are the native ones, unchanged.
//!
//! A command missing here still works natively; on the web its native reads
//! nil, as before. Only the `wasm-ultra` build makes a buffer, and only on a
//! cross-origin isolated page (COOP/COEP): the drop-in build has no `Pitcher`
//! asker and every ask reads nil.
// Only the web worker asks this way; natively it is here to be type-checked.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
use std::sync::mpsc::{sync_channel, SyncSender, TryRecvError};

use serde::{Deserialize, Serialize};

use crate::command::{
    AppInfoOut, CamOut, EntOut, MainCommmand, MeshIn, MeshOut, NewTexIn, NewTexOut, PickOut,
    SwapOut, TexInfoOut,
};
use crate::gltf_io::MeshData;
use crate::types::GlobalMap;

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

macro_rules! asks {
    ($( $var:ident ( $($a:ident : $t:ty),* ) -> $r:ty ;)*) => {
        /// A command main answers, without its reply sender.
        #[derive(Serialize, Deserialize)]
        pub enum Ask { $( $var($($t),*) ),* }

        /// The worker's half: a command that waits on main becomes its `Ask`
        /// and what to do with the answer; anything else comes back as it was.
        pub fn split(cmd: MainCommmand) -> Result<(Ask, Answer), MainCommmand> {
            match cmd {
                $( MainCommmand::$var($($a,)* tx) => Ok((Ask::$var($($a),*), decode_into::<$r>(tx))), )*
                other => Err(other),
            }
        }

        /// Main's half: the command again, with a sender whose answer `Poll`
        /// encodes.
        pub fn build(ask: Ask) -> (MainCommmand, Poll) {
            match ask {
                $( Ask::$var($($a),*) => {
                    let (tx, poll) = sender_for::<$r>();
                    (MainCommmand::$var($($a,)* tx), poll)
                } )*
            }
        }
    };
}

asks! {
    GetChip() -> u8;
    GetMonitor() -> u8;
    HitAll() -> Vec<(u64, u64, f32, f32, f32, f32)>;
    HitCell(id: u64) -> Vec<(i32, i32, i32, f32, f32, f32, f32)>;
    HitGrid(id: u64) -> Vec<(u64, i32, i32, i32, f32, f32, f32, f32)>;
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

macro_rules! tells {
    ($( $var:ident $( ( $($a:ident : $t:ty),* ) )? ;)*) => {
        /// A command main acts on and doesn't answer, that the web worker has
        /// no other message for: the tools' `app.*` calls and their answers.
        #[derive(Serialize, Deserialize, Debug)]
        pub enum Tell { $( $var $( ( $($t),* ) )? ),* }

        /// The worker's half: the command as a `Tell`, or back as it was.
        pub fn split_tell(cmd: MainCommmand) -> Result<Tell, MainCommmand> {
            match cmd {
                $( MainCommmand::$var $( ( $($a),* ) )? => Ok(Tell::$var $( ( $($a),* ) )?), )*
                other => Err(other),
            }
        }

        /// Main's half: the command again.
        pub fn build_tell(t: Tell) -> MainCommmand {
            match t {
                $( Tell::$var $( ( $($a),* ) )? => MainCommmand::$var $( ( $($a),* ) )?, )*
            }
        }
    };
}

tells! {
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

/// The worker's sender for the VM's commands (`command::Pitcher` on wasm):
/// a plain channel, plus an asker once the page gives the worker a reply
/// buffer. With an asker, a command main must answer goes to it (`split`)
/// and the answer is in the native's receiver before `send` returns.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct Pitcher {
    tx: std::sync::mpsc::Sender<crate::lua_define::MainPacket>,
    asker: Option<Asker>,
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
impl From<std::sync::mpsc::Sender<crate::lua_define::MainPacket>> for Pitcher {
    fn from(tx: std::sync::mpsc::Sender<crate::lua_define::MainPacket>) -> Self {
        Self::new(tx)
    }
}

#[cfg(target_arch = "wasm32")]
impl Pitcher {
    pub fn new(tx: std::sync::mpsc::Sender<crate::lua_define::MainPacket>) -> Self {
        Self { tx, asker: None }
    }

    pub fn with_asker(
        tx: std::sync::mpsc::Sender<crate::lua_define::MainPacket>,
        asker: std::rc::Rc<dyn Fn(u8, Ask) -> Option<Vec<u8>>>,
    ) -> Self {
        Self {
            tx,
            asker: Some(Asker(asker)),
        }
    }

    pub fn send(
        &self,
        (id, cmd): crate::lua_define::MainPacket,
    ) -> Result<(), std::sync::mpsc::SendError<crate::lua_define::MainPacket>> {
        let Some(Asker(asker)) = &self.asker else {
            return self.tx.send((id, cmd));
        };
        match split(cmd) {
            Ok((ask, answer)) => {
                answer(asker(id, ask).as_deref());
                Ok(())
            }
            Err(cmd) => self.tx.send((id, cmd)),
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
        let (ask, answer) = match split(MainCommmand::AppRead("scripts/a.lua".into(), tx)) {
            Ok(v) => v,
            Err(_) => panic!("AppRead is an ask"),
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
        let (_, answer) = split(MainCommmand::AppList(tx)).ok().unwrap();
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

    /// Every command that carries a reply sender is either an ask or knowingly
    /// left out (it can't cross: a userdata, a channel, an image).
    #[test]
    fn a_tell_crosses_and_comes_back_the_same_command() {
        let t = split_tell(MainCommmand::DozeAnswer(true)).ok().unwrap();
        let wire = serde_json::to_vec(&t).unwrap();
        let back = build_tell(serde_json::from_slice(&wire).unwrap());
        assert!(matches!(back, MainCommmand::DozeAnswer(true)));
        assert!(matches!(build_tell(Tell::AppClose), MainCommmand::AppClose));
        assert!(split_tell(MainCommmand::Reload()).is_err());
    }

    #[test]
    fn non_asks_come_back_untouched() {
        assert!(split(MainCommmand::AppDoze).is_err());
        assert!(split(MainCommmand::Reload()).is_err());
    }
}
