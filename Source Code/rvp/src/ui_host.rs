use std::fs;
use std::io;
use std::path::Path;

use rust_video_player::PlayerState;
use windows::core::{Interface, Result as WinResult};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_MAP_OPTIONS_READ,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, IDXGISwapChain2, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};

use crate::engine::RawVideoFrame;
use crate::ui_api::{PaintCx, PaintResult, Ui, UiData};

const TRANSPARENT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

/// Owns the D3D11 + DXGI composition swap chain + Direct2D device context + DirectWrite factory
/// + DirectComposition visual tree bound topmost over the video child HWND.
pub struct UiHost {
    _d3d_device: ID3D11Device,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    swap_chain: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    thumb_bmps: Option<(u32, u32, ID2D1Bitmap1, ID2D1Bitmap1)>,
    thumb_video_bmp: Option<(u64, ID2D1Bitmap1)>,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    frame_wait_handle: HANDLE,
    has_frame_token: bool,
    need_dcomp_commit: bool,
    width_px: u32,
    height_px: u32,
    dpi: f32,
}

impl UiHost {
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> WinResult<Self> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi = dpi.max(96.0);

        let d3d_device = create_d3d11_device()?;
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let dxgi_adapter = unsafe { dxgi_device.GetAdapter()? };
        let dxgi_factory: IDXGIFactory2 = unsafe { dxgi_adapter.GetParent()? };

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };

        let swap_chain = unsafe { dxgi_factory.CreateSwapChainForComposition(&d3d_device, &desc, None)? };

        let frame_wait_handle = match swap_chain.cast::<IDXGISwapChain2>() {
            Ok(sc2) => {
                unsafe {
                    let _ = sc2.SetMaximumFrameLatency(1);
                    sc2.GetFrameLatencyWaitableObject()
                }
            }
            Err(_) => HANDLE::default(),
        };

        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        let d2d = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        // Bind DirectComposition target topmost over the child video HWND on the same parent HWND.
        let dcomp_device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
        let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
        unsafe {
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;
        }

        let mut host = Self {
            _d3d_device: d3d_device,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d,
            dwrite,
            swap_chain,
            target_bitmap: None,
            thumb_bmps: None,
            thumb_video_bmp: None,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            frame_wait_handle,
            has_frame_token: false,
            need_dcomp_commit: false,
            width_px: w,
            height_px: h,
            dpi,
        };
        host.bind_backbuffer()?;
        Ok(host)
    }

    #[allow(dead_code)]
    pub fn dpi(&self) -> f32 {
        self.dpi
    }

    pub fn width_dip(&self) -> f32 {
        self.width_px as f32 * 96.0 / self.dpi
    }

    pub fn height_dip(&self) -> f32 {
        self.height_px as f32 * 96.0 / self.dpi
    }

    pub fn frame_wait_handle(&self) -> Option<HANDLE> {
        if self.frame_wait_handle.is_invalid() || self.frame_wait_handle.0.is_null() {
            None
        } else {
            Some(self.frame_wait_handle)
        }
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.width_px, self.height_px)
    }

    /// Non-blocking attempt to acquire the DXGI frame-latency semaphore token so at most one
    /// frame is painted per display refresh (with 0 ms latency for the first frame after idle).
    pub fn try_take_frame_token(&mut self) -> bool {
        if self.has_frame_token {
            return true;
        }
        let Some(h) = self.frame_wait_handle() else {
            return true;
        };
        let ready = unsafe { WaitForSingleObject(h, 0) == WAIT_OBJECT_0 };
        if ready {
            self.has_frame_token = true;
        }
        ready
    }

    /// Record that `MsgWaitForMultipleObjectsEx` already consumed the frame-latency semaphore token.
    pub fn note_frame_token_signaled(&mut self) {
        self.has_frame_token = true;
    }

    pub fn set_dpi(&mut self, dpi: f32) -> WinResult<()> {
        let dpi = dpi.max(96.0);
        if (self.dpi - dpi).abs() < 0.01 {
            return Ok(());
        }
        self.dpi = dpi;
        self.thumb_bmps = None;
        self.bind_backbuffer()
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: f32) -> WinResult<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dpi = dpi.max(96.0);
        if w == self.width_px && h == self.height_px && (dpi - self.dpi).abs() < 0.01 {
            return Ok(());
        }

        unsafe {
            self.d2d.SetTarget(None);
        }
        self.target_bitmap = None;

        unsafe {
            self.swap_chain.ResizeBuffers(
                0,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
            )?;
        }

        self.width_px = w;
        self.height_px = h;
        self.dpi = dpi;
        self.thumb_bmps = None;
        self.bind_backbuffer()?;
        // Defer DirectComposition Commit until after the next Present so DWM never composes an
        // unpainted backbuffer and only one DWM commit runs per resize frame.
        self.need_dcomp_commit = true;
        Ok(())
    }

    /// Paint a single UI frame into the composition swap chain and commit to DirectComposition.
    pub fn render_frame(
        &mut self,
        ui: &mut dyn Ui,
        st: &PlayerState,
        data: UiData<'_>,
        now: f64,
        vsync: bool,
    ) -> WinResult<PaintResult> {
        if self.target_bitmap.is_none() {
            self.bind_backbuffer()?;
        }

        let width_dip = self.width_dip();
        let height_dip = self.height_dip();

        unsafe {
            self.d2d.SetDpi(self.dpi, self.dpi);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&TRANSPARENT));
        }

        let mut cx = PaintCx {
            d2d: &self.d2d,
            dwrite: &self.dwrite,
            width: width_dip,
            height: height_dip,
            dpi: self.dpi,
            data,
        };
        let result = ui.paint(&mut cx, st, now);

        unsafe {
            self.d2d.EndDraw(None, None)?;
        }

        // Keep the frame-latency waitable semaphore balanced even for synchronous paints
        // (e.g., WM_SIZE during drag-resize) that bypass the main loop's wait.
        if !self.has_frame_token {
            if let Some(h) = self.frame_wait_handle() {
                unsafe {
                    let _ = WaitForSingleObject(h, 0);
                }
            }
        }
        self.has_frame_token = false;

        unsafe {
            let sync = if vsync { 1 } else { 0 };
            self.swap_chain.Present(sync, DXGI_PRESENT(0)).ok()?;
            if self.need_dcomp_commit {
                self.need_dcomp_commit = false;
                let _ = self.dcomp_device.Commit();
            }
        }

        Ok(result)
    }

    /// Render ONLY the current UI frame into an offscreen Direct2D bitmap and write a PNG file.
    /// Works even when the window is hidden (`--hidden`).
    pub fn render_to_png(
        &mut self,
        out_path: &Path,
        ui: &mut dyn Ui,
        st: &PlayerState,
        data: UiData<'_>,
        now: f64,
    ) -> Result<(), String> {
        let w = self.width_px.max(1);
        let h = self.height_px.max(1);
        let size = D2D_SIZE_U {
            width: w,
            height: h,
        };
        let pixel_format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };

        let gpu_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let gpu_bmp: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmap(size, None, 0, &gpu_props)
                .map_err(|e| format!("CreateBitmap(target) failed: {e}"))?
        };

        let cpu_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let cpu_bmp: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmap(size, None, 0, &cpu_props)
                .map_err(|e| format!("CreateBitmap(cpu) failed: {e}"))?
        };

        let width_dip = self.width_dip();
        let height_dip = self.height_dip();

        let draw_res = (|| -> WinResult<()> {
            unsafe {
                self.d2d.SetTarget(&gpu_bmp);
                self.d2d.SetDpi(self.dpi, self.dpi);
                self.d2d.BeginDraw();
                self.d2d.Clear(Some(&TRANSPARENT));
            }
            let mut cx = PaintCx {
                d2d: &self.d2d,
                dwrite: &self.dwrite,
                width: width_dip,
                height: height_dip,
                dpi: self.dpi,
                data,
            };
            let _ = ui.paint(&mut cx, st, now);
            unsafe { self.d2d.EndDraw(None, None) }
        })();

        // Always restore the swap-chain backbuffer target.
        unsafe {
            if let Some(ref back) = self.target_bitmap {
                self.d2d.SetTarget(back);
            } else {
                self.d2d.SetTarget(None);
            }
        }

        draw_res.map_err(|e| format!("Offscreen UI draw failed: {e}"))?;

        unsafe {
            cpu_bmp
                .CopyFromBitmap(None, &gpu_bmp, None)
                .map_err(|e| format!("CopyFromBitmap failed: {e}"))?;
        }

        let mapped = unsafe {
            cpu_bmp
                .Map(D2D1_MAP_OPTIONS_READ)
                .map_err(|e| format!("Map failed: {e}"))?
        };

        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let pitch = mapped.pitch as usize;
        unsafe {
            for y in 0..(h as usize) {
                let src_row = std::slice::from_raw_parts(mapped.bits.add(y * pitch), (w as usize) * 4);
                let dst_row = &mut rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
                for x in 0..(w as usize) {
                    let b = src_row[x * 4];
                    let g = src_row[x * 4 + 1];
                    let r = src_row[x * 4 + 2];
                    let a = src_row[x * 4 + 3];
                    // Unpremultiply BGRA -> straight RGBA for PNG.
                    if a == 0 {
                        dst_row[x * 4] = 0;
                        dst_row[x * 4 + 1] = 0;
                        dst_row[x * 4 + 2] = 0;
                        dst_row[x * 4 + 3] = 0;
                    } else if a == 255 {
                        dst_row[x * 4] = r;
                        dst_row[x * 4 + 1] = g;
                        dst_row[x * 4 + 2] = b;
                        dst_row[x * 4 + 3] = 255;
                    } else {
                        let a32 = a as u32;
                        dst_row[x * 4] = (((r as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                        dst_row[x * 4 + 1] = (((g as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                        dst_row[x * 4 + 2] = (((b as u32) * 255 + a32 / 2) / a32).min(255) as u8;
                        dst_row[x * 4 + 3] = a;
                    }
                }
            }
            let _ = cpu_bmp.Unmap();
        }

        write_rgba_png(out_path, w, h, &rgba).map_err(|e| format!("PNG write failed: {e}"))
    }

    /// Release cached offscreen bitmaps used for iconic taskbar thumbnails.
    pub fn clear_thumb_cache(&mut self) {
        self.thumb_bmps = None;
        self.thumb_video_bmp = None;
    }

    /// Render the current UI frame scaled into `out_w x out_h` pixels over an opaque `bg_rgb`
    /// (`0x00RRGGBB`) background (and optional contain-fitted video frame underneath) and return
    /// a 32-bit premultiplied BGRA top-down DIB section.
    /// Caller owns the returned `HBITMAP` and must free it with `DeleteObject`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_dib(
        &mut self,
        out_w: u32,
        out_h: u32,
        bg_rgb: u32,
        video_frame: Option<(u64, &RawVideoFrame)>,
        ui: &mut dyn Ui,
        st: &PlayerState,
        data: UiData<'_>,
        now: f64,
    ) -> Result<HBITMAP, String> {
        let w = out_w.max(1);
        let h = out_h.max(1);
        let (gpu_bmp, cpu_bmp) = self.acquire_offscreen_pair(w, h)?;
        let video_bmp = match video_frame {
            Some((id, frame)) => self
                .acquire_thumb_video_bmp(id, frame)
                .map(|b| (b, frame.width, frame.height)),
            None => {
                self.thumb_video_bmp = None;
                None
            }
        };

        let bg = D2D1_COLOR_F {
            r: ((bg_rgb >> 16) & 0xFF) as f32 / 255.0,
            g: ((bg_rgb >> 8) & 0xFF) as f32 / 255.0,
            b: (bg_rgb & 0xFF) as f32 / 255.0,
            a: 1.0,
        };
        let width_dip = self.width_dip();
        let height_dip = self.height_dip();
        let sx = w as f32 / self.width_px.max(1) as f32;
        let sy = h as f32 / self.height_px.max(1) as f32;
        let mut identity_xf = D2D1_BRUSH_PROPERTIES::default().transform;
        identity_xf.M11 = 1.0;
        identity_xf.M22 = 1.0;
        let mut scale_xf = D2D1_BRUSH_PROPERTIES::default().transform;
        scale_xf.M11 = sx;
        scale_xf.M12 = 0.0;
        scale_xf.M21 = 0.0;
        scale_xf.M22 = sy;
        scale_xf.M31 = 0.0;
        scale_xf.M32 = 0.0;

        let mut prev_xf = D2D1_BRUSH_PROPERTIES::default().transform;
        unsafe {
            self.d2d.GetTransform(&mut prev_xf);
        }

        let draw_res = (|| -> WinResult<()> {
            unsafe {
                self.d2d.SetTarget(&gpu_bmp);
                self.d2d.BeginDraw();
                self.d2d.Clear(Some(&bg));
                if let Some((ref vbmp, fw, fh)) = video_bmp {
                    if let Some((left, top, right, bottom)) = fit_frame_contain(fw, fh, w, h) {
                        self.d2d.SetDpi(96.0, 96.0);
                        self.d2d.SetTransform(&identity_xf);
                        let dst = D2D_RECT_F {
                            left,
                            top,
                            right,
                            bottom,
                        };
                        self.d2d.DrawBitmap(
                            vbmp,
                            Some(&dst),
                            1.0,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                    }
                }
                self.d2d.SetDpi(self.dpi, self.dpi);
                self.d2d.SetTransform(&scale_xf);
            }
            let mut cx = PaintCx {
                d2d: &self.d2d,
                dwrite: &self.dwrite,
                width: width_dip,
                height: height_dip,
                dpi: self.dpi,
                data,
            };
            let _ = ui.paint(&mut cx, st, now);
            unsafe { self.d2d.EndDraw(None, None) }
        })();

        // Always restore transform, DPI, and the swap-chain backbuffer target.
        unsafe {
            self.d2d.SetTransform(&prev_xf);
            self.d2d.SetDpi(self.dpi, self.dpi);
            if let Some(ref back) = self.target_bitmap {
                self.d2d.SetTarget(back);
            } else {
                self.d2d.SetTarget(None);
            }
        }

        draw_res.map_err(|e| format!("Offscreen DIB draw failed: {e}"))?;

        unsafe {
            cpu_bmp
                .CopyFromBitmap(None, &gpu_bmp, None)
                .map_err(|e| format!("CopyFromBitmap failed: {e}"))?;
        }

        let mapped = unsafe {
            cpu_bmp
                .Map(D2D1_MAP_OPTIONS_READ)
                .map_err(|e| format!("Map failed: {e}"))?
        };

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
        let hbmp = match hbmp {
            Ok(b) if !bits.is_null() => b,
            Ok(b) => {
                unsafe {
                    let _ = DeleteObject(b.into());
                    let _ = cpu_bmp.Unmap();
                }
                return Err("CreateDIBSection returned null bits".into());
            }
            Err(e) => {
                unsafe {
                    let _ = cpu_bmp.Unmap();
                }
                return Err(format!("CreateDIBSection failed: {e}"));
            }
        };

        let row_bytes = (w as usize) * 4;
        let pitch = mapped.pitch as usize;
        unsafe {
            let dst_base = bits.cast::<u8>();
            for y in 0..(h as usize) {
                std::ptr::copy_nonoverlapping(
                    mapped.bits.add(y * pitch),
                    dst_base.add(y * row_bytes),
                    row_bytes,
                );
            }
            let _ = cpu_bmp.Unmap();
        }
        Ok(hbmp)
    }

    fn acquire_thumb_video_bmp(&mut self, id: u64, frame: &RawVideoFrame) -> Option<ID2D1Bitmap1> {
        if let Some((cached_id, ref bmp)) = self.thumb_video_bmp {
            if cached_id == id {
                return Some(bmp.clone());
            }
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        let bmp = unsafe {
            self.d2d.CreateBitmap(
                D2D_SIZE_U {
                    width: frame.width,
                    height: frame.height,
                },
                Some(frame.data.as_ptr().cast()),
                frame.stride,
                &props,
            )
        }
        .ok()?;
        self.thumb_video_bmp = Some((id, bmp.clone()));
        Some(bmp)
    }

    fn acquire_offscreen_pair(&mut self, w: u32, h: u32) -> Result<(ID2D1Bitmap1, ID2D1Bitmap1), String> {
        let cacheable = (w as u64) * (h as u64) <= 512 * 512;
        if cacheable {
            if let Some((cw, ch, ref gpu, ref cpu)) = self.thumb_bmps {
                if cw == w && ch == h {
                    return Ok((gpu.clone(), cpu.clone()));
                }
            }
        }
        let size = D2D_SIZE_U { width: w, height: h };
        let pixel_format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };
        let gpu_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let gpu: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmap(size, None, 0, &gpu_props)
                .map_err(|e| format!("CreateBitmap(target) failed: {e}"))?
        };
        let cpu_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let cpu: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmap(size, None, 0, &cpu_props)
                .map_err(|e| format!("CreateBitmap(cpu) failed: {e}"))?
        };
        if cacheable {
            self.thumb_bmps = Some((w, h, gpu.clone(), cpu.clone()));
        }
        Ok((gpu, cpu))
    }

    fn bind_backbuffer(&mut self) -> WinResult<()> {
        unsafe {
            self.d2d.SetTarget(None);
        }
        self.target_bitmap = None;

        let surface: IDXGISurface = unsafe { self.swap_chain.GetBuffer(0)? };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let bmp = unsafe { self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
        unsafe {
            self.d2d.SetTarget(&bmp);
            self.d2d.SetDpi(self.dpi, self.dpi);
        }
        self.target_bitmap = Some(bmp);
        Ok(())
    }
}

impl Drop for UiHost {
    fn drop(&mut self) {
        unsafe {
            self.d2d.SetTarget(None);
        }
        self.target_bitmap = None;
        self.thumb_bmps = None;
        self.thumb_video_bmp = None;
        if !self.frame_wait_handle.is_invalid() && !self.frame_wait_handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.frame_wait_handle);
            }
            self.frame_wait_handle = HANDLE::default();
        }
    }
}

fn create_d3d11_device() -> WinResult<ID3D11Device> {
    let feature_levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];

    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Option<ID3D11Device> = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        if res.is_ok() {
            if let Some(dev) = device {
                return Ok(dev);
            }
        }
    }

    // Re-run WARP to propagate the exact error code if both failed.
    let mut device: Option<ID3D11Device> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    Ok(device.unwrap())
}

/// Minimal dependency-free RGBA PNG writer using RFC-1950/1951 stored DEFLATE blocks.
pub fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let bytes = encode_rgba_png(width, height, rgba);
    fs::write(path, bytes)
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0u8); // Filter type 0 (None)
        let start = y * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    // Zlib stream with stored (uncompressed) DEFLATE blocks.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);

    let mut offset = 0usize;
    let total = raw.len();
    loop {
        let remaining = total.saturating_sub(offset);
        let chunk_len = remaining.min(65535);
        let is_final = offset + chunk_len >= total;
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = chunk_len as u16;
        let nlen16 = !len16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&nlen16.to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
        if is_final {
            break;
        }
    }

    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut out = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit depth
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    push_png_chunk(&mut out, *b"IHDR", &ihdr);
    push_png_chunk(&mut out, *b"IDAT", &zlib);
    push_png_chunk(&mut out, *b"IEND", &[]);
    out
}

fn push_png_chunk(out: &mut Vec<u8>, tag: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&tag);
    out.extend_from_slice(data);
    let crc = crc32_chunks(&[&tag, data]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32_chunks(parts: &[&[u8]]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &part in parts {
        for &b in part {
            crc ^= b as u32;
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
    }
    !crc
}

/// Centered `(left, top, right, bottom)` pixel rectangle fitting `src_w x src_h` inside
/// `dst_w x dst_h` while preserving aspect ratio (contain, letterbox/pillarbox).
/// Returns `None` if any dimension is zero.
pub fn fit_frame_contain(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<(f32, f32, f32, f32)> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let (sw, sh) = (src_w as f64, src_h as f64);
    let (dw, dh) = (dst_w as f64, dst_h as f64);
    let scale = (dw / sw).min(dh / sh);
    let fw = sw * scale;
    let fh = sh * scale;
    let left = ((dw - fw) * 0.5) as f32;
    let top = ((dh - fh) * 0.5) as f32;
    Some((left, top, (left as f64 + fw) as f32, (top as f64 + fh) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_frame_contain_letterboxes_and_pillarboxes() {
        let eq = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
            (a.0 - b.0).abs() < 1e-3
                && (a.1 - b.1).abs() < 1e-3
                && (a.2 - b.2).abs() < 1e-3
                && (a.3 - b.3).abs() < 1e-3
        };
        // Exact match.
        assert!(eq(fit_frame_contain(1920, 1080, 320, 180).unwrap(), (0.0, 0.0, 320.0, 180.0)));
        // Ultrawide in 16:9 -> letterboxed top and bottom.
        assert!(eq(fit_frame_contain(2560, 1080, 320, 180).unwrap(), (0.0, 22.5, 320.0, 157.5)));
        // Portrait 9:16 in 16:9 -> pillarboxed left and right.
        assert!(eq(fit_frame_contain(1080, 1920, 320, 180).unwrap(), (109.375, 0.0, 210.625, 180.0)));
        // Any zero dimension returns None.
        assert_eq!(fit_frame_contain(0, 1080, 320, 180), None);
        assert_eq!(fit_frame_contain(1920, 0, 320, 180), None);
        assert_eq!(fit_frame_contain(1920, 1080, 0, 180), None);
        assert_eq!(fit_frame_contain(1920, 1080, 320, 0), None);
    }

    #[test]
    fn encodes_valid_png_header_and_iend() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128];
        let png = encode_rgba_png(2, 1, &rgba);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        // IEND chunk is always the final 12 bytes with fixed CRC 0xAE426082.
        let tail = &png[png.len() - 12..];
        assert_eq!(tail, &[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    }
}
