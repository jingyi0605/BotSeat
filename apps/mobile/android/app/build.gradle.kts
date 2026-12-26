plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

android {
    namespace = "com.botseat.android"
    compileSdk = 36
    ndkVersion = "27.0.12077973"

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        checkReleaseBuilds = false
        abortOnError = false
    }

    defaultConfig {
        applicationId = "com.botseat.android"
        minSdk = 26
        targetSdk = 35
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
            // Shrink DEX + resources even in debug: the APK is sideloaded/shared, so size matters more than
            // build speed. Keep rules live in proguard-rules.pro.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
        release {
            // Signing with debug keys until release keystore is configured.
            signingConfig = signingConfigs.getByName("debug")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }
}

androidComponents {
    onVariants(selector().withBuildType("debug")) { variant ->
        // Compress native libraries (.so) and DEX files inside debug APKs.
        variant.packaging.jniLibs.useLegacyPackaging.set(true)
        variant.packaging.dex.useLegacyPackaging.set(true)
        // Exclude optional Vulkan validation layer (~15 MiB) bundled in arm64 debug engine.
        variant.packaging.jniLibs.excludes.add("**/libVkLayer_khronos_validation.so")
        // Exclude unused JUnit metadata pulled in by integration_test dev dependency.
        variant.packaging.resources.excludes.addAll(
            listOf("junit/**", "LICENSE-junit.txt")
        )

        // Unless --split-per-abi is requested, keep only the targeted ABI(s) in debug APKs.
        // Defaults to arm64-v8a for plain `flutter build apk --debug` while respecting
        // `-Ptarget-platform` passed by `flutter run` (e.g. x86_64 emulators) or explicit flags.
        val splitPerAbi = project.findProperty("split-per-abi")?.toString()?.toBoolean() == true
        if (!splitPerAbi) {
            val platformToAbi = mapOf(
                "android-arm" to "armeabi-v7a",
                "android-arm64" to "arm64-v8a",
                "android-x64" to "x86_64",
            )
            val targetProp = project.findProperty("target-platform")?.toString()
            val allowedAbis = if (!targetProp.isNullOrBlank()) {
                targetProp.split(",").mapNotNull { platformToAbi[it.trim()] }.toSet()
            } else {
                setOf("arm64-v8a")
            }
            if (allowedAbis.isNotEmpty()) {
                val excludedAbis = platformToAbi.values.toSet() - allowedAbis
                excludedAbis.forEach { abi ->
                    variant.packaging.jniLibs.excludes.add("**/$abi/**")
                }
            }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

dependencies {
    implementation("androidx.security:security-crypto:1.1.0-alpha06")
}

flutter {
    source = "../.."
}

// Single APK output: `flutter-apk/` (the path `flutter build apk` prints) is the only place an APK is kept.
// AGP's own `outputs/apk/<variant>/` copy is removed once the assemble task finished. This also forces a
// clean repackage on the next build, so incremental packaging can never leave dead space inside the APK.
val pruneGradleApkOutputs = tasks.register<Delete>("pruneGradleApkOutputs") {
    delete(layout.buildDirectory.dir("outputs/apk"))
}
tasks.configureEach {
    if (name == "assembleDebug" || name == "assembleProfile" || name == "assembleRelease") {
        finalizedBy(pruneGradleApkOutputs)
    }
}
