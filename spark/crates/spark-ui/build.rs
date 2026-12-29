fn main() {
    // GPUI registers its Windows class with icon resource 1. Keep the icon
    // shared with PixelPerch without inheriting the host's package manifest.
    println!("cargo:rerun-if-changed=../../../res/pixelperch.ico");
    println!("cargo:rerun-if-changed=../../../res/spark-ui.rc");
    embed_resource::compile_for("../../../res/spark-ui.rc", ["spark-ui"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed the PixelPerch window icon");

    // Unoptimized GPUI builds keep large view and button temporaries on the
    // main thread. Rendering the hidden screenshot window at startup can
    // exceed MSVC's 1 MiB stack. Reserve more space without precommitting it.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("OPT_LEVEL").as_deref() == Ok("0")
    {
        println!("cargo:rustc-link-arg-bin=spark-ui=/STACK:8388608");
    }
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
