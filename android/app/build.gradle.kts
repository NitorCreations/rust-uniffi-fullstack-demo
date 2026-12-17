import java.net.URI
import java.security.MessageDigest
import java.util.HexFormat

// AGP 9 compiles Kotlin itself (built-in Kotlin), so there is no kotlin-android plugin here.
plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

java {
    toolchain {
        languageVersion = JavaLanguageVersion.of(25)
    }
}

val mapsApiKey = providers.gradleProperty("fieldlog.mapsApiKey")
    .orElse(providers.environmentVariable("FIELDLOG_MAPS_API_KEY"))
    .getOrElse("").trim()
val mapsEnabled = mapsApiKey.isNotEmpty()
// Opt in with -Pfieldlog.coverage=true because instrumentation slows normal test runs.
val coverageEnabled = providers.gradleProperty("fieldlog.coverage").map(String::toBoolean).getOrElse(false)
val uiTests = providers.gradleProperty("fieldlog.uiTests").map(String::toBoolean).getOrElse(false)
val allowUnsignedRelease = providers.gradleProperty("fieldlog.allowUnsignedRelease")
    .orElse(providers.environmentVariable("FIELDLOG_ANDROID_ALLOW_UNSIGNED_RELEASE"))
    .map(String::toBoolean)
    .getOrElse(false)

val signingStoreFile = providers.gradleProperty("fieldlog.signing.storeFile")
    .orElse(providers.environmentVariable("FIELDLOG_ANDROID_SIGNING_STORE_FILE"))
    .getOrElse("").trim()
val signingStorePassword = providers.gradleProperty("fieldlog.signing.storePassword")
    .orElse(providers.environmentVariable("FIELDLOG_ANDROID_SIGNING_STORE_PASSWORD"))
    .getOrElse("")
val signingKeyAlias = providers.gradleProperty("fieldlog.signing.keyAlias")
    .orElse(providers.environmentVariable("FIELDLOG_ANDROID_SIGNING_KEY_ALIAS"))
    .getOrElse("").trim()
val signingKeyPassword = providers.gradleProperty("fieldlog.signing.keyPassword")
    .orElse(providers.environmentVariable("FIELDLOG_ANDROID_SIGNING_KEY_PASSWORD"))
    .getOrElse("")
val signingValues = listOf(signingStoreFile, signingStorePassword, signingKeyAlias, signingKeyPassword)
val releaseSigningConfigured = signingValues.all { it.isNotEmpty() }
require(releaseSigningConfigured || signingValues.all { it.isEmpty() }) {
    "Incomplete Android release signing configuration. Supply storeFile, storePassword, keyAlias, and keyPassword together."
}

// Only a DNS host is configurable. Page paths and the HTTPS scheme are fixed in both apps.
val publicSiteHost = providers.environmentVariable("FIELDLOG_PUBLIC_SITE_HOST").orElse("").get()
val configuredCallback = providers.environmentVariable("FIELDLOG_ANDROID_OIDC_CALLBACK")
    .orElse(providers.environmentVariable("FIELDLOG_OIDC_CALLBACK"))
    .orElse("")
    .get()
val authCallbackHost = providers.environmentVariable("FIELDLOG_AUTH_CALLBACK_HOST")
    .orElse("")
    .get()
    .ifEmpty {
        runCatching {
            val uri = URI(configuredCallback)
            if (uri.scheme.equals("https", ignoreCase = true)) uri.host.orEmpty() else ""
        }.getOrDefault("")
    }
    .ifEmpty { publicSiteHost }
val dnsLabel = "[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
require(
    publicSiteHost.isEmpty() ||
        (publicSiteHost.length <= 253 && Regex("$dnsLabel(?:\\.$dnsLabel)+").matches(publicSiteHost)),
) {
    "FIELDLOG_PUBLIC_SITE_HOST must be a lowercase DNS host (no scheme, credentials, port or path)."
}
require(
    authCallbackHost.isEmpty() ||
        (authCallbackHost.length <= 253 && Regex("$dnsLabel(?:\\.$dnsLabel)+").matches(authCallbackHost)),
) {
    "FIELDLOG_AUTH_CALLBACK_HOST must be a lowercase DNS host (no scheme, credentials, port or path)."
}
val releaseAbis = setOf("arm64-v8a", "x86_64")
val verifyReleaseCore = tasks.register("verifyReleaseCore") {
    val directory = layout.projectDirectory.dir("src/main/jniLibs").asFile
    val requiredPaths = releaseAbis.map { "$it/libfieldlog_core.so" }.toSet()
    val host = publicSiteHost
    val callbackHost = authCallbackHost
    doLast {
        check(host.isNotEmpty()) { "Release builds require FIELDLOG_PUBLIC_SITE_HOST." }
        check(callbackHost.isNotEmpty()) { "Release builds require FIELDLOG_AUTH_CALLBACK_HOST (or HTTPS callback)." }
        val error = "Release builds require a matching release core. Run ./scripts/build-android.sh --release."
        val manifest = directory.resolve(".fieldlog-core-profile")
        check(manifest.isFile) { error }
        val lines = manifest.readLines()
        check(lines.firstOrNull() == "release-mobile") { error }
        val expected = lines.drop(1).map {
            val parts = it.split("  ", limit = 2)
            check(parts.size == 2) { error }
            parts[1] to parts[0]
        }.toMap()
        val libraries = directory.walkTopDown().filter { it.isFile && it.name == "libfieldlog_core.so" }.toList()
        check(expected.keys == requiredPaths) { error }
        check(expected.size == libraries.size && lines.size == libraries.size + 1) { error }
        for (library in libraries) {
            val bytes = MessageDigest.getInstance("SHA-256").digest(library.readBytes())
            val digest = HexFormat.of().formatHex(bytes)
            check(expected[library.relativeTo(directory).invariantSeparatorsPath] == digest) { error }
        }
    }
}
val verifyReleaseSigning = tasks.register("verifyReleaseSigning") {
    val allowUnsigned = allowUnsignedRelease
    val configuredStore = if (releaseSigningConfigured) file(signingStoreFile) else null
    doLast {
        if (configuredStore != null) {
            check(configuredStore.isFile) {
                "Configured Android release signing keystore file does not exist."
            }
        } else {
            check(allowUnsigned) {
                "Release builds require signing credentials (fieldlog.signing.* / FIELDLOG_ANDROID_SIGNING_*), " +
                    "or pass -Pfieldlog.allowUnsignedRelease=true for an unsigned local inspection build."
            }
        }
    }
}
tasks.matching { it.name == "preReleaseBuild" }.configureEach {
    dependsOn(verifyReleaseCore, verifyReleaseSigning)
}

android {
    namespace = "dev.fieldlog.app"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.fieldlog.app"
        // The static app shortcut names its target package through this resource.
        resValue("string", "shortcut_target_package", "dev.fieldlog.app")
        // 26+: UniFFI maps timestamps to java.time.Instant.
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        manifestPlaceholders["mapsApiKey"] = mapsApiKey
        manifestPlaceholders["authCallbackHost"] = authCallbackHost
        buildConfigField("String", "PUBLIC_SITE_HOST", "\"$publicSiteHost\"")
        buildConfigField("String", "AUTH_CALLBACK_HOST", "\"$authCallbackHost\"")

        // The emulator reaches the host machine's localhost via 10.0.2.2.
        // A physical device can choose a reachable URL in Backend Settings.
        buildConfigField("String", "API_BASE_URL", "\"http://10.0.2.2:8080\"")
    }

    sourceSets.named("main") {
        kotlin.directories.add(if (mapsEnabled) "src/maps/kotlin" else "src/noMaps/kotlin")
    }
    sourceSets.named("test") {
        if (mapsEnabled) kotlin.directories.add("src/testMaps/kotlin")
    }

    androidResources {
        generateLocaleConfig = true
        localeFilters += listOf("en", "fi")
    }

    buildFeatures {
        compose = true
        buildConfig = true
        resValues = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    signingConfigs {
        if (releaseSigningConfigured) {
            create("release") {
                storeFile = file(signingStoreFile)
                storePassword = signingStorePassword
                keyAlias = signingKeyAlias
                keyPassword = signingKeyPassword
            }
        }
    }

    buildTypes {
        debug {
            manifestPlaceholders["authScheme"] =
                if (uiTests) "dev.fieldlog.android-test" else "dev.fieldlog.android-debug"
            enableUnitTestCoverage = coverageEnabled
            if (uiTests) {
                applicationIdSuffix = ".uitest"
                resValue("string", "shortcut_target_package", "dev.fieldlog.app.uitest")
                buildConfigField("String", "API_BASE_URL", "\"\"")
            }
        }
        release {
            ndk.abiFilters.addAll(releaseAbis)
            buildConfigField("String", "API_BASE_URL", "\"\"")
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            if (releaseSigningConfigured) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    // librust core .so files come from scripts/build-android.sh into src/main/jniLibs.
    // They are already stripped by the Rust build, so skip the redundant strip step and its warning.
    packaging.jniLibs.keepDebugSymbols += "**/libfieldlog_core.so"
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.browser)
    implementation(libs.androidx.core)
    implementation(libs.androidx.exifinterface)
    if (mapsEnabled) implementation(libs.google.maps)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material3.adaptive)
    implementation(libs.androidx.compose.material3.adaptive.layout)
    implementation(libs.androidx.compose.material3.adaptive.navigation)
    implementation(libs.androidx.compose.material3.adaptive.navigation.suite)
    implementation(libs.androidx.compose.material.icons)
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.tooling.preview)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.work.runtime)
    implementation(libs.kotlinx.coroutines.android)
    // The @aar variant bundles JNA's native libraries for Android ABIs.
    implementation("${libs.jna.get()}@aar")
    debugImplementation(libs.androidx.compose.ui.tooling)
    if (uiTests) debugImplementation(libs.androidx.compose.ui.test.manifest)
    testImplementation(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.uiautomator)
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test.junit4)
}
