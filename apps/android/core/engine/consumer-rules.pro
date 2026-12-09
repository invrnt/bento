# Python adapters call the bridges reflectively through Chaquopy: keep every bridge member.
-keep class dev.bento.engine.bridge.** { *; }
-keep interface dev.bento.engine.bridge.** { *; }

# Rust runtime (-PbentoEngine=rust). JNA binds native functions and callback structures by reflection, and the uniffi
# bindings (dev.bento.engine.ffi) declare the Structure fields and callback interfaces it looks up by name. Rules
# from JNA's Android notes; harmless in the Python build, where none of these classes exist.
-dontwarn java.awt.**
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.** { public *; }
-keep class dev.bento.engine.ffi.** { *; }
-keep interface dev.bento.engine.ffi.** { *; }
