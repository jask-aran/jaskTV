// Builds native/jp.c (the player's FFmpeg engine) for Windows against FFmpeg's shared build: headers and import
// libraries from FFMPEG_DIR (default: the build in C:\Users\jaska\jaskTV-build\ffmpeg). The DLLs ship beside the exe.
//
// With DECKARD_FFMPEG_DIR set (a Deckard FFmpeg build: include\, imports\ or lib\, bin\; see tools/deckard-ffmpeg.ps1)
// it also builds, into the target folder beside jasktv.exe:
// - jasktv-jp-deckard.dll: the same jp.c against Deckard's FFmpeg, which the app loads with JASKTV_FFMPEG=deckard;
// - jasktv-jp-stock.dll: jp.c against the stock FFmpeg again, so jpbench can load either engine the same way;
// - jpbench.exe (native/jpbench.c): times opening and decoding one file with each engine.
use rune_i18n::codegen::{Options, generate_with};
use std::path::{Path, PathBuf};

const FFMPEG_LIBS: [&str; 5] = ["avformat", "avcodec", "avutil", "swresample", "avfilter"];

fn main() {
    // Every target, browser included, carries all five languages: no runtime fetch or fallback HTTP request.
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    generate_with(Path::new("i18n"), &out, Options::new().with_icu(true).with_later(false)).expect("generate the i18n catalogue");
    println!("cargo:rerun-if-changed=native/jp.c");
    println!("cargo:rerun-if-changed=native/jpbench.c");
    println!("cargo:rerun-if-changed=native/sound.c");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=DECKARD_FFMPEG_DIR");
    // `engine`: this platform has a player engine of its own behind backend::Backend (Windows: FFmpeg, video.rs;
    // Android: Media3 ExoPlayer, exo.rs + ExoHost.kt). Elsewhere the player plays the server's stream with rune::Player.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    println!("cargo::rustc-check-cfg=cfg(engine)");
    if os == "windows" || os == "android" || os == "macos" || std::env::var_os("CARGO_FEATURE_MPV").is_some() { println!("cargo:rustc-cfg=engine"); }
    // `linked`: it works with the account's other devices (devices.rs), as every app with a core of its own does. The
    // website's screens do too, with each other (demo.rs).
    println!("cargo::rustc-check-cfg=cfg(linked)");
    // Linux compiles it for the tests, where there are none unless a test says so (devices::linked).
    if os == "windows" || os == "android" || os == "linux" || os == "macos" || std::env::var_os("CARGO_FEATURE_DEMO").is_some() { println!("cargo:rustc-cfg=linked"); }
    println!("cargo:rerun-if-env-changed=MPV_DIR");
    if os == "macos" || std::env::var_os("CARGO_FEATURE_MPV").is_some() {
        // libmpv (Homebrew's `mpv`), which mac.rs declares by hand: MPV_DIR/lib, default /opt/homebrew.
        let dir = std::env::var("MPV_DIR").unwrap_or_else(|_| "/opt/homebrew".into());
        println!("cargo:rustc-link-search=native={dir}/lib");
        println!("cargo:rustc-link-lib=dylib=mpv");
        return;
    }
    if os != "windows" { return; }
    println!("cargo:rerun-if-changed=assets/jasktv.ico");
    // Windows' newer heap, for programs that ask: the older one keeps what was freed in the gaps between what wasn't.
    winresource::WindowsResource::new().set_icon("assets/jasktv.ico")
        // What Task Manager, the list of what starts with Windows and its warnings call it.
        .set("ProductName", "zedTV").set("FileDescription", "zedTV").set("InternalName", "zedTV").set("OriginalFilename", "zedTV.exe").set("CompanyName", "zedTV")
        .set_manifest(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings><heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType></windowsSettings>
  </application>
</assembly>"#)
        .compile_for("jasktv").expect("embed the zedTV icon");
    let dir = std::env::var("FFMPEG_DIR").unwrap_or_else(|_| r"C:\Users\jaska\jaskTV-build\ffmpeg\ffmpeg-n8.1-latest-win64-gpl-shared-8.1".into());
    cc::Build::new().file("native/jp.c").file("native/sound.c").include(format!("{dir}/include")).opt_level(2).warnings(false).compile("jp");
    // Loaded by the first film, not by the app that sits by the clock (tray.rs). The import libraries FFmpeg comes with are
    // of a kind that can't be put off, so they're made again from its lists of what's exported.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let out = std::env::var("OUT_DIR").unwrap();
        for (lib, version) in FFMPEG_LIBS.iter().zip(["62", "62", "60", "6", "11"]) {
            let mut make = cc::windows_registry::find(&std::env::var("TARGET").unwrap(), "lib.exe").expect("the MSVC librarian");
            let done = make.args(["/nologo", "/machine:x64"]).arg(format!("/def:{dir}/lib/{lib}-{version}.def")).arg(format!("/name:{lib}-{version}.dll")).arg(format!("/out:{out}/{lib}.lib")).status();
            assert!(done.is_ok_and(|s| s.success()), "making {lib}.lib");
            println!("cargo:rustc-link-arg=/DELAYLOAD:{lib}-{version}.dll");
        }
        println!("cargo:rustc-link-arg=delayimp.lib");
        println!("cargo:rustc-link-search=native={out}");
    }
    println!("cargo:rustc-link-search=native={dir}/lib");
    for lib in FFMPEG_LIBS.iter().chain(&["d3d11"]) { println!("cargo:rustc-link-lib={lib}"); }

    if let Ok(deckard) = std::env::var("DECKARD_FFMPEG_DIR") {
        // OUT_DIR is target\<profile>\build\jasktv-<hash>\out; the exe goes in target\<profile>.
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let target = out.ancestors().nth(3).expect("target folder").to_path_buf();
        build("jasktv-jp-deckard", &["native/jp.c"], Some(&deckard), true, &out, &target);
        build("jasktv-jp-stock", &["native/jp.c"], Some(&dir), true, &out, &target);
        build("jpbench", &["native/jpbench.c"], None, false, &out, &target);
    }
}

/// Compiles `files` into `<target>\<name>.dll` (an engine, linked to the FFmpeg in `ffmpeg`) or `<name>.exe`.
fn build(name: &str, files: &[&str], ffmpeg: Option<&str>, dll: bool, out: &Path, target: &Path) {
    let tool = cc::Build::new().opt_level(2).get_compiler();
    let file = target.join(format!("{name}.{}", if dll { "dll" } else { "exe" }));
    // Deckard's MSVC build puts its import libraries in imports\, BtbN's in lib\.
    let libs = ffmpeg.map(|d| { let i = Path::new(d).join("imports"); if i.is_dir() { i } else { Path::new(d).join("lib") } });
    let include = ffmpeg.map(|d| Path::new(d).join("include"));
    let mut cmd = tool.to_command();
    if tool.is_like_msvc() {
        if dll { cmd.arg("/LD"); }
        if let Some(i) = &include { cmd.arg(format!("/I{}", i.display())); }
        cmd.args(files).arg(format!("/Fe{}", file.display())).arg(format!("/Fo{}\\", out.display())).arg("/link");
        if dll { cmd.arg(format!("/IMPLIB:{}", out.join(format!("{name}.lib")).display())); }
        if let Some(l) = &libs { cmd.arg(format!("/LIBPATH:{}", l.display())); for lib in FFMPEG_LIBS { cmd.arg(format!("{lib}.lib")); } }
        cmd.args(["d3d11.lib", "user32.lib"]);
    } else {
        if dll { cmd.arg("-shared"); }
        if let Some(i) = &include { cmd.arg(format!("-I{}", i.display())); }
        cmd.args(files).arg("-o").arg(&file);
        if let Some(l) = &libs { cmd.arg(format!("-L{}", l.display())); for lib in FFMPEG_LIBS { cmd.arg(format!("-l{lib}")); } }
        cmd.args(["-ld3d11", "-luser32"]);
    }
    let status = cmd.status().unwrap_or_else(|e| panic!("run the C compiler for {name}: {e}"));
    assert!(status.success(), "building {} failed ({status})", file.display());
}
