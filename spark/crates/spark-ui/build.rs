fn main() {
    println!("cargo:rerun-if-changed=release-version.txt");
    println!(
        "cargo:rustc-env=SPARK233_RELEASE_VERSION={}",
        include_str!("release-version.txt").trim()
    );
    println!("cargo:rerun-if-changed=native/Effect.cpp");
    println!("cargo:rerun-if-changed=native/GlassHost.cpp");
    println!("cargo:rerun-if-changed=native/GlassScene.h");
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .define("_SILENCE_EXPERIMENTAL_COROUTINE_DEPRECATION_WARNINGS", None)
        .flag("/EHsc")
        .flag("/utf-8")
        .file("native/Effect.cpp")
        .file("native/GlassHost.cpp")
        .compile("pane_glass_effect");
    println!("cargo:rustc-link-lib=windowsapp");
    println!("cargo:rustc-link-lib=dxguid");
    println!("cargo:rustc-link-lib=coremessaging");
    println!("cargo:rustc-link-lib=comctl32");
    println!("cargo:rustc-link-lib=dwmapi");
}
