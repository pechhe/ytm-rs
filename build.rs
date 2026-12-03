// Embed the app icon into the Windows executable (Explorer, taskbar, shortcuts).
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    theme_covers();
    theme_presets();
    lastfm_key();
    // Recognize song's Core Audio tap is macOS 14.2 on: weakly, so the app still starts on
    // older macOS, which it checks before tapping.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,CoreAudio");
    }
    println!("cargo::rustc-check-cfg=cfg(ytm_ai)");
    swift_ai();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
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

// Describe a smart playlist (src/ai.rs): the Swift bridge to Apple's on-device model
// (macos/ai/YtmAI.swift), built into a static library and linked in. Foundation Models is
// linked weakly, so the app still starts on macOS before 26, where the bridge says it's
// unavailable. Without a Swift compiler the app builds without it (`ytm_ai` unset).
fn swift_ai() {
    let src = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("macos/ai/YtmAI.swift");
    println!("cargo:rerun-if-changed={}", src.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        _ => return,
    };
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let lib = out.join("libytmai.a");
    // Swift concurrency is in the system from macOS 12, which the bridge needs.
    let built = std::process::Command::new("xcrun")
        .args(["swiftc", "-parse-as-library", "-emit-library", "-static", "-module-name", "YtmAI", "-O", "-target"])
        .arg(format!("{arch}-apple-macos12.0"))
        .arg(&src)
        .arg("-o")
        .arg(&lib)
        .status();
    if !built.is_ok_and(|s| s.success()) {
        println!("cargo:warning=building macos/ai/YtmAI.swift failed: Describe it (smart playlists) is left out");
        return;
    }
    let path = |args: &[&str]| {
        std::process::Command::new("xcrun").args(args).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let sdk = path(&["--show-sdk-path"]).unwrap_or_default();
    // The compatibility libraries Swift's objects ask for are beside the compiler.
    let toolchain = path(&["--find", "swiftc"]).and_then(|p| std::path::Path::new(&p).parent()?.parent().map(|d| d.join("lib/swift/macosx")));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ytmai");
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    if let Some(t) = toolchain {
        println!("cargo:rustc-link-search=native={}", t.display());
    }
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,FoundationModels");
    // macOS 11 lacks this runtime. The bridge starts no tasks before its macOS 26 check.
    println!("cargo:rustc-link-arg=-Wl,-weak-lswift_Concurrency");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-cfg=ytm_ai");
}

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
