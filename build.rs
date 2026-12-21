//! The XeSS export forwards: every `libxess.dll` export Vesta SR's proxy does not implement is
//! forwarded by name to the game's own copy (`libxess_orig.dll`), as the reference build did with
//! linker `/export` pragmas. A `.def` file with the forwarders is handed to the linker here.

use std::path::PathBuf;

const XESS_FORWARDS: &[&str] = &[
    "INTC_D3D11_XessCreateContext",
    "INTC_D3D11_XessDestroyContext",
    "INTC_D3D11_XessExecute",
    "INTC_D3D11_XessForceLegacyScaleFactors",
    "INTC_D3D11_XessGetExposureMultiplier",
    "INTC_D3D11_XessGetInitParams",
    "INTC_D3D11_XessGetInputResolution",
    "INTC_D3D11_XessGetIntelXeFXVersion",
    "INTC_D3D11_XessGetJitterScale",
    "INTC_D3D11_XessGetOptimalInputResolution",
    "INTC_D3D11_XessGetProfilingData",
    "INTC_D3D11_XessGetVelocityScale",
    "INTC_D3D11_XessGetVersion",
    "INTC_D3D11_XessInit",
    "INTC_D3D11_XessIsOptimalDriver",
    "INTC_D3D11_XessSelectNetworkModel",
    "INTC_D3D11_XessSetExposureMultiplier",
    "INTC_D3D11_XessSetJitterScale",
    "INTC_D3D11_XessSetLoggingCallback",
    "INTC_D3D11_XessSetVelocityScale",
    "INTC_D3D12_GetApplicationInfo",
    "INTC_D3D12_GetGpuCrashDumpBufferInfo",
    "INTC_D3D12_GpuCrashDumpOnCommandListCreate",
    "INTC_D3D12_GpuCrashDumpOnCommandListDestroy",
    "INTC_D3D12_GpuCrashDumpOnDeviceDestroy",
    "INTC_D3D12_RegisterDriverCallbacks",
    "xessAILGetDecision",
    "xessAILGetVersion",
    "xessD3D12BuildPipelines",
    "xessD3D12GetInitParams",
    "xessD3D12GetProfilingData",
    "xessD3D12GetResourcesToDump",
    "xessForceLegacyScaleFactors",
    "xessGetContextParameterP",
    "xessGetExposureMultiplier",
    "xessGetInputResolution",
    "xessGetIntelXeFXVersion",
    "xessGetJitterScale",
    "xessGetMaxResponsiveMaskValue",
    "xessGetOptimalInputResolution",
    "xessGetPipelineBuildStatus",
    "xessGetProfilingData",
    "xessGetProperties",
    "xessGetVelocityScale",
    "xessGetVersion",
    "xessIsOptimalDriver",
    "xessSelectNetworkModel",
    "xessSetContextParameterF",
    "xessSetLoggingCallback",
    "xessStartDump",
    "xessTrinityCreateContext",
    "xessTrinityGetRequiredDeviceExtensions",
    "xessTrinityGetRequiredDeviceFeatures",
    "xessTrinityGetRequiredInstanceExtensions",
    "xessVKAILGetDecision",
    "xessVKBuildPipelines",
    "xessVKCreateContext",
    "xessVKExecute",
    "xessVKGetInitParams",
    "xessVKGetRequiredDeviceExtensions",
    "xessVKGetRequiredDeviceFeatures",
    "xessVKGetRequiredInstanceExtensions",
    "xessVKGetResourcesToDump",
    "xessVKInit",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("vesta_xess_forward.def");
    let mut def = String::from("LIBRARY amd_fidelityfx_vk.dll\nEXPORTS\n");
    for n in XESS_FORWARDS {
        def.push_str(&format!("  {}=libxess_orig.{}\n", n, n));
    }
    std::fs::write(&out, def).unwrap();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if env == "msvc" {
        // link.exe may resolve the forward target module at link time: an empty placeholder is enough
        std::fs::write(out.parent().unwrap().join("libxess_orig.dll"), b"").unwrap();
        println!("cargo:rustc-cdylib-link-arg=/DEF:{}", out.display());
        println!("cargo:rustc-cdylib-link-arg=/LIBPATH:{}", out.parent().unwrap().display());
    } else {
        println!("cargo:rustc-cdylib-link-arg={}", out.display());
    }
}
