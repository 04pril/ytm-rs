// Embed the app icon into the Windows executable (Explorer, taskbar, shortcuts).
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    theme_covers();
    theme_presets();
    locales();
    lastfm_key();
    // Recognize song's Core Audio tap is macOS 14.2 on: weakly, so the app still starts on
    // older macOS, which it checks before tapping.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,CoreAudio");
        macos_network();
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_network();
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            // Export `RTSSHooksCompatibility` from the executable so RTSS can read it.
            println!("cargo:rustc-link-arg=/EXPORT:RTSSHooksCompatibility,DATA");
        }
        winresource::WindowsResource::new()
            .set_icon("assets/icon/icon.ico")
            .set_manifest(MANIFEST)
            .compile()
            .expect("failed to embed Windows icon");
    }
}

fn windows_network() {
    use std::{env, path::PathBuf, process::Command};

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "amd64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "386",
        _ => panic!("unsupported Windows architecture"),
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let helper = out.join("ytm-rs-wireguard.exe");
    println!("cargo:rerun-if-changed=vendor/wireguard");
    let status = Command::new("go")
        .current_dir("vendor/wireguard")
        .env("GOOS", "windows")
        .env("GOARCH", arch)
        .env("CGO_ENABLED", "0")
        .env("GOWORK", "off")
        .args(["build", "-mod=readonly", "-trimpath", "-o"])
        .arg(&helper)
        .arg(".")
        .status()
        .expect("Windows builds need Go on PATH to build the WireGuard helper");
    assert!(status.success(), "could not build the Windows WireGuard helper: {status}");

    let profile_dir = out.ancestors().find(|dir| dir.ends_with("build"))
        .and_then(std::path::Path::parent).expect("Cargo target profile directory");
    let sidecar = profile_dir.join(helper.file_name().unwrap());
    std::fs::copy(&helper, &sidecar)
        .expect("could not put the WireGuard helper next to the Windows app");
    println!("cargo:rustc-env=YTM_BUILD_WIREGUARD_HELPER={}", sidecar.display());
}

fn macos_network() {
    use std::{env, path::PathBuf, process::Command};

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "amd64",
        _ => panic!("unsupported macOS architecture"),
    };
    let archive = out.join("libytmuwg.a");
    println!("cargo:rerun-if-changed=vendor/wireguard");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let ok = Command::new("go")
        .current_dir("vendor/wireguard")
        .env("GOOS", "darwin")
        .env("GOARCH", arch)
        .env("CGO_ENABLED", "1")
        .env("GOWORK", "off")
        .args(["build", "-mod=readonly", "-trimpath", "-buildmode=c-archive", "-o"])
        .arg(&archive)
        .arg(".")
        .status()
        .expect("macOS builds need Go to build the static WireGuard engine");
    assert!(ok.success(), "could not build the WireGuard engine: {ok}");

    println!("cargo:rerun-if-changed=src/webview_proxy.m");
    let object = out.join("webview_proxy.o");
    let target = env::var("TARGET").unwrap();
    let ok = Command::new("xcrun")
        .args(["clang", "-target", &target, "-fobjc-arc", "-c", "src/webview_proxy.m", "-o"])
        .arg(&object)
        .status()
        .expect("could not run the macOS SDK's clang");
    assert!(ok.success(), "could not build the WebKit proxy bridge: {ok}");
    println!("cargo:rustc-link-arg={}", object.display());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ytmuwg");
    println!("cargo:rustc-link-lib=framework=Network");
    println!("cargo:rustc-link-lib=framework=Security");
    println!("cargo:rustc-link-lib=framework=SystemConfiguration");
}

// The segment heap returns freed memory to the OS far more readily than the default
// NT heap, which keeps the resident footprint down after bursts (images, JSON).
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;

// The Last.fm API key and secret, from YTM_LASTFM_API_KEY and YTM_LASTFM_API_SECRET
// (GitHub secrets in release builds). They're XORed with random bytes made for this
// build, so neither is a plain string in the binary; src/lastfm.rs unmasks them. A
// build without them gets `None`, and Last.fm is off.
fn lastfm_key() {
    use std::hash::{BuildHasher, RandomState};
    println!("cargo:rerun-if-env-changed=YTM_LASTFM_API_KEY");
    println!("cargo:rerun-if-env-changed=YTM_LASTFM_API_SECRET");
    let var = |name| std::env::var(name).map(|v| v.trim().to_owned()).unwrap_or_default();
    let (key, secret) = (var("YTM_LASTFM_API_KEY"), var("YTM_LASTFM_API_SECRET"));
    let out = if key.is_empty() || secret.is_empty() {
        "None".to_owned()
    } else {
        // RandomState is seeded from the OS, so each build has its own pad.
        let seed = RandomState::new();
        let plain = format!("{key}\n{secret}").into_bytes();
        let pad: Vec<u8> = (0..plain.len()).map(|i| seed.hash_one(i) as u8).collect();
        let masked: Vec<u8> = plain.iter().zip(&pad).map(|(a, b)| a ^ b).collect();
        format!("Some((&{masked:?}, &{pad:?}))")
    };
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("lastfm_key.rs"), out).unwrap();
}

// Embed every theme (assets/themes/presets/<id>.json) as a table of id and text.
fn theme_presets() {
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/themes/presets");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    entries.sort();
    let mut out = String::from("&[\n");
    for p in entries {
        println!("cargo:rerun-if-changed={}", p.display());
        let id = p.file_stem().unwrap().to_string_lossy();
        out += &format!("    ({id:?}, include_str!({:?})),\n", p.display().to_string());
    }
    out += "]\n";
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("theme_presets.rs"), out).unwrap();
}

// Embed every theme preset's cover thumbnail (assets/themes/covers/<id>.jpg) as a
// table the settings page looks up by preset id.
fn theme_covers() {
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/themes/covers");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jpg")).collect())
        .unwrap_or_default();
    entries.sort();
    let mut out = String::from("&[\n");
    for p in entries {
        let id = p.file_stem().unwrap().to_string_lossy();
        out += &format!("    ({id:?}, include_bytes!({:?}).as_slice()),\n", p.display().to_string());
    }
    out += "]\n";
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("theme_covers.rs"), out).unwrap();
}

// Embed every language's files (locales/<lang>/*.ftl) as a table of language and texts.
// src/i18n.rs reads only the ones a run shows.
fn locales() {
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("locales");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut langs: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    langs.sort();
    let mut out = String::from("&[\n");
    for lang in langs {
        println!("cargo:rerun-if-changed={}", lang.display());
        let mut files: Vec<_> = std::fs::read_dir(&lang).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "ftl")).collect();
        files.sort();
        out += &format!("    ({:?}, &[\n", lang.file_name().unwrap().to_string_lossy());
        for p in files {
            println!("cargo:rerun-if-changed={}", p.display());
            out += &format!("        include_str!({:?}),\n", p.display().to_string());
        }
        out += "    ]),\n";
    }
    out += "]\n";
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("locales.rs"), out).unwrap();
}
