//! Async listener and connector. Both ends check the peer, so only processes
//! of the user who owns the host can reach it, and a client never talks to a
//! host run by someone else. A handed-over connection (`Endpoint::Handoff`)
//! is the exception: whoever handed it over vouched for both ends.

use std::io;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Frame, FrameDecoder, FrameError};

pub type Reader = Pin<Box<dyn AsyncRead + Send>>;
pub type Writer = Pin<Box<dyn AsyncWrite + Send>>;

/// One authenticated connection, split for a reader task and a writer task.
pub struct Connection {
    pub reader: Reader,
    pub writer: Writer,
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Frame(#[from] FrameError),
}

/// Reads whole frames off a byte stream.
pub struct FrameReader {
    reader: Reader,
    decoder: FrameDecoder,
    buffer: Box<[u8]>,
}

impl FrameReader {
    pub fn new(reader: Reader, max_len: usize) -> Self {
        Self {
            reader,
            decoder: FrameDecoder::new(max_len),
            buffer: vec![0; 64 * 1024].into_boxed_slice(),
        }
    }

    /// The next frame, or `None` once the peer closed cleanly between frames.
    pub async fn next(&mut self) -> Result<Option<Frame>, TransportError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(Some(frame));
            }
            let read = self.reader.read(&mut self.buffer).await?;
            if read == 0 {
                return if self.decoder.is_empty() {
                    Ok(None)
                } else {
                    Err(io::Error::from(io::ErrorKind::UnexpectedEof).into())
                };
            }
            self.decoder.push(&self.buffer[..read]);
            zeroize::Zeroize::zeroize(&mut self.buffer[..read]);
        }
    }
}

pub async fn write_frame(
    writer: &mut Writer,
    frame: &Frame,
    max_len: usize,
) -> Result<(), TransportError> {
    writer.write_all(&frame.encode(max_len)?).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(unix)]
pub use unix::{HandoffConnector, Listener, adopt, connect, set_handoff_connector};
#[cfg(windows)]
pub use windows::{Listener, connect};

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use tokio::net::{UnixListener, UnixStream};

    use super::Connection;
    use crate::endpoint::Endpoint;

    /// Makes a fresh connected socket for [`Endpoint::Handoff`], such as one
    /// end of a socket pair another app's service made. Runs on a blocking
    /// thread, once per connect.
    pub type HandoffConnector = Box<dyn Fn() -> io::Result<OwnedFd> + Send + Sync>;

    static HANDOFF: OnceLock<HandoffConnector> = OnceLock::new();

    /// Set once per process; false when one was already set, which stays.
    pub fn set_handoff_connector(connector: HandoffConnector) -> bool {
        HANDOFF.set(connector).is_ok()
    }

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
    }

    fn socket_path(endpoint: &Endpoint) -> io::Result<&PathBuf> {
        match endpoint {
            Endpoint::Socket(path) => Ok(path),
            Endpoint::Pipe(_) | Endpoint::Handoff => {
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
        }
    }

    fn same_user(stream: &UnixStream) -> io::Result<bool> {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let euid = unsafe { libc::geteuid() };
        Ok(stream.peer_cred()?.uid() == euid)
    }

    fn split(stream: UnixStream) -> Connection {
        let (reader, writer) = stream.into_split();
        Connection {
            reader: Box::pin(reader),
            writer: Box::pin(writer),
        }
    }

    impl Listener {
        /// Bind the endpoint. The caller must hold the profile owner lock, which
        /// makes removing a leftover socket from a dead host safe.
        pub async fn bind(endpoint: &Endpoint) -> io::Result<Self> {
            endpoint.usable()?;
            let path = socket_path(endpoint)?.clone();
            if let Some(dir) = crate::endpoint::private_socket_dir(&path) {
                private_dir(dir)?;
            }
            if UnixStream::connect(&path).await.is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "a host is already listening on this profile",
                ));
            }
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let inner = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self { inner, path })
        }

        /// The next connection. A peer running as another user is refused
        /// with `PermissionDenied`; callers log it and keep accepting.
        pub async fn accept(&mut self) -> io::Result<Connection> {
            let (stream, _) = self.inner.accept().await?;
            if !same_user(&stream)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refused a connection from another user",
                ));
            }
            Ok(split(stream))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// The temporary folder is shared; a fallback socket goes in a folder
    /// only this user owns and can enter, or not at all.
    pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let metadata = std::fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let euid = unsafe { libc::geteuid() };
        if !metadata.is_dir() || metadata.uid() != euid || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the host's socket folder is not this user's alone",
            ));
        }
        Ok(())
    }

    /// A connected socket whose peer was vouched for elsewhere, unchecked.
    /// Needs a Tokio runtime.
    pub fn adopt(stream: std::os::unix::net::UnixStream) -> io::Result<Connection> {
        stream.set_nonblocking(true)?;
        Ok(split(UnixStream::from_std(stream)?))
    }

    async fn handoff() -> io::Result<Connection> {
        let fd = tokio::task::spawn_blocking(|| match HANDOFF.get() {
            Some(connector) => connector(),
            None => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "no handoff connector is set",
            )),
        })
        .await
        .map_err(|_| io::Error::other("the handoff connector panicked"))??;
        adopt(std::os::unix::net::UnixStream::from(fd))
    }

    pub async fn connect(endpoint: &Endpoint) -> io::Result<Connection> {
        if matches!(endpoint, Endpoint::Handoff) {
            return handoff().await;
        }
        let stream = UnixStream::connect(socket_path(endpoint)?).await?;
        if !same_user(&stream)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the host belongs to another user",
            ));
        }
        Ok(split(stream))
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::ptr;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{EqualSid, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    use super::Connection;
    use crate::endpoint::Endpoint;
    use crate::windows_user::{current_user, current_user_sid, process_user, sid_of};

    fn pipe_name(endpoint: &Endpoint) -> io::Result<&str> {
        match endpoint {
            Endpoint::Pipe(name) => Ok(name),
            Endpoint::Socket(_) => Err(io::Error::from(io::ErrorKind::Unsupported)),
        }
    }

    /// A stopped host's pipe name lives on until each of its clients closes
    /// its end; meanwhile a first instance is refused as access denied.
    const NAME_RELEASE: Duration = Duration::from_secs(5);

    /// A live host has a free instance again within moments of each accept.
    const PIPE_BUSY_WAIT: Duration = Duration::from_secs(5);

    /// Owner-only DACL: full access for the current user, nobody else.
    struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

    // Immutable after creation and only read by the OS.
    unsafe impl Send for SecurityDescriptor {}

    impl SecurityDescriptor {
        fn owner_only() -> io::Result<Self> {
            let sid = current_user_sid()?;
            let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})")
                .encode_utf16()
                .chain([0])
                .collect();
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated; the descriptor is an out-param.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }
    }

    impl Drop for SecurityDescriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(self.0.cast()) };
        }
    }

    pub struct Listener {
        name: String,
        descriptor: SecurityDescriptor,
        next: NamedPipeServer,
    }

    impl Listener {
        fn create(
            name: &str,
            descriptor: &SecurityDescriptor,
            first: bool,
        ) -> io::Result<NamedPipeServer> {
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            };
            // SAFETY: `attributes` and its descriptor outlive the call.
            unsafe {
                ServerOptions::new()
                    .first_pipe_instance(first)
                    .reject_remote_clients(true)
                    .create_with_security_attributes_raw(
                        name,
                        (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                    )
            }
        }

        /// `first_pipe_instance` makes the bind fail if anyone, including a
        /// squatter, still owns the name once [`NAME_RELEASE`] has passed.
        pub async fn bind(endpoint: &Endpoint) -> io::Result<Self> {
            let name = pipe_name(endpoint)?.to_owned();
            let descriptor = SecurityDescriptor::owner_only()?;
            let deadline = tokio::time::Instant::now() + NAME_RELEASE;
            let next = loop {
                match Self::create(&name, &descriptor, true) {
                    Ok(next) => break next,
                    Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                        if tokio::time::Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::AddrInUse,
                                "another process holds the host's pipe",
                            ));
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(error) => return Err(error),
                }
            };
            Ok(Self {
                name,
                descriptor,
                next,
            })
        }

        pub async fn accept(&mut self) -> io::Result<Connection> {
            if let Err(error) = self.next.connect().await {
                // A failed instance fails every later connect; the fresh one
                // exists before the old closes, so the name is never free.
                self.next = Self::create(&self.name, &self.descriptor, false)?;
                return Err(error);
            }
            let replacement = Self::create(&self.name, &self.descriptor, false)?;
            let connected = std::mem::replace(&mut self.next, replacement);
            let (reader, writer) = tokio::io::split(connected);
            Ok(Connection {
                reader: Box::pin(reader),
                writer: Box::pin(writer),
            })
        }
    }

    /// The pipe's server process must run as this user, or a squatter could
    /// pose as the host.
    fn verify_server(client: &NamedPipeClient) -> io::Result<()> {
        let mut pid = 0u32;
        // SAFETY: the client handle is a connected pipe; `pid` is an out-param.
        if unsafe { GetNamedPipeServerProcessId(client.as_raw_handle() as HANDLE, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: plain query access; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let server = process_user(process);
        // SAFETY: opened above and closed exactly once.
        unsafe { CloseHandle(process) };
        let (server, ours) = (server?, current_user()?);
        // SAFETY: both pointers point into live TOKEN_USER buffers.
        if unsafe { EqualSid(sid_of(&server), sid_of(&ours)) } == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the host belongs to another user",
            ));
        }
        Ok(())
    }

    pub async fn connect(endpoint: &Endpoint) -> io::Result<Connection> {
        let name = pipe_name(endpoint)?;
        let deadline = tokio::time::Instant::now() + PIPE_BUSY_WAIT;
        let client = loop {
            match ClientOptions::new().open(name) {
                Ok(client) => break client,
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the host's pipe stayed busy",
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        };
        verify_server(&client)?;
        let (reader, writer) = tokio::io::split(client);
        Ok(Connection {
            reader: Box::pin(reader),
            writer: Box::pin(writer),
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{ClientMessage, Endpoint, MAX_FRAME_LEN, PROTOCOL};

    #[tokio::test]
    async fn frames_cross_a_same_user_socket_and_a_second_bind_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_data_root(root.path());
        let mut listener = Listener::bind(&endpoint).await.unwrap();

        let client = tokio::spawn({
            let endpoint = endpoint.clone();
            async move {
                let mut connection = connect(&endpoint).await.unwrap();
                let hello = ClientMessage::Hello {
                    protocol: PROTOCOL,
                    app_version: "test".into(),
                    client: crate::ClientKind::Cli,
                    api: None,
                    capabilities: vec![],
                    token: None,
                };
                write_frame(
                    &mut connection.writer,
                    &Frame::message(&hello).unwrap(),
                    MAX_FRAME_LEN,
                )
                .await
                .unwrap();
                connection
            }
        });

        let server = listener.accept().await.unwrap();
        let mut reader = FrameReader::new(server.reader, MAX_FRAME_LEN);
        let frame = reader.next().await.unwrap().unwrap();
        assert!(matches!(
            frame.parse::<ClientMessage>().unwrap(),
            ClientMessage::Hello { .. }
        ));
        drop(client.await.unwrap());
        assert!(reader.next().await.unwrap().is_none());

        let error = Listener::bind(&endpoint).await.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        drop(listener);
        let Endpoint::Socket(path) = &endpoint else {
            unreachable!()
        };
        assert!(!path.exists());
    }

    #[test]
    fn a_fallback_socket_folder_is_this_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let made = root.path().join("made");
        unix::private_dir(&made).unwrap();
        let mode = std::fs::metadata(&made).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        unix::private_dir(&made).unwrap();

        let open = root.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        let refused = unix::private_dir(&open).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);

        let link = root.path().join("link");
        std::os::unix::fs::symlink(&made, &link).unwrap();
        assert!(unix::private_dir(&link).is_err());
    }

    /// The connector runs for every connect, and frames cross the socket it
    /// returns without a peer check.
    #[tokio::test]
    async fn a_handoff_connects_through_its_connector_each_time() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static PEERS: Mutex<Vec<std::os::unix::net::UnixStream>> = Mutex::new(Vec::new());
        assert!(set_handoff_connector(Box::new(|| {
            CALLS.fetch_add(1, Ordering::SeqCst);
            let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
            PEERS.lock().unwrap().push(theirs);
            Ok(ours.into())
        })));
        assert!(!set_handoff_connector(Box::new(|| Err(io::Error::other(
            "a second connector"
        )))));
        assert!(Listener::bind(&Endpoint::Handoff).await.is_err());

        for round in 1..=2 {
            let mut connection = connect(&Endpoint::Handoff).await.unwrap();
            assert_eq!(CALLS.load(Ordering::SeqCst), round);
            let shutdown = ClientMessage::Shutdown {
                reason: format!("round {round}"),
            };
            write_frame(
                &mut connection.writer,
                &Frame::message(&shutdown).unwrap(),
                MAX_FRAME_LEN,
            )
            .await
            .unwrap();
            let peer = PEERS.lock().unwrap().pop().unwrap();
            let peer = adopt(peer).unwrap();
            let mut reader = FrameReader::new(peer.reader, MAX_FRAME_LEN);
            let frame = reader.next().await.unwrap().unwrap();
            assert_eq!(frame.parse::<ClientMessage>().unwrap(), shutdown);
        }
    }

    const OTHER_USER_SOCKET: &str = "RATSPEAK_TEST_OTHER_USER_SOCKET";

    /// A peer running as another user is refused by both ends, even when
    /// file permissions let it reach the socket. Acting as another user needs
    /// root: `sudo -E cargo test -p ratspeak-ipc --features transport -- --ignored`.
    #[tokio::test]
    #[ignore = "needs root to act as another user"]
    async fn a_peer_running_as_another_user_is_refused_at_both_ends() {
        use std::os::unix::fs::PermissionsExt;

        if let Some(socket) = std::env::var_os(OTHER_USER_SOCKET) {
            // The child: become `nobody`, then try the root-owned host.
            // SAFETY: plain libc calls on a NUL-terminated name.
            let nobody = unsafe { libc::getpwnam(c"nobody".as_ptr()) };
            assert!(!nobody.is_null(), "no nobody user");
            // SAFETY: `nobody` was checked non-null; the group goes first.
            let (uid, gid) = unsafe { ((*nobody).pw_uid, (*nobody).pw_gid) };
            assert_eq!(unsafe { libc::setgid(gid) }, 0);
            assert_eq!(unsafe { libc::setuid(uid) }, 0);
            let refused = connect(&Endpoint::Socket(socket.into())).await.err();
            assert_eq!(
                refused.map(|error| error.kind()),
                Some(io::ErrorKind::PermissionDenied)
            );
            return;
        }
        assert_eq!(unsafe { libc::geteuid() }, 0, "run as root");
        let root = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_data_root(root.path());
        let mut listener = Listener::bind(&endpoint).await.unwrap();
        let Endpoint::Socket(socket) = &endpoint else {
            unreachable!()
        };
        // Open the files, so only the peer check stands between them.
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666)).unwrap();

        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transport::tests::a_peer_running_as_another_user_is_refused_at_both_ends",
                "--ignored",
            ])
            .env(OTHER_USER_SOCKET, socket)
            .spawn()
            .unwrap();
        let refused = listener.accept().await.err();
        assert_eq!(
            refused.map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        let status = tokio::task::spawn_blocking(move || {
            let mut child = child;
            child.wait()
        })
        .await
        .unwrap()
        .unwrap();
        assert!(status.success(), "the other user's client was not refused");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::time::Duration;

    use super::*;
    use crate::Endpoint;

    #[tokio::test]
    async fn a_restarted_host_binds_once_the_old_hosts_clients_let_go() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::for_data_root(root.path());
        let mut listener = Listener::bind(&endpoint).await.unwrap();
        let (client, server) = tokio::join!(connect(&endpoint), listener.accept());
        let (client, server) = (client.unwrap(), server.unwrap());
        drop(server);
        drop(listener);

        // Whether Windows still holds the name for the old client's end or not, the bind lands: at once, or
        // within its retry window once that end lets go.
        let rebound = tokio::spawn({
            let endpoint = endpoint.clone();
            async move { Listener::bind(&endpoint).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(client);
        let listener = rebound.await.unwrap().unwrap();

        let refused = Listener::bind(&endpoint).await.err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::AddrInUse);
        drop(listener);
    }
}
