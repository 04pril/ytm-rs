//! Settings › Network › Proxy. Everything ytm-rs fetches goes through one setting:
//! the API and song streams, lyrics, translation, updates, the Spotify transfer,
//! yt-dlp, the sign-in windows and Listen together.
//!
//! - System: whatever Windows is set to (Settings › Network › Proxy), else the
//!   `HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY` environment variables, else direct. On
//!   Linux and macOS, just those variables.
//! - Off: always direct.
//! - Custom: `http://host:port` or `socks5://host:port`, optionally `user:pass@`.
//! - WireGuard: an app-local tunnel, or no network if it can't start.
//!
//! Streams and the requests that resolve them must leave from the same address (a
//! stream URL is tied to the IP that asked for it), which one setting for everything
//! guarantees. The setting is read once at launch; a change applies after a restart.
//! The mode lives in `<data dir>/proxy`; a WireGuard profile lives only in the OS credential store.

use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Setting {
    #[default]
    System,
    Off,
    Custom(String),
    WireGuard(Option<crate::wireguard::Profile>),
}

impl Setting {
    pub fn matches_active(&self) -> bool {
        #[cfg(windows)]
        {
            self.matches_running(active(), WINDOWS_TUNNEL.get().and_then(|w| w.profile.as_deref()))
        }
        #[cfg(not(windows))]
        {
            self == active()
        }
    }

    #[cfg(any(windows, all(test, target_os = "macos")))]
    fn matches_running(&self, running: &Self, running_profile: Option<&[u8]>) -> bool {
        self == running || matches!((self, running), (Self::WireGuard(Some(profile)), Self::WireGuard(None))
            if running_profile == Some(profile.bytes()))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Setting::System if cfg!(windows) => crate::tr!("settings-proxy-use-system"),
            Setting::System => crate::tr!("settings-proxy-use-system-system"),
            Setting::Off => crate::tr!("settings-proxy-off"),
            Setting::Custom(_) => crate::tr!("settings-custom"),
            Setting::WireGuard(_) => crate::tr!("settings-wireguard"),
        }
    }

    /// The proxy this setting sends traffic through right now, if any.
    pub fn resolve(&self) -> Option<url::Url> {
        match self {
            Setting::Off => None,
            Setting::Custom(u) => parse(u).ok(),
            Setting::System => system(),
            Setting::WireGuard(_) => Some(TUNNEL.get().cloned().unwrap_or_else(blocked_proxy)),
        }
    }
}

/// Environment variable that hands the setting to child processes (sign-in windows).
const CHILD_ENV: &str = "YTM_PROXY_CHILD";
const VAULT: &str = "proxy";
#[cfg(any(windows, target_os = "macos"))]
const WIREGUARD_VAULT: &str = "wireguard";

static ACTIVE: OnceLock<Setting> = OnceLock::new();
static TUNNEL: OnceLock<url::Url> = OnceLock::new();
#[cfg(windows)]
static WINDOWS_TUNNEL: OnceLock<WindowsTunnel> = OnceLock::new();

#[cfg(windows)]
struct WindowsTunnel {
    profile: Option<std::sync::Arc<[u8]>>,
    tunnel: Result<crate::wireguard::Tunnel, crate::wireguard::Status>,
}

/// Port zero is not a valid TCP destination, even when other local proxies are running.
fn blocked_proxy() -> url::Url {
    url::Url::parse("http://127.0.0.1:0").unwrap()
}

pub fn init(data_dir: &Path) -> bool {
    let saved = load(data_dir, || {
        #[cfg(any(windows, target_os = "macos"))]
        return crate::vault::get_os_store(WIREGUARD_VAULT, data_dir);
        #[cfg(not(any(windows, target_os = "macos")))]
        Ok(None)
    });
    let s = match saved {
        Err(_) => {
            let _ = ACTIVE.set(Setting::WireGuard(None));
            return true;
        }
        Ok(Saved::WireGuard(profile)) => start_wireguard(profile),
        Ok(Saved::Other(s)) => s,
    };
    if !matches!(s, Setting::WireGuard(_)) && let Some(p) = s.resolve() {
        // The language isn't picked yet; looking up the label would pick English.
        let mode = if matches!(s, Setting::Custom(_)) { "custom" } else { "system" };
        log::info!("proxy: {mode} ({})", redact(&p));
    }
    let _ = ACTIVE.set(s);
    false
}

fn start_wireguard(profile: anyhow::Result<Option<Vec<u8>>>) -> Setting {
    #[cfg(windows)]
    {
        use crate::wireguard::Tunnel;
        let profile = saved_wireguard_profile(profile).map(std::sync::Arc::<[u8]>::from);
        let tunnel = profile.as_ref().map_err(|status| *status)
            .and_then(|bytes| Tunnel::start(bytes.clone(), crate::wake_ui));
        if let Ok(tunnel) = &tunnel {
            let _ = TUNNEL.set(tunnel.url.clone());
        }
        let _ = WINDOWS_TUNNEL.set(WindowsTunnel { profile: profile.ok(), tunnel });
        Setting::WireGuard(None)
    }
    #[cfg(not(windows))]
    {
        let profile = profile.ok().flatten();
        #[cfg(target_os = "macos")]
        let profile = profile.and_then(crate::wireguard::Profile::parse);
        #[cfg(not(target_os = "macos"))]
        let profile = profile.and(None);
        #[cfg(target_os = "macos")]
        if let Some(proxy) = profile.as_ref().and_then(crate::wireguard::Profile::start) {
            let _ = TUNNEL.set(proxy);
        }
        if TUNNEL.get().is_some() {
            log::info!("proxy: WireGuard engine started");
        } else {
            log::warn!("proxy: WireGuard engine unavailable; connections are blocked");
        }
        Setting::WireGuard(profile)
    }
}

#[cfg(windows)]
fn saved_wireguard_profile(profile: anyhow::Result<Option<Vec<u8>>>) -> Result<Vec<u8>, crate::wireguard::Status> {
    use crate::wireguard::Status;
    profile.map_err(|_| Status::CredentialStore)?.ok_or(Status::MissingProfile)
}

pub fn init_child() {
    let (setting, tunnel, relay) = decode_child(std::env::var(CHILD_ENV));
    if let Some(tunnel) = tunnel {
        let _ = TUNNEL.set(tunnel);
    }
    if let Some(relay) = relay {
        let _ = RELAY.set(relay);
    }
    let _ = ACTIVE.set(setting);
}

fn decode_child(value: Result<String, std::env::VarError>) -> (Setting, Option<url::Url>, Option<u16>) {
    let s = match value {
        Ok(v) if v == "off" => Setting::Off,
        Ok(v) if v == "system" => Setting::System,
        Ok(v) if v == "wireguard" || v.starts_with("wireguard ") => {
            let (proxy, relay) = v.split_once(' ').map_or(("", ""), |(_, payload)| {
                payload.split_once(' ').unwrap_or((payload, ""))
            });
            let relay = relay.parse::<std::num::NonZeroU16>().ok().map(std::num::NonZeroU16::get);
            let tunnel = parse(proxy).ok()
                .filter(|u| u.scheme() == "socks5h" && u.host_str() == Some("127.0.0.1")
                    && u.port().is_some_and(|port| port != 0) && !u.username().is_empty()
                    && u.password().is_some_and(|password| !password.is_empty())
                    && (!cfg!(windows) || relay.is_some()));
            let relay = tunnel.as_ref().and(relay);
            return (Setting::WireGuard(None), tunnel, relay);
        }
        Ok(v) => Setting::Custom(v),
        Err(_) => Setting::WireGuard(None),
    };
    (s, None, None)
}

/// The setting in effect for this run.
pub fn active() -> &'static Setting {
    ACTIVE.get().unwrap_or(&Setting::System)
}

pub fn wireguard_active() -> bool {
    matches!(active(), Setting::WireGuard(_))
}

#[cfg(windows)]
pub fn wireguard_status() -> Option<crate::wireguard::Status> {
    WINDOWS_TUNNEL.get().map(|w| match &w.tunnel {
        Ok(tunnel) => tunnel.status(),
        Err(status) => *status,
    })
}

#[cfg(windows)]
pub fn wireguard_summary() -> Option<crate::wireguard::Summary> {
    WINDOWS_TUNNEL.get()?.tunnel.as_ref().ok()?.summary()
}

#[cfg(windows)]
fn require_windows_tunnel() -> std::io::Result<()> {
    use crate::wireguard::Status;
    let message = match wireguard_status() {
        Some(Status::Starting) => Some(crate::tr!("settings-wireguard-starting")),
        Some(status) => status.error(),
        None if TUNNEL.get().is_none() => Some(crate::tr!("settings-wireguard-unavailable")),
        None => None,
    };
    message.map_or(Ok(()), |message| Err(std::io::Error::other(message)))
}

/// Whether requests go through a proxy this run: one set here, or the system's.
pub fn in_use() -> bool {
    match active() {
        Setting::Custom(_) | Setting::WireGuard(_) => true,
        Setting::System => system().is_some(),
        Setting::Off => false,
    }
}

enum Saved {
    Other(Setting),
    WireGuard(anyhow::Result<Option<Vec<u8>>>),
}

fn load(data_dir: &Path, saved_profile: impl FnOnce() -> anyhow::Result<Option<Vec<u8>>>) -> std::io::Result<Saved> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid proxy mode");
    let mode = match std::fs::read_to_string(data_dir.join("proxy")) {
        Ok(mode) => mode,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return match saved_profile() {
            Ok(None) => Ok(Saved::Other(Setting::System)),
            Err(_) if cfg!(windows) => Ok(Saved::Other(Setting::System)),
            _ => Err(e),
        },
        Err(e) => return Err(e),
    };
    Ok(Saved::Other(match mode.trim() {
        "system" => Setting::System,
        "off" => Setting::Off,
        "custom" => crate::vault::get(VAULT, data_dir).and_then(|b| String::from_utf8(b).ok()).map_or(Setting::System, Setting::Custom),
        "wireguard" => return Ok(Saved::WireGuard(saved_profile())),
        _ => return Err(invalid()),
    }))
}

pub fn save(data_dir: &Path, s: &Setting) -> anyhow::Result<()> {
    let mode = match s {
        Setting::System => "system",
        Setting::Off => "off",
        Setting::Custom(u) => {
            parse(u)?;
            crate::vault::set(VAULT, data_dir, u.trim().as_bytes())?;
            "custom"
        }
        #[cfg(any(windows, target_os = "macos"))]
        Setting::WireGuard(Some(profile)) => {
            crate::vault::set_os_store(WIREGUARD_VAULT, data_dir, profile.bytes())
                .map_err(|_| anyhow::anyhow!(if cfg!(windows) {
                    crate::tr!("settings-wireguard-credential-manager-failed")
                } else {
                    crate::tr!("settings-wireguard-keychain-failed")
                }))?;
            "wireguard"
        }
        Setting::WireGuard(_) => anyhow::bail!(crate::tr!("settings-wireguard-no-profile")),
    };
    write_mode(data_dir, mode)?;
    if !matches!(s, Setting::Custom(_)) {
        crate::vault::delete(VAULT, data_dir);
    }
    #[cfg(any(windows, target_os = "macos"))]
    if !matches!(s, Setting::WireGuard(_)) {
        crate::vault::delete_os_store(WIREGUARD_VAULT, data_dir);
    }
    Ok(())
}

fn write_mode(data_dir: &Path, mode: &str) -> std::io::Result<()> {
    crate::cache::write_atomic(&data_dir.join("proxy"), mode.as_bytes())
}

/// Check a custom proxy URL: scheme, host and port.
pub fn parse(s: &str) -> anyhow::Result<url::Url> {
    let s = s.trim();
    // "host:port" alone means an HTTP proxy, as Windows writes it.
    let full = if s.contains("://") { s.to_owned() } else { format!("http://{s}") };
    let u = url::Url::parse(&full).map_err(|_| BadAddress::NotOne)?;
    anyhow::ensure!(matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h"), BadAddress::Scheme);
    anyhow::ensure!(u.host_str().is_some_and(|h| !h.is_empty()), BadAddress::NoHost);
    anyhow::ensure!(u.port_or_known_default().is_some(), BadAddress::NoPort);
    Ok(u)
}

/// Why an address isn't a proxy's, said in the app's language only once it's shown:
/// `parse` also runs at launch (`init`, and the environment's proxy), before the language
/// is picked, and a message looked up then would pick English for the whole run.
#[derive(Debug, PartialEq)]
pub enum BadAddress {
    NotOne,
    Scheme,
    NoHost,
    NoPort,
}

impl std::fmt::Display for BadAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotOne => crate::tr!("settings-proxy-not-an-address"),
            Self::Scheme => crate::tr!("settings-proxy-scheme"),
            Self::NoHost => crate::tr!("settings-proxy-no-host"),
            Self::NoPort => crate::tr!("settings-proxy-no-port"),
        })
    }
}

impl std::error::Error for BadAddress {}

/// The URL with any password hidden, for logs and the settings page.
pub fn redact(u: &url::Url) -> String {
    let host = u.host_str().unwrap_or_default();
    let port = u.port_or_known_default().map(|p| format!(":{p}")).unwrap_or_default();
    let user = match (u.username(), u.password()) {
        ("", _) => String::new(),
        (name, Some(_)) => format!("{}:•••@", percent(name)),
        (name, None) => format!("{}@", percent(name)),
    };
    format!("{}://{user}{host}{port}", u.scheme())
}

/// Route a client through the active setting.
pub fn apply(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    apply_with(b, active())
}

/// Tor gives each SOCKS username a circuit of its own, so a new name is a new exit.
/// 0 = no name (the proxy's own choice).
static CIRCUIT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HTTP: std::sync::RwLock<Option<reqwest::Client>> = std::sync::RwLock::new(None);

/// The client for YouTube Music and its streams. It's rebuilt when `new_circuit`
/// picks another exit: pooled connections would otherwise stay on the old one.
pub fn http() -> reqwest::Client {
    if let Some(c) = HTTP.read().unwrap().as_ref() {
        return c.clone();
    }
    HTTP.write().unwrap().get_or_insert_with(|| build_for(CIRCUIT.load(std::sync::atomic::Ordering::Relaxed))).clone()
}

/// How long finding and reaching YouTube's servers may take, proxy or not. On a slow
/// line the first contact alone takes about 5 s, the name lookup included (#777).
pub const CONNECT: Duration = Duration::from_secs(15);

/// How long the client for YouTube Music waits.
fn waits(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    b.connect_timeout(CONNECT)
        .pool_idle_timeout(Duration::from_secs(30))
        // A server that stops sending mid-response; streams have their own, tighter check.
        .read_timeout(Duration::from_secs(30))
}

fn build_for(n: u32) -> reqwest::Client {
    let b = match (n, active().resolve()) {
        (1.., Some(mut p)) => {
            let _ = p.set_username(&format!("ytm-rs-{n}"));
            let _ = p.set_password(Some("x"));
            reqwest::Proxy::all(p.as_str()).map_or_else(|_| apply(reqwest::Client::builder()), |p| reqwest::Client::builder().proxy(p))
        }
        _ => apply(reqwest::Client::builder()),
    };
    let client = waits(b)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36")
        .build();
    if wireguard_active() {
        client.expect("could not build the WireGuard HTTP client")
    } else {
        client.unwrap_or_default()
    }
}

/// Whether the proxy can be asked for another exit: a SOCKS proxy without a sign-in
/// of its own, i.e. Tor (which isolates circuits by username).
pub fn can_switch_exit() -> bool {
    !wireguard_active() && active().resolve().is_some_and(|p| p.scheme().starts_with("socks") && p.username().is_empty())
}

/// Move to an exit where YouTube Music is offered (it isn't where the current one
/// is). Asks for a few circuits at once and keeps the first that works; false when
/// the proxy can't switch or none of them did.
pub async fn new_circuit(available: impl AsyncFn(&reqwest::Client) -> bool) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    const AT_ONCE: u32 = 4;
    const ROUNDS: u32 = 3;
    if !can_switch_exit() {
        return false;
    }
    let base = CIRCUIT.load(Relaxed);
    for round in 0..ROUNDS {
        let tries = (1..=AT_ONCE).map(|i| base + round * AT_ONCE + i).map(|n| {
            let available = &available;
            async move {
                let c = build_for(n);
                anyhow::ensure!(available(&c).await, "no");
                anyhow::Ok((n, c))
            }
        });
        if let Ok(((n, c), _)) = futures_util::future::select_ok(tries.map(Box::pin)).await {
            log::info!("proxy: switched to another exit (circuit {n})");
            CIRCUIT.store(n, Relaxed);
            *HTTP.write().unwrap() = Some(c);
            return true;
        }
    }
    false
}

fn apply_with(b: reqwest::ClientBuilder, s: &Setting) -> reqwest::ClientBuilder {
    match (s, s.resolve()) {
        (Setting::WireGuard(_), Some(p)) => b.no_proxy().proxy(reqwest::Proxy::all(p.as_str()).expect("invalid WireGuard proxy")),
        // Outside Windows that's the environment, which reqwest reads by itself (NO_PROXY too).
        (Setting::System, _) if cfg!(not(windows)) => b,
        (_, Some(p)) => match reqwest::Proxy::all(p.as_str()) {
            Ok(proxy) => b.proxy(proxy),
            Err(e) => {
                log::warn!("proxy {}: {e}", redact(&p));
                b
            }
        },
        (Setting::Off, None) => b.no_proxy(),
        // System with nothing set in Windows: reqwest still honours HTTPS_PROXY & co.
        _ => b,
    }
}

/// Hand the active setting to a child process (the sign-in windows). A proxy the
/// webview can't use itself goes through the local relay instead.
pub fn pass_to(cmd: &mut std::process::Command, profile_dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if wireguard_active() {
        require_windows_tunnel()?;
    }
    cmd.env(CHILD_ENV, child_setting(active(), TUNNEL.get(), RELAY.get().copied())?);
    if cfg!(windows) && wireguard_active() {
        // WebView2 appends override arguments after the builder's arguments.
        cmd.env("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--no-first-run")
            .env_remove("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER")
            .env("WEBVIEW2_USER_DATA_FOLDER", profile_dir.join("wireguard"));
    }
    Ok(())
}

fn child_setting(setting: &Setting, tunnel: Option<&url::Url>, relay: Option<u16>) -> std::io::Result<String> {
    Ok(match (setting, relay) {
        (Setting::Off, _) => "off".to_owned(),
        (Setting::WireGuard(_), relay) if cfg!(windows) => {
            let p = tunnel.ok_or_else(|| std::io::Error::other(crate::tr!("settings-wireguard-unavailable")))?;
            let port = relay.ok_or_else(|| std::io::Error::other(crate::tr!("settings-proxy-webview-failed")))?;
            format!("wireguard {p} {port}")
        }
        (Setting::WireGuard(_), _) => tunnel.map_or_else(|| "wireguard".to_owned(), |p| format!("wireguard {p}")),
        (_, port) if relay_proxy(setting).is_some() => {
            let port = port.ok_or_else(|| std::io::Error::other(crate::tr!("settings-proxy-webview-failed")))?;
            format!("http://127.0.0.1:{port}")
        }
        (Setting::Custom(u), _) => u.clone(),
        (Setting::System, _) => "system".to_owned(),
    })
}

static RELAY: OnceLock<u16> = OnceLock::new();

/// Whether the sign-in windows need the relay: Chromium can't sign in to a SOCKS
/// proxy at all, and for an HTTP one it would ask in a box of its own; WebKitGTK is
/// only told a host and port. On Windows a system proxy is WebView2's own business.
pub fn needs_relay() -> bool {
    relay_proxy(active()).is_some()
}

fn relay_proxy(setting: &Setting) -> Option<url::Url> {
    let p = match setting {
        Setting::Custom(_) => setting.resolve(),
        Setting::WireGuard(_) if cfg!(windows) => TUNNEL.get().cloned(),
        Setting::System if cfg!(target_os = "linux") => webkit_proxy(),
        _ => None,
    };
    p.filter(|p| has_login(p) || !cfg!(target_os = "macos") && (p.scheme().starts_with("socks") || p.scheme() == "https"))
}

/// The proxy a WebKitGTK window is told. A system one that's `https://`, or that
/// `NO_PROXY` skips for Google, is left to WebKit, which reads those variables itself.
fn webkit_proxy() -> Option<url::Url> {
    match active() {
        Setting::System => system().filter(|p| p.scheme() != "https" && !no_proxy("accounts.google.com")),
        s => s.resolve(),
    }
}

/// Whether `NO_PROXY` sends `host` direct.
fn no_proxy(host: &str) -> bool {
    let list = ["NO_PROXY", "no_proxy"].iter().find_map(|k| std::env::var(k).ok()).unwrap_or_default();
    list.trim() == "*" || list.split(',').map(|e| e.trim().trim_start_matches('*').trim_start_matches('.')).any(|e| !e.is_empty() && (host == e || host.ends_with(&format!(".{e}"))))
}

/// A local, password-free HTTP proxy (CONNECT only) on a random loopback port that
/// forwards through the custom proxy with its credentials. Runs on the caller's
/// tokio runtime for the life of the app.
pub async fn start_relay() -> anyhow::Result<u16> {
    let upstream = relay_proxy(active()).ok_or_else(|| anyhow::anyhow!("no sign-in proxy to relay"))?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else { continue };
            let upstream = upstream.clone();
            tokio::spawn(async move {
                if let Err(e) = relay_one(&mut client, &upstream).await {
                    log::debug!("proxy relay: {e:#}");
                }
            });
        }
    });
    let _ = RELAY.set(port);
    log::info!("proxy: sign-in windows go through a local relay on port {port}");
    Ok(port)
}

async fn relay_one(client: &mut TcpStream, proxy: &url::Url) -> anyhow::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        anyhow::ensure!(head.len() < 8192, "oversized request");
        head.push(client.read_u8().await?);
    }
    let text = String::from_utf8_lossy(&head);
    let mut first = text.lines().next().unwrap_or_default().split_whitespace();
    let (method, target) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
    if method != "CONNECT" {
        client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n").await?;
        anyhow::bail!("{method} isn't CONNECT");
    }
    let (host, port) = target.rsplit_once(':').ok_or_else(|| anyhow::anyhow!("bad target {target}"))?;
    let port = port.parse()?;
    let mut upstream = match relay_connect(proxy, host, port).await {
        Ok(s) => s,
        Err(e) => {
            client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await?;
            return Err(e);
        }
    };
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
    tokio::io::copy_bidirectional(client, &mut upstream).await?;
    Ok(())
}

/// A sign-in window's webview. WebView2 follows Windows' system proxy by itself
/// but cannot authenticate to a SOCKS proxy, so WireGuard uses the CONNECT relay.
/// WebKitGTK goes by the desktop's proxy settings, which outside GNOME and KDE are
/// usually none: it's told whichever proxy is in effect. `unbound`: no device-bound
/// sessions (see `login::run`).
pub fn webview<'a>(
    b: wry::WebViewBuilder<'a>,
    window: &'a tao::window::Window,
    url: &str,
    unbound: bool,
) -> anyhow::Result<wry::WebView> {
    #[cfg(target_os = "macos")]
    if matches!(active(), Setting::Custom(_) | Setting::WireGuard(_)) {
        use wry::WebViewBuilderExtMacos;
        let p = match active() {
            Setting::WireGuard(_) => TUNNEL.get().cloned().ok_or_else(|| anyhow::anyhow!(crate::tr!("settings-wireguard-unavailable")))?,
            s => s.resolve().ok_or_else(|| anyhow::anyhow!(crate::tr!("settings-proxy-webview-failed")))?,
        };
        // A fresh data store cannot restore workers or network sessions before its proxy is set.
        let config = macos_webview_proxy(&p)?;
        // SAFETY: the bridge returns an owned WKWebViewConfiguration.
        let config = unsafe { objc2::rc::Retained::from_raw(config.cast()) }.expect("missing WebKit configuration");
        return Ok(crate::login::build_in(b.with_webview_configuration(config).with_url(url), window)?);
    }
    #[cfg(windows)]
    if wireguard_active() {
        use wry::WebViewBuilderExtWindows;
        require_windows_tunnel()?;
        let port = RELAY.get().ok_or_else(|| anyhow::anyhow!(crate::tr!("settings-proxy-webview-failed")))?;
        let args = format!(
            "{} --proxy-server=http://127.0.0.1:{port} --proxy-bypass-list=<-loopback> \
             --disable-background-networking --disable-quic --force-webrtc-ip-handling-policy=disable_non_proxied_udp \
             --host-resolver-rules=\"MAP * ~NOTFOUND, EXCLUDE 127.0.0.1\"",
            webview_features(unbound),
        );
        return Ok(crate::login::build_in(b.with_additional_browser_args(args).with_url(url), window)?);
    }
    #[cfg(not(windows))]
    if wireguard_active() {
        anyhow::bail!(crate::tr!("settings-wireguard-unavailable"));
    }
    Ok(crate::login::build_in(platform_webview(b, unbound).with_url(url), window)?)
}

#[cfg(windows)]
fn webview_features(unbound: bool) -> String {
    // wry's own defaults, which these arguments replace.
    const DEFAULT: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
    if unbound { format!("{DEFAULT},DeviceBoundSessions,EnableBoundSessionCredentials") } else { DEFAULT.to_owned() }
}

fn platform_webview(b: wry::WebViewBuilder<'_>, unbound: bool) -> wry::WebViewBuilder<'_> {
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        let features = webview_features(unbound);
        match (active(), active().resolve()) {
            (Setting::Off, _) => return b.with_additional_browser_args(format!("{features} --no-proxy-server")),
            (Setting::Custom(_), Some(p)) => {
                let scheme = if p.scheme().starts_with("socks") { "socks5" } else { p.scheme() };
                let (host, port) = (p.host_str().unwrap_or_default(), p.port_or_known_default().unwrap_or(8080));
                return b.with_additional_browser_args(format!("{features} --proxy-server={scheme}://{host}:{port}"));
            }
            _ if unbound => return b.with_additional_browser_args(features),
            _ => {}
        }
    }
    #[cfg(not(windows))]
    let _ = unbound;
    #[cfg(target_os = "linux")]
    if let Some(p) = webkit_proxy() {
        let endpoint = wry::ProxyEndpoint { host: p.host_str().unwrap_or_default().to_owned(), port: p.port_or_known_default().unwrap_or(8080).to_string() };
        return b.with_proxy_config(if p.scheme().starts_with("socks") { wry::ProxyConfig::Socks5(endpoint) } else { wry::ProxyConfig::Http(endpoint) });
    }
    b
}

#[cfg(target_os = "macos")]
fn macos_webview_proxy(proxy: &url::Url) -> anyhow::Result<*mut std::ffi::c_void> {
    use std::ffi::{CString, c_char, c_int, c_void};
    unsafe extern "C" {
        fn ytm_webview_proxy(configuration: *mut *mut c_void, host: *const c_char, port: *const c_char, scheme: c_int, user: *const c_char, pass: *const c_char) -> c_int;
    }
    let host = CString::new(proxy.host_str().unwrap_or_default().trim_matches(['[', ']']))?;
    let port = CString::new(proxy.port_or_known_default().unwrap_or(8080).to_string())?;
    let user = CString::new(percent(proxy.username()).as_bytes()).map_err(|_| anyhow::anyhow!(crate::tr!("settings-proxy-webview-failed")))?;
    let pass = CString::new(percent(proxy.password().unwrap_or_default()).as_bytes()).map_err(|_| anyhow::anyhow!(crate::tr!("settings-proxy-webview-failed")))?;
    let (user, pass) = if has_login(proxy) { (user.as_ptr(), pass.as_ptr()) } else { (std::ptr::null(), std::ptr::null()) };
    let scheme = match proxy.scheme() {
        "socks5" | "socks5h" => 0,
        "https" => 2,
        _ => 1,
    };
    let mut config = std::ptr::null_mut();
    // SAFETY: called on the main thread, with an out pointer and live C strings.
    match unsafe { ytm_webview_proxy(&mut config, host.as_ptr(), port.as_ptr(), scheme, user, pass) } {
        1 => Ok(config),
        -1 => anyhow::bail!(crate::tr!("settings-proxy-webview-os")),
        _ => anyhow::bail!(crate::tr!("settings-proxy-webview-failed")),
    }
}

/// For yt-dlp: `--proxy <url>`, or `--proxy ""` (direct) when the proxy is off. One with
/// a password goes by `ytdlp_env` instead: other programs can read a command line.
pub fn ytdlp_args() -> Vec<String> {
    if wireguard_active() {
        return vec!["--ignore-config".into(), "--no-plugin-dirs".into(), "--no-remote-components".into()];
    }
    match (active(), active().resolve()) {
        (_, Some(p)) if !has_login(&p) => vec!["--proxy".into(), p.to_string()],
        (Setting::Off, None) => vec!["--proxy".into(), String::new()],
        _ => vec![],
    }
}

/// A proxy with a login, in the environment yt-dlp reads when it isn't given `--proxy`.
pub fn ytdlp_env(cmd: &mut std::process::Command) {
    ytdlp_env_for(cmd, active());
}

fn ytdlp_env_for(cmd: &mut std::process::Command, setting: &Setting) {
    let wireguard = matches!(setting, Setting::WireGuard(_));
    let Some(p) = setting.resolve().filter(|p| wireguard || has_login(p)) else { return };
    let remove = |key: &std::ffi::OsStr| {
        key.to_str().is_some_and(|key| key.eq_ignore_ascii_case("no_proxy")
            || wireguard && ["http_proxy", "https_proxy", "all_proxy"].iter().any(|p| key.eq_ignore_ascii_case(p)))
    };
    let keys: Vec<_> = std::env::vars_os().map(|(key, _)| key)
        .chain(cmd.get_envs().map(|(key, _)| key.to_owned())).filter(|key| remove(key)).collect();
    for key in keys {
        cmd.env_remove(key);
    }
    let url = p.to_string();
    // Lowercase wins on Unix; on Windows these are the same variables.
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        cmd.env(name, &url);
    }
    if wireguard {
        cmd.env("ALL_PROXY", &url).env("all_proxy", &url);
    }
}

fn has_login(p: &url::Url) -> bool {
    !p.username().is_empty() || p.password().is_some()
}

pub fn redact_tunnel_password(text: std::borrow::Cow<'_, str>) -> std::borrow::Cow<'_, str> {
    if let Some(password) = TUNNEL.get().and_then(url::Url::password)
        && text.contains(password)
    {
        return text.replace(password, "•••").into();
    }
    text
}

/// A TCP connection to `host:port`, through the active proxy when there is one.
/// Used for Listen together's WebSocket, which reqwest doesn't carry.
pub async fn connect(host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let Some(p) = active().resolve().or_else(env_proxy) else {
        return Ok(TcpStream::connect((host, port)).await?);
    };
    proxy_connect(&p, host, port).await
}

async fn proxy_tcp(p: &url::Url) -> std::io::Result<TcpStream> {
    let host = p.host_str().unwrap_or_default().trim_matches(['[', ']']);
    TcpStream::connect((host, p.port_or_known_default().unwrap_or(8080))).await
}

async fn proxy_connect(p: &url::Url, host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let mut s = proxy_tcp(p).await?;
    match p.scheme() {
        "socks5" | "socks5h" => socks5(&mut s, p, host, port).await?,
        "http" => http_connect(&mut s, p, host, port).await?,
        other => anyhow::bail!("can't tunnel through a {other}:// proxy"),
    }
    Ok(s)
}

trait RelayStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> RelayStream for T {}

async fn relay_connect(p: &url::Url, host: &str, port: u16) -> anyhow::Result<Box<dyn RelayStream>> {
    if p.scheme() == "https" {
        let tls = tokio_native_tls::TlsConnector::from(native_tls::TlsConnector::new()?);
        let mut s = tls.connect(p.host_str().unwrap_or_default().trim_matches(['[', ']']), proxy_tcp(p).await?).await?;
        http_connect(&mut s, p, host, port).await?;
        return Ok(Box::new(s));
    }
    Ok(Box::new(proxy_connect(p, host, port).await?))
}

async fn http_connect(s: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin), p: &url::Url, host: &str, port: u16) -> anyhow::Result<()> {
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if has_login(p) {
        use base64::Engine;
        let user = percent(p.username());
        let pass = percent(p.password().unwrap_or_default());
        req += &format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")));
    }
    req += "\r\n";
    s.write_all(req.as_bytes()).await?;
    // Read the response head byte by byte, so nothing past it is consumed.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        anyhow::ensure!(head.len() < 8192, "proxy sent an oversized response");
        head.push(s.read_u8().await?);
    }
    let status = String::from_utf8_lossy(&head);
    let line = status.lines().next().unwrap_or_default();
    anyhow::ensure!(line.split_whitespace().nth(1) == Some("200"), "proxy refused the connection: {line}");
    Ok(())
}

async fn socks5(s: &mut TcpStream, p: &url::Url, host: &str, port: u16) -> anyhow::Result<()> {
    let auth = has_login(p);
    s.write_all(if auth { &[5, 2, 0, 2] } else { &[5, 1, 0] }).await?;
    let mut reply = [0u8; 2];
    s.read_exact(&mut reply).await?;
    match reply {
        [5, 0] => {}
        [5, 2] => {
            let (user, pass) = (percent(p.username()), percent(p.password().unwrap_or_default()));
            let mut msg = vec![1, user.len() as u8];
            msg.extend(user.as_bytes());
            msg.push(pass.len() as u8);
            msg.extend(pass.as_bytes());
            s.write_all(&msg).await?;
            s.read_exact(&mut reply).await?;
            anyhow::ensure!(reply[1] == 0, "the SOCKS proxy rejected the username or password");
        }
        _ => anyhow::bail!("the SOCKS proxy wants a sign-in ytm-rs doesn't support"),
    }
    s.write_all(&socks5_connect(host, port)).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    anyhow::ensure!(head[1] == 0, "the SOCKS proxy couldn't connect (code {})", head[1]);
    // Skip the bound address it reports.
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => s.read_u8().await? as usize,
        _ => anyhow::bail!("unexpected SOCKS reply"),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(())
}

/// The SOCKS5 CONNECT request for `host:port`: an IP address as one (IPv4 or IPv6, with or
/// without its brackets), anything else as a name for the proxy to resolve.
fn socks5_connect(host: &str, port: u16) -> Vec<u8> {
    let mut req = vec![5, 1, 0];
    match host.trim_start_matches('[').trim_end_matches(']').parse() {
        Ok(std::net::IpAddr::V4(ip)) => {
            req.push(1);
            req.extend(ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            req.push(4);
            req.extend(ip.octets());
        }
        Err(_) => {
            req.extend([3, host.len() as u8]);
            req.extend(host.as_bytes());
        }
    }
    req.extend(port.to_be_bytes());
    req
}

fn percent(s: &str) -> std::borrow::Cow<'_, str> {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy()
}

/// `HTTPS_PROXY`/`HTTP_PROXY`, which reqwest honours by itself; Listen together reads them here.
fn env_proxy() -> Option<url::Url> {
    if matches!(active(), Setting::Off) {
        return None;
    }
    env_var(&["HTTPS_PROXY", "https_proxy"]).or_else(|| env_var(&["HTTP_PROXY", "http_proxy"])).or_else(|| env_var(&["ALL_PROXY", "all_proxy"]))
}

/// The first of `names` that's set, even to nothing, as reqwest reads them.
fn env_var(names: &[&str]) -> Option<url::Url> {
    names.iter().find_map(|k| std::env::var(k).ok()).and_then(|v| parse(&v).ok())
}

/// The proxy Windows is set to use (Settings › Network › Proxy › Manual), if on.
/// Setup scripts (PAC) aren't read. Elsewhere, the one the environment sets for
/// https, as reqwest picks it.
pub fn system() -> Option<url::Url> {
    #[cfg(windows)]
    {
        let (enabled, server) = windows_proxy()?;
        if !enabled || server.trim().is_empty() {
            return None;
        }
        // "host:port", or per protocol: "http=h:p;https=h:p;socks=h:p".
        let pick = |key: &str| server.split(';').find_map(|part| part.trim().strip_prefix(key).map(str::to_owned));
        let addr = if server.contains('=') {
            pick("https=").or_else(|| pick("http=")).map(|a| format!("http://{a}")).or_else(|| pick("socks=").map(|a| format!("socks5://{a}")))?
        } else {
            format!("http://{}", server.trim())
        };
        parse(&addr).ok()
    }
    #[cfg(not(windows))]
    env_var(&["HTTPS_PROXY", "https_proxy"]).or_else(|| env_var(&["ALL_PROXY", "all_proxy"]))
}

#[cfg(windows)]
fn windows_proxy() -> Option<(bool, String)> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    // SAFETY: out-buffers sized to what we pass; the strings are static.
    unsafe {
        let mut enabled = 0u32;
        let mut size = 4u32;
        let ok = RegGetValueW(HKEY_CURRENT_USER, key, w!("ProxyEnable"), RRF_RT_REG_DWORD, None, Some(&mut enabled as *mut u32 as *mut _), Some(&mut size));
        if ok.is_err() {
            return Some((false, String::new()));
        }
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let ok = RegGetValueW(HKEY_CURRENT_USER, key, w!("ProxyServer"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size));
        let server = if ok.is_ok() { String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]) } else { String::new() };
        Some((enabled != 0, server))
    }
}

/// Try a setting before saving it: one request through it to YouTube Music.
pub async fn test(s: &Setting) -> anyhow::Result<Duration> {
    if wireguard_active() || matches!(s, Setting::WireGuard(_)) {
        anyhow::ensure!(s.matches_active(), crate::tr!("settings-wireguard-test-restart"));
        #[cfg(windows)]
        require_windows_tunnel()?;
        #[cfg(not(windows))]
        anyhow::ensure!(TUNNEL.get().is_some(), crate::tr!("settings-wireguard-unavailable"));
    }
    if let Setting::Custom(u) = s {
        parse(u)?;
    }
    // As long as the app itself would wait, so a slow line that works isn't failed here.
    let http = apply_with(reqwest::Client::builder().connect_timeout(CONNECT).timeout(CONNECT + Duration::from_secs(5)), s).build()?;
    let t0 = Instant::now();
    if let Err(e) = http.get("https://music.youtube.com/generate_204").send().await.and_then(|r| r.error_for_status()) {
        anyhow::bail!(plain(e.without_url(), s.resolve().as_ref()));
    }
    let took = t0.elapsed();
    // Reaching YouTube isn't enough: where the proxy comes out, YouTube Music must be offered.
    if !crate::ytmapi::offered_through(&http).await {
        let tor = s.resolve().is_some_and(|p| p.scheme().starts_with("socks") && p.username().is_empty());
        anyhow::ensure!(tor, "it connects, but YouTube Music isn't available where this proxy comes out. Try a server in another country.");
        log::info!("proxy test: this exit isn't offered YouTube Music; the app switches exits by itself");
    }
    Ok(took)
}

/// The usual ways a proxy fails, said plainly.
fn plain(e: reqwest::Error, proxy: Option<&url::Url>) -> String {
    let mut chain = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        chain += &format!(": {s}");
        src = s.source();
    }
    let chain = chain.to_lowercase();
    let at = proxy.map(|p| format!("{}:{}", p.host_str().unwrap_or_default(), p.port_or_known_default().unwrap_or(0))).unwrap_or_default();
    if chain.contains("10061") || chain.contains("refused") {
        crate::tr!("settings-proxy-not-answering", address = at)
    } else if e.is_timeout() || chain.contains("timed out") {
        crate::tr!("settings-proxy-timed-out").to_owned()
    } else if chain.contains("407") || chain.contains("authentication") || chain.contains("auth") {
        crate::tr!("settings-proxy-sign-in-refused").to_owned()
    } else if chain.contains("dns") || chain.contains("resolve") || chain.contains("11001") {
        crate::tr!("settings-proxy-not-found").to_owned()
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn imported_profile_matches_running_bytes_without_a_startup_summary() {
        use base64::Engine;

        let key = base64::engine::general_purpose::STANDARD.encode([42; 32]);
        let text = format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 10.5.0.2/32\nDNS = 10.5.0.1\n\
             [Peer]\nPublicKey = {key}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 192.0.2.1:51820\n"
        ).into_bytes();
        let import = crate::wireguard::Profile::parse(text.clone());
        #[cfg(windows)]
        let import = import.await;
        let selected = Setting::WireGuard(Some(import.expect("valid test profile")));
        let running = Setting::WireGuard(None);
        assert!(selected.matches_running(&running, Some(&text)), "the same profile must not require a restart");
        assert!(!selected.matches_running(&running, None), "no profile was running");
        let changed = std::str::from_utf8(&text).unwrap().replace("DNS = 10.5.0.1", "DNS = 10.5.0.3");
        assert!(!selected.matches_running(&running, Some(changed.as_bytes())), "a DNS change requires a restart");
    }

    #[test]
    fn a_damaged_proxy_marker_never_selects_system() {
        let dir = std::env::temp_dir().join(format!("ytm-proxy-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        assert!(matches!(load(&dir, || Ok(None)), Ok(Saved::Other(Setting::System))));
        assert!(load(&dir, || Ok(Some(Vec::new()))).is_err());
        let inaccessible = load(&dir, || anyhow::bail!("credential store inaccessible"));
        if cfg!(windows) {
            assert!(matches!(inaccessible, Ok(Saved::Other(Setting::System))));
        } else {
            assert!(inaccessible.is_err());
        }
        let marker = dir.join("proxy");
        std::fs::create_dir(&marker).unwrap();
        assert!(load(&dir, || Ok(None)).is_err());
        std::fs::remove_dir(&marker).unwrap();
        for broken in [&b""[..], b"wireg", b"\xff"] {
            std::fs::write(&marker, broken).unwrap();
            assert!(load(&dir, || Ok(None)).is_err());
        }
        write_mode(&dir, "wireguard").unwrap();
        let before = std::fs::File::open(&marker).unwrap();
        write_mode(&dir, "off").unwrap();
        assert!(matches!(load(&dir, || anyhow::bail!("must not need Keychain")), Ok(Saved::Other(Setting::Off))));
        let old = std::io::read_to_string(before).unwrap();
        assert_eq!(old, "wireguard");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn downloader_cannot_inherit_mixed_case_proxy_overrides() {
        let mut cmd = std::process::Command::new("/usr/bin/env");
        cmd.env_clear()
            .env("No_Proxy", ".youtube.com")
            .env("nO_pRoXy", "*")
            .env("Https_Proxy", "http://unrelated.invalid:3128")
            .env("YTM_TEST_KEEP", "yes");
        ytdlp_env_for(&mut cmd, &Setting::WireGuard(None));
        let env = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
        assert!(!env.lines().any(|line| line.to_ascii_lowercase().starts_with("no_proxy=")));
        assert!(!env.contains("unrelated.invalid"));
        assert!(env.lines().any(|line| line == "https_proxy=http://127.0.0.1:0/"));
        assert!(env.lines().any(|line| line == "YTM_TEST_KEEP=yes"));
    }

    #[test]
    fn authenticated_custom_child_gets_only_the_relay() {
        for scheme in ["http", "https", "socks5h"] {
            let custom = Setting::Custom(format!("{scheme}://fixture:example@upstream.invalid:8100"));
            assert_eq!(child_setting(&custom, None, Some(3100)).unwrap(), "http://127.0.0.1:3100");
            assert!(child_setting(&custom, None, None).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn wireguard_child_handoff_requires_the_authenticated_loopback_and_relay() {
        let setting = Setting::WireGuard(None);
        let upstream = url::Url::parse("socks5h://fixture:example@127.0.0.1:3100/").unwrap();
        let handoff = child_setting(&setting, Some(&upstream), Some(3101)).unwrap();
        assert_eq!(decode_child(Ok(handoff.clone())), (setting.clone(), Some(upstream), Some(3101)));
        for broken in [handoff.replace(" 3101", ""), handoff.replace(" 3101", " 0"), handoff.replace("127.0.0.1", "192.0.2.1")] {
            assert_eq!(decode_child(Ok(broken)), (setting.clone(), None, None));
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn wireguard_distinguishes_missing_unreadable_and_invalid_profiles() {
        use crate::wireguard::{Status, Tunnel};
        assert_eq!(saved_wireguard_profile(Ok(None)), Err(Status::MissingProfile));
        assert_eq!(saved_wireguard_profile(Err(anyhow::anyhow!("unavailable"))), Err(Status::CredentialStore));
        let tunnel = Tunnel::start(b"[Interface]\n".to_vec(), || {}).unwrap();
        tunnel.wait_for(Status::InvalidProfile).await;
    }

    #[tokio::test]
    async fn relay_sends_percent_decoded_proxy_credentials() {
        use base64::Engine;
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = parse(&format!("http://f+%26:p+&%25@{}", upstream.local_addr().unwrap())).unwrap();
        let client = async {
            let mut sock = TcpStream::connect(relay.local_addr().unwrap()).await.unwrap();
            sock.write_all(b"CONNECT remote.invalid:443 HTTP/1.1\r\n\r\n").await.unwrap();
            sock.shutdown().await.unwrap();
            let mut response = Vec::new();
            sock.read_to_end(&mut response).await.unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200 "));
        };
        let service = async {
            relay_one(&mut relay.accept().await.unwrap().0, &proxy).await.unwrap();
        };
        let peer = async {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(sock.read_u8().await.unwrap());
            }
            let auth = std::str::from_utf8(&head).unwrap().lines()
                .find_map(|line| line.strip_prefix("Proxy-Authorization: Basic ")).unwrap();
            assert!(base64::engine::general_purpose::STANDARD.decode(auth).unwrap() == b"f+&:p+&%");
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
        };
        tokio::time::timeout(CONNECT, async { tokio::join!(client, service, peer); }).await.unwrap();
    }

    #[tokio::test]
    async fn wireguard_with_engine_down_does_not_connect_directly() {
        assert_wireguard_does_not_connect_directly().await;
    }

    async fn assert_wireguard_does_not_connect_directly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let client = apply_with(reqwest::Client::builder(), &Setting::WireGuard(None))
            .timeout(CONNECT)
            .build()
            .unwrap();
        tokio::select! {
            biased;
            direct = listener.accept() => panic!("WireGuard opened a direct connection: {:?}", direct.unwrap().1),
            result = client.get(url).send() => assert!(result.unwrap_err().is_connect()),
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires the Windows ytmuwg-testpeer executable"]
    async fn wireguard_windows_helper_routes_http_and_fails_closed() {
        use crate::wireguard::{Status, Tunnel};
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Command, Stdio};

        struct Peer(Child);
        impl Drop for Peer {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let exe = std::env::var_os("YTM_TEST_WIREGUARD_PEER").expect("path to ytmuwg-testpeer");
        let mut peer = Peer(Command::new(exe).arg("-stdio")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
        let mut output = BufReader::new(peer.0.stdout.take().unwrap());
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut line = Vec::new();
            let result = output.read_until(b'\n', &mut line).ok()
                .and_then(|_| serde_json::from_slice::<String>(&line).ok());
            let _ = send.send(result);
        });
        let profile = receive.recv_timeout(CONNECT).expect("test peer did not reply")
            .expect("test peer did not return a profile").into_bytes();
        let absent = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()).join("missing.exe");
        let blocked = Tunnel::start_with(profile.clone(), absent, || {}).unwrap();
        blocked.wait_for(Status::Unavailable).await;
        drop(blocked);
        assert_wireguard_does_not_connect_directly().await;

        let tunnel = Tunnel::start(profile, || {}).unwrap();
        tunnel.wait_for(Status::Ready).await;
        assert!(TUNNEL.set(tunnel.url.clone()).is_ok());
        let client = apply_with(reqwest::Client::builder(), &Setting::WireGuard(None))
            .timeout(CONNECT).build().unwrap();
        let through_tunnel = || async {
            let response = client.get("http://fixture.test/").send().await.unwrap().error_for_status().unwrap();
            assert_eq!(response.text().await.unwrap(), "through-tunnel");
        };
        through_tunnel().await;
        tunnel.assert_wrong_listener_gets_no_socks_data().await;
        tunnel.kill_helper();
        tunnel.wait_for(Status::Unavailable).await;
        assert_wireguard_does_not_connect_directly().await;
        tunnel.wait_for(Status::Ready).await;
        through_tunnel().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires a running ytmuwg-testpeer"]
    async fn wireguard_http_uses_tunnel_dns_and_transport() {
        let path = std::env::var_os("YTM_TEST_WIREGUARD_PROFILE").expect("path to testpeer's client.conf");
        let profile = crate::wireguard::Profile::read(Path::new(&path)).unwrap();
        assert!(TUNNEL.set(profile.start().expect("engine did not start")).is_ok());
        let result = apply_with(reqwest::Client::builder(), &Setting::WireGuard(Some(profile)))
            .timeout(CONNECT)
            .build()
            .unwrap()
            .get("http://fixture.test/")
            .send()
            .await;
        let result = match result {
            Ok(r) => r.error_for_status().unwrap().text().await,
            Err(e) => Err(e),
        };
        crate::wireguard::stop();
        assert_eq!(result.unwrap(), "through-tunnel");
    }

    /// A line where finding YouTube's servers takes 6 s (#777): the client waits for it
    /// rather than give up on the first contact. Time is paused, so the wait is instant.
    #[tokio::test(start_paused = true)]
    async fn a_slow_first_contact_is_waited_for() {
        struct Slow;
        impl reqwest::dns::Resolve for Slow {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    Err("looked up".into())
                })
            }
        }
        let http = waits(reqwest::Client::builder().no_proxy().dns_resolver(std::sync::Arc::new(Slow))).build().unwrap();
        let e = http.get("http://music.youtube.test/").send().await.unwrap_err();
        let chain = format!("{:?}", anyhow::Error::new(e));
        assert!(chain.contains("looked up"), "{chain}");
    }

    #[test]
    fn parses_proxy_addresses() {
        assert_eq!(parse("127.0.0.1:8080").unwrap().as_str(), "http://127.0.0.1:8080/");
        assert_eq!(parse("socks5://u:p@10.0.0.2:1080").unwrap().username(), "u");
        let why = |s: &str| parse(s).unwrap_err().downcast::<BadAddress>().unwrap();
        assert_eq!(why("ftp://x:1"), BadAddress::Scheme);
        assert_eq!(why("http://"), BadAddress::NotOne);
        assert_eq!(why("not a url at all"), BadAddress::NotOne);
        assert_eq!(why("socks5://"), BadAddress::NoHost);
        let u = parse("http://me:secret@host:3128").unwrap();
        assert_eq!(redact(&u), "http://me:•••@host:3128");
    }

    #[test]
    fn socks5_sends_ip_addresses_as_addresses() {
        assert_eq!(socks5_connect("10.0.0.2", 443), [5, 1, 0, 1, 10, 0, 0, 2, 1, 187]);
        let v6 = [5, 1, 0, 4, 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 187];
        assert_eq!(socks5_connect("2001:db8::1", 443), v6);
        assert_eq!(socks5_connect("[2001:db8::1]", 443), v6);
        let mut name = vec![5, 1, 0, 3, 11];
        name.extend(b"example.com");
        name.extend([1, 187]);
        assert_eq!(socks5_connect("example.com", 443), name);
    }
}
