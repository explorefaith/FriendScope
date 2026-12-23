use friendscope_core::{
    AppError, AppResult, ChildFile, FacebookLoginResult, PickStatus, PickedDirectory, PickedFile,
    Platform, PlatformEvent,
};
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, JNI_FALSE, JNI_TRUE};
use jni::{JNIEnv, JavaVM};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

static EVENT_QUEUE: OnceLock<Arc<Mutex<Vec<PlatformEvent>>>> = OnceLock::new();

fn push_event(event: PlatformEvent) {
    if let Some(queue) = EVENT_QUEUE.get() {
        if let Ok(mut guard) = queue.lock() {
            guard.push(event);
            let excess = guard.len().saturating_sub(256);
            if excess > 0 {
                guard.drain(0..excess);
            }
        }
    }
}

fn jstring_to_string(env: &mut JNIEnv, value: &JString) -> String {
    env.get_string(value)
        .map(|text| text.into())
        .unwrap_or_default()
}

pub struct AndroidPlatform {
    vm: JavaVM,
    bridge: GlobalRef,
    events: Arc<Mutex<Vec<PlatformEvent>>>,
    data_root: PathBuf,
    version: String,
}

impl AndroidPlatform {
    pub fn new(app: &slint::android::AndroidApp) -> Result<Self, String> {
        let vm_pointer = app.vm_as_ptr() as *mut jni::sys::JavaVM;
        if vm_pointer.is_null() {
            return Err("JavaVM pointer is unavailable.".to_string());
        }
        let vm = unsafe { JavaVM::from_raw(vm_pointer) }
            .map_err(|error| format!("JavaVM could not be resolved: {error}"))?;
        let activity_pointer = app.activity_as_ptr();
        if activity_pointer.is_null() {
            return Err("Activity pointer is unavailable.".to_string());
        }
        let bridge = {
            let mut env = vm
                .attach_current_thread()
                .map_err(|error| format!("Current thread could not attach to the JVM: {error}"))?;
            let activity = unsafe { JObject::from_raw(activity_pointer as jni::sys::jobject) };
            let class_object = env
                .call_method(&activity, "getClass", "()Ljava/lang/Class;", &[])
                .map_err(|error| format!("Activity class lookup failed: {error}"))?
                .l()
                .map_err(|error| format!("Activity class lookup failed: {error}"))?;
            let loader = env
                .call_method(
                    &class_object,
                    "getClassLoader",
                    "()Ljava/lang/ClassLoader;",
                    &[],
                )
                .map_err(|error| format!("Class loader lookup failed: {error}"))?
                .l()
                .map_err(|error| format!("Class loader lookup failed: {error}"))?;
            let name = env
                .new_string("com.friendscope.app.PlatformBridge")
                .map_err(|error| format!("Bridge name allocation failed: {error}"))?;
            let loaded = env
                .call_method(
                    &loader,
                    "loadClass",
                    "(Ljava/lang/String;)Ljava/lang/Class;",
                    &[JValue::Object(&name)],
                )
                .map_err(|error| format!("Bridge class load failed: {error}"))?
                .l()
                .map_err(|error| format!("Bridge class load failed: {error}"))?;
            env.new_global_ref(loaded)
                .map_err(|error| format!("Platform bridge reference failed: {error}"))?
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let _ = EVENT_QUEUE.set(Arc::clone(&events));
        let data_root = app
            .internal_data_path()
            .unwrap_or_else(|| std::env::temp_dir().join("friendscope"));
        Ok(Self {
            vm,
            bridge,
            events,
            data_root,
            version: "1.1.0".to_string(),
        })
    }

    pub fn data_root(&self) -> PathBuf {
        self.data_root.clone()
    }

    pub fn version(&self) -> String {
        self.version.clone()
    }

    fn call<R>(
        &self,
        operation: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<R>,
    ) -> Result<R, String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|error| format!("JNI thread attach failed: {error}"))?;
        let outcome = operation(&mut env);
        if outcome.is_err() {
            let _ = env.exception_clear();
        }
        outcome.map_err(|error| format!("Platform call failed: {error}"))
    }

    fn call_bool(&self, method: &str, signature: &str, args: &[JValue]) -> Result<bool, String> {
        self.call(|env| {
            let value = env.call_static_method(&self.bridge, method, signature, args)?;
            value.z()
        })
    }

    fn call_void(&self, method: &str, signature: &str, args: &[JValue]) -> Result<(), String> {
        self.call(|env| {
            env.call_static_method(&self.bridge, method, signature, args)?;
            Ok(())
        })
    }
}

fn platform_error(message: String) -> AppError {
    AppError::platform(message)
}

impl Platform for AndroidPlatform {
    fn pick_file(&self, request_id: u64, mime_types: &[&str]) {
        let result = self.call(|env| {
            let empty = JObject::null();
            let array =
                env.new_object_array(mime_types.len() as i32, "java/lang/String", &empty)?;
            for (index, mime) in mime_types.iter().enumerate() {
                let value = env.new_string(mime)?;
                env.set_object_array_element(&array, index as i32, &value)?;
            }
            env.call_static_method(
                &self.bridge,
                "pickFile",
                "(J[Ljava/lang/String;)V",
                &[JValue::Long(request_id as jlong), JValue::Object(&array)],
            )?;
            Ok(())
        });
        if let Err(message) = result {
            push_event(PlatformEvent::File(PickedFile {
                request_id,
                status: PickStatus::Error,
                fd: -1,
                name: String::new(),
                size: -1,
            }));
            let _ = message;
        }
    }

    fn create_document(&self, request_id: u64, suggested_name: &str, mime: &str) {
        let result = self.call(|env| {
            let name = env.new_string(suggested_name)?;
            let mime_value = env.new_string(mime)?;
            env.call_static_method(
                &self.bridge,
                "createDocument",
                "(JLjava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Long(request_id as jlong),
                    JValue::Object(&name),
                    JValue::Object(&mime_value),
                ],
            )?;
            Ok(())
        });
        if result.is_err() {
            push_event(PlatformEvent::File(PickedFile {
                request_id,
                status: PickStatus::Error,
                fd: -1,
                name: String::new(),
                size: -1,
            }));
        }
    }

    fn pick_directory(&self, request_id: u64) {
        let result = self.call(|env| {
            env.call_static_method(
                &self.bridge,
                "pickDirectory",
                "(J)V",
                &[JValue::Long(request_id as jlong)],
            )?;
            Ok(())
        });
        if result.is_err() {
            push_event(PlatformEvent::Directory(PickedDirectory {
                request_id,
                status: PickStatus::Error,
                handle: String::new(),
                name: String::new(),
            }));
        }
    }

    fn list_directory(&self, handle: &str) -> Result<Vec<String>, String> {
        let result = self.call(|env| {
            let handle_value = env.new_string(handle)?;
            let value = env.call_static_method(
                &self.bridge,
                "listDirectory",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&handle_value)],
            )?;
            let object = value.l()?;
            let text = JString::from(object);
            Ok(jstring_to_string(env, &text))
        })?;
        if let Some(rest) = result.strip_prefix("OK") {
            let mut names = Vec::new();
            for part in rest.split('\u{0}') {
                if !part.is_empty() {
                    names.push(part.to_string());
                }
            }
            Ok(names)
        } else if let Some(rest) = result.strip_prefix("ERR\u{0}") {
            Err(rest.to_string())
        } else {
            Err("The folder could not be read.".to_string())
        }
    }

    fn create_child(
        &self,
        handle: &str,
        name: &str,
        mime: &str,
        replace: bool,
    ) -> Result<ChildFile, String> {
        let result = self.call(|env| {
            let handle_value = env.new_string(handle)?;
            let name_value = env.new_string(name)?;
            let mime_value = env.new_string(mime)?;
            let value = env.call_static_method(
                &self.bridge,
                "createChild",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/String;",
                &[
                    JValue::Object(&handle_value),
                    JValue::Object(&name_value),
                    JValue::Object(&mime_value),
                    JValue::Bool(if replace { JNI_TRUE } else { JNI_FALSE }),
                ],
            )?;
            let object = value.l()?;
            let text = JString::from(object);
            Ok(jstring_to_string(env, &text))
        })?;
        let mut parts = result.split('\u{0}');
        let status = parts.next().unwrap_or("");
        if status == "OK" {
            let fd_text = parts.next().unwrap_or("-1");
            let actual_name = parts.next().unwrap_or(name);
            let fd = fd_text.parse::<i32>().unwrap_or(-1);
            if fd < 0 {
                return Err("The output file could not be opened.".to_string());
            }
            Ok(ChildFile {
                fd,
                name: actual_name.to_string(),
            })
        } else {
            let message = parts
                .next()
                .unwrap_or("The output file could not be created.");
            Err(message.to_string())
        }
    }

    fn copy_to_clipboard(&self, text: &str) -> AppResult<()> {
        let result = self.call(|env| {
            let value = env.new_string(text)?;
            let copied = env.call_static_method(
                &self.bridge,
                "copyText",
                "(Ljava/lang/String;)Z",
                &[JValue::Object(&value)],
            )?;
            copied.z()
        });
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(platform_error(
                "The clipboard is not available right now.".to_string(),
            )),
            Err(message) => Err(platform_error(message)),
        }
    }

    fn is_facebook_configured(&self) -> bool {
        self.call_bool("isFacebookConfigured", "()Z", &[])
            .unwrap_or(false)
    }

    fn start_facebook_login(&self) {
        if let Err(message) = self.call_void("startFacebookLogin", "()V", &[]) {
            push_event(PlatformEvent::Facebook(FacebookLoginResult {
                status: PickStatus::Error,
                access_token: String::new(),
                user_id: String::new(),
                expires_at_ms: 0,
                message: format!("Facebook login could not be started: {message}"),
            }));
        }
    }

    fn facebook_logout(&self) {
        let _ = self.call_void("facebookLogout", "()V", &[]);
    }

    fn secure_put(&self, key: &str, value: &str) -> AppResult<()> {
        let result = self.call(|env| {
            let key_value = env.new_string(key)?;
            let value_value = env.new_string(value)?;
            let stored = env.call_static_method(
                &self.bridge,
                "securePut",
                "(Ljava/lang/String;Ljava/lang/String;)Z",
                &[JValue::Object(&key_value), JValue::Object(&value_value)],
            )?;
            stored.z()
        });
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(platform_error(
                "Secure storage could not save the authentication state.".to_string(),
            )),
            Err(message) => Err(platform_error(message)),
        }
    }

    fn secure_get(&self, key: &str) -> AppResult<Option<String>> {
        let result = self.call(|env| {
            let key_value = env.new_string(key)?;
            let value = env.call_static_method(
                &self.bridge,
                "secureGet",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&key_value)],
            )?;
            let object = value.l()?;
            let text = JString::from(object);
            Ok(jstring_to_string(env, &text))
        });
        match result {
            Ok(text) if text == "M" => Ok(None),
            Ok(text) => {
                if let Some(value) = text.strip_prefix("K\u{0}") {
                    Ok(Some(value.to_string()))
                } else if let Some(message) = text.strip_prefix("E\u{0}") {
                    Err(platform_error(message.to_string()))
                } else {
                    Err(platform_error(
                        "Secure storage returned an unreadable value.".to_string(),
                    ))
                }
            }
            Err(message) => Err(platform_error(message)),
        }
    }

    fn secure_delete(&self, key: &str) -> AppResult<()> {
        let result = self.call(|env| {
            let key_value = env.new_string(key)?;
            let deleted = env.call_static_method(
                &self.bridge,
                "secureDelete",
                "(Ljava/lang/String;)Z",
                &[JValue::Object(&key_value)],
            )?;
            deleted.z()
        });
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(platform_error(
                "Secure storage could not remove the authentication state.".to_string(),
            )),
            Err(message) => Err(platform_error(message)),
        }
    }

    fn is_system_dark(&self) -> bool {
        self.call_bool("isSystemDark", "()Z", &[]).unwrap_or(false)
    }

    fn reduce_motion_enabled(&self) -> bool {
        self.call_bool("reduceMotionEnabled", "()Z", &[])
            .unwrap_or(false)
    }

    fn finish_app(&self) {
        let _ = self.call_void("finishApp", "()V", &[]);
    }

    fn take_events(&self) -> Vec<PlatformEvent> {
        match self.events.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => Vec::new(),
        }
    }

    fn app_version(&self) -> String {
        self.version.clone()
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_friendscope_app_NativeBridge_onFilePickResult<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    request_id: jlong,
    status: jint,
    fd: jint,
    name: JString<'local>,
    size: jlong,
) {
    let name = jstring_to_string(&mut env, &name);
    push_event(PlatformEvent::File(PickedFile {
        request_id: request_id.max(0) as u64,
        status: PickStatus::from_code(status),
        fd,
        name,
        size,
    }));
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_friendscope_app_NativeBridge_onDirectoryPickResult<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    request_id: jlong,
    status: jint,
    tree_uri: JString<'local>,
    name: JString<'local>,
) {
    let handle = jstring_to_string(&mut env, &tree_uri);
    let name = jstring_to_string(&mut env, &name);
    push_event(PlatformEvent::Directory(PickedDirectory {
        request_id: request_id.max(0) as u64,
        status: PickStatus::from_code(status),
        handle,
        name,
    }));
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_friendscope_app_NativeBridge_onFacebookResult<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    status: jint,
    access_token: JString<'local>,
    user_id: JString<'local>,
    expires_at: jlong,
    message: JString<'local>,
) {
    let access_token = jstring_to_string(&mut env, &access_token);
    let user_id = jstring_to_string(&mut env, &user_id);
    let message = jstring_to_string(&mut env, &message);
    push_event(PlatformEvent::Facebook(FacebookLoginResult {
        status: PickStatus::from_code(status),
        access_token,
        user_id,
        expires_at_ms: expires_at,
        message,
    }));
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_friendscope_app_NativeBridge_onBackPressed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    push_event(PlatformEvent::BackRequested);
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_friendscope_app_NativeBridge_onSystemThemeChanged<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    dark: jboolean,
) {
    push_event(PlatformEvent::SystemThemeChanged(dark != JNI_FALSE));
}
