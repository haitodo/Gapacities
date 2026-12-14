# Preserve JNI entrypoints in GapacitiesNative and ImageCdrNative
-keepclasseswithmembernames class io.gapacities.mobile.bridge.GapacitiesNative {
    native <methods>;
}
-keepclasseswithmembernames class io.gapacities.mobile.security.ImageCdrNative {
    native <methods>;
}
