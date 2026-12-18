// Builds native/jp.c (the player's FFmpeg engine) for Windows against FFmpeg's shared build: headers and import
// libraries from FFMPEG_DIR (default: the build in C:\Users\jaska\jaskTV-build\ffmpeg). The DLLs ship beside the exe.
fn main() {
    println!("cargo:rerun-if-changed=native/jp.c");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    // `engine`: this platform has a player engine of its own behind backend::Backend (Windows: FFmpeg, video.rs;
    // Android: libmpv, mpv.rs). Elsewhere the player plays the server's stream with rune::Player.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    println!("cargo::rustc-check-cfg=cfg(engine)");
    if os == "windows" || os == "android" { println!("cargo:rustc-cfg=engine"); }
    if os != "windows" { return; }
    println!("cargo:rerun-if-changed=assets/jasktv.ico");
    winresource::WindowsResource::new().set_icon("assets/jasktv.ico")
        .compile_for("jasktv").expect("embed the jaskTV icon");
    let dir = std::env::var("FFMPEG_DIR").unwrap_or_else(|_| r"C:\Users\jaska\jaskTV-build\ffmpeg\ffmpeg-n8.1-latest-win64-gpl-shared-8.1".into());
    cc::Build::new().file("native/jp.c").include(format!(r"{dir}\include")).opt_level(2).warnings(false).compile("jp");
    println!(r"cargo:rustc-link-search=native={dir}\lib");
    for lib in ["avformat", "avcodec", "avutil", "swresample", "avfilter", "d3d11"] { println!("cargo:rustc-link-lib={lib}"); }
}
