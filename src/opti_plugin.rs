//! Vesta SR's tab in OptiScaler's menu, through its plugin API (optiscaler/optiscaler_plugin.h). OptiScaler
//! calls `OptiPluginInit` when it loads this DLL as a custom upscaler (custom\<name>\ffx or ffx_vk) - once per
//! module, and it never unloads one. The tab holds what OptiScaler's own settings don't reach - the frame
//! weight, the anti-shimmer, the debug views, the indicator - kept in OptiScaler.ini's `[Plugin.<name>]`
//! under vesta.ini's key names (and frame_weight_override, the tab's own), over vesta.ini's values (a key
//! missing there: vesta.ini's value). They apply from the next upscale; OptiScaler's Save INI, the tab's Save,
//! or the F7 menu's Save writes them.
//!
//! The reference implementation hands `apply_ini` and `save_held` to the host as its settings-override and
//! settings-save hooks (`g_settingsOverride` / `g_settingsSave`). `platform.rs` has no such hooks yet: both
//! are `pub` here so a host that gains them calls them unchanged (see the notes on each).
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::log;
use crate::platform;
use crate::settings::VestaSettings;

// ---- the plugin API (optiscaler/optiscaler_plugin.h), field for field and in its order ----

/// Handle of the calling plugin, given to `OptiPluginInit`: OptiScaler's, opaque here.
#[repr(C)]
pub struct OptiPlugin {
    _private: [u8; 0],
}

/// `OptiLogLevel`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(non_camel_case_types)]
pub enum OptiLogLevel {
    OptiLog_Debug = 0,
    OptiLog_Info = 1,
    OptiLog_Warn = 2,
    OptiLog_Error = 3,
}

/// `OptiDrawTabFn`: called every frame while the tab is selected and the menu is open.
pub type OptiDrawTabFn = Option<unsafe extern "C" fn(*mut c_void)>;

/// `OptiPluginApi`: the running OptiScaler's API table. `size` is its `sizeof(OptiPluginApi)`; the fields
/// after `version` are only ever appended to the header's struct. The header declares these in an
/// `extern "C"` block; `bool` is C99's one byte.
#[repr(C)]
pub struct OptiPluginApi {
    pub size: u32,
    pub version: u32,

    // Registration
    pub RegisterTab: Option<
        unsafe extern "C" fn(
            plugin: *mut OptiPlugin,
            name: *const c_char,
            description: *const c_char,
            draw: OptiDrawTabFn,
            userData: *mut c_void,
        ) -> bool,
    >,

    // Layout, only inside a draw callback
    pub Section: Option<unsafe extern "C" fn(title: *const c_char)>,
    pub Separator: Option<unsafe extern "C" fn()>,
    pub SameLine: Option<unsafe extern "C" fn()>,
    pub Spacing: Option<unsafe extern "C" fn()>,
    pub Disabled: Option<unsafe extern "C" fn(disabled: bool)>,
    pub ItemTooltip: Option<unsafe extern "C" fn(text: *const c_char)>,
    pub ItemDeactivatedAfterEdit: Option<unsafe extern "C" fn() -> bool>,

    // Text, only inside a draw callback
    pub Text: Option<unsafe extern "C" fn(text: *const c_char)>,
    pub TextDisabled: Option<unsafe extern "C" fn(text: *const c_char)>,
    pub TextColored: Option<
        unsafe extern "C" fn(r: f32, g: f32, b: f32, a: f32, text: *const c_char),
    >,

    // Widgets, only inside a draw callback
    pub Button: Option<unsafe extern "C" fn(label: *const c_char) -> bool>,
    pub Checkbox: Option<unsafe extern "C" fn(label: *const c_char, value: *mut bool) -> bool>,
    pub SliderFloat: Option<
        unsafe extern "C" fn(
            label: *const c_char,
            value: *mut f32,
            min: f32,
            max: f32,
            format: *const c_char,
        ) -> bool,
    >,
    pub SliderInt: Option<
        unsafe extern "C" fn(
            label: *const c_char,
            value: *mut i32,
            min: i32,
            max: i32,
            format: *const c_char,
        ) -> bool,
    >,
    pub Combo: Option<
        unsafe extern "C" fn(
            label: *const c_char,
            current: *mut i32,
            items: *const *const c_char,
            itemCount: i32,
            itemDisabled: *const bool,
        ) -> bool,
    >,
    pub InputText: Option<
        unsafe extern "C" fn(label: *const c_char, buffer: *mut c_char, bufferSize: usize) -> bool,
    >,
    pub ColorEdit: Option<
        unsafe extern "C" fn(label: *const c_char, rgba: *mut f32, withAlpha: bool) -> bool,
    >,

    // Menu state
    pub IsMenuOpen: Option<unsafe extern "C" fn() -> bool>,

    // Settings in [Plugin.<name>] of OptiScaler.ini
    pub GetBool: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, defaultValue: bool) -> bool>,
    pub GetInt: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, defaultValue: i32) -> i32>,
    pub GetFloat: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, defaultValue: f32) -> f32>,
    pub GetString: Option<
        unsafe extern "C" fn(
            plugin: *mut OptiPlugin,
            key: *const c_char,
            buffer: *mut c_char,
            bufferSize: usize,
            defaultValue: *const c_char,
        ) -> bool,
    >,

    pub SetBool: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, value: bool)>,
    pub SetInt: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, value: i32)>,
    pub SetFloat: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, value: f32)>,
    pub SetString: Option<
        unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char, value: *const c_char),
    >,
    pub ResetValue: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin, key: *const c_char)>,

    pub SaveSettings: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin) -> bool>,

    // Misc
    pub Log: Option<
        unsafe extern "C" fn(plugin: *mut OptiPlugin, level: OptiLogLevel, message: *const c_char),
    >,

    // Upscaler (version 2)
    pub ReInitUpscalers: Option<unsafe extern "C" fn(plugin: *mut OptiPlugin) -> bool>,
}

// (the header's struct has 2 u32s and 31 function pointers, so the API table of the running OptiScaler
//  must be exactly this size: a dropped, reordered or extra field fails the build)
const API_POINTERS: usize = 31;
const _: () = assert!(
    std::mem::size_of::<OptiPluginApi>() == 8 + API_POINTERS * std::mem::size_of::<usize>()
);
const _: () = assert!(std::mem::size_of::<OptiLogLevel>() == 4);

// ---- the plugin's state ----

/// The API table `OptiPluginInit` was given (it stays valid for the lifetime of the process).
static API: AtomicPtr<OptiPluginApi> = AtomicPtr::new(null_mut());
/// This plugin's handle, given to `OptiPluginInit`.
static PLUGIN: AtomicPtr<OptiPlugin> = AtomicPtr::new(null_mut());
/// The tab's values changed since OptiScaler.ini was last written.
static UNSAVED: AtomicBool = AtomicBool::new(false);
/// `save_held` took a key into OptiScaler.ini since its last write-out.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The API table, if `OptiPluginInit` ran.
fn api() -> Option<&'static OptiPluginApi> {
    let p = API.load(Ordering::SeqCst);
    if p.is_null() {
        None
    } else {
        Some(unsafe { &*p })
    }
}

/// This plugin's handle (null before `OptiPluginInit`).
fn plugin() -> *mut OptiPlugin {
    PLUGIN.load(Ordering::SeqCst)
}

// ---- the keys in [Plugin.<name>]: vesta.ini's names, and the override the tab adds ----

const KEY_FRAME_WEIGHT: &CStr = c"frame_weight";
const KEY_FRAME_WEIGHT_OVERRIDE: &CStr = c"frame_weight_override";
const KEY_ANTI_SHIMMER: &CStr = c"anti_shimmer";
const KEY_DEBUG_VIEW: &CStr = c"debug_view";
const KEY_INDICATOR: &CStr = c"indicator";
const KEY_SHARPEN_MODE: &CStr = c"sharpen_mode";
const KEYS: [&CStr; 6] = [
    KEY_FRAME_WEIGHT,
    KEY_FRAME_WEIGHT_OVERRIDE,
    KEY_ANTI_SHIMMER,
    KEY_DEBUG_VIEW,
    KEY_INDICATOR,
    KEY_SHARPEN_MODE,
];

const SHARPEN_NAMES: [&CStr; 3] = [c"CAS", c"RCAS", c"Off"];

// the anti-shimmer's steps, as the menu's (-1: by the ratio)
const SHIMMER: [f32; 11] = [-1.0, 0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
const SHIMMER_NAMES: [&CStr; 11] = [
    c"Auto", c"Off", c"0.1", c"0.2", c"0.3", c"0.4", c"0.5", c"0.6", c"0.7", c"0.8", c"0.9",
];
const SHIMMER_COUNT: usize = SHIMMER.len();

// (the motion view, 1, from vesta.ini's debug_view only: shown when set there, not picked here)
const DEBUG_NAMES: [&CStr; 8] = [
    c"Off",
    c"Motion",
    c"New frame's share",
    c"Stability",
    c"Clip / cut / confidence",
    c"Reprojection error",
    c"Warp (history red, frame cyan)",
    c"Jitter",
];
const DEBUG_DISABLED: [bool; 8] = [false, true, false, false, false, false, false, false];
const DEBUG_COUNT: usize = DEBUG_NAMES.len();

fn shimmer_index(v: f32) -> i32 {
    let mut best = 0usize;
    for i in 0..SHIMMER_COUNT {
        if (SHIMMER[i] - v).abs() < (SHIMMER[best] - v).abs() {
            best = i;
        }
    }
    best as i32
}

fn clampf(v: f32, lo: f32, hi: f32) -> f32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

// ---- the API table's calls, each one a null check away from the header's plain C ----

fn register_tab(
    a: &OptiPluginApi,
    plugin: *mut OptiPlugin,
    name: &CStr,
    description: &CStr,
    draw: OptiDrawTabFn,
) -> bool {
    match a.RegisterTab {
        Some(f) => unsafe {
            f(plugin, name.as_ptr(), description.as_ptr(), draw, null_mut())
        },
        None => false,
    }
}

fn section(a: &OptiPluginApi, title: &CStr) {
    if let Some(f) = a.Section {
        unsafe { f(title.as_ptr()) }
    }
}

fn same_line(a: &OptiPluginApi) {
    if let Some(f) = a.SameLine {
        unsafe { f() }
    }
}

fn spacing(a: &OptiPluginApi) {
    if let Some(f) = a.Spacing {
        unsafe { f() }
    }
}

fn disabled(a: &OptiPluginApi, on: bool) {
    if let Some(f) = a.Disabled {
        unsafe { f(on) }
    }
}

fn item_tooltip(a: &OptiPluginApi, text: &CStr) {
    if let Some(f) = a.ItemTooltip {
        unsafe { f(text.as_ptr()) }
    }
}

fn text_disabled(a: &OptiPluginApi, text: &CStr) {
    if let Some(f) = a.TextDisabled {
        unsafe { f(text.as_ptr()) }
    }
}

fn text_colored(a: &OptiPluginApi, r: f32, g: f32, b: f32, alpha: f32, text: &CStr) {
    if let Some(f) = a.TextColored {
        unsafe { f(r, g, b, alpha, text.as_ptr()) }
    }
}

fn button(a: &OptiPluginApi, label: &CStr) -> bool {
    match a.Button {
        Some(f) => unsafe { f(label.as_ptr()) },
        None => false,
    }
}

fn checkbox(a: &OptiPluginApi, label: &CStr, value: &mut bool) -> bool {
    match a.Checkbox {
        Some(f) => unsafe { f(label.as_ptr(), value) },
        None => false,
    }
}

fn slider_float(a: &OptiPluginApi, label: &CStr, value: &mut f32, min: f32, max: f32, format: &CStr) -> bool {
    match a.SliderFloat {
        Some(f) => unsafe { f(label.as_ptr(), value, min, max, format.as_ptr()) },
        None => false,
    }
}

fn combo<const N: usize>(
    a: &OptiPluginApi,
    label: &CStr,
    current: &mut i32,
    items: &[&'static CStr; N],
    item_disabled: Option<&[bool; N]>,
) -> bool {
    let mut ptrs: [*const c_char; N] = [null(); N];
    for (i, item) in items.iter().enumerate() {
        ptrs[i] = item.as_ptr();
    }
    let dis = match item_disabled {
        Some(d) => d.as_ptr(),
        None => null(),
    };
    match a.Combo {
        Some(f) => unsafe { f(label.as_ptr(), current, ptrs.as_ptr(), N as i32, dis) },
        None => false,
    }
}

fn get_bool(a: &OptiPluginApi, key: &CStr, default_value: bool) -> bool {
    match a.GetBool {
        Some(f) => unsafe { f(plugin(), key.as_ptr(), default_value) },
        None => default_value,
    }
}

fn get_int(a: &OptiPluginApi, key: &CStr, default_value: i32) -> i32 {
    match a.GetInt {
        Some(f) => unsafe { f(plugin(), key.as_ptr(), default_value) },
        None => default_value,
    }
}

fn get_float(a: &OptiPluginApi, key: &CStr, default_value: f32) -> f32 {
    match a.GetFloat {
        Some(f) => unsafe { f(plugin(), key.as_ptr(), default_value) },
        None => default_value,
    }
}

/// The key's value as a string: false when the key is missing or "auto" (the header's contract).
fn get_string(a: &OptiPluginApi, key: &CStr) -> bool {
    let Some(f) = a.GetString else { return false };
    let mut buf = [0 as c_char; 32];
    unsafe { f(plugin(), key.as_ptr(), buf.as_mut_ptr(), buf.len(), null()) }
}

fn set_bool(a: &OptiPluginApi, key: &CStr, value: bool) {
    if let Some(f) = a.SetBool {
        unsafe { f(plugin(), key.as_ptr(), value) }
    }
}

fn set_int(a: &OptiPluginApi, key: &CStr, value: i32) {
    if let Some(f) = a.SetInt {
        unsafe { f(plugin(), key.as_ptr(), value) }
    }
}

fn set_float(a: &OptiPluginApi, key: &CStr, value: f32) {
    if let Some(f) = a.SetFloat {
        unsafe { f(plugin(), key.as_ptr(), value) }
    }
}

fn reset_value(a: &OptiPluginApi, key: &CStr) {
    if let Some(f) = a.ResetValue {
        unsafe { f(plugin(), key.as_ptr()) }
    }
}

fn save_settings(a: &OptiPluginApi) -> bool {
    match a.SaveSettings {
        Some(f) => unsafe { f(plugin()) },
        None => false,
    }
}

fn log_api(a: &OptiPluginApi, level: OptiLogLevel, message: &CStr) {
    if let Some(f) = a.Log {
        unsafe { f(plugin(), level, message.as_ptr()) }
    }
}

// ---- the settings ----

/// `[Plugin.<name>]`'s values over `s` (vesta.ini's): a key missing, or "auto", keeps `s`'s. The reference's
/// `apply_ini`, wired there as the host's settings-override hook (a reload of vesta.ini keeps these keys).
/// Here `OptiPluginInit` calls it once; a host that gains a settings-override hook calls it after reading its
/// ini, before storing the settings.
pub fn apply_ini(s: &mut VestaSettings) {
    let Some(a) = api() else { return };
    s.frameWeight = clampf(get_float(a, KEY_FRAME_WEIGHT, s.frameWeight), 0.25, 4.0);
    s.frameWeightOverride = get_bool(a, KEY_FRAME_WEIGHT_OVERRIDE, s.frameWeightOverride);
    s.antiShimmer = get_float(a, KEY_ANTI_SHIMMER, s.antiShimmer);
    let dv = get_int(a, KEY_DEBUG_VIEW, s.debugView);
    s.debugView = if dv < 0 || dv >= DEBUG_COUNT as i32 { 0 } else { dv };
    s.indicator = get_bool(a, KEY_INDICATOR, s.indicator);
    let sm = get_int(a, KEY_SHARPEN_MODE, s.sharpenMode);
    s.sharpenMode = if (0..=2).contains(&sm) { sm } else { 0 };
}

/// The menu's Save, key by key: a key `[Plugin.<name>]` holds takes `s`'s value there - true, vesta.ini's
/// left alone; one it doesn't hold, false (vesta.ini's). `key` None: what was taken, written out. The
/// reference's `save_held`, wired there as the host's settings-save hook: a host that gains one calls it per
/// key as it writes its ini, then once with None at the end.
pub fn save_held(s: &VestaSettings, key: Option<&CStr>) -> bool {
    let Some(a) = api() else { return false };
    let Some(key) = key else {
        if !TAKEN.load(Ordering::SeqCst) {
            return true;
        }
        let ok = save_settings(a);
        if ok {
            TAKEN.store(false, Ordering::SeqCst);
            UNSAVED.store(false, Ordering::SeqCst);
        }
        return ok;
    };
    if !get_string(a, key) {
        return false; // (missing or "auto")
    }
    if key == KEY_FRAME_WEIGHT {
        set_float(a, key, s.frameWeight);
    } else if key == KEY_ANTI_SHIMMER {
        set_float(a, key, s.antiShimmer);
    } else if key == KEY_FRAME_WEIGHT_OVERRIDE {
        set_bool(a, key, s.frameWeightOverride);
    } else if key == KEY_DEBUG_VIEW {
        set_int(a, key, s.debugView);
    } else if key == KEY_INDICATOR {
        set_bool(a, key, s.indicator);
    } else if key == KEY_SHARPEN_MODE {
        set_int(a, key, s.sharpenMode);
    } else {
        return false;
    }
    TAKEN.store(true, Ordering::SeqCst);
    true
}

// ---- the tab ----

unsafe extern "C" fn draw_tab(_user: *mut c_void) {
    let Some(a) = api() else { return };
    let mut s = platform::settings();
    let mut changed = false;

    section(a, c"Image");
    let mut sm = if s.sharpenMode >= 0 && s.sharpenMode <= 2 { s.sharpenMode } else { 0 };
    if combo(a, c"Sharpening filter", &mut sm, &SHARPEN_NAMES, None) && sm >= 0 && sm < 3 {
        s.sharpenMode = sm;
        set_int(a, KEY_SHARPEN_MODE, sm);
        changed = true;
    }
    item_tooltip(
        a,
        c"CAS: AMD's contrast-adaptive sharpening, per colour channel.\n\
RCAS: FSR 1's robust CAS - one strength for the 3 channels, less on noise. Its own pass at\n\
every ratio: a little more GPU time up to 2.5x. The strength: OptiScaler's sharpness slider.\n\
Off: no sharpening and no sharpening pass - the upscale writes the image as reconstructed.",
    );
    // (the slider shows the weight in use: FSR 3.1's settings' when they set one and the override is off,
    //  else Vesta SR's own - editable then, whether overridden or not: nothing else sets it)
    let fsr = platform::stats().lock().unwrap().fsrFrameWeight;
    let from_fsr = fsr >= 0.0;
    if checkbox(a, c"Override##frameWeight", &mut s.frameWeightOverride) {
        if s.frameWeightOverride && from_fsr {
            // (the slider starts from the weight in use: no jump)
            s.frameWeight = fsr;
            set_float(a, KEY_FRAME_WEIGHT, s.frameWeight);
        }
        set_bool(a, KEY_FRAME_WEIGHT_OVERRIDE, s.frameWeightOverride);
        changed = true;
    }
    item_tooltip(
        a,
        c"Off: OptiScaler's FSR preset and Velocity Factor / Reactive Scale set the frame weight\n\
(Stability 1, Motion 3); at Default, the slider below does.\n\
On: the slider below, whatever OptiScaler's FSR settings say.",
    );
    let editable = s.frameWeightOverride || !from_fsr;
    disabled(a, !editable);
    let mut shown = if editable { s.frameWeight } else { fsr };
    let fmt = if s.frameWeightOverride {
        c"%.2f"
    } else if from_fsr {
        c"%.2f (OptiScaler's FSR)"
    } else {
        c"%.2f (Vesta SR's)"
    };
    if slider_float(a, c"Frame weight", &mut shown, 0.25, 4.0, fmt) && editable {
        s.frameWeight = clampf(shown, 0.25, 4.0);
        set_float(a, KEY_FRAME_WEIGHT, s.frameWeight);
        changed = true;
    }
    item_tooltip(
        a,
        c"The weight of each new frame against the accumulated image (2 by default).\n\
Lower: steadier and smoother, slightly blurrier with more trailing in motion.\n\
Higher: crisper in motion, more shimmer and noise.",
    );
    disabled(a, false);

    let mut as_idx = shimmer_index(s.antiShimmer);
    if combo(a, c"Anti-shimmer", &mut as_idx, &SHIMMER_NAMES, None)
        && as_idx >= 0
        && as_idx < SHIMMER_COUNT as i32
    {
        s.antiShimmer = SHIMMER[as_idx as usize];
        set_float(a, KEY_ANTI_SHIMMER, s.antiShimmer);
        changed = true;
    }
    item_tooltip(
        a,
        c"Where the new frame keeps flipping around the accumulated image (the jittered samples'\n\
aliasing), up to this share less of it: less shimmer, a little softer fine detail in motion.\n\
Auto: 0.8 up to 2x, 0.4 from 3x.",
    );

    section(a, c"Debug");
    let mut dv = if s.debugView < 0 || s.debugView >= DEBUG_COUNT as i32 { 0 } else { s.debugView };
    if combo(a, c"Debug view", &mut dv, &DEBUG_NAMES, Some(&DEBUG_DISABLED))
        && dv >= 0
        && dv < DEBUG_COUNT as i32
    {
        s.debugView = dv;
        set_int(a, KEY_DEBUG_VIEW, dv);
        changed = true;
    }
    item_tooltip(
        a,
        c"Shows one of the upscale's inner values in place of the image:\n\
the new frame's share, the stability level, or clip (red) / cut (green) / confidence (blue).",
    );
    if checkbox(a, c"Indicator", &mut s.indicator) {
        set_bool(a, KEY_INDICATOR, s.indicator);
        changed = true;
    }
    item_tooltip(a, c"A small pink Vesta SR face in the top-left corner while Vesta SR upscales");

    section(a, c"Settings");
    if UNSAVED.load(Ordering::SeqCst) {
        text_colored(a, 1.0, 0.8, 0.0, 1.0, c"Not saved yet: Save here, or Save INI in OptiScaler's menu");
    } else {
        text_disabled(a, c"Kept in OptiScaler.ini, over vesta.ini's values");
    }
    spacing(a);
    if button(a, c"Save") {
        let ok = save_settings(a);
        if ok {
            UNSAVED.store(false, Ordering::SeqCst);
        }
        log_api(
            a,
            if ok { OptiLogLevel::OptiLog_Info } else { OptiLogLevel::OptiLog_Error },
            if ok { c"Settings saved" } else { c"Could not save the settings" },
        );
    }
    item_tooltip(a, c"Writes OptiScaler.ini (as its Save INI does)");
    same_line(a);
    if button(a, c"Defaults") {
        for k in KEYS {
            reset_value(a, k);
        }
        platform::request_reload(); // (vesta.ini's values back from the next upscale, the defaults without it)
        UNSAVED.store(true, Ordering::SeqCst);
    }
    item_tooltip(
        a,
        c"Removes these settings from OptiScaler.ini: vesta.ini's values, or the defaults without one.\n\
Save to make it permanent.",
    );

    if changed {
        platform::set_settings(&s);
        UNSAVED.store(true, Ordering::SeqCst);
    }
}

// ---- the exported entry point ----

/// OptiScaler's entry point (`PFN_OptiPluginInit`): OptiScaler calls it once when it loads the DLL as a
/// custom upscaler, with its API table and this plugin's handle. True: the tab was registered.
///
/// The header declares it `extern "C"`; on the x86_64 Windows target this is built for, `"system"` is the
/// same calling convention.
#[no_mangle]
pub unsafe extern "system" fn OptiPluginInit(api: *const OptiPluginApi, plugin: *mut OptiPlugin) -> bool {
    if api.is_null() || plugin.is_null() || (*api).version < 1 {
        return false;
    }
    platform::ensure_init();
    API.store(api as *mut OptiPluginApi, Ordering::SeqCst);
    PLUGIN.store(plugin, Ordering::SeqCst);
    {
        let mut s = platform::settings();
        apply_ini(&mut s);
        platform::set_settings(&s);
    }
    // (the reference also hands apply_ini / save_held to the host as its settings-override and
    //  settings-save hooks: platform.rs has neither yet, both are pub for when it does)
    let ok = register_tab(
        api.as_ref().unwrap(),
        plugin,
        c"Vesta SR",
        c"Vesta SR's settings: frame weight, anti-shimmer, debug views, indicator",
        Some(draw_tab),
    );
    log::vesta_log(&format!(
        "OptiScaler plugin API {}: {}\n",
        (*api).version,
        if ok { "the Vesta SR tab registered" } else { "the tab could not be registered" }
    ));
    ok
}
