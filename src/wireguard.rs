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
#[derive(serde::Deserialize)]
struct Summary {
    endpoint: String,
    addresses: Vec<String>,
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
    use std::io::{BufRead, BufReader, Write};
    use std::num::NonZeroU16;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    const USER: &str = "ytm-rs";
    static ENGINE: Mutex<Option<Helper>> = Mutex::new(None);

    struct Helper {
        child: Child,
        _parent_pipe: Option<ChildStdin>,
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[derive(serde::Deserialize)]
    struct Reply {
        ok: bool,
        summary: Option<Summary>,
        port: Option<NonZeroU16>,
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

    fn exchange(path: &Path, request: serde_json::Value) -> Option<(Helper, Reply)> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let child = Command::new(path)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().ok()?;
        let mut helper = Helper { child, _parent_pipe: None };
        let mut input = helper.child.stdin.take()?;
        let output = helper.child.stdout.take()?;
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new().name("wireguard-startup".into()).spawn(move || {
            let reply = || -> Option<Reply> {
                serde_json::to_writer(&mut input, &request).ok()?;
                input.write_all(b"\n").ok()?;
                let mut line = Vec::new();
                BufReader::new(output).read_until(b'\n', &mut line).ok()?;
                serde_json::from_slice(&line).ok()
            }();
            let _ = send.send(reply.map(|reply| (input, reply)));
        }).ok()?;
        // The engine allows up to ten seconds for the peer's bootstrap DNS lookup.
        let (input, reply) = receive.recv_timeout(Duration::from_secs(15)).ok()??;
        helper._parent_pipe = Some(input);
        Some((helper, reply))
    }

    impl Profile {
        pub fn read(path: &Path) -> anyhow::Result<Self> {
            let bytes = std::fs::read(path).map_err(|_| anyhow::anyhow!(crate::tr!("settings-wireguard-read-failed")))?;
            match Self::inspect(bytes) {
                Some(Some(profile)) => Ok(profile),
                Some(None) => anyhow::bail!(crate::tr!("settings-wireguard-invalid")),
                None => anyhow::bail!(crate::tr!("settings-wireguard-inspect-unavailable")),
            }
        }

        pub fn parse(bytes: Vec<u8>) -> Option<Self> {
            Self::inspect(bytes).flatten()
        }

        fn inspect(bytes: Vec<u8>) -> Option<Option<Self>> {
            let Ok(text) = CString::new(bytes) else { return Some(None) };
            let Ok(profile) = text.to_str() else { return Some(None) };
            let (_, reply) = exchange(&helper_path()?, serde_json::json!({"operation": "inspect", "profile": profile}))?;
            Some(reply.summary.filter(|_| reply.ok).map(|summary| Self::with_summary(text, summary)))
        }

        pub fn start(&self) -> Option<url::Url> {
            self.start_with(&helper_path()?)
        }

        pub(crate) fn start_with(&self, helper: &Path) -> Option<url::Url> {
            let mut running = ENGINE.lock().ok()?;
            if running.is_some() {
                return None;
            }
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).ok()?;
            let password = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
            let (process, reply) = exchange(helper, serde_json::json!({
                "operation": "start", "profile": self.text.to_str().ok()?, "user": USER, "password": password,
            }))?;
            let port = reply.port.filter(|_| reply.ok)?;
            let url = url::Url::parse(&format!("socks5h://{USER}:{password}@127.0.0.1:{port}")).ok()?;
            *running = Some(process);
            Some(url)
        }
    }

    #[cfg(test)]
    pub fn stop() {
        ENGINE.lock().unwrap().take();
    }
}

#[cfg(all(test, target_os = "macos"))]
pub use macos::stop;
#[cfg(all(test, windows))]
pub use windows::stop;

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::Profile;
    use base64::Engine;

    #[test]
    fn imports_ipv4_and_dual_stack_provider_profiles() {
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
            let profile = Profile::parse(text.into_bytes()).expect("the sample format should import");
            assert_eq!((profile.endpoint.as_str(), profile.addresses), (endpoint, addresses));
        }
    }
}
