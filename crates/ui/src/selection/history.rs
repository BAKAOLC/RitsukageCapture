//! Keep compressed captures in memory only when disk history is disabled.
//! The writer is serialized so trimming and clearing cannot race pending captures.
mod regions;
use super::*;
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ImageEncoder, ImageFormat,
};
pub(super) use regions::Restore;
use regions::{region_list, RecentRegion};
use ritsukage_settings_core::{capture::FrameDecoration, data_directory, CaptureSettings};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    sync::{
        mpsc::{self, Sender, SyncSender},
        Arc,
    },
    thread::JoinHandle,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq)]
struct Limits {
    regions: usize,
    images: usize,
    bytes: usize,
    persist: bool,
}
impl From<&CaptureSettings> for Limits {
    fn from(c: &CaptureSettings) -> Self {
        Self {
            regions: c.region_history_capacity as usize,
            images: c.screenshot_history_capacity as usize,
            bytes: c.screenshot_history_maximum_mib as usize * 1024 * 1024,
            persist: c.persist_history,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct ImageInfo {
    scale: f32,
    radius: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    decoration: Option<FrameDecoration>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: u64,
    size: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hdr: Option<[f32; 2]>,
    #[serde(default)]
    info: ImageInfo,
    #[serde(skip)]
    data: Option<Vec<u8>>,
}
#[derive(Default, Serialize, Deserialize)]
struct Index {
    regions: Vec<RecentRegion>,
    images: VecDeque<Entry>,
}
struct Store {
    dir: PathBuf,
    index: Index,
    bytes: usize,
    limits: Limits,
}

// Stop encoding as soon as a single screenshot exceeds the configured
// history budget, even for a high-entropy full-screen capture.
struct CacheBuffer {
    data: Vec<u8>,
    limit: usize,
}
impl CacheBuffer {
    fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            limit,
        }
    }
}
impl Write for CacheBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit - self.data.len() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Store {
    fn open(dir: PathBuf, limits: Limits) -> Self {
        let index = fs::File::open(dir.join("history.json"))
            .ok()
            .and_then(|f| serde_json::from_reader::<_, Index>(std::io::BufReader::new(f)).ok())
            .unwrap_or_default();
        let bytes = index.images.iter().map(|entry| entry.size).sum();
        let mut store = Self {
            dir,
            index,
            bytes,
            limits,
        };
        if !limits.persist {
            store.clear(true, true);
        } else if store.trim() {
            store.save();
        }
        store
    }
    fn trim(&mut self) -> bool {
        let mut changed = self.index.regions.len() > self.limits.regions;
        self.index.regions.truncate(self.limits.regions);
        while self.index.images.len() > self.limits.images || self.bytes > self.limits.bytes {
            let Some(entry) = self.index.images.pop_back() else {
                break;
            };
            self.bytes -= entry.size;
            if entry.data.is_none() {
                let _ = fs::remove_file(self.file(entry.id));
            }
            changed = true;
        }
        changed
    }
    fn file(&self, id: u64) -> PathBuf {
        self.dir.join(format!("image-{id}.png"))
    }
    fn write(&self, path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut f = tempfile::NamedTempFile::new_in(&self.dir)?;
        f.write_all(bytes)?;
        f.persist(path)?;
        Ok(())
    }
    fn save(&self) {
        if self.limits.persist {
            if let Ok(bytes) = serde_json::to_vec(&self.index) {
                let _ = self.write(&self.dir.join("history.json"), &bytes);
            }
        }
    }
    fn clear(&mut self, screenshots: bool, regions: bool) {
        if screenshots {
            for entry in &self.index.images {
                if entry.data.is_none() {
                    let _ = fs::remove_file(self.file(entry.id));
                }
            }
            self.index.images.clear();
            self.bytes = 0;
        }
        if regions {
            self.index.regions.clear();
        }
        if self.index.images.is_empty() && self.index.regions.is_empty() {
            let _ = fs::remove_file(self.dir.join("history.json"));
        } else {
            self.save();
        }
    }
    fn configure(&mut self, limits: Limits) {
        if self.limits.persist && !limits.persist {
            for i in 0..self.index.images.len() {
                let path = self.file(self.index.images[i].id);
                self.index.images[i].data = fs::read(&path).ok();
                let _ = fs::remove_file(path);
            }
            self.index.images.retain(|e| e.data.is_some());
            self.bytes = self.index.images.iter().map(|e| e.size).sum();
            let _ = fs::remove_file(self.dir.join("history.json"));
        }
        self.limits = limits;
        self.trim();
        if limits.persist {
            for i in 0..self.index.images.len() {
                let image = &self.index.images[i];
                if let Some(bytes) = &image.data {
                    if self.write(&self.file(image.id), bytes).is_ok() {
                        self.index.images[i].data = None;
                    }
                }
            }
            self.save();
        }
    }
    fn region(&mut self, r: RecentRegion) {
        if self.limits.regions == 0 {
            return;
        }
        self.index.regions.retain(|other| other != &r);
        self.index.regions.insert(0, r);
        self.trim();
        self.save();
    }
    fn add(&mut self, image: RgbaImage, info: ImageInfo) {
        if self.limits.images == 0 || self.limits.bytes == 0 {
            return;
        }
        let mut bytes = CacheBuffer::new(self.limits.bytes);
        if PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::Sub)
            .write_image(
                &image,
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgba8,
            )
            .is_err()
        {
            return;
        }
        self.insert(bytes.data, None, info);
    }
    fn insert(&mut self, bytes: Vec<u8>, hdr: Option<[f32; 2]>, info: ImageInfo) {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let size = bytes.len();
        let disk = self.limits.persist && self.write(&self.file(id), &bytes).is_ok();
        self.index.images.push_front(Entry {
            id,
            size,
            hdr,
            info,
            data: (!disk).then_some(bytes),
        });
        self.bytes += size;
        self.trim();
        self.save();
    }
    #[cfg(not(target_os = "linux"))]
    fn add_hdr(&mut self, image: desktop::HdrImage, alpha: Option<Vec<u8>>, info: ImageInfo) {
        if image.as_bytes().len() > 256 * 1024 * 1024 {
            return;
        }
        let mut bytes = CacheBuffer::new(self.limits.bytes);
        if encode_hdr(&image, alpha.as_deref(), &mut bytes).is_ok() {
            self.insert(
                bytes.data,
                Some([image.reference_white_nits(), image.sdr_white_nits()]),
                info,
            );
        }
    }
    fn load(&self, n: usize, _tone: u8) -> Loaded {
        let count = self.index.images.len();
        let n = n.min(count.saturating_sub(1));
        let entry = self.index.images.get(n)?;
        let file;
        let bytes = if let Some(bytes) = entry.data.as_ref() {
            bytes
        } else {
            file = fs::read(self.file(entry.id)).ok()?;
            &file
        };
        if entry.hdr.is_some() {
            #[cfg(not(target_os = "linux"))]
            return Some((
                decode_hdr(bytes, entry.hdr?, _tone)?,
                n,
                count,
                entry.info.clone(),
            ));
            #[cfg(target_os = "linux")]
            return None;
        }
        let preview = image::load_from_memory_with_format(bytes, ImageFormat::Png)
            .ok()?
            .into_rgba8();
        Some((
            Snapshot {
                preview,
                #[cfg(not(target_os = "linux"))]
                hdr: None,
            },
            n,
            count,
            entry.info.clone(),
        ))
    }
}

// Cache native scRGB half-float bits losslessly; exporting PQ here would
// irreversibly clamp negative samples and quantize colors on every recall.
#[cfg(not(target_os = "linux"))]
pub(crate) fn encode_hdr(
    image: &desktop::HdrImage,
    alpha: Option<&[u8]>,
    out: impl Write,
) -> Result<(), png::EncodingError> {
    let width = image.width() as usize;
    let mut encoder = png::Encoder::new(out, image.width(), image.height());
    encoder.set_color(if alpha.is_some() {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 * 1024)?;
    let mut row = Vec::with_capacity(width * 8);
    for (y, source) in image.as_bytes().chunks_exact(width * 6).enumerate() {
        row.clear();
        for (x, &[r0, r1, g0, g1, b0, b1]) in source.as_chunks::<6>().0.iter().enumerate() {
            row.extend_from_slice(&[r1, r0, g1, g0, b1, b0]);
            if let Some(mask) = alpha {
                row.extend_from_slice(&[mask[y * width + x]; 2]);
            }
        }
        stream.write_all(&row)?;
    }
    stream.finish()?;
    writer.finish()
}
#[cfg(not(target_os = "linux"))]
pub(crate) fn decode_hdr(bytes: &[u8], [white, sdr_white]: [f32; 2], tone: u8) -> Option<Snapshot> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let (w, h) = reader.info().size();
    let count = (w as usize).checked_mul(h as usize)?;
    if count > 256 * 1024 * 1024 / 6 || reader.info().bit_depth != png::BitDepth::Sixteen {
        return None;
    }
    let step = match reader.info().color_type {
        png::ColorType::Rgba => 8,
        png::ColorType::Rgb => 6,
        _ => return None,
    };
    let mut raw = Vec::with_capacity(count * 6);
    let mut alpha = Vec::new();
    if step == 8 {
        alpha.reserve_exact(count);
    }
    while let Some(row) = reader.next_row().ok()? {
        for pixel in row.data().chunks_exact(step) {
            raw.extend_from_slice(&[pixel[1], pixel[0], pixel[3], pixel[2], pixel[5], pixel[4]]);
            if step == 8 {
                alpha.push(pixel[6]);
            }
        }
    }
    let hdr = desktop::HdrImage::try_new(w, h, raw, white)
        .ok()?
        .try_with_sdr_white(sdr_white)
        .ok()?;
    let mut preview = tone_map::preview(&hdr, tone);
    for (px, a) in preview.pixels_mut().zip(alpha) {
        px[3] = a;
    }
    Some(Snapshot {
        preview,
        hdr: Some(hdr),
    })
}

type Loaded = Option<(Snapshot, usize, usize, ImageInfo)>;
pub(super) type Pending = mpsc::Receiver<Loaded>;
enum Request {
    Add(RgbaImage, ImageInfo),
    #[cfg(not(target_os = "linux"))]
    Hdr(desktop::HdrImage, Option<Vec<u8>>, ImageInfo),
    Region(RecentRegion),
    Load(usize, u8, Sender<Loaded>),
    Configure(Limits),
    Clear {
        screenshots: bool,
        regions: bool,
    },
}
struct Worker {
    tx: Option<SyncSender<Request>>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Worker {
    fn send(&self, request: Request) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(request);
        }
    }
}
fn id() -> egui::Id {
    egui::Id::unique("capture-history")
}
fn worker(ctx: &Context) -> Option<Arc<Worker>> {
    ctx.data(|d| d.get_temp(id()))
}
fn to_rect([x, y, w, h]: [i32; 4]) -> Rect {
    Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32))
}
pub(crate) fn sync_history(ctx: &Context, capture: &CaptureSettings) {
    let limits = Limits::from(capture);
    let previous = ctx.data(|d| d.get_temp::<Limits>(id()));
    if previous == Some(limits) {
        return;
    }
    let regions = region_list();
    if let Some(worker) = worker(ctx) {
        worker.send(Request::Configure(limits));
        ctx.data_mut(|d| {
            d.insert_temp(id(), limits);
            d.get_temp_mut_or_default::<Vec<RecentRegion>>(regions)
                .truncate(limits.regions);
        });
        return;
    }
    let mut store = Store::open(data_directory().join("capture-history"), limits);
    let initial = store.index.regions.clone();
    // Only the writer holds full raw pixels, with at most one queued screenshot.
    let (tx, rx) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("capture-history".into())
        .spawn(move || {
            while let Ok(command) = rx.recv() {
                match command {
                    Request::Add(image, info) => store.add(image, info),
                    #[cfg(not(target_os = "linux"))]
                    Request::Hdr(image, alpha, info) => store.add_hdr(image, alpha, info),
                    Request::Region(r) => store.region(r),
                    Request::Load(n, tone, reply) => {
                        let _ = reply.send(store.load(n, tone));
                    }
                    Request::Configure(limits) => store.configure(limits),
                    Request::Clear {
                        screenshots,
                        regions,
                    } => store.clear(screenshots, regions),
                }
            }
        });
    if let Ok(thread) = thread {
        ctx.data_mut(|d| {
            d.insert_temp(id(), limits);
            d.insert_temp(regions, initial);
            d.insert_temp(
                id(),
                Arc::new(Worker {
                    tx: Some(tx),
                    thread: Some(thread),
                }),
            );
        });
    }
}
pub(crate) fn clear_records(ctx: &Context, screenshots: bool, regions: bool) {
    if regions {
        ctx.data_mut(|d| d.remove::<Vec<RecentRegion>>(region_list()));
    }
    if let Some(worker) = worker(ctx) {
        worker.send(Request::Clear {
            screenshots,
            regions,
        });
    }
}
impl Selection {
    fn image_info(&self) -> ImageInfo {
        ImageInfo {
            scale: self.capture_scale(),
            radius: if self.is_screenshot() {
                self.corner_radius()
            } else {
                0.
            },
            decoration: (self.is_screenshot() && self.decoration_enabled)
                .then(|| self.capture.frame_decoration.clone()),
        }
    }
    pub(super) fn needs_raw_history(&self) -> bool {
        self.capture.screenshot_history_capacity != 0
            && self.capture.screenshot_history_maximum_mib != 0
            && self.is_screenshot()
            && (self.decoration_enabled || self.corner_radius() > 0.)
    }
    #[cfg(not(target_os = "linux"))]
    pub(super) fn remember_hdr(
        &self,
        ctx: &Context,
        image: std::borrow::Cow<'_, desktop::HdrImage>,
        alpha: Option<Vec<u8>>,
    ) {
        if self.capture.screenshot_history_capacity == 0
            || self.capture.screenshot_history_maximum_mib == 0
        {
            return;
        }
        if let Some(worker) = worker(ctx) {
            worker.send(Request::Hdr(image.into_owned(), alpha, self.image_info()));
        }
    }
    pub(super) fn remember_screenshot(&self, ctx: &Context, image: impl FnOnce() -> RgbaImage) {
        if self.capture.screenshot_history_capacity == 0
            || self.capture.screenshot_history_maximum_mib == 0
        {
            return;
        }
        if let Some(worker) = worker(ctx) {
            worker.send(Request::Add(image(), self.image_info()));
        }
    }

    pub(super) fn browse_screenshot(&mut self, ctx: &Context, previous: bool) {
        if self.history_load.is_some() {
            return;
        }
        if !self.marks.is_empty() {
            self.status = tr!(capture_undo_before_switching).into();
            return;
        }
        let Some(worker) = worker(ctx) else { return };
        let n = match self.history_image {
            Some(i) if previous => i + 1,
            Some(i) => i.saturating_sub(1),
            None => 0,
        };
        if self.history_image == Some(n) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        worker.send(Request::Load(n, self.capture.tone_map, tx));
        self.history_load = Some(rx);
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    pub(super) fn poll_history(&mut self, ctx: &Context) {
        let Some(pending) = &self.history_load else {
            return;
        };
        if self.input.is_some()
            || self.line.is_some()
            || self.drag.is_some()
            || !self.marks.is_empty()
            || self.recognition.is_some()
            || self.pdf.is_some()
            || self.save_dialog.is_some()
            || (self.outline.active() && !self.outline.complete())
            || self.deferred.is_some()
        {
            self.history_load = None;
            return;
        }
        let loaded = match pending.try_recv() {
            Ok(item) => item,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after_for(Duration::from_millis(12), ViewportId::ROOT);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.history_load = None;
        let Some((snapshot, index, count, info)) = loaded else {
            self.status = tr!(no_screenshot_history).into();
            return;
        };
        if self.history_image == Some(index) {
            return;
        }
        self.reset();
        let image = snapshot.preview;
        self.history_image = Some(index);
        self.history_index = None;
        self.clip = Rect::from_min_size(
            Pos2::ZERO,
            vec2(image.width() as f32, image.height() as f32),
        );
        self.bounds = self.clip;
        self.image = image;
        #[cfg(not(target_os = "linux"))]
        {
            // A history entry supplies pixels. Keep the action and output
            // choice with which this selection was opened.
            self.hdr = snapshot.hdr;
        }
        self.backdrop.clear();
        self.windows.clear();
        self.source = Target::default();
        self.cursor_patch = None;
        self.codes = Default::default();
        if info.scale > 0. {
            self.scale = info.scale;
        }
        self.capture.frame_round_enabled = info.radius > 0.;
        if self.capture.frame_round_enabled {
            self.capture.frame_round_radius = info.radius.clamp(0., 60.);
        }
        self.decoration_enabled = info.decoration.is_some();
        if let Some(mut style) = info.decoration {
            style.border_strength = style.border_strength.clamp(1, 50);
            style.shadow_strength = style.shadow_strength.clamp(1, 50);
            self.capture.frame_decoration = style;
        }
        self.return_screen = None;
        self.screen = false;
        self.positioned = false;
        self.snap = false;
        self.set_area(self.clip);
        self.status = tr!(capture_screenshot_history_position, index + 1, count);
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn hdr_history_restores_raw_samples_white_levels_and_mask() {
        let raw = [0xbc00u16, 0x3c00, 0x4600]
            .into_iter()
            .flat_map(|v| v.to_le_bytes().repeat(3))
            .collect();
        let hdr = desktop::HdrImage::new(3, 1, raw, 80.).with_sdr_white(200.);
        let mut bytes = Vec::new();
        encode_hdr(&hdr, Some(&[14, 100, 255]), &mut bytes).unwrap();
        let snapshot = decode_hdr(&bytes, [80., 200.], 0).unwrap();
        let image = snapshot.hdr.unwrap();
        assert_eq!(image.as_bytes(), hdr.as_bytes());
        assert_eq!(image.sdr_white_nits(), 200.);
        assert_eq!(snapshot.preview.get_pixel(1, 0)[3], 100);
    }

    #[test]
    fn history_caps_and_disabling_disk_retention_apply_to_existing_shots() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            images: 1,
            regions: 1,
            bytes: 1024,
            persist: true,
        };
        let mut store = Store::open(dir.path().into(), limits);
        let image = RgbaImage::from_pixel(8, 8, image::Rgba([9, 29, 43, 255]));
        store.add(RgbaImage::new(8, 8), ImageInfo::default());
        store.add(
            image.clone(),
            ImageInfo {
                scale: 2.,
                radius: 3.,
                decoration: Some(FrameDecoration::default()),
            },
        );
        store.region(RecentRegion::Rect([2, 4, 8, 8]));
        store.region(RecentRegion::Rect([-400, 80, 8, 8]));
        drop(store);

        let mut store = Store::open(dir.path().into(), limits);
        assert_eq!(
            store.index.regions,
            vec![RecentRegion::Rect([-400, 80, 8, 8])]
        );
        let (snapshot, index, count, info) = store.load(0, 0).unwrap();
        assert_eq!((info.scale, info.radius), (2., 3.));
        assert!(info.decoration.is_some());
        assert_eq!((snapshot.preview, index, count), (image.clone(), 0, 1));
        store.clear(false, true);
        assert!(store.index.regions.is_empty());
        store.region(RecentRegion::Rect([-400, 80, 8, 8]));
        store.configure(Limits {
            persist: false,
            ..limits
        });
        assert_eq!(store.load(0, 0).unwrap().0.preview, image);
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        store.clear(true, false);
        assert!(store.load(0, 0).is_none());
        assert_eq!(store.index.regions.len(), 1);
    }
}
