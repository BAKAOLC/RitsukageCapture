use super::*;
use ritsukage_locale::tr;
#[path = "x11_catalog.rs"]
mod catalog;
use ashpd::desktop::{
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    Session,
};
pub use catalog::{monitor_details, toggle_topmost_at_pointer, window_details, x11_frame_extents};
use gst::prelude::*;
use gst_video::VideoFrameExt;
use std::os::fd::{AsRawFd, OwnedFd};
use x11rb::{
    connection::Connection,
    errors::ReplyError,
    protocol::{
        composite::{ConnectionExt as _, Redirect},
        xfixes::{ConnectionExt as _, GetCursorImageReply},
        xproto::{ConnectionExt as _, ImageFormat, ImageOrder},
        ErrorKind,
    },
    rust_connection::RustConnection,
};

#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub raw: Vec<u8>,
}
impl Frame {
    fn new(width: u32, height: u32, raw: Vec<u8>) -> Self {
        Self { width, height, raw }
    }
}

#[derive(Default)]
pub(super) struct FrameBufferPool {
    reusable: std::cell::RefCell<Option<Vec<u8>>>,
    requested: std::cell::Cell<bool>,
}
impl FrameBufferPool {
    pub(super) fn new(_: usize) -> Self {
        Self::default()
    }
    fn take(&self, len: usize) -> Vec<u8> {
        self.requested.set(true);
        self.reusable
            .take()
            .filter(|v| v.capacity() >= len)
            .unwrap_or_else(|| Vec::with_capacity(len))
    }
    pub(super) fn recycle(&self, mut bytes: Vec<u8>) {
        // The common X11 path converts the X server's reply in place. Do
        // not keep a spare full-size image if no copy buffer was requested.
        if self.requested.replace(false) {
            bytes.clear();
            self.reusable.replace(Some(bytes));
        }
    }
}

pub(super) fn cursor_position() -> Result<(i32, i32), CaptureError> {
    if portal_session() {
        return Err(error(tr!(wayland_global_pointer_unavailable)));
    }
    let (connection, screen) = x11rb::connect(None).map_err(error)?;
    let root = connection.setup().roots[screen].root;
    let point = connection
        .query_pointer(root)
        .map_err(error)?
        .reply()
        .map_err(error)?;
    Ok((i32::from(point.root_x), i32::from(point.root_y)))
}

pub(super) fn snapshot(
    source: &Source,
    region: Option<[u32; 4]>,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let buffers = FrameBufferPool::new(0);
    let stream = Stream::open(source, region, cursor, 30, &buffers)?;
    stream
        .next(source, region, Duration::from_secs(5), &buffers)?
        .ok_or_else(|| error(tr!(desktop_capture_no_frames)))
}

pub(super) enum Stream {
    X11(Box<X11>),
    Portal(Portal),
}

impl Stream {
    pub(super) fn open(
        source: &Source,
        region: Option<[u32; 4]>,
        cursor: bool,
        fps: u32,
        _: &FrameBufferPool,
    ) -> Result<Self, CaptureError> {
        if let Source::Portal { window, desktop } = source {
            return Portal::open(*window, *desktop, region, cursor, fps).map(Self::Portal);
        }
        X11::open(source, region, cursor)
            .map(Box::new)
            .map(Self::X11)
    }

    pub(super) fn next(
        &self,
        _: &Source,
        _: Option<[u32; 4]>,
        timeout: Duration,
        pool: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        match self {
            Self::X11(stream) => stream.read(pool).map(Some),
            Self::Portal(stream) => stream.read(timeout, pool),
        }
    }
}

// X11 is pulled by the encoder clock. Keep one connection open and ask the
// server only for the selected pixels, without a background queue.
pub(super) struct X11 {
    connection: RustConnection,
    root: u32,
    window: Option<u32>,
    area: Bounds,
    visible: Bounds,
    cursor: bool,
    composite: bool,
}

impl X11 {
    fn open(source: &Source, region: Option<[u32; 4]>, cursor: bool) -> Result<Self, CaptureError> {
        let (connection, screen) = x11rb::connect(None).map_err(error)?;
        let display = &connection.setup().roots[screen];
        let root = display.root;
        if cursor {
            connection
                .xfixes_query_version(5, 0)
                .map_err(error)?
                .reply()
                .map_err(error)?;
        }
        let (window, area, visible) = if let Source::Window(window) = source {
            let id = window.id;
            let bounds = source.bounds()?;
            let local = Bounds::new(0, 0, bounds.width, bounds.height)?.crop(region)?;
            (Some(id), local, local)
        } else {
            let area = source.bounds()?.crop(region)?;
            let root_bounds = Bounds::new(
                0,
                0,
                display.width_in_pixels.into(),
                display.height_in_pixels.into(),
            )?;
            let visible = area
                .intersection(root_bounds)
                .ok_or_else(|| error(tr!(desktop_selection_not_visible)))?;
            (None, area, visible)
        };
        let mut composite = false;
        if let Some(id) = window {
            if let Ok(cookie) = connection.composite_query_version(0, 4) {
                if cookie.reply().is_ok() {
                    composite = connection
                        .composite_redirect_window(id, Redirect::AUTOMATIC)
                        .map_err(error)?
                        .check()
                        .is_ok();
                }
            }
        }
        Ok(Self {
            connection,
            root,
            window,
            area,
            visible,
            cursor,
            composite,
        })
    }

    fn read(&self, pool: &FrameBufferPool) -> Result<Frame, CaptureError> {
        let c = &self.connection;
        let source_error = |failure: ReplyError| match failure {
            ReplyError::X11Error(ref e)
                if self.window == Some(e.bad_value)
                    && matches!(e.error_kind, ErrorKind::Window | ErrorKind::Drawable) =>
            {
                CaptureError::SourceClosed
            }
            _ => error(failure),
        };
        // Name the current backing pixmap for every pull. XComposite replaces it
        // when a window is resized or remapped, even if the XID stays the same.
        let mut drawable = self.window.unwrap_or(self.root);
        let mut border = 0;
        if let Some(window) = self.window.filter(|_| self.composite) {
            let geo = c
                .get_geometry(window)
                .map_err(error)?
                .reply()
                .map_err(source_error)?;
            border = i32::from(geo.border_width);
            drawable = c.generate_id().map_err(error)?;
            c.composite_name_window_pixmap(window, drawable)
                .map_err(error)?
                .check()
                .map_err(source_error)?;
        }
        let request = c
            .get_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                (self.visible.x + border).try_into().map_err(error)?,
                (self.visible.y + border).try_into().map_err(error)?,
                self.visible.width.try_into().map_err(error)?,
                self.visible.height.try_into().map_err(error)?,
                u32::MAX,
            )
            .map_err(error)?;
        if self.composite {
            c.free_pixmap(drawable).map_err(error)?.ignore_error();
        }
        let cursor = if self.cursor {
            Some(c.xfixes_get_cursor_image().map_err(error)?)
        } else {
            None
        };
        let image = request.reply().map_err(source_error)?;
        let setup = c.setup();
        let format = setup
            .pixmap_formats
            .iter()
            .find(|v| v.depth == image.depth)
            .ok_or_else(|| error(tr!(unknown_x11_pixel_format)))?;
        let bytes = usize::from(format.bits_per_pixel / 8);
        let pad = usize::from(format.scanline_pad / 8);
        let stride = (self.visible.width as usize * bytes).div_ceil(pad) * pad;
        let little = setup.image_byte_order == ImageOrder::LSB_FIRST;
        let [left, top, w, h] = self.visible.relative_to(self.area);
        let len = self.area.width as usize * self.area.height as usize * 4;
        let mut pixels = if left == 0
            && top == 0
            && self.area == self.visible
            && little
            && bytes == 4
            && matches!(image.depth, 24 | 32)
            && stride == w as usize * 4
        {
            let mut bytes = image.data;
            bytes.truncate(len);
            for p in bytes.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
                if image.depth != 32 {
                    p[3] = 255;
                }
            }
            bytes
        } else {
            let mut bytes_out = pool.take(len);
            bytes_out.resize(len, 0);
            for (y, row) in image.data.chunks_exact(stride).take(h as usize).enumerate() {
                let start = ((y + top as usize) * self.area.width as usize + left as usize) * 4;
                let dst = &mut bytes_out[start..start + w as usize * 4];
                for (src, out) in row.chunks_exact(bytes).zip(dst.chunks_exact_mut(4)) {
                    let n = if little {
                        src.iter().rev().fold(0u32, |a, &b| (a << 8) | u32::from(b))
                    } else {
                        src.iter().fold(0u32, |a, &b| (a << 8) | u32::from(b))
                    };
                    let [r, g, b] = match image.depth {
                        24 | 32 => [n >> 16 & 255, n >> 8 & 255, n & 255],
                        30 => [(n >> 22) & 255, (n >> 12) & 255, (n >> 2) & 255],
                        16 => [
                            ((n >> 11) & 31) * 255 / 31,
                            ((n >> 5) & 63) * 255 / 63,
                            (n & 31) * 255 / 31,
                        ],
                        15 => [
                            ((n >> 10) & 31) * 255 / 31,
                            ((n >> 5) & 31) * 255 / 31,
                            (n & 31) * 255 / 31,
                        ],
                        _ => return Err(error(tr!(x11_unsupported_color_depth))),
                    };
                    out.copy_from_slice(&[
                        r as u8,
                        g as u8,
                        b as u8,
                        if image.depth == 32 {
                            (n >> 24) as u8
                        } else {
                            255
                        },
                    ]);
                }
            }
            bytes_out
        };
        if let Some(cursor) = cursor {
            let mut origin = self.area;
            if let Some(window) = self.window {
                let pos = c
                    .translate_coordinates(window, self.root, 0, 0)
                    .map_err(error)?
                    .reply()
                    .map_err(source_error)?;
                origin.x += i32::from(pos.dst_x);
                origin.y += i32::from(pos.dst_y);
            }
            draw_cursor(&mut pixels, origin, cursor.reply().map_err(error)?);
        }
        Ok(Frame::new(self.area.width, self.area.height, pixels))
    }
}

pub struct FrozenCursor {
    image: GetCursorImageReply,
    origin: Bounds,
}

/// The compositor owns the pointer on Wayland. Only X11 has a separate image.
pub fn freeze_cursor(x: i32, y: i32, size: (u32, u32)) -> Option<FrozenCursor> {
    let (connection, _) = x11rb::connect(None).ok()?;
    connection.xfixes_query_version(5, 0).ok()?.reply().ok()?;
    let image = connection.xfixes_get_cursor_image().ok()?.reply().ok()?;
    Some(FrozenCursor {
        image,
        origin: Bounds::new(x, y, size.0, size.1).ok()?,
    })
}

impl FrozenCursor {
    pub fn bounds(&self) -> (i32, i32, u32, u32) {
        let cursor = &self.image;
        (
            i32::from(cursor.x) - i32::from(cursor.xhot) - self.origin.x,
            i32::from(cursor.y) - i32::from(cursor.yhot) - self.origin.y,
            cursor.width.into(),
            cursor.height.into(),
        )
    }

    pub fn paint(self, pixels: &mut [u8]) {
        draw_cursor(pixels, self.origin, self.image);
    }
}

fn draw_cursor(pixels: &mut [u8], origin: Bounds, cursor: GetCursorImageReply) {
    if cursor.width == 0 {
        return;
    }
    let x0 = i32::from(cursor.x) - i32::from(cursor.xhot) - origin.x;
    let y0 = i32::from(cursor.y) - i32::from(cursor.yhot) - origin.y;
    for (i, argb) in cursor.cursor_image.into_iter().enumerate() {
        let x = (x0 + i as i32 % i32::from(cursor.width)) as u32;
        let y = (y0 + i as i32 / i32::from(cursor.width)) as u32;
        if x >= origin.width || y >= origin.height {
            continue;
        }
        let index = ((y * origin.width + x) * 4) as usize;
        let [a, r, g, b] = argb.to_be_bytes();
        // XFixes supplies premultiplied ARGB cursor pixels.
        for (dst, src) in pixels[index..index + 4].iter_mut().zip([r, g, b, a]) {
            *dst = src.saturating_add((u16::from(*dst) * u16::from(255 - a) / 255) as u8);
        }
    }
}

struct PortalSession(Session<Screencast>);
impl Drop for PortalSession {
    fn drop(&mut self) {
        let _ = pollster::block_on(self.0.close());
    }
}

pub(super) struct Portal {
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    _remote: OwnedFd,
    _session: PortalSession,
    region: Option<[u32; 4]>,
    desktop: Option<Bounds>,
    position: (i32, i32),
    logical_size: Option<(i32, i32)>,
}

impl Portal {
    fn open(
        window: bool,
        desktop: Option<Bounds>,
        region: Option<[u32; 4]>,
        cursor: bool,
        fps: u32,
    ) -> Result<Self, CaptureError> {
        gst::init().map_err(error)?;
        if gst::ElementFactory::find("pipewiresrc").is_none() {
            return Err(error(tr!(wayland_pipewire_plugin_required)));
        }
        let portal = pollster::block_on(Screencast::new()).map_err(error)?;
        let session = PortalSession(
            pollster::block_on(portal.create_session(Default::default())).map_err(error)?,
        );
        let options = SelectSourcesOptions::default()
            .set_sources(if window {
                SourceType::WINDOW
            } else {
                SourceType::MONITOR
            })
            .set_multiple(false)
            .set_cursor_mode(if cursor {
                CursorMode::EMBEDDED
            } else {
                CursorMode::HIDDEN
            });
        pollster::block_on(portal.select_sources(&session.0, options))
            .map_err(error)?
            .response()
            .map_err(error)?;
        let response = pollster::block_on(portal.start(&session.0, None, Default::default()))
            .map_err(error)?
            .response()
            .map_err(error)?;
        let source = response
            .streams()
            .first()
            .ok_or_else(|| error(tr!(no_sharing_source_selected)))?;
        let remote =
            pollster::block_on(portal.open_pipe_wire_remote(&session.0, Default::default()))
                .map_err(error)?;
        // Only the portal-granted remote and node are used. appsink drops
        // outdated frames while the consumer is paused or encoding slowly.
        let pacing = if gst::ElementFactory::find("videorate").is_some() {
            format!("videorate drop-only=true max-rate={} ! ", fps.max(1))
        } else {
            String::new()
        };
        let launch = format!(
            "pipewiresrc fd={} path={} ! {pacing}videoconvert ! video/x-raw,format=RGBA ! appsink name=frames sync=false max-buffers=1 drop=true enable-last-sample=false",
            remote.as_raw_fd(), source.pipe_wire_node_id()
        );
        let pipeline = gst::parse::launch(&launch)
            .map_err(error)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| error(tr!(pipewire_pipeline_creation_failed)))?;
        let sink = pipeline
            .by_name("frames")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| error(tr!(pipewire_stream_init_failed)))?;
        let stream = Self {
            pipeline,
            sink,
            _remote: remote,
            _session: session,
            region,
            desktop,
            position: source.position().unwrap_or_default(),
            logical_size: source.size(),
        };
        stream
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(error)?;
        Ok(stream)
    }

    fn read(
        &self,
        timeout: Duration,
        pool: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        let Some(sample) = self
            .sink
            .try_pull_sample(gst::ClockTime::from_nseconds(timeout.as_nanos() as u64))
        else {
            if let Some(msg) = self
                .pipeline
                .bus()
                .and_then(|bus| bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos]))
            {
                if let gst::MessageView::Error(err) = msg.view() {
                    return Err(error(err.error()));
                }
                return Err(CaptureError::SourceClosed);
            }
            if self.sink.is_eos() {
                return Err(CaptureError::SourceClosed);
            }
            return Ok(None);
        };
        let caps = sample
            .caps()
            .ok_or_else(|| error(tr!(pipewire_frame_dimensions_missing)))?;
        let info = gst_video::VideoInfo::from_caps(caps).map_err(error)?;
        let width = info.width();
        let height = info.height();
        let full = Bounds::new(0, 0, width, height)?;
        let local = if let Some(desktop) = self.desktop {
            let (w, h) = self.logical_size.unwrap_or((width as i32, height as i32));
            let bounds = Bounds::new(self.position.0, self.position.1, w as u32, h as u32)?;
            let crop = desktop.crop(self.region)?;
            if bounds.intersection(crop) != Some(crop) {
                return Err(error(tr!(wayland_selection_requires_single_source)));
            }
            let [x, y, w, h] = crop.relative_to(bounds);
            let scale = |n: u32, total: u32, source: u32| {
                (u64::from(n) * u64::from(total) / u64::from(source)) as u32
            };
            let left = scale(x, width, bounds.width);
            let top = scale(y, height, bounds.height);
            full.crop(Some([
                left,
                top,
                scale(x + w, width, bounds.width) - left,
                scale(y + h, height, bounds.height) - top,
            ]))?
        } else {
            full.crop(self.region)?
        };
        let buffer = sample
            .buffer()
            .ok_or_else(|| error(tr!(pipewire_pixels_unavailable)))?;
        // PipeWire planes can have a non-zero offset and an aligned row stride.
        let frame =
            gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).map_err(error)?;
        let stride = frame.plane_stride()[0];
        if stride < (width * 4) as i32 {
            return Err(error(tr!(pipewire_pixels_incomplete)));
        }
        let data = frame.plane_data(0).map_err(error)?;
        let stride = stride as usize;
        let row_bytes = local.width as usize * 4;
        let mut pixels = pool.take(row_bytes * local.height as usize);
        let first = local.x as usize * 4;
        let start = local.y as usize * stride;
        let rows = &data[start..start + local.height as usize * stride];
        if row_bytes == stride {
            pixels.extend_from_slice(rows);
        } else {
            for row in rows.chunks_exact(stride) {
                pixels.extend_from_slice(&row[first..first + row_bytes]);
            }
        }
        Ok(Some(Frame::new(local.width, local.height, pixels)))
    }
}
impl Drop for Portal {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
