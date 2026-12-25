-keep class work.kirjanpito.share.** { *; }

# R8 full mode (AGP 9 `optimization { enable = true }`) strips zero-arg constructors from
# classes matched only by `-keep class ...` without a member block. ML Kit discovers and
# instantiates its ComponentRegistrar implementations via reflection at startup.
-keep interface com.google.firebase.components.ComponentRegistrar {
    public java.util.List getComponents();
}
-keep class * implements com.google.firebase.components.ComponentRegistrar {
    public <init>();
    public java.util.List getComponents();
}
