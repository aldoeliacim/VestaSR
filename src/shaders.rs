//! The upscaler's shaders: the compiled SPIR-V of `shaders/*.hlsl`, embedded as bytes.
//!
//! The `.spv` files are the original's `build/linux/gen/spv_*.h` arrays (`g_spv_*`), byte for byte: the same
//! `dxc` flags (`linux/build.sh`: one descriptor set, b0 / t10-t18 / u20-u23 / s30) and the same variants.

#![allow(clippy::manual_div_ceil)]

/// `shaders/convert.hlsl` (the original's `g_spv_convert`).
pub static SPV_CONVERT: &[u8] = include_bytes!("shaders/convert.spv");
/// `shaders/motion.hlsl` (the original's `g_spv_motion`).
pub static SPV_MOTION: &[u8] = include_bytes!("shaders/motion.spv");
/// `shaders/upscale.hlsl`, history RGB10A2, output rgba16f (the original's `g_spv_upscale_h10_rgba16f`).
pub static SPV_UPSCALE_H10_RGBA16F: &[u8] = include_bytes!("shaders/upscale_h10_rgba16f.spv");
/// `shaders/upscale.hlsl`, history RGB10A2, output rgba8.
pub static SPV_UPSCALE_H10_RGBA8: &[u8] = include_bytes!("shaders/upscale_h10_rgba8.spv");
/// `shaders/upscale.hlsl`, history RGB10A2, output rgb10a2.
pub static SPV_UPSCALE_H10_RGB10A2: &[u8] = include_bytes!("shaders/upscale_h10_rgb10a2.spv");
/// `shaders/upscale.hlsl`, history RGB10A2, output r11g11b10f.
pub static SPV_UPSCALE_H10_R11G11B10F: &[u8] = include_bytes!("shaders/upscale_h10_r11g11b10f.spv");
/// `shaders/upscale.hlsl`, history RGB10A2, output rgba32f.
pub static SPV_UPSCALE_H10_RGBA32F: &[u8] = include_bytes!("shaders/upscale_h10_rgba32f.spv");
/// `shaders/upscale.hlsl`, history RGBA16F, output rgba16f.
pub static SPV_UPSCALE_H16_RGBA16F: &[u8] = include_bytes!("shaders/upscale_h16_rgba16f.spv");
/// `shaders/upscale.hlsl`, history RGBA16F, output rgba8.
pub static SPV_UPSCALE_H16_RGBA8: &[u8] = include_bytes!("shaders/upscale_h16_rgba8.spv");
/// `shaders/upscale.hlsl`, history RGBA16F, output rgb10a2.
pub static SPV_UPSCALE_H16_RGB10A2: &[u8] = include_bytes!("shaders/upscale_h16_rgb10a2.spv");
/// `shaders/upscale.hlsl`, history RGBA16F, output r11g11b10f.
pub static SPV_UPSCALE_H16_R11G11B10F: &[u8] = include_bytes!("shaders/upscale_h16_r11g11b10f.spv");
/// `shaders/upscale.hlsl`, history RGBA16F, output rgba32f.
pub static SPV_UPSCALE_H16_RGBA32F: &[u8] = include_bytes!("shaders/upscale_h16_rgba32f.spv");
/// `shaders/sharpen.hlsl`, output rgba16f.
pub static SPV_SHARPEN_RGBA16F: &[u8] = include_bytes!("shaders/sharpen_rgba16f.spv");
/// `shaders/sharpen.hlsl`, output rgba8.
pub static SPV_SHARPEN_RGBA8: &[u8] = include_bytes!("shaders/sharpen_rgba8.spv");
/// `shaders/sharpen.hlsl`, output rgb10a2.
pub static SPV_SHARPEN_RGB10A2: &[u8] = include_bytes!("shaders/sharpen_rgb10a2.spv");
/// `shaders/sharpen.hlsl`, output r11g11b10f.
pub static SPV_SHARPEN_R11G11B10F: &[u8] = include_bytes!("shaders/sharpen_r11g11b10f.spv");
/// `shaders/sharpen.hlsl`, output rgba32f.
pub static SPV_SHARPEN_RGBA32F: &[u8] = include_bytes!("shaders/sharpen_rgba32f.spv");
/// Relight's prepass: `shaders/aoprep.hlsl`.
pub static SPV_AOPREP: &[u8] = include_bytes!("shaders/aoprep.spv");
/// Relight's filter: `shaders/aofilter.hlsl`.
pub static SPV_AOFILTER: &[u8] = include_bytes!("shaders/aofilter.spv");
/// Relight's main pass (16 x 16): `shaders/aomain.hlsl` with `AO_WG=16`.
pub static SPV_AOMAIN16: &[u8] = include_bytes!("shaders/aomain16.spv");
/// Relight's occluder lookup table: `shaders/aolut.hlsl`.
pub static SPV_AOLUT: &[u8] = include_bytes!("shaders/aolut.spv");
/// Relight's CACAO blur: `shaders/aocacao.hlsl`.
pub static SPV_AOCACAO: &[u8] = include_bytes!("shaders/aocacao.spv");
/// Relight's CACAO blur, two passes in one: `shaders/aocacao.hlsl` with `CACAO_FUSED=1`.
pub static SPV_AOCACAO2: &[u8] = include_bytes!("shaders/aocacao2.spv");
/// Relight's depth mips 1 - 4 in one pass: `shaders/aomipall.hlsl`.
pub static SPV_AOMIPALL: &[u8] = include_bytes!("shaders/aomipall.spv");
/// Relight's curve table: `shaders/aocurve.hlsl`.
pub static SPV_AOCURVE: &[u8] = include_bytes!("shaders/aocurve.spv");
/// Relight's a-trous filter: `shaders/aoatrous.hlsl`.
pub static SPV_AOATROUS: &[u8] = include_bytes!("shaders/aoatrous.spv");
/// Relight's area luma: `shaders/aolocal.hlsl`.
pub static SPV_AOLOCAL: &[u8] = include_bytes!("shaders/aolocal.spv");
/// Relight's temporal smoothing: `shaders/aotemporal.hlsl`.
pub static SPV_AOTEMPORAL: &[u8] = include_bytes!("shaders/aotemporal.spv");
/// Relight's compose: `shaders/aocompose.hlsl`.
pub static SPV_AOCOMPOSE: &[u8] = include_bytes!("shaders/aocompose.spv");

/// The SPIR-V's 32-bit words, as Vulkan's `VkShaderModuleCreateInfo::pCode` reads them: the bytes copied into a
/// vector of words, zero-padded to a whole word (the original's `std::vector<uint32_t> words((c.size + 3) / 4)`).
pub fn words(code: &[u8]) -> Vec<u32> {
    let mut w = vec![0u32; (code.len() + 3) / 4];
    for (i, &b) in code.iter().enumerate() {
        w[i / 4] |= (b as u32) << ((i % 4) * 8);
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn magic(code: &[u8]) -> u32 {
        let w = words(code);
        w[0]
    }

    #[test]
    fn every_shader_is_spirv_with_four_byte_words() {
        let all: [&[u8]; 29] = [
            SPV_CONVERT, SPV_MOTION, SPV_UPSCALE_H10_RGBA16F, SPV_UPSCALE_H10_RGBA8, SPV_UPSCALE_H10_RGB10A2,
            SPV_UPSCALE_H10_R11G11B10F, SPV_UPSCALE_H10_RGBA32F, SPV_UPSCALE_H16_RGBA16F, SPV_UPSCALE_H16_RGBA8,
            SPV_UPSCALE_H16_RGB10A2, SPV_UPSCALE_H16_R11G11B10F, SPV_UPSCALE_H16_RGBA32F, SPV_SHARPEN_RGBA16F,
            SPV_SHARPEN_RGBA8, SPV_SHARPEN_RGB10A2, SPV_SHARPEN_R11G11B10F, SPV_SHARPEN_RGBA32F, SPV_AOPREP,
            SPV_AOFILTER, SPV_AOMAIN16, SPV_AOLUT, SPV_AOCACAO, SPV_AOCACAO2, SPV_AOMIPALL, SPV_AOCURVE, SPV_AOATROUS,
            SPV_AOLOCAL, SPV_AOTEMPORAL, SPV_AOCOMPOSE,
        ];
        for code in all {
            assert!(code.len() > 4 && code.len() % 4 == 0);
            assert_eq!(magic(code), 0x0723_0203, "SPIR-V magic");
            assert_eq!(words(code).len(), code.len() / 4);
        }
    }
}
