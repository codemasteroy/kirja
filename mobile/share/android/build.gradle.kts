plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "work.kirjanpito.share"
    compileSdk = 36

    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.9.0")
    implementation("androidx.appcompat:appcompat:1.6.0")
    implementation(project(":tauri-android"))
    // Bundled Latin OCR model: runs 100% offline with no Play Services model download.
    implementation("com.google.mlkit:text-recognition:16.0.1")
    // OS-native Gemini Nano via Android AICore: zero bundled model weights, offline-only.
    implementation("com.google.mlkit:genai-prompt:1.0.0")
    // Google Play's rating dialog. The Play Store app shows it and sends the rating.
    implementation("com.google.android.play:review:2.0.2")
}
