// Packages the APK: Rust (libtalaria.so, built by build.sh), Rune's Kotlin host, Talaria's own
// classes and Firebase Cloud Messaging. Run through android/build.sh, which passes the paths below.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}
rootProject.name = "talaria"
