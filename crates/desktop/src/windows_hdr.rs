use super::*;
use std::{
    cell::{Cell, OnceCell},
    sync::OnceLock,
};
use windows::{
    core::s,
    Win32::{
        Devices::Display::*,
        Foundation::ERROR_SUCCESS,
        Graphics::{
            Direct3D::{
                Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3},
                ID3DBlob, D3D_DRIVER_TYPE_WARP,
            },
            Dxgi::Common::{
                DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32_UINT, DXGI_FORMAT_R32_UINT,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            },
        },
    },
};

/// Video uses tight P010. Animations use unpadded, interleaved RGB16 in
/// native byte order. Both encode PQ BT.2020. The optional SDR copy is RGBA8.
#[derive(Default)]
pub struct HdrFrame {
    pub width: u32,
    pub height: u32,
    pub raw: Vec<u16>,
    pub sdr: Vec<u8>,
}

pub struct HdrLiveSource {
    session: CaptureSession<Converter>,
    source: Source,
    region: Option<[u32; 4]>,
}

/// A CPU-composited scene has no WGC item of its own. Keep the input
/// texture and shader view across frames, including overlay-only updates.
pub struct HdrRenderer {
    context: ID3D11DeviceContext,
    input: SampledTexture,
    converter: Converter,
}

impl HdrRenderer {
    pub fn new(
        width: u32,
        height: u32,
        visible_width: u32,
        visible_height: u32,
        sdr: Option<u8>,
        animation: bool,
    ) -> Result<Self, CaptureError> {
        let device = d3d_device(None, D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| d3d_device(None, D3D_DRIVER_TYPE_WARP))?;
        Self::on_device(
            &device,
            [width, height],
            [visible_width, visible_height],
            sdr,
            animation,
        )
    }

    fn on_device(
        device: &ID3D11Device,
        [width, height]: [u32; 2],
        visible: [u32; 2],
        sdr: Option<u8>,
        animation: bool,
    ) -> Result<Self, CaptureError> {
        let area = Bounds::new(0, 0, width, height)?;
        check_size(visible[0], visible[1])?;
        let layout = if animation {
            Layout::Rgb16
        } else {
            Layout::P010
        };
        let converter = Converter::new(device, area, visible, sdr, 80. / 203., layout)?;
        let input = SampledTexture::new(device, [width, height], DXGI_FORMAT_R16G16B16A16_FLOAT)?;
        converter.bindings(&input.texture)?;
        Ok(Self {
            context: unsafe { device.GetImmediateContext().map_err(error)? },
            input,
            converter,
        })
    }

    /// Upload tightly packed RGBA binary16 scRGB. One linear unit equals
    /// 80 nits. The scene uses 203 nits for its SDR layers and overlays.
    pub fn upload(&self, pixels: &[u16]) -> Result<(), CaptureError> {
        let [width, height] = self.converter.params.extent;
        if pixels.len() != width as usize * height as usize * 4 {
            return Err(error(tr!(hdr_scene_invalid_dimensions)));
        }
        unsafe {
            self.context.UpdateSubresource(
                &self.input.texture,
                0,
                None,
                pixels.as_ptr().cast(),
                width * 8,
                0,
            );
        }
        Ok(())
    }

    pub fn prepare_overlay(&self) -> Result<(), CaptureError> {
        self.converter.overlay_shader().map(|_| ())
    }

    pub fn render(
        &self,
        overlay: Option<&[u8]>,
        output: &mut HdrFrame,
    ) -> Result<(), CaptureError> {
        self.converter.update_overlay(&self.context, overlay)?;
        self.render_cached(output)
    }

    pub fn render_cached(&self, output: &mut HdrFrame) -> Result<(), CaptureError> {
        self.converter.dispatch(
            &self.context,
            self.converter.bindings(&self.input.texture)?,
            self.input.view.clone(),
            output,
        )
    }
}

#[derive(Clone, Copy)]
enum Layout {
    P010,
    Rgb16,
}

impl Layout {
    fn dimensions(self, visible: [u32; 2]) -> [u32; 2] {
        match self {
            Self::P010 => visible.map(|v| v.next_multiple_of(2)),
            Self::Rgb16 => visible,
        }
    }
}

fn resolve(
    source: &Source,
    region: Option<[u32; 4]>,
) -> Result<(CaptureItem, HMONITOR), CaptureError> {
    let full = source.bounds()?;
    let bounds = full.crop(region)?;
    let (item, monitor) = match source {
        Source::Window(id) => {
            let monitor =
                unsafe { MonitorFromWindow(HWND(*id as usize as _), MONITOR_DEFAULTTONULL) };
            (
                CaptureItem {
                    id: *id,
                    window: true,
                    region,
                },
                monitor,
            )
        }
        Source::Screen(_) | Source::Desktop(_) => {
            let (id, screen) = if let Source::Screen(selected) = source {
                (selected.id().map_err(error)?, full)
            } else {
                let monitor = Monitor::from_point(bounds.x, bounds.y).map_err(error)?;
                (monitor.id().map_err(error)?, Bounds::screen(&monitor)?)
            };
            if bounds.intersection(screen) != Some(bounds) {
                return Err(error(tr!(hdr_selection_requires_single_display)));
            }
            (
                CaptureItem {
                    id,
                    window: false,
                    region: Some(bounds.relative_to(screen)),
                },
                HMONITOR(id as usize as _),
            )
        }
        Source::Control(_) => return Err(error(tr!(hdr_capture_source_requirements))),
    };
    Ok((item, monitor))
}

pub(crate) fn supports_hdr(target: Target) -> Result<bool, CaptureError> {
    let _dpi = DpiScope::enter();
    let (_, monitor) = resolve(&target.resolve()?, target.region)?;
    Ok(hdr_output(Some(monitor))?.is_some())
}

pub(crate) fn hdr_unavailable() -> CaptureError {
    error(tr!(windows_display_hdr_unavailable))
}

pub(super) fn plan(
    source: &Source,
    region: Option<[u32; 4]>,
) -> Result<Option<(CaptureItem, IDXGIAdapter1, f32)>, CaptureError> {
    let (item, monitor) = resolve(source, region)?;
    Ok(hdr_output(Some(monitor))?
        .map(|(adapter, name)| (item, adapter, sdr_scale(&name).unwrap_or(1.))))
}

impl HdrLiveSource {
    pub fn open(
        target: Target,
        fps: u32,
        visible_width: u32,
        visible_height: u32,
        sdr: Option<u8>,
    ) -> Result<Self, CaptureError> {
        Self::start(
            target,
            fps,
            [visible_width, visible_height],
            sdr,
            Layout::P010,
        )
    }

    /// Preserve full chroma and odd dimensions for lossless HDR animation.
    pub fn open_animation(
        target: Target,
        fps: u32,
        visible_width: u32,
        visible_height: u32,
        sdr: Option<u8>,
    ) -> Result<Self, CaptureError> {
        Self::start(
            target,
            fps,
            [visible_width, visible_height],
            sdr,
            Layout::Rgb16,
        )
    }

    fn start(
        target: Target,
        fps: u32,
        visible: [u32; 2],
        sdr: Option<u8>,
        layout: Layout,
    ) -> Result<Self, CaptureError> {
        let _dpi = DpiScope::enter();
        check_size(visible[0], visible[1])?;
        let source = target.resolve()?;
        let (item, adapter, white_scale) =
            plan(&source, target.region)?.ok_or_else(hdr_unavailable)?;
        let session = CaptureSession::start(
            item,
            target.cursor,
            Some(fps),
            Some(&adapter),
            DirectXPixelFormat::R16G16B16A16Float,
            |device, area| Converter::new(device, area, visible, sdr, white_scale, layout),
        )?;
        Ok(Self {
            session,
            source,
            region: target.region,
        })
    }

    /// Wait for a new desktop surface. Rendering uses the latest surface
    /// available at dispatch time, including arrivals during overlay updates.
    pub fn capture(&self, timeout: Duration) -> Result<bool, CaptureError> {
        self.session.latest.changed(timeout)
    }

    /// Compile before the recording clock starts when overlays are expected.
    /// The upload texture stays unallocated until there are pixels to draw.
    pub fn prepare_overlay(&self) -> Result<(), CaptureError> {
        self.session.staging.overlay_shader().map(|_| ())
    }

    /// Replace the straight-alpha sRGB overlay (RGBA8 at output size), or clear it.
    pub fn render(
        &self,
        overlay: Option<&[u8]>,
        output: &mut HdrFrame,
    ) -> Result<(), CaptureError> {
        self.session
            .staging
            .update_overlay(&self.session.context, overlay)?;
        self.render_cached(output)
    }

    /// Composite the previous overlay without another CPU-to-GPU upload.
    pub fn render_cached(&self, output: &mut HdrFrame) -> Result<(), CaptureError> {
        let current = self
            .session
            .latest
            .take(Duration::ZERO)?
            .ok_or_else(|| error(tr!(hdr_capture_no_frame)))?;
        let result = self
            .session
            .surface(&current)
            .and_then(|(texture, bounds)| {
                self.session
                    .staging
                    .convert(&self.session.context, &texture, &bounds, output)
            });
        self.session.latest.retain_for_redraw(current);
        result
    }

    pub fn desktop_origin(&self) -> Result<(i32, i32), CaptureError> {
        let area = self.source.bounds()?.crop(self.region)?;
        Ok((area.x, area.y))
    }
}

// Windows reports SDR white in thousandths of one scRGB unit (80 nits).
fn sdr_scale(device: &[u16]) -> Option<f32> {
    let until_nul = |v: &[u16]| v.iter().position(|&x| x == 0).unwrap_or(v.len());
    let (mut n, mut m) = (0, 0);
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n, &mut m) != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n,
            paths.as_mut_ptr(),
            &mut m,
            modes.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        for path in &paths[..n as usize] {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&raw mut name).cast()) != 0
                || name.viewGdiDeviceName[..until_nul(&name.viewGdiDeviceName)]
                    != device[..until_nul(device)]
            {
                continue;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                SDRWhiteLevel: 0,
            };
            if DisplayConfigGetDeviceInfo((&raw mut level).cast()) == 0 && level.SDRWhiteLevel > 0 {
                return Some(1000. / level.SDRWhiteLevel as f32);
            }
        }
    }
    None
}

fn bytecode(layout: Layout, with_overlay: bool) -> Result<&'static ID3DBlob, CaptureError> {
    static PLAIN: OnceLock<Result<ID3DBlob, String>> = OnceLock::new();
    static COMPOSITE: OnceLock<Result<ID3DBlob, String>> = OnceLock::new();
    static ANIMATION: OnceLock<Result<ID3DBlob, String>> = OnceLock::new();
    static ANIMATION_COMPOSITE: OnceLock<Result<ID3DBlob, String>> = OnceLock::new();
    let (result, entry) = match (layout, with_overlay) {
        (Layout::P010, false) => (&PLAIN, s!("main")),
        (Layout::P010, true) => (&COMPOSITE, s!("composite")),
        (Layout::Rgb16, false) => (&ANIMATION, s!("animation")),
        (Layout::Rgb16, true) => (&ANIMATION_COMPOSITE, s!("animationComposite")),
    };
    result
        .get_or_init(|| {
            let src = include_bytes!("windows_hdr.hlsl");
            let (mut code, mut diagnostic) = (None, None);
            unsafe {
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    None,
                    None,
                    None,
                    entry,
                    s!("cs_5_0"),
                    D3DCOMPILE_OPTIMIZATION_LEVEL3,
                    0,
                    &mut code,
                    Some(&mut diagnostic),
                )
                .map_err(|e| {
                    let Some(msg) = diagnostic else {
                        return e.to_string();
                    };
                    let data = std::slice::from_raw_parts(
                        msg.GetBufferPointer().cast::<u8>(),
                        msg.GetBufferSize(),
                    );
                    String::from_utf8_lossy(data)
                        .trim_end_matches('\0')
                        .to_owned()
                })?;
            }
            Ok(code.unwrap())
        })
        .as_ref()
        .map_err(error)
}

fn create<T>(
    f: impl FnOnce(&mut Option<T>) -> windows::core::Result<()>,
) -> Result<T, CaptureError> {
    let mut value = None;
    f(&mut value).map_err(error)?;
    // Successful D3D11 creation with a non-null out-parameter supplies the interface.
    Ok(value.unwrap())
}

struct Plane {
    render: ID3D11Texture2D,
    readback: ID3D11Texture2D,
    view: ID3D11UnorderedAccessView,
    row_bytes: usize,
    rows: usize,
}

impl Plane {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, CaptureError> {
        Self::packed(
            device,
            width,
            height,
            DXGI_FORMAT_R32_UINT,
            width as usize * 4,
        )
    }

    fn packed(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        row_bytes: usize,
    ) -> Result<Self, CaptureError> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            ..Default::default()
        };
        unsafe {
            let render = create(|v| device.CreateTexture2D(&desc, None, Some(v)))?;
            let view = create(|v| device.CreateUnorderedAccessView(&render, None, Some(v)))?;
            desc.BindFlags = 0;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let readback = create(|v| device.CreateTexture2D(&desc, None, Some(v)))?;
            Ok(Self {
                render,
                readback,
                view,
                row_bytes,
                rows: height as usize,
            })
        }
    }

    fn enqueue(&self, context: &ID3D11DeviceContext) {
        unsafe { context.CopyResource(&self.readback, &self.render) }
    }

    /// T must be u8 or u16. Skip tail padding on partial RGB16 texels.
    unsafe fn read<T>(
        &self,
        context: &ID3D11DeviceContext,
        output: &mut Vec<T>,
    ) -> Result<(), CaptureError> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let len = self.row_bytes * self.rows / size_of::<T>();
        output.clear();
        output.reserve(len);
        unsafe {
            context
                .Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(error)?;
            let pitch = mapped.RowPitch as usize;
            let src = mapped.pData.cast::<u8>();
            let dst = output.as_mut_ptr().cast::<u8>();
            if pitch == self.row_bytes {
                std::ptr::copy_nonoverlapping(src, dst, self.row_bytes * self.rows);
            } else {
                for i in 0..self.rows {
                    std::ptr::copy_nonoverlapping(
                        src.add(i * pitch),
                        dst.add(i * self.row_bytes),
                        self.row_bytes,
                    );
                }
            }
            context.Unmap(&self.readback, 0);
            output.set_len(len);
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    origin: [u32; 2],
    extent: [u32; 2],
    visible: [u32; 2],
    tone: u32,
    white_scale: f32,
}

struct Bindings {
    params: ID3D11Buffer,
    crop: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
}

struct SampledTexture {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

impl SampledTexture {
    fn new(
        device: &ID3D11Device,
        [width, height]: [u32; 2],
        format: DXGI_FORMAT,
    ) -> Result<Self, CaptureError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        unsafe {
            let texture = create(|v| device.CreateTexture2D(&desc, None, Some(v)))?;
            let view = create(|v| device.CreateShaderResourceView(&texture, None, Some(v)))?;
            Ok(Self { texture, view })
        }
    }
}

fn shader(
    device: &ID3D11Device,
    layout: Layout,
    with_overlay: bool,
) -> Result<ID3D11ComputeShader, CaptureError> {
    let code = bytecode(layout, with_overlay)?;
    unsafe {
        let data =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        create(|v| device.CreateComputeShader(data, None, Some(v)))
    }
}

struct Converter {
    device: ID3D11Device,
    layout: Layout,
    shader: ID3D11ComputeShader,
    params: Params,
    bindings: OnceCell<Bindings>,
    hdr: Plane,
    sdr: Option<Plane>,
    overlay_shader: OnceCell<ID3D11ComputeShader>,
    overlay: OnceCell<SampledTexture>,
    overlay_visible: Cell<bool>,
}

impl Converter {
    fn new(
        device: &ID3D11Device,
        area: Bounds,
        visible: [u32; 2],
        sdr: Option<u8>,
        white_scale: f32,
        layout: Layout,
    ) -> Result<Self, CaptureError> {
        let params = Params {
            origin: [area.x as u32, area.y as u32],
            extent: [area.width, area.height],
            visible,
            tone: sdr.map_or(0, |mode| if mode == 0 { 1 } else { 2 }),
            white_scale,
        };
        let [width, height] = layout.dimensions(visible);
        let hdr = match layout {
            Layout::P010 => Plane::new(device, width / 2, height + height / 2)?,
            // Four pixels become three uint2 texels. This keeps the texture
            // within D3D11's width limit even at native 16K resolution.
            Layout::Rgb16 => Plane::packed(
                device,
                (width * 3).div_ceil(4),
                height,
                DXGI_FORMAT_R32G32_UINT,
                width as usize * 6,
            )?,
        };
        Ok(Self {
            device: device.clone(),
            layout,
            shader: shader(device, layout, false)?,
            params,
            bindings: OnceCell::new(),
            hdr,
            sdr: sdr.map(|_| Plane::new(device, width, height)).transpose()?,
            overlay_shader: OnceCell::new(),
            overlay: OnceCell::new(),
            overlay_visible: Cell::new(false),
        })
    }

    fn overlay_shader(&self) -> Result<&ID3D11ComputeShader, CaptureError> {
        if let Some(shader) = self.overlay_shader.get() {
            return Ok(shader);
        }
        let shader = shader(&self.device, self.layout, true)?;
        Ok(self.overlay_shader.get_or_init(|| shader))
    }

    fn update_overlay(
        &self,
        context: &ID3D11DeviceContext,
        rgba: Option<&[u8]>,
    ) -> Result<(), CaptureError> {
        let Some(rgba) = rgba else {
            self.overlay_visible.set(false);
            return Ok(());
        };
        let [width, height] = self.layout.dimensions(self.params.visible);
        if rgba.len() != width as usize * height as usize * 4 {
            return Err(error(tr!(recording_overlay_invalid_size)));
        }
        unsafe {
            let layer = if let Some(layer) = self.overlay.get() {
                layer
            } else {
                // Sampling an sRGB view decodes RGB to linear light, leaving
                // coverage unchanged. No overlay resources exist before use.
                let texture = SampledTexture::new(
                    &self.device,
                    [width, height],
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                )?;
                self.overlay.get_or_init(|| texture)
            };
            context.UpdateSubresource(&layer.texture, 0, None, rgba.as_ptr().cast(), width * 4, 0);
        }
        self.overlay_visible.set(true);
        Ok(())
    }

    fn bindings(&self, frame: &ID3D11Texture2D) -> Result<&Bindings, CaptureError> {
        if let Some(bindings) = self.bindings.get() {
            return Ok(bindings);
        }
        let device = &self.device;
        let mut params = self.params;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            frame.GetDesc(&mut desc);
            // WGC ordinarily exposes a shader-readable texture. On drivers
            // that do not, copy only the selected rectangle into a reusable SRV.
            let crop = if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
                None
            } else {
                params.origin = [0, 0];
                desc.Width = params.extent[0];
                desc.Height = params.extent[1];
                desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
                desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
                desc.MiscFlags = 0;
                let texture = create(|v| device.CreateTexture2D(&desc, None, Some(v)))?;
                let view = create(|v| device.CreateShaderResourceView(&texture, None, Some(v)))?;
                Some((texture, view))
            };
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let initial = D3D11_SUBRESOURCE_DATA {
                pSysMem: (&raw const params).cast(),
                ..Default::default()
            };
            let params = create(|v| device.CreateBuffer(&desc, Some(&initial), Some(v)))?;
            Ok(self.bindings.get_or_init(|| Bindings { params, crop }))
        }
    }

    fn convert(
        &self,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        bounds: &D3D11_BOX,
        output: &mut HdrFrame,
    ) -> Result<(), CaptureError> {
        let bindings = self.bindings(frame)?;
        let source = unsafe {
            if let Some((texture, srv)) = &bindings.crop {
                context.CopySubresourceRegion(texture, 0, 0, 0, 0, frame, 0, Some(bounds));
                srv.clone()
            } else {
                create(|v| self.device.CreateShaderResourceView(frame, None, Some(v)))?
            }
        };
        self.dispatch(context, bindings, source, output)
    }

    fn dispatch(
        &self,
        context: &ID3D11DeviceContext,
        bindings: &Bindings,
        source: ID3D11ShaderResourceView,
        output: &mut HdrFrame,
    ) -> Result<(), CaptureError> {
        let [width, height] = self.layout.dimensions(self.params.visible);
        unsafe {
            let hdr = Some(self.hdr.view.clone());
            let sdr = self.sdr.as_ref().map(|p| p.view.clone());
            let (destinations, block) = match self.layout {
                Layout::P010 => ([hdr, sdr, None], [16, 16]),
                Layout::Rgb16 => ([None, sdr, hdr], [32, 8]),
            };
            let overlay = self.overlay.get().filter(|_| self.overlay_visible.get());
            let shader = if overlay.is_some() {
                self.overlay_shader()?
            } else {
                &self.shader
            };
            context.CSSetShader(shader, None);
            context.CSSetConstantBuffers(0, Some(&[Some(bindings.params.clone())]));
            let inputs = [Some(source), overlay.map(|layer| layer.view.clone())];
            context.CSSetShaderResources(0, Some(&inputs));
            context.CSSetUnorderedAccessViews(0, 3, Some(destinations.as_ptr()), None);
            context.Dispatch(width.div_ceil(block[0]), height.div_ceil(block[1]), 1);
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(0, 3, Some([None, None, None].as_ptr()), None);
            // Queue both copies before waiting on either mapping.
            self.hdr.enqueue(context);
            if let Some(sdr) = &self.sdr {
                sdr.enqueue(context);
            }
            self.hdr.read(context, &mut output.raw)?;
            if let Some(sdr) = &self.sdr {
                sdr.read(context, &mut output.sdr)?;
            } else {
                output.sdr.clear();
            }
        }
        output.width = width;
        output.height = height;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_uploaded_scene(device: &ID3D11Device, animation: bool) {
        let renderer = HdrRenderer::on_device(device, [4, 2], [2, 1], Some(1), animation).unwrap();
        renderer.prepare_overlay().unwrap();
        let black = [0, 0, 0, 0x3c00];
        let white = [0x4000, 0x4000, 0x4000, 0x3c00];
        // The left box averages to 80 nits. An opaque sRGB overlay over the
        // right box must encode at 203 nits in both HDR formats.
        let input = [black, white, black, black].repeat(2);
        renderer.upload(input.as_flattened()).unwrap();
        let overlay = [0, 0, 0, 0, 255, 255, 255, 255].repeat(if animation { 1 } else { 2 });
        let mut output = HdrFrame::default();
        renderer.render(Some(&overlay), &mut output).unwrap();
        assert_eq!(&output.sdr[..8], &[168, 168, 168, 255, 255, 255, 255, 255]);
        if animation {
            assert_eq!((output.width, output.height), (2, 1));
            assert!(output.raw[0].abs_diff(31841) <= 8);
            assert!(output.raw[3].abs_diff(38055) <= 8);
        } else {
            assert_eq!((output.width, output.height), (2, 2));
            assert!((output.raw[0] >> 6).abs_diff(490) <= 1);
            assert!((output.raw[1] >> 6).abs_diff(573) <= 1);
        }
        renderer.upload([black; 8].as_flattened()).unwrap();
        renderer.render_cached(&mut output).unwrap();
        assert_eq!(&output.sdr[..8], &[0, 0, 0, 255, 255, 255, 255, 255]);
        renderer.render(None, &mut output).unwrap();
        assert_eq!(&output.sdr[..8], &[0, 0, 0, 255, 0, 0, 0, 255]);
    }

    #[test]
    #[ignore = "Requires the Windows D3D11 software device"]
    fn warp_converts_sc_rgb_to_p010() {
        let device = d3d_device(None, D3D_DRIVER_TYPE_WARP).unwrap();
        check_uploaded_scene(&device, true);
        check_uploaded_scene(&device, false);
        let context = unsafe { device.GetImmediateContext().unwrap() };
        // Green guards surround a 3x2 crop. Box filtering produces black,
        // 80-nit white (average of black and 160 nits), and 4.0 scRGB red.
        let green = [0u16, 0x3c00, 0, 0x3c00];
        let red = [0x4400, 0, 0, 0x3c00];
        let black = [0, 0, 0, 0x3c00];
        let white = [0x4000, 0x4000, 0x4000, 0x3c00];
        let data = [
            [green; 5],
            [green, black, black, red, green],
            [green, black, white, red, green],
            [green; 5],
        ];
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr().cast(),
            SysMemPitch: 5 * 8,
            ..Default::default()
        };
        let crop = Bounds::new(1, 1, 3, 2).unwrap();
        let bounds = D3D11_BOX {
            left: 1,
            top: 1,
            right: 4,
            bottom: 3,
            front: 0,
            back: 1,
        };
        let mut output = HdrFrame::default();
        for tone in [Some(0), Some(1), None] {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 5,
                Height: 4,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: if tone == Some(1) {
                    D3D11_BIND_RENDER_TARGET
                } else {
                    D3D11_BIND_SHADER_RESOURCE
                }
                .0 as u32,
                ..Default::default()
            };
            let input =
                unsafe { create(|v| device.CreateTexture2D(&desc, Some(&initial), Some(v))) }
                    .unwrap();
            let white_scale = if tone.is_none() { 0.5 } else { 1. };
            let converter =
                Converter::new(&device, crop, [3, 1], tone, white_scale, Layout::P010).unwrap();
            converter
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            assert_eq!((output.width, output.height), (4, 2));
            let expected = [64, 490, 428, 428, 64, 490, 428, 428, 512, 512, 434, 612];
            assert_eq!(output.raw.len(), expected.len());
            for (&actual, code) in output.raw.iter().zip(expected) {
                assert_eq!(actual & 63, 0);
                assert!(
                    (actual >> 6).abs_diff(code) <= 1,
                    "actual {} expected {code}",
                    actual >> 6
                );
            }
            if let Some(mode) = tone {
                let white = if mode == 0 { 240 } else { 255 };
                assert_eq!(output.sdr.len(), 32);
                assert_eq!(&output.sdr[..16], &output.sdr[16..]);
                assert_eq!(&output.sdr[..8], &[0, 0, 0, 255, white, white, white, 255]);
                assert_eq!(&output.sdr[8..12], &output.sdr[12..16]);
                assert_eq!(&output.sdr[9..12], &[0, 0, 255]);
            } else {
                assert!(output.sdr.is_empty());
            }
            assert!(converter.overlay.get().is_none());
            let original = (output.raw.clone(), output.sdr.clone());
            // A half-opaque white patch over black, a transparent patch over
            // white, then opaque middle gray. Padding must repeat the gray.
            let mut overlay = [0; 32];
            overlay[..12].copy_from_slice(&[255, 255, 255, 128, 0, 255, 0, 0, 128, 128, 128, 255]);
            converter.update_overlay(&context, Some(&overlay)).unwrap();
            converter
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            let (half, gray) = if tone.is_none() {
                (490, 419)
            } else {
                (432, 366)
            };
            for (&actual, code) in output.raw.iter().zip([
                half, 490, gray, gray, half, 490, gray, gray, 512, 512, 512, 512,
            ]) {
                assert!(
                    (actual >> 6).abs_diff(code) <= 1,
                    "composite {} expected {code}",
                    actual >> 6
                );
            }
            if tone.is_some() {
                assert_eq!(&output.sdr[..4], &[188, 188, 188, 255]);
                assert_eq!(&output.sdr[4..8], &original.1[4..8]);
                assert_eq!(&output.sdr[8..16], &[128, 128, 128, 255].repeat(2));
                assert_eq!(&output.sdr[..16], &output.sdr[16..]);
            }
            converter.update_overlay(&context, None).unwrap();
            converter
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            assert_eq!(output.raw, original.0);
            assert_eq!(output.sdr, original.1);

            let animation =
                Converter::new(&device, crop, [3, 1], tone, white_scale, Layout::Rgb16).unwrap();
            animation
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            assert_eq!((output.width, output.height), (3, 1));
            assert_eq!(output.sdr, original.1.get(..12).unwrap_or_default());
            let check_rgb = |raw: &[u16], expected: [u16; 9]| {
                assert_eq!(raw.len(), expected.len());
                for (&actual, code) in raw.iter().zip(expected) {
                    assert!(actual.abs_diff(code) <= 8, "PQ {actual} expected {code}");
                }
            };
            let pq = [0, 0, 0, 31841, 31841, 31841, 37980, 23968, 16465];
            check_rgb(&output.raw, pq);
            animation
                .update_overlay(&context, Some(&overlay[..12]))
                .unwrap();
            animation
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            let (half, gray) = if tone.is_none() {
                (31866, 26588)
            } else {
                (27502, 22573)
            };
            check_rgb(
                &output.raw,
                [half, half, half, 31841, 31841, 31841, gray, gray, gray],
            );
            if tone.is_some() {
                assert_eq!(&output.sdr[..4], &[188, 188, 188, 255]);
                assert_eq!(&output.sdr[4..8], &original.1[4..8]);
                assert_eq!(&output.sdr[8..], &[128, 128, 128, 255]);
            }
            animation.update_overlay(&context, None).unwrap();
            animation
                .convert(&context, &input, &bounds, &mut output)
                .unwrap();
            check_rgb(&output.raw, pq);

            if tone.is_none() {
                // Five columns exercise a full group and a one-pixel tail.
                let full = Bounds::new(0, 0, 5, 4).unwrap();
                let animation =
                    Converter::new(&device, full, [5, 4], None, white_scale, Layout::Rgb16)
                        .unwrap();
                animation
                    .convert(
                        &context,
                        &input,
                        &D3D11_BOX {
                            left: 0,
                            top: 0,
                            right: 5,
                            bottom: 4,
                            ..bounds
                        },
                        &mut output,
                    )
                    .unwrap();
                assert_eq!(output.raw.len(), 5 * 4 * 3);
                let mut rows = output.raw.chunks_exact(15);
                let guards = rows.next().unwrap();
                let row = rows.next().unwrap();
                assert_eq!(&row[..3], &guards[..3]);
                assert_eq!(&row[12..], &guards[..3]);
                check_rgb(&row[3..12], [0, 0, 0, 0, 0, 0, 37980, 23968, 16465]);
                assert_eq!(rows.last().unwrap(), guards);
            }
        }
    }
}
