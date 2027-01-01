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
    loop {
        use std::process::Stdio;
        let child = tokio::process::Command::new("/usr/bin/dns-sd")
            .args(["-R", "", "_ytmdesktop._tcp", "local", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut child) => match child.wait().await {
                Ok(status) => log::warn!("companion Bonjour registration stopped: {status}"),
                Err(error) => log::warn!("companion Bonjour registration: {error}"),
            },
            Err(error) => log::warn!("companion Bonjour registration: {error}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = port;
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
