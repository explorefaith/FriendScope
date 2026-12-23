#[cfg(target_os = "android")]
mod android_platform;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    if let Err(error) = slint::android::init(app.clone()) {
        eprintln!("FriendScope: Android backend initialization failed: {error}");
        return;
    }
    match android_platform::AndroidPlatform::new(&app) {
        Ok(platform) => {
            let data_root = platform.data_root();
            let version = platform.version();
            if let Err(error) = friendscope_ui::launch_with_platform(
                std::sync::Arc::new(platform),
                data_root,
                version,
            ) {
                eprintln!("FriendScope: UI could not start: {error}");
            }
        }
        Err(error) => eprintln!("FriendScope: platform bridge unavailable: {error}"),
    }
}
