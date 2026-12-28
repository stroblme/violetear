//! Generates the Kotlin bindings from the built library, on the host and never on the phone.
//!
//! `cargo run -p violetear-android --features cli --bin uniffi-bindgen -- \
//!     generate --library <path to libvioletear_android.so> --language kotlin --out-dir <dir>`

fn main() {
    uniffi::uniffi_bindgen_main()
}
