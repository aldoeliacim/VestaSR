//! Vesta SR: a Vulkan temporal upscaler and FidelityFX API provider, in Rust.
//!
//! The upscaler's passes, shaders, settings and FidelityFX API answers, built as
//! `libamd_fidelityfx_vk.so` on Linux and `amd_fidelityfx_vk.dll` on Windows.
#![allow(non_snake_case)]

pub mod constants;
pub mod ffx;
pub mod frame;
pub mod log;
pub mod platform;
pub mod provider;
pub mod settings;
pub mod shaders;
pub mod types;
pub mod upscaler;

#[cfg(windows)]
pub mod fg;
#[cfg(windows)]
pub mod ngx;
#[cfg(windows)]
pub mod opti_plugin;
#[cfg(windows)]
pub mod overlay;
#[cfg(windows)]
pub mod shaders_dx12;
#[cfg(windows)]
pub mod upscaler_d3d11;
#[cfg(windows)]
pub mod upscaler_d3d12;
#[cfg(windows)]
pub mod xess;
