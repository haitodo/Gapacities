fn main() {
    let src = sqlite3mc_src::source_dir();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let mut build = cc::Build::new();
    build
        .file(src.join(sqlite3mc_src::SOURCE_FILE))
        .include(src)
        .define("SQLITE_THREADSAFE", "1")
        .define("SQLITE_ENABLE_FTS5", "1")
        .define("SQLITE_TEMP_STORE", "3")
        .define("SQLITE_DEFAULT_FOREIGN_KEYS", "1")
        .define("SQLITE_DQS", "0")
        .define("SQLITE_OMIT_LOAD_EXTENSION", "1")
        .define("SQLITE_TRUSTED_SCHEMA", "0")
        .define("SQLITE_SECURE_DELETE", "1")
        .define("HAVE_CIPHER_AES_128_CBC", "0")
        .define("HAVE_CIPHER_AES_256_CBC", "0")
        .define("HAVE_CIPHER_SQLCIPHER", "0")
        .define("HAVE_CIPHER_RC4", "0")
        .define("HAVE_CIPHER_ASCON128", "0")
        .define("HAVE_CIPHER_AEGIS", "0")
        .flag_if_supported("/guard:cf")
        .flag_if_supported("/bigobj")
        .warnings(false);

    if target_os == "android" || target_os == "linux" {
        build
            .flag_if_supported("-fstack-protector-strong")
            .define("_FORTIFY_SOURCE", "2");
        if target_arch == "aarch64" {
            // Enable ARMv8.3 Pointer Authentication + Branch Target Identification on Android ARM64
            build.flag_if_supported("-mbranch-protection=standard");
        }
    }

    build.compile("sqlite3");

    if target_os == "windows" {
        println!("cargo:rustc-link-lib=bcrypt");
        println!("cargo:rustc-link-lib=ncrypt");
    }

    println!("cargo:rerun-if-changed=build.rs");
}
