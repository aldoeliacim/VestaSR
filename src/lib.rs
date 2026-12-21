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
