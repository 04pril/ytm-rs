#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    #[cfg(target_os = "macos")]
    text: std::ffi::CString,
    #[cfg(target_os = "macos")]
    pub endpoint: String,
    #[cfg(target_os = "macos")]
    pub addresses: usize,
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WireGuard profile")
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::Profile;
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::path::Path;

    unsafe extern "C" {
        fn YTMUWGInspect(text: *const c_char) -> *mut c_char;
        fn YTMUWGFree(text: *mut c_char);
        fn YTMUWGStart(text: *const c_char, user: *const c_char, pass: *const c_char, listener_fd: c_int, port: c_int) -> c_int;
        #[cfg(test)]
        fn YTMUWGStop();
    }

    #[derive(serde::Deserialize)]
    struct Summary {
        endpoint: String,
        addresses: Vec<String>,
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
            Some(Self { text, endpoint: summary.endpoint, addresses: summary.addresses.len() })
        }

        pub fn bytes(&self) -> &[u8] {
            self.text.as_bytes()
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

#[cfg(all(test, target_os = "macos"))]
pub use macos::stop;

#[cfg(all(test, target_os = "macos"))]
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
