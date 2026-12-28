pub fn build() {
    for file in [
        "quick.cpp",
        "reader.h",
        "reader_view.h",
        "archive.h",
        "archive_worker.h",
        "../shell/channel.h",
    ] {
        println!("cargo:rerun-if-changed=quick/{file}");
    }
    cc::Build::new()
        .cpp(true)
        .file("quick/quick.cpp")
        .flag("/std:c++17")
        .flag("/utf-8")
        .flag("/EHsc")
        .flag("/permissive-")
        .flag("/Zc:__cplusplus")
        .compile("imagei_quick");
    for lib in [
        "user32", "gdi32", "shell32", "msimg32", "ole32", "oleaut32", "uuid", "advapi32",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
