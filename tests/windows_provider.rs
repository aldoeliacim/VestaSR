//! Exercise the built DLL, not a statically linked copy. Place the release DLL and
//! `[vesta] frame_gen=1` in vestasr/ beside the test executable. Run each ignored
//! test in a separate process; the Windows provider is initialized once.
#![cfg(windows)]

use amd_fidelityfx_vk::ffx::*;
use libloading::Library;
use std::ptr::{null, null_mut};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;

fn header(kind: u64) -> ffxApiHeader {
    ffxApiHeader {
        type_: kind,
        pNext: null_mut(),
    }
}

#[test]
#[ignore = "needs the release DLL and vesta.ini in a private subfolder"]
fn isolated_provider_reads_its_own_frame_generation_setting() {
    check_versions(true);
}

#[test]
#[ignore = "needs the release DLL alone in a private subfolder"]
fn frame_generation_is_opt_in() {
    check_versions(false);
}

fn check_versions(enabled: bool) {
    let folder = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("vestasr");
    assert_eq!(folder.join("vesta.ini").is_file(), enabled);
    unsafe {
        let lib = Library::new(folder.join("amd_fidelityfx_vk.dll")).unwrap();
        let query = lib
            .get::<unsafe extern "C" fn(*mut ffxContext, *mut ffxApiHeader) -> u32>(b"ffxQuery")
            .unwrap();
        let (mut count, mut id) = (0, 0);
        let mut q = ffxQueryDescGetVersions {
            header: header(FFX_API_QUERY_DESC_TYPE_GET_VERSIONS),
            createDescType: FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION,
            device: null_mut(),
            outputCount: &mut count,
            versionIds: null_mut(),
            versionNames: null_mut(),
        };
        if !enabled {
            assert_eq!(query(null_mut(), &mut q.header), FFX_API_RETURN_NO_PROVIDER);
            assert_eq!(count, 0);
            q.createDescType = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
        }
        assert_eq!(query(null_mut(), &mut q.header), FFX_API_RETURN_OK);
        assert_eq!(count, 1);
        q.versionIds = &mut id;
        assert_eq!(query(null_mut(), &mut q.header), FFX_API_RETURN_OK);
        assert_eq!(id, 0x0056455354410002);
    }
}

#[test]
#[ignore = "needs the release DLL, D3D12, a desktop and the default menu"]
fn first_direct_submission_after_upscaler_creation() {
    let path = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("vestasr/amd_fidelityfx_vk.dll");
    unsafe {
        let lib = Library::new(path).unwrap();
        let create = lib
            .get::<unsafe extern "C" fn(
                *mut ffxContext,
                *mut ffxApiHeader,
                *const ffxAllocationCallbacks,
            ) -> u32>(b"ffxCreateContext")
            .unwrap();
        let destroy = lib
            .get::<unsafe extern "C" fn(*mut ffxContext, *const ffxAllocationCallbacks) -> u32>(
                b"ffxDestroyContext",
            )
            .unwrap();
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let device = device.unwrap();
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind,
                ..Default::default()
            })
            .unwrap();
        let mut backend = ffxCreateBackendDX12Desc {
            header: header(FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12),
            device: device.as_raw(),
        };
        let mut desc = ffxCreateContextDescUpscale {
            header: header(FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE),
            flags: 0,
            maxRenderSize: FfxApiDimensions2D {
                width: 640,
                height: 360,
            },
            maxUpscaleSize: FfxApiDimensions2D {
                width: 1280,
                height: 720,
            },
            fpMessage: None,
        };
        desc.header.pNext = &mut backend.header;
        let mut context = null_mut();
        assert_eq!(
            create(&mut context, &mut desc.header, null()),
            FFX_API_RETURN_OK
        );
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &alloc, None).unwrap();
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, Default::default()).unwrap();
        device.GetDeviceRemovedReason().unwrap();
        assert_eq!(destroy(&mut context, null()), FFX_API_RETURN_OK);
    }
}
