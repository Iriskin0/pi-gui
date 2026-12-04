use std::path::PathBuf;

/// The app's icon on Windows lives in the exe, as a resource: Explorer, the
/// taskbar and Alt+Tab take it from there, and the window draws no title bar to
/// put one in. `resources/windows/pi-gpui.ico` is committed, like the macOS
/// `.icns`; it is the Linux icon at every size Windows asks for.
fn main() {
    println!("cargo:rerun-if-changed=resources/windows/pi-gpui.ico");

    #[cfg(windows)]
    {
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
        let icon = manifest.join("resources/windows/pi-gpui.ico");
        // `rc.exe` reads the icon name relative to the directory it runs in, so
        // the resource script is generated with the full path — escaped, because
        // backslashes are escapes in a resource script.
        let script = PathBuf::from(std::env::var("OUT_DIR").expect("out dir")).join("pi-gpui.rc");
        let icon = icon.display().to_string().replace('\\', "\\\\");
        std::fs::write(&script, format!("1 ICON \"{icon}\"\n"))
            .expect("write the resource script");
        // The icon is cosmetic: a build without a resource compiler still works,
        // it just shows the generic Windows icon, and says so.
        if let Err(result) =
            embed_resource::compile(&script, embed_resource::NONE).manifest_optional()
        {
            println!("cargo:warning=could not embed the app icon: {result}");
        }
    }
}
