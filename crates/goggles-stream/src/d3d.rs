//! The one D3D11 device that capture, conversion and the encoder share, so frames never leave the GPU.
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory6,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::core::Interface;

/// Physical pixels everywhere (per-monitor DPI awareness), WinRT for Graphics.Capture, and a 1 ms
/// timer: waits with a timeout otherwise end on Windows' 15.6 ms tick (repeats came every ~31 ms).
/// Safe to call more than once: later calls fail harmlessly.
pub fn init_process() {
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
}

/// The adapter Windows ranks fastest: the dedicated chip on dual-chip laptops, where the default adapter
/// is often the integrated one (NVENC then can't open, and the encoder is weaker).
fn high_performance_adapter() -> Option<IDXGIAdapter> {
    let adapter: IDXGIAdapter1 =
        unsafe { CreateDXGIFactory1::<IDXGIFactory6>().ok()?.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok()? };
    adapter.cast().ok()
}

pub fn create_device() -> windows::core::Result<ID3D11Device> {
    let adapter = high_performance_adapter();
    // an explicit adapter needs driver type UNKNOWN; without one (old Windows, VMs) Windows' default as before
    let driver: D3D_DRIVER_TYPE = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            driver,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    let device = device.unwrap();
    // Graphics.Capture uses the device from its own threads too
    unsafe {
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    }
    Ok(device)
}

/// Which graphics chip a device is on.
pub struct AdapterInfo {
    /// PCI vendor ID: 0x10DE NVIDIA, 0x1002 AMD, 0x8086 Intel.
    pub vendor: u32,
    pub luid: LUID,
    pub name: String,
}

pub fn adapter_info(device: &ID3D11Device) -> Result<AdapterInfo, String> {
    let desc = unsafe { device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.GetDesc()) }
        .map_err(|e| format!("can't read the graphics adapter: {e}"))?;
    let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    Ok(AdapterInfo { vendor: desc.VendorId, luid: desc.AdapterLuid, name: String::from_utf16_lossy(&desc.Description[..len]) })
}

/// A BGRA texture filled with one colour (test input).
#[cfg(test)]
pub fn cleared_bgra(device: &ID3D11Device, w: u32, h: u32, rgba: [f32; 4]) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    unsafe {
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
        let tex = tex.unwrap();
        let mut rtv = None;
        device.CreateRenderTargetView(&tex, None, Some(&mut rtv)).unwrap();
        device.GetImmediateContext().unwrap().ClearRenderTargetView(&rtv.unwrap(), &rgba);
        tex
    }
}

/// A 1920×1080 BGRA texture of random 64×64 solid-colour blocks, new for each `seed`: encoder test input
/// that changes completely every frame.
#[cfg(test)]
pub fn blocks_bgra(device: &ID3D11Device, seed: u32) -> ID3D11Texture2D {
    blocks_bgra_sized(device, seed, 64)
}

/// As blocks_bgra, with `block`×`block` blocks: small blocks are detailed content that is hard to
/// compress (big keyframes), like a video or a simulator's scenery.
#[cfg(test)]
pub fn blocks_bgra_sized(device: &ID3D11Device, seed: u32, block: usize) -> ID3D11Texture2D {
    let (w, h) = (1920usize, 1080usize);
    let cols = w.div_ceil(block);
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let colours: Vec<[u8; 4]> = (0..cols * h.div_ceil(block))
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let b = state.to_be_bytes(); // the high bytes: an LCG's low bits repeat quickly
            [b[0], b[1], b[2], 255]
        })
        .collect();
    let mut px = Vec::with_capacity(w * h * 4);
    for by in 0..h.div_ceil(block) {
        // one row of blocks, repeated for its pixel rows (per pixel was 40 s for the 120-frame tests)
        let row: Vec<u8> = (0..w).flat_map(|x| colours[by * cols + x / block]).collect();
        for _ in 0..block.min(h - by * block) {
            px.extend_from_slice(&row);
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w as u32,
        Height: h as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr().cast(), SysMemPitch: (w * 4) as u32, SysMemSlicePitch: 0 };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut tex)) }.unwrap();
    tex.unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_is_on_the_high_performance_adapter() {
        // dual-chip laptops: Windows' default adapter is often the integrated chip, where NVENC can't open
        let info = adapter_info(&create_device().unwrap()).unwrap();
        let best: IDXGIAdapter1 = unsafe {
            CreateDXGIFactory1::<IDXGIFactory6>().unwrap().EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).unwrap()
        };
        let want = unsafe { best.GetDesc1() }.unwrap().AdapterLuid;
        assert_eq!((info.luid.LowPart, info.luid.HighPart), (want.LowPart, want.HighPart));
        assert!(!info.name.is_empty());
    }
}
