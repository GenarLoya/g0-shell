//! Comprobar una contraseña con PAM (para la pantalla de bloqueo).
//!
//! Servicio: /etc/pam.d/gpui-shell-lock si existe; si no, `login` (lo mismo que usan
//! swaylock y hyprlock). Con `login`, pam_faillock cuenta los fallos igual que en la TTY.
//! FFI directa a libpam: no hace falta ninguna dependencia nueva.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
};

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conv: *const PamConv, pamh: *mut *mut c_void) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut c_void, errnum: c_int) -> *const c_char;
}

/// Responde a PAM: la contraseña a las preguntas ocultas; vacío a las visibles y nada a
/// los avisos. PAM libera las respuestas con free(), por eso van con calloc/strdup.
extern "C" fn conversation(
    n: c_int,
    msgs: *mut *const PamMessage,
    resp: *mut *mut PamResponse,
    data: *mut c_void,
) -> c_int {
    if n <= 0 || msgs.is_null() || resp.is_null() {
        return PAM_CONV_ERR;
    }
    unsafe {
        let out = libc::calloc(n as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
        if out.is_null() {
            return PAM_CONV_ERR;
        }
        let password = data as *const c_char;
        for i in 0..n as usize {
            // Linux-PAM: msgs apunta a un arreglo de punteros.
            let m = *msgs.add(i);
            let style = if m.is_null() { 0 } else { (*m).msg_style };
            let r = &mut *out.add(i);
            r.resp_retcode = 0;
            r.resp = match style {
                PAM_PROMPT_ECHO_OFF => libc::strdup(password),
                PAM_PROMPT_ECHO_ON => libc::strdup(c"".as_ptr()),
                _ => ptr::null_mut(),
            };
        }
        *resp = out;
    }
    PAM_SUCCESS
}

fn service() -> &'static CStr {
    if std::path::Path::new("/etc/pam.d/gpui-shell-lock").exists() { c"gpui-shell-lock" } else { c"login" }
}

/// ¿Es `password` la contraseña de `user`? Bloquea (PAM puede tardar ~2 s al fallar).
pub fn authenticate(user: &str, password: &str) -> Result<(), String> {
    let user = CString::new(user).map_err(|_| "invalid user".to_string())?;
    let password = CString::new(password).map_err(|_| "invalid password".to_string())?;
    let conv = PamConv { conv: conversation, appdata_ptr: password.as_ptr() as *mut c_void };
    let mut pamh: *mut c_void = ptr::null_mut();
    unsafe {
        let rc = pam_start(service().as_ptr(), user.as_ptr(), &conv, &mut pamh);
        if rc != PAM_SUCCESS {
            return Err(format!("PAM failed to start ({rc})"));
        }
        let rc = pam_authenticate(pamh, 0);
        let result = if rc == PAM_SUCCESS {
            Ok(())
        } else {
            // 7 = PAM_AUTH_ERR (contraseña mal); el resto, con el texto de PAM.
            let text = CStr::from_ptr(pam_strerror(pamh, rc)).to_string_lossy().into_owned();
            Err(if rc == 7 { "Wrong password".to_string() } else { text })
        };
        pam_end(pamh, rc);
        result
    }
}
