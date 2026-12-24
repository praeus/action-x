fn main() {
    copy_android_cxx_shared();
    tauri_build::build()
}

/// llama.cpp is built against the shared C++ runtime on Android, and the
/// prebuilt sherpa-onnx libraries need it too, so `libc++_shared.so` must ship
/// in the APK next to our library. Copy it from the NDK into the Android
/// project's jniLibs for the ABI being built.
fn copy_android_cxx_shared() {
    use std::{env, fs, path::PathBuf};

    println!("cargo:rerun-if-env-changed=NDK_HOME");
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_HOME");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    let target = env::var("TARGET").unwrap();
    let (triple, abi) = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => ("aarch64-linux-android", "arm64-v8a"),
        "arm" => ("arm-linux-androideabi", "armeabi-v7a"),
        "x86" => ("i686-linux-android", "x86"),
        "x86_64" => ("x86_64-linux-android", "x86_64"),
        other => panic!("unsupported Android architecture {other} ({target})"),
    };
    let ndk = env::var_os("NDK_HOME")
        .or_else(|| env::var_os("ANDROID_NDK_HOME"))
        .map(PathBuf::from)
        .expect("set NDK_HOME to the Android NDK");
    let prebuilt = ndk.join("toolchains/llvm/prebuilt");
    let host = fs::read_dir(&prebuilt)
        .expect("NDK has toolchains/llvm/prebuilt")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .expect("NDK has a prebuilt host toolchain");
    let source = host.join("sysroot/usr/lib").join(triple).join("libc++_shared.so");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dest_dir = manifest.join("gen/android/app/src/main/jniLibs").join(abi);
    if !manifest.join("gen/android").is_dir() {
        println!("cargo:warning=gen/android is missing; run `npm run tauri android init`");
        return;
    }
    fs::create_dir_all(&dest_dir).unwrap();
    fs::copy(&source, dest_dir.join("libc++_shared.so"))
        .unwrap_or_else(|e| panic!("copying {}: {e}", source.display()));
}
