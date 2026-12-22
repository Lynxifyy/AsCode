//! The optional Discord Social SDK adapter, used on Android when a build ships
//! it.
//!
//! The SDK is a C++ library; the JNI-free way to use it from Rust without
//! inventing its ABI is a tiny C shim that the Android build compiles when the
//! SDK is present (`android/cpp/ascode_presence_shim.cpp`). The shim exports
//! two C functions, and this module resolves them at run time with `dlsym`:
//! a build without the SDK still links, and the caller falls back to the
//! bridge.
//!
//! ```c
//! int ascode_presence_set_activity(const char *activity_json);
//! int ascode_presence_clear_activity(void);
//! ```

use crate::model::DiscordActivity;
use crate::transport::{PresenceError, PresenceTransport};

/// True when the shim is linked into this build.
pub fn available() -> bool {
    #[cfg(all(target_os = "android", feature = "discord-android-sdk"))]
    {
        imp::symbols().is_some()
    }
    #[cfg(not(all(target_os = "android", feature = "discord-android-sdk")))]
    {
        false
    }
}

pub struct SocialSdk {
    #[cfg(all(target_os = "android", feature = "discord-android-sdk"))]
    symbols: imp::Symbols,
}

impl SocialSdk {
    pub fn new() -> Result<Self, PresenceError> {
        #[cfg(all(target_os = "android", feature = "discord-android-sdk"))]
        {
            let symbols = imp::symbols().ok_or_else(|| {
                PresenceError::Unsupported(
                    "the Discord Social SDK shim is not linked into this build".into(),
                )
            })?;
            Ok(SocialSdk { symbols })
        }
        #[cfg(not(all(target_os = "android", feature = "discord-android-sdk")))]
        {
            Err(PresenceError::Unsupported(
                "build with --features discord-android-sdk on Android".into(),
            ))
        }
    }
}

impl PresenceTransport for SocialSdk {
    fn connect(&mut self) -> Result<(), PresenceError> {
        Ok(())
    }

    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
        let payload = activity.to_payload().to_string();
        call(&payload)
    }

    fn clear_activity(&mut self) -> Result<(), PresenceError> {
        call("")
    }

    fn disconnect(&mut self) {
        let _ = call("");
    }

    fn connected(&self) -> bool {
        true
    }
}

#[cfg(all(target_os = "android", feature = "discord-android-sdk"))]
fn call(payload: &str) -> Result<(), PresenceError> {
    let symbols =
        imp::symbols().ok_or_else(|| PresenceError::Unsupported("the shim went away".into()))?;
    let text = std::ffi::CString::new(payload.replace('\0', ""))
        .map_err(|_| PresenceError::Protocol("activity holds a NUL".into()))?;
    let code = if payload.is_empty() {
        unsafe { (symbols.clear)() }
    } else {
        unsafe { (symbols.set_activity)(text.as_ptr()) }
    };
    if code == 0 {
        Ok(())
    } else {
        Err(PresenceError::Protocol(format!(
            "the Social SDK shim returned {code}"
        )))
    }
}

#[cfg(not(all(target_os = "android", feature = "discord-android-sdk")))]
fn call(_payload: &str) -> Result<(), PresenceError> {
    Err(PresenceError::Unsupported(
        "the Discord Social SDK is not part of this build".into(),
    ))
}

#[cfg(all(target_os = "android", feature = "discord-android-sdk"))]
mod imp {
    use std::ffi::{c_char, c_int, CStr};

    pub struct Symbols {
        pub set_activity: unsafe extern "C" fn(*const c_char) -> c_int,
        pub clear: unsafe extern "C" fn() -> c_int,
    }

    /// Resolve the shim once. `RTLD_DEFAULT` searches the whole process, which
    /// includes the libraries the APK loaded.
    pub fn symbols() -> Option<Symbols> {
        static ONCE: std::sync::OnceLock<Option<Symbols>> = std::sync::OnceLock::new();
        *ONCE.get_or_init(|| unsafe {
            let set = libc::dlsym(libc::RTLD_DEFAULT, c"ascode_presence_set_activity".as_ptr());
            let clear = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"ascode_presence_clear_activity".as_ptr(),
            );
            if set.is_null() || clear.is_null() {
                return None;
            }
            let _ = CStr::from_ptr(c"ascode_presence_set_activity".as_ptr());
            Some(Symbols {
                set_activity: std::mem::transmute(set),
                clear: std::mem::transmute(clear),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_feature_the_sdk_is_unavailable() {
        #[cfg(not(all(target_os = "android", feature = "discord-android-sdk")))]
        {
            assert!(!available());
            let error = SocialSdk::new().err().expect("a clean error");
            assert!(matches!(error, PresenceError::Unsupported(_)));
        }
    }
}
