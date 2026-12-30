//! `vesta.ini`, the log, the configuration and the stats.
//!
//! The log (`vesta.log`) and `vesta.ini` sit next to the shared object, as they sit next to the
//! DLL on Windows. There are no toggle or reload keys here (nothing polls a keyboard):
//! `vesta.ini` is read at start and read again when a host asks for a reload
//! (`request_reload`), which a host may do when the file changes.
#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::log;
use crate::settings::VestaSettings;

/// `VestaSR 0.1.0` (the original's `VESTA_VERSION_NAME`): the log's first line names it.
pub const VESTA_VERSION_NAME: &str = concat!("VestaSR ", env!("CARGO_PKG_VERSION"));

/// The configuration (`VestaConfig`): only what the provider reads.
#[derive(Clone, Debug)]
#[allow(non_snake_case)]
pub struct VestaConfig {
    /// false: the game's own upscaler, untouched.
    pub enabled: bool,
    /// `[debug] enabled`: the log in full, the toggle key and the debug lines.
    pub debug: bool,
    /// The key that switches between VestaSR and the game's own upscaler (0: none).
    pub toggleKey: i32,
    /// The key that reads `vesta.ini` again while playing (0: none).
    pub reloadKey: i32,
    /// The key that toggles the comparison (0: none).
    pub compareKey: i32,
    /// The key that opens the in-game menu (0: none).
    pub menuKey: i32,
    /// 1: VestaSR's in-between images for a frame generation context.
    pub frameGen: i32,
    /// `log_dispatches`: the first N dispatches are logged in full.
    pub logDispatches: i32,
    /// `log_passes`: each pass's GPU time.
    pub logPasses: bool,
    /// `compare=1`: the comparison from the start.
    pub compare: bool,
    /// The ratios the FidelityFX API answers the quality modes with: quality, balanced,
    /// performance, ultra performance (0: FSR 3.1's 1.5, 1.7, 2, 3).
    pub ratio: [f32; 4],
    /// `game_sharpness`: the sharpness the FidelityFX API's dispatch carries (when it enables
    /// sharpening) in place of `vesta.ini`'s: -1 only when this library runs from OptiScaler's
    /// custom provider folder, 1 always, 0 never.
    pub gameSharpness: i32,
    pub s: VestaSettings,
}

impl Default for VestaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            debug: false,
            toggleKey: 0x79,
            reloadKey: 0x78,
            compareKey: 0,
            menuKey: 0x76,
            frameGen: 0,
            logDispatches: 3,
            logPasses: false,
            compare: false,
            ratio: [0.0; 4],
            gameSharpness: -1,
            s: VestaSettings::default(),
        }
    }
}

/// What the upscale shows (the original's `VestaStats`): single values, written by the dispatch.
#[derive(Clone, Debug)]
#[allow(non_snake_case)]
pub struct VestaStats {
    /// VestaSR's passes on the GPU, a few frames late; 0: unknown.
    pub upscaleMs: f32,
    pub rw: u32,
    pub rh: u32,
    pub ow: u32,
    pub oh: u32,
    /// 1 the FidelityFX API.
    pub api: i32,
    /// The graphics API of the last upscale: 0 D3D12, 1 Vulkan, 2 D3D11.
    pub backend: i32,
    pub active: bool,
    pub compare: bool,
    pub hasReal: bool,
    /// `CLOCK_MONOTONIC` at the last upscale, in nanoseconds.
    pub lastQpc: i64,
    /// The frame weight FSR 3.1's velocity factor and reactiveness scale set in place of the
    /// settings' (-1: none, the settings' own).
    pub fsrFrameWeight: f32,
    pub fgMode: i32,
    pub fgQpc: i64,
    pub fgAmdNow: bool,
}

impl Default for VestaStats {
    fn default() -> Self {
        Self {
            upscaleMs: 0.0,
            rw: 0,
            rh: 0,
            ow: 0,
            oh: 0,
            api: 0,
            backend: 0,
            active: false,
            compare: false,
            hasReal: false,
            lastQpc: 0,
            fsrFrameWeight: -1.0,
            fgMode: 0,
            fgQpc: 0,
            fgAmdNow: false,
        }
    }
}

/// A hook applied to the settings each time `vesta.ini` is read (the OptiScaler plugin's values:
/// they win over `vesta.ini`'s).
pub type SettingsOverride = fn(&mut VestaSettings);

static SETTINGS_OVERRIDE: OnceLock<Mutex<Option<SettingsOverride>>> = OnceLock::new();

/// Sets the hook `vesta.ini` reads apply over the file's values.
pub fn set_settings_override(f: SettingsOverride) {
    *SETTINGS_OVERRIDE.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(f);
}

static CFG: OnceLock<Mutex<VestaConfig>> = OnceLock::new();
static STATS: OnceLock<Mutex<VestaStats>> = OnceLock::new();
static DIR: OnceLock<String> = OnceLock::new();

/// `g_cfg.s`'s lock (the dispatch's thread and a configure call's).
fn cfg() -> &'static Mutex<VestaConfig> {
    CFG.get_or_init(|| Mutex::new(VestaConfig::default()))
}

pub fn stats() -> &'static Mutex<VestaStats> {
    STATS.get_or_init(|| Mutex::new(VestaStats::default()))
}

/// This library's folder, with the trailing slash (the original's `g_dir`).
pub fn dir() -> &'static str {
    DIR.get().map(|s| s.as_str()).unwrap_or("")
}

/// The configuration as it was last read from `vesta.ini`.
pub fn config() -> VestaConfig {
    cfg().lock().unwrap().clone()
}

/// The settings, shared with the dispatch: a copy under a lock.
pub fn settings() -> VestaSettings {
    cfg().lock().unwrap().s.clone()
}

/// The settings for the next upscale (the original's `set_settings`).
pub fn set_settings(s: &VestaSettings) {
    cfg().lock().unwrap().s = s.clone();
    MENU_CHANGED.store(true, Ordering::SeqCst);
}

static REQ_RELOAD: AtomicBool = AtomicBool::new(false);
static MENU_CHANGED: AtomicBool = AtomicBool::new(false);

/// A key held right now (Windows: `GetAsyncKeyState`'s high bit; elsewhere false).
#[cfg(windows)]
pub fn key_down(vk: i32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// `vesta.ini` read again by the next upscale.
pub fn request_reload() {
    REQ_RELOAD.store(true, Ordering::SeqCst);
}

/// `vesta.ini` was asked to be read again: read it now. True: read again or the settings were
/// changed outright (the original's `poll_reload`).
pub fn poll_reload() -> bool {
    #[cfg(windows)]
    {
        // (the reload key: a key press, edge-detected; the original's `poll_reload`)
        static DOWN: AtomicBool = AtomicBool::new(false);
        let k = config().reloadKey;
        let now = k != 0 && key_down(k);
        let was = DOWN.swap(now, Ordering::SeqCst);
        if now && !was {
            REQ_RELOAD.store(true, Ordering::SeqCst);
        }
    }
    let pressed = REQ_RELOAD.swap(false, Ordering::SeqCst);
    if pressed {
        log::vesta_log("reload: vesta.ini\n");
        load_config();
    }
    pressed || MENU_CHANGED.swap(false, Ordering::SeqCst)
}

/// The last upscale's sizes and state (the original's `stats_update`).
pub fn stats_update(api: i32, rw: u32, rh: u32, ow: u32, oh: u32, active: bool, compare: bool, hasReal: bool) {
    let mut st = stats().lock().unwrap();
    st.api = api;
    st.rw = rw;
    st.rh = rh;
    st.ow = ow;
    st.oh = oh;
    st.active = active;
    st.compare = compare;
    st.hasReal = hasReal;
    st.lastQpc = now_qpc();
}

/// The clock the stats are stamped with: `CLOCK_MONOTONIC` (ns) on Unix, `QueryPerformanceCounter`
/// on Windows.
#[cfg(unix)]
fn now_qpc() -> i64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
}

#[cfg(windows)]
fn now_qpc() -> i64 {
    use windows::Win32::System::Performance::QueryPerformanceCounter;
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    c
}

/// C's `%g` for a float: six significant digits, trailing zeros gone — the numbers in the log.
pub fn fmt_g(v: f32) -> String {
    let mut buf = [0u8; 32];
    unsafe {
        libc::snprintf(
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            b"%g\0".as_ptr() as *const libc::c_char,
            v as libc::c_double,
        );
        CStr::from_ptr(buf.as_ptr() as *const libc::c_char).to_string_lossy().into_owned()
    }
}

// ---- vesta.ini: a section / key map, read whole ----

fn trim(s: &str) -> &str {
    s.trim_matches(|c| c == ' ' || c == '\t' || c == '\r' || c == '\n')
}

struct Ini {
    kv: HashMap<String, String>, // ("section\nkey" -> value)
}

impl Ini {
    fn open(path: &str) -> Self {
        let mut kv = HashMap::new();
        let Ok(bytes) = std::fs::read(path) else { return Self { kv } };
        let text = String::from_utf8_lossy(&bytes);
        let mut section = String::new();
        let len = text.len();
        let mut i = 0usize;
        while i <= len {
            let e = text[i..].find('\n').map(|k| i + k).unwrap_or(len);
            let line = &text[i..e];
            i = e + 1;
            let t = trim(line);
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if t.starts_with('[') && t.ends_with(']') {
                section = trim(&t[1..t.len() - 1]).to_ascii_lowercase();
                continue;
            }
            let Some(eq) = t.find('=') else { continue };
            let key = trim(&t[..eq]).to_ascii_lowercase();
            let mut val = trim(&t[eq + 1..]).to_string();
            // (a trailing comment on its own, as GetPrivateProfileString reads it)
            let vb = val.as_bytes();
            for k in 1..vb.len() {
                if (vb[k] == b';' || vb[k] == b'#') && (vb[k - 1] == b' ' || vb[k - 1] == b'\t') {
                    val = trim(&val[..k]).to_string();
                    break;
                }
            }
            kv.insert(format!("{}\n{}", section, key), val);
        }
        Self { kv }
    }

    fn get(&self, section: &str, key: &str) -> Option<&String> {
        self.kv.get(&format!("{}\n{}", section.to_ascii_lowercase(), key.to_ascii_lowercase()))
    }

    fn str(&self, section: &str, key: &str, def: &str) -> String {
        self.get(section, key).cloned().unwrap_or_else(|| def.to_string())
    }

    fn num(&self, section: &str, key: &str, def: i64) -> i64 {
        match self.get(section, key) {
            Some(v) if !v.is_empty() => strtol0(v),
            _ => def,
        }
    }

    fn flt(&self, section: &str, key: &str, def: f32) -> f32 {
        match self.get(section, key) {
            Some(v) if !v.is_empty() => atof(v),
            _ => def,
        }
    }
}

fn c_string(s: &str) -> CString {
    CString::new(s).unwrap_or_default()
}

/// C's `strtol(s, nullptr, 0)` (the original's `I(...)`): decimal, 0x hex or 0 octal.
fn strtol0(s: &str) -> i64 {
    let c = c_string(s);
    unsafe { libc::strtol(c.as_ptr(), std::ptr::null_mut(), 0) as i64 }
}

/// C's `atof(s)` (the original's `F(...)`).
fn atof(s: &str) -> f32 {
    let c = c_string(s);
    unsafe { libc::atof(c.as_ptr()) as f32 }
}

/// A float at `at` of `s` as `sscanf`'s `%f` reads it: leading whitespace skipped, the number's
/// end given back (None: no number there).
fn scan_float(s: &str, at: usize) -> Option<(f32, usize)> {
    let b = s.as_bytes();
    let mut q = at;
    while q < b.len() && (b[q] == b' ' || b[q] == b'\t' || b[q] == b'\n' || b[q] == b'\r' || b[q] == 0x0b || b[q] == 0x0c) {
        q += 1;
    }
    let c = c_string(&s[q..]);
    let mut end: *mut libc::c_char = std::ptr::null_mut();
    let v = unsafe { libc::strtof(c.as_ptr(), &mut end) };
    let used = unsafe { end.offset_from(c.as_ptr()) };
    if used <= 0 {
        return None;
    }
    Some((v, q + used as usize))
}

/// The curve `"x,y x,y ..."`, by x: 2 - 8 points in [0, 1], strictly increasing in x (the
/// original's `sscanf` loop).
fn parse_curve(cb: &str) -> Option<(i32, [f32; 8], [f32; 8])> {
    let b = cb.as_bytes();
    let mut cx = [0.0f32; 8];
    let mut cy = [0.0f32; 8];
    let mut n = 0usize;
    let mut p = 0usize;
    while n < 8 {
        let Some((x, q)) = scan_float(cb, p) else { break };
        let mut q2 = q;
        while q2 < b.len() && b[q2].is_ascii_whitespace() {
            q2 += 1;
        }
        if q2 >= b.len() || b[q2] != b',' {
            break;
        }
        q2 += 1;
        let Some((y, q3)) = scan_float(cb, q2) else { break };
        cx[n] = x;
        cy[n] = y;
        n += 1;
        p = q3;
    }
    if n < 2 {
        return None;
    }
    for i in 0..n {
        if !(cx[i] >= 0.0 && cx[i] <= 1.0 && cy[i] >= 0.0 && cy[i] <= 1.0 && (i == 0 || cx[i] > cx[i - 1])) {
            return None;
        }
    }
    Some((n as i32, cx, cy))
}

/// Reads `vesta.ini` again (the original's `load_config`).
pub fn load_config() {
    let ini = Ini::open(&format!("{}vesta.ini", dir()));
    let F = |k: &str, d: f32| ini.flt("vesta", k, d);
    let I = |k: &str, d: i64| ini.num("vesta", k, d);
    // (`[debug] enabled`: only the log's line and log_dispatches' default; not a setting here)
    let debug = ini.num("debug", "enabled", 0) != 0;
    let mut c = VestaConfig::default();
    c.enabled = I("enabled", 1) != 0;
    c.debug = debug;
    c.toggleKey = if debug { strtol0(&ini.str("vesta", "toggle_key", "0x79")) as i32 } else { 0 };
    c.reloadKey = strtol0(&ini.str("vesta", "reload_key", "0x78")) as i32;
    c.compareKey = strtol0(&ini.str("vesta", "compare_key", "0")) as i32;
    c.menuKey = strtol0(&ini.str("vesta", "menu_key", "0x76")) as i32;
    c.frameGen = I("frame_gen", 0) as i32;
    c.logDispatches = I("log_dispatches", if debug { 3 } else { 0 }) as i32;
    c.logPasses = I("log_passes", 0) != 0;
    let mut s = VestaSettings::default();
    s.frameWeight = F("frame_weight", s.frameWeight);
    s.frameWeightOverride = I("frame_weight_override", s.frameWeightOverride as i64) != 0;
    s.alphaRest = F("alpha_rest", s.alphaRest);
    s.conf = F("conf", s.conf);
    s.gammaRest = F("gamma_rest", s.gammaRest);
    if s.gammaRest <= 0.0 {
        s.gammaRest = VestaSettings::default().gammaRest; // (0: the default, as before it had a slider)
    }
    s.width = F("width", s.width);
    s.react = F("react", s.react);
    s.reactiveScale = F("reactive_scale", s.reactiveScale);
    s.exposureScale = F("exposure_scale", s.exposureScale);
    s.jitterSignX = F("jitter_sign_x", s.jitterSignX);
    s.jitterSignY = F("jitter_sign_y", s.jitterSignY);
    s.mvSign = F("mv_sign", s.mvSign);
    s.motionGamma = F("motion_gamma", s.motionGamma);
    s.motionShare = F("motion_share", s.motionShare);
    s.motionMinMax = F("motion_minmax", s.motionMinMax);
    s.sharpness = F("sharpness", s.sharpness);
    s.changeScale = F("change_scale", s.changeScale);
    s.shareFar = F("share_far", s.shareFar);
    s.shareNear = F("share_near", s.shareNear);
    s.encodePower = F("encode_power", s.encodePower);
    s.motionNear = F("motion_near", s.motionNear);
    s.splitClip = F("split_clip", s.splitClip);
    s.history10 = I("history_10bit", s.history10 as i64) as i32;
    s.fp16 = I("fp16", s.fp16 as i64) as i32;
    s.autoReactive = F("auto_reactive", s.autoReactive);
    s.stabStep = F("stab_step", s.stabStep);
    s.antiShimmer = F("anti_shimmer", s.antiShimmer);
    s.tempBox = I("temporal_clip_box", s.tempBox as i64) != 0;
    s.upThinLock = I("up_thin_lock", s.upThinLock as i64) != 0;
    s.linBlend = I("linear_blend", s.linBlend as i64) as i32;
    if s.linBlend < 0 || s.linBlend > 4 {
        s.linBlend = 0;
    }
    s.historySharpen = F("history_sharpen", s.historySharpen);
    s.depthStab = F("depth_stab", s.depthStab);
    s.depthStabFrom = F("depth_stab_from", s.depthStabFrom);
    s.fusedSharpen = F("fused_sharpen", s.fusedSharpen);
    s.sharpenMode = I("sharpen_mode", s.sharpenMode as i64) as i32;
    if s.sharpenMode < 0 || s.sharpenMode > 2 {
        s.sharpenMode = 0;
    }
    s.relight = I("relight", s.relight as i64) != 0;
    s.aoRadius = F("ao_radius", s.aoRadius);
    s.aoScreen = F("ao_screen", s.aoScreen);
    s.aoStrength = F("ao_strength", s.aoStrength);
    s.giStrength = F("gi_strength", s.giStrength);
    s.giDark = F("gi_dark", s.giDark);
    s.giCeiling = F("gi_ceiling", s.giCeiling);
    s.aoTemporal = I("ao_temporal", s.aoTemporal as i64) != 0;
    s.aoSpatial = F("ao_spatial_radius", s.aoSpatial);
    s.aoMips = I("ao_mips", s.aoMips as i64) != 0;
    s.aoBackBoost = I("ao_backface_boost", s.aoBackBoost as i64) != 0;
    s.aoSamples = F("ao_samples", s.aoSamples);
    s.aoHalf = I("ao_half", s.aoHalf as i64) != 0;
    s.aoResMode = I("ao_resolution_mode", s.aoResMode as i64) as i32;
    s.aoCkGiHalf = I("ao_checker_gi_half", s.aoCkGiHalf as i64) != 0;
    s.aoCkFuse = I("ao_checker_fused_fill", s.aoCkFuse as i64) != 0;
    s.aoFull2Pass = I("ao_full_size_two_pass", s.aoFull2Pass as i64) != 0;
    s.aoCacao = I("ao_cacao", s.aoCacao as i64) != 0;
    s.aoUnified = I("ao_unified_filter", s.aoUnified as i64) != 0;
    s.aoCacaoPasses = I("ao_cacao_passes", s.aoCacaoPasses as i64) as i32;
    s.aoEmitterCos = I("ao_emitter_cosine", s.aoEmitterCos as i64) != 0;
    s.aoBetterNormals = I("ao_better_normals", s.aoBetterNormals as i64) != 0;
    s.aoGiWide = I("ao_gi_wide", s.aoGiWide as i64) != 0;
    s.fgAmd = I("frame_gen_amd", s.fgAmd as i64) != 0;
    s.aoGiFalloff = I("ao_gi_falloff", s.aoGiFalloff as i64) != 0;
    s.aoBlueNoise = I("ao_blue_noise", s.aoBlueNoise as i64) != 0;
    s.aoEdgeFill = I("ao_edge_fill", s.aoEdgeFill as i64) != 0;
    s.aoAtrous = I("ao_gi_atrous", s.aoAtrous as i64) != 0;
    s.aoGiInterleave = I("ao_gi_interleave", s.aoGiInterleave as i64) != 0;
    s.aoFarCheap = I("ao_far_cheap", s.aoFarCheap as i64) != 0;
    s.fxLocalExp = F("fx_local_exposure", s.fxLocalExp);
    s.aoFadeMeters = F("ao_fade_distance", s.aoFadeMeters);
    {  // (the curve: "x,y x,y ...", by x, 2 - 8 points in [0, 1]; else the line)
        let cb = ini.str("vesta", "curve", "");
        if let Some((n, cx, cy)) = parse_curve(&cb) {
            s.curveN = n;
            for i in 0..n as usize {
                s.curveX[i] = cx[i];
                s.curveY[i] = cy[i];
            }
        }
    }
    s.rampLo = F("ramp_lo", s.rampLo);
    s.rampHi = F("ramp_hi", s.rampHi);
    s.alphaSlow = F("alpha_slow", s.alphaSlow);
    c.ratio[0] = F("ratio_quality", 0.0);
    c.ratio[1] = F("ratio_balanced", 0.0);
    c.ratio[2] = F("ratio_performance", 0.0);
    c.ratio[3] = F("ratio_ultra_performance", 0.0);
    c.compare = I("compare", 0) != 0;
    c.gameSharpness = I("game_sharpness", -1) as i32;
    s.indicator = ini.num("debug", "indicator", ini.num("vesta", "indicator", 0)) != 0;
    s.debugView = I("debug_view", 0) as i32;
    {
        let ov = *SETTINGS_OVERRIDE.get_or_init(|| Mutex::new(None)).lock().unwrap();
        if let Some(f) = ov {
            f(&mut s);
        }
    }
    c.s = s;
    let m = c.clone();
    *cfg().lock().unwrap() = c;
    log::vesta_log(&format!(
        "config: enabled {}, debug {}, sharpness {}, frame_weight {}, auto_reactive {}, ratios {} {} {} {}\n",
        m.enabled as i32,
        debug as i32,
        fmt_g(m.s.sharpness),
        fmt_g(m.s.frameWeight),
        fmt_g(m.s.autoReactive),
        fmt_g(m.ratio[0]),
        fmt_g(m.ratio[1]),
        fmt_g(m.ratio[2]),
        fmt_g(m.ratio[3])
    ));
}

/// The shared object's own folder (from `dladdr` on a symbol in it, or `GetModuleFileName` on
/// Windows): the log and `vesta.ini` sit next to it. Then the configuration is read and the
/// version logged (the original's `init`).
pub fn init() {
    let dir = self_dir();
    let _ = DIR.set(dir.clone());
    log::open(&dir, "vesta");
    load_config();
    log::vesta_log(&format!("{} loaded from {}\n", VESTA_VERSION_NAME, dir));
}

/// Runs `init` once (the Windows DLL has no DllMain body here; every exported call enters through
/// `ensure_init`).
pub fn ensure_init() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| init());
}

#[cfg(unix)]
fn self_dir() -> String {
    let mut dir = String::new();
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(init as *const libc::c_void, &mut info) != 0 && !info.dli_fname.is_null() {
            let p = CStr::from_ptr(info.dli_fname).to_string_lossy().into_owned();
            if let Some(i) = p.rfind('/') {
                dir = p[..=i].to_string();
            }
        }
    }
    dir
}

/// The module containing this code, not the application that loaded it. A host can
/// have more than one provider, each with its own settings and optional sibling.
#[cfg(windows)]
pub(crate) fn module_path() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    let mut module = HMODULE::default();
    // SAFETY: this call itself keeps our code mapped. Do not acquire another reference.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(module_path as *const () as *const u16),
            &mut module,
        )
        .ok()?;
    }
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    (n > 0 && n < buf.len()).then(|| std::ffi::OsString::from_wide(&buf[..n]).into())
}

#[cfg(windows)]
fn self_dir() -> String {
    module_path()
        .and_then(|path| path.parent().map(|p| p.join("").to_string_lossy().into_owned()))
        .unwrap_or_default()
}

// (the DLL's DllMain on Windows: the log, vesta.ini and its defaults when the provider is loaded)
#[cfg(target_os = "linux")]
mod ctor {
    use super::init;

    #[used]
    #[link_section = ".init_array"]
    static VESTA_LOADED: extern "C" fn() = loaded;

    extern "C" fn loaded() {
        init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_sections_keys_and_comments() {
        let path = std::env::temp_dir().join(format!("vesta-ini-test-{}.ini", std::process::id()));
        std::fs::write(
            &path,
            "# a comment\n; another\n[vesta]\nEnabled = 0\nsharpness=0.25 ; the slider\nratio_quality = 0x2\nframe_weight_override = 1 ; off\nq = a#b\nr = x ; y\n[Debug]\nenabled=1\nindicator = 1\n",
        )
        .unwrap();
        let ini = Ini::open(path.to_str().unwrap());
        let _ = std::fs::remove_file(&path);
        assert_eq!(ini.num("vesta", "enabled", 1), 0);
        assert_eq!(ini.num("VESTA", "enabled", 1), 0);
        assert_eq!(ini.flt("vesta", "sharpness", 0.6), 0.25);
        assert_eq!(ini.num("vesta", "ratio_quality", 0), 2);
        assert_eq!(ini.num("vesta", "frame_weight_override", 0), 1);
        assert_eq!(ini.str("vesta", "q", ""), "a#b");
        assert_eq!(ini.str("vesta", "r", ""), "x");
        assert_eq!(ini.num("debug", "enabled", 0), 1);
        assert_eq!(ini.num("vesta", "missing", 7), 7);
        assert_eq!(ini.flt("vesta", "missing", 1.5), 1.5);
    }

    #[test]
    fn curve_is_two_to_eight_increasing_points() {
        let (n, cx, cy) = parse_curve("0,0 0.5,0.25 1,1").unwrap();
        assert_eq!(n, 3);
        assert_eq!(&cx[..3], &[0.0, 0.5, 1.0]);
        assert_eq!(&cy[..3], &[0.0, 0.25, 1.0]);
        assert!(parse_curve("0,0").is_none());
        assert!(parse_curve("0.5,0.5 0.25,0.25").is_none());
        assert!(parse_curve("0,0 1,1.5").is_none());
        assert!(parse_curve("0,0 junk").is_none());
    }

    #[test]
    fn fmt_g_matches_c() {
        assert_eq!(fmt_g(0.6), "0.6");
        assert_eq!(fmt_g(2.0), "2");
        assert_eq!(fmt_g(0.0), "0");
        assert_eq!(fmt_g(1.0 / 3.0), "0.333333");
    }
}
