import java.awt.Color
import java.awt.Font
import java.awt.RenderingHints
import java.awt.geom.Rectangle2D
import java.awt.image.BufferedImage
import java.io.FileInputStream
import java.util.Properties
import javax.imageio.ImageIO

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// Debug builds reuse the release launcher icon and stamp a "DEBUG" ribbon on its top-right corner, so the
// debug APK (installed side by side with the release app via `applicationIdSuffix`) is recognizable on the
// home screen and always stays in sync with the release logo.
abstract class DebugLauncherIconTask : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sourceResDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        System.setProperty("java.awt.headless", "true")
        val out = outputDir.get().asFile.apply { deleteRecursively(); mkdirs() }
        val densities = sourceResDir.get().asFile.listFiles { f -> f.isDirectory && f.name.startsWith("mipmap-") }
            .orEmpty()
        for (dir in densities) {
            val src = File(dir, "ic_launcher.png").takeIf(File::isFile) ?: continue
            val base = ImageIO.read(src)
            val s = base.width.toDouble()
            val img = BufferedImage(base.width, base.height, BufferedImage.TYPE_INT_ARGB)
            val g = img.createGraphics()
            g.setRenderingHint(RenderingHints.KEY_ANTIALIASING, RenderingHints.VALUE_ANTIALIAS_ON)
            g.setRenderingHint(RenderingHints.KEY_TEXT_ANTIALIASING, RenderingHints.VALUE_TEXT_ANTIALIAS_ON)
            g.setRenderingHint(RenderingHints.KEY_RENDERING, RenderingHints.VALUE_RENDER_QUALITY)
            g.drawImage(base, 0, 0, null)
            // A 45-degree band across the top-right corner, clipped to the icon square.
            g.clip = Rectangle2D.Double(0.0, 0.0, s, s)
            g.translate(0.74 * s, 0.26 * s)
            g.rotate(Math.PI / 4)
            val bandHeight = 0.2 * s
            g.color = Color(0xE5, 0x39, 0x35, 0xF0)
            g.fill(Rectangle2D.Double(-1.2 * s, -bandHeight / 2, 2.4 * s, bandHeight))
            g.font = Font(Font.SANS_SERIF, Font.BOLD, (0.125 * s).toInt().coerceAtLeast(8))
            g.color = Color.WHITE
            val fm = g.fontMetrics
            val label = "DEBUG"
            g.drawString(label, -fm.stringWidth(label) / 2f, (fm.ascent - fm.descent) / 2f)
            g.dispose()
            val target = File(out, dir.name).apply { mkdirs() }
            ImageIO.write(img, "png", File(target, "ic_launcher.png"))
        }
    }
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

    val envStorePath = System.getenv("ANDROID_KEYSTORE_PATH")?.trim().orEmpty()
    val envStorePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")?.trim().orEmpty()
    val envKeyAlias = System.getenv("ANDROID_KEY_ALIAS")?.trim().orEmpty()
    val envKeyPassword = System.getenv("ANDROID_KEY_PASSWORD")?.trim().orEmpty()
    val hasAnyEnvSigning = listOf(envStorePath, envStorePassword, envKeyAlias, envKeyPassword).any { it.isNotEmpty() }

    val keyPropertiesFile = rootProject.file("key.properties")
    val requireReleaseSigning = System.getenv("ANDROID_REQUIRE_RELEASE_SIGNING") == "1" ||
        project.findProperty("requireReleaseSigning")?.toString()?.toBoolean() == true

    data class ReleaseSigningParams(
        val storeFile: File,
        val storePassword: String,
        val keyAlias: String,
        val keyPassword: String,
    )

    val releaseSigningParams: ReleaseSigningParams? = when {
        hasAnyEnvSigning -> {
            if (envStorePath.isEmpty() || envStorePassword.isEmpty() || envKeyAlias.isEmpty() || envKeyPassword.isEmpty()) {
                throw GradleException(
                    "Incomplete Android release signing environment variables: " +
                        "ANDROID_KEYSTORE_PATH, ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS, and ANDROID_KEY_PASSWORD must all be set."
                )
            }
            val keystoreFile = rootProject.file(envStorePath)
            if (!keystoreFile.isFile) {
                throw GradleException("Android release keystore not found at ANDROID_KEYSTORE_PATH: ${keystoreFile.absolutePath}")
            }
            ReleaseSigningParams(
                storeFile = keystoreFile,
                storePassword = envStorePassword,
                keyAlias = envKeyAlias,
                keyPassword = envKeyPassword,
            )
        }
        keyPropertiesFile.isFile -> {
            val props = Properties().apply {
                FileInputStream(keyPropertiesFile).use { load(it) }
            }
            val storeFileProp = props.getProperty("storeFile")?.trim().orEmpty()
            val storePasswordProp = props.getProperty("storePassword")?.trim().orEmpty()
            val keyAliasProp = props.getProperty("keyAlias")?.trim().orEmpty()
            val keyPasswordProp = props.getProperty("keyPassword")?.trim().orEmpty()
            if (storeFileProp.isEmpty() || storePasswordProp.isEmpty() || keyAliasProp.isEmpty() || keyPasswordProp.isEmpty()) {
                throw GradleException(
                    "Incomplete ${keyPropertiesFile.name}: storeFile, storePassword, keyAlias, and keyPassword must all be set."
                )
            }
            val keystoreFile = rootProject.file(storeFileProp)
            if (!keystoreFile.isFile) {
                throw GradleException("Android release keystore not found at ${keystoreFile.absolutePath}")
            }
            ReleaseSigningParams(
                storeFile = keystoreFile,
                storePassword = storePasswordProp,
                keyAlias = keyAliasProp,
                keyPassword = keyPasswordProp,
            )
        }
        requireReleaseSigning -> {
            throw GradleException(
                "Android release signing is required (ANDROID_REQUIRE_RELEASE_SIGNING=1), " +
                    "but neither ANDROID_KEYSTORE_* environment variables nor android/key.properties are configured."
            )
        }
        else -> null
    }

    if (releaseSigningParams != null) {
        signingConfigs {
            create("release") {
                storeFile = releaseSigningParams.storeFile
                storePassword = releaseSigningParams.storePassword
                keyAlias = releaseSigningParams.keyAlias
                keyPassword = releaseSigningParams.keyPassword
            }
        }
    }

    buildTypes {
        debug {
            // `com.botseat.android.debug`: installs side by side with the release app `com.botseat.android`.
            applicationIdSuffix = ".debug"
            // Shrink DEX + resources even in debug: the APK is sideloaded/shared, so size matters more than
            // build speed. Keep rules live in proguard-rules.pro.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
        release {
            signingConfig = if (releaseSigningParams != null) {
                signingConfigs.getByName("release")
            } else {
                // Local / cache-warmup fallback when no release keystore is provided.
                // Tag releases enforce ANDROID_REQUIRE_RELEASE_SIGNING=1 in CI.
                signingConfigs.getByName("debug")
            }
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }
}

androidComponents {
    onVariants(selector().withBuildType("debug")) { variant ->
        // Overlay the generated DEBUG-ribbon launcher icons on top of src/main/res.
        val iconTask = tasks.register<DebugLauncherIconTask>(
            "generate${variant.name.replaceFirstChar(Char::uppercase)}LauncherIcon"
        ) {
            sourceResDir.set(layout.projectDirectory.dir("src/main/res"))
            outputDir.set(layout.buildDirectory.dir("generated/debugLauncherIcon/${variant.name}"))
        }
        variant.sources.res?.addGeneratedSourceDirectory(iconTask, DebugLauncherIconTask::outputDir)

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
    implementation(platform("com.google.firebase:firebase-bom:35.3.0"))
    implementation("com.google.firebase:firebase-messaging")
    implementation("com.google.android.gms:play-services-base:18.5.0")
    // UnifiedPush pulls JVM `tink`, which duplicates core classes shipped by `tink-android`
    // (required by `androidx.security:security-crypto` for AndroidKeysetManager).
    implementation("org.unifiedpush.android:connector:3.3.6") {
        exclude(group = "com.google.crypto.tink", module = "tink")
    }

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20250517")
}

// FCM is optional: the Google services plugin is applied only when the publisher supplies
// `google-services.json` (copied in by scripts/mobile/build-android-apk.sh from
// BOTSEAT_GOOGLE_SERVICES_JSON, never committed). Without it the build succeeds and FCM is unavailable.
if (file("google-services.json").exists()) {
    apply(plugin = "com.google.gms.google-services")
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
