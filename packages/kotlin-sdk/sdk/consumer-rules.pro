# Keep JNI-facing classes: the native library resolves these by name from
# Rust (FindClass / GetMethodID), so R8 must not rename or strip them.
-keep class org.dashfoundation.dashsdk.ffi.** { *; }

# WalletStorage uses Preferences DataStore, whose bundled protobuf-lite runtime looks
# message fields up by name. The Android artifacts of DataStore 1.1.6 lack this rule,
# which 1.0.0 and the JVM artifact carry.
-keepclassmembers class * extends androidx.datastore.preferences.protobuf.GeneratedMessageLite {
    <fields>;
}
