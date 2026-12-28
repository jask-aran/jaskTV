plugins { id("com.android.application") version "9.5.3" }

android {
    namespace = "app.jasktv.casttarget"
    compileSdk = 37
    compileSdkMinor = 2
    defaultConfig { applicationId = "app.jasktv.casttarget"; minSdk = 24; targetSdk = 35; versionCode = 1; versionName = "1" }
    // Installed by hand on our own devices: optimised, and signed with the debug key.
    buildTypes { release { isMinifyEnabled = true; proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt")); signingConfig = signingConfigs.getByName("debug") } }
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
}

dependencies {
    implementation("androidx.media3:media3-exoplayer:1.5.0")
    implementation("androidx.media3:media3-exoplayer-hls:1.5.0")
    implementation("androidx.media3:media3-ui:1.5.0")
}
