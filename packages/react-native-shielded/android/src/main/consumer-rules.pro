# Rules a host app's R8 applies when it shrinks its release build. The JNI
# functions of libdashshielded carry the name of this class and of its methods,
# so neither may be renamed.
#
# This file sits under src/main so that the package's `files` list ships it.
-keep class org.dashfoundation.shielded.reactnative.DashShieldedLibrary {
    native <methods>;
}
