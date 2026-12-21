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

fn vctool(name: &str) -> Option<PathBuf> {
    let vswhere = std::path::Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.exists() {
        return None;
    }
    let out = std::process::Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-find",
            &format!(r"VC\Tools\MSVC\**\bin\Hostx64\x64\{name}"),
        ])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let p = s.lines().next()?.trim().to_string();
    if p.is_empty() {
        None
    } else {
        Some(PathBuf::from(p))
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let outdir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let def = outdir.join("vesta_xess_forward.def");
    let mut s = String::from("EXPORTS\n");
    for (i, n) in XESS_FORWARDS.iter().enumerate() {
        s.push_str(&format!("  {} = libxess_orig.dll.{} @{}\n", n, n, i + 1));
    }
    std::fs::write(&def, s).unwrap();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if env == "msvc" {
        // link.exe looks the forwarded name up: an import library of libxess_orig.dll (made with the
        // MSVC lib.exe, from a .def of the same names and ordinals) gives it the symbols.
        println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def.display());
        if let Some(libexe) = vctool("lib.exe") {
            let impl_def = outdir.join("libxess_orig_impl.def");
            let impl_lib = outdir.join("libxess_orig_impl.lib");
            let mut s = String::from("LIBRARY libxess_orig.dll\nEXPORTS\n");
            for (i, n) in XESS_FORWARDS.iter().enumerate() {
                s.push_str(&format!("  {} @{}\n", n, i + 1));
            }
            std::fs::write(&impl_def, s).unwrap();
            let ok = std::process::Command::new(&libexe)
                .args([
                    "/nologo",
                    "/machine:x64",
                    &format!("/def:{}", impl_def.display()),
                    &format!("/out:{}", impl_lib.display()),
                ])
                .status()
                .map(|st| st.success())
                .unwrap_or(false);
            if ok {
                println!("cargo:rustc-cdylib-link-arg={}", impl_lib.display());
            }
        }
    } else {
        println!("cargo:rustc-cdylib-link-arg={}", def.display());
    }
}
