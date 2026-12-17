# Keep JNA runtime and reflective Structure/Library/Callback bindings used by UniFFI.
-keepattributes *Annotation*,Signature,InnerClasses,EnclosingMethod

-keep class com.sun.jna.** { *; }
-keep class * extends com.sun.jna.Structure {
    public <init>(...);
    public <fields>;
}
-keepclassmembers class * extends com.sun.jna.Structure {
    *;
}
-keep class * implements com.sun.jna.Library { *; }
-keep class * implements com.sun.jna.Callback { *; }

-keep class uniffi.fieldlog_core.UniffiLib { *; }
-keep class uniffi.fieldlog_core.UniffiLib$** { *; }
-keep class uniffi.fieldlog_core.**$ByValue { *; }
-keep class uniffi.fieldlog_core.**$ByReference { *; }

# JNA desktop AWT/Swing bridge classes do not exist on Android.
-dontwarn java.awt.**
-dontwarn javax.swing.**
