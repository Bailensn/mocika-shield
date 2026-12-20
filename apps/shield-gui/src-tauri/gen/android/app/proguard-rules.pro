# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile

# 壳层安全区插件通过 Tauri 插件管理器按类名反射加载，保留类与注解。
-keep class dev.mocika.shield.ShieldAndroidPlugin { *; }

# Compose 界面通过 JNI 调用 Rust；类名与方法名参与 JNI 符号名，必须保留。
-keep class dev.mocika.shield.NativeBridge { *; }
-keepclasseswithmembernames class * {
    native <methods>;
}
