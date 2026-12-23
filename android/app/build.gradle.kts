import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val localProperties = Properties()
val localPropertiesFile = rootProject.file("local.properties")
if (localPropertiesFile.exists()) {
    localPropertiesFile.inputStream().use { localProperties.load(it) }
}

fun setting(key: String, environment: String, property: String): String =
    (project.findProperty(property) as String?)
        ?: System.getenv(environment)
        ?: localProperties.getProperty(key)
        ?: ""

val facebookAppId = setting("facebook.app.id", "FRIENDSCOPE_FACEBOOK_APP_ID", "friendscope.facebookAppId")
val facebookClientToken = setting("facebook.client.token", "FRIENDSCOPE_FACEBOOK_CLIENT_TOKEN", "friendscope.facebookClientToken")
val releaseStore = setting("release.store", "FRIENDSCOPE_KEYSTORE", "friendscope.release.store")
val releaseAlias = setting("release.alias", "FRIENDSCOPE_KEY_ALIAS", "friendscope.release.alias")
val releaseStorePassword = setting("release.store.password", "FRIENDSCOPE_KEYSTORE_PASSWORD", "friendscope.release.storePassword")
val releaseKeyPassword = setting("release.key.password", "FRIENDSCOPE_KEY_PASSWORD", "friendscope.release.keyPassword")

android {
    namespace = "com.friendscope.app"
    compileSdk = 35
    buildToolsVersion = "35.0.0"

    defaultConfig {
        applicationId = "com.friendscope.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "1.0.0"
        resValue("string", "facebook_app_id", facebookAppId)
        resValue("string", "facebook_client_token", facebookClientToken)
        buildConfigField("boolean", "FACEBOOK_CONFIGURED", facebookAppId.isNotBlank().toString())
        manifestPlaceholders["facebookAppId"] = facebookAppId
    }

    buildFeatures {
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
        }
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            if (releaseStore.isNotBlank() && releaseAlias.isNotBlank() && releaseStorePassword.isNotBlank()) {
                signingConfig = signingConfigs.create("release") {
                    storeFile = file(releaseStore)
                    storePassword = releaseStorePassword
                    keyAlias = releaseAlias
                    keyPassword = releaseKeyPassword.ifBlank { releaseStorePassword }
                }
            }
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

dependencies {
    implementation("com.facebook.android:facebook-login:19.1.0")
}
