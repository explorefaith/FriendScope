slint::include_modules!();

pub mod controller;

use friendscope_core::Platform;
use std::path::PathBuf;
use std::sync::Arc;

pub fn launch_with_platform(
    platform: Arc<dyn Platform>,
    data_root: PathBuf,
    app_version: String,
) -> Result<(), slint::PlatformError> {
    controller::AppController::launch(platform, data_root, app_version)
}
