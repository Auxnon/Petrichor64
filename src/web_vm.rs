//! The tools' VMs on the web: one worker per overlay bundle.
//!
//! Natively `LuaCore::start` spawns a Lua thread that reads `LuaTalk`s off a
//! channel. On the web it leaves the channel's other end in
//! `lua_define::WEB_STARTED`, and this turns it into a worker: each tick
//! `Core::pump_web_vms` starts the worker, builds its VM (privileged for a
//! tool, so it has the `app.*` table), posts every `LuaTalk` sent since as the
//! worker message that means the same, and applies what the worker sent back
//! under its bundle's id. So the bundle code (`async_load_app`, sleep and
//! wake, `call_loop`, closing) is the native one.
//!
//! The cart's own worker (bundle 0) is still driven by the web host in
//! `lib.rs`, which feeds it the cart's files as they unzip.
#![cfg(all(feature = "headed", target_arch = "wasm32"))]

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::lua_define::LuaTalk;
use crate::root::Core;
use crate::web_worker::WorkerHandle;
use crate::worker_protocol::HostToVm;

thread_local! {
    /// The VM worker script's URL, as the web host was given it.
    static WORKER_URL: RefCell<String> = RefCell::new("/worker.js".into());
}

pub fn set_worker_url(url: &str) {
    WORKER_URL.with(|u| *u.borrow_mut() = url.to_string());
}

/// One bundle's VM in its worker.
pub struct WebVm {
    id: u8,
    privileged: bool,
    talk: Receiver<LuaTalk>,
    worker: Option<WorkerHandle>,
    /// Init and what the VM reads before its scripts have been posted.
    inited: bool,
    /// The worker's ask, waiting on this tick's answer (`ask.rs`).
    ask: Option<crate::ask::Poll>,
    /// Skeletons already sent (`Rig::take_new`).
    skeletons_sent: usize,
    /// Model boxes already sent (`hit::Boxes::since`).
    boxes_sent: u64,
    gui_size: [u32; 2],
}

impl Core {
    /// Start, feed and hear the tools' VM workers. Once a tick, before
    /// `update`, so what they sent goes through it.
    pub fn pump_web_vms(&mut self) {
        crate::lua_define::WEB_STARTED.with(|s| {
            for (id, privileged, talk) in s.borrow_mut().drain(..) {
                // a restarted bundle's old worker goes (WorkerHandle's Drop)
                self.web_vms.retain(|v| v.id != id);
                self.web_vms.push(WebVm {
                    id,
                    privileged,
                    talk,
                    worker: None,
                    inited: false,
                    ask: None,
                    skeletons_sent: 0,
                    boxes_sent: 0,
                    gui_size: [0, 0],
                });
            }
        });
        let mut vms = std::mem::take(&mut self.web_vms);
        vms.retain_mut(|vm| self.pump_one(vm));
        // pumping can't start one, but keep any that did
        vms.append(&mut self.web_vms);
        self.web_vms = vms;
    }

    /// False when the bundle's VM is gone for good.
    fn pump_one(&mut self, vm: &mut WebVm) -> bool {
        if vm.worker.is_none() {
            let url = WORKER_URL.with(|u| u.borrow().clone());
            match WorkerHandle::spawn(&url) {
                Ok(w) => vm.worker = Some(w),
                Err(e) => {
                    web_sys::console::error_1(
                        &format!("[main] no worker for bundle {}: {:?}", vm.id, e).into(),
                    );
                    return false;
                }
            }
        }
        let Some(w) = vm.worker.as_ref() else {
            return false;
        };
        if !w.is_ready() {
            return true;
        }
        // Last tick's ask was answered by that tick's update.
        if let Some(answer) = vm.ask.as_mut().and_then(|poll| poll()) {
            vm.ask = None;
            w.answer(answer.as_deref());
        }
        if !vm.inited {
            let size = self.gui.size();
            w.post(&HostToVm::Init {
                bundle_id: vm.id,
                width: size[0],
                height: size[1],
                policy: self.policy.clone(),
                privileged: vm.privileged,
            });
            vm.gui_size = size;
            // What the cart's VM is given before its scripts (lib.rs).
            let skeletons = self.model_manager.rig.take_new(&mut vm.skeletons_sent);
            if !skeletons.is_empty() {
                w.post(&HostToVm::Skeletons(skeletons));
            }
            let textures: Vec<_> = self
                .tex_manager
                .dictionary
                .keys()
                .map(|name| {
                    let (tw, th, im) = self.tex_manager.get_img(name);
                    (name.clone(), tw, th, serde_bytes::ByteBuf::from(im.into_raw()))
                })
                .collect();
            w.post(&HostToVm::Textures(textures));
            vm.inited = true;
        }
        let boxes = self.model_manager.rig.boxes.since(&mut vm.boxes_sent);
        if !boxes.is_empty() {
            w.post(&HostToVm::Boxes(boxes));
        }
        let size = self.gui.size();
        if size != vm.gui_size && size[0] > 0 && size[1] > 0 {
            w.post(&HostToVm::Resize(size[0], size[1]));
            vm.gui_size = size;
        }
        // Nothing reaches a worker blocked on its ask: it would run after it,
        // a loop back to back with the next.
        if vm.ask.is_none() {
            loop {
                let talk = match vm.talk.try_recv() {
                    Ok(t) => t,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return false,
                };
                let msg = match talk {
                    LuaTalk::AsyncLoad(script) | LuaTalk::Load(script, _) => HostToVm::Load {
                        name: script.name,
                        content: script.content,
                    },
                    LuaTalk::Main => HostToVm::Main,
                    LuaTalk::Loop(bits) => {
                        HostToVm::loop_from(&bits, self.model_manager.rig.clock())
                    }
                    LuaTalk::Resize(w, h) => HostToVm::Resize(w, h),
                    LuaTalk::Drop(s) => HostToVm::Drop(s),
                    LuaTalk::Text(s) => HostToVm::Text(s),
                    LuaTalk::Call(k, v) => HostToVm::Call(k, v),
                    LuaTalk::Doze(now) => HostToVm::Doze(now),
                    LuaTalk::Close => HostToVm::Close,
                    // the worker ends with its handle
                    LuaTalk::Die(_) => return false,
                    // not on the web yet: the caller reads a closed reply
                    LuaTalk::Swap(..) | LuaTalk::Func(..) | LuaTalk::AsyncFunc(_) => continue,
                };
                w.post(&msg);
            }
        }
        for msg in w.drain() {
            if let Some(poll) = self.apply_vm_message(vm.id, msg) {
                vm.ask = Some(poll);
            }
        }
        true
    }
}
