pub mod local;
pub mod service;

pub use local::{
    create_local_account, local_account, remove_local_account, set_lock_enabled, verify_password,
    LocalAccount,
};
pub use service::{AuthService, SyncOutcome, TOKEN_KEY};
