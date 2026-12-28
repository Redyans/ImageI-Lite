use std::{env, fs, path::PathBuf, process::Command};

#[path = "quick/build.rs"]
mod quick_build;
#[path = "shell/build.rs"]
mod shell_build;

fn main() {
    println!("cargo:rerun-if-changed=assets/imagei.ico");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkVerBinPath");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "Build Image I Lite with the Windows MSVC toolchain"
    );
    println!("cargo:rerun-if-changed=shell/channel.h");
    quick_build::build();
    shell_build::build();
    println!("cargo:rerun-if-changed=src/video/keyframe.cpp");
    println!("cargo:rerun-if-changed=src/office/draw.cpp");
    println!("cargo:rerun-if-changed=src/platform/media.cpp");
    cc::Build::new()
        .cpp(true)
        .file("src/platform/media.cpp")
        .file("src/office/draw.cpp")
        .file("src/video/keyframe.cpp")
        .flag("/std:c++20")
        .flag("/EHsc")
        .flag("/utf-8")
        .flag("/bigobj")
        .compile("imagei_media");
    for lib in [
        "windowsapp",
        "windowscodecs",
        "d2d1",
        "d3d11",
        "shlwapi",
        "shcore",
        "ole32",
        "shell32",
        "gdi32",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numeric = format!("{},0", version.replace('.', ","));
    let resources = format!(
        r#"#pragma code_page(65001)
1 ICON "imagei.ico"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Image I Lite - Offline Image Viewer\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "InternalName", "imagei_lite\0"
            VALUE "OriginalFilename", "ImageI-Lite.exe\0"
            VALUE "ProductName", "Image I Lite\0"
            VALUE "ProductVersion", "{version}\0"
            VALUE "CompanyName", "Redyans\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    let source = out.join("imagei.rc");
    let resource = out.join("imagei.res");
    fs::write(&source, resources).expect("write Windows resource script");
    let assets = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let status = Command::new(find_rc())
        .args(["/nologo", "/i"])
        .arg(assets)
        .arg(format!("/fo{}", resource.display()))
        .arg(source)
        .status()
        .expect("Run Windows SDK rc.exe. Install the Windows SDK or set RC to its full path.");
    assert!(status.success(), "Windows icon resource compilation failed");
    println!("cargo:rustc-link-arg={}", resource.display());
}

fn find_rc() -> PathBuf {
    if let Some(path) = env::var_os("RC") {
        return path.into();
    }
    let arch = match env::var("TARGET").unwrap_or_default().as_str() {
        host if host.starts_with("aarch64") => "arm64",
        host if host.starts_with("i686") => "x86",
        _ => "x64",
    };
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let candidate = PathBuf::from(bin).join(arch).join("rc.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:/Program Files (x86)".into()),
            )
            .join("Windows Kits/10")
        });
    let mut versions: Vec<_> = fs::read_dir(sdk.join("bin"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .starts_with("10.")
        })
        .collect();
    versions.sort();
    for bin in versions.into_iter().rev() {
        let candidate = bin.join(arch).join("rc.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    "rc.exe".into()
}
