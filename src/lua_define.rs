#[cfg(feature = "silt")]
#[allow(unused_imports)]
use crate::silt_str::{lstr, TableStr};
#[cfg(feature = "audio")]
use crate::sound::SoundCommand;
use crate::{
    bundle::{BundleMutations, BundleResources},
    command::MainCommmand,
    error::P64Error,
    log::LogType,
    lua_img::LuaImg,
    pad::Pad,
    pool::{LocalPool, SharedPool},
    types::{ControlState, Script},
    world::{TileCommand, TileResponse},
};
use gilrs::Gilrs;
#[cfg(feature = "headed")]
use gilrs::{Axis, Button, Event, EventType};
#[cfg(feature = "puc_lua")]
use mlua::{prelude::LuaError, Lua, Value};
use parking_lot::Mutex;
use silt_lua::{gc_arena::Mutation, lua::VM, prelude::Compiler, userdata::WeakWrapper, ExVal};
// use piccolo::{
//     compiler::{self as Compiler, interning::BasicInterner},
//     error::{LuaError, StaticLuaError},
//     lua, meta_ops, AnyCallback, CallbackReturn, Closure, Context, Error, Execution, Executor,
//     FromMultiValue, Fuel, Function, FunctionPrototype, Lua, PrototypeError, Stack, StashedExecutor,
//     StaticError, Value,
// };
use colored::Colorize;
#[cfg(feature = "silt")]
use silt_lua::{error::ErrorOut, Lua};
use std::{
    cell::RefCell,
    io::Read,
    rc::Rc,
    sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender, SyncSender},
    thread,
    time::Duration,
};

#[cfg(feature = "audio")]
pub type SoundSender = Sender<SoundCommand>;
#[cfg(not(feature = "audio"))]
#[allow(dead_code)]
pub type SoundSender = ();

pub type MainPacket = (u8, MainCommmand);

#[cfg(not(target_arch = "wasm32"))]
pub type LuaHandle = thread::JoinHandle<Result<(), String>>;
/// On the web a bundle's VM is a worker (`web_vm.rs`), not a thread.
#[cfg(target_arch = "wasm32")]
pub type LuaHandle = ();

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// VMs started since main last looked (`LuaCore::start` on the web): the
    /// bundle, whether it's a tool, and the other end of its `LuaTalk`
    /// channel, which `web_vm` turns into a worker's messages.
    pub(crate) static WEB_STARTED: std::cell::RefCell<Vec<(u8, bool, std::sync::mpsc::Receiver<LuaTalk>)>> =
        std::cell::RefCell::new(Vec::new());
}

// pub enum LuaResponse {
//     String(String),
//     Number(f64),
//     Integer(i32),
//     Boolean(bool),
//     Table(HashMap<String, String>),
//     TableOfTuple(HashMap<String, (String, String)>),
//     Nil,
//     Error(String),
// }
pub type LuaResponse = ExVal;

#[allow(dead_code)]
pub trait ReadSend: Read + Send {}
pub enum LuaTalk {
    #[allow(dead_code)]
    AsyncFunc(String),
    Func(String, SyncSender<LuaResponse>),
    Main,
    Loop(ControlState),
    // Load(&'lt mut (dyn Read + Send), SyncSender<LuaResponse>), // DEV try using reader
    Load(Box<Script>, SyncSender<LuaResponse>),
    // AsyncLoad(&'lt mut (dyn Read + Send)),
    AsyncLoad(Box<Script>),
    Resize(u32, u32),
    /// Text typed since the last loop, for `cin(true)`.
    Text(String),
    Die(SyncSender<()>),
    Drop(String),
    /// `app.swap`: chunk name, the source the VM is running, the new source.
    Swap(Box<(String, String, String)>, SyncSender<SwapReply>),
    /// A call from the host (`Instance::call`): run the cart's global of that
    /// name with these arguments.
    Call(String, Vec<crate::host::Arg>),
    /// The engine means to shut this overlay down: run its `close` global and
    /// send back whether it agreed (`MainCommmand::CloseAnswer`).
    Close,
    /// An overlay is being put away: run its `doze` global with this flag.
    /// False asks (the answer is `MainCommmand::DozeAnswer`); true tells it
    /// that it is already asleep, and nothing is sent back.
    Doze(bool),
}

/// What silt's function-only hot swap did with an edited script.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum SwapReply {
    /// Nothing runs differently (spacing, comments, moved lines).
    Same,
    /// These function bodies were replaced in place.
    Fns(Vec<String>),
    /// More than function bodies changed; nothing was run.
    Root,
    Err(String),
}

// impl From<Value<'_>> for LuaResponse {
//     fn from(v: Value) -> Self {
//         match v {
//             Value::String(str) => {
//                 let s = str.to_string();
//                 LuaResponse::String(s)
//             }
//             Value::Integer(i) => LuaResponse::Integer(i.try_into().unwrap_or(0)), // TODO margin of error
//             Value::Number(n) => LuaResponse::Number(n),
//             Value::Boolean(b) => LuaResponse::Boolean(b),
//             Value::Function(_) => LuaResponse::String("[function]".to_string()),
//             Value::Thread(_) => LuaResponse::String("[thread]".to_string()),
//             Value::UserData(_) => LuaResponse::String("[userdata]".to_string()),
//             Value::Table(_) => LuaResponse::String("[table]".to_string()),
//             Value::Nil => LuaResponse::Nil,
//         }
//     }
// }

thread_local! {
    /// Every file dropped on the window that reached a bundle on this thread
    /// (`drop(path)`), and so may be read by `dimg`: a script can open what the
    /// user handed it, never any other path.
    /// What was typed for this thread's VM since its last loop (`cin(true)`):
    /// filled by `LuaTalk::Text`, emptied once the loop has run.
    pub(crate) static TYPED: RefCell<String> = RefCell::new(String::new());
    pub(crate) static DROPPED: RefCell<std::collections::HashSet<String>> =
        RefCell::new(std::collections::HashSet::new());
}

/// Format a P64Error, rendering Lua run errors as source snippets. The erroring
/// source is looked up in `scripts` by the index silt stamped onto the error
/// (via ErrorOut.source_index → LuaRunError). A missing/untracked index (e.g.
/// `usize::MAX`) degrades to the plain error message.
fn error_string(e: P64Error, scripts: &[Option<String>]) -> String {
    if let P64Error::LuaRunError(errs, idx) = e {
        let source = scripts.get(idx).and_then(|s| s.as_deref());
        errs.iter()
            .map(|e| match source {
                Some(s) => e.snippet(s),
                None => e.to_string(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        e.to_string()
    }
}

/// Store `source` at `index` in the sparse `scripts` vec, growing it as needed.
/// One owned copy per distinct compiled source; used to resolve snippets later.
fn store_script(scripts: &mut Vec<Option<String>>, index: usize, source: &str) {
    if index == usize::MAX {
        return;
    }
    if index >= scripts.len() {
        scripts.resize(index + 1, None);
    }
    scripts[index] = Some(source.to_owned());
}

pub struct LuaCore {
    to_lua_tx: Option<Sender<LuaTalk>>,
}

impl<'lt> LuaCore {
    /** create new but do not start yet. Channel acts as a placeholder */
    pub fn new(// bundle_id: u8,
        // gui: GuiMorsel,
        // world_sender: Sender<(TileCommand, SyncSender<TileResponse>)>,
        // singer: Sender<SoundPacket>,
        // dangerous: bool,
    ) -> LuaCore {
        // let (sender, _) = channel::<LuaTalk>();

        LuaCore { to_lua_tx: None }
    }

    // pub fn start(
    //     &mut self,
    //     bundle_id: u8,
    //     resources: BundleResources,
    //     world_sender: Sender<(TileCommand, SyncSender<TileResponse>)>,
    //     pitcher: Sender<MainPacket>,
    //     loggy: Sender<(LogType, String)>,
    //     #[cfg(feature = "audio")] singer: SoundSender,
    //     debug: bool,
    //     dangerous: bool,
    // ) -> LuaHandle {
    //     // self.to_lua_tx = rec;

    //     let lua_handle = start(
    //         self,
    //         bundle_id,
    //         resources,
    //         world_sender,
    //         pitcher,
    //         loggy,
    //         #[cfg(feature = "audio")]
    //         singer,
    //         debug,
    //         dangerous,
    //     );
    //     lua_handle
    // }

    // pub fn get_receiver(&mut self) -> Receiver<LuaTalk<'lt>> {
    //     match self.from_lua_tx.take() {
    //         Some(r) => r,
    //         None => {
    //             let (s, r) = channel::<LuaTalk<'lt>>();
    //             self.to_lua_tx = s;
    //             r
    //         }
    //     }
    // }
    pub fn start(
        &mut self,
        bundle_id: u8,
        shared: SharedPool,
        resources: BundleResources,
        world_sender: Sender<(TileCommand, SyncSender<TileResponse>)>,
        pitcher: Sender<MainPacket>,
        loggy: Sender<(LogType, String)>,
        #[cfg(feature = "audio")] singer: SoundSender,
        rig: std::sync::Arc<crate::skeleton::Rig>,
        debug: bool,
        /* Engine-marked overlay? Gates the `app.*` table on the VM being built below,
        so it must arrive before the first line of Lua runs. */
        privileged: bool,
        /* The instance's policy, and the host channel's inbox: both decide what
        `init_lua_sys` registers, so they too arrive before any Lua runs. */
        policy: crate::host::Policy,
        host_inbox: crate::host::HostInbox,
    ) -> LuaHandle {
        //     let receiver = self.get_receiver();
        //     Self::_start(
        //         // receiver,
        //         bundle_id,
        //         resources,
        //         world_sender,
        //         pitcher,
        //         loggy,
        //         debug,
        //         dangerous,
        //     )
        // }

        // fn _start(

        //     // switch_board: Arc<RwLock<SwitchBoard>>,
        //     // receiver: Receiver<LuaTalk<'lt>>,
        //     // lua_core: &mut LuaCore<'lt>,
        //     bundle_id: u8,
        //     resources: BundleResources,
        //     world_sender: Sender<(TileCommand, SyncSender<TileResponse>)>,
        //     pitcher: Sender<MainPacket>,
        //     loggy: Sender<(LogType, String)>,
        //     #[cfg(feature = "audio")] singer: SoundSender,
        //     debug: bool,
        //     dangerous: bool,
        // ) -> LuaHandle {

        // TODO do we need to track this? if self.to_lua_tx.is_some() {}

        if let Err(e) = loggy.send((LogType::LuaSys, format!("init lua core #{}", bundle_id))) {
            println!("lua log failed: {}", e);
        }

        // let tokio_thread = tokio::spawn(future)
        let (sender, receiver) = channel::<LuaTalk>();
        self.to_lua_tx = Some(sender);
        // On the web the VM is a worker main drives (`web_vm.rs`): what's sent
        // down this channel becomes its messages.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (
                shared, resources, world_sender, pitcher, rig, debug, policy, host_inbox,
            );
            #[cfg(feature = "audio")]
            let _ = singer;
            WEB_STARTED.with(|v| v.borrow_mut().push((bundle_id, privileged, receiver)));
            return;
        }

        // tokio::task::spawn_blocking(move || {

        // bounded(4)
        // let r = crossbeam::scope(|s| {
        //     s.spawn(|_| {
        //         print!("hello");
        //     });
        // });

        let thread_join = thread::spawn(move || -> Result<(), String> {
            // let receiver = receiver;
            let thread_closure = || -> Result<(), P64Error> {
                // let reciever = receiver;
                // #[cfg(feature = "online_capable")]
                // let net = Rc::new(RefCell::new(crate::online::Online::new()));
                // #[cfg(not(feature = "online_capable"))]
                // let net: Option<bool> = None;

                // #[cfg(feature = "online_capable")]
                // let netout = net.clone();
                // #[cfg(not(feature = "online_capable"))]
                // let netout: Option<bool> = None;

                let ent_counter = Rc::new(Mutex::new(2u64));
                let (letters, main_im, sky_im, size) = resources;
                let morsel = crate::gui::GuiMorsel::new(letters, size);

                let mut lua_instance = Lua::new_with_standard();
                let letters = morsel.letters.clone();

                let gui_handle = Rc::new(RefCell::new(morsel));

                lua_instance.enter::<_, Result<(), P64Error>>(move |vm, mc| {
                    let mut local_pool = LocalPool::new();

                    let compiler = Compiler::new();

                    // Declared inside enter so they're closure-locals (movable
                    // into ctx below), not captures of this FnMut closure.
                    // `scripts`: sparse store of compiled sources indexed by
                    // silt's source_index, read at error time for snippets.
                    let scripts: Vec<Option<String>> = Vec::new();
                    let keys_mutex = Rc::new(RefCell::new([false; 256]));
                    let diff_keys_mutex = Rc::new(RefCell::new([false; 256]));
                    let mice_mutex = Rc::new(RefCell::new([0f32; crate::types::MICE_LEN]));

                    if debug {
                        loggy.send((
                            LogType::LuaSys,
                            "new controller connector starting".to_owned(),
                        ))?;
                    }
                    // gilrs has no Android backend, and `new()` reports that as
                    // `Err(NotImplemented)` — but that variant *carries a working
                    // instance* which simply lists no gamepads, which is exactly
                    // right for a phone. Unwrapping it aborted the process on
                    // startup (SIGABRT before the first frame), so take the
                    // instance and carry on without pads.
                    let mut gilrs = match Gilrs::new() {
                        Ok(g) => g,
                        Err(gilrs::Error::NotImplemented(g)) => {
                            loggy.send((
                                LogType::LuaSys,
                                "no gamepad support on this platform".to_owned(),
                            ))?;
                            g
                        }
                        // Anything else is a real failure with no instance to fall
                        // back on. Say which, rather than a bare unwrap panic.
                        Err(e) => {
                            loggy.send((
                                LogType::LuaSysError,
                                format!("gamepad subsystem failed to start: {}", e),
                            ))?;
                            panic!("gamepad subsystem failed to start: {}", e);
                        }
                    };
                    for (_id, gamepad) in gilrs.gamepads() {
                        loggy.send((
                            LogType::LuaSys,
                            format!("gamepad {} is {:?}", gamepad.name(), gamepad.power_info()),
                        ))?;
                    }

                    let pads = Rc::new(RefCell::new(Pad::new()));

                    let async_sender = crate::command::Pitcher::from(pitcher.clone());

                    let main_rast = LuaImg::new(
                        bundle_id,
                        main_im.clone(),
                        size[0],
                        size[1],
                        letters.clone(),
                    );

                    let sky_rast =
                        LuaImg::new(bundle_id, sky_im.clone(), size[0], size[1], letters.clone());

                    let (main_val, main_ref) = vm.create_userdata_tuple(mc, main_rast);
                    let (sky_val, sky_ref) = vm.create_userdata_tuple(mc, sky_rast);

                    let mut globals = vm.globals.borrow_mut(mc);
                    globals.set_str(mc, "gui", main_val);
                    globals.set_str(mc, "sky", sky_val);
                    drop(globals);
                    // Clone before handing the refs to the main thread: the loop needs
                    // them to publish each finished frame (see LuaImg::publish).
                    let gui_ref_local = main_ref.upgrade().map(|w| WeakWrapper::from_wrapper(&w));
                    let sky_ref_local = sky_ref.upgrade().map(|w| WeakWrapper::from_wrapper(&w));
                    let pong = Box::new((main_ref, sky_ref));

                    async_sender.send((bundle_id, MainCommmand::InitBack(pong)))?;

                    match crate::command::init_lua_sys(
                        vm,
                        mc,
                        bundle_id,
                        privileged,
                        &policy,
                        host_inbox.clone(),
                        crate::command::Pitcher::from(pitcher.clone()),
                        world_sender.clone(),
                        Rc::clone(&gui_handle),
                        #[cfg(feature = "audio")]
                        singer.clone(),
                        Rc::clone(&keys_mutex),
                        Rc::clone(&diff_keys_mutex),
                        Rc::clone(&mice_mutex),
                        Rc::clone(&pads),
                        Rc::clone(&ent_counter),
                        loggy.clone(),
                        local_pool.clone(),
                        rig.clone(),
                    ) {
                        Err(err) => {
                            loggy.send((
                                LogType::LuaSysError,
                                format!("lua com inject fail: {}", err),
                            ))?;
                        }
                        _ => {
                            if debug {
                                loggy.send((
                                    LogType::LuaSys,
                                    "lua commands initialized".to_owned(),
                                ))?;
                            }
                        }
                    }
                    if debug {
                        loggy.send((LogType::LuaSys, "begin lua system listener".to_owned()))?;
                    }

                    // Persistent, non-'gc state the message handler needs. Built
                    // once here inside the single native enter; the wasm worker
                    // will build the same and re-enter per message (WASM.md §4a).
                    let mut ctx = LuaContext {
                        bundle_id,
                        compiler,
                        scripts,
                        loggy: loggy.clone(),
                        keys_mutex,
                        diff_keys_mutex,
                        mice_mutex,
                        async_sender,
                        gui_ref: gui_ref_local,
                        sky_ref: sky_ref_local,
                    };

                    for m in &receiver {
                        // println!("{} {}", "[ 4 ]".on_bright_purple(), "lua loop recieve");

                        // let (s1, s2, bit_in, channel) = m;
                        #[cfg(feature = "headed")]
                        while let Some(Event {
                            id: _,
                            event,
                            time: _,
                        }) = gilrs.next_event()
                        {
                            // println!("{:?} New event from {}: {:?}", time, id, event);
                            match event {
                                // Sent for every button, just before its press or
                                // release, and all along a trigger's travel.
                                EventType::ButtonChanged(button, value, _) => {
                                    set_button(&mut pads.borrow_mut(), button, value)
                                }
                                EventType::AxisChanged(axis, value, _) => match axis {
                                    Axis::LeftStickX => pads.borrow_mut().laxisx = value,
                                    Axis::LeftStickY => pads.borrow_mut().laxisy = value,
                                    //         Axis::LeftZ => todo!(),
                                    Axis::RightStickX => pads.borrow_mut().raxisx = value,
                                    Axis::RightStickY => pads.borrow_mut().raxisy = value,
                                    //         Axis::RightZ => todo!(),
                                    //         Axis::DPadX => todo!(),
                                    //         Axis::DPadY => todo!(),
                                    _ => {}
                                },
                                _ => {} //     EventType::ButtonRepeated(_, _) => todo!(),
                                        //     EventType::Connected => todo!(),
                                        //     EventType::Disconnected => todo!(),
                                        //     EventType::Dropped => todo!(),
                            }
                        }

                        // counter += 1;
                        // if counter > 100000 {
                        //     counter = 0;
                        //     println!("loop");
                        // }
                        // Dispatch the message via the shared handler (also
                        // used by the wasm worker); Ok(true) means shut down.
                        if handle_lua_talk(m, vm, mc, &mut ctx, &mut local_pool, &shared)? {
                            break;
                        }
                    }
                    println!(
                        "{} {} {}",
                        "[ 5.9 ]".on_bright_purple(),
                        "fire the close signal",
                        bundle_id
                    );
                    ctx.async_sender
                        .send((ctx.bundle_id, MainCommmand::LuaClose()))?;
                    Ok(())
                })
            };

            let res = match thread_closure() {
                Ok(_) => Ok(()),
                Err(e) => Err(format!("lua ctx failure: {}", e)),
            };
            println!(
                "{} {} {}",
                "[ 6 ]".on_bright_purple(),
                "lua thread reached end for",
                bundle_id
            );
            res
        });

        #[cfg(not(target_arch = "wasm32"))]
        return thread_join;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = thread_join;
        }
    }

    pub fn func(&self, func: &str) -> Result<LuaResponse, P64Error> {
        let (tx, rx) = sync_channel::<LuaResponse>(0);
        if let Some(ltx) = &self.to_lua_tx {
            ltx.send(LuaTalk::Func(func.to_string(), tx))
                .map_err(|_| P64Error::ChannelDisconnectedError)?;
            match rx.recv_timeout(Duration::from_millis(4000)) {
                Ok(lua_out) => Ok(lua_out),
                // Timeout: the thread is alive but never replied within the window
                // (stuck compiling/executing). Disconnected: the thread dropped the
                // reply sender — it died/panicked mid-call. These are very different
                // failures, so don't collapse them into one ambiguous timeout.
                Err(RecvTimeoutError::Timeout) => Err(P64Error::ChannelTimeoutError(1)),
                Err(RecvTimeoutError::Disconnected) => Err(P64Error::LuaClosed),
            }
        } else {
            Err(P64Error::LuaClosed)
        }
    }

    // pub fn async_func(&self, func: &String, bits: ControlState) {
    //     self.async_inject(func, Some(bits));
    // }

    // fn inject(
    //     &self,
    //     func: &str,
    //     path: &str,
    //     ent: Option<ControlState>,
    // ) -> (LuaResponse, Option<ControlState>) {
    //     let (tx, rx) = sync_channel::<(LuaResponse, Option<ControlState>)>(0);
    //     // println!("xxx {} :: {}", func, path);
    //     match self
    //         .to_lua_tx
    //         .send((func.to_string(), path.to_string(), ent, Some(tx)))
    //     {
    //         Ok(_) => match rx.recv() {
    //             Ok(lua_out) => lua_out,
    //             Err(e) => (
    //                 LuaResponse::Error(format!("No response from lua: {}", e)),
    //                 None,
    //             ),
    //         },
    //         Err(e) => (
    //             LuaResponse::Error(format!("Cannot speak to lua: {}", e)),
    //             None,
    //         ),
    //     }
    // }

    // fn async_inject(&self, func: &String, bits: Option<ControlState>) {
    //     match self
    //         .to_lua_tx
    //         .send((func.clone(), "".to_string(), bits, None))
    //     {
    //         Ok(_) => {}
    //         _ => {}
    //     }
    // }

    pub fn load<R>(&self, name: String, reader: &'lt mut R) -> Result<LuaResponse, P64Error>
    where
        R: Read + Send,
    {
        // log("loading script".to_string());
        // self.inject(&"load".to_string(), file, None)

        let (tx, rx) = sync_channel::<LuaResponse>(0);
        let mut buf = String::new();
        reader.read_to_string(&mut buf).unwrap(); // DEV can we get the reader instead?
        if let Some(ltx) = &self.to_lua_tx {
            ltx.send(LuaTalk::Load(Box::new(Script { name, content: buf }), tx))
                .map_err(|_| P64Error::ChannelDisconnectedError)?;

            rx.recv_timeout(Duration::from_millis(10000))
                .map_err(|e| match e {
                    RecvTimeoutError::Timeout => P64Error::ChannelTimeoutError(0),
                    RecvTimeoutError::Disconnected => P64Error::LuaClosed,
                })
        } else {
            Err(P64Error::LuaClosed)
        }
    }

    /// Swap changed function bodies of one script in place (silt's
    /// `hotswap_functions`). `Root` means nothing was touched.
    pub fn swap(&self, name: String, old: String, new: String) -> Result<SwapReply, P64Error> {
        let (tx, rx) = sync_channel::<SwapReply>(0);
        let ltx = self.to_lua_tx.as_ref().ok_or(P64Error::LuaClosed)?;
        ltx.send(LuaTalk::Swap(Box::new((name, old, new)), tx))
            .map_err(|_| P64Error::ChannelDisconnectedError)?;
        rx.recv_timeout(Duration::from_millis(10000))
            .map_err(|e| match e {
                RecvTimeoutError::Timeout => P64Error::ChannelTimeoutError(2),
                RecvTimeoutError::Disconnected => P64Error::LuaClosed,
            })
    }

    /// Hand the VM what was typed, for its next loop. False when it has no
    /// Lua line here (the web's cart, whose worker the host posts to).
    pub fn text(&self, s: &str) -> bool {
        match &self.to_lua_tx {
            Some(ltx) => ltx.send(LuaTalk::Text(s.to_string())).is_ok(),
            None => false,
        }
    }

    /** Call resize function with resolution within lua app */
    pub fn resize(&self, w: u32, h: u32) {
        if let Some(ltx) = &self.to_lua_tx {
            let _ = ltx.send(LuaTalk::Resize(w, h));
        }
    }

    pub fn async_load(
        &self,
        name: String,
        reader: &'lt mut (dyn Read + Send),
    ) -> Result<(), P64Error> {
        let mut buf = String::new();
        reader.read_to_string(&mut buf).unwrap(); // DEV can we get the reader instead?
        self.to_lua_tx
            .as_ref()
            .ok_or(P64Error::LuaClosed)?
            .send(LuaTalk::AsyncLoad(Box::new(Script { name, content: buf })))
            .map_err(|_| P64Error::ChannelDisconnectedError)?;
        Ok(())
    }

    /** Call main function within lua app */
    pub fn call_main(&self) -> Result<(), P64Error> {
        let ltx = self.to_lua_tx.as_ref().ok_or(P64Error::LuaClosed)?;
        ltx.send(LuaTalk::Main)
            .map_err(|_| P64Error::ChannelDisconnectedError)?;
        Ok(())
    }

    /** Call drop function within lua app */
    pub fn call_drop(&self, s: String) -> Result<(), P64Error> {
        if let Some(ltx) = &self.to_lua_tx {
            ltx.send(LuaTalk::Drop(s))
                .map_err(|_| P64Error::ChannelDisconnectedError)?;
        } else {
            println!("failed to call drop on shuttered lua instance");
        }
        Ok(())
    }

    /// Ask an overlay whether it may be shut down. False when there is no Lua
    /// thread to ask.
    pub fn ask_doze(&self, now: bool) -> bool {
        match &self.to_lua_tx {
            Some(ltx) => ltx.send(LuaTalk::Doze(now)).is_ok(),
            None => false,
        }
    }

    /// Ask an overlay whether it may be shut down. False when there is no Lua
    /// thread to ask.
    pub fn ask_close(&self) -> bool {
        match &self.to_lua_tx {
            Some(ltx) => ltx.send(LuaTalk::Close).is_ok(),
            None => false,
        }
    }

    /// Call a global of the cart by name ahead of its next loop. Hands the call
    /// back when there's no Lua thread to take it, for the caller to keep.
    pub fn call_named(
        &self,
        name: String,
        args: Vec<crate::host::Arg>,
    ) -> Result<(), crate::host::Call> {
        match &self.to_lua_tx {
            Some(ltx) => ltx.send(LuaTalk::Call(name, args)).map_err(|e| match e.0 {
                LuaTalk::Call(k, v) => (k, v),
                _ => unreachable!(),
            }),
            None => Err((name, args)),
        }
    }

    /** Call loop function within lua app */
    pub fn call_loop(&self, bits: ControlState) -> Result<(), P64Error> {
        if let Some(ltx) = &self.to_lua_tx {
            if let Err(e) = ltx.send(LuaTalk::Loop(bits)) {
                println!("lua loop error: {}", e);
                return Err(P64Error::LuaLoopFail);
            }
        } else {
            println!("lua instance not available");
        }
        Ok(())
    }

    /** sends kill signal to this lua context thread */
    pub fn die(&self) -> Result<(), P64Error> {
        // The web's worker is ended by main (`web_vm`), which can't wait.
        #[cfg(target_arch = "wasm32")]
        {
            let (tx, _rx) = sync_channel::<()>(1);
            if let Some(ltx) = &self.to_lua_tx {
                let _ = ltx.send(LuaTalk::Die(tx));
            }
            return Ok(());
        }
        #[allow(unreachable_code)]
        let (tx, rx) = sync_channel::<()>(0);
        // self.async_inject(&"_self_destruct".to_string(), None);
        if let Some(ltx) = &self.to_lua_tx {
            let res = ltx.send(LuaTalk::Die(tx));
            if res.is_err() {
                Err(P64Error::LuaClosed)
            } else {
                // A grace period, not a guarantee: every caller carries on regardless
                // of what this returns, so a wedged thread must not be allowed to hold
                // up a load. It used to wait five *seconds*, and one of those was on
                // the startup path — booting with a game argument loads the logo app,
                // whose Lua immediately blocks on a round trip to the main thread,
                // and then hard_reset kills it from that same main thread. Neither
                // side can move, so the wait always ran out in full: ~5s of every
                // cold start, and up to 5s on every reload (an editor's ctrl+s).
                //
                // An idle thread acks in microseconds, so this only costs anything
                // when the thread really is stuck — and a stuck one self-heals once
                // its pending request is drained. The graceful fix is to service the
                // main-thread queue while waiting, which needs the catcher down here.
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(_) => Ok(()),
                    // Disconnected: the thread is already gone — die() succeeded in
                    // spirit. Timeout: still alive and mid-call; report that
                    // distinctly and let the caller move on.
                    Err(RecvTimeoutError::Disconnected) => Ok(()),
                    Err(RecvTimeoutError::Timeout) => Err(P64Error::ChannelTimeoutError(2)),
                }
            }
        } else {
            Err(P64Error::LuaClosed)
        }
    }

    pub fn close(&mut self) {
        self.to_lua_tx = None;
    }
}

// fn run_in_context<'gc, 'lt>(
//     ctx: &Context<'gc>,
//     executor: &Executor<'gc>,
//     name: Option<&str>,
//     code: &'lt mut (dyn Read + Send),
// ) -> Result<(), Error<'gc>> {
//     let closure = match Closure::load(*ctx, name, code) {
//         Ok(closure) => closure,
//         Err(err) => {
//             return Err(err.into());
//         }
//     };
//     let function = Function::compose(
//         &ctx,
//         [
//             closure.into(),
//             AnyCallback::from_fn(&ctx, |ctx, _, stack| {
//                 Ok(if stack.is_empty() {
//                     CallbackReturn::Return
//                 } else {
//                     CallbackReturn::Call {
//                         function: meta_ops::call(ctx, ctx.get_global("print"))?,
//                         then: None,
//                     }
//                 })
//             })
//             .into(),
//         ],
//     );
//     // executor.
//     executor.restart(*ctx, function, ());
//
//     Ok(())
// }
/// The Lua VM's persistent, non-`'gc` state — everything the message handler
/// needs that survives between `enter()` calls. On native it's built once inside
/// the single long-lived `enter` and borrowed by the message loop; on wasm it
/// lives outside the arena so each `postMessage` can re-`enter` and dispatch one
/// message (loaded fns persist in the VM via their `usize` indices, so nothing
/// here borrows `'gc`). See WASM.md §4a.
pub(crate) struct LuaContext {
    pub(crate) bundle_id: u8,
    pub(crate) compiler: Compiler,
    /// Sparse store of compiled sources, indexed by silt's source_index, read at
    /// error time to render a snippet against the originating source.
    pub(crate) scripts: Vec<Option<String>>,
    pub(crate) loggy: Sender<(LogType, String)>,
    /// External-function indices from load_fn; persist in the VM across enters.
    pub(crate) keys_mutex: Rc<RefCell<[bool; 256]>>,
    pub(crate) diff_keys_mutex: Rc<RefCell<[bool; 256]>>,
    pub(crate) mice_mutex: Rc<RefCell<[f32; crate::types::MICE_LEN]>>,
    /// VM→host sink (the pitcher). On wasm this becomes a postMessage sink (§4b).
    pub(crate) async_sender: crate::command::Pitcher,
    /// Handles to this bundle's `gui` and `sky` rasters, used at the end of every
    /// loop to publish the finished frame for the renderer.
    pub(crate) gui_ref: Option<WeakWrapper>,
    pub(crate) sky_ref: Option<WeakWrapper>,
}

/// Publish a raster's finished frame, reporting whether it had anything new.
/// Runs on the owning Lua thread, so the copy can't race its own draw calls.
fn publish_raster(r: &Option<WeakWrapper>) -> bool {
    match r {
        Some(w) => match w.upgrade() {
            Some(mut ud) => ud
                .downcast_mut(|img: &mut crate::lua_img::LuaImg| Ok(img.publish()))
                .unwrap_or(false),
            None => false,
        },
        None => false,
    }
}

/// Dispatch a single `LuaTalk` message against the VM. Shared by the native
/// message loop and (next) the wasm worker. Returns `Ok(true)` when the runtime
/// should stop (a `Die` message). `local_pool`/`shared` are passed separately
/// because `LocalPool<'a>` borrows the `SharedPool` and so can't live inside the
/// non-borrowing `LuaContext`.
pub(crate) fn handle_lua_talk<'gc, 'a>(
    m: LuaTalk,
    vm: &mut VM<'gc>,
    mc: &Mutation<'gc>,
    ctx: &mut LuaContext,
    local_pool: &mut LocalPool<'a>,
    shared: &'a SharedPool,
) -> Result<bool, P64Error> {
    match m {
        LuaTalk::Load(code, sync) => {
            let Script { name, content } = *code;
            println!(
                "{} {} {} {}",
                "[ 3 ]".on_bright_purple(),
                "push first lua code payload id:",
                ctx.bundle_id,
                name
            );
            // run_in_context stores `content` into `scripts` at the index silt
            // assigns; nothing here needs to own a copy.
            let reply = match run_in_context(
                vm,
                mc,
                Some(&name),
                &content,
                &mut ctx.compiler,
                &mut ctx.scripts,
            ) {
                Err(er) => {
                    let s = error_string(er, &ctx.scripts);
                    ctx.loggy.send((LogType::LuaError, s.clone()))?;
                    LuaResponse::String(s)
                }
                Ok(v) => v,
            };
            // A failed reply only means the loader timed out and dropped its
            // receiver; that must NOT kill the runtime.
            if let Err(e) = sync.send(reply) {
                ctx.loggy.send((
                    LogType::LuaSysError,
                    format!("load reply dropped (caller gone): {}", e),
                ))?;
            }
        }
        LuaTalk::Swap(code, sync) => {
            let (name, old, new) = *code;
            // silt compiles the new source and then the old one inside the swap.
            // An empty compile first tells us which source indices those get,
            // so errors from swapped functions still render a snippet.
            let at = ctx
                .compiler
                .try_compile(mc, None, "")
                .map(|f| f.source_index)
                .unwrap_or(usize::MAX);
            if at != usize::MAX {
                store_script(&mut ctx.scripts, at + 1, &new);
                store_script(&mut ctx.scripts, at + 2, &old);
            }
            use silt_lua::lua::HotswapResult;
            let reply = match vm.hotswap_functions(mc, Some(&name), &old, &new, &mut ctx.compiler) {
                Ok(HotswapResult::NoChange) => SwapReply::Same,
                Ok(HotswapResult::FunctionChanged(names)) => SwapReply::Fns(names),
                Ok(HotswapResult::RootChanged) => SwapReply::Root,
                Err(e) => SwapReply::Err(error_string(e.into(), &ctx.scripts)),
            };
            let _ = sync.send(reply);
            tick_lens(vm, ctx, true)?;
        }
        LuaTalk::AsyncLoad(code) => {
            println!(
                "{} {} {} {}",
                "[ 3.5 ]".on_bright_purple(),
                "async push first lua code payload id:",
                ctx.bundle_id,
                code.name
            );
            if let Err(er) = run_in_context(
                vm,
                mc,
                Some(&code.name),
                &code.content,
                &mut ctx.compiler,
                &mut ctx.scripts,
            ) {
                let s = error_string(er, &ctx.scripts);
                ctx.loggy.send((LogType::LuaError, s))?;
            }
        }
        LuaTalk::Main => {
            // Hooks are optional: `call_global` gives `None` when the game didn't
            // define one. main() is followed by a first loop(), as before.
            for hook in ["main", "loop"] {
                if let Some(Err(er)) = vm.call_global(mc, hook, ()) {
                    // Runtime error inside the hook points into the loaded app source.
                    let s = error_string(er.into(), &ctx.scripts);
                    ctx.loggy.send((LogType::LuaError, s))?;
                }
            }
            #[cfg(feature = "testing")]
            ctx.async_sender
                .send((ctx.bundle_id, MainCommmand::Mained))?;
        }
        LuaTalk::Die(sync) => {
            println!(
                "{} {}",
                "[ 5 ]".on_bright_purple(),
                "we got permission to die :)"
            );
            sync.send(())?;
            return Ok(true);
        }
        LuaTalk::AsyncFunc(_func) => {}
        LuaTalk::Loop(control_state) => {
            let ControlState(key_state, mouse_state) = control_state;

            // Refresh input state BEFORE loop() runs so keys()/mus() inside the
            // app read THIS frame's input. Updating it after the call (as it was)
            // meant every frame saw the previous frame's input — a one-frame lag.
            let mut h = ctx.diff_keys_mutex.borrow_mut();
            ctx.keys_mutex
                .borrow()
                .iter()
                .enumerate()
                .for_each(|(i, k)| {
                    h[i] = !k && key_state[i];
                });
            drop(h);

            *ctx.keys_mutex.borrow_mut() = key_state;
            // Carry the prior frame's x,y into px,py before overwriting them.
            // The `[...]` is fully evaluated before the assignment lands, so
            // `mm[0]`/`mm[1]` on the right still read last frame's position.
            let mut mm = ctx.mice_mutex.borrow_mut();
            let (px, py) = (mm[0], mm[1]);
            mm[..13].copy_from_slice(&[
                mouse_state[0],
                mouse_state[1],
                mouse_state[2],
                mouse_state[3],
                px,
                py,
                mouse_state[4],
                mouse_state[5],
                mouse_state[6],
                mouse_state[7],
                mouse_state[8],
                mouse_state[9],
                mouse_state[10],
            ]);
            // then the touch slots, as they came
            mm[13..].copy_from_slice(&mouse_state[crate::types::ANALOG_TOUCH..]);
            drop(mm);

            if let Some(Err(e)) = vm.call_global(mc, "loop", ()) {
                // Runtime error inside loop() points into the loaded app source.
                let s = error_string(e.into(), &ctx.scripts);
                ctx.loggy.send((LogType::LuaError, s))?;
            }
            TYPED.with(|t| t.borrow_mut().clear());
            tick_lens(vm, ctx, false)?;

            local_pool.check_lock(shared);

            // Publish whatever this loop drew, and report only what actually
            // changed. This used to hand back a hardcoded `true` for both, so a
            // still screen re-uploaded the same megabyte every frame per layer.
            let mutations = BundleMutations {
                gui: publish_raster(&ctx.gui_ref),
                sky: publish_raster(&ctx.sky_ref),
            };
            ctx.async_sender
                .send((ctx.bundle_id, MainCommmand::LoopComplete(mutations)))?;
            local_pool.drop();
        }
        LuaTalk::Func(func, sync) => {
            // A Lua error here is the caller's problem, not a reason to tear down
            // the whole runtime: report it back and keep looping.
            let res = match run_in_context(
                vm,
                mc,
                Some("func ->"),
                &func,
                &mut ctx.compiler,
                &mut ctx.scripts,
            ) {
                Ok(v) => v,
                Err(e) => {
                    let s = error_string(e, &ctx.scripts);
                    ctx.loggy.send((LogType::LuaError, s.clone()))?;
                    LuaResponse::String(s)
                }
            };
            sync.send(res)?
        }
        LuaTalk::Resize(w, h) => {
            println!("resize {} {}", w, h);
            // A throwing draw() must not kill the runtime; log and continue.
            if let Some(Err(e)) = vm.call_global(mc, "draw", (w, h)) {
                let s = error_string(e.into(), &ctx.scripts);
                ctx.loggy.send((LogType::LuaError, s))?;
            }
        }
        LuaTalk::Text(s) => {
            // capped, for a cart that never loops
            TYPED.with(|t| {
                let mut t = t.borrow_mut();
                if t.len() < 4096 {
                    t.push_str(&s);
                }
            });
        }
        LuaTalk::Drop(s) => {
            DROPPED.with(|d| d.borrow_mut().insert(s.clone()));
            if let Some(Err(e)) = vm.call_global(mc, "drop", crate::silt_str::LStr(s)) {
                let msg = error_string(e.into(), &ctx.scripts);
                ctx.async_sender
                    .send((ctx.bundle_id, MainCommmand::AsyncError(msg)))?;
            }
        }
        // `None` when the cart has no such global: it just doesn't hear the call.
        // One that throws is logged like a throwing loop, and the runtime
        // carries on.
        LuaTalk::Call(name, args) => {
            let args = crate::silt_str::LArgs(args);
            if let Some(Err(e)) = vm.call_global(mc, &name, args) {
                let s = error_string(e.into(), &ctx.scripts);
                ctx.loggy.send((LogType::LuaError, s))?;
            }
        }
        // No `close` global, or one that throws, is a yes: only a plain
        // `false` holds the engine up.
        LuaTalk::Close => {
            let args = crate::silt_str::LArgs(vec![]);
            let ok = match vm.call_global(mc, "close", args) {
                None => true,
                Some(Ok(v)) => !matches!(v, ExVal::Bool(false)),
                Some(Err(e)) => {
                    let s = error_string(e.into(), &ctx.scripts);
                    ctx.loggy.send((LogType::LuaError, s))?;
                    true
                }
            };
            ctx.async_sender
                .send((ctx.bundle_id, MainCommmand::CloseAnswer(ok)))?;
        }
        // As `close`: only a plain `false` keeps the overlay up, until it
        // calls `app.doze()` itself.
        LuaTalk::Doze(now) => {
            let args = crate::silt_str::LArgs(vec![crate::host::Arg::Bool(now)]);
            let ok = match vm.call_global(mc, "doze", args) {
                None => true,
                Some(Ok(v)) => !matches!(v, ExVal::Bool(false)),
                Some(Err(e)) => {
                    let s = error_string(e.into(), &ctx.scripts);
                    ctx.loggy.send((LogType::LuaError, s))?;
                    true
                }
            };
            if !now {
                ctx.async_sender
                    .send((ctx.bundle_id, MainCommmand::DozeAnswer(ok)))?;
            }
        }
    }
    Ok(false)
}

/// Send main what changed of the cart's `lens` (lens.rs).
fn tick_lens(vm: &VM, ctx: &LuaContext, swapped: bool) -> Result<(), P64Error> {
    match crate::lens::tick(vm, swapped) {
        Ok(None) => {}
        Ok(Some(look)) => ctx
            .async_sender
            .send((ctx.bundle_id, MainCommmand::Lens(look)))?,
        Err(e) => ctx.loggy.send((LogType::LuaError, format!("!!lens: {e}")))?,
    }
    Ok(())
}

fn run_in_context<'gc>(
    vm: &mut VM<'gc>,
    mc: &Mutation<'gc>,
    name: Option<&str>,
    // Borrow the source, never copy it here. It's stored (one owned copy) into
    // `scripts` at the index silt assigns, so `snippet` can find it at error time.
    code: &str,
    compiler: &mut Compiler,
    scripts: &mut Vec<Option<String>>,
) -> Result<ExVal, P64Error> {
    // NOTE: use the shared `compiler` passed in (as the original build_and_run
    // did). A fresh Compiler::new() per call was tried as a workaround but appears
    // to wedge when compiling a call expression like `help(true)`; the shared one
    // is the known-good path now that the silt-side bug is fixed.
    let compiled = match compiler.try_compile(mc, name, code) {
        Ok(f) => f,
        Err(e) => {
            // Record the source at the failed index too, so the compile-error
            // snippet resolves against it just like a runtime error would.
            store_script(scripts, e.source_index, code);
            return Err(e.into());
        }
    };
    // Stamp the compiled source into the store at its assigned index so any later
    // runtime error carrying this index (including from nested functions defined
    // here) can be rendered as a snippet.
    store_script(scripts, compiled.source_index, code);
    vm.run(mc, silt_lua::gc_arena::Gc::new(mc, compiled))
        .map_err(|e| e.into())
}

#[allow(dead_code)]
fn run_initial_code<R>(lua: &mut Lua, compiler: &mut Compiler, mut code: R) -> Result<(), ErrorEnum>
where
    R: ReadSend,
{
    // TODO optimize this
    let mut s = String::new();
    let _ = code.read_to_string(&mut s);
    lua.run(Some("initial"), &s, compiler)?;
    // if let Err(e) = lua.run(&s, compiler)? ;
    //     return Err(e);
    // }
    // let executor = lua.try_enter(|ctx| {
    //     let closure = Closure::new(
    //         &ctx,
    //         FunctionPrototype::compile(ctx, "initial", code)?,
    //         Some(ctx.globals()),
    //     )?;
    //     Ok(ctx.stash(Executor::start(ctx, closure.into(), ())))
    // })?;
    // lua.execute(&executor)?;
    Ok(())
}

/// Build a lua function to be excuted later
// fn build_function<'a>(
//     ctx: Context<'a>,
//     name: Option<&str>,
//     code: &str,
// ) -> Result<Function<'a>, StaticError> {
//     let closure = match Closure::load(ctx, name, ("return ".to_string() + code).as_bytes()) {
//         Ok(closure) => closure,
//         Err(err) => {
//             if let Ok(closure) = Closure::load(ctx, name, code.as_bytes()) {
//                 closure
//             } else {
//                 return Err(StaticError::Runtime(err.into()));
//             }
//         }
//     };
//     Ok(Function::compose(
//         &ctx,
//         [
//             closure.into(),
//             AnyCallback::from_fn(&ctx, |ctx, _, stack| {
//                 Ok(if stack.is_empty() {
//                     CallbackReturn::Return
//                 } else {
//                     CallbackReturn::Call {
//                         function: meta_ops::call(ctx, ctx.get_global("print"))?,
//                         then: None,
//                     }
//                 })
//             })
//             .into(),
//         ],
//     ))
// }

// pub fn native_function<'a, 'gc, F>(ctx: &Context<'gc>, func: F) -> Result<Value<'gc>, StaticError>
// where
//     F: 'static
//         + Fn(
//             Context<'gc>,
//             Execution<'gc, '_>,
//             Stack<'gc, '_>,
//         ) -> Result<CallbackReturn<'gc>, Error<'gc>>,
// {
//     Ok(AnyCallback::from_fn(ctx, func).into())
// }

// fn build_and_run_function(
//     lua: &mut Lua,
//     name: Option<&str>,
//     code: &str,
// ) -> Result<StashedExecutor, StaticError> {
//     let func = lua.try_enter(|ctx| {
//         let func = build_function(ctx, name, code)?;
//         Ok(ctx.stash(Executor::start(ctx, func, ())))
//     })?;
//     Ok(func)
// }

// pub fn run_code(
//     lua: &mut Lua,
//     executor: &StashedExecutor,
//     name: Option<&str>,
//     code: &str,
// ) -> Result<(), StaticError> {
//     lua.try_enter(|ctx| {
//         let closure = match Closure::load(ctx, name, ("return ".to_string() + code).as_bytes()) {
//             Ok(closure) => closure,
//             Err(err) => {
//                 if let Ok(closure) = Closure::load(ctx, name, code.as_bytes()) {
//                     closure
//                 } else {
//                     return Err(err.into());
//                 }
//             }
//         };
//         let function = Function::compose(
//             &ctx,
//             [
//                 closure.into(),
//                 AnyCallback::from_fn(&ctx, |ctx, _, stack| {
//                     Ok(if stack.is_empty() {
//                         CallbackReturn::Return
//                     } else {
//                         CallbackReturn::Call {
//                             function: meta_ops::call(ctx, ctx.get_global("print"))?,
//                             then: None,
//                         }
//                     })
//                 })
//                 .into(),
//             ],
//         );
//         let executor = ctx.fetch(executor);
//         executor.restart(ctx, function, ());
//         Ok(())
//     })?;
//
//     lua.execute::<()>(executor)
// }

// pub fn execute<'gc>(
//     ctx: Context<'gc>,
//     executor: &Executor<'gc>,
//     name: Option<&str>,
//     code: &str,
// ) -> Result<(), PrototypeError> {
//     // lua.try_run(|ctx| {
//     let closure = match Closure::load(ctx, name, code.as_bytes()) {
//         Ok(closure) => closure,
//         Err(err) => {
//             return Err(err);
//         }
//     };
//
//     let func = Function::from(closure);
//
//     executor.restart(ctx, func, ());
//     Ok(())
//
// }

// fn lua_load<'a, R>(
//     lua: &Lua,
//     executor: &StashedExecutor,
//     interner: &mut BasicInterner,
//     st: R,
// ) -> Result<(), P64Error>
// where
//     R: Read,
// {
//     // let file = piccolo::io::buffered_read(std::fs::File::open("file").unwrap()).unwrap();
//     let chnk = Compiler::parse_chunk(st, interner)?;
//     let bytecode = Compiler::compile_chunk(&chnk, interner)?;
//     // interner.lua.execute(st);
//     // let executor = lua.try_run(|ctx| {
//     //     let closure = Closure::new(
//     //         &ctx,
//     //         FunctionProto::compile(ctx, file)?,
//     //         Some(ctx.state.globals),
//     //     )?;
//     //     Ok(ctx
//     //         .state
//     //         .registry
//     //         .stash(&ctx, Executor::start(ctx, closure.into(), ())))
//     // })?;

//     lua.execute(executor);
//     Ok(())
//     // lua.run(st)
//     // let chunk = lua.load(st);

//     // chunk.exec()
// }

#[cfg(feature = "puc_lua")]
type ErrorEnum = mlua::Error;
#[cfg(feature = "silt")]
#[allow(dead_code)]
type ErrorEnum = ErrorOut;

#[cfg(feature = "picc")]
type ErrorEnum<'a> = LuaError<'a>;

// fn unwrap_err<T>(re: Result<T, ErrorEnum>) -> Result<T, P64Error> {
//     re.map_err(|e| P64Error::LuaRunError(e))
// }
#[allow(dead_code)]
fn unwrap<T>(re: Result<T, ErrorEnum>) -> Result<T, P64Error> {
    re.map_err(|e| P64Error::from(e))
}
#[allow(dead_code)]
fn format_error(e: ErrorEnum) -> String {
    format_error_string(e.to_string())
}

#[allow(dead_code)]
fn format_error_string(s: String) -> String {
    // return s;
    let mut cause = "";
    let array = s.split("\n").filter_map(|p| {
        if let Some((_, trace)) = p.split_once("]") {
            if trace.len() > 0 {
                println!("line: {}", trace);
                let parts: Vec<&str> = trace.split(":").collect();
                let plen = parts.len();
                if plen > 2 {
                    let code = parts.get(1).unwrap();
                    let mes = parts.get(2).unwrap();

                    return Some(code.to_string() + &mes.replace("function", "fn"));
                } else if plen == 2 {
                    let mes = parts.get(1).unwrap();

                    return Some(mes.replace("function", "fn"));
                } else if plen == 1 {
                    return Some("?".to_owned() + parts[0]);
                } else {
                    return Some("?".to_owned());
                }
                // return Some(trace);
            }
        } else {
            if p.starts_with("caused by") {
                // return everything after 'caused by:'
                if p.starts_with("caused by: runtime error: ") {
                    cause = p.split_at(26).1;
                } else {
                    cause = p.split_at(10).1;
                }
                return None;
            }
        }
        None
    });
    // we remove the last item as it is just the rust code calling the lua context
    let mut array = array.collect::<Vec<String>>();
    array.pop();

    format!("{} >{}", cause, array.join(" >"))
}

/// A gamepad button's new value, 0 to 1, in the slot `btn` and `abtn` read.
/// gilrs calls the bumpers `LeftTrigger` and `RightTrigger`, and the triggers
/// the same with a 2.
#[cfg(feature = "headed")]
fn set_button(pad: &mut Pad, button: Button, value: f32) {
    // a trigger at rest can read a little over nothing
    let v = if value < 0.05 { 0. } else { value };
    match button {
        Button::Start => pad.start = v,
        Button::Select => pad.select = v,
        Button::South => pad.south = v,
        Button::East => pad.east = v,
        Button::West => pad.west = v,
        Button::North => pad.north = v,
        Button::DPadUp => pad.dup = v,
        Button::DPadDown => pad.ddown = v,
        Button::DPadLeft => pad.dleft = v,
        Button::DPadRight => pad.dright = v,
        Button::LeftTrigger => pad.lbumper = v,
        Button::RightTrigger => pad.rbumper = v,
        Button::LeftTrigger2 => pad.ltrigger = v,
        Button::RightTrigger2 => pad.rtrigger = v,
        Button::LeftThumb => pad.lstick = v,
        Button::RightThumb => pad.rstick = v,
        _ => {}
    }
}

#[cfg(all(test, feature = "headed", not(target_arch = "wasm32")))]
mod pad_tests {
    use super::*;

    #[test]
    fn every_documented_button_reaches_btn() {
        let all = [
            (Button::South, "south"),
            (Button::North, "north"),
            (Button::East, "east"),
            (Button::West, "west"),
            (Button::DPadLeft, "dleft"),
            (Button::DPadRight, "dright"),
            (Button::DPadUp, "dup"),
            (Button::DPadDown, "ddown"),
            (Button::LeftThumb, "lstick"),
            (Button::RightThumb, "rstick"),
            (Button::LeftTrigger, "lbumper"),
            (Button::RightTrigger, "rbumper"),
            (Button::LeftTrigger2, "ltrigger"),
            (Button::RightTrigger2, "rtrigger"),
            (Button::Start, "start"),
            (Button::Select, "select"),
        ];
        for (button, name) in all {
            let mut pad = Pad::new();
            set_button(&mut pad, button, 0.75);
            assert_eq!(pad.check(name.to_string()), 0.75, "{name}");
            set_button(&mut pad, button, 0.);
            assert_eq!(pad.check(name.to_string()), 0., "{name}");
        }
    }
}
