use std::time::Duration;

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::Instant,
};

use super::{Context, PlayerState, transform_player_state};

pub(super) async fn run(ctx: &Context, port: u16) {
    tokio::join!(ipc(ctx), advertise(port));
}

async fn advertise(port: u16) {
    #[cfg(target_os = "macos")]
    match bonjour::Registration::new(port) {
        Ok(_registration) => std::future::pending().await,
        Err(code) => log::warn!("companion Bonjour registration: error {code}"),
    }
    #[cfg(not(target_os = "macos"))]
    let _ = port;
}

/// Registers in this process. A `dns-sd` helper would outlive Lyra, macOS drops this entry when Lyra ends.
#[cfg(target_os = "macos")]
mod bonjour {
    use std::{
        ffi::{c_char, c_void},
        ptr::{null, null_mut},
    };

    unsafe extern "C" {
        fn DNSServiceRegister(
            service: *mut *mut c_void,
            flags: u32,
            interface: u32,
            name: *const c_char,
            kind: *const c_char,
            domain: *const c_char,
            host: *const c_char,
            port: u16,
            txt_length: u16,
            txt: *const c_void,
            callback: *const c_void,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefDeallocate(service: *mut c_void);
    }

    pub(super) struct Registration(*mut c_void);

    // SAFETY: the handle has one owner and is only used again to free it.
    unsafe impl Send for Registration {}

    impl Registration {
        pub(super) fn new(port: u16) -> Result<Self, i32> {
            let mut service = null_mut();
            // SAFETY: the strings are static, and the API takes null for the name, host, TXT record and callback.
            let code = unsafe {
                DNSServiceRegister(
                    &mut service,
                    0,
                    0,
                    null(),
                    c"_ytmdesktop._tcp".as_ptr(),
                    c"local".as_ptr(),
                    null(),
                    port.to_be(),
                    0,
                    null(),
                    null(),
                    null_mut(),
                )
            };
            if code == 0 { Ok(Self(service)) } else { Err(code) }
        }
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: `new` returned this handle and it is freed once.
            unsafe { DNSServiceRefDeallocate(self.0) }
        }
    }
}

#[cfg(unix)]
async fn ipc(ctx: &Context) {
    use std::{
        os::unix::fs::{FileTypeExt, MetadataExt},
        path::PathBuf,
    };
    use tokio::net::{UnixListener, UnixStream};

    let path = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        .join("ytmdesktop-ipc");
    if let Ok(metadata) = std::fs::symlink_metadata(&path) {
        if !metadata.file_type().is_socket() {
            log::warn!("companion IPC path exists and is not a socket");
            return;
        }
        match UnixStream::connect(&path).await {
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                if !std::fs::symlink_metadata(&path).is_ok_and(|current| current.dev() == metadata.dev() && current.ino() == metadata.ino())
                {
                    return;
                }
                if let Err(error) = std::fs::remove_file(&path) {
                    log::warn!("companion IPC cleanup: {error}");
                    return;
                }
            }
            _ => {
                log::warn!("companion IPC socket is already in use");
                return;
            }
        }
    }
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            log::warn!("companion IPC bind: {error}");
            return;
        }
    };
    struct BoundPath(PathBuf, Option<(u64, u64)>);
    impl Drop for BoundPath {
        fn drop(&mut self) {
            let identity = std::fs::symlink_metadata(&self.0).ok().map(|meta| (meta.dev(), meta.ino()));
            if self.1.is_some()
                && identity == self.1
                && let Err(error) = std::fs::remove_file(&self.0)
            {
                log::warn!("companion IPC cleanup: {error}");
            }
        }
    }
    let identity = std::fs::symlink_metadata(&path).ok().map(|meta| (meta.dev(), meta.ino()));
    let _bound = BoundPath(path, identity);
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = clients.join_next(), if !clients.is_empty() => {},
            result = listener.accept(), if clients.len() < 64 => match result {
                Ok((socket, _)) => { clients.spawn(client(socket, ctx.player.subscribe())); }
                Err(error) => { log::warn!("companion IPC accept: {error}"); tokio::time::sleep(Duration::from_millis(100)).await; }
            }
        }
    }
}

#[cfg(windows)]
async fn ipc(ctx: &Context) {
    use tokio::net::windows::named_pipe::{PipeMode, ServerOptions};
    let mut first = true;
    let mut clients = tokio::task::JoinSet::new();
    loop {
        while let Some(result) = clients.try_join_next() {
            let _ = result;
        }
        let pipe = match ServerOptions::new()
            .pipe_mode(PipeMode::Byte)
            .reject_remote_clients(true)
            .first_pipe_instance(first)
            .create(r"\\.\pipe\ytmdesktop-ipc")
        {
            Ok(pipe) => pipe,
            Err(error) => {
                log::warn!("companion IPC bind: {error}");
                return;
            }
        };
        if let Err(error) = pipe.connect().await {
            log::warn!("companion IPC connect: {error}");
            continue;
        }
        first = false;
        if clients.len() < 64 {
            clients.spawn(client(pipe, ctx.player.subscribe()));
        }
    }
}

async fn client(socket: impl AsyncRead + AsyncWrite + Unpin, mut player: watch::Receiver<PlayerState>) {
    let (mut reader, mut writer) = tokio::io::split(socket);
    let mut version = false;
    let mut heartbeat = tokio::time::interval_at(Instant::now() + Duration::from_secs(30), Duration::from_secs(30));
    let mut alive = true;
    let mut buffer = Vec::with_capacity(256);
    loop {
        tokio::select! {
            _ = heartbeat.tick() => if !std::mem::replace(&mut alive, false) { break; },
            received = reader.read_buf(&mut buffer) => {
                if !matches!(received, Ok(n) if n > 0) { break; }
                while let Some(opcode) = i32_at(&buffer, 0) {
                    match opcode {
                        1 if !version => {
                            let Some(length) = i32_at(&buffer, 4) else { break };
                            if length != 2 { return; }
                            let Some(name) = buffer.get(8..10) else { break };
                            if name != b"v1" { return; }
                            buffer.drain(..10);
                            version = true;
                            let state = transform_player_state(&player.borrow_and_update());
                            if !write_state(&mut writer, state).await { return; }
                        }
                        3 => {
                            buffer.drain(..4);
                            alive = true;
                            if !matches!(tokio::time::timeout(Duration::from_secs(5), writer.write_all(&4i32.to_le_bytes())).await, Ok(Ok(()))) { return; }
                        }
                        _ => return,
                    }
                }
            }
            Ok(()) = player.changed(), if version => {
                let state = transform_player_state(&player.borrow_and_update());
                if !write_state(&mut writer, state).await { break; }
            }
        }
    }
}

fn i32_at(bytes: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

async fn write_state(writer: &mut (impl AsyncWrite + Unpin), state: serde_json::Value) -> bool {
    let bytes = state.to_string();
    let Ok(length) = i32::try_from(bytes.len()) else { return false };
    let mut packet = Vec::with_capacity(24 + bytes.len());
    packet.extend(2i32.to_le_bytes());
    packet.extend(12i32.to_le_bytes());
    packet.extend(length.to_le_bytes());
    packet.extend(b"state-update");
    packet.extend(bytes.as_bytes());
    matches!(tokio::time::timeout(Duration::from_secs(5), writer.write_all(&packet)).await, Ok(Ok(())))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[tokio::test]
    async fn bonjour_starts_no_helper_process() {
        let task = tokio::spawn(super::advertise(9));
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!task.is_finished(), "the registration ended");
        let helpers =
            std::process::Command::new("/usr/bin/pgrep").args(["-P", &std::process::id().to_string(), "dns-sd"]).output().unwrap();
        task.abort();
        assert!(helpers.stdout.is_empty(), "a helper process can outlive Lyra");
    }
}
