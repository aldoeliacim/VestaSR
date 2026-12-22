//! The log: `<dir>/<name>.log`, one line a write (the original's `vesta_log`).

use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

struct State {
    file: Option<File>,
}

static LOG: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    LOG.get_or_init(|| Mutex::new(State { file: None }))
}

/// Opens `<dir>/<name>.log` for writing. Called when the provider is loaded.
pub fn open(dir: &str, name: &str) {
    let path = format!("{}{}.log", dir, name);
    let f = File::create(path).ok();
    *state().lock().unwrap() = State { file: f };
}

#[cfg(test)]
static CAPTURE: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

/// Test hook: every line `vesta_log` was given (the file is not needed).
#[cfg(test)]
pub fn captured() -> &'static Mutex<Vec<String>> {
    CAPTURE.get_or_init(|| Mutex::new(Vec::new()))
}

/// One log line.
pub fn vesta_log(msg: &str) {
    let mut st = state().lock().unwrap();
    #[cfg(test)]
    captured().lock().unwrap().push(msg.to_string());
    let Some(f) = st.file.as_mut() else { return };
    let ts = timestamp();
    let _ = write!(f, "{}.{:03} {}", ts.0, ts.1, msg);
    let _ = f.flush();
}

#[cfg(unix)]
fn timestamp() -> (String, u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    (
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec),
        now.subsec_millis(),
    )
}

#[cfg(windows)]
fn timestamp() -> (String, u32) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let st = unsafe { GetLocalTime() };
    (
        format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond),
        now.subsec_millis(),
    )
}
