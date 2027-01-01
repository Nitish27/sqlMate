//! The private way between the helper and the app: a Unix socket in a folder only this user can
//! open, or on Windows a named pipe only this user can open. Each side also checks that the
//! process at the other end runs as the same user.
use crate::paths::Paths;
use std::io;
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

/// One helper's connection, either way.
pub type Stream = Box<dyn Duplex>;

pub enum Bound {
    Listening(Listener),
    /// Another SqlMate already answers there; this one serves no agents.
    TakenByAnother,
}

pub struct Listener {
    inner: platform::Listener,
}

pub async fn bind(paths: &Paths) -> io::Result<Bound> {
    Ok(match platform::bind(paths).await? {
        Some(inner) => Bound::Listening(Listener { inner }),
        None => Bound::TakenByAnother,
    })
}

impl Listener {
    /// The next helper run by this user. Connections from other users are dropped.
    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.inner.accept().await
    }
}

/// The helper's side.
pub async fn connect(paths: &Paths) -> io::Result<Stream> {
    platform::connect(paths).await
}

fn not_sqlmate() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Not SqlMate: the agents socket belongs to another user")
}

#[cfg(unix)]
mod platform {
    use super::{not_sqlmate, Stream};
    use crate::paths::Paths;
    use std::fs;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
    }

    fn own_uid() -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    pub async fn bind(paths: &Paths) -> io::Result<Option<Listener>> {
        let folder = paths.socket_dir();
        fs::create_dir_all(&folder)?;
        if fs::metadata(&folder)?.uid() != own_uid() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The agents folder belongs to another user"));
        }
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
        let path = paths.socket_path()?;
        if fs::symlink_metadata(&path).is_ok() {
            if UnixStream::connect(&path).await.is_ok() {
                return Ok(None);
            }
            // Nothing answers: left behind by a crash.
            fs::remove_file(&path)?;
        }
        let inner = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Some(Listener { inner, path }))
    }

    impl Listener {
        pub async fn accept(&mut self) -> io::Result<Stream> {
            loop {
                let (stream, _) = self.inner.accept().await?;
                if stream.peer_cred().is_ok_and(|peer| peer.uid() == own_uid()) {
                    return Ok(Box::new(stream));
                }
            }
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            fs::remove_file(&self.path).ok();
        }
    }

    pub async fn connect(paths: &Paths) -> io::Result<Stream> {
        let path = paths.socket_path()?;
        if fs::symlink_metadata(&path)?.uid() != own_uid() {
            return Err(not_sqlmate());
        }
        let stream = UnixStream::connect(&path).await?;
        if !stream.peer_cred().is_ok_and(|peer| peer.uid() == own_uid()) {
            return Err(not_sqlmate());
        }
        Ok(Box::new(stream))
    }
}

#[cfg(windows)]
mod platform {
    use super::{not_sqlmate, Stream};
    use crate::paths::Paths;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, PipeMode, ServerOptions};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetLengthSid, GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

    /// Closes a handle when dropped.
    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful Open* call and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Memory Windows allocated with LocalAlloc, freed when dropped.
    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer came from a Windows call that documents LocalFree.
            unsafe { LocalFree(self.0) };
        }
    }
    // The descriptor is never written after it is made.
    unsafe impl Send for Local {}
    unsafe impl Sync for Local {}

    pub struct Listener {
        name: String,
        next: NamedPipeServer,
        descriptor: Local,
    }

    /// The user the process runs as, as the bytes of its SID.
    fn process_user(process: HANDLE) -> io::Result<Vec<u8>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is a valid process handle; `token` receives a new handle.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Handle(token);
        let mut length = 0u32;
        // SAFETY: asking for the size only.
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut length) };
        // u64 keeps the buffer aligned for the pointer inside TOKEN_USER.
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        // SAFETY: the buffer holds `length` bytes.
        if unsafe { GetTokenInformation(token.0, TokenUser, buffer.as_mut_ptr().cast(), length, &mut length) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call filled the buffer with a TOKEN_USER whose SID points inside it.
        let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        // SAFETY: `sid` is a valid SID inside the buffer, which is still alive.
        let bytes = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize) };
        Ok(bytes.to_vec())
    }

    fn own_user() -> io::Result<Vec<u8>> {
        // SAFETY: the pseudo handle of the current process needs no closing.
        process_user(unsafe { GetCurrentProcess() })
    }

    /// SIDs compare equal exactly when their bytes do.
    fn runs_as_this_user(pid: u32) -> bool {
        // SAFETY: OpenProcess returns null on failure, checked below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return false;
        }
        let process = Handle(process);
        matches!((process_user(process.0), own_user()), (Ok(theirs), Ok(ours)) if theirs == ours)
    }

    /// `D:P(A;;GA;;;<SID>)`: full access for this user, nobody else, nothing inherited.
    fn this_user_only() -> io::Result<Local> {
        let user = own_user()?;
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `user` holds a valid SID; `text` receives a LocalAlloc'd string.
        if unsafe { ConvertSidToStringSidW(user.as_ptr() as *mut c_void, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let text = Local(text.cast());
        // SAFETY: the string ends with a zero.
        let sid = unsafe {
            let start = text.0.cast::<u16>();
            let length = (0..).take_while(|&i| *start.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(start, length))
        };
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})").encode_utf16().chain(Some(0)).collect();
        let mut descriptor: *mut c_void = std::ptr::null_mut();
        // SAFETY: `sddl` ends with a zero; `descriptor` receives a LocalAlloc'd descriptor.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Local(descriptor))
    }

    fn create(name: &str, descriptor: &Local, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        // SAFETY: the attributes and the descriptor they point to outlive the call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .pipe_mode(PipeMode::Byte)
                .create_with_security_attributes_raw(name, (&mut attributes as *mut SECURITY_ATTRIBUTES).cast())
        }
    }

    pub async fn bind(paths: &Paths) -> io::Result<Option<Listener>> {
        let name = paths.pipe_name();
        let descriptor = this_user_only()?;
        match create(&name, &descriptor, true) {
            Ok(next) => Ok(Some(Listener { name, next, descriptor })),
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => Ok(None),
            Err(error) => Err(error),
        }
    }

    impl Listener {
        pub async fn accept(&mut self) -> io::Result<Stream> {
            loop {
                self.next.connect().await?;
                // The next instance exists before this one is handed out, so helpers never find
                // the pipe busy.
                let fresh = create(&self.name, &self.descriptor, false)?;
                let connected = std::mem::replace(&mut self.next, fresh);
                let mut pid = 0u32;
                // SAFETY: the pipe handle is valid while `connected` lives.
                let known = unsafe { GetNamedPipeClientProcessId(connected.as_raw_handle() as HANDLE, &mut pid) } != 0;
                if known && runs_as_this_user(pid) {
                    return Ok(Box::new(connected));
                }
            }
        }
    }

    pub async fn connect(paths: &Paths) -> io::Result<Stream> {
        let name = paths.pipe_name();
        let mut tries = 0;
        let client = loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => break client,
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 20 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        };
        let mut pid = 0u32;
        // SAFETY: the pipe handle is valid while `client` lives.
        let known = unsafe { GetNamedPipeServerProcessId(client.as_raw_handle() as HANDLE, &mut pid) } != 0;
        if !known || !runs_as_this_user(pid) {
            return Err(not_sqlmate());
        }
        Ok(Box::new(client))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn short_temp_dir() -> tempfile::TempDir {
        // Socket paths are limited to about 100 bytes, and macOS temp folders are long.
        #[cfg(unix)]
        return tempfile::Builder::new().prefix("sqlm").tempdir_in("/tmp").unwrap();
        #[cfg(windows)]
        return tempfile::tempdir().unwrap();
    }

    async fn listening(paths: &Paths) -> Listener {
        match bind(paths).await.unwrap() {
            Bound::Listening(listener) => listener,
            Bound::TakenByAnother => panic!("taken"),
        }
    }

    #[tokio::test]
    async fn bytes_travel_both_ways() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        let mut listener = listening(&paths).await;
        let server = tokio::spawn(async move {
            let mut stream = listener.accept().await.unwrap();
            let mut buffer = [0u8; 5];
            stream.read_exact(&mut buffer).await.unwrap();
            stream.write_all(b"world").await.unwrap();
            buffer
        });
        let mut client = connect(&paths).await.unwrap();
        client.write_all(b"hello").await.unwrap();
        let mut answer = [0u8; 5];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"world");
        assert_eq!(&server.await.unwrap(), b"hello");
    }

    #[tokio::test]
    async fn a_second_app_finds_the_place_taken() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        let _first = listening(&paths).await;
        assert!(matches!(bind(&paths).await.unwrap(), Bound::TakenByAnother));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_socket_left_by_a_crash_is_replaced() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        std::fs::create_dir_all(paths.socket_dir()).unwrap();
        // std does not remove the file when the listener is dropped, as after a crash.
        drop(std::os::unix::net::UnixListener::bind(paths.socket_path().unwrap()).unwrap());
        assert!(paths.socket_path().unwrap().exists());
        let mut listener = listening(&paths).await;
        let server = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
        // Kept open: a peer that is already gone cannot be identified, so it would be turned away.
        let _client = connect(&paths).await.unwrap();
        server.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_this_user_can_open_the_folder_and_the_socket() {
        use std::os::unix::fs::PermissionsExt;
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        std::fs::create_dir_all(paths.socket_dir()).unwrap();
        std::fs::set_permissions(paths.socket_dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let _listener = listening(&paths).await;
        let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&paths.socket_dir()), 0o700);
        assert_eq!(mode(&paths.socket_path().unwrap()), 0o600);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_that_is_not_a_socket_is_refused() {
        let dir = short_temp_dir();
        let paths = Paths::at(dir.path());
        std::fs::create_dir_all(paths.socket_dir()).unwrap();
        std::fs::write(paths.socket_path().unwrap(), b"not a socket").unwrap();
        assert!(connect(&paths).await.is_err());
    }

    #[tokio::test]
    async fn nothing_listening_is_an_error() {
        let dir = short_temp_dir();
        assert!(connect(&Paths::at(dir.path())).await.is_err());
    }
}
