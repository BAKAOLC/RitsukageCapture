use super::*;
use chrono::{DateTime, Local, NaiveDateTime};
use egui::{ColorImage, Pos2, TextureHandle, TextureOptions};
use ritsukage_settings_core::storage::AfterSave;
use std::io::{BufReader, Read};

const ROW: f32 = 54.;
const THUMBNAIL_LIMIT: u64 = 12 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Animation,
    Video,
    Document,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Image => tr!(picture),
            Self::Animation => tr!(animation),
            Self::Video => tr!(video),
            Self::Document => tr!(document),
        }
    }
    fn icon(self) -> Symbol {
        match self {
            Self::Image => Symbol::Tool(Tool::ImageEditor),
            Self::Animation => Symbol::Tool(Tool::AnimationEditor),
            Self::Video => Symbol::Tool(Tool::VideoRecording),
            Self::Document => Symbol::Document,
        }
    }
}

pub(super) struct Entry {
    pub path: PathBuf,
    name: String,
    date: String,
    modified: String,
    size: String,
    format: String,
    kind: Kind,
    dimensions: Option<String>,
    stat: Option<(SystemTime, u64)>,
    preview: Option<TextureHandle>,
    queued: bool,
}

impl Entry {
    // Published files can arrive on the UI thread. Defer all file access to the visible-row worker.
    pub(super) fn new(path: PathBuf) -> Self {
        let format = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_uppercase();
        let kind = match format.as_str() {
            "MP4" | "WEBM" => Kind::Video,
            "APNG" | "GIF" => Kind::Animation,
            "PDF" => Kind::Document,
            _ => Kind::Image,
        };
        let (name, date) = match capture_time(&path) {
            Some(time) => (
                time.format("%H:%M:%S%.3f").to_string(),
                time.format("%Y-%m-%d").to_string(),
            ),
            None => (
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                String::new(),
            ),
        };
        Self {
            path,
            name,
            date,
            modified: String::new(),
            size: String::new(),
            format,
            kind,
            dimensions: None,
            stat: None,
            preview: None,
            queued: false,
        }
    }

    pub(super) fn from_metadata(path: PathBuf, time: SystemTime, bytes: u64) -> Self {
        let mut file = Self::new(path);
        file.set_stat(time, bytes);
        file
    }

    fn set_stat(&mut self, time: SystemTime, bytes: u64) {
        self.stat = Some((time, bytes));
        let modified: DateTime<Local> = time.into();
        self.modified = modified.format("%Y-%m-%d  %H:%M:%S%.3f").to_string();
        if self.date.is_empty() {
            self.date = modified.format("%m-%d  %H:%M:%S").to_string();
        }
        self.size = if bytes >= 1024 * 1024 * 1024 {
            format!("{:.2} GB", bytes as f64 / 1_073_741_824.)
        } else if bytes >= 1024 * 1024 {
            format!("{:.1} MB", bytes as f64 / 1_048_576.)
        } else {
            format!("{} KB", bytes.div_ceil(1024))
        };
    }

    pub(super) fn matches(&self, new: &Self) -> bool {
        self.path == new.path && self.stat == new.stat
    }

    fn primary(&self) -> FileAction {
        match self.kind {
            Kind::Document => FileAction::Open,
            Kind::Video => FileAction::Video,
            Kind::Image if self.format == "AVIF" => FileAction::Open,
            Kind::Image | Kind::Animation => FileAction::Edit(self.kind),
        }
    }
}

fn capture_time(path: &Path) -> Option<NaiveDateTime> {
    let stem = path.file_stem()?.to_str()?;
    let stem = stem.strip_suffix(".hdr").unwrap_or(stem);
    if let Some(time) = stem
        .strip_prefix("RitsukageCapture_")
        .or_else(|| stem.strip_prefix("RitsukageGif_"))
    {
        return NaiveDateTime::parse_from_str(time, "%Y-%m-%d_%H-%M-%S").ok();
    }
    if let Some(time) = stem.strip_prefix("Video-") {
        return NaiveDateTime::parse_from_str(time, "%Y%m%d-%H%M%S-%3f").ok();
    }
    if let Some(time) = stem.strip_prefix("Recording-") {
        return NaiveDateTime::parse_from_str(time, "%Y%m%d-%H%M%S").ok();
    }
    let (prefix, suffix) = stem.rsplit_once('-')?;
    if suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit()) && prefix.len() == 19 {
        return NaiveDateTime::parse_from_str(prefix, "%Y%m%d-%H%M%S-%3f").ok();
    }
    if suffix.len() == 13
        && matches!(
            prefix,
            "RitsukageCapture-capture" | "RitsukageCapture-screenshot" | "RitsukageCapture-clip"
        )
    {
        return DateTime::from_timestamp_millis(suffix.parse().ok()?)
            .map(|time| time.with_timezone(&Local).naive_local());
    }
    None
}

pub(super) struct Preview {
    path: PathBuf,
    result: Receiver<Loaded>,
}

struct Loaded {
    stat: Option<(SystemTime, u64)>,
    dimensions: Option<(u32, u32)>,
    kind: Kind,
    image: Option<ColorImage>,
}

impl Loaded {
    fn load(path: &Path, format: &str, kind: Kind, stat: Option<(SystemTime, u64)>) -> Self {
        let stat = stat.or_else(|| {
            let metadata = path.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        });
        let mut data = Self {
            stat,
            kind,
            dimensions: None,
            image: None,
        };
        let Some((_, bytes)) = stat else { return data };
        if kind == Kind::Video {
            data.dimensions = ritsukage_review::video_dimensions(path);
        } else if kind != Kind::Document && format != "AVIF" {
            data.dimensions = image_info(path, format, &mut data.kind);
            if bytes <= THUMBNAIL_LIMIT {
                data.image = thumbnail(path);
            }
        }
        data
    }
}

pub(super) fn image_tool(path: &Path, format: &str) -> Tool {
    let mut kind = Kind::Image;
    image_info(path, format, &mut kind);
    if kind == Kind::Animation {
        Tool::AnimationEditor
    } else {
        Tool::ImageEditor
    }
}

fn image_info(path: &Path, format: &str, kind: &mut Kind) -> Option<(u32, u32)> {
    match format {
        "PNG" | "APNG" => {
            let mut decoder = png::Decoder::new(BufReader::new(std::fs::File::open(path).ok()?));
            decoder.set_ignore_text_chunk(true);
            decoder.set_ignore_iccp_chunk(true);
            let reader = decoder.read_info().ok()?;
            let info = reader.info();
            if info.animation_control.is_some() {
                *kind = Kind::Animation;
            }
            Some((info.width, info.height))
        }
        "WEBP" => {
            // VP8X carries the canvas size and animation flag. Avoid walking the frame chunks.
            let mut header = [0; 30];
            let mut file = std::fs::File::open(path).ok()?;
            if file.read_exact(&mut header).is_ok()
                && &header[..4] == b"RIFF"
                && &header[8..16] == b"WEBPVP8X"
            {
                if header[20] & 2 != 0 {
                    *kind = Kind::Animation;
                }
                let size =
                    |i: usize| u32::from_le_bytes([header[i], header[i + 1], header[i + 2], 0]) + 1;
                return Some((size(24), size(27)));
            }
            image::image_dimensions(path).ok()
        }
        _ => image::image_dimensions(path).ok(),
    }
}

fn thumbnail(path: &Path) -> Option<ColorImage> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(32 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let thumb = reader.decode().ok()?.thumbnail(120, 76).into_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [thumb.width() as usize, thumb.height() as usize],
        thumb.as_raw(),
    ))
}

impl Preview {
    fn start(ctx: &Context, entry: &mut Entry) -> Self {
        let path = entry.path.clone();
        let file = path.clone();
        let format = entry.format.clone();
        let kind = entry.kind;
        let stat = entry.stat;
        let ctx = ctx.clone();
        let (tx, result) = mpsc::channel();
        entry.queued = true;
        std::thread::spawn(move || {
            if tx.send(Loaded::load(&file, &format, kind, stat)).is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
        Self { path, result }
    }
}

impl Launcher {
    fn update_preview(&mut self, ctx: &Context) {
        let Some(job) = &self.preview else { return };
        match job.result.try_recv() {
            Ok(loaded) => {
                if let Some(file) = self
                    .recent
                    .iter_mut()
                    .find(|f| f.queued && f.path == job.path)
                {
                    if let Some((time, bytes)) = loaded.stat.filter(|_| file.stat.is_none()) {
                        file.set_stat(time, bytes);
                    }
                    file.kind = loaded.kind;
                    file.dimensions = loaded.dimensions.map(|(w, h)| format!("{w} × {h}"));
                    file.preview = loaded.image.map(|image| {
                        ctx.load_texture("recent-output", image, TextureOptions::LINEAR)
                    });
                }
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.preview = None;
    }

    fn copy_image(&mut self, ctx: &Context, path: PathBuf) {
        let (tx, result) = mpsc::channel();
        self.copy = Some(result);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let image = std::fs::File::open(&path)
                .map_err(|error| error.to_string())
                .and_then(|file| {
                    ritsukage_image_codecs::read_editing_image(BufReader::new(file))
                        .map_err(|error| error.to_string())
                });
            if tx.send(image).is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
    }

    pub(super) fn poll_copy(&mut self, status: &mut String) {
        let Some(result) = &self.copy else { return };
        let image = match result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(tr!(dashboard_image_decoding_interrupted).to_owned())
            }
        };
        self.copy = None;
        *status = match image.and_then(|pixels| selection::publish_clipboard(&pixels, &[])) {
            Ok(()) => tr!(image_copied).into(),
            Err(error) => error,
        };
    }
}

#[derive(Clone, Copy)]
enum FileAction {
    Edit(Kind),
    Video,
    Open,
    Folder,
    Copy,
    CopyPath,
    CopyImage,
}

impl CaptureApp {
    pub(super) fn recent_files(&mut self, ui: &mut Ui, rect: Rect, muted: C) {
        let launcher = &mut self.launcher;
        launcher.update_preview(ui.ctx());
        if launcher.recent.is_empty() {
            if launcher.scan.is_some() {
                ui.place(rect, egui::Spinner::new().size(18.));
            } else {
                let center = rect.center();
                symbol(ui, center - vec2(0., 12.), Symbol::Folder, muted, 1.05);
                ui.painter().text(
                    center + vec2(0., 13.),
                    Align2::CENTER_CENTER,
                    tr!(no_recent_files),
                    FontId::proportional(13.),
                    muted,
                );
            }
            return;
        }
        let mut action = None;
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        body.set_clip_rect(rect.intersect(ui.clip_rect()));
        body.spacing_mut().item_spacing.y = 0.;
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .id_salt("launcher-recent")
            .show_rows(&mut body, ROW, launcher.recent.len(), |ui, visible| {
                for index in visible {
                    let f = &mut launcher.recent[index];
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    if launcher.preview.is_none() && !f.queued {
                        launcher.preview = Some(Preview::start(ui.ctx(), f));
                    }
                    let row_ui =
                        ui.new_child(egui::UiBuilder::new().id_salt(&f.path).max_rect(row));
                    if let Some(a) = file_row(&row_ui, row, f, muted) {
                        action = Some((a, f.path.clone(), f.dimensions.is_none()));
                    }
                }
            });
        if let Some((action, path, unprobed)) = action {
            match action {
                FileAction::Edit(_) if unprobed => self.open_recent(&path),
                FileAction::Edit(kind) => self.open_recent_tool(
                    &path,
                    if kind == Kind::Animation {
                        Tool::AnimationEditor
                    } else {
                        Tool::ImageEditor
                    },
                ),
                FileAction::Video => self.review_path(&path),
                FileAction::Open => self.open_path(&path),
                FileAction::CopyImage => self.launcher.copy_image(ui.ctx(), path),
                FileAction::Folder | FileAction::Copy | FileAction::CopyPath => {
                    let (operation, success) = match action {
                        FileAction::Folder => (AfterSave::OpenFolder, None),
                        FileAction::Copy => (AfterSave::CopyFile, Some(tr!(file_copied))),
                        _ => (AfterSave::CopyPath, Some(tr!(path_copied))),
                    };
                    if success.is_some() {
                        self.launcher.copy = None;
                    }
                    match selection::file_action(&[&path], operation) {
                        Ok(()) => {
                            if let Some(text) = success {
                                self.output_message = text.into();
                            }
                        }
                        Err(error) => self.output_message = error,
                    }
                }
            }
        }
    }
}

fn file_row(ui: &Ui, row: Rect, file: &Entry, muted: C) -> Option<FileAction> {
    let mut target = row;
    target.max.x -= 32.;
    let hit = ui
        .interact(target, ui.scope_id().with("open"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &file.name));
    let p = ui.painter();
    if hit.hovered() || hit.has_focus() || hit.context_menu_opened() {
        p.rect_filled(
            row.shrink2(vec2(0., 1.)),
            6.,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let icon = Rect::from_center_size(pos2(row.left() + 37., row.center().y), vec2(60., 38.));
    p.rect_filled(icon, 4., ui.visuals().extreme_bg_color);
    if let Some(tex) = &file.preview {
        let dim = tex.resolution_vec2();
        let fit = Rect::from_center_size(icon.center(), dim * (icon.size() / dim).min_elem());
        egui::Image::new(tex).corner_radius(4.).paint_at(ui, fit);
    } else {
        symbol(ui, icon.center(), file.kind.icon(), muted, 0.85);
    }
    p.rect_stroke(
        icon,
        4.,
        Stroke::new(0.5, ui.visuals().widgets.noninteractive.bg_stroke.color),
        StrokeKind::Inside,
    );

    let x = icon.right() + 11.;
    let end = target.right() - 8.;
    let top = row.center().y - 10.;
    let bottom = row.center().y + 10.;
    let font = FontId::proportional(11.5);
    let date = p.text(
        pos2(end, top),
        Align2::RIGHT_CENTER,
        &file.date,
        font.clone(),
        muted,
    );
    let size = p.text(
        pos2(end, bottom),
        Align2::RIGHT_CENTER,
        &file.size,
        font.clone(),
        muted,
    );
    let title = p.layout_job(egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width((date.left() - x - 10.).max(0.)),
        ..egui::text::LayoutJob::simple_singleline(
            file.name.clone(),
            FontId::proportional(13.),
            ui.visuals().text_color(),
        )
    });
    p.galley(
        pos2(x, top - title.size().y * 0.5),
        title,
        ui.visuals().text_color(),
    );
    let kind = file.kind.label();
    let format = &file.format;
    let detail = match &file.dimensions {
        Some(dim) => format!("{kind}  ·  {format}  ·  {dim}"),
        None => format!("{kind}  ·  {format}"),
    };
    let width = (size.left() - x - 10.).max(0.);
    let mut info = p.layout_no_wrap(detail.clone(), font.clone(), muted);
    if info.size().x > width {
        let compact = format!("{kind}  ·  {}", file.dimensions.as_ref().unwrap_or(format));
        info = p.layout_job(egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::truncate_at_width(width),
            ..egui::text::LayoutJob::simple_singleline(compact, font, muted)
        });
    }
    p.galley(pos2(x, bottom - info.size().y * 0.5), info, muted);
    let mut action = hit.clicked().then(|| file.primary());
    let more = icon_button(
        ui,
        Rect::from_center_size(pos2(row.right() - 16., row.center().y), Vec2::splat(28.)),
        Symbol::More,
        tr!(more_actions),
    );
    let anchor = hit.id.with("recent-menu-position");
    let open = if hit.secondary_clicked() {
        // The pointer may leave before the next repaint. Anchor to the click itself.
        let pos = hit.interact_pointer_pos().unwrap_or(target.center());
        ui.data_mut(|data| data.insert_temp(anchor, pos));
        Some(egui::SetOpenCommand::Bool(true))
    } else if more.clicked() || more.secondary_clicked() {
        ui.data_mut(|data| data.remove::<Pos2>(anchor));
        Some(egui::SetOpenCommand::Toggle)
    } else {
        None
    };
    let mut menu = egui::Popup::menu(&more)
        .id(egui::Popup::default_response_id(&hit))
        .open_memory(open);
    if let Some(pos) = ui.data(|data| data.get_temp::<Pos2>(anchor)) {
        menu = menu.at_position(pos);
    }
    menu.show(|ui| {
        ui.set_min_width(if english() { 184. } else { 148. });
        let mut item = |ui: &mut Ui, label, op| {
            if ui.button(label).clicked() {
                action = Some(op);
                ui.close();
            }
        };
        let primary = file.primary();
        let caption = match primary {
            FileAction::Edit(Kind::Animation) => tr!(edit_animation),
            FileAction::Edit(_) => tr!(edit_image),
            FileAction::Video => tr!(preview_video),
            _ => tr!(open),
        };
        item(ui, caption, primary);
        if !matches!(primary, FileAction::Open) {
            item(ui, tr!(open_with_default_app), FileAction::Open);
        }
        item(ui, tr!(show_in_folder), FileAction::Folder);
        ui.separator();
        if matches!(primary, FileAction::Edit(Kind::Image)) && file.dimensions.is_some() {
            item(ui, tr!(copy_image), FileAction::CopyImage);
        }
        item(ui, tr!(copy_file), FileAction::Copy);
        item(ui, tr!(copy_path), FileAction::CopyPath);
    });
    hit.on_hover_ui(|ui| {
        ui.label(file.path.display().to_string());
        ui.label(format!("{detail}  ·  {}", file.size));
        if !file.modified.is_empty() {
            ui.label(&file.modified);
        }
    });
    action
}
