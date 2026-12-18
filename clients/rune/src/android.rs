//! The Android entry point. Rune's `android_main!` would export `JNI_OnLoad` for us; this one does the same and also
//! keeps ART's `JavaVM`, which the player engine (mpv.rs) hands to FFmpeg: MediaCodec decoding and mpv's AudioTrack
//! output both call into Java through it.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};

static JAVA_VM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// ART's `JavaVM*`, null before `JNI_OnLoad`.
pub(crate) fn java_vm() -> *mut c_void { JAVA_VM.load(Ordering::Acquire) }

/// Called by ART when `RuneActivity` loads libjasktv_rune.so.
///
/// # Safety
/// Only ART calls this, with a valid `JavaVM*`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut c_void, _reserved: *mut c_void) -> i32 {
    JAVA_VM.store(vm, Ordering::Release);
    // SAFETY: `vm` is the JavaVM ART passed to this JNI_OnLoad.
    unsafe { rune::__android::jni_on_load(vm, crate::start) }
}
