// Copyright (c) Danil Klimov (lyoraeth)
// SPDX-License-Identifier: GPL-3.0-or-later

//! Pipe server: messages from modules and `polynya push` (the protocol is the `proto` crate).
//!
//! The core listens on the pipe in a separate thread. A client writes one JSON message and
//! exits; the core parses it, queues it and wakes the UI thread.

use std::{sync::Mutex, time::Duration};

use windows::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, HANDLE},
    Storage::FileSystem::ReadFile,
    System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe},
};

use crate::{icons::Icon, island::zone::Note};

pub use proto::INSTANCE_MUTEX;
use proto::{MAX_MSG, Msg};

/// Parsed message for the UI thread.
// Messages are queued and handled one at a time, so the largest variant costs nothing.
#[allow(clippy::large_enum_variant)]
pub enum Push {
    Notify(Note),
    Dismiss(String),
}

impl From<Msg> for Push {
    fn from(m: Msg) -> Self {
        match m {
            Msg::Chip { key, source, icon, title, body, meta, ttl_ms, animated, app, image, popup, swatches, mark, .. } => Push::Notify(Note {
                key,
                source,
                app,
                link: None,
                image,
                popup,
                icon: Icon::parse(&icon).unwrap_or(Icon::Info),
                title,
                body,
                meta,
                ttl: ttl_ms.map(Duration::from_millis),
                animated,
                swatches: swatches.iter().filter_map(|s| proto::parse_hex(s)).collect(),
                mark,
            }),
            Msg::Dismiss { key } => Push::Dismiss(key),
        }
    }
}

static QUEUE: Mutex<Vec<Push>> = Mutex::new(Vec::new());

/// Takes queued messages. The queue keeps them while the window is missing (being recreated).
pub fn drain() -> Vec<Push> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

/// Queues a message as if it came over the pipe: chips that module processes write to stdout,
/// and the core's own reports about modules.
pub fn inject(m: Msg) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(m.into());
    }
}

/// Starts listening; `notify` is called from the pipe thread after each message.
pub fn start(notify: fn()) {
    let _ = std::thread::Builder::new().name("ipc".into()).spawn(move || serve(notify));
}

fn serve(notify: fn()) {
    let pipe = match proto::create_pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            proto::error!("ipc", "create pipe: {e}");
            return;
        }
    };
    loop {
        let data = receive(*pipe);
        // SAFETY: the server owns this handle for the entire loop. Disconnect only the client.
        if let Err(e) = unsafe { DisconnectNamedPipe(*pipe) } {
            proto::error!("ipc", "disconnect pipe: {e}");
            return;
        }
        match serde_json::from_slice::<Msg>(&data) {
            Ok(m) => {
                if let Ok(mut q) = QUEUE.lock() {
                    q.push(m.into());
                }
                notify();
            }
            Err(e) if !data.is_empty() => proto::warn!("ipc", "bad message: {e}"),
            Err(_) => {}
        }
    }
}

/// Waits for a client and reads everything it writes until it closes the pipe.
fn receive(pipe: HANDLE) -> Vec<u8> {
    let mut data = Vec::new();
    // SAFETY: `pipe` is a valid pipe handle owned by the caller; `buf` and `n` outlive each
    // synchronous read.
    unsafe {
        // A client may connect between creating the pipe and waiting; that is a success too.
        if let Err(e) = ConnectNamedPipe(pipe, None)
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return data;
        }
        let mut buf = [0u8; 4096];
        loop {
            let mut n = 0u32;
            if ReadFile(pipe, Some(&mut buf), Some(&mut n), None).is_err() || n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n as usize]);
            if data.len() > MAX_MSG {
                return Vec::new();
            }
        }
    }
    data
}
