//! What the Android build needs from Android itself, beyond what Rune gives: the JavaVM (FFmpeg's MediaCodec decoder
//! and mpv's AudioTrack output call into Java through it), a Wi-Fi multicast lock (so core's mDNS sees the other
//! jaskTV devices on the network; Android drops multicast without one) and the local time of day.

use std::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

static JAVA_VM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn java_vm() -> *mut c_void { JAVA_VM.load(Ordering::Acquire) }

/// Called by Android when it loads libjasktv_rune.so (RuneView's System.loadLibrary): keeps the JavaVM, takes the
/// multicast lock, then starts the app the way `rune::android_main!` would.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut c_void, _reserved: *mut c_void) -> i32 {
    JAVA_VM.store(vm, Ordering::Release);
    // SAFETY: Android calls JNI_OnLoad on a thread attached to `vm`.
    if let Err(e) = unsafe { multicast_lock(vm) } { eprintln!("jasktv: no multicast lock ({e}); other devices may not be found"); }
    unsafe { rune::__android::jni_on_load(vm, crate::start) }
}

// JNI by function-table slot (jni.h, JNI 1.6): JNIEnv is a pointer to the table of function pointers.
const FIND_CLASS: usize = 6;
const EXCEPTION_CLEAR: usize = 17;
const NEW_GLOBAL_REF: usize = 21;
const DELETE_LOCAL_REF: usize = 23;
const GET_OBJECT_CLASS: usize = 31;
const GET_METHOD_ID: usize = 33;
const CALL_OBJECT_METHOD_A: usize = 36;
const CALL_VOID_METHOD_A: usize = 63;
const GET_STATIC_METHOD_ID: usize = 113;
const CALL_STATIC_OBJECT_METHOD_A: usize = 116;
const CALL_STATIC_BOOLEAN_METHOD_A: usize = 119;
const CALL_STATIC_VOID_METHOD_A: usize = 143;
const NEW_STRING_UTF: usize = 167;
const EXCEPTION_CHECK: usize = 228;
const VM_ATTACH: usize = 4;
const VM_DETACH: usize = 5;
const VM_GET_ENV: usize = 6;
const JNI_VERSION_1_6: c_int = 0x0001_0006;

type Env = *mut *const *const c_void;
type Obj = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
union JValue { l: Obj, z: u8, f: f32, _j: i64 }

struct Jni(Env);

impl Jni {
    unsafe fn slot<T>(&self, i: usize) -> T {
        // SAFETY: `self.0` is an attached JNIEnv; slot `i` holds the function whose signature `T` is (jni.h).
        unsafe { std::mem::transmute_copy::<*const c_void, T>(&*(*self.0).add(i)) }
    }
    /// Fails, clearing it, if the last call threw.
    unsafe fn check(&self, what: &str) -> Result<(), String> {
        unsafe {
            let threw: unsafe extern "C" fn(Env) -> u8 = self.slot(EXCEPTION_CHECK);
            if threw(self.0) == 0 { return Ok(()); }
            let clear: unsafe extern "C" fn(Env) = self.slot(EXCEPTION_CLEAR);
            clear(self.0);
        }
        Err(format!("{what} threw"))
    }
    unsafe fn string(&self, s: &CStr) -> Obj {
        unsafe { let f: unsafe extern "C" fn(Env, *const c_char) -> Obj = self.slot(NEW_STRING_UTF); f(self.0, s.as_ptr()) }
    }
    unsafe fn method(&self, obj: Obj, name: &CStr, sig: &CStr) -> Result<*mut c_void, String> {
        unsafe {
            let class_of: unsafe extern "C" fn(Env, Obj) -> Obj = self.slot(GET_OBJECT_CLASS);
            let get: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = self.slot(GET_METHOD_ID);
            let class = class_of(self.0, obj);
            let id = get(self.0, class, name.as_ptr(), sig.as_ptr());
            self.drop_local(class);
            self.check(&name.to_string_lossy())?;
            Ok(id)
        }
    }
    unsafe fn call_object(&self, obj: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<Obj, String> {
        unsafe {
            let id = self.method(obj, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = self.slot(CALL_OBJECT_METHOD_A);
            let out = call(self.0, obj, id, args.as_ptr());
            self.check(&name.to_string_lossy())?;
            if out.is_null() { return Err(format!("{} gave nothing", name.to_string_lossy())); }
            Ok(out)
        }
    }
    unsafe fn call_void(&self, obj: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<(), String> {
        unsafe {
            let id = self.method(obj, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) = self.slot(CALL_VOID_METHOD_A);
            call(self.0, obj, id, args.as_ptr());
            self.check(&name.to_string_lossy())
        }
    }
    unsafe fn static_method(&self, class: Obj, name: &CStr, sig: &CStr) -> Result<*mut c_void, String> {
        unsafe {
            let get: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = self.slot(GET_STATIC_METHOD_ID);
            let id = get(self.0, class, name.as_ptr(), sig.as_ptr());
            self.check(&name.to_string_lossy())?;
            Ok(id)
        }
    }
    unsafe fn call_static_void(&self, class: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<(), String> {
        unsafe {
            let id = self.static_method(class, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) = self.slot(CALL_STATIC_VOID_METHOD_A);
            call(self.0, class, id, args.as_ptr());
            self.check(&name.to_string_lossy())
        }
    }
    unsafe fn call_static_bool(&self, class: Obj, name: &CStr, sig: &CStr, args: &[JValue]) -> Result<bool, String> {
        unsafe {
            let id = self.static_method(class, name, sig)?;
            let call: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> u8 = self.slot(CALL_STATIC_BOOLEAN_METHOD_A);
            let out = call(self.0, class, id, args.as_ptr());
            self.check(&name.to_string_lossy())?;
            Ok(out != 0)
        }
    }
    unsafe fn drop_local(&self, obj: Obj) {
        if obj.is_null() { return; }
        unsafe { let f: unsafe extern "C" fn(Env, Obj) = self.slot(DELETE_LOCAL_REF); f(self.0, obj) }
    }
}

/// `WifiManager.createMulticastLock("jasktv").acquire()`, held for the life of the process.
unsafe fn multicast_lock(vm: *mut c_void) -> Result<(), String> {
    unsafe {
        let vm = vm as *mut *const *const c_void;
        if vm.is_null() { return Err("no JavaVM".into()); }
        let get_env: unsafe extern "C" fn(*mut *const *const c_void, *mut Env, c_int) -> c_int =
            std::mem::transmute_copy::<*const c_void, _>(&*(*vm).add(VM_GET_ENV));
        let mut env: Env = std::ptr::null_mut();
        if get_env(vm, &mut env, JNI_VERSION_1_6) != 0 || env.is_null() { return Err("this thread has no JNIEnv".into()); }
        let j = Jni(env);
        let find: unsafe extern "C" fn(Env, *const c_char) -> Obj = j.slot(FIND_CLASS);
        let thread = find(env, c"android/app/ActivityThread".as_ptr());
        j.check("ActivityThread")?;
        let get_static: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = j.slot(GET_STATIC_METHOD_ID);
        let current = get_static(env, thread, c"currentApplication".as_ptr(), c"()Landroid/app/Application;".as_ptr());
        j.check("currentApplication")?;
        let call_static: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = j.slot(CALL_STATIC_OBJECT_METHOD_A);
        let app = call_static(env, thread, current, std::ptr::null());
        j.check("currentApplication()")?;
        j.drop_local(thread);
        if app.is_null() { return Err("no Application yet".into()); }
        let name = j.string(c"wifi");
        let wifi = j.call_object(app, c"getSystemService", c"(Ljava/lang/String;)Ljava/lang/Object;", &[JValue { l: name }])?;
        j.drop_local(name);
        let tag = j.string(c"jasktv");
        let lock = j.call_object(wifi, c"createMulticastLock", c"(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;", &[JValue { l: tag }])?;
        j.drop_local(tag);
        j.call_void(lock, c"setReferenceCounted", c"(Z)V", &[JValue { z: 0 }])?;
        j.call_void(lock, c"acquire", c"()V", &[])?;
        // A global reference keeps the lock (and so the multicast) for the life of the app.
        let global: unsafe extern "C" fn(Env, Obj) -> Obj = j.slot(NEW_GLOBAL_REF);
        global(env, lock);
        for o in [lock, wifi, app] { j.drop_local(o); }
        Ok(())
    }
}

/// Tells JaskActivity whether the player is up, so a phone turns on its side to play and back upright after (and may
/// go to picture in picture). Only calls Java when it changes, from a short-lived thread of its own.
pub(crate) fn set_playing(on: bool) {
    use std::sync::atomic::AtomicU8;
    static LAST: AtomicU8 = AtomicU8::new(2);
    if LAST.swap(on as u8, Ordering::AcqRel) == on as u8 { return; }
    std::thread::spawn(move || {
        let r = with_activity(|j, class| unsafe { j.call_static_void(class, c"setPlaying", c"(Z)V", &[JValue { z: on as u8 }]) });
        if let Err(e) = r { eprintln!("jasktv: rotation not changed ({e})"); }
    });
}

/// Asks a TV for a refresh rate that is a whole multiple of `fps` (0 gives the choice back). True when the display
/// is switching, so the caller can hold the picture while the TV re-syncs. Blocks briefly; call off the UI thread.
pub(crate) fn match_frame_rate(fps: f32) -> bool {
    with_activity(|j, class| unsafe { j.call_static_bool(class, c"matchFrameRate", c"(F)Z", &[JValue { f: fps }]) })
        .unwrap_or_else(|e| { eprintln!("jasktv: frame rate not matched ({e})"); false })
}

/// Called by JaskActivity when it stops (home, screen off, picture in picture closed): pauses the player.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_jasktv_rune_JaskActivityKt_nativeStopped(_env: *mut c_void, _class: *mut c_void) {
    crate::mpv::pause_now();
}

/// Runs `f` with JaskActivity's class on this thread, attaching it to the JavaVM for the call when it isn't already.
fn with_activity<T>(f: impl FnOnce(&Jni, Obj) -> Result<T, String>) -> Result<T, String> {
    let vm = java_vm() as *mut *const *const c_void;
    if vm.is_null() { return Err("no JavaVM".into()); }
    unsafe {
        let get_env: unsafe extern "C" fn(*mut *const *const c_void, *mut Env, c_int) -> c_int =
            std::mem::transmute_copy::<*const c_void, _>(&*(*vm).add(VM_GET_ENV));
        let attach: unsafe extern "C" fn(*mut *const *const c_void, *mut Env, *mut c_void) -> c_int =
            std::mem::transmute_copy::<*const c_void, _>(&*(*vm).add(VM_ATTACH));
        let detach: unsafe extern "C" fn(*mut *const *const c_void) -> c_int =
            std::mem::transmute_copy::<*const c_void, _>(&*(*vm).add(VM_DETACH));
        let mut env: Env = std::ptr::null_mut();
        let attached = get_env(vm, &mut env, JNI_VERSION_1_6) == 0 && !env.is_null();
        if !attached && (attach(vm, &mut env, std::ptr::null_mut()) != 0 || env.is_null()) { return Err("could not attach".into()); }
        let out = (|| {
            let j = Jni(env);
            let app = current_application(&j)?;
            // An attached native thread sees only the system classes, so the app's own class comes from its loader.
            let loader = j.call_object(app, c"getClassLoader", c"()Ljava/lang/ClassLoader;", &[])?;
            let name = j.string(c"app.jasktv.rune.JaskActivity");
            let class = j.call_object(loader, c"loadClass", c"(Ljava/lang/String;)Ljava/lang/Class;", &[JValue { l: name }]);
            j.drop_local(name);
            let class = class?;
            let r = f(&j, class);
            for o in [class, loader, app] { j.drop_local(o); }
            r
        })();
        if !attached { detach(vm); }
        out
    }
}

/// `ActivityThread.currentApplication()`.
unsafe fn current_application(j: &Jni) -> Result<Obj, String> {
    unsafe {
        let find: unsafe extern "C" fn(Env, *const c_char) -> Obj = j.slot(FIND_CLASS);
        let thread = find(j.0, c"android/app/ActivityThread".as_ptr());
        j.check("ActivityThread")?;
        let get_static: unsafe extern "C" fn(Env, Obj, *const c_char, *const c_char) -> *mut c_void = j.slot(GET_STATIC_METHOD_ID);
        let current = get_static(j.0, thread, c"currentApplication".as_ptr(), c"()Landroid/app/Application;".as_ptr());
        j.check("currentApplication")?;
        let call_static: unsafe extern "C" fn(Env, Obj, *mut c_void, *const JValue) -> Obj = j.slot(CALL_STATIC_OBJECT_METHOD_A);
        let app = call_static(j.0, thread, current, std::ptr::null());
        j.check("currentApplication()")?;
        j.drop_local(thread);
        if app.is_null() { return Err("no Application yet".into()); }
        Ok(app)
    }
}

#[repr(C)]
struct Tm { sec: c_int, min: c_int, hour: c_int, mday: c_int, mon: c_int, year: c_int, wday: c_int, yday: c_int, isdst: c_int, gmtoff: c_long, zone: *const c_char }

unsafe extern "C" {
    fn localtime_r(t: *const c_long, out: *mut Tm) -> *mut Tm;
}

/// Minutes since local midnight, `offset` seconds from now (bionic reads the device's time zone).
pub fn local_minutes(offset: i64) -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let t = (now + offset) as c_long;
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    if unsafe { localtime_r(&t, &mut tm) }.is_null() { return (now + offset).div_euclid(60).rem_euclid(1440); }
    (tm.hour * 60 + tm.min) as i64
}

/// The local time `seconds` from now ("9:41 PM"), as the Windows build shows it.
pub fn wall_time(seconds: f64) -> String {
    let minutes = local_minutes(seconds.max(0.0) as i64);
    let hour = minutes / 60;
    format!("{}:{:02} {}", (hour + 11) % 12 + 1, minutes % 60, if hour < 12 { "AM" } else { "PM" })
}
