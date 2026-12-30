fn main() {
    println!("cargo:rerun-if-changed=../../ui");
    // The video encoder silently leaves out its fast parts without it.
    if std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "x86_64") && std::process::Command::new("nasm").arg("-v").output().is_err() {
        println!("cargo:warning=nasm is not on the PATH: exporting video will be several times slower");
    }
    #[cfg(feature = "desktop")]
    tauri_build::build();
    // An agent starts this program for every session and mostly needs no window, no network and no graphics.
    // Their libraries take longer to load than everything else, so Windows gets them when they are first used.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        for dll in ["user32", "shell32", "combase", "ole32", "oleaut32", "comctl32", "dwmapi", "gdi32", "shlwapi", "msimg32", "imm32", "opengl32", "setupapi", "advapi32", "api-ms-win-core-winrt-error-l1-1-0"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        // Not every build uses all of them.
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
    }
}
