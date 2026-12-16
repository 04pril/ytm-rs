#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    #[cfg(any(windows, target_os = "macos"))]
    text: std::ffi::CString,
    #[cfg(any(windows, target_os = "macos"))]
    pub endpoint: String,
    #[cfg(any(windows, target_os = "macos"))]
    pub addresses: usize,
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WireGuard profile")
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(Clone, serde::Deserialize)]
pub(crate) struct Summary {
    pub endpoint: String,
    pub addresses: Vec<String>,
}

#[cfg(any(windows, target_os = "macos"))]
impl Profile {
    fn with_summary(text: std::ffi::CString, summary: Summary) -> Self {
        Self { text, endpoint: summary.endpoint, addresses: summary.addresses.len() }
    }

    pub fn bytes(&self) -> &[u8] {
        self.text.as_bytes()
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{Profile, Summary};
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::path::Path;

    unsafe extern "C" {
        fn YTMUWGInspect(text: *const c_char) -> *mut c_char;
        fn YTMUWGFree(text: *mut c_char);
        fn YTMUWGStart(text: *const c_char, user: *const c_char, pass: *const c_char, listener_fd: c_int, port: c_int) -> c_int;
        #[cfg(test)]
        fn YTMUWGStop();
    }

    impl Profile {
        pub fn read(path: &Path) -> anyhow::Result<Self> {
            let bytes = std::fs::read(path).map_err(|_| anyhow::anyhow!(crate::tr!("settings-wireguard-read-failed")))?;
            Self::parse(bytes).ok_or_else(|| anyhow::anyhow!(crate::tr!("settings-wireguard-invalid")))
        }

        pub fn parse(bytes: Vec<u8>) -> Option<Self> {
            std::str::from_utf8(&bytes).ok()?;
            let text = CString::new(bytes).ok()?;
            // SAFETY: the input remains valid for the call; Go owns the returned allocation.
            let summary = unsafe {
                let result = YTMUWGInspect(text.as_ptr());
                if result.is_null() {
                    return None;
                }
                let parsed = serde_json::from_slice::<Summary>(CStr::from_ptr(result).to_bytes());
                YTMUWGFree(result);
                parsed.ok()?
            };
            Some(Self::with_summary(text, summary))
        }

        pub fn start(&self) -> Option<url::Url> {
            use base64::Engine;
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).ok()?;
            let pass = CString::new(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret)).ok()?;
            // SAFETY: the Go bridge copies all strings and binds its own loopback listener.
            let port = unsafe { YTMUWGStart(self.text.as_ptr(), c"ytm-rs".as_ptr(), pass.as_ptr(), -1, 0) };
            (port > 0).then(|| url::Url::parse(&format!("socks5h://ytm-rs:{}@127.0.0.1:{port}", pass.to_str().unwrap())).unwrap())
        }
    }

    #[cfg(test)]
    pub fn stop() {
        // SAFETY: the bridge serializes calls to its process-wide engine.
        unsafe { YTMUWGStop() }
    }
}

#[cfg(windows)]
mod windows {
    use super::{Profile, Summary};
    use base64::Engine;
    use std::ffi::CString;
    use std::num::NonZeroU16;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::process::{Child, ChildStdin, Command};
    use tokio::sync::{oneshot, watch};

    const USER: &str = "ytm-rs";
    const RETRY: Duration = Duration::from_secs(2);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Status {
        Starting,
        Ready,
        Unavailable,
        MissingProfile,
        InvalidProfile,
        CredentialStore,
    }

    impl Status {
        pub fn error(self) -> Option<&'static str> {
            Some(match self {
                Self::Starting | Self::Ready => return None,
                Self::Unavailable => crate::tr!("settings-wireguard-unavailable"),
                Self::MissingProfile => crate::tr!("settings-wireguard-missing-profile"),
                Self::InvalidProfile => crate::tr!("settings-wireguard-invalid-saved"),
                Self::CredentialStore => crate::tr!("settings-wireguard-store-unavailable"),
            })
        }
    }

    pub(crate) struct Tunnel {
        pub url: url::Url,
        state: watch::Receiver<State>,
        shutdown: Option<oneshot::Sender<()>>,
        #[cfg(test)]
        thread: Option<std::thread::JoinHandle<()>>,
    }

    #[derive(Clone)]
    struct Upstream {
        port: NonZeroU16,
        tls: tokio_native_tls::TlsConnector,
        #[cfg(test)]
        pid: u32,
    }

    #[derive(Clone)]
    struct State {
        status: Status,
        summary: Option<Summary>,
        upstream: Option<Upstream>,
    }

    struct Helper {
        child: Child,
        _parent_pipe: ChildStdin,
    }

    #[derive(serde::Deserialize)]
    struct Reply {
        ok: bool,
        summary: Option<Summary>,
        port: Option<NonZeroU16>,
        certificate: Option<String>,
        #[serde(default)]
        invalid: bool,
    }

    #[cfg(test)]
    fn helper_path() -> Option<PathBuf> {
        Some(PathBuf::from(env!("YTM_BUILD_WIREGUARD_HELPER")))
    }

    #[cfg(not(test))]
    fn helper_path() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.join("ytm-rs-wireguard.exe"))
    }

    async fn exchange(path: &Path, request: serde_json::Value) -> Option<(Helper, Reply)> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new(path)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn().ok()?;
        let mut input = child.stdin.take()?;
        let output = child.stdout.take()?;
        // The engine allows up to ten seconds for the peer's bootstrap DNS lookup.
        let reply = tokio::time::timeout(Duration::from_secs(15), async {
            let mut json = serde_json::to_vec(&request).ok()?;
            json.push(b'\n');
            input.write_all(&json).await.ok()?;
            let mut line = Vec::new();
            BufReader::new(output).read_until(b'\n', &mut line).await.ok()?;
            serde_json::from_slice::<Reply>(&line).ok()
        }).await.ok().flatten();
        if let Some(reply) = reply {
            Some((Helper { child, _parent_pipe: input }, reply))
        } else {
            let _ = child.kill().await;
            None
        }
    }

    impl Profile {
        pub async fn read(path: PathBuf) -> anyhow::Result<Self> {
            let bytes = tokio::task::spawn_blocking(move || std::fs::read(path)).await
                .ok().and_then(Result::ok).ok_or_else(|| anyhow::anyhow!(crate::tr!("settings-wireguard-read-failed")))?;
            match Self::inspect(bytes).await {
                Some(Some(profile)) => Ok(profile),
                Some(None) => anyhow::bail!(crate::tr!("settings-wireguard-invalid")),
                None => anyhow::bail!(crate::tr!("settings-wireguard-inspect-unavailable")),
            }
        }

        #[cfg(test)]
        pub async fn parse(bytes: Vec<u8>) -> Option<Self> {
            Self::inspect(bytes).await.flatten()
        }

        async fn inspect(bytes: Vec<u8>) -> Option<Option<Self>> {
            let Ok(text) = CString::new(bytes) else { return Some(None) };
            let Ok(profile) = text.to_str() else { return Some(None) };
            let (_, reply) = exchange(&helper_path()?, serde_json::json!({"operation": "inspect", "profile": profile})).await?;
            if reply.invalid {
                return Some(None);
            }
            Some(Some(Self::with_summary(text, reply.summary.filter(|_| reply.ok)?)))
        }

    }

    impl Tunnel {
        pub fn start(bytes: impl Into<Arc<[u8]>>, wake: impl Fn() + Send + 'static) -> Result<Self, Status> {
            let path = helper_path().ok_or(Status::Unavailable)?;
            Self::start_with(bytes, path, wake)
        }

        pub(crate) fn start_with(bytes: impl Into<Arc<[u8]>>, helper: PathBuf, wake: impl Fn() + Send + 'static) -> Result<Self, Status> {
            let profile = bytes.into();
            if profile.contains(&0) || std::str::from_utf8(&profile).is_err() {
                return Err(Status::InvalidProfile);
            }
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).map_err(|_| Status::Unavailable)?;
            let password = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| Status::Unavailable)?;
            let listener = {
                let _rt = runtime.enter();
                bind_proxy().map_err(|_| Status::Unavailable)?
            };
            let port = listener.local_addr().map_err(|_| Status::Unavailable)?.port();
            let url = url::Url::parse(&format!("socks5h://{USER}:{password}@127.0.0.1:{port}")).map_err(|_| Status::Unavailable)?;
            let (state, rx) = watch::channel(State { status: Status::Starting, summary: None, upstream: None });
            let proxy_state = rx.clone();
            let (shutdown, stopped) = oneshot::channel();
            let thread = std::thread::Builder::new().name("wireguard-proxy".into())
                .spawn(move || runtime.block_on(async move {
                    tokio::select! {
                        _ = stopped => {}
                        _ = async {
                            let text = std::str::from_utf8(&profile).expect("validated profile bytes");
                            tokio::join!(serve(listener, proxy_state), supervise(&helper, text, &password, &state, wake));
                        } => {}
                    }
                }))
                .map_err(|_| Status::Unavailable)?;
            #[cfg(not(test))]
            drop(thread);
            Ok(Self { url, state: rx, shutdown: Some(shutdown), #[cfg(test)] thread: Some(thread) })
        }

        pub fn status(&self) -> Status {
            self.state.borrow().status
        }

        pub fn summary(&self) -> Option<Summary> {
            self.state.borrow().summary.clone()
        }

        #[cfg(test)]
        pub async fn wait_for(&self, status: Status) {
            let mut state = self.state.clone();
            tokio::time::timeout(crate::proxy::CONNECT, state.wait_for(|s| s.status == status))
                .await.expect("WireGuard status did not change").unwrap();
        }

        #[cfg(test)]
        pub fn kill_helper(&self) {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
            let pid = self.state.borrow().upstream.as_ref().unwrap().pid;
            // SAFETY: the process handle is owned here and closed after use.
            unsafe {
                let handle = OpenProcess(PROCESS_TERMINATE, false, pid).unwrap();
                let _handle = OwnedHandle::from_raw_handle(handle.0);
                TerminateProcess(handle, 1).unwrap();
            }
        }

        #[cfg(test)]
        pub async fn assert_wrong_listener_gets_no_socks_data(&self) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let sink = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut upstream = self.state.borrow().upstream.clone().unwrap();
            upstream.port = NonZeroU16::new(sink.local_addr().unwrap().port()).unwrap();
            let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(proxy.local_addr().unwrap()).await.unwrap();
            let (server, _) = proxy.accept().await.unwrap();
            let payload = b"fixture SOCKS auth and destination hostname";
            client.write_all(payload).await.unwrap();
            let witness = async {
                let (mut socket, _) = sink.accept().await.unwrap();
                let mut first = [0];
                socket.read_exact(&mut first).await.unwrap();
                assert_eq!(first, [22], "the first bytes on the helper port must be a TLS handshake");
            };
            let (result, ()) = tokio::time::timeout(crate::proxy::CONNECT, async {
                tokio::join!(forward(server, upstream), witness)
            }).await.unwrap();
            assert!(result.is_err(), "the unverified listener received a proxy connection");
        }
    }

    impl Drop for Tunnel {
        fn drop(&mut self) {
            self.shutdown.take();
            #[cfg(test)]
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn bind_proxy() -> std::io::Result<TcpListener> {
        use std::os::windows::io::AsRawSocket;
        use windows::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOCKET, SOL_SOCKET, SOCKET_ERROR, WSAGetLastError, setsockopt};

        let socket = tokio::net::TcpSocket::new_v4()?;
        // SAFETY: the socket is live, and the byte slice contains the WinSock BOOL value.
        if unsafe { setsockopt(SOCKET(socket.as_raw_socket() as usize), SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&1i32.to_ne_bytes())) } == SOCKET_ERROR {
            // SAFETY: reads the WinSock error for this thread.
            return Err(std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0));
        }
        socket.bind(([127, 0, 0, 1], 0).into())?;
        socket.listen(128)
    }

    async fn serve(listener: TcpListener, state: watch::Receiver<State>) {
        loop {
            let Ok((client, _)) = listener.accept().await else { continue };
            let Some(upstream) = state.borrow().upstream.clone() else { continue };
            tokio::spawn(forward(client, upstream));
        }
    }

    async fn forward(mut client: TcpStream, upstream: Upstream) -> anyhow::Result<()> {
        // The helper's port can be reused when it dies, even between accept and connect.
        // Send no SOCKS bytes to the port until TLS proves this is the same helper.
        let mut server = connect_upstream(&upstream).await?;
        tokio::io::copy_bidirectional(&mut client, &mut server).await?;
        Ok(())
    }

    async fn connect_upstream(upstream: &Upstream) -> anyhow::Result<tokio_native_tls::TlsStream<TcpStream>> {
        tokio::time::timeout(crate::proxy::CONNECT, async {
            let tcp = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, upstream.port.get())).await?;
            anyhow::Ok(upstream.tls.connect("localhost", tcp).await?)
        }).await?
    }

    fn upstream(reply: &Reply, #[cfg(test)] pid: u32) -> Option<Upstream> {
        if !reply.ok {
            return None;
        }
        let der = base64::engine::general_purpose::STANDARD.decode(reply.certificate.as_ref()?).ok()?;
        let tls = native_tls::TlsConnector::builder().disable_built_in_roots(true)
            .add_root_certificate(native_tls::Certificate::from_der(&der).ok()?).build().ok()?;
        Some(Upstream { port: reply.port?, tls: tls.into(), #[cfg(test)] pid })
    }

    async fn supervise(path: &Path, profile: &str, password: &str, state: &watch::Sender<State>, wake: impl Fn()) {
        let mut summary = None;
        let notify = |status, upstream: Option<Upstream>, summary: &Option<Summary>| {
            let previous = state.send_replace(State { status, summary: summary.clone(), upstream });
            if status != previous.status || summary.is_some() != previous.summary.is_some() {
                wake();
            }
        };
        loop {
            let request = serde_json::json!({
                "operation": "start", "profile": profile, "user": USER, "password": password,
            });
            if let Some((mut helper, reply)) = exchange(path, request).await {
                if reply.invalid {
                    notify(Status::InvalidProfile, None, &None);
                    return;
                }
                summary = reply.summary.clone().or(summary);
                if let Some(upstream) = upstream(&reply, #[cfg(test)] helper.child.id().unwrap_or(0))
                    && connect_upstream(&upstream).await.is_ok()
                {
                    notify(Status::Ready, Some(upstream), &summary);
                    let _ = helper.child.wait().await;
                } else {
                    let _ = helper.child.kill().await;
                }
            }
            notify(Status::Unavailable, None, &summary);
            tokio::time::sleep(RETRY).await;
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
pub use macos::stop;
#[cfg(windows)]
pub(crate) use windows::{Status, Tunnel};

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::Profile;
    use base64::Engine;

    #[tokio::test]
    async fn imports_ipv4_and_dual_stack_provider_profiles() {
        let key = base64::engine::general_purpose::STANDARD.encode([42; 32]);
        let proton = format!(
            "[Interface]\n# 테스트\nPrivateKey = {key}\nAddress = 10.2.0.2/32, 2a07:b944::2:2/128\nDNS = 10.2.0.1, 2a07:b944::2:1\n\
             \n[Peer]\nPublicKey = {key}\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = 192.0.2.1:51820\n\
             # Endpoint = [2001:db8::1]:51820\nPersistentKeepalive = 25\n"
        );
        let nord = format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 10.5.0.2/16\nDNS = 10.5.0.1\n\
             [Peer]\nPublicKey = {key}\nAllowedIPs = 0.0.0.0/0\nEndpoint = jp871.nordvpn.com:51820\n"
        );
        for (text, endpoint, addresses) in [(proton, "192.0.2.1:51820", 2), (nord, "jp871.nordvpn.com:51820", 1)] {
            let profile = Profile::parse(text.into_bytes());
            #[cfg(windows)]
            let profile = profile.await;
            let profile = profile.expect("the sample format should import");
            assert_eq!((profile.endpoint.as_str(), profile.addresses), (endpoint, addresses));
        }
    }
}
