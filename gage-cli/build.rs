//! Gives the program the system that it is built for, and on Windows its
//! icon, its name as Windows shows it in Task Manager, and a manifest. The manifest asks for the present look of
//! dialogs, which lets their buttons have other text. The tray needs it.

use std::env;
use std::io;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0" processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=../assets/gage.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // What the files of a release are named for, for `gage upgrade`.
    let target = env::var("TARGET").map_err(io::Error::other)?;
    println!("cargo:rustc-env=GAGE_TARGET={target}");
    // The compiler of resources is there only on Windows.
    if !cfg!(windows) || env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }
    winresource::WindowsResource::new()
        .set_icon("../assets/gage.ico")
        .set("ProductName", "Gage")
        .set("FileDescription", "Gage")
        .set("CompanyName", "Gage")
        .set("OriginalFilename", "gage.exe")
        .set_manifest(MANIFEST)
        .compile()
}
