//! Windows build: embeds the program icon (assets/goggles-stream.rc) and delay-loads Media Foundation.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/goggles-stream.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("embedding the program icon (the Windows SDK's rc.exe is needed)");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Windows N editions have no mfplat.dll without the Media Feature Pack: loaded at start, it stopped
        // the app from starting at all, NVENC users included. mf.rs checks for it before its first call.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:mfplat.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
