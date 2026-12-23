//! Packs the player and its File Explorer add-on, which have to be built before,
//! into the setup program.

use std::path::PathBuf;

const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls"
 version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
</windowsSettings></application></assembly>"#;

fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    // target/<triple>/release/build/<package>/out
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (name, key) in [("mlv-player.exe", "PLAYER"), ("mlv_explorer.dll", "EXPLORER")] {
        let file = out.ancestors().map(|d| d.join(name)).find(|p| p.is_file());
        let file = file.unwrap_or_else(|| panic!("build {name} first, see README.md"));
        println!("cargo:rerun-if-changed={}", file.display());
        println!("cargo:rustc-env={key}={}", file.display());
    }
    println!("cargo:rerun-if-changed=../assets/icon.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("../assets/icon.ico").set_manifest(MANIFEST);
    r.set("ProductName", "MLV Player").set("FileDescription", "MLV Player Setup");
    r.compile().expect("Windows resources");
}
