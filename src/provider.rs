//! The exported FidelityFX API entry points: `ffxCreateContext`, `ffxConfigure`, `ffxQuery`,
//! `ffxDispatch`, `ffxDestroyContext` for D3D12 (Windows) and Vulkan upscale contexts.
//!
//! The provider answers the upscaler's part itself: upscale contexts (D3D12 or Vulkan, by the
//! backend the game describes) and their dispatches, the quality-mode and jitter queries, the
//! version queries, FSR 3.1's velocity factor and reactiveness scale (VestaSR's frame weight).
//! Other effects are refused (`FFX_API_RETURN_NO_PROVIDER`), and a reactive mask the game asks to
//! have generated is not drawn and not read (VestaSR derives its own).
//!
//! AMD's DLL alongside, renamed `<this DLL's name>.orig.dll`, is optional (Windows): every other
//! effect goes to it, an upscale context also gets AMD's FSR (the toggle key switches between
//! them), and a version override naming another provider gets AMD's alone. Without it: the
//! upscaler alone.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

use ash::vk::Handle;

use crate::ffx;
use crate::ffx::{ffxReturnCode_t, ffxStructType_t};
use crate::frame::frame_from_ffx_vk;
use crate::log::vesta_log;
use crate::platform::{self, fmt_g};
use crate::settings::VestaSettings;
use crate::types::{VestaCreateInfo, VestaFrameVk};
use crate::upscaler::Upscaler;
#[cfg(windows)]
use crate::frame::frame_from_ffx_dx12;
#[cfg(windows)]
use crate::types::VestaFrame;
#[cfg(windows)]
use crate::upscaler_d3d12::UpscalerD3D12;

/// Frame generation contexts (Windows): VestaSR's own in-between images.
#[cfg(windows)]
struct FgCtx {
    fg: crate::fg::Fg,
    own: bool,
    dispatches: u64,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct FgPtr(*mut FgCtx);
#[cfg(windows)]
unsafe impl Send for FgPtr {}
#[cfg(windows)]
unsafe impl Sync for FgPtr {}

#[cfg(windows)]
static G_FG: OnceLock<Mutex<HashMap<usize, FgPtr>>> = OnceLock::new();

#[cfg(windows)]
fn fg_map() -> &'static Mutex<HashMap<usize, FgPtr>> {
    G_FG.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(windows)]
fn fg_key(context: *mut ffx::ffxContext) -> Option<usize> {
    if context.is_null() {
        return None;
    }
    let h = unsafe { *context } as usize;
    if h == 0 {
        None
    } else {
        Some(h)
    }
}

#[cfg(windows)]
fn qpc_now() -> i64 {
    use windows::Win32::System::Performance::QueryPerformanceCounter;
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    c
}

/// Windows revision 2: hosts may rely on module-local settings, safe queue
/// borrows and PrepareV2. Keep accepting overrides saved with revision 1.
const LEGACY_ID: u64 = 0x0056455354410001;
#[cfg(windows)]
const VERSION_ID: u64 = 0x0056455354410002;
#[cfg(not(windows))]
const VERSION_ID: u64 = LEGACY_ID;

/// The name the provider reports: the FSR version first, which OptiScaler reads to send FSR 3.1's
/// settings.
const VERSION_NAME_CSTR: &str = concat!("VestaSR (FSR 3.1.5 API) ", env!("CARGO_PKG_VERSION"), "\0");
pub const VERSION_NAME: &str = concat!("VestaSR (FSR 3.1.5 API) ", env!("CARGO_PKG_VERSION"));

/// `g_mu` and `g_ctx` in one: the lock guards the set of the contexts a game holds, and every
/// entry point holds it for its whole call.
static G_CTX: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn g_ctx() -> &'static Mutex<HashSet<usize>> {
    G_CTX.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The upscaler behind a context: Vulkan, or (Windows) D3D12.
enum Backend {
    Vk(Upscaler),
    #[cfg(windows)]
    Dx12(UpscalerD3D12),
}

impl Backend {
    fn set_settings(&mut self, s: &VestaSettings) {
        match self {
            Backend::Vk(u) => u.set_settings(s),
            #[cfg(windows)]
            Backend::Dx12(u) => u.set_settings(s),
        }
    }
    fn frames(&self) -> u64 {
        match self {
            Backend::Vk(u) => u.frames(),
            #[cfg(windows)]
            Backend::Dx12(u) => u.frames(),
        }
    }
    fn set_split(&mut self, on: bool) {
        match self {
            Backend::Vk(u) => u.set_split(on),
            #[cfg(windows)]
            Backend::Dx12(u) => u.set_split(on),
        }
    }
}

/// One upscale context a game holds.
struct UpscaleCtx {
    /// VestaSR's upscaler (none: only AMD's FSR, the original DLL's).
    backend: Option<Backend>,
    /// Whether the dispatches go to ours (the toggle key switches to AMD's when it is alongside).
    use_ours: bool,
    /// AMD's FSR context, when its DLL is alongside.
    real: ffx::ffxContext,
    reset_real: bool,
    compare: bool,
    ci: VestaCreateInfo,
    dispatches: u64,
    /// FSR 3.1's settings: -1 never set.
    velocity: f32,
    reactiveness: f32,
    /// The values last applied, for the log.
    lastSharp: f32,
    lastWeight: f32,
    lastRw: u32,
    lastRh: u32,
    lastOw: u32,
    lastOh: u32,
    sizeLogs: u32,
    /// The reactive masks the game asked to have generated: nothing draws them here, so an
    /// upscale that passes one gets no reactive mask instead, and VestaSR derives its own
    /// (auto_reactive) rather than reading a stale texture.
    ungenerated: [usize; 4],
    ungeneratedNext: u32,
    ungeneratedLogged: bool,
}

impl UpscaleCtx {
    fn new(backend: Option<Backend>, real: ffx::ffxContext, ci: VestaCreateInfo) -> Self {
        Self {
            backend,
            use_ours: true,
            real,
            reset_real: false,
            compare: false,
            ci,
            dispatches: 0,
            velocity: -1.0,
            reactiveness: -1.0,
            lastSharp: -1.0,
            lastWeight: -1.0,
            lastRw: 0,
            lastRh: 0,
            lastOw: 0,
            lastOh: 0,
            sizeLogs: 0,
            ungenerated: [0; 4],
            ungeneratedNext: 0,
            ungeneratedLogged: false,
        }
    }

    fn is_ungenerated(&self, r: *const c_void) -> bool {
        if r.is_null() {
            return false;
        }
        self.ungenerated.contains(&(r as usize))
    }
}

/// The frame weight from FSR 3.1's settings, so the presets land on VestaSR's steps.
fn frame_weight_of(c: &UpscaleCtx) -> f32 {
    let v = if c.velocity >= 0.0 { c.velocity } else { 1.0 };
    let r = if c.reactiveness >= 0.0 { c.reactiveness } else { 1.0 };
    if v >= 1.0 && r >= 1.0 {
        return -1.0;
    }
    let w = if v < 1.0 { 2.0 * v } else { 2.0 + 2.0 * (1.0 - r) };
    if w < 0.25 {
        0.25
    } else if w > 4.0 {
        4.0
    } else {
        w
    }
}

/// The context behind a game's handle, if it is one of ours.
fn ours(set: &HashSet<usize>, context: *mut ffx::ffxContext) -> Option<*mut UpscaleCtx> {
    if context.is_null() {
        return None;
    }
    let p = unsafe { *context } as usize;
    if p == 0 || !set.contains(&p) {
        return None;
    }
    Some(p as *mut UpscaleCtx)
}

fn find_desc(h: *const ffx::ffxApiHeader, type_: ffxStructType_t) -> *const ffx::ffxApiHeader {
    let mut h = h;
    while !h.is_null() {
        unsafe {
            if (*h).type_ == type_ {
                return h;
            }
            h = (*h).pNext;
        }
    }
    std::ptr::null()
}

/// `%p` as glibc writes it: `(nil)` for null, `0x...` otherwise.
fn fmt_ptr<T>(p: *const T) -> String {
    if p.is_null() {
        "(nil)".to_string()
    } else {
        format!("0x{:x}", p as usize)
    }
}

fn log_chain(what: &str, h: *const ffx::ffxApiHeader) {
    let mut b = String::new();
    let mut h = h;
    while !h.is_null() && b.len() < 512 - 24 {
        unsafe {
            b.push_str(&format!(" 0x{:x}", (*h).type_));
            h = (*h).pNext;
        }
    }
    vesta_log(&format!("{}:{}\n", what, b));
}

fn log_res(name: &str, r: &ffx::FfxApiResource) {
    if r.resource.is_null() {
        vesta_log(&format!("  {:<12} none\n", name));
        return;
    }
    vesta_log(&format!(
        "  {:<12} {}x{} (ffx fmt{}, usage 0x{:x}, state 0x{:x})\n",
        name, r.description.width, r.description.height, r.description.format, r.description.usage, r.state
    ));
}

/// The upscaler's queries without a context (FSR 3.1's formulas): the ratio a quality mode scales
/// by.
fn ratio_from_quality(q: u32) -> f32 {
    let c = platform::config();
    let r = |i: usize, d: f32| {
        let v = c.ratio[i];
        if v >= 1.0 && v <= 4.0 {
            v
        } else {
            d
        }
    };
    match q {
        ffx::FFX_UPSCALE_QUALITY_MODE_NATIVEAA => 1.0,
        ffx::FFX_UPSCALE_QUALITY_MODE_QUALITY => r(0, 1.5),
        ffx::FFX_UPSCALE_QUALITY_MODE_BALANCED => r(1, 1.7),
        ffx::FFX_UPSCALE_QUALITY_MODE_PERFORMANCE => r(2, 2.0),
        ffx::FFX_UPSCALE_QUALITY_MODE_ULTRA_PERFORMANCE => r(3, 3.0),
        _ => 0.0,
    }
}

fn jitter_phase_count(renderWidth: u32, displayWidth: u32) -> i32 {
    let r = if renderWidth != 0 { displayWidth as f32 / renderWidth as f32 } else { 1.0 };
    (8.0f32 * r * r) as i32
}

fn halton(i: i32, b: i32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    let mut i = i;
    while i > 0 {
        f /= b as f32;
        r += f * (i % b) as f32;
        i /= b;
    }
    r
}

fn jitter_offset(index: i32, phaseCount: i32, x: *mut f32, y: *mut f32) {
    let phaseCount = if phaseCount <= 0 { 1 } else { phaseCount };
    let i = (index % phaseCount + phaseCount) % phaseCount + 1;
    unsafe {
        if !x.is_null() {
            *x = halton(i, 2) - 0.5;
        }
        if !y.is_null() {
            *y = halton(i, 3) - 0.5;
        }
    }
}

// ---- AMD's DLL alongside (`<name>.orig.dll`) ----

struct Orig {
    create: unsafe extern "C" fn(
        *mut ffx::ffxContext,
        *mut ffx::ffxCreateContextDescHeader,
        *const ffx::ffxAllocationCallbacks,
    ) -> ffxReturnCode_t,
    destroy: unsafe extern "C" fn(*mut ffx::ffxContext, *const ffx::ffxAllocationCallbacks) -> ffxReturnCode_t,
    configure: unsafe extern "C" fn(*mut ffx::ffxContext, *const ffx::ffxConfigureDescHeader) -> ffxReturnCode_t,
    query: unsafe extern "C" fn(*mut ffx::ffxContext, *mut ffx::ffxQueryDescHeader) -> ffxReturnCode_t,
    dispatch: unsafe extern "C" fn(*mut ffx::ffxContext, *const ffx::ffxDispatchDescHeader) -> ffxReturnCode_t,
}

#[cfg(windows)]
fn orig() -> Option<&'static Orig> {
    use std::sync::OnceLock;
    static ORIG: OnceLock<Option<Orig>> = OnceLock::new();
    ORIG.get_or_init(|| unsafe {
        let orig_path = platform::module_path()?.with_extension("orig.dll");
        if !orig_path.is_file() {
            vesta_log(&format!("no {}: VestaSR alone\n", orig_path.display()));
            return None;
        }
        let lib = match libloading::Library::new(&orig_path) {
            Ok(l) => l,
            Err(_) => {
                vesta_log(&format!("cannot load {}: VestaSR alone\n", orig_path.display()));
                return None;
            }
        };
        let lib: &'static libloading::Library = Box::leak(Box::new(lib));
        let sym = |name: &[u8]| -> Option<usize> {
            lib.get::<*const c_void>(name).ok().map(|s| *s as usize)
        };
        let (c, d, cf, q, dp) = (
            sym(b"ffxCreateContext\0")?,
            sym(b"ffxDestroyContext\0")?,
            sym(b"ffxConfigure\0")?,
            sym(b"ffxQuery\0")?,
            sym(b"ffxDispatch\0")?,
        );
        let o = Orig {
            create: std::mem::transmute(c),
            destroy: std::mem::transmute(d),
            configure: std::mem::transmute(cf),
            query: std::mem::transmute(q),
            dispatch: std::mem::transmute(dp),
        };
        vesta_log(&format!("AMD's DLL {}: loaded\n", orig_path.display()));
        Some(o)
    })
    .as_ref()
}

#[cfg(not(windows))]
fn orig() -> Option<&'static Orig> {
    None
}

/// The upscaler's queries without a context and the version ones; false: not one of them.
unsafe fn own_query(
    set: &HashSet<usize>,
    context: *mut ffx::ffxContext,
    desc: *mut ffx::ffxQueryDescHeader,
    rc: *mut ffxReturnCode_t,
) -> bool {
    *rc = ffx::FFX_API_RETURN_OK;
    match (*desc).type_ {
        ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETUPSCALERATIOFROMQUALITYMODE => {
            let q = desc as *mut ffx::ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode;
            let r = ratio_from_quality((*q).qualityMode);
            if r <= 0.0 {
                *rc = ffx::FFX_API_RETURN_ERROR_PARAMETER;
            } else if !(*q).pOutUpscaleRatio.is_null() {
                *(*q).pOutUpscaleRatio = r;
            }
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETRENDERRESOLUTIONFROMQUALITYMODE => {
            let q = desc as *mut ffx::ffxQueryDescUpscaleGetRenderResolutionFromQualityMode;
            let r = ratio_from_quality((*q).qualityMode);
            if r <= 0.0 {
                *rc = ffx::FFX_API_RETURN_ERROR_PARAMETER;
                return true;
            }
            if !(*q).pOutRenderWidth.is_null() {
                *(*q).pOutRenderWidth = ((*q).displayWidth as f32 / r) as u32;
            }
            if !(*q).pOutRenderHeight.is_null() {
                *(*q).pOutRenderHeight = ((*q).displayHeight as f32 / r) as u32;
            }
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTERPHASECOUNT => {
            let q = desc as *mut ffx::ffxQueryDescUpscaleGetJitterPhaseCount;
            if !(*q).pOutPhaseCount.is_null() {
                *(*q).pOutPhaseCount = jitter_phase_count((*q).renderWidth, (*q).displayWidth);
            }
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTEROFFSET => {
            let q = desc as *mut ffx::ffxQueryDescUpscaleGetJitterOffset;
            jitter_offset((*q).index, (*q).phaseCount, (*q).pOutX, (*q).pOutY);
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_GET_VERSIONS => {
            let q = desc as *mut ffx::ffxQueryDescGetVersions;
            if (*q).createDescType != ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE {
                // Only the standalone D3D12 effect. With an original DLL, AMD
                // owns the context and must answer its own version queries.
                let cfg = platform::config();
                if !cfg!(windows)
                    || (*q).createDescType != ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION
                    || !cfg.enabled
                    || cfg.frameGen == 0
                    || orig().is_some()
                {
                    return false;
                }
            }
            let cap = if !(*q).outputCount.is_null() { *(*q).outputCount } else { 0 };
            let mut n: u64 = 1;
            if cap > 0 {
                if !(*q).versionIds.is_null() {
                    *(*q).versionIds = VERSION_ID;
                }
                if !(*q).versionNames.is_null() {
                    *(*q).versionNames = VERSION_NAME_CSTR.as_ptr() as *const c_char;
                }
            }
            #[cfg(windows)]
            if let Some(o) = orig() {
                let mut rest: u64 = if cap > 1 { cap - 1 } else { 0 };
                let mut oq = *q;
                oq.outputCount = &mut rest;
                oq.versionIds = if !(*q).versionIds.is_null() && cap > 1 { (*q).versionIds.add(1) } else { std::ptr::null_mut() };
                oq.versionNames = if !(*q).versionNames.is_null() && cap > 1 { (*q).versionNames.add(1) } else { std::ptr::null_mut() };
                if (o.query)(std::ptr::null_mut(), &mut oq.header) == ffx::FFX_API_RETURN_OK {
                    n += rest;
                }
            }
            if !(*q).outputCount.is_null() {
                *(*q).outputCount = if cap > 0 { n.min(cap) } else { n };
            }
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION => {
            match ours(set, context) {
                Some(c) if (*c).use_ours => {}
                _ => return false,
            }
            let q = desc as *mut ffx::ffxQueryGetProviderVersion;
            (*q).versionId = VERSION_ID;
            (*q).versionName = VERSION_NAME_CSTR.as_ptr() as *const c_char;
            true
        }
        _ => false,
    }
}

/// `GetAsyncKeyState`'s high bit: the key held right now (elsewhere: false).
#[cfg(windows)]
fn key_down(vk: i32) -> bool {
    platform::key_down(vk)
}
#[cfg(not(windows))]
fn key_down(_vk: i32) -> bool {
    false
}

/// The menu's toggle request, taken by the next dispatch.
fn take_req_toggle() -> bool {
    #[cfg(windows)]
    {
        return crate::overlay::REQ_TOGGLE.swap(0, Ordering::SeqCst) != 0;
    }
    #[cfg(not(windows))]
    {
        false
    }
}
fn take_req_compare() -> bool {
    #[cfg(windows)]
    {
        return crate::overlay::REQ_COMPARE.swap(0, Ordering::SeqCst) != 0;
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Whether this DLL runs from OptiScaler's custom provider folder (`...\custom\<name>\ffx\`).
fn from_optiscaler() -> bool {
    static R: OnceLock<bool> = OnceLock::new();
    *R.get_or_init(|| {
        let d = platform::dir().to_ascii_lowercase();
        d.contains("\\custom\\")
    })
}

static QUERY_LOGGED: AtomicI32 = AtomicI32::new(0);
static FAILS: AtomicI32 = AtomicI32::new(0);
#[cfg(not(windows))]
#[allow(dead_code)]
static TOGGLE_DOWN: AtomicBool = AtomicBool::new(false);

/// Creates an upscale context (D3D12 or Vulkan, by the backend the descriptor chain names).
#[no_mangle]
pub unsafe extern "C" fn ffxCreateContext(
    context: *mut ffx::ffxContext,
    desc: *mut ffx::ffxCreateContextDescHeader,
    memCb: *const ffx::ffxAllocationCallbacks,
) -> ffxReturnCode_t {
    platform::ensure_init();
    let mut set = g_ctx().lock().unwrap();
    let amd = orig().is_some();
    if context.is_null() || desc.is_null() {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    }
    log_chain("ffxCreateContext", desc);
    if (*desc).type_ == ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION {
        // (frame generation: VestaSR's in-between images, AMD's context and swap chain when AMD's DLL
        // is alongside)
        #[cfg(windows)]
        {
            let fd = desc as *const ffx::ffxCreateContextDescFrameGeneration;
            let be = find_desc(desc, ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12) as *const ffx::ffxCreateBackendDX12Desc;
            let cfg = platform::config();
            let want = cfg.enabled && cfg.frameGen != 0 && !be.is_null() && !(*be).device.is_null();
            let mut rc = ffx::FFX_API_RETURN_OK;
            if let Some(o) = orig() {
                rc = (o.create)(context, desc, memCb);
            } else if !want {
                return ffx::FFX_API_RETURN_NO_PROVIDER;
            }
            vesta_log(&format!(
                "frame generation context: flags 0x{:x}, display {}x{}, back buffer format {}: {}\n",
                (*fd).flags,
                (*fd).displaySize.width,
                (*fd).displaySize.height,
                (*fd).backBufferFormat,
                if !want {
                    "AMD's"
                } else if amd {
                    "AMD's, VestaSR's in-between images"
                } else {
                    "VestaSR's alone"
                }
            ));
            if rc != ffx::FFX_API_RETURN_OK || !want {
                return rc;
            }
            let fg = crate::fg::Fg::new((*be).device, (*fd).flags, (*fd).displaySize.width, (*fd).displaySize.height);
            if !fg.ok() {
                vesta_log(&format!(
                    "frame generation: VestaSR's failed{}\n",
                    if amd { ", AMD's instead" } else { "" }
                ));
                return if amd { ffx::FFX_API_RETURN_OK } else { ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR };
            }
            let own = !amd;
            let fptr = Box::into_raw(Box::new(FgCtx { fg, own, dispatches: 0 }));
            if own {
                *context = fptr as ffx::ffxContext;
            }
            if let Some(k) = fg_key(context) {
                fg_map().lock().unwrap().insert(k, FgPtr(fptr));
            }
            return ffx::FFX_API_RETURN_OK;
        }
        #[cfg(not(windows))]
        {
            return ffx::FFX_API_RETURN_NO_PROVIDER;
        }
    }
    if matches!(
        (*desc).type_,
        ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_WRAP_DX12
            | ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_NEW_DX12
            | ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_FOR_HWND_DX12
            | ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_VERSION_DX12
    ) {
        // SDK 2.x swap chains: VestaSR implements the upscaler and frame generation, not the swap
        // chain. Refuse explicitly (AMD's DLL when it is alongside, otherwise NO_PROVIDER), and log
        // why, so a caller that treats this as fatal says so in vesta.log.
        vesta_log(&format!(
            "frame generation swap chain (desc type 0x{:x}) is not VestaSR's: {}\n",
            (*desc).type_,
            if amd { "AMD's" } else { "NO_PROVIDER" }
        ));
        return match orig() {
            Some(o) => (o.create)(context, desc, memCb),
            None => ffx::FFX_API_RETURN_NO_PROVIDER,
        };
    }
    if (*desc).type_ != ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE {
        return match orig() {
            Some(o) => (o.create)(context, desc, memCb),
            None => ffx::FFX_API_RETURN_NO_PROVIDER,
        };
    }
    let ov = find_desc(desc, ffx::FFX_API_DESC_TYPE_OVERRIDE_VERSION) as *const ffx::ffxOverrideVersion;
    let other = !ov.is_null() && (*ov).versionId != VERSION_ID && (*ov).versionId != LEGACY_ID;
    if amd && (!platform::config().enabled || other) {
        if let Some(o) = orig() {
            return (o.create)(context, desc, memCb);
        }
    }
    let u = desc as *const ffx::ffxCreateContextDescUpscale;
    let be = find_desc(desc, ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12) as *const ffx::ffxCreateBackendDX12Desc;
    let bv = find_desc(desc, ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK) as *const ffx::ffxCreateBackendVKDesc;
    let have_dx12 = !be.is_null() && !(*be).device.is_null();
    let have_vk = !bv.is_null()
        && (*bv).vkDevice != ash::vk::Device::null()
        && (*bv).vkPhysicalDevice != ash::vk::PhysicalDevice::null()
        && (*bv).vkDeviceProcAddr.is_some();
    if !have_dx12 && !have_vk {
        vesta_log("upscale context without a DX12 or Vulkan device: refused\n");
        return match orig() {
            Some(o) => (o.create)(context, desc, memCb),
            None => ffx::FFX_API_RETURN_NO_PROVIDER,
        };
    }
    let ci = VestaCreateInfo {
        flags: (*u).flags,
        maxRenderW: (*u).maxRenderSize.width,
        maxRenderH: (*u).maxRenderSize.height,
        maxUpscaleW: (*u).maxUpscaleSize.width,
        maxUpscaleH: (*u).maxUpscaleSize.height,
    };
    let f = (*u).flags;
    let devp = if have_dx12 { (*be).device } else { (*bv).vkDevice.as_raw() as *mut c_void };
    vesta_log(&format!(
        "upscale context: flags 0x{:x} (hdr {}, display mv {}, jittered mv {}, depth inverted {}, infinite {}, auto exposure {}, non-linear {}), max render {}x{}, max upscale {}x{}, device {}\n",
        f,
        ((f & ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_DEPTH_INFINITE) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_AUTO_EXPOSURE) != 0) as i32,
        ((f & ffx::FFX_UPSCALE_ENABLE_NON_LINEAR_COLORSPACE) != 0) as i32,
        (*u).maxRenderSize.width,
        (*u).maxRenderSize.height,
        (*u).maxUpscaleSize.width,
        (*u).maxUpscaleSize.height,
        fmt_ptr(devp)
    ));
    // (AMD's FSR as well, when its DLL is here: the toggle, the reactive mask generation)
    let mut real: ffx::ffxContext = std::ptr::null_mut();
    if let Some(o) = orig() {
        if (o.create)(&mut real, desc, memCb) != ffx::FFX_API_RETURN_OK {
            vesta_log("AMD's upscale context failed (VestaSR only)\n");
            real = std::ptr::null_mut();
        }
    }
    let mut backend: Option<Backend> = None;
    if have_dx12 {
        #[cfg(windows)]
        {
            let up = UpscalerD3D12::new((*be).device, ci, &platform::settings());
            if up.ok() {
                backend = Some(Backend::Dx12(up));
            } else {
                vesta_log("VestaSR (D3D12): pipelines failed\n");
            }
        }
    } else if have_vk {
        let up = Upscaler::new(
            (*bv).vkDevice,
            (*bv).vkPhysicalDevice,
            (*bv).vkDeviceProcAddr.unwrap(),
            &ci,
            &platform::settings(),
        );
        if up.ok() {
            backend = Some(Backend::Vk(up));
            #[cfg(windows)]
            crate::overlay::install_window();
        } else {
            vesta_log("VestaSR (Vulkan): setup failed\n");
        }
    }
    if backend.is_none() && real.is_null() {
        return ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR;
    }
    let use_ours = backend.is_some();
    let compare = platform::config().compare && !real.is_null() && use_ours;
    if platform::config().compare {
        vesta_log(&format!(
            "comparison: {}\n",
            if compare { "on (VestaSR left, AMD's FSR right)" } else { "needs AMD's DLL alongside, off" }
        ));
    }
    let mut c = Box::new(UpscaleCtx::new(backend, real, ci));
    c.use_ours = use_ours;
    c.compare = compare;
    let c = Box::into_raw(c);
    set.insert(c as usize);
    *context = c as ffx::ffxContext;
    let what = match &(*c).backend {
        Some(Backend::Vk(_)) => "VestaSR (Vulkan)",
        #[cfg(windows)]
        Some(Backend::Dx12(_)) => "VestaSR (D3D12)",
        None => "FSR",
    };
    vesta_log(&format!("upscale context {}: {} (AMD's FSR {})\n", fmt_ptr(c), what, fmt_ptr((*c).real)));
    ffx::FFX_API_RETURN_OK
}

/// Destroys a context `ffxCreateContext` made.
#[no_mangle]
pub unsafe extern "C" fn ffxDestroyContext(
    context: *mut ffx::ffxContext,
    memCb: *const ffx::ffxAllocationCallbacks,
) -> ffxReturnCode_t {
    platform::ensure_init();
    #[cfg(windows)]
    if let Some(k) = fg_key(context) {
        let fptr = fg_map().lock().unwrap().remove(&k);
        if let Some(fptr) = fptr {
            let f = Box::from_raw(fptr.0);
            vesta_log(&format!(
                "frame generation context destroyed after {} in-between images of VestaSR's\n",
                f.fg.generated()
            ));
            let own = f.own;
            drop(f);
            if own {
                *context = std::ptr::null_mut();
                return ffx::FFX_API_RETURN_OK;
            }
        }
    }
    let mut set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return match orig() {
            Some(o) => (o.destroy)(context, memCb),
            None => ffx::FFX_API_RETURN_ERROR_PARAMETER,
        };
    };
    let c = Box::from_raw(cptr);
    let n = match &c.backend {
        Some(b) => b.frames(),
        None => 0,
    };
    vesta_log(&format!(
        "upscale context {} destroyed after {} dispatches ({} VestaSR)\n",
        fmt_ptr(cptr),
        c.dispatches,
        n
    ));
    if !c.real.is_null() {
        if let Some(o) = orig() {
            let mut r = c.real;
            (o.destroy)(&mut r, memCb);
        }
    }
    set.remove(&(cptr as usize));
    drop(c);
    *context = std::ptr::null_mut();
    ffx::FFX_API_RETURN_OK
}

/// FSR 3.1's velocity factor and reactiveness scale (0 - 1, both 1 by default): VestaSR's frame
/// weight.
#[no_mangle]
pub unsafe extern "C" fn ffxConfigure(
    context: *mut ffx::ffxContext,
    desc: *const ffx::ffxConfigureDescHeader,
) -> ffxReturnCode_t {
    platform::ensure_init();
    #[cfg(windows)]
    if let Some(k) = fg_key(context) {
        let own = fg_map().lock().unwrap().get(&k).map(|p| (*p.0).own).unwrap_or(false);
        if own {
            return ffx::FFX_API_RETURN_OK; // (VestaSR's own frame generation context: nothing to configure)
        }
    }
    let set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return match orig() {
            Some(o) => (o.configure)(context, desc),
            None => ffx::FFX_API_RETURN_OK
        };
    };
    let c = &mut *cptr;
    if !desc.is_null() && (*desc).type_ == ffx::FFX_API_CONFIGURE_DESC_TYPE_UPSCALE_KEYVALUE {
        let kv = desc as *const ffx::ffxConfigureDescUpscaleKeyValue;
        let vel = (*kv).key == ffx::FFX_API_CONFIGURE_UPSCALE_KEY_FVELOCITYFACTOR;
        let rea = (*kv).key == ffx::FFX_API_CONFIGURE_UPSCALE_KEY_FREACTIVENESSSCALE;
        if (vel || rea) && !(*kv).ptr.is_null() {
            let mut v = *((*kv).ptr as *const f32);
            v = if v < 0.0 {
                0.0
            } else if v > 1.0 {
                1.0
            } else {
                v
            };
            if vel {
                c.velocity = v;
            } else {
                c.reactiveness = v;
            }
            let fw = frame_weight_of(c);
            let name = if vel { "velocity factor" } else { "reactiveness scale" };
            if fw < 0.0 {
                vesta_log(&format!("configure: {} {} -> frame weight: vesta.ini's\n", name, fmt_g(v)));
            } else {
                vesta_log(&format!("configure: {} {} -> frame weight {}\n", name, fmt_g(v), fmt_g(fw)));
            }
        }
    }
    if !c.real.is_null() {
        if let Some(o) = orig() {
            return (o.configure)(&mut c.real, desc);
        }
    }
    ffx::FFX_API_RETURN_OK
}

/// The upscaler's queries without a context, the version ones, and the context's GPU memory
/// usage.
#[no_mangle]
pub unsafe extern "C" fn ffxQuery(
    context: *mut ffx::ffxContext,
    desc: *mut ffx::ffxQueryDescHeader,
) -> ffxReturnCode_t {
    platform::ensure_init();
    #[cfg(windows)]
    if let Some(k) = fg_key(context) {
        let own = fg_map().lock().unwrap().get(&k).map(|p| (*p.0).own).unwrap_or(false);
        if own {
            if !desc.is_null() && (*desc).type_ == ffx::FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION {
                let q = desc as *mut ffx::ffxQueryGetProviderVersion;
                (*q).versionId = VERSION_ID;
                (*q).versionName = VERSION_NAME_CSTR.as_ptr() as *const c_char;
                return ffx::FFX_API_RETURN_OK;
            }
            if !desc.is_null() && (*desc).type_ == ffx::FFX_API_QUERY_DESC_TYPE_FRAMEGENERATION_GPU_MEMORY_USAGE {
                let q = desc as *mut ffx::ffxQueryDescFrameGenerationGetGPUMemoryUsage;
                if !(*q).gpuMemoryUsageFrameGeneration.is_null() {
                    (*(*q).gpuMemoryUsageFrameGeneration).totalUsageInBytes = 0;
                    (*(*q).gpuMemoryUsageFrameGeneration).aliasableUsageInBytes = 0;
                }
                return ffx::FFX_API_RETURN_OK;
            }
            return ffx::FFX_API_RETURN_ERROR_UNKNOWN_DESCTYPE;
        }
    }
    let set = g_ctx().lock().unwrap();
    let amd = orig().is_some();
    if desc.is_null() {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    }
    let c = ours(&set, context);
    if QUERY_LOGGED.load(Ordering::Relaxed) < 16 {
        QUERY_LOGGED.fetch_add(1, Ordering::Relaxed);
        let probe: *const c_void = if context.is_null() { std::ptr::null() } else { *context as *const c_void };
        vesta_log(&format!(
            "ffxQuery 0x{:x} (context {}{})\n",
            (*desc).type_,
            fmt_ptr(probe),
            if c.is_some() { ", ours" } else { "" }
        ));
    }
    let mut rc: ffxReturnCode_t = ffx::FFX_API_RETURN_OK;
    if (platform::config().enabled || !amd)
        && (context.is_null() || (*context).is_null() || c.is_some())
        && own_query(&set, context, desc, &mut rc)
    {
        return rc;
    }
    let Some(cptr) = c else {
        return match orig() {
            Some(o) => (o.query)(context, desc),
            None => ffx::FFX_API_RETURN_NO_PROVIDER,
        };
    };
    let c = &mut *cptr;
    if !c.real.is_null() {
        if let Some(o) = orig() {
            return (o.query)(&mut c.real, desc);
        }
    }
    if (*desc).type_ == ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GPU_MEMORY_USAGE {
        let q = desc as *mut ffx::ffxQueryDescUpscaleGetGPUMemoryUsage;
        if !(*q).gpuMemoryUsageUpscaler.is_null() {
            (*(*q).gpuMemoryUsageUpscaler).totalUsageInBytes = 0;
            (*(*q).gpuMemoryUsageUpscaler).aliasableUsageInBytes = 0;
        }
        return ffx::FFX_API_RETURN_OK;
    }
    ffx::FFX_API_RETURN_ERROR_UNKNOWN_DESCTYPE
}

/// One upscale (or a reactive mask's generation, which is only noted so the mask is left out of
/// the upscales that pass it).
#[no_mangle]
pub unsafe extern "C" fn ffxDispatch(
    context: *mut ffx::ffxContext,
    desc: *const ffx::ffxDispatchDescHeader,
) -> ffxReturnCode_t {
    platform::ensure_init();
    #[cfg(windows)]
    if !desc.is_null() {
        let t = (*desc).type_;
        // PrepareV2 appends the camera basis after motionVectors. The warp uses
        // only the shared prefix. Forward the original descriptor unchanged.
        let prepare = matches!(
            t,
            ffx::FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE
                | ffx::FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2
        );
        if prepare || t == ffx::FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION {
            if let Some(k) = fg_key(context) {
                let fptr = fg_map().lock().unwrap().get(&k).copied();
                if let Some(fptr) = fptr {
                    let f = &mut *fptr.0;
                    let amd_images = !f.own && platform::settings().fgAmd;
                    platform::stats().lock().unwrap().fgMode = if f.own { 1 } else { 2 };
                    if prepare {
                        f.fg.prepare(desc as *const ffx::ffxDispatchDescFrameGenerationPrepare);
                        let own = f.own;
                        if !own {
                            if let Some(o) = orig() {
                                (o.dispatch)(context, desc);
                            }
                        }
                        return ffx::FFX_API_RETURN_OK;
                    }
                    {
                        let mut st = platform::stats().lock().unwrap();
                        st.fgQpc = qpc_now();
                        st.fgAmdNow = amd_images;
                    }
                    if amd_images {
                        return match orig() {
                            Some(o) => (o.dispatch)(context, desc),
                            None => ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR,
                        };
                    }
                    f.dispatches += 1;
                    if f.dispatches <= 3 {
                        let d = desc as *const ffx::ffxDispatchDescFrameGeneration;
                        vesta_log(&format!(
                            "frame generation dispatch {}: frame {}, {} image(s), reset {}, rect {},{} {}x{}, present {}, output {}\n",
                            f.dispatches - 1,
                            (*d).frameID,
                            (*d).numGeneratedFrames,
                            (*d).reset as i32,
                            (*d).generationRect.left,
                            (*d).generationRect.top,
                            (*d).generationRect.width,
                            (*d).generationRect.height,
                            fmt_ptr((*d).presentColor.resource),
                            fmt_ptr((*d).outputs[0].resource)
                        ));
                    }
                    return f.fg.generate(desc as *const ffx::ffxDispatchDescFrameGeneration);
                }
            }
        }
    }
    let set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return match orig() {
            Some(o) => (o.dispatch)(context, desc),
            None => ffx::FFX_API_RETURN_ERROR_PARAMETER,
        };
    };
    let c = &mut *cptr;
    if desc.is_null() {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    }
    if (*desc).type_ != ffx::FFX_API_DISPATCH_DESC_TYPE_UPSCALE {
        if !c.real.is_null() {
            if let Some(o) = orig() {
                return (o.dispatch)(&mut c.real, desc);
            }
        }
        if (*desc).type_ != ffx::FFX_API_DISPATCH_DESC_TYPE_UPSCALE_GENERATEREACTIVEMASK {
            return ffx::FFX_API_RETURN_ERROR_UNKNOWN_DESCTYPE;
        }
        // (the reactive mask generation: nothing drawn, and the mask it names is left out of the
        // upscales that pass it)
        let out = (*(desc as *const ffx::ffxDispatchDescUpscaleGenerateReactiveMask)).outReactive.resource;
        if !out.is_null() && !c.is_ungenerated(out) {
            c.ungenerated[(c.ungeneratedNext % 4) as usize] = out as usize;
            c.ungeneratedNext = c.ungeneratedNext.wrapping_add(1);
            if !c.ungeneratedLogged {
                c.ungeneratedLogged = true;
                vesta_log(&format!(
                    "reactive mask generation: the mask {} is not drawn, VestaSR derives its own\n",
                    fmt_ptr(out)
                ));
            }
        }
        return ffx::FFX_API_RETURN_OK;
    }
    let raw = desc as *const ffx::ffxDispatchDescUpscale;
    let mut d = raw;
    // (a reactive mask nobody drew: none instead, as if the game gave none)
    let withoutReactive: ffx::ffxDispatchDescUpscale;
    if c.real.is_null() && c.is_ungenerated((*raw).reactive.resource) {
        let mut copy = *raw;
        copy.reactive = ffx::FfxApiResource::default();
        withoutReactive = copy;
        d = &withoutReactive;
    }
    // the toggle key (the other upscaler from this frame on, its history started again)
    static TOGGLE_DOWN: OnceLock<AtomicBool> = OnceLock::new();
    static CMP_DOWN: OnceLock<AtomicBool> = OnceLock::new();
    let cfg = platform::config();
    let now = cfg.toggleKey != 0 && key_down(cfg.toggleKey);
    let was = TOGGLE_DOWN.get_or_init(|| AtomicBool::new(false)).swap(now, Ordering::SeqCst);
    let req = take_req_toggle();
    let mut switched = false;
    if ((now && !was) || req) && c.backend.is_some() && !c.real.is_null() {
        c.use_ours = !c.use_ours;
        switched = true;
        if !c.use_ours {
            c.reset_real = true;
        }
        vesta_log(&format!(
            "toggle: {} from dispatch {}\n",
            if c.use_ours { "VestaSR" } else { "AMD's FSR" },
            c.dispatches
        ));
    }
    let cnow = cfg.compareKey != 0 && key_down(cfg.compareKey);
    let cwas = CMP_DOWN.get_or_init(|| AtomicBool::new(false)).swap(cnow, Ordering::SeqCst);
    let creq = take_req_compare();
    if ((cnow && !cwas) || creq) && c.backend.is_some() && !c.real.is_null() {
        c.compare = !c.compare;
        if c.compare {
            c.reset_real = true;
        }
        vesta_log(&format!(
            "comparison {} from dispatch {} (VestaSR left, AMD's FSR right)\n",
            if c.compare { "on" } else { "off" },
            c.dispatches
        ));
    }
    platform::poll_reload();
    {
        let mut s = platform::settings();
        let fw = frame_weight_of(c);
        platform::stats().lock().unwrap().fsrFrameWeight = fw;
        let fsrWeight = fw >= 0.0 && !s.frameWeightOverride;
        if fsrWeight {
            s.frameWeight = fw;
        }
        let gs = cfg.gameSharpness > 0 || (cfg.gameSharpness < 0 && from_optiscaler());
        if gs && (*d).enableSharpening {
            s.sharpness = if (*d).sharpness < 0.0 {
                0.0
            } else if (*d).sharpness > 1.0 {
                1.0
            } else {
                (*d).sharpness
            };
        }
        if s.sharpness != c.lastSharp || s.frameWeight != c.lastWeight {
            vesta_log(&format!(
                "settings: sharpness {}{}, frame weight {}{}\n",
                fmt_g(s.sharpness),
                if gs && (*d).enableSharpening { " (the dispatch's)" } else { "" },
                fmt_g(s.frameWeight),
                if fsrWeight {
                    " (FSR 3.1's settings')"
                } else if s.frameWeightOverride {
                    " (overridden)"
                } else {
                    ""
                }
            ));
            c.lastSharp = s.sharpness;
            c.lastWeight = s.frameWeight;
        }
        if let Some(b) = c.backend.as_mut() {
            b.set_settings(&s);
        }
    }
    let d2 = &*d;
    let sizes = d2.renderSize.width != c.lastRw
        || d2.renderSize.height != c.lastRh
        || d2.upscaleSize.width != c.lastOw
        || d2.upscaleSize.height != c.lastOh;
    c.lastRw = d2.renderSize.width;
    c.lastRh = d2.renderSize.height;
    c.lastOw = d2.upscaleSize.width;
    c.lastOh = d2.upscaleSize.height;
    let sizeLog = if sizes {
        let n = c.sizeLogs;
        c.sizeLogs = c.sizeLogs.wrapping_add(1);
        n < 32
    } else {
        false
    };
    let logDispatches = cfg.logDispatches as i64 as u64;
    if c.dispatches < logDispatches || sizeLog {
        log_chain("ffxDispatch(upscale)", desc);
        vesta_log(&format!(
            "dispatch {}: render {}x{} -> {}x{}, jitter {:.4} {:.4}, mv scale {:.2} {:.2}, reset {}, sharpen {} ({:.2}), dt {:.2} ms, pre-exposure {}, near {}, far {}, fov {:.4}, m/unit {}, flags 0x{:x}, cmdlist {}\n",
            c.dispatches,
            d2.renderSize.width,
            d2.renderSize.height,
            d2.upscaleSize.width,
            d2.upscaleSize.height,
            d2.jitterOffset.x,
            d2.jitterOffset.y,
            d2.motionVectorScale.x,
            d2.motionVectorScale.y,
            d2.reset as i32,
            d2.enableSharpening as i32,
            d2.sharpness,
            d2.frameTimeDelta,
            fmt_g(d2.preExposure),
            fmt_g(d2.cameraNear),
            fmt_g(d2.cameraFar),
            d2.cameraFovAngleVertical,
            fmt_g(d2.viewSpaceToMetersFactor),
            d2.flags,
            fmt_ptr(d2.commandList)
        ));
        log_res("color", &d2.color);
        log_res("depth", &d2.depth);
        log_res("motion", &d2.motionVectors);
        log_res("exposure", &d2.exposure);
        log_res("reactive", &d2.reactive);
        log_res("transp/comp", &d2.transparencyAndComposition);
        log_res("output", &d2.output);
    }
    c.dispatches += 1;
    let is_vk = matches!(c.backend, Some(Backend::Vk(_)));
    platform::stats().lock().unwrap().backend = if is_vk { 1 } else { 0 };
    #[cfg(windows)]
    if is_vk {
        crate::overlay::tick();
    }
    platform::stats_update(
        1,
        d2.renderSize.width,
        d2.renderSize.height,
        d2.upscaleSize.width,
        d2.upscaleSize.height,
        c.use_ours && c.backend.is_some(),
        c.compare && !c.real.is_null(),
        !c.real.is_null(),
    );
    if c.use_ours && c.backend.is_some() {
        let cmp = c.compare && !c.real.is_null();
        if cmp {
            let mut r = *d2;
            if c.reset_real {
                r.reset = true;
                c.reset_real = false;
            }
            if let Some(o) = orig() {
                (o.dispatch)(&mut c.real, &r.header as *const _ as *const ffx::ffxDispatchDescHeader);
            }
        }
        if let Some(b) = c.backend.as_mut() {
            b.set_split(cmp);
        }
        let ran = match c.backend.as_mut() {
            Some(Backend::Vk(u)) => {
                let mut fr = VestaFrameVk::default();
                frame_from_ffx_vk(d2, &c.ci, &mut fr) && u.dispatch(&fr, switched)
            }
            #[cfg(windows)]
            Some(Backend::Dx12(u)) => {
                let mut fr = VestaFrame::default();
                frame_from_ffx_dx12(d2, &c.ci, &mut fr) && u.dispatch(&fr, switched)
            }
            None => false,
        };
        if ran {
            let n = match c.backend.as_ref() {
                Some(b) => b.frames(),
                None => 0,
            };
            if n == 1 || n % 3600 == 0 {
                vesta_log(&format!("VestaSR ran (frame {})\n", n));
            }
            return ffx::FFX_API_RETURN_OK;
        }
        if FAILS.fetch_add(1, Ordering::Relaxed) < 5 {
            vesta_log(&format!(
                "VestaSR could not run this dispatch{}\n",
                if !c.real.is_null() { ": AMD's FSR instead" } else { "" }
            ));
        }
    }
    if c.real.is_null() {
        return ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR;
    }
    if c.reset_real {
        c.reset_real = false;
        let mut r = *d2;
        r.reset = true;
        if let Some(o) = orig() {
            return (o.dispatch)(&mut c.real, &r.header as *const _ as *const ffx::ffxDispatchDescHeader);
        }
    }
    match orig() {
        Some(o) => (o.dispatch)(&mut c.real, desc),
        None => ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_weight_from_fsr_settings() {
        let mut c = UpscaleCtx::new(None, std::ptr::null_mut(), VestaCreateInfo::default());
        assert_eq!(frame_weight_of(&c), -1.0);
        c.velocity = 0.5;
        assert_eq!(frame_weight_of(&c), 1.0);
        c.velocity = 0.1;
        assert_eq!(frame_weight_of(&c), 0.25);
        c.velocity = 0.0;
        assert_eq!(frame_weight_of(&c), 0.25);
        c.velocity = 1.0;
        c.reactiveness = 0.5;
        assert_eq!(frame_weight_of(&c), 3.0);
        c.reactiveness = 0.0;
        assert_eq!(frame_weight_of(&c), 4.0);
        c.reactiveness = 1.0;
        assert_eq!(frame_weight_of(&c), -1.0);
    }

    #[test]
    fn swapchain_creates_are_refused_not_upscaled() {
        // SDK 2.x frame-generation swap chain creates are refused (never created, never
        // upscaled). A DX12 backend desc is chained in on purpose: if a swapchain were ever
        // read as an upscale descriptor, that backend would make the upscale path build a
        // context. The refusal must come back with no context in every case.
        let mut be = ffx::ffxCreateBackendDX12Desc {
            header: ffx::ffxCreateContextDescHeader {
                type_: ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12,
                pNext: std::ptr::null_mut(),
            },
            device: std::ptr::null_mut(),
        };
        for ty in [
            ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_WRAP_DX12,
            ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_NEW_DX12,
            ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_FOR_HWND_DX12,
            ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_VERSION_DX12,
        ] {
            let mut hdr = ffx::ffxCreateContextDescHeader {
                type_: ty,
                pNext: &mut be.header as *mut _ as *mut _,
            };
            let mut ctx: ffx::ffxContext = std::ptr::null_mut();
            crate::log::captured().lock().unwrap().clear();
            let rc = unsafe { ffxCreateContext(&mut ctx, &mut hdr, std::ptr::null()) };
            assert_eq!(rc, ffx::FFX_API_RETURN_NO_PROVIDER, "desc type 0x{ty:x}");
            assert!(ctx.is_null(), "refused create 0x{ty:x} handed back a context");
            // The refusal is explicit: it names the type and says why, in the log.
            let lines = crate::log::captured().lock().unwrap().join("");
            assert!(
                lines.contains(&format!("desc type 0x{ty:x}"))
                    && lines.contains("is not VestaSR's"),
                "refused create 0x{ty:x} was not logged as an explicit refusal: {lines:?}"
            );
        }
    }

    #[test]
    fn jitter_and_ratio_queries() {
        assert_eq!(jitter_phase_count(1920, 3840), 32);
        assert_eq!(jitter_phase_count(0, 3840), 8);
        assert!((halton(1, 2) - 0.5).abs() < 1e-6);
        assert!((halton(1, 3) - 1.0 / 3.0).abs() < 1e-6);
        // phase index + 1: halton on bases 2 and 3, minus a half
        let (mut x, mut y) = (0.0f32, 0.0f32);
        jitter_offset(0, 4, &mut x, &mut y);
        assert!((x - 0.0).abs() < 1e-6);
        assert!((y + 1.0 / 6.0).abs() < 1e-6);
        let mut xn = 0.0f32;
        jitter_offset(-1, 4, &mut xn, &mut y); // (-1 mod 4) wraps to phase 3
        let mut x3 = 0.0f32;
        jitter_offset(3, 4, &mut x3, &mut y);
        assert_eq!(xn, x3);
        assert!((xn + 0.375).abs() < 1e-6);
        assert_eq!(ratio_from_quality(ffx::FFX_UPSCALE_QUALITY_MODE_NATIVEAA), 1.0);
        assert_eq!(ratio_from_quality(ffx::FFX_UPSCALE_QUALITY_MODE_QUALITY), 1.5);
        assert_eq!(ratio_from_quality(ffx::FFX_UPSCALE_QUALITY_MODE_BALANCED), 1.7);
        assert_eq!(ratio_from_quality(ffx::FFX_UPSCALE_QUALITY_MODE_PERFORMANCE), 2.0);
        assert_eq!(ratio_from_quality(ffx::FFX_UPSCALE_QUALITY_MODE_ULTRA_PERFORMANCE), 3.0);
        assert_eq!(ratio_from_quality(99), 0.0);
    }

    #[test]
    fn queries_without_a_context() {
        // the version query: one version, our id and name
        let mut ids = [0u64; 1];
        let mut names: [*const c_char; 1] = [std::ptr::null(); 1];
        let mut count = 1u64;
        let mut q = ffx::ffxQueryDescGetVersions {
            header: ffx::ffxApiHeader {
                type_: ffx::FFX_API_QUERY_DESC_TYPE_GET_VERSIONS,
                pNext: std::ptr::null_mut(),
            },
            createDescType: ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE,
            device: std::ptr::null_mut(),
            outputCount: &mut count,
            versionIds: ids.as_mut_ptr(),
            versionNames: names.as_mut_ptr(),
        };
        fn query(desc: *mut ffx::ffxQueryDescHeader) -> ffxReturnCode_t {
            unsafe { ffxQuery(std::ptr::null_mut(), desc) }
        }
        let mut qh = &mut q as *mut ffx::ffxQueryDescGetVersions as *mut ffx::ffxQueryDescHeader;
        assert_eq!(query(qh), ffx::FFX_API_RETURN_OK);
        assert_eq!(count, 1);
        assert_eq!(ids[0], VERSION_ID);
        let name = unsafe { std::ffi::CStr::from_ptr(names[0]) }.to_str().unwrap();
        assert_eq!(name, VERSION_NAME);
        // another effect's versions: not ours
        q.createDescType = ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK;
        qh = &mut q as *mut ffx::ffxQueryDescGetVersions as *mut ffx::ffxQueryDescHeader;
        assert_eq!(query(qh), ffx::FFX_API_RETURN_NO_PROVIDER);
        // the ratio query
        let mut ratio = 0.0f32;
        let mut qr = ffx::ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode {
            header: ffx::ffxApiHeader {
                type_: ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETUPSCALERATIOFROMQUALITYMODE,
                pNext: std::ptr::null_mut(),
            },
            qualityMode: ffx::FFX_UPSCALE_QUALITY_MODE_PERFORMANCE,
            pOutUpscaleRatio: &mut ratio,
        };
        assert_eq!(
            query(&mut qr as *mut _ as *mut ffx::ffxQueryDescHeader),
            ffx::FFX_API_RETURN_OK
        );
        assert_eq!(ratio, 2.0);
        // the render resolution query
        let (mut w, mut h) = (0u32, 0u32);
        let mut qres = ffx::ffxQueryDescUpscaleGetRenderResolutionFromQualityMode {
            header: ffx::ffxApiHeader {
                type_: ffx::FFX_API_QUERY_DESC_TYPE_UPSCALE_GETRENDERRESOLUTIONFROMQUALITYMODE,
                pNext: std::ptr::null_mut(),
            },
            displayWidth: 3840,
            displayHeight: 2160,
            qualityMode: ffx::FFX_UPSCALE_QUALITY_MODE_QUALITY,
            pOutRenderWidth: &mut w,
            pOutRenderHeight: &mut h,
        };
        assert_eq!(
            query(&mut qres as *mut _ as *mut ffx::ffxQueryDescHeader),
            ffx::FFX_API_RETURN_OK
        );
        assert_eq!((w, h), (2560, 1440));
        // an unknown descriptor type
        let mut hdr = ffx::ffxApiHeader { type_: 0xdead, pNext: std::ptr::null_mut() };
        assert_eq!(query(&mut hdr), ffx::FFX_API_RETURN_NO_PROVIDER);
    }
}
