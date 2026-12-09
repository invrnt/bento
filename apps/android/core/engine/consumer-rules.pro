# The Rust engine: JNA binds native functions and callback structures by reflection, and the uniffi bindings
# (dev.bento.engine.ffi) declare the Structure fields and callback interfaces it looks up by name. Rules from JNA's
# Android notes. The bridges reach Rust through the Rust* adapters (bridge/RustBridges.kt), which R8 sees.
-dontwarn java.awt.**
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.** { public *; }
-keep class dev.bento.engine.ffi.** { *; }
-keep interface dev.bento.engine.ffi.** { *; }
