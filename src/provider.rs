//! The exported FidelityFX API entry points: `ffxCreateContext`, `ffxConfigure`, `ffxQuery`,
//! `ffxDispatch`, `ffxDestroyContext` for Vulkan upscale contexts (port of the original's
//! `linux/ffx_api_vk.cpp`).
//!
//! The provider answers what the upscaler needs itself: Vulkan upscale contexts and their
//! dispatches, the quality-mode and jitter queries, the version queries, FSR 3.1's velocity factor
//! and reactiveness scale (Vesta SR's frame weight). Other effects are refused
//! (`FFX_API_RETURN_NO_PROVIDER`), and a reactive mask the game asks to have generated is not
//! drawn and not read (Vesta SR derives its own).

use std::collections::HashSet;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

use ash::vk::Handle;

use crate::ffx;
use crate::ffx::{ffxReturnCode_t, ffxStructType_t};
use crate::frame::frame_from_ffx_vk;
use crate::log::vesta_log;
use crate::platform::{self, fmt_g};
use crate::types::{VestaCreateInfo, VestaFrameVk};
use crate::upscaler::Upscaler;

/// Vesta SR's provider id in the version queries ("Vesta SR", version 1).
const VERSION_ID: u64 = 0x00564b5352000001;

/// The name the provider reports: the FSR version first, which OptiScaler reads to send FSR 3.1's
/// settings.
const VERSION_NAME_CSTR: &str = concat!("Vesta SR (FSR 3.1.5 API) ", env!("CARGO_PKG_VERSION"), "\0");
pub const VERSION_NAME: &str = concat!("Vesta SR (FSR 3.1.5 API) ", env!("CARGO_PKG_VERSION"));

/// `g_mu` and `g_ctx` in one: the lock guards the set of the contexts a game holds, and every
/// entry point holds it for its whole call.
static G_CTX: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn g_ctx() -> &'static Mutex<HashSet<usize>> {
    G_CTX.get_or_init(|| Mutex::new(HashSet::new()))
}

/// One upscale context a game holds.
struct UpscaleCtx {
    upscaler: Upscaler,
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
    /// upscale that passes one gets no reactive mask instead, and Vesta SR derives its own
    /// (auto_reactive) rather than reading a stale texture.
    ungenerated: [usize; 4],
    ungeneratedNext: u32,
    ungeneratedLogged: bool,
}

impl UpscaleCtx {
    fn is_ungenerated(&self, r: *const c_void) -> bool {
        if r.is_null() {
            return false;
        }
        self.ungenerated.contains(&(r as usize))
    }
}

fn new_ctx(upscaler: Upscaler, ci: VestaCreateInfo) -> UpscaleCtx {
    UpscaleCtx {
        upscaler,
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

/// The frame weight from FSR 3.1's settings, so the presets land on Vesta SR's steps (the original's
/// `frame_weight_of`).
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
                return false;
            }
            let cap = if !(*q).outputCount.is_null() { *(*q).outputCount } else { 0 };
            if cap > 0 {
                if !(*q).versionIds.is_null() {
                    *(*q).versionIds = VERSION_ID;
                }
                if !(*q).versionNames.is_null() {
                    *(*q).versionNames = VERSION_NAME_CSTR.as_ptr() as *const c_char;
                }
            }
            if !(*q).outputCount.is_null() {
                *(*q).outputCount = if cap > 0 { cap.min(1) } else { 1 };
            }
            true
        }
        ffx::FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION => {
            if ours(set, context).is_none() {
                return false;
            }
            let q = desc as *mut ffx::ffxQueryGetProviderVersion;
            (*q).versionId = VERSION_ID;
            (*q).versionName = VERSION_NAME_CSTR.as_ptr() as *const c_char;
            true
        }
        _ => false,
    }
}

static QUERY_LOGGED: AtomicI32 = AtomicI32::new(0);
static FAILS: AtomicI32 = AtomicI32::new(0);

/// Creates a Vulkan upscale context.
#[no_mangle]
pub unsafe extern "C" fn ffxCreateContext(
    context: *mut ffx::ffxContext,
    desc: *mut ffx::ffxCreateContextDescHeader,
    memCb: *const ffx::ffxAllocationCallbacks,
) -> ffxReturnCode_t {
    let _ = memCb;
    let mut set = g_ctx().lock().unwrap();
    if context.is_null() || desc.is_null() {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    }
    log_chain("ffxCreateContext", desc);
    if (*desc).type_ != ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE {
        return ffx::FFX_API_RETURN_NO_PROVIDER;
    }
    if !platform::config().enabled {
        return ffx::FFX_API_RETURN_NO_PROVIDER;
    }
    let u = desc as *const ffx::ffxCreateContextDescUpscale;
    let bv = find_desc(desc, ffx::FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK) as *const ffx::ffxCreateBackendVKDesc;
    if bv.is_null()
        || (*bv).vkDevice == ash::vk::Device::null()
        || (*bv).vkPhysicalDevice == ash::vk::PhysicalDevice::null()
        || (*bv).vkDeviceProcAddr.is_none()
    {
        vesta_log("upscale context without a Vulkan device: refused\n");
        return ffx::FFX_API_RETURN_NO_PROVIDER;
    }
    let ci = VestaCreateInfo {
        flags: (*u).flags,
        maxRenderW: (*u).maxRenderSize.width,
        maxRenderH: (*u).maxRenderSize.height,
        maxUpscaleW: (*u).maxUpscaleSize.width,
        maxUpscaleH: (*u).maxUpscaleSize.height,
    };
    let f = (*u).flags;
    vesta_log(&format!(
        "upscale context: flags 0x{:x} (hdr {}, display mv {}, jittered mv {}, depth inverted {}, infinite {}, auto exposure {}, non-linear {}), max render {}x{}, max upscale {}x{}, device 0x{:x}\n",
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
        (*bv).vkDevice.as_raw()
    ));
    let upscaler = Upscaler::new(
        (*bv).vkDevice,
        (*bv).vkPhysicalDevice,
        (*bv).vkDeviceProcAddr.unwrap(),
        &ci,
        &platform::settings(),
    );
    if !upscaler.ok() {
        vesta_log("Vesta SR (Vulkan): setup failed\n");
        return ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR;
    }
    let c = Box::into_raw(Box::new(new_ctx(upscaler, ci)));
    set.insert(c as usize);
    *context = c as ffx::ffxContext;
    vesta_log(&format!("upscale context {}: Vesta SR (Vulkan)\n", fmt_ptr(c)));
    ffx::FFX_API_RETURN_OK
}

/// Destroys a context `ffxCreateContext` made.
#[no_mangle]
pub unsafe extern "C" fn ffxDestroyContext(
    context: *mut ffx::ffxContext,
    memCb: *const ffx::ffxAllocationCallbacks,
) -> ffxReturnCode_t {
    let _ = memCb;
    let mut set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    };
    let c = Box::from_raw(cptr);
    vesta_log(&format!(
        "upscale context {} destroyed after {} dispatches ({} Vesta SR)\n",
        fmt_ptr(cptr),
        c.dispatches,
        c.upscaler.frames()
    ));
    set.remove(&(cptr as usize));
    drop(c);
    *context = std::ptr::null_mut();
    ffx::FFX_API_RETURN_OK
}

/// FSR 3.1's velocity factor and reactiveness scale (0 - 1, both 1 by default): Vesta SR's frame
/// weight.
#[no_mangle]
pub unsafe extern "C" fn ffxConfigure(
    context: *mut ffx::ffxContext,
    desc: *const ffx::ffxConfigureDescHeader,
) -> ffxReturnCode_t {
    let set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return ffx::FFX_API_RETURN_OK; // (the global debug configuration: nothing to do)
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
                vesta_log(&format!(
                    "configure: {} {} -> frame weight {}\n",
                    name,
                    fmt_g(v),
                    fmt_g(fw)
                ));
            }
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
    let set = g_ctx().lock().unwrap();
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
    if (context.is_null() || (*context).is_null() || c.is_some()) && own_query(&set, context, desc, &mut rc) {
        return rc;
    }
    if c.is_none() {
        return ffx::FFX_API_RETURN_NO_PROVIDER;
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
    let set = g_ctx().lock().unwrap();
    let Some(cptr) = ours(&set, context) else {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    };
    if desc.is_null() {
        return ffx::FFX_API_RETURN_ERROR_PARAMETER;
    }
    let c = &mut *cptr;
    if (*desc).type_ != ffx::FFX_API_DISPATCH_DESC_TYPE_UPSCALE {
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
                    "reactive mask generation: the mask {} is not drawn, Vesta SR derives its own\n",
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
    if c.is_ungenerated((*raw).reactive.resource) {
        let mut copy = *raw;
        copy.reactive = ffx::FfxApiResource::default();
        withoutReactive = copy;
        d = &withoutReactive;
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
        let gs = platform::config().gameSharpness > 0;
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
        c.upscaler.set_settings(&s);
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
    let logDispatches = platform::config().logDispatches as i64 as u64;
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
    platform::stats().lock().unwrap().backend = 1;
    platform::stats_update(
        1,
        d2.renderSize.width,
        d2.renderSize.height,
        d2.upscaleSize.width,
        d2.upscaleSize.height,
        true,
        false,
        false,
    );
    let mut fr = VestaFrameVk::default();
    let ran = frame_from_ffx_vk(d2, &c.ci, &mut fr) && c.upscaler.dispatch(&fr, false);
    if ran {
        let n = c.upscaler.frames();
        if n == 1 || n % 3600 == 0 {
            vesta_log(&format!("Vesta SR ran (frame {})\n", n));
        }
        return ffx::FFX_API_RETURN_OK;
    }
    if FAILS.fetch_add(1, Ordering::Relaxed) < 5 {
        vesta_log("Vesta SR could not run this dispatch\n");
    }
    ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn no_gdpa(
        _device: ash::vk::Device,
        _name: *const c_char,
    ) -> ash::vk::PFN_vkVoidFunction {
        None
    }

    #[test]
    fn frame_weight_from_fsr_settings() {
        let mut c = new_ctx(
            // (never dispatched: the stub upscaler is fine here)
            Upscaler::new(
                ash::vk::Device::null(),
                ash::vk::PhysicalDevice::null(),
                no_gdpa,
                &VestaCreateInfo::default(),
                &platform::settings(),
            ),
            VestaCreateInfo::default(),
        );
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
