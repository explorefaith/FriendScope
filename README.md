# FriendScope

FriendScope is a local-first Android application for organizing personal profile data, managing ID and name datasets, and running offline file-processing utilities. The application is built with a Rust-first architecture: domain logic, storage, task execution, file parsing, filtering, separation, and Graph API communication live in Rust crates, the user interface is authored in Slint, and the Android layer is a thin Kotlin/JNI bridge.

The app works fully offline without a Facebook connection. When a Meta App ID is configured, the user can sign in through the official Facebook Login SDK, synchronize their own basic profile (`public_profile`), and manage the cached profile locally.

## Features

- **Local account and app lock**: create an optional on-device username with a password or PIN, stored as a salted PBKDF2-HMAC-SHA256 hash inside the Android Keystore-backed encrypted store. App lock requires the password at launch, and the local account is independent from Facebook. A no-account demo mode is always available.
- **Personal profile**: view the connected account, app-scoped Facebook ID, connection status, last successful synchronization time, and synchronization history; copy the app-scoped ID; edit local display preferences; disconnect the account; clear cached profile data.
- **Official Facebook Login**: uses the official `com.facebook.android:facebook-login` SDK with the `public_profile` permission only. Access tokens are stored through Android Keystore-backed AES-GCM encryption, never in plaintext.
- **Local File Creator**: build datasets from multiline text, ID-only entries, or ID + name entries with a selected delimiter; validate input, preview records, save into the workspace, or export to a user-selected document.
- **Duplicate Cleaner**: remove duplicate records while preserving order by default; optional trimming, alphabetical sorting, and empty-line removal; preview changes before applying; never overwrites without confirmation.
- **ID and Name Filter**: exact ID, partial ID, exact name, and case-insensitive name matching; include or exclude filtering; matched and unmatched results; copy and export.
- **ID Separator**: split records into per-ID outputs plus an unmatched output with a summary.
- **Name Separator**: split records by one or more names with case-insensitive matching, missing-name handling, and matched/unmatched outputs.
- **File Divider**: split a dataset into a chosen number of balanced output files with remainder distribution, order preservation, and per-file counts.
- **File Import and Export**: Android Storage Access Framework pickers, UTF-8 validation, format detection (TXT, CSV/TSV, JSON), preview, rename, delete with confirmation, file sizes, and processing history.
- **Task engine**: bounded worker pool, background execution, cancellation, progress reporting, error propagation, persisted history, and per-task details.
- **Local storage**: SQLite for settings, datasets metadata, profile cache, task history, synchronization history, and activity. Imported dataset contents are stored as private JSONL files.
- **Design system**: light and dark themes, system theme support, compact bottom navigation, custom Slint components, Inter typography, reduced-motion handling, and 23 screens including local account and app lock.

## Repository Layout

```
FriendScope/
├── android/                     Android Gradle project and thin Kotlin bridge
├── crates/
│   ├── friendscope_core/        Shared models, validation, paths, formatting, progress, errors
│   ├── friendscope_files/       Parsing, creator, cleaner, divider, import/export, fs utilities
│   ├── friendscope_filters/     Filtering, ID separation, name separation
│   ├── friendscope_tasks/       Bounded worker task engine and persistence hooks
│   ├── friendscope_storage/     SQLite storage and task repository adapter
│   ├── friendscope_network/     Facebook Graph client and ProfileApi abstraction
│   ├── friendscope_auth/        Login state, token lifecycle, profile sync, cache clearing
│   ├── friendscope_ui/          Slint screens and Rust controller
│   └── friendscope_android/     Android NativeActivity entry point and JNI platform bridge
├── artifacts/                   Built debug APK output
├── Cargo.toml
└── README.md
```

## Requirements

- Rust toolchain with the Android targets (`rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android`).
- Android SDK with platform 35 and build tools 35.0.0.
- Android NDK (for example 30.0.16248370) with its LLVM prebuilt toolchain. Use a recent NDK whose `libc++_shared.so` matches the Slint/Skia native code; NDK 30 was used for the validated APK.
- JDK 17 or newer (the build was validated with JDK 21).
- Gradle wrapper included in `android/`.

The Rust workspace dependencies include Slint 1.19.1, rusqlite (bundled SQLite), reqwest with rustls, and the Android JNI crate. The Android project uses Android Gradle Plugin 8.7.3, Kotlin 2.0.21, and the Facebook Login SDK 19.1.0.

## Local Checks

Run these from the repository root:

```
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

The automated test suites cover validation and path safety, file parsing for TXT/CSV/JSON, malformed input, invalid UTF-8, duplicate cleaning options, cancellation, creator validation and export formats, balanced file division, filtering modes, ID and name separation, the task engine, SQLite persistence, the Graph client with a local HTTP test server, authentication/profile synchronization with a mocked `ProfileApi`, and local account creation, password verification, validation, app lock toggling, and separation from Facebook authentication.

## Android Build

Set up the toolchain paths for your machine. Example:

```
export ANDROID_HOME=$HOME/Android/Sdk
export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/30.0.16248370
export JAVA_HOME=/path/to/jdk-21
export TOOLCHAIN=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
export SYSROOT_LIB=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib
```

Build the native library for an emulator ABI (`x86_64` shown here). The library links `libc++_shared.so` from the same NDK, which must also be packaged in the APK:

```
export CC_x86_64_linux_android=$TOOLCHAIN/x86_64-linux-android26-clang
export CXX_x86_64_linux_android=$TOOLCHAIN/x86_64-linux-android26-clang++
export AR_x86_64_linux_android=$TOOLCHAIN/llvm-ar
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=$TOOLCHAIN/x86_64-linux-android26-clang

cargo rustc -p friendscope_android --target x86_64-linux-android -- -C link-arg=-Wl,--no-as-needed -C link-arg=-lc++_shared
mkdir -p android/app/src/main/jniLibs/x86_64
cp target/x86_64-linux-android/debug/libfriendscope.so android/app/src/main/jniLibs/x86_64/
cp $SYSROOT_LIB/x86_64-linux-android/libc++_shared.so android/app/src/main/jniLibs/x86_64/
```

For a physical device build `aarch64-linux-android` or `armv7-linux-androideabi` with the matching NDK clang wrappers (`aarch64-linux-android26-clang`, `armv7a-linux-androideabi26-clang`) and place the resulting library plus the matching `libc++_shared.so` from that NDK ABI directory in the matching `jniLibs` directory. Repeat the steps for each ABI you want packaged.

Then build the debug APK:

```
cd android
./gradlew assembleDebug
```

The Gradle output is `android/app/build/outputs/apk/debug/app-debug.apk`. A validated debug APK is also placed at `artifacts/FriendScope-debug.apk`.

For a release build, configure signing through Gradle properties or environment variables; no signing keys are stored in the repository:

- `friendscope.release.store` / `FRIENDSCOPE_KEYSTORE`: path to the keystore file.
- `friendscope.release.alias` / `FRIENDSCOPE_KEY_ALIAS`: key alias.
- `friendscope.release.storePassword` / `FRIENDSCOPE_KEYSTORE_PASSWORD`: keystore password.
- `friendscope.release.keyPassword` / `FRIENDSCOPE_KEY_PASSWORD`: key password (defaults to the store password).

Without these values the release variant builds unsigned. The release configuration uses optimizations (`opt-level = "s"`, thin LTO, symbol stripping) and R8 optimization is disabled in `build.gradle.kts` unless you enable it explicitly.

## Facebook Login Configuration

No Facebook credentials are shipped in the repository. To enable real Facebook Login:

1. Create an app in the Meta developer console and add the Facebook Login product.
2. Add your Android package name `com.friendscope.app` and the signing certificate key hash for the debug and/or release key.
3. Enable the `public_profile` permission for the app.
4. Provide the App ID and Client Token to Gradle using one of these mechanisms:
   - Gradle properties: `-Pfriendscope.facebookAppId=YOUR_APP_ID -Pfriendscope.facebookClientToken=YOUR_CLIENT_TOKEN`
   - Environment variables: `FRIENDSCOPE_FACEBOOK_APP_ID` and `FRIENDSCOPE_FACEBOOK_CLIENT_TOKEN`
   - `android/local.properties`: `facebook.app.id=YOUR_APP_ID` and `facebook.client.token=YOUR_CLIENT_TOKEN`
5. Rebuild the APK.

When the App ID is blank, FriendScope builds with Facebook Login disabled and shows the authentication configuration screen with an offline mode. It never fabricates a connected state or accepts pasted passwords, cookies, session IDs, or tokens.

Profile synchronization calls the official Graph API endpoint `/v27.0/me?fields=id,name,picture.type(large)` with the user access token. The returned identifier is a Facebook app-scoped ID and is labeled as such. Profile pictures are downloaded only from https Facebook/CDN hosts, validated by image signature, size-limited, and cached in application-private storage. Access tokens, authorization headers, and credentials are never logged or displayed.

## Data, Privacy, and Safety

- All application data stays in the app's private storage. Imported files are never uploaded automatically.
- Authentication tokens and the local account record (salted password hash and lock setting) are encrypted with a Keystore-backed AES-GCM key before storage. Local passwords are never stored or logged in plaintext.
- File imports validate UTF-8 and stream data in bounded chunks rather than loading the whole file into memory.
- Output writes use temporary files and explicit user-confirmed actions; existing files are not overwritten without confirmation.
- Dataset identifiers and file names are validated or sanitized before use; user-supplied names are never used to build shell commands.
- Clearing cached profile data, disconnecting Facebook, removing datasets, clearing processing history, and resetting application data are available from the app.
- The Android manifest disables backups and cleartext traffic.
- No source-code comments are present in authored files; code is organized through naming and structure.
