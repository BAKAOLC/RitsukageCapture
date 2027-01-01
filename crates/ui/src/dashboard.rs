use super::*;
use egui::{
    pos2, vec2, Align2, Button, Color32 as C, FontId, Rect, Response, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
mod recent;
use recent::{Entry, Preview};

pub(super) fn color(argb: u32) -> C {
    let [a, r, g, b] = argb.to_be_bytes();
    C::from_rgba_unmultiplied(r, g, b, a)
}
const MUTED: C = C::from_rgb(97, 106, 119);
const INK: C = C::from_rgb(28, 31, 35);
pub(super) fn apply_style(ctx: &Context, settings: &Settings) {
    let primary = color(settings.appearance.accent);
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::unique("selection-appearance"),
            settings.appearance,
        )
    });
    selection::configure_tools(ctx, settings.appearance.toolbar_size);
    ctx.set_theme(match settings.theme.as_str() {
        "dark" => egui::ThemePreference::Dark,
        "light" => egui::ThemePreference::Light,
        _ => egui::ThemePreference::System,
    });
    ctx.all_styles_mut(|style| {
        style.animation_time = 0.;
        style.spacing.button_padding = vec2(9., 4.);
        style.spacing.interact_size.y = 28.;
        style.spacing.item_spacing = vec2(7., 5.);
        let v = &mut style.visuals;
        let dark = v.dark_mode;
        let bg = if dark {
            C::from_rgb(32, 33, 36)
        } else {
            C::WHITE
        };
        let fg = if dark {
            C::from_rgb(240, 241, 243)
        } else {
            INK
        };
        let accent = if dark {
            primary.lerp_to_gamma(C::WHITE, 0.38)
        } else {
            primary
        };
        let outline = if dark {
            C::from_white_alpha(53)
        } else {
            C::from_black_alpha(26)
        };
        v.error_fg_color = if dark {
            C::from_rgb(255, 180, 171)
        } else {
            C::from_rgb(179, 38, 30)
        };
        v.panel_fill = bg;
        v.window_fill = bg;
        v.hyperlink_color = accent;
        v.selection.bg_fill = accent.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(1., accent);
        v.extreme_bg_color = if dark {
            C::from_rgb(43, 45, 49)
        } else {
            C::from_rgb(248, 249, 250)
        };
        v.widgets.noninteractive.fg_stroke.color = fg;
        v.widgets.noninteractive.bg_stroke.color = outline;
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = 4.into();
            w.expansion = 0.;
            w.fg_stroke.color = fg;
            w.bg_stroke = Stroke::new(1., outline);
            w.weak_bg_fill = v.extreme_bg_color;
        }
        v.widgets.hovered.weak_bg_fill = if dark {
            C::from_rgb(52, 66, 85)
        } else {
            C::from_rgb(234, 245, 255)
        };
        v.widgets.hovered.bg_stroke.color = accent;
        v.widgets.active.weak_bg_fill = v.selection.bg_fill;
    });
}

#[derive(Default)]
pub(super) struct Launcher {
    since: u64,
    recent: Vec<Entry>,
    preview: Option<Preview>,
    copy: Option<Receiver<Result<image::RgbaImage, String>>>,
    opening: Option<Receiver<(PathBuf, Tool)>>,
    scan: Option<RecentScan>,
    directory: Option<PathBuf>,
    windows: Vec<ritsukage_desktop::WindowInfo>,
    hdr_displays: Vec<ritsukage_desktop::MonitorInfo>,
    search: String,
}
struct RecentScan {
    result: Receiver<Vec<Entry>>,
    published: usize,
}
impl Launcher {
    pub(super) fn new(since: u64) -> Self {
        Self {
            since,
            ..Default::default()
        }
    }
    pub(super) fn clear(&mut self, since: u64) {
        self.since = since;
        self.recent.clear();
        self.scan = None;
    }

    pub(super) fn add(&mut self, path: PathBuf) {
        if let Some(scan) = &mut self.scan {
            if !self.recent[..scan.published].iter().any(|f| f.path == path) {
                scan.published = (scan.published + 1).min(20);
            }
        }
        self.recent.retain(|f| f.path != path);
        self.recent.insert(0, Entry::new(path));
        self.recent.truncate(20);
    }
    pub(super) fn refresh(&mut self, ctx: &Context, dir: &Path) {
        if self.directory.as_deref() != Some(dir) {
            self.directory = Some(dir.into());
            self.recent.clear();
        } else if self.scan.is_some() {
            return;
        }
        let (tx, result) = mpsc::channel();
        self.scan = Some(RecentScan {
            result,
            published: 0,
        });
        let ctx = ctx.clone();
        let dir = dir.to_owned();
        let since = self.since;
        std::thread::spawn(move || {
            if tx.send(Self::read_recent(&dir, since)).is_ok() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
    }
    pub(super) fn poll(&mut self, status: &mut String) {
        self.poll_copy(status);
        let Some(scan) = &self.scan else { return };
        match scan.result.try_recv() {
            Ok(mut files) => {
                // Captures finished during the scan may live outside this folder.
                let mut previous = self.recent.split_off(scan.published);
                files.retain(|file| !self.recent.iter().any(|f| f.path == file.path));
                for mut file in files.into_iter().take(20 - scan.published) {
                    if let Some(index) = previous.iter().position(|old| old.matches(&file)) {
                        file = previous.swap_remove(index);
                    }
                    self.recent.push(file);
                }
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.scan = None;
    }
    fn read_recent(dir: &Path, since: u64) -> Vec<Entry> {
        let mut paths = std::collections::BTreeSet::new();
        if let Ok(files) = std::fs::read_dir(dir) {
            for entry in files.flatten() {
                let path = entry.path();
                if !media(&path) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let modified = meta.modified().unwrap_or(UNIX_EPOCH);
                if modified
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    < since as u128
                {
                    continue;
                }
                paths.insert((modified, path, meta.len()));
                if paths.len() > 20 {
                    paths.pop_first();
                }
            }
        }
        paths
            .into_iter()
            .rev()
            .map(|(time, path, len)| Entry::from_metadata(path, time, len))
            .collect()
    }
}
fn media(path: &Path) -> bool {
    matches!(
        path.extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "apng" | "mp4" | "webm" | "avif" | "pdf"
    )
}
fn glyph(ui: &Ui, c: egui::Pos2, tool: Tool, tint: C, scale: f32) {
    let painter = ui.painter();
    let p = |x, y| c + vec2(x, y) * scale;
    let s = Stroke::new(1.65 * scale, tint);
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| p(x, y)).collect(),
            s,
        ));
    };
    let rect = |x, y, w, h| {
        painter.rect_stroke(
            Rect::from_min_size(p(x, y), vec2(w, h) * scale),
            2.,
            s,
            StrokeKind::Middle,
        );
    };
    match tool {
        Tool::Screenshot => {
            for a in [-1., 1.] {
                for b in [-1., 1.] {
                    line(&[(a * 4., b * 10.), (a * 10., b * 10.), (a * 10., b * 4.)]);
                }
            }
            painter.circle_stroke(c, 4.5 * scale, s);
        }
        Tool::QuickRecording => {
            rect(-10., -8., 20., 16.);
            painter.add(egui::Shape::convex_polygon(
                vec![p(-2.6, -4.), p(4., 0.), p(-2.6, 4.)],
                tint,
                Stroke::NONE,
            ));
        }
        Tool::VideoRecording | Tool::VideoReview => {
            rect(-11., -7., 15., 14.);
            line(&[(4., -2.), (10., -6.), (10., 6.), (4., 2.)]);
        }
        Tool::LongScreenshot => {
            rect(-7., -10., 14., 20.);
            line(&[(0., -6.), (0., 6.)]);
            line(&[(-3., 2.), (0., 6.), (3., 2.)]);
        }
        Tool::ImageEditor | Tool::ImageDocument(_) => {
            rect(-10., -8., 20., 16.);
            line(&[(-9., 3.), (-4., -1.), (0., 3.), (5., -3.), (10., 2.)]);
            painter.circle_filled(p(-4., -4.), 1.4 * scale, tint);
        }
        Tool::AnimationEditor => {
            rect(-10., -8., 20., 16.);
            for i in [-6., 6.] {
                line(&[(i, -8.), (i, 8.)]);
            }
            line(&[(-10., 0.), (10., 0.)]);
        }
        Tool::ScriptEditor => {
            line(&[(-6., -5.), (-11., 0.), (-6., 5.)]);
            line(&[(6., -5.), (11., 0.), (6., 5.)]);
            line(&[(2., -9.), (-2., 9.)]);
        }
        Tool::Pins => {
            line(&[
                (-6., -9.),
                (6., -9.),
                (4., -8.),
                (4., -1.),
                (8., 3.),
                (-8., 3.),
                (-4., -1.),
                (-4., -8.),
                (-6., -9.),
            ]);
            line(&[(0., 3.), (0., 10.)]);
        }
        Tool::Translation => {
            painter.text(
                c,
                Align2::CENTER_CENTER,
                tr!(translate_glyph),
                FontId::proportional(20. * scale),
                tint,
            );
        }
        Tool::Settings => {
            for (y, x) in [(-6., 3.), (0., -4.), (6., 2.)] {
                line(&[(-9., y), (x - 2., y)]);
                line(&[(x + 2., y), (9., y)]);
                painter.circle_stroke(p(x, y), 2. * scale, s);
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Symbol {
    Tool(Tool),
    Ocr,
    Refresh,
    Folder,
    More,
    Clock,
    Down,
    Download,
    Document,
    Keys,
}

fn symbol(ui: &Ui, c: egui::Pos2, icon: Symbol, color: C, scale: f32) {
    let p = ui.painter();
    let pt = |x, y| c + vec2(x, y) * scale;
    let stroke = Stroke::new(1.65 * scale, color);
    let path = |points: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            points.iter().map(|&(x, y)| pt(x, y)).collect(),
            stroke,
        ));
    };
    match icon {
        Symbol::Tool(tool) => glyph(ui, c, tool, color, scale),
        Symbol::Folder => {
            path(&[
                (-10., 7.),
                (-10., -8.),
                (-3., -8.),
                (0., -5.),
                (9., -5.),
                (9., -1.),
            ]);
            path(&[(-10., 7.), (-7., -1.), (11., -1.), (8., 7.), (-10., 7.)]);
        }
        Symbol::Refresh => {
            let points = (0..=22)
                .map(|i| c + Vec2::angled(-0.5 - i as f32 * 0.24) * 8.4 * scale)
                .collect();
            p.add(egui::Shape::line(points, stroke));
            path(&[(2., -4.), (7.5, -4.), (7.5, -9.5)]);
        }
        Symbol::More => {
            for x in [-6., 0., 6.] {
                p.circle_filled(pt(x, 0.), 1.55 * scale, color);
            }
        }
        Symbol::Down => path(&[(-5., -2.), (0., 3.), (5., -2.)]),
        Symbol::Download => {
            path(&[(0., -9.), (0., 4.)]);
            path(&[(-5., -1.), (0., 4.), (5., -1.)]);
            path(&[(-8., 4.), (-8., 9.), (8., 9.), (8., 4.)]);
        }
        Symbol::Document => {
            path(&[
                (-8., -10.),
                (2., -10.),
                (8., -4.),
                (8., 10.),
                (-8., 10.),
                (-8., -10.),
            ]);
            path(&[(2., -10.), (2., -4.), (8., -4.)]);
            path(&[(-4., 1.), (4., 1.)]);
            path(&[(-4., 5.), (2., 5.)]);
        }
        Symbol::Clock => {
            p.circle_stroke(c, 9. * scale, stroke);
            path(&[(0., -5.), (0., 0.), (4., 2.)]);
        }
        Symbol::Ocr => {
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    path(&[(x * 5., y * 10.), (x * 10., y * 10.), (x * 10., y * 5.)]);
                }
            }
            path(&[(-5., -3.), (-5., -5.), (5., -5.), (5., -3.)]);
            path(&[(0., -5.), (0., 5.)]);
            path(&[(-2.5, 5.), (2.5, 5.)]);
        }
        Symbol::Keys => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(22., 15.) * scale),
                2.,
                stroke,
                StrokeKind::Middle,
            );
            for x in [-7., -2.4, 2.4, 7.] {
                for y in [-4., 0.] {
                    p.circle_filled(pt(x, y), 1.15 * scale, color);
                }
            }
            path(&[(-5., 4.), (5., 4.)]);
        }
    }
}

fn hit(ui: &Ui, rect: Rect, label: &str) -> Response {
    let response = ui.interact(rect, ui.scope_id().with(label), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn flat(ui: &Ui, rect: Rect, label: &str) -> (Response, C) {
    let res = hit(ui, rect, label);
    let active = res.hovered()
        || res.has_focus()
        || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&res));
    let tint = if active {
        ui.painter()
            .rect_filled(rect, 5., ui.visuals().widgets.hovered.weak_bg_fill);
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().text_color()
    };
    (res, tint)
}

fn icon_button(ui: &Ui, rect: Rect, icon: Symbol, label: &str) -> Response {
    let (res, tint) = flat(ui, rect, label);
    symbol(ui, rect.center(), icon, tint, 0.75);
    res.on_hover_text(label)
}

fn sidebar_button(ui: &Ui, rect: Rect, icon: Symbol, label: &str) -> Response {
    if rect.width() < 50. {
        return icon_button(ui, rect, icon, label);
    }
    let (res, tint) = flat(ui, rect, label);
    let mid = rect.center().y;
    symbol(ui, pos2(rect.left() + 17., mid), icon, tint, 0.76);
    ui.painter().text(
        pos2(rect.left() + 34., mid),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.),
        tint,
    );
    res
}

fn heading(ui: &Ui, rect: Rect, text: &str, size: f32) {
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(size),
        ui.visuals().strong_text_color(),
    );
}

fn path_menu(button: &Response, path: &Path, action: &str) -> bool {
    let mut clicked = false;
    button.context_menu(|ui| {
        ui.set_max_width(320.);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        clicked = ui
            .add(Button::new(format!("{action}  {name}")).truncate())
            .on_hover_text(path.display().to_string())
            .clicked();
        if clicked {
            ui.close();
        }
    });
    clicked
}

fn capture_button(ui: &Ui, rect: Rect, tool: Tool) -> (Response, Option<Response>) {
    let split = tool == Tool::Screenshot;
    let mut body = rect;
    let extra = split.then(|| {
        body.max.x -= 30.;
        let btn = Rect::from_min_max(body.right_top(), rect.max);
        hit(ui, btn, tr!(more_captures))
    });
    let main = hit(ui, body, tool.title());
    let v = ui.visuals();
    let primary = v.hyperlink_color;
    let p = ui.painter();
    let hovered = main.hovered() || main.has_focus();
    let (ink, caption) = if split {
        let on = if primary.intensity() > 0.52 {
            C::from_gray(18)
        } else {
            C::WHITE
        };
        let fill = if main.is_pointer_button_down_on() {
            primary.lerp_to_gamma(C::BLACK, 0.18)
        } else if hovered {
            primary.lerp_to_gamma(on, 0.10)
        } else {
            primary
        };
        p.rect_filled(rect, 8., fill);
        let arrow = extra.as_ref().unwrap();
        if arrow.hovered() || arrow.has_focus() {
            p.rect_filled(arrow.rect.shrink(3.), 6., primary.lerp_to_gamma(on, 0.16));
        }
        let x = arrow.rect.left();
        p.line_segment(
            [
                pos2(x, rect.center().y - 14.),
                pos2(x, rect.center().y + 14.),
            ],
            Stroke::new(1., on.gamma_multiply(0.38)),
        );
        symbol(ui, arrow.rect.center(), Symbol::Down, on, 0.85);
        (on, on)
    } else {
        let style = ui.style().interact(&main);
        p.rect(
            rect,
            8.,
            style.weak_bg_fill,
            if hovered {
                Stroke::new(1., primary)
            } else {
                style.bg_stroke
            },
            StrokeKind::Inside,
        );
        (primary, v.text_color())
    };
    glyph(ui, body.center() - vec2(0., 12.), tool, ink, 1.15);
    let label = if rect.width() < 108. {
        match tool {
            Tool::Screenshot => tr!(compact_screenshot),
            Tool::QuickRecording => tr!(compact_quick_recorder),
            Tool::VideoRecording => tr!(compact_video_recorder),
            _ => tool.title(),
        }
    } else {
        tool.title()
    };
    p.text(
        body.center() + vec2(0., 16.),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(if rect.width() < 122. { 13. } else { 14. }),
        caption,
    );
    (main, extra)
}

impl CaptureApp {
    pub(super) fn dashboard(&mut self, ui: &mut Ui) {
        if let Some(pending) = &self.launcher.opening {
            match pending.try_recv() {
                Ok((path, tool)) => self.open_recent_tool(&path, tool),
                Err(mpsc::TryRecvError::Disconnected) => self.launcher.opening = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.launcher.directory.as_deref() != Some(&self.settings.output_directory) {
            self.launcher
                .refresh(ui.ctx(), &self.settings.output_directory);
        }
        let rect = ui.max_rect();
        ui.set_min_size(rect.size());
        let p = ui.painter().clone();
        let muted = if ui.visuals().dark_mode {
            C::from_gray(181)
        } else {
            MUTED
        };
        let edge = ui.visuals().widgets.noninteractive.bg_stroke;
        let nav_width = if rect.width() < 570. {
            52.
        } else if english() {
            156.
        } else {
            136.
        };
        let side = Rect::from_min_size(rect.min, vec2(nav_width, rect.height()));
        p.rect_filled(rect, 0., ui.visuals().panel_fill);
        let band = if ui.visuals().dark_mode {
            C::from_rgb(26, 27, 30)
        } else {
            C::from_rgb(245, 246, 248)
        };
        p.rect_filled(side, 0., band);
        p.line_segment([side.right_top(), side.right_bottom()], edge);
        self.sidebar(ui, side, muted);
        let main = Rect::from_min_max(side.right_top() + vec2(18., 0.), rect.max - vec2(18., 0.));
        let left = main.left();
        let top = main.top();
        let at = |x, y, w, h| Rect::from_min_size(pos2(left + x, top + y), vec2(w, h));
        heading(ui, at(0., 12., 120., 28.), tr!(capture), 17.);
        self.delay_menu(ui, at(main.width() - 118., 11., 118., 30.));
        let w = (main.width() - 20.) / 3.;
        for (index, tool) in [Tool::Screenshot, Tool::QuickRecording, Tool::VideoRecording]
            .into_iter()
            .enumerate()
        {
            let r = at((w + 10.) * index as f32, 49., w, 82.);
            let (button, dropdown) = capture_button(ui, r, tool);
            if button.on_hover_text(tool.description()).clicked() {
                self.open_tool(tool);
            }
            if let Some(btn) = dropdown {
                self.screenshot_menu(btn);
            }
        }
        heading(ui, at(0., 148., 130., 28.), tr!(recent_files), 15.);
        let folder_width = if english() { 119. } else { 108. };
        let right = main.width() - folder_width;
        if icon_button(
            ui,
            at(right - 32., 147., 28., 28.),
            Symbol::Refresh,
            tr!(refresh),
        )
        .clicked()
        {
            self.launcher
                .refresh(ui.ctx(), &self.settings.output_directory);
        }
        let folder = sidebar_button(
            ui,
            at(right, 147., folder_width, 28.),
            Symbol::Folder,
            tr!(open_folder),
        )
        .on_hover_text(self.settings.output_directory.display().to_string());
        if folder.clicked() {
            self.open_folder();
        }
        if folder.secondary_clicked() || folder.context_menu_opened() {
            if let Some(dir) = self
                .selected_output_directory()
                .filter(|path| path_menu(&folder, path, tr!(open_containing_folder)))
            {
                let dir = dir.to_owned();
                self.open_path(&dir);
            }
        }
        let bottom = main.bottom() - 35.;
        let list = Rect::from_min_max(
            pos2(left - 6., top + 175.),
            pos2(main.right() + 6., bottom - 6.),
        );
        self.recent_files(ui, list, muted);
        p.hline(side.right()..=rect.right(), bottom, edge);
        let status = Rect::from_min_max(pos2(left, bottom), main.max);
        self.status_bar(ui, status, muted);
        if let Some(path) = ui
            .ctx()
            .input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
        {
            self.open_recent(&path);
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, side: Rect, muted: C) {
        let compact = side.height() < 350. || side.width() < 100.;
        let first = if compact { 6. } else { 45. };
        let gap = ((side.height() - first - 24.) / 8.).clamp(23., 39.);
        let row = |y| {
            Rect::from_min_size(
                side.min + vec2(7., y),
                vec2(side.width() - 14., gap.min(34.)),
            )
        };
        if !compact {
            ui.painter().text(
                side.min + vec2(17., 26.),
                Align2::LEFT_CENTER,
                tr!(toolbox),
                FontId::proportional(13.),
                muted,
            );
        }
        for (i, tool) in [Tool::ImageEditor, Tool::AnimationEditor, Tool::ScriptEditor]
            .into_iter()
            .enumerate()
        {
            let button = sidebar_button(
                ui,
                row(first + gap * i as f32),
                Symbol::Tool(tool),
                tool.title(),
            );
            if button.clicked() {
                self.open_tool(tool);
            }
            if tool == Tool::AnimationEditor
                && (button.secondary_clicked() || button.context_menu_opened())
            {
                if self
                    .selected_animation()
                    .is_some_and(|path| path_menu(&button, path, tr!(edit)))
                {
                    self.edit_last_animation();
                }
            }
        }
        let group = first + gap * 3. + 13.;
        ui.painter().hline(
            (side.left() + 15.)..=(side.right() - 15.),
            side.top() + group - 8.,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        if sidebar_button(ui, row(group), Symbol::Tool(Tool::Pins), Tool::Pins.title()).clicked() {
            self.open_tool(Tool::Pins);
        }
        if sidebar_button(ui, row(group + gap), Symbol::Ocr, tr!(text_recognition)).clicked() {
            self.select_interactive(Mode::Ocr);
        }
        if sidebar_button(
            ui,
            row(group + 2. * gap),
            Symbol::Tool(Tool::Translation),
            Tool::Translation.title(),
        )
        .clicked()
        {
            self.open_tool(Tool::Translation);
        }
        if sidebar_button(
            ui,
            row(side.height() - 2. * gap - 5.),
            Symbol::Folder,
            tr!(dashboard_open_file_dialog),
        )
        .clicked()
        {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter(
                    tr!(media_and_presets),
                    &[
                        "png", "jpg", "jpeg", "gif", "apng", "webp", "bmp", "avif", "pdf", "mp4",
                        "webm", "rgpreset", "rgs", "json",
                    ],
                )
                .pick_file()
            {
                self.open_recent(&path);
            }
        }
        let settings = sidebar_button(
            ui,
            row(side.height() - gap - 5.),
            Symbol::Tool(Tool::Settings),
            Tool::Settings.title(),
        )
        .on_hover_text(tr!(dashboard_quick_settings_hint));
        if settings.clicked() {
            self.open_tool(Tool::Settings);
        }
        let was_open = settings.context_menu_opened();
        egui::Popup::context_menu(&settings)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.quick_options(ui));
        if was_open && !settings.context_menu_opened() {
            self.persist();
        }
    }

    fn delay_menu(&mut self, ui: &mut Ui, r: Rect) {
        let delay = self.settings.capture_delay;
        let (btn, ink) = flat(ui, r, tr!(capture_delay));
        let text = if delay == 0 {
            tr!(no_capture_delay).to_owned()
        } else {
            tr!(dashboard_capture_delay_seconds, delay)
        };
        let mid = r.center().y;
        let color = if delay == 0 {
            ink
        } else {
            ui.visuals().hyperlink_color
        };
        let caption = ui
            .painter()
            .layout_no_wrap(text, FontId::proportional(13.), color);
        let x = r.right() - 24. - caption.size().x;
        symbol(ui, pos2(x - 15., mid), Symbol::Clock, color, 0.8);
        ui.painter()
            .galley(pos2(x, mid - caption.size().y / 2.), caption, color);
        symbol(ui, pos2(r.right() - 10., mid), Symbol::Down, color, 0.72);
        egui::Popup::menu(&btn).show(|ui| {
            ui.set_min_width(140.);
            for seconds in [0, 3, 5, 10] {
                let text = if seconds == 0 {
                    tr!(no_capture_delay).to_owned()
                } else {
                    tr!(dashboard_duration_seconds, seconds)
                };
                if ui
                    .selectable_value(&mut self.settings.capture_delay, seconds, text)
                    .clicked()
                {
                    ui.close();
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(tr!(custom));
                ui.add(
                    egui::DragValue::new(&mut self.settings.capture_delay)
                        .range(0..=60)
                        .suffix(tr!(seconds_suffix)),
                );
            });
        });
        if delay != self.settings.capture_delay {
            self.persist();
        }
    }
    fn status_bar(&mut self, ui: &mut Ui, r: Rect, muted: C) {
        let active = self.tasks.activity() + self.operations.len();
        let tint = if active > 0 || self.busy() {
            ui.visuals().hyperlink_color
        } else if ui.visuals().dark_mode {
            C::from_rgb(90, 194, 128)
        } else {
            C::from_rgb(42, 149, 85)
        };
        ui.painter()
            .circle_filled(r.left_center() + vec2(4., 0.), 3.5, tint);
        let separator = self.version_label(ui, r, muted) - 10.;
        ui.painter().vline(
            separator,
            r.center().y - 7.0..=r.center().y + 7.0,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let (title, help) = if self.shortcuts_enabled {
            (tr!(shortcuts_enabled), tr!(suspend_global_shortcuts))
        } else {
            (tr!(shortcuts_paused), tr!(enable_global_shortcuts))
        };
        let color = if self.shortcut_error().is_some() {
            ui.visuals().error_fg_color
        } else {
            muted
        };
        let caption = ui
            .painter()
            .layout_no_wrap(title.into(), FontId::proportional(12.), color);
        let button = Rect::from_min_max(
            pos2(separator - caption.size().x - 41., r.top() + 4.),
            pos2(separator - 5., r.bottom() - 4.),
        );
        let status = if active > 0 {
            tr!(
                dashboard_background_task_status,
                active,
                self.output_message
            )
        } else {
            self.output_message.clone()
        };
        let rect = Rect::from_min_max(
            r.left_top() + vec2(15., 0.),
            button.left_bottom() - vec2(6., -4.),
        );
        let line = ui.painter().layout_job(egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::truncate_at_width(rect.width()),
            ..egui::text::LayoutJob::simple_singleline(
                status.clone(),
                FontId::proportional(12.),
                muted,
            )
        });
        ui.painter().galley(
            rect.left_center() - vec2(0., line.size().y * 0.5),
            line,
            muted,
        );
        ui.interact(rect, ui.scope_id().with("status"), Sense::hover())
            .on_hover_text(status);
        let (res, _) = flat(ui, button, help);
        let x = button.left() + 30.;
        symbol(ui, pos2(x - 16., r.center().y), Symbol::Keys, color, 0.71);
        ui.painter().galley(
            pos2(x, r.center().y - caption.size().y / 2.),
            caption,
            color,
        );
        if res
            .on_hover_text(self.shortcut_error().unwrap_or(help))
            .clicked()
        {
            self.tray_action(ui.ctx(), TrayAction::ToggleShortcuts);
        }
    }

    fn version_label(&mut self, ui: &Ui, r: Rect, muted: C) -> f32 {
        let update = self.preferences.available_update();
        let (offset, color) = if update.is_some() {
            (20., ui.visuals().hyperlink_color)
        } else {
            (0., muted)
        };
        let version = ui.painter().text(
            r.right_center() - vec2(offset, 0.),
            Align2::RIGHT_CENTER,
            ritsukage_update_core::VERSION,
            FontId::proportional(11.5),
            color,
        );
        if let Some(update) = update {
            let link = Rect::from_min_max(
                pos2(version.left() - 4., r.top() + 4.),
                r.right_bottom() - vec2(0., 4.),
            );
            symbol(
                ui,
                r.right_center() - vec2(7., 0.),
                Symbol::Download,
                color,
                0.7,
            );
            if hit(ui, link, tr!(download_update))
                .on_hover_text(tr!(dashboard_update_available, update.version))
                .clicked()
            {
                self.open_path(&PathBuf::from(&update.url));
            }
        }
        version.left()
    }

    fn screenshot_menu(&mut self, button: Response) {
        let button = button.on_hover_text(tr!(more_captures));
        if button.clicked() {
            self.launcher.windows = ritsukage_desktop::window_details().unwrap_or_default();
            self.launcher.hdr_displays = if ritsukage_desktop::hdr_supported() {
                ritsukage_desktop::monitor_details().unwrap_or_default()
            } else {
                Vec::new()
            };
            self.launcher.search.clear();
        }
        egui::Popup::menu(&button).width(260.).show(|ui| {
            ui.set_width(260.);
            if ui.button(tr!(save_full_screen_as_png)).clicked() {
                self.enqueue(Action::Grab(Target::default()));
                ui.close();
            }
            if !self.launcher.hdr_displays.is_empty() {
                let mut monitor = None;
                ui.menu_button(tr!(hdr_screenshot), |ui| {
                    for display in &self.launcher.hdr_displays {
                        let name = if display.friendly_name.is_empty() {
                            &display.name
                        } else {
                            &display.friendly_name
                        };
                        if ui
                            .button(format!("{name}  {} × {}", display.width, display.height))
                            .clicked()
                        {
                            monitor = Some(display.id);
                            ui.close();
                        }
                    }
                });
                if monitor.is_some() {
                    self.select(
                        Mode::Hdr,
                        Target {
                            monitor,
                            ..Default::default()
                        },
                    );
                    ui.close();
                }
            }
            if let Some((area, _)) = self.last_screenshot {
                if ui
                    .button(tr!(dashboard_last_area_dimensions, area[2], area[3]))
                    .clicked()
                {
                    self.enqueue(Action::Grab(Target {
                        desktop_region: Some(area),
                        ..Default::default()
                    }));
                    ui.close();
                }
            }
            ui.separator();
            ui.label(tr!(windows));
            ui.add(
                egui::TextEdit::singleline(&mut self.launcher.search)
                    .hint_text(tr!(dashboard_find_window_placeholder)),
            );
            let mut window = None;
            egui::ScrollArea::vertical()
                .max_height(196.)
                .show(ui, |ui| {
                    let query = self.launcher.search.to_lowercase();
                    for w in &self.launcher.windows {
                        if w.minimized
                            || w.pid == std::process::id()
                            || w.title.is_empty()
                            || !w.title.to_lowercase().contains(&query)
                        {
                            continue;
                        }
                        if ui
                            .add(Button::new(&w.title).truncate().frame(false))
                            .clicked()
                        {
                            window = Some(w.id);
                            ui.close();
                        }
                    }
                });
            if let Some(id) = window {
                self.select(
                    Mode::Screenshot,
                    Target {
                        window: Some(id),
                        ..Default::default()
                    },
                );
            }
        });
    }
    fn open_recent(&mut self, path: &Path) {
        self.launcher.opening = None;
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let tool = match ext.as_str() {
            "rgs" | "rgpreset" | "json" => Tool::ScriptEditor,
            "gif" | "apng" => Tool::AnimationEditor,
            "webp" | "png" => {
                let (tx, result) = mpsc::channel();
                self.launcher.opening = Some(result);
                let ctx = self.ctx.clone();
                let path = path.to_owned();
                std::thread::spawn(move || {
                    let tool = recent::image_tool(&path, &ext.to_ascii_uppercase());
                    if tx.send((path, tool)).is_ok() {
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                });
                return;
            }
            "mp4" | "webm" => {
                self.review_path(path);
                return;
            }
            "avif" | "pdf" => {
                self.open_path(path);
                return;
            }
            _ => Tool::ImageEditor,
        };
        self.open_recent_tool(path, tool);
    }

    fn open_recent_tool(&mut self, path: &Path, tool: Tool) {
        self.launcher.opening = None;
        let result = if tool == Tool::ScriptEditor {
            self.script.open(path).map(|()| tool)
        } else {
            self.editor_tools
                .open_file(path, tool == Tool::AnimationEditor)
        };
        match result {
            Ok(tool) => self.present(tool),
            Err(e) => self.output_message = e,
        }
    }
}
