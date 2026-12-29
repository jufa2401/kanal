//! Luna bus calls from a native app: libluna-service2 and GLib from the TV, loaded at run time. An anonymous
//! registration on its own GLib main context, LSCallOneReply, and the context pumped until the reply comes
//! (the recipe ytnative/plx-native use on webOS 5). One Luna per thread that uses it.

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::time::{Duration, Instant};

type ReplyFn = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool;

struct Api {
    _ls: Library,
    _glib: Library,
    error_init: unsafe extern "C" fn(*mut c_void) -> bool,
    error_free: unsafe extern "C" fn(*mut c_void),
    register: unsafe extern "C" fn(*const c_char, *mut *mut c_void, *mut c_void) -> bool,
    attach: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool,
    call_one: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, ReplyFn, *mut c_void, *mut c_ulong, *mut c_void) -> bool,
    call_many: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, ReplyFn, *mut c_void, *mut c_ulong, *mut c_void) -> bool,
    cancel: unsafe extern "C" fn(*mut c_void, c_ulong, *mut c_void) -> bool,
    payload: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    context_new: unsafe extern "C" fn() -> *mut c_void,
    iteration: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
}

pub struct Luna {
    api: Api,
    handle: *mut c_void,
    context: *mut c_void,
}

/// Messages of a subscription, collected by its callback (on the thread pumping the context)
pub type Events = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

extern "C" fn on_event(_h: *mut c_void, message: *mut c_void, ctx: *mut c_void) -> bool {
    // SAFETY: ctx is the box `subscribe` leaked, so it is alive; its Api is inside the Luna whose pump or call is running this
    // callback (the Luna must stay where it was at `subscribe`: its users keep it in one local). The payload is a string
    // owned by the message, copied before the callback returns
    unsafe {
        let sub = &*(ctx as *const (Events, *const Api));
        let p = ((*sub.1).payload)(message);
        if !p.is_null() {
            sub.0.lock().unwrap().push(CStr::from_ptr(p).to_string_lossy().into_owned());
        }
    }
    true
}

/// LSError is {int, char*, char*, int, char*, void*, unsigned long} on 32-bit ARM; room to spare
#[repr(C, align(8))]
struct LsError([u8; 64]);

extern "C" fn on_reply(_h: *mut c_void, message: *mut c_void, ctx: *mut c_void) -> bool {
    // SAFETY: ctx is the slot `call` boxed: alive while it waits, and leaked if it gives up, so a late reply finds it too. Only
    // this callback writes it, on the thread pumping the context. The Api is inside the Luna being pumped, and the payload
    // is a string owned by the message, copied here
    unsafe {
        let slot = &mut *(ctx as *mut (Option<String>, *const Api));
        let api = &*slot.1;
        let p = (api.payload)(message);
        if !p.is_null() {
            slot.0 = Some(CStr::from_ptr(p).to_string_lossy().into_owned());
        }
    }
    true
}

impl Luna {
    /// name: the bus name to register as (None: anonymous). The installed app's role file lets only
    /// com.webos.media.client.* call com.webos.media; an anonymous client is refused ("Message status unknown").
    pub fn new(name: Option<&str>) -> Result<Luna, String> {
        let name_c = name.map(|n| CString::new(n).unwrap());
        // SAFETY: the field types are the C signatures of these functions, and the libraries stay loaded in the Api beside them. err
        // is larger than an LSError and set up by LSErrorInit before use; its message (at offset 4 on the TV's 32-bit ARM) is
        // read before LSErrorFree. name_ptr is null or name_c, which outlives the call
        unsafe {
            let ls = Library::new("libluna-service2.so.3").map_err(|e| e.to_string())?;
            let glib = Library::new("libglib-2.0.so.0").map_err(|e| e.to_string())?;
            macro_rules! sym {
                ($lib:expr, $name:literal) => {
                    *$lib.get($name).map_err(|e| format!("{}: {e}", String::from_utf8_lossy($name)))?
                };
            }
            let api = Api {
                error_init: sym!(ls, b"LSErrorInit\0"),
                error_free: sym!(ls, b"LSErrorFree\0"),
                register: sym!(ls, b"LSRegister\0"),
                attach: sym!(ls, b"LSGmainContextAttach\0"),
                call_one: sym!(ls, b"LSCallOneReply\0"),
                call_many: sym!(ls, b"LSCall\0"),
                cancel: sym!(ls, b"LSCallCancel\0"),
                payload: sym!(ls, b"LSMessageGetPayload\0"),
                context_new: sym!(glib, b"g_main_context_new\0"),
                iteration: sym!(glib, b"g_main_context_iteration\0"),
                _ls: ls,
                _glib: glib,
            };
            let mut err = LsError([0; 64]);
            (api.error_init)(err.0.as_mut_ptr() as *mut c_void);
            let mut handle = std::ptr::null_mut();
            let name_ptr = name_c.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null());
            if !(api.register)(name_ptr, &mut handle, err.0.as_mut_ptr() as *mut c_void) {
                // LSError: int error_code, char *message
                let code = i32::from_ne_bytes(err.0[0..4].try_into().unwrap());
                let msg_ptr = usize::from_ne_bytes(err.0[4..4 + size_of::<usize>()].try_into().unwrap()) as *const c_char;
                let msg = if msg_ptr.is_null() { String::new() } else { CStr::from_ptr(msg_ptr).to_string_lossy().into_owned() };
                (api.error_free)(err.0.as_mut_ptr() as *mut c_void);
                return Err(format!("LSRegister({}) failed: {code} {msg}", name.unwrap_or("anonymous")));
            }
            let context = (api.context_new)();
            if !(api.attach)(handle, context, err.0.as_mut_ptr() as *mut c_void) {
                (api.error_free)(err.0.as_mut_ptr() as *mut c_void);
                return Err("LSGmainContextAttach failed".into());
            }
            Ok(Luna { api, handle, context })
        }
    }

    /// One call, its reply as JSON text (a refusal is the service's own JSON, with returnValue false)
    pub fn call(&self, uri: &str, payload: &str, budget: Duration) -> Result<String, String> {
        let (u, p) = (CString::new(uri).unwrap(), CString::new(payload).unwrap());
        let mut slot: Box<(Option<String>, *const Api)> = Box::new((None, &self.api as *const Api));
        let mut token: c_ulong = 0;
        let mut err = LsError([0; 64]);
        // SAFETY: handle and context are this Luna's own, registered in `new`; u, p, token and err outlive the call. ctx points at the
        // boxed slot, which is freed only after the one reply has come (or when the call was never sent) and leaked otherwise
        unsafe {
            (self.api.error_init)(err.0.as_mut_ptr() as *mut c_void);
            let ctx = &mut *slot as *mut (Option<String>, *const Api) as *mut c_void;
            if !(self.api.call_one)(self.handle, u.as_ptr(), p.as_ptr(), on_reply, ctx, &mut token, err.0.as_mut_ptr() as *mut c_void) {
                (self.api.error_free)(err.0.as_mut_ptr() as *mut c_void);
                return Err(format!("LSCallOneReply {uri} failed"));
            }
            let start = Instant::now();
            while slot.0.is_none() {
                if (self.api.iteration)(self.context, 0) == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if start.elapsed() > budget {
                    // The slot stays alive (leaked) in case the reply comes later
                    let _ = Box::into_raw(slot);
                    return Err(format!("{uri}: no reply in {} ms", budget.as_millis()));
                }
            }
        }
        Ok(slot.0.take().unwrap())
    }

    /// A subscription: every message goes to events while the context is pumped (pump). Returns the token for
    /// cancel. The callback context is leaked on purpose: a late message must find it alive.
    pub fn subscribe(&self, uri: &str, payload: &str, events: Events) -> Result<c_ulong, String> {
        let (u, p) = (CString::new(uri).unwrap(), CString::new(payload).unwrap());
        let ctx = Box::into_raw(Box::new((events, &self.api as *const Api))) as *mut c_void;
        let mut token: c_ulong = 0;
        let mut err = LsError([0; 64]);
        // SAFETY: handle is this Luna's own; u, p, token and err outlive the call, and ctx is leaked, so it is valid for every message
        unsafe {
            (self.api.error_init)(err.0.as_mut_ptr() as *mut c_void);
            if !(self.api.call_many)(self.handle, u.as_ptr(), p.as_ptr(), on_event, ctx, &mut token, err.0.as_mut_ptr() as *mut c_void) {
                (self.api.error_free)(err.0.as_mut_ptr() as *mut c_void);
                return Err(format!("LSCall {uri} failed"));
            }
        }
        Ok(token)
    }

    pub fn cancel(&self, token: c_ulong) {
        let mut err = LsError([0; 64]);
        // SAFETY: handle is this Luna's own and err an initialised LSError; an unknown token is an error reply, not a bad access
        unsafe {
            (self.api.error_init)(err.0.as_mut_ptr() as *mut c_void);
            if !(self.api.cancel)(self.handle, token, err.0.as_mut_ptr() as *mut c_void) {
                (self.api.error_free)(err.0.as_mut_ptr() as *mut c_void);
            }
        }
    }

    /// Delivers whatever messages have arrived (non-blocking)
    pub fn pump(&self) {
        // SAFETY: context is the one `new` made, never unreferenced, and iterated only by the thread that owns this Luna
        unsafe { while (self.api.iteration)(self.context, 0) != 0 {} }
    }
}
