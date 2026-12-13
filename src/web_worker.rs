//! Main-thread handle to the VM web worker (WASM.md §4d).
//!
//! The engine (main thread) spawns the worker, posts `HostToVm` messages
//! (Init/Load/Loop/…), and collects the `VmToHost` messages the worker posts
//! back (Spawn/SetImg/Cam/LoopComplete/…) into an inbox the render loop drains.
#![cfg(all(feature = "headed", target_arch = "wasm32"))]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::worker_protocol::{HostToVm, VmToHost};

/// The ask buffer's size: an answer is a file, a mesh or a list of entities.
const ASK_BUF_BYTES: u32 = 16 << 20;

pub struct WorkerHandle {
    worker: web_sys::Worker,
    /// True once the worker posted `{kind:"worker-ready"}` (its wasm is up).
    ready: Rc<RefCell<bool>>,
    /// VmToHost messages received from the worker, drained by the render loop.
    inbox: Rc<RefCell<VecDeque<VmToHost>>>,
    /// Where main writes the answer to the worker's ask (`ask.rs`): a header
    /// of two i32s (answered, length; -1 for none) and then the bytes. Only on
    /// a cross-origin isolated page, which is the only kind that can share
    /// memory with a worker.
    ask_buf: Option<js_sys::SharedArrayBuffer>,
    // Kept alive for the worker's lifetime; dropping it detaches the handler.
    _onmessage: Closure<dyn FnMut(web_sys::MessageEvent)>,
}

/// A worker whose handle is gone has nothing left to say to anyone.
impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.worker.terminate();
    }
}

impl WorkerHandle {
    /// Spawn the module worker at `url` (e.g. "/worker.js").
    pub fn spawn(url: &str) -> Result<Self, JsValue> {
        let opts = web_sys::WorkerOptions::new();
        opts.set_type(web_sys::WorkerType::Module);
        let worker = web_sys::Worker::new_with_options(url, &opts)?;

        let ready = Rc::new(RefCell::new(false));
        let inbox = Rc::new(RefCell::new(VecDeque::new()));

        let ready_cb = ready.clone();
        let inbox_cb = inbox.clone();
        let onmessage = Closure::wrap(Box::new(move |e: web_sys::MessageEvent| {
            let data = e.data();
            let kind = js_sys::Reflect::get(&data, &JsValue::from_str("kind"))
                .ok()
                .and_then(|k| k.as_string());
            match kind.as_deref() {
                Some("worker-ready") => *ready_cb.borrow_mut() = true,
                Some("vm-batch") => {
                    let mut inbox = inbox_cb.borrow_mut();
                    // Structured messages: one serde array for the whole frame.
                    if let Ok(msgs) = js_sys::Reflect::get(&data, &JsValue::from_str("msgs")) {
                        match serde_wasm_bindgen::from_value::<Vec<VmToHost>>(msgs) {
                            Ok(vs) => inbox.extend(vs),
                            Err(e) => web_sys::console::error_1(
                                &format!("[main] undecodable VmToHost batch: {:?}", e).into(),
                            ),
                        }
                    }
                    // Sound commands the worker couldn't send down its private lane
                    // to the worklet (it has none yet, or the worklet never
                    // started and the main-thread scheduler is playing instead).
                    // MessagePack, the same format the lane carries — decoded back
                    // into commands and fed through the normal path from here.
                    #[cfg(feature = "audio")]
                    if let Ok(sounds) = js_sys::Reflect::get(&data, &JsValue::from_str("sounds")) {
                        if let Ok(arr) = sounds.dyn_into::<js_sys::Array>() {
                            for blob in arr.iter() {
                                if let Ok(bytes) = blob.dyn_into::<js_sys::Uint8Array>() {
                                    if let Some(cmd) = crate::sound::decode_command(&bytes.to_vec())
                                    {
                                        inbox.push_back(VmToHost::Sound(cmd));
                                    }
                                }
                            }
                        }
                    }
                    // Per-frame entity transforms: a transferred Uint8Array we
                    // unpack back into an EntUpdate (copied once into wasm; no
                    // per-entity JS objects crossed the boundary).
                    if let Ok(ents) = js_sys::Reflect::get(&data, &JsValue::from_str("ents")) {
                        if let Ok(arr) = ents.dyn_into::<js_sys::Uint8Array>() {
                            let xforms = crate::worker_protocol::unpack_ent_xforms(&arr.to_vec());
                            if !xforms.is_empty() {
                                inbox.push_back(VmToHost::EntUpdate(xforms));
                            }
                        }
                    }
                }
                _ => {}
            }
        }) as Box<dyn FnMut(web_sys::MessageEvent)>);

        worker.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));

        // Only the ultra tier shares memory: the drop-in build must run from a
        // CDN on a page that sends no isolation headers, so its asks read nil.
        #[cfg(feature = "wasm-ultra")]
        let ask_buf = js_sys::Reflect::get(&js_sys::global(), &"crossOriginIsolated".into())
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            .then(|| js_sys::SharedArrayBuffer::new(ASK_BUF_BYTES));
        #[cfg(not(feature = "wasm-ultra"))]
        let ask_buf: Option<js_sys::SharedArrayBuffer> = None;
        if let Some(buf) = &ask_buf {
            let msg = js_sys::Object::new();
            let _ = js_sys::Reflect::set(&msg, &"kind".into(), &"ask-buffer".into());
            let _ = js_sys::Reflect::set(&msg, &"buf".into(), buf);
            let _ = worker.post_message(&msg);
        }

        Ok(Self {
            worker,
            ready,
            inbox,
            ask_buf,
            _onmessage: onmessage,
        })
    }

    /// Answer the worker's ask: it's blocked in `Atomics.wait` until this.
    /// An answer too big for the buffer reads as none.
    pub fn answer(&self, bytes: Option<&[u8]>) {
        let Some(buf) = &self.ask_buf else { return };
        let head = js_sys::Int32Array::new_with_byte_offset_and_length(buf, 0, 2);
        let len = match bytes {
            Some(b) if b.len() as u32 <= ASK_BUF_BYTES - 8 => {
                js_sys::Uint8Array::new_with_byte_offset_and_length(buf, 8, b.len() as u32)
                    .copy_from(b);
                b.len() as i32
            }
            Some(b) => {
                web_sys::console::error_1(
                    &format!("[main] an answer of {} bytes doesn't fit the ask buffer", b.len())
                        .into(),
                );
                -1
            }
            None => -1,
        };
        let _ = js_sys::Atomics::store(&head, 1, len);
        let _ = js_sys::Atomics::store(&head, 0, 1);
        let _ = js_sys::Atomics::notify(&head, 0);
    }

    pub fn is_ready(&self) -> bool {
        *self.ready.borrow()
    }

    /// Post a message to the worker. Serialization failures are logged, not fatal.
    pub fn post(&self, msg: &HostToVm) {
        match serde_wasm_bindgen::to_value(msg) {
            Ok(js) => {
                let _ = self.worker.post_message(&js);
            }
            Err(e) => {
                web_sys::console::error_1(&format!("[main] cannot encode HostToVm: {:?}", e).into())
            }
        }
    }

    /// Give the worker the AudioWorklet command lane, so its sound commands go
    /// straight to the audio thread instead of through here.
    ///
    /// The port is **transferred** — it has to be; a `MessagePort` cannot be cloned,
    /// and after this the main thread no longer holds it (which is the point).
    #[cfg(feature = "audio")]
    pub fn give_sound_port(&self, port: web_sys::MessagePort) {
        let msg = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&msg, &JsValue::from_str("kind"), &"sound-port".into());
        let _ = js_sys::Reflect::set(&msg, &JsValue::from_str("port"), &port);
        let transfer = js_sys::Array::new();
        transfer.push(&port);
        if let Err(e) = self.worker.post_message_with_transfer(&msg, &transfer) {
            web_sys::console::error_1(
                &format!("[main] could not transfer the sound lane: {:?}", e).into(),
            );
        }
    }

    /// Tell the worker no lane is coming, so it stops holding sound commands back
    /// and sends them here for the main-thread scheduler to play. Without this a
    /// browser with no AudioWorklet would buffer commands forever and stay silent.
    #[cfg(feature = "audio")]
    pub fn tell_no_sound_lane(&self) {
        let msg = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&msg, &JsValue::from_str("kind"), &"sound-no-lane".into());
        let _ = self.worker.post_message(&msg);
    }

    /// Take everything the worker has posted since the last drain.
    pub fn drain(&self) -> Vec<VmToHost> {
        self.inbox.borrow_mut().drain(..).collect()
    }
}
