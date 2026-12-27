# Rules a host app's R8 applies when it shrinks its release build. The
# library reaches libdashshielded through JNA, and JNA finds classes, methods
# and fields by name at run time, which R8 cannot see.
#
# This file sits under src/main so that the package's `files` list ships it.

# JNA's own classes: its native half calls back into them by name.
-keep class com.sun.jna.** { *; }

# Every JNA structure, callback and library interface, which covers the ones
# UniFFI generates in uniffi.dash: a structure's fields are read by reflection
# in the order its annotation names, and a library interface's method names
# are the symbols looked up in libdashshielded.
-keep class * implements com.sun.jna.** { *; }

# JNA reads the order of a structure's fields from an annotation on its class.
# Android's default rules keep annotations already; this holds for a host that
# does not use them.
-keepattributes RuntimeVisibleAnnotations

# JNA has a desktop-only helper that names an AWT class Android does not have.
# Without this line R8 stops the host's build with "Missing class
# java.awt.Component".
-dontwarn java.awt.**
