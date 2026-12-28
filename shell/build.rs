//! Build the Explorer bridge separately and embed only its DLL into the viewer.
use std::{env, path::PathBuf};
pub fn build() {
    for file in [
        "build.rs",
        "provider.cpp",
        "channel.h",
        "probe.cpp",
        "exports.def",
    ] {
        println!("cargo:rerun-if-changed=shell/{file}");
    }
    let target = env::var("TARGET").unwrap();
    assert_eq!(
        target, "x86_64-pc-windows-msvc",
        "Explorer integration requires Win64 MSVC"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let shell = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("shell");
    let compiler = cc::windows_registry::find_tool(&target, "cl.exe")
        .expect("Install Microsoft Visual Studio C++ Build Tools and Windows SDK");
    for (name, source, dll) in [
        ("ImageIThumb.dll", "provider.cpp", true),
        ("ImageIProbe.exe", "probe.cpp", false),
    ] {
        if !dll && env::var("PROFILE").as_deref() == Ok("release") {
            continue;
        }
        let mut cl = compiler.to_command();
        cl.current_dir(&out).args([
            "/nologo",
            "/utf-8",
            "/O2",
            "/MT",
            "/std:c++17",
            "/W4",
            "/guard:cf",
            "/DUNICODE",
            "/D_UNICODE",
        ]);
        if dll {
            cl.arg("/LD");
        }
        cl.arg(shell.join(source)).arg(format!("/Fe{name}")).args([
            "/link",
            "/NOLOGO",
            "/Brepro",
            "/GUARD:CF",
            "/DYNAMICBASE",
            "/NXCOMPAT",
            "/OPT:REF",
            "/OPT:ICF",
            "advapi32.lib",
            "ole32.lib",
            "gdi32.lib",
            "uuid.lib",
        ]);
        if dll {
            cl.arg(format!("/DEF:{}", shell.join("exports.def").display()));
        }
        assert!(
            cl.status().expect("run x64 MSVC compiler").success(),
            "Failed to build {name}"
        );
    }
}
