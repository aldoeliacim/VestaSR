//! The FidelityFX API's C ABI, ported from the FidelityFX SDK headers (MIT, Copyright (C) 2024
//! Advanced Micro Devices, Inc.): `ffx_api.h`, `ffx_api_types.h`, `ffx_upscale.h` and
//! `vk/ffx_api_vk.h`.
//!
//! Same names and same layout as the C; the C `type` members are `type_` (a Rust keyword). The
//! `tests` at the bottom pin every struct's size and field offsets to the numbers a C++ compiler
//! gives for the headers.
#![allow(non_camel_case_types)]

use ash::vk;
use core::ffi::{c_char, c_void};

// ---- ffx_api.h: return codes, contexts, headers ----

/// `ffxReturnCode_t`.
pub type ffxReturnCode_t = u32;

pub const FFX_API_RETURN_OK: ffxReturnCode_t = 0;
pub const FFX_API_RETURN_ERROR: ffxReturnCode_t = 1;
pub const FFX_API_RETURN_ERROR_UNKNOWN_DESCTYPE: ffxReturnCode_t = 2;
pub const FFX_API_RETURN_ERROR_RUNTIME_ERROR: ffxReturnCode_t = 3;
pub const FFX_API_RETURN_NO_PROVIDER: ffxReturnCode_t = 4;
pub const FFX_API_RETURN_ERROR_MEMORY: ffxReturnCode_t = 5;
pub const FFX_API_RETURN_ERROR_PARAMETER: ffxReturnCode_t = 6;

/// `ffxContext` in the C: an opaque pointer the game holds.
pub type ffxContext = *mut c_void;

/// `ffxStructType_t`.
pub type ffxStructType_t = u64;

/// `ffxApiHeader` (and the aliases `ffxCreateContextDescHeader`, `ffxConfigureDescHeader`,
/// `ffxQueryDescHeader`, `ffxDispatchDescHeader`): the start of every descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxApiHeader {
    pub type_: ffxStructType_t,
    pub pNext: *mut ffxApiHeader,
}

pub type ffxCreateContextDescHeader = ffxApiHeader;
pub type ffxConfigureDescHeader = ffxApiHeader;
pub type ffxQueryDescHeader = ffxApiHeader;
pub type ffxDispatchDescHeader = ffxApiHeader;

/// `ffxApiMessage`: `void (*)(uint32_t type, const wchar_t *message)` (`wchar_t` is 32 bits on
/// Linux).
pub type ffxApiMessage = Option<unsafe extern "C" fn(type_: u32, message: *const i32)>;

/// `ffxAlloc` / `ffxDealloc`: the game's allocator.
pub type ffxAlloc = Option<unsafe extern "C" fn(pUserData: *mut c_void, size: u64) -> *mut c_void>;
pub type ffxDealloc = Option<unsafe extern "C" fn(pUserData: *mut c_void, pMem: *mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxAllocationCallbacks {
    pub pUserData: *mut c_void,
    pub alloc: ffxAlloc,
    pub dealloc: ffxDealloc,
}

/// `ffxQueryDescGetVersions` (FFX_API_QUERY_DESC_TYPE_GET_VERSIONS).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescGetVersions {
    pub header: ffxQueryDescHeader,
    pub createDescType: u64,
    pub device: *mut c_void,
    pub outputCount: *mut u64,
    pub versionIds: *mut u64,
    pub versionNames: *mut *const c_char,
}

/// `ffxQueryGetProviderVersion` (FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryGetProviderVersion {
    pub header: ffxQueryDescHeader,
    pub versionId: u64,
    pub versionName: *const c_char,
}

// ---- ffx_api_types.h: resources ----

/// `FfxApiDimensions2D`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxApiDimensions2D {
    pub width: u32,
    pub height: u32,
}

/// `FfxApiFloatCoords2D`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxApiFloatCoords2D {
    pub x: f32,
    pub y: f32,
}

/// `FfxApiRect2D`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxApiRect2D {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// `FfxApiResourceDescription`: the C's unions (`width`/`size`, `height`/`stride`,
/// `depth`/`alignment`) are the texture members here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxApiResourceDescription {
    pub type_: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mipCount: u32,
    pub flags: u32,
    pub usage: u32,
}

/// `FfxApiResource`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfxApiResource {
    pub resource: *mut c_void,
    pub description: FfxApiResourceDescription,
    pub state: u32,
}

impl Default for FfxApiResource {
    fn default() -> Self {
        Self {
            resource: core::ptr::null_mut(),
            description: FfxApiResourceDescription::default(),
            state: 0,
        }
    }
}

/// `FfxApiEffectMemoryUsage`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxApiEffectMemoryUsage {
    pub totalUsageInBytes: u64,
    pub aliasableUsageInBytes: u64,
}

// ---- ffx_upscale.h ----

/// `ffxCreateContextDescUpscale` (FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxCreateContextDescUpscale {
    pub header: ffxCreateContextDescHeader,
    pub flags: u32,
    pub maxRenderSize: FfxApiDimensions2D,
    pub maxUpscaleSize: FfxApiDimensions2D,
    pub fpMessage: ffxApiMessage,
}

/// `ffxDispatchDescUpscale` (FFX_API_DISPATCH_DESC_TYPE_UPSCALE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescUpscale {
    pub header: ffxDispatchDescHeader,
    pub commandList: *mut c_void,
    pub color: FfxApiResource,
    pub depth: FfxApiResource,
    pub motionVectors: FfxApiResource,
    pub exposure: FfxApiResource,
    pub reactive: FfxApiResource,
    pub transparencyAndComposition: FfxApiResource,
    pub output: FfxApiResource,
    pub jitterOffset: FfxApiFloatCoords2D,
    pub motionVectorScale: FfxApiFloatCoords2D,
    pub renderSize: FfxApiDimensions2D,
    pub upscaleSize: FfxApiDimensions2D,
    pub enableSharpening: bool,
    pub sharpness: f32,
    pub frameTimeDelta: f32,
    pub preExposure: f32,
    pub reset: bool,
    pub cameraNear: f32,
    pub cameraFar: f32,
    pub cameraFovAngleVertical: f32,
    pub viewSpaceToMetersFactor: f32,
    pub flags: u32,
}

/// `ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode {
    pub header: ffxQueryDescHeader,
    pub qualityMode: u32,
    pub pOutUpscaleRatio: *mut f32,
}

/// `ffxQueryDescUpscaleGetRenderResolutionFromQualityMode`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescUpscaleGetRenderResolutionFromQualityMode {
    pub header: ffxQueryDescHeader,
    pub displayWidth: u32,
    pub displayHeight: u32,
    pub qualityMode: u32,
    pub pOutRenderWidth: *mut u32,
    pub pOutRenderHeight: *mut u32,
}

/// `ffxQueryDescUpscaleGetJitterPhaseCount`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescUpscaleGetJitterPhaseCount {
    pub header: ffxQueryDescHeader,
    pub renderWidth: u32,
    pub displayWidth: u32,
    pub pOutPhaseCount: *mut i32,
}

/// `ffxQueryDescUpscaleGetJitterOffset`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescUpscaleGetJitterOffset {
    pub header: ffxQueryDescHeader,
    pub index: i32,
    pub phaseCount: i32,
    pub pOutX: *mut f32,
    pub pOutY: *mut f32,
}

/// `ffxDispatchDescUpscaleGenerateReactiveMask` (nothing draws it here; the desc only names the
/// mask that a later upscale leaves out).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescUpscaleGenerateReactiveMask {
    pub header: ffxDispatchDescHeader,
    pub commandList: *mut c_void,
    pub colorOpaqueOnly: FfxApiResource,
    pub colorPreUpscale: FfxApiResource,
    pub outReactive: FfxApiResource,
    pub renderSize: FfxApiDimensions2D,
    pub scale: f32,
    pub cutoffThreshold: f32,
    pub binaryValue: f32,
    pub flags: u32,
}

/// `ffxConfigureDescUpscaleKeyValue`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxConfigureDescUpscaleKeyValue {
    pub header: ffxConfigureDescHeader,
    pub key: u64,
    pub u64: u64,
    pub ptr: *mut c_void,
}

/// `ffxQueryDescUpscaleGetGPUMemoryUsage`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescUpscaleGetGPUMemoryUsage {
    pub header: ffxQueryDescHeader,
    pub gpuMemoryUsageUpscaler: *mut FfxApiEffectMemoryUsage,
}

// ---- vk/ffx_api_vk.h ----

/// `ffxCreateBackendVKDesc` (FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK): the game's Vulkan
/// device, found in a create-context descriptor chain.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ffxCreateBackendVKDesc {
    pub header: ffxCreateContextDescHeader,
    pub vkDevice: vk::Device,
    pub vkPhysicalDevice: vk::PhysicalDevice,
    /// `PFN_vkGetDeviceProcAddr`: `Option` so that the null pointer the C tests for is `None`
    /// (the same 8 bytes).
    pub vkDeviceProcAddr: Option<vk::PFN_vkGetDeviceProcAddr>,
}

/// `ffxOverrideVersion` (FFX_API_DESC_TYPE_OVERRIDE_VERSION): in a create-context chain, asks for
/// one particular provider by id.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxOverrideVersion {
    pub header: ffxApiHeader,
    pub versionId: u64,
}

/// `ffxCreateBackendDX12Desc`: the game's `ID3D12Device`, found in a create-context descriptor
/// chain (ffx_api_dx12.h's backend description).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ffxCreateBackendDX12Desc {
    pub header: ffxCreateContextDescHeader,
    pub device: *mut c_void,
}

// ---- the descriptor types (ffxStructType_t) ----

pub const FFX_API_QUERY_DESC_TYPE_GET_VERSIONS: ffxStructType_t = 0x00000004;
pub const FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION: ffxStructType_t = 0x00000006;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE: ffxStructType_t = 0x00010000;
pub const FFX_API_DESC_TYPE_OVERRIDE_VERSION: ffxStructType_t = 0x00000005;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12: ffxStructType_t = 0x00000002;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK: ffxStructType_t = 0x00000003;
pub const FFX_API_DISPATCH_DESC_TYPE_UPSCALE: ffxStructType_t = 0x00010001;
pub const FFX_API_DISPATCH_DESC_TYPE_UPSCALE_GENERATEREACTIVEMASK: ffxStructType_t = 0x00010006;
pub const FFX_API_CONFIGURE_DESC_TYPE_UPSCALE_KEYVALUE: ffxStructType_t = 0x00010007;
pub const FFX_API_QUERY_DESC_TYPE_UPSCALE_GETUPSCALERATIOFROMQUALITYMODE: ffxStructType_t = 0x00010002;
pub const FFX_API_QUERY_DESC_TYPE_UPSCALE_GETRENDERRESOLUTIONFROMQUALITYMODE: ffxStructType_t = 0x00010003;
pub const FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTERPHASECOUNT: ffxStructType_t = 0x00010004;
pub const FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTEROFFSET: ffxStructType_t = 0x00010005;
pub const FFX_API_QUERY_DESC_TYPE_UPSCALE_GPU_MEMORY_USAGE: ffxStructType_t = 0x00010008;

// ---- ffx_upscale.h: quality modes, flags, keys ----

/// `FfxApiUpscaleQualityMode` values.
pub const FFX_UPSCALE_QUALITY_MODE_NATIVEAA: u32 = 0;
pub const FFX_UPSCALE_QUALITY_MODE_QUALITY: u32 = 1;
pub const FFX_UPSCALE_QUALITY_MODE_BALANCED: u32 = 2;
pub const FFX_UPSCALE_QUALITY_MODE_PERFORMANCE: u32 = 3;
pub const FFX_UPSCALE_QUALITY_MODE_ULTRA_PERFORMANCE: u32 = 4;

// `FfxApiCreateContextUpscaleFlags`, `FfxApiDispatchFsrUpscaleFlags` and
// `FfxApiDispatchUpscaleAutoreactiveFlags`.
pub const FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE: u32 = 1;
pub const FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS: u32 = 2;
pub const FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION: u32 = 4;
pub const FFX_UPSCALE_ENABLE_DEPTH_INVERTED: u32 = 8;
pub const FFX_UPSCALE_ENABLE_DEPTH_INFINITE: u32 = 16;
pub const FFX_UPSCALE_ENABLE_AUTO_EXPOSURE: u32 = 32;
pub const FFX_UPSCALE_ENABLE_DYNAMIC_RESOLUTION: u32 = 64;
pub const FFX_UPSCALE_ENABLE_DEBUG_CHECKING: u32 = 128;
pub const FFX_UPSCALE_ENABLE_NON_LINEAR_COLORSPACE: u32 = 256;
pub const FFX_UPSCALE_FLAG_DRAW_DEBUG_VIEW: u32 = 1;
pub const FFX_UPSCALE_FLAG_NON_LINEAR_COLOR_SRGB: u32 = 2;
pub const FFX_UPSCALE_FLAG_NON_LINEAR_COLOR_PQ: u32 = 4;
pub const FFX_UPSCALE_AUTOREACTIVEFLAGS_APPLY_TONEMAP: u32 = 1;
pub const FFX_UPSCALE_AUTOREACTIVEFLAGS_APPLY_INVERSETONEMAP: u32 = 2;
pub const FFX_UPSCALE_AUTOREACTIVEFLAGS_APPLY_THRESHOLD: u32 = 4;
pub const FFX_UPSCALE_AUTOREACTIVEFLAGS_USE_COMPONENTS_MAX: u32 = 8;

/// `FfxApiConfigureUpscaleKey` (only the two the provider reads).
pub const FFX_API_CONFIGURE_UPSCALE_KEY_FVELOCITYFACTOR: ffxStructType_t = 0;
pub const FFX_API_CONFIGURE_UPSCALE_KEY_FREACTIVENESSSCALE: ffxStructType_t = 1;

// ---- ffx_framegeneration.h ----

/// `ffxCreateContextDescFrameGeneration` (FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxCreateContextDescFrameGeneration {
    pub header: ffxCreateContextDescHeader,
    pub flags: u32,
    pub displaySize: FfxApiDimensions2D,
    pub maxRenderSize: FfxApiDimensions2D,
    pub backBufferFormat: u32,
}

/// `ffxCallbackDescFrameGenerationPresent` (FFX_API_CALLBACK_DESC_TYPE_FRAMEGENERATION_PRESENT).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxCallbackDescFrameGenerationPresent {
    pub header: ffxDispatchDescHeader,
    pub device: *mut c_void,
    pub commandList: *mut c_void,
    pub currentBackBuffer: FfxApiResource,
    pub currentUI: FfxApiResource,
    pub outputSwapChainBuffer: FfxApiResource,
    pub isGeneratedFrame: bool,
    pub frameID: u64,
}

/// `ffxDispatchDescFrameGeneration` (FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescFrameGeneration {
    pub header: ffxDispatchDescHeader,
    pub commandList: *mut c_void,
    pub presentColor: FfxApiResource,
    pub outputs: [FfxApiResource; 4],
    pub numGeneratedFrames: u32,
    pub reset: bool,
    pub backbufferTransferFunction: u32,
    pub minMaxLuminance: [f32; 2],
    pub generationRect: FfxApiRect2D,
    pub frameID: u64,
}

impl Default for ffxDispatchDescFrameGeneration {
    fn default() -> Self {
        Self {
            header: ffxApiHeader { type_: 0, pNext: core::ptr::null_mut() },
            commandList: core::ptr::null_mut(),
            presentColor: FfxApiResource::default(),
            outputs: [FfxApiResource::default(); 4],
            numGeneratedFrames: 0,
            reset: false,
            backbufferTransferFunction: 0,
            minMaxLuminance: [0.0; 2],
            generationRect: FfxApiRect2D::default(),
            frameID: 0,
        }
    }
}

/// `FfxApiPresentCallbackFunc`: the game's UI composition callback.
pub type FfxApiPresentCallbackFunc = Option<
    unsafe extern "C" fn(params: *mut ffxCallbackDescFrameGenerationPresent, pUserCtx: *mut c_void) -> ffxReturnCode_t,
>;

/// `FfxApiFrameGenerationDispatchFunc`: the game's frame generation callback.
pub type FfxApiFrameGenerationDispatchFunc = Option<
    unsafe extern "C" fn(params: *mut ffxDispatchDescFrameGeneration, pUserCtx: *mut c_void) -> ffxReturnCode_t,
>;

/// `ffxConfigureDescFrameGeneration` (FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxConfigureDescFrameGeneration {
    pub header: ffxConfigureDescHeader,
    pub swapChain: *mut c_void,
    pub presentCallback: FfxApiPresentCallbackFunc,
    pub presentCallbackUserContext: *mut c_void,
    pub frameGenerationCallback: FfxApiFrameGenerationDispatchFunc,
    pub frameGenerationCallbackUserContext: *mut c_void,
    pub frameGenerationEnabled: bool,
    pub allowAsyncWorkloads: bool,
    pub HUDLessColor: FfxApiResource,
    pub flags: u32,
    pub onlyPresentGenerated: bool,
    pub generationRect: FfxApiRect2D,
    pub frameID: u64,
}

/// `ffxDispatchDescFrameGenerationPrepare` (FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescFrameGenerationPrepare {
    pub header: ffxDispatchDescHeader,
    pub frameID: u64,
    pub flags: u32,
    pub commandList: *mut c_void,
    pub renderSize: FfxApiDimensions2D,
    pub jitterOffset: FfxApiFloatCoords2D,
    pub motionVectorScale: FfxApiFloatCoords2D,
    pub frameTimeDelta: f32,
    pub unused_reset: bool,
    pub cameraNear: f32,
    pub cameraFar: f32,
    pub cameraFovAngleVertical: f32,
    pub viewSpaceToMetersFactor: f32,
    pub depth: FfxApiResource,
    pub motionVectors: FfxApiResource,
}

/// SDK 2.x: the original prepare fields (unused_reset is now reset),
/// followed by four float3 vectors in world space.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescFrameGenerationPrepareV2 {
    pub common: ffxDispatchDescFrameGenerationPrepare,
    pub cameraPosition: [f32; 3],
    pub cameraUp: [f32; 3],
    pub cameraRight: [f32; 3],
    pub cameraForward: [f32; 3],
}

/// `ffxConfigureDescFrameGenerationKeyValue` (FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION_KEYVALUE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxConfigureDescFrameGenerationKeyValue {
    pub header: ffxConfigureDescHeader,
    pub key: u64,
    pub u64: u64,
    pub ptr: *mut c_void,
}

/// `ffxQueryDescFrameGenerationGetGPUMemoryUsage`
/// (FFX_API_QUERY_DESC_TYPE_FRAMEGENERATION_GPU_MEMORY_USAGE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxQueryDescFrameGenerationGetGPUMemoryUsage {
    pub header: ffxQueryDescHeader,
    pub gpuMemoryUsageFrameGeneration: *mut FfxApiEffectMemoryUsage,
}

/// `ffxConfigureDescFrameGenerationRegisterDistortionFieldResource`
/// (FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION_REGISTERDISTORTIONRESOURCE).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxConfigureDescFrameGenerationRegisterDistortionFieldResource {
    pub header: ffxConfigureDescHeader,
    pub distortionField: FfxApiResource,
}

/// `ffxCreateContextDescFrameGenerationHudless` (FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION_HUDLESS).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxCreateContextDescFrameGenerationHudless {
    pub header: ffxCreateContextDescHeader,
    pub hudlessBackBufferFormat: u32,
}

/// `ffxDispatchDescFrameGenerationPrepareCameraInfo`
/// (FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_CAMERAINFO).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ffxDispatchDescFrameGenerationPrepareCameraInfo {
    pub header: ffxConfigureDescHeader,
    pub cameraPosition: [f32; 3],
    pub cameraUp: [f32; 3],
    pub cameraRight: [f32; 3],
    pub cameraForward: [f32; 3],
}

// ---- ffx_framegeneration.h: descriptor types, flags ----

pub const FFX_API_EFFECT_ID_FRAMEGENERATION: u32 = 0x00020000;
// SDK 2.x frame-generation swapchain (ffx_framegeneration_dx12.h / ffx_api_framegeneration_dx12.h).
// Swapchain creates are not VestaSR's to implement; they are named here so the dispatch can refuse
// them explicitly instead of letting them fall into the upscale path.
pub const FFX_API_EFFECT_ID_FRAMEGENERATIONSWAPCHAIN: u32 = 0x00030000;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_WRAP_DX12: ffxStructType_t = 0x00030001;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_NEW_DX12: ffxStructType_t = 0x00030005;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_FOR_HWND_DX12: ffxStructType_t = 0x00030006;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_VERSION_DX12: ffxStructType_t = 0x0003000b;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION: ffxStructType_t = 0x00020001;
pub const FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION: ffxStructType_t = 0x00020002;
pub const FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION: ffxStructType_t = 0x00020003;
pub const FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE: ffxStructType_t = 0x00020004;
pub const FFX_API_CALLBACK_DESC_TYPE_FRAMEGENERATION_PRESENT: ffxStructType_t = 0x00020005;
pub const FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION_KEYVALUE: ffxStructType_t = 0x00020006;
pub const FFX_API_QUERY_DESC_TYPE_FRAMEGENERATION_GPU_MEMORY_USAGE: ffxStructType_t = 0x00020007;
pub const FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION_REGISTERDISTORTIONRESOURCE: ffxStructType_t = 0x00020008;
pub const FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION_HUDLESS: ffxStructType_t = 0x00020009;
pub const FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_CAMERAINFO: ffxStructType_t = 0x0002000a;
pub const FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2: ffxStructType_t = 0x0002000c;

// `FfxApiCreateContextFramegenerationFlags`.
pub const FFX_FRAMEGENERATION_ENABLE_ASYNC_WORKLOAD_SUPPORT: u32 = 1 << 0;
pub const FFX_FRAMEGENERATION_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS: u32 = 1 << 1;
pub const FFX_FRAMEGENERATION_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION: u32 = 1 << 2;
pub const FFX_FRAMEGENERATION_ENABLE_DEPTH_INVERTED: u32 = 1 << 3;
pub const FFX_FRAMEGENERATION_ENABLE_DEPTH_INFINITE: u32 = 1 << 4;
pub const FFX_FRAMEGENERATION_ENABLE_HIGH_DYNAMIC_RANGE: u32 = 1 << 5;
pub const FFX_FRAMEGENERATION_ENABLE_DEBUG_CHECKING: u32 = 1 << 6;

// `FfxApiDispatchFramegenerationFlags`.
pub const FFX_FRAMEGENERATION_FLAG_DRAW_DEBUG_TEAR_LINES: u32 = 1 << 0;
pub const FFX_FRAMEGENERATION_FLAG_DRAW_DEBUG_RESET_INDICATORS: u32 = 1 << 1;
pub const FFX_FRAMEGENERATION_FLAG_DRAW_DEBUG_VIEW: u32 = 1 << 2;
pub const FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY: u32 = 1 << 3;
pub const FFX_FRAMEGENERATION_FLAG_DRAW_DEBUG_PACING_LINES: u32 = 1 << 4;
pub const FFX_FRAMEGENERATION_FLAG_RESERVED_1: u32 = 1 << 5;
pub const FFX_FRAMEGENERATION_FLAG_RESERVED_2: u32 = 1 << 6;

// `FfxApiUiCompositionFlags`.
pub const FFX_FRAMEGENERATION_UI_COMPOSITION_FLAG_USE_PREMUL_ALPHA: u32 = 1 << 0;
pub const FFX_FRAMEGENERATION_UI_COMPOSITION_FLAG_ENABLE_INTERNAL_UI_DOUBLE_BUFFERING: u32 = 1 << 1;

// ---- ffx_api_types.h: resource usage, states, surface formats ----

// `FfxApiResourceUsage`.
pub const FFX_API_RESOURCE_USAGE_READ_ONLY: u32 = 0;
pub const FFX_API_RESOURCE_USAGE_RENDERTARGET: u32 = 1;
pub const FFX_API_RESOURCE_USAGE_UAV: u32 = 2;
pub const FFX_API_RESOURCE_USAGE_DEPTHTARGET: u32 = 4;
pub const FFX_API_RESOURCE_USAGE_INDIRECT: u32 = 8;
pub const FFX_API_RESOURCE_USAGE_ARRAYVIEW: u32 = 16;
pub const FFX_API_RESOURCE_USAGE_STENCILTARGET: u32 = 32;

// `FfxApiResourceState`.
pub const FFX_API_RESOURCE_STATE_COMMON: u32 = 1;
pub const FFX_API_RESOURCE_STATE_UNORDERED_ACCESS: u32 = 2;
pub const FFX_API_RESOURCE_STATE_COMPUTE_READ: u32 = 4;
pub const FFX_API_RESOURCE_STATE_PIXEL_READ: u32 = 8;
pub const FFX_API_RESOURCE_STATE_PIXEL_COMPUTE_READ: u32 = 12;
pub const FFX_API_RESOURCE_STATE_COPY_SRC: u32 = 16;
pub const FFX_API_RESOURCE_STATE_COPY_DEST: u32 = 32;
pub const FFX_API_RESOURCE_STATE_GENERIC_READ: u32 = 20;
pub const FFX_API_RESOURCE_STATE_INDIRECT_ARGUMENT: u32 = 64;
pub const FFX_API_RESOURCE_STATE_PRESENT: u32 = 128;
pub const FFX_API_RESOURCE_STATE_RENDER_TARGET: u32 = 256;

// `FfxApiSurfaceFormat`.
pub const FFX_API_SURFACE_FORMAT_UNKNOWN: u32 = 0;
pub const FFX_API_SURFACE_FORMAT_R32G32B32A32_TYPELESS: u32 = 1;
pub const FFX_API_SURFACE_FORMAT_R32G32B32A32_UINT: u32 = 2;
pub const FFX_API_SURFACE_FORMAT_R32G32B32A32_FLOAT: u32 = 3;
pub const FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT: u32 = 4;
pub const FFX_API_SURFACE_FORMAT_R32G32B32_FLOAT: u32 = 5;
pub const FFX_API_SURFACE_FORMAT_R32G32_FLOAT: u32 = 6;
pub const FFX_API_SURFACE_FORMAT_R8_UINT: u32 = 7;
pub const FFX_API_SURFACE_FORMAT_R32_UINT: u32 = 8;
pub const FFX_API_SURFACE_FORMAT_R8G8B8A8_TYPELESS: u32 = 9;
pub const FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM: u32 = 10;
pub const FFX_API_SURFACE_FORMAT_R8G8B8A8_SNORM: u32 = 11;
pub const FFX_API_SURFACE_FORMAT_R8G8B8A8_SRGB: u32 = 12;
pub const FFX_API_SURFACE_FORMAT_B8G8R8A8_TYPELESS: u32 = 13;
pub const FFX_API_SURFACE_FORMAT_B8G8R8A8_UNORM: u32 = 14;
pub const FFX_API_SURFACE_FORMAT_B8G8R8A8_SRGB: u32 = 15;
pub const FFX_API_SURFACE_FORMAT_R11G11B10_FLOAT: u32 = 16;
pub const FFX_API_SURFACE_FORMAT_R10G10B10A2_UNORM: u32 = 17;
pub const FFX_API_SURFACE_FORMAT_R16G16_FLOAT: u32 = 18;
pub const FFX_API_SURFACE_FORMAT_R16G16_UINT: u32 = 19;
pub const FFX_API_SURFACE_FORMAT_R16G16_SINT: u32 = 20;
pub const FFX_API_SURFACE_FORMAT_R16_FLOAT: u32 = 21;
pub const FFX_API_SURFACE_FORMAT_R16_UINT: u32 = 22;
pub const FFX_API_SURFACE_FORMAT_R16_UNORM: u32 = 23;
pub const FFX_API_SURFACE_FORMAT_R16_SNORM: u32 = 24;
pub const FFX_API_SURFACE_FORMAT_R8_UNORM: u32 = 25;
pub const FFX_API_SURFACE_FORMAT_R8G8_UNORM: u32 = 26;
pub const FFX_API_SURFACE_FORMAT_R8G8_UINT: u32 = 27;
pub const FFX_API_SURFACE_FORMAT_R32_FLOAT: u32 = 28;
pub const FFX_API_SURFACE_FORMAT_R9G9B9E5_SHAREDEXP: u32 = 29;
pub const FFX_API_SURFACE_FORMAT_R16G16B16A16_TYPELESS: u32 = 30;
pub const FFX_API_SURFACE_FORMAT_R32G32_TYPELESS: u32 = 31;
pub const FFX_API_SURFACE_FORMAT_R10G10B10A2_TYPELESS: u32 = 32;
pub const FFX_API_SURFACE_FORMAT_R16G16_TYPELESS: u32 = 33;
pub const FFX_API_SURFACE_FORMAT_R16_TYPELESS: u32 = 34;
pub const FFX_API_SURFACE_FORMAT_R8_TYPELESS: u32 = 35;
pub const FFX_API_SURFACE_FORMAT_R8G8_TYPELESS: u32 = 36;
pub const FFX_API_SURFACE_FORMAT_R32_TYPELESS: u32 = 37;

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    /// The numbers `g++ -std=c++17` gives with the FidelityFX SDK headers (sizeof and offsetof of
    /// the C structs): this is the ABI the game's descriptors arrive in.
    #[test]
    fn abi_matches_the_headers() {
        assert_eq!(size_of::<ffxApiHeader>(), 16, "size_of ffxApiHeader");
        assert_eq!(offset_of!(ffxApiHeader, type_), 0, "offset_of ffxApiHeader.type");
        assert_eq!(offset_of!(ffxApiHeader, pNext), 8, "offset_of ffxApiHeader.pNext");
        assert_eq!(size_of::<ffxAllocationCallbacks>(), 24, "size_of ffxAllocationCallbacks");
        assert_eq!(offset_of!(ffxAllocationCallbacks, pUserData), 0, "offset_of ffxAllocationCallbacks.pUserData");
        assert_eq!(offset_of!(ffxAllocationCallbacks, alloc), 8, "offset_of ffxAllocationCallbacks.alloc");
        assert_eq!(offset_of!(ffxAllocationCallbacks, dealloc), 16, "offset_of ffxAllocationCallbacks.dealloc");
        assert_eq!(size_of::<FfxApiDimensions2D>(), 8, "size_of FfxApiDimensions2D");
        assert_eq!(offset_of!(FfxApiDimensions2D, width), 0, "offset_of FfxApiDimensions2D.width");
        assert_eq!(offset_of!(FfxApiDimensions2D, height), 4, "offset_of FfxApiDimensions2D.height");
        assert_eq!(size_of::<FfxApiFloatCoords2D>(), 8, "size_of FfxApiFloatCoords2D");
        assert_eq!(offset_of!(FfxApiFloatCoords2D, x), 0, "offset_of FfxApiFloatCoords2D.x");
        assert_eq!(offset_of!(FfxApiFloatCoords2D, y), 4, "offset_of FfxApiFloatCoords2D.y");
        assert_eq!(size_of::<FfxApiResourceDescription>(), 32, "size_of FfxApiResourceDescription");
        assert_eq!(offset_of!(FfxApiResourceDescription, type_), 0, "offset_of FfxApiResourceDescription.type");
        assert_eq!(offset_of!(FfxApiResourceDescription, format), 4, "offset_of FfxApiResourceDescription.format");
        assert_eq!(offset_of!(FfxApiResourceDescription, width), 8, "offset_of FfxApiResourceDescription.width");
        assert_eq!(offset_of!(FfxApiResourceDescription, height), 12, "offset_of FfxApiResourceDescription.height");
        assert_eq!(offset_of!(FfxApiResourceDescription, depth), 16, "offset_of FfxApiResourceDescription.depth");
        assert_eq!(offset_of!(FfxApiResourceDescription, mipCount), 20, "offset_of FfxApiResourceDescription.mipCount");
        assert_eq!(offset_of!(FfxApiResourceDescription, flags), 24, "offset_of FfxApiResourceDescription.flags");
        assert_eq!(offset_of!(FfxApiResourceDescription, usage), 28, "offset_of FfxApiResourceDescription.usage");
        assert_eq!(size_of::<FfxApiResource>(), 48, "size_of FfxApiResource");
        assert_eq!(offset_of!(FfxApiResource, resource), 0, "offset_of FfxApiResource.resource");
        assert_eq!(offset_of!(FfxApiResource, description), 8, "offset_of FfxApiResource.description");
        assert_eq!(offset_of!(FfxApiResource, state), 40, "offset_of FfxApiResource.state");
        assert_eq!(size_of::<FfxApiEffectMemoryUsage>(), 16, "size_of FfxApiEffectMemoryUsage");
        assert_eq!(offset_of!(FfxApiEffectMemoryUsage, totalUsageInBytes), 0, "offset_of FfxApiEffectMemoryUsage.totalUsageInBytes");
        assert_eq!(offset_of!(FfxApiEffectMemoryUsage, aliasableUsageInBytes), 8, "offset_of FfxApiEffectMemoryUsage.aliasableUsageInBytes");
        assert_eq!(size_of::<ffxQueryDescGetVersions>(), 56, "size_of ffxQueryDescGetVersions");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, header), 0, "offset_of ffxQueryDescGetVersions.header");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, createDescType), 16, "offset_of ffxQueryDescGetVersions.createDescType");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, device), 24, "offset_of ffxQueryDescGetVersions.device");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, outputCount), 32, "offset_of ffxQueryDescGetVersions.outputCount");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, versionIds), 40, "offset_of ffxQueryDescGetVersions.versionIds");
        assert_eq!(offset_of!(ffxQueryDescGetVersions, versionNames), 48, "offset_of ffxQueryDescGetVersions.versionNames");
        assert_eq!(size_of::<ffxQueryGetProviderVersion>(), 32, "size_of ffxQueryGetProviderVersion");
        assert_eq!(offset_of!(ffxQueryGetProviderVersion, header), 0, "offset_of ffxQueryGetProviderVersion.header");
        assert_eq!(offset_of!(ffxQueryGetProviderVersion, versionId), 16, "offset_of ffxQueryGetProviderVersion.versionId");
        assert_eq!(offset_of!(ffxQueryGetProviderVersion, versionName), 24, "offset_of ffxQueryGetProviderVersion.versionName");
        assert_eq!(size_of::<ffxCreateContextDescUpscale>(), 48, "size_of ffxCreateContextDescUpscale");
        assert_eq!(offset_of!(ffxCreateContextDescUpscale, header), 0, "offset_of ffxCreateContextDescUpscale.header");
        assert_eq!(offset_of!(ffxCreateContextDescUpscale, flags), 16, "offset_of ffxCreateContextDescUpscale.flags");
        assert_eq!(offset_of!(ffxCreateContextDescUpscale, maxRenderSize), 20, "offset_of ffxCreateContextDescUpscale.maxRenderSize");
        assert_eq!(offset_of!(ffxCreateContextDescUpscale, maxUpscaleSize), 28, "offset_of ffxCreateContextDescUpscale.maxUpscaleSize");
        assert_eq!(offset_of!(ffxCreateContextDescUpscale, fpMessage), 40, "offset_of ffxCreateContextDescUpscale.fpMessage");
        assert_eq!(size_of::<ffxCreateBackendVKDesc>(), 40, "size_of ffxCreateBackendVKDesc");
        assert_eq!(offset_of!(ffxCreateBackendVKDesc, header), 0, "offset_of ffxCreateBackendVKDesc.header");
        assert_eq!(offset_of!(ffxCreateBackendVKDesc, vkDevice), 16, "offset_of ffxCreateBackendVKDesc.vkDevice");
        assert_eq!(offset_of!(ffxCreateBackendVKDesc, vkPhysicalDevice), 24, "offset_of ffxCreateBackendVKDesc.vkPhysicalDevice");
        assert_eq!(offset_of!(ffxCreateBackendVKDesc, vkDeviceProcAddr), 32, "offset_of ffxCreateBackendVKDesc.vkDeviceProcAddr");
        assert_eq!(size_of::<ffxDispatchDescUpscale>(), 432, "size_of ffxDispatchDescUpscale");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, header), 0, "offset_of ffxDispatchDescUpscale.header");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, commandList), 16, "offset_of ffxDispatchDescUpscale.commandList");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, color), 24, "offset_of ffxDispatchDescUpscale.color");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, depth), 72, "offset_of ffxDispatchDescUpscale.depth");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, motionVectors), 120, "offset_of ffxDispatchDescUpscale.motionVectors");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, exposure), 168, "offset_of ffxDispatchDescUpscale.exposure");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, reactive), 216, "offset_of ffxDispatchDescUpscale.reactive");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, transparencyAndComposition), 264, "offset_of ffxDispatchDescUpscale.transparencyAndComposition");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, output), 312, "offset_of ffxDispatchDescUpscale.output");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, jitterOffset), 360, "offset_of ffxDispatchDescUpscale.jitterOffset");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, motionVectorScale), 368, "offset_of ffxDispatchDescUpscale.motionVectorScale");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, renderSize), 376, "offset_of ffxDispatchDescUpscale.renderSize");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, upscaleSize), 384, "offset_of ffxDispatchDescUpscale.upscaleSize");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, enableSharpening), 392, "offset_of ffxDispatchDescUpscale.enableSharpening");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, sharpness), 396, "offset_of ffxDispatchDescUpscale.sharpness");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, frameTimeDelta), 400, "offset_of ffxDispatchDescUpscale.frameTimeDelta");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, preExposure), 404, "offset_of ffxDispatchDescUpscale.preExposure");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, reset), 408, "offset_of ffxDispatchDescUpscale.reset");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, cameraNear), 412, "offset_of ffxDispatchDescUpscale.cameraNear");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, cameraFar), 416, "offset_of ffxDispatchDescUpscale.cameraFar");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, cameraFovAngleVertical), 420, "offset_of ffxDispatchDescUpscale.cameraFovAngleVertical");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, viewSpaceToMetersFactor), 424, "offset_of ffxDispatchDescUpscale.viewSpaceToMetersFactor");
        assert_eq!(offset_of!(ffxDispatchDescUpscale, flags), 428, "offset_of ffxDispatchDescUpscale.flags");
        assert_eq!(size_of::<ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode>(), 32, "size_of ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode, header), 0, "offset_of ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode.header");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode, qualityMode), 16, "offset_of ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode.qualityMode");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode, pOutUpscaleRatio), 24, "offset_of ffxQueryDescUpscaleGetUpscaleRatioFromQualityMode.pOutUpscaleRatio");
        assert_eq!(size_of::<ffxQueryDescUpscaleGetRenderResolutionFromQualityMode>(), 48, "size_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, header), 0, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.header");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, displayWidth), 16, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.displayWidth");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, displayHeight), 20, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.displayHeight");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, qualityMode), 24, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.qualityMode");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, pOutRenderWidth), 32, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.pOutRenderWidth");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetRenderResolutionFromQualityMode, pOutRenderHeight), 40, "offset_of ffxQueryDescUpscaleGetRenderResolutionFromQualityMode.pOutRenderHeight");
        assert_eq!(size_of::<ffxQueryDescUpscaleGetJitterPhaseCount>(), 32, "size_of ffxQueryDescUpscaleGetJitterPhaseCount");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterPhaseCount, header), 0, "offset_of ffxQueryDescUpscaleGetJitterPhaseCount.header");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterPhaseCount, renderWidth), 16, "offset_of ffxQueryDescUpscaleGetJitterPhaseCount.renderWidth");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterPhaseCount, displayWidth), 20, "offset_of ffxQueryDescUpscaleGetJitterPhaseCount.displayWidth");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterPhaseCount, pOutPhaseCount), 24, "offset_of ffxQueryDescUpscaleGetJitterPhaseCount.pOutPhaseCount");
        assert_eq!(size_of::<ffxQueryDescUpscaleGetJitterOffset>(), 40, "size_of ffxQueryDescUpscaleGetJitterOffset");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterOffset, header), 0, "offset_of ffxQueryDescUpscaleGetJitterOffset.header");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterOffset, index), 16, "offset_of ffxQueryDescUpscaleGetJitterOffset.index");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterOffset, phaseCount), 20, "offset_of ffxQueryDescUpscaleGetJitterOffset.phaseCount");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterOffset, pOutX), 24, "offset_of ffxQueryDescUpscaleGetJitterOffset.pOutX");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetJitterOffset, pOutY), 32, "offset_of ffxQueryDescUpscaleGetJitterOffset.pOutY");
        assert_eq!(size_of::<ffxDispatchDescUpscaleGenerateReactiveMask>(), 192, "size_of ffxDispatchDescUpscaleGenerateReactiveMask");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, header), 0, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.header");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, commandList), 16, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.commandList");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, colorOpaqueOnly), 24, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.colorOpaqueOnly");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, colorPreUpscale), 72, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.colorPreUpscale");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, outReactive), 120, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.outReactive");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, renderSize), 168, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.renderSize");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, scale), 176, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.scale");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, cutoffThreshold), 180, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.cutoffThreshold");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, binaryValue), 184, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.binaryValue");
        assert_eq!(offset_of!(ffxDispatchDescUpscaleGenerateReactiveMask, flags), 188, "offset_of ffxDispatchDescUpscaleGenerateReactiveMask.flags");
        assert_eq!(size_of::<ffxConfigureDescUpscaleKeyValue>(), 40, "size_of ffxConfigureDescUpscaleKeyValue");
        assert_eq!(offset_of!(ffxConfigureDescUpscaleKeyValue, header), 0, "offset_of ffxConfigureDescUpscaleKeyValue.header");
        assert_eq!(offset_of!(ffxConfigureDescUpscaleKeyValue, key), 16, "offset_of ffxConfigureDescUpscaleKeyValue.key");
        assert_eq!(offset_of!(ffxConfigureDescUpscaleKeyValue, u64), 24, "offset_of ffxConfigureDescUpscaleKeyValue.u64");
        assert_eq!(offset_of!(ffxConfigureDescUpscaleKeyValue, ptr), 32, "offset_of ffxConfigureDescUpscaleKeyValue.ptr");
        assert_eq!(size_of::<ffxQueryDescUpscaleGetGPUMemoryUsage>(), 24, "size_of ffxQueryDescUpscaleGetGPUMemoryUsage");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetGPUMemoryUsage, header), 0, "offset_of ffxQueryDescUpscaleGetGPUMemoryUsage.header");
        assert_eq!(offset_of!(ffxQueryDescUpscaleGetGPUMemoryUsage, gpuMemoryUsageUpscaler), 16, "offset_of ffxQueryDescUpscaleGetGPUMemoryUsage.gpuMemoryUsageUpscaler");

        // vk::Device and vk::PhysicalDevice are 64-bit handles, vkDeviceProcAddr a pointer.
        assert_eq!(offset_of!(ffxCreateBackendVKDesc, header), 0);
    }

    /// The frame generation descriptors' numbers from `g++ -std=c++17` with `ffx_framegeneration.h`.
    #[test]
    fn framegen_abi_matches_the_headers() {
        assert_eq!(size_of::<ffxCreateContextDescFrameGeneration>(), 40);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGeneration, header), 0);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGeneration, flags), 16);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGeneration, displaySize), 20);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGeneration, maxRenderSize), 28);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGeneration, backBufferFormat), 36);
        assert_eq!(size_of::<ffxCallbackDescFrameGenerationPresent>(), 192);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, header), 0);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, device), 16);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, commandList), 24);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, currentBackBuffer), 32);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, currentUI), 80);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, outputSwapChainBuffer), 128);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, isGeneratedFrame), 176);
        assert_eq!(offset_of!(ffxCallbackDescFrameGenerationPresent, frameID), 184);
        assert_eq!(size_of::<ffxDispatchDescFrameGeneration>(), 312);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, header), 0);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, commandList), 16);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, presentColor), 24);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, outputs), 72);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, numGeneratedFrames), 264);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, reset), 268);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, backbufferTransferFunction), 272);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, minMaxLuminance), 276);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, generationRect), 284);
        assert_eq!(offset_of!(ffxDispatchDescFrameGeneration, frameID), 304);
        assert_eq!(size_of::<ffxConfigureDescFrameGeneration>(), 144);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, header), 0);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, swapChain), 16);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, presentCallback), 24);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, presentCallbackUserContext), 32);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, frameGenerationCallback), 40);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, frameGenerationCallbackUserContext), 48);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, frameGenerationEnabled), 56);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, allowAsyncWorkloads), 57);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, HUDLessColor), 64);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, flags), 112);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, onlyPresentGenerated), 116);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, generationRect), 120);
        assert_eq!(offset_of!(ffxConfigureDescFrameGeneration, frameID), 136);
        assert_eq!(size_of::<ffxDispatchDescFrameGenerationPrepare>(), 184);
        assert_eq!(size_of::<ffxDispatchDescFrameGenerationPrepareV2>(), 232);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareV2, common), 0);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareV2, cameraPosition), 184);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareV2, cameraForward), 220);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, header), 0);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, frameID), 16);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, flags), 24);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, commandList), 32);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, renderSize), 40);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, jitterOffset), 48);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, motionVectorScale), 56);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, frameTimeDelta), 64);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, unused_reset), 68);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, cameraNear), 72);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, cameraFar), 76);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, cameraFovAngleVertical), 80);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, viewSpaceToMetersFactor), 84);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, depth), 88);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepare, motionVectors), 136);
        assert_eq!(size_of::<ffxConfigureDescFrameGenerationKeyValue>(), 40);
        assert_eq!(offset_of!(ffxConfigureDescFrameGenerationKeyValue, header), 0);
        assert_eq!(offset_of!(ffxConfigureDescFrameGenerationKeyValue, key), 16);
        assert_eq!(offset_of!(ffxConfigureDescFrameGenerationKeyValue, u64), 24);
        assert_eq!(offset_of!(ffxConfigureDescFrameGenerationKeyValue, ptr), 32);
        assert_eq!(size_of::<ffxQueryDescFrameGenerationGetGPUMemoryUsage>(), 24);
        assert_eq!(offset_of!(ffxQueryDescFrameGenerationGetGPUMemoryUsage, header), 0);
        assert_eq!(
            offset_of!(ffxQueryDescFrameGenerationGetGPUMemoryUsage, gpuMemoryUsageFrameGeneration),
            16
        );
        assert_eq!(size_of::<ffxConfigureDescFrameGenerationRegisterDistortionFieldResource>(), 64);
        assert_eq!(
            offset_of!(ffxConfigureDescFrameGenerationRegisterDistortionFieldResource, distortionField),
            16
        );
        assert_eq!(size_of::<ffxCreateContextDescFrameGenerationHudless>(), 24);
        assert_eq!(offset_of!(ffxCreateContextDescFrameGenerationHudless, hudlessBackBufferFormat), 16);
        assert_eq!(size_of::<ffxDispatchDescFrameGenerationPrepareCameraInfo>(), 64);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareCameraInfo, header), 0);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareCameraInfo, cameraPosition), 16);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareCameraInfo, cameraUp), 28);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareCameraInfo, cameraRight), 40);
        assert_eq!(offset_of!(ffxDispatchDescFrameGenerationPrepareCameraInfo, cameraForward), 52);
    }
}
