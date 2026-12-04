//! Embeds the program icon (assets/goggles-stream.rc) when building for Windows.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/goggles-stream.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("embedding the program icon (the Windows SDK's rc.exe is needed)");
    }
}
