// cargo builds the Rust core, and `app/build.gradle.kts` drives it.
plugins {
    alias(libs.plugins.android.application) apply false
    alias(libs.plugins.compose.compiler) apply false
}
