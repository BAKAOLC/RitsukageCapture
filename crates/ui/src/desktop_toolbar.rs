use super::{
    actions::Kind, selection, tool_bounds, CaptureApp, Context, Duration, Instant, PathBuf, Tool,
    ViewportBuilder, ViewportId, V,
};
use egui::{
    pos2, vec2, Align2, Button, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, Ui, Vec2,
};
use ritsukage_settings_core::desktop_toolbar::{
    DesktopToolbarMode as Mode, DesktopToolbarPreferences as Preferences, ToolbarItem as Item,
};

#[derive(Default)]
pub(super) struct DesktopToolbar {
    suppressed: bool,
    current_mode: Option<Mode>,
    adjust: Option<Adjustment>,
    icons: Option<Icons>,
    position: Option<Pos2>,
    moved: Option<Instant>,
    flyout_until: Option<Instant>,
    menu: Option<Menu>,
    #[cfg(windows)]
    drop_target: Option<native_drop::Registration>,
    #[cfg(not(windows))]
    display: Option<(Rect, Instant)>,
}

#[derive(Default)]
struct Adjustment {
    groups: [Vec<Item>; 3],
    dragging: Option<Item>,
    placement: Option<Rect>,
    focus: bool,
}

struct Icons {
    atlas: TextureHandle,
    ball: Option<TextureHandle>,
}

#[derive(Clone)]
enum Action {
    Run(Item),
    Settings,
    Adjust,
    HideToday,
    Mode(Mode),
    PinFiles(Vec<PathBuf>),
    PinText(String),
}

struct Menu {
    position: Pos2,
    close_only: bool,
    had_focus: bool,
}

fn kind(id: Item) -> Kind {
    match id {
        Item::Screenshot | Item::Delayed => Kind::Screenshot,
        Item::Pin => Kind::PinClipboard,
        Item::Ocr => Kind::ScreenshotAndCopyText,
        Item::Scroll => Kind::ScreenshotAndScroll,
        Item::Record => Kind::ScreenshotAndRecord,
        Item::Translate => Kind::ScreenshotAndTranslate,
        Item::Table => Kind::ScreenshotAndRecognizeTable,
        Item::Formula => Kind::ScreenshotAndRecognizeFormula,
    }
}

fn label(id: Item) -> &'static str {
    if id == Item::Delayed {
        tr!(delayed_screenshot)
    } else {
        kind(id).label()
    }
}

impl CaptureApp {
    pub(super) fn show_desktop_toolbar(&mut self, ctx: &Context) {
        let blocked = self.busy()
            || self.recording
            || self.selection.is_some()
            || self.tasks.active()
            || self.tasks.foreground().is_some()
            || self.tasks.should_exit();
        let bar = &mut self.desktop_toolbar;
        let prefs = &mut self.settings.desktop_toolbar;
        if !self.hidden || bar.current_mode.is_some_and(|mode| mode != prefs.mode) {
            bar.suppressed = false;
        }
        bar.current_mode = Some(prefs.mode);
        if self.quit || prefs.mode == Mode::Disabled {
            bar.adjust = None;
            bar.icons = None;
        }
        if let Some(wait) = prefs.hidden_for() {
            ctx.request_repaint_after(wait);
        }
        if self.quit || blocked || !bar.visible(prefs) {
            bar.flyout_until = None;
            bar.menu = None;
            bar.position = None;
            #[cfg(windows)]
            {
                bar.drop_target = None;
            }
            return;
        }
        let mut save = false;
        let action = bar.show(ctx, prefs, &mut save);
        if action.is_some() {
            bar.menu = None;
            bar.flyout_until = None;
            ctx.request_repaint();
        }
        match action {
            Some(Action::Run(id)) => {
                let mut args = vec![
                    "actions".into(),
                    "run".into(),
                    "kind".into(),
                    kind(id).name().into(),
                ];
                if id == Item::Delayed {
                    args.extend(["--arg".into(), "delay=3".into()]);
                }
                if let Err(error) = self.actions(ctx, &args) {
                    self.output_message = error;
                }
            }
            Some(Action::Settings) => self.open_tool(Tool::Settings),
            Some(Action::Adjust) => bar.adjust(),
            Some(Action::HideToday) => {
                prefs.hide_today();
                save = true;
            }
            Some(Action::Mode(mode)) => {
                prefs.set_mode(mode);
                save = true;
            }
            Some(Action::PinFiles(paths)) => {
                self.sync_pin_preferences();
                self.pins.drop_files(paths, None);
            }
            Some(Action::PinText(text)) => {
                self.sync_pin_preferences();
                self.pins.drop_text(text);
            }
            None => {}
        }
        if save {
            self.persist();
        }
    }
}

impl DesktopToolbar {
    pub(super) fn new(hidden: bool) -> Self {
        Self {
            suppressed: hidden,
            ..Self::default()
        }
    }

    pub(super) fn visible(&self, prefs: &Preferences) -> bool {
        !self.suppressed
            && prefs.mode != Mode::Disabled
            && (self.adjust.is_some() || prefs.hidden_for().is_none())
    }

    pub(super) fn adjust(&mut self) {
        self.suppressed = false;
        self.adjust.get_or_insert_with(Adjustment::default).focus = true;
    }

    fn show(&mut self, ctx: &Context, prefs: &mut Preferences, save: &mut bool) -> Option<Action> {
        let icons = self.icons.get_or_insert_with(|| Icons::new(ctx));
        let ball = prefs.mode == Mode::FloatingBall;
        let size = if ball {
            Vec2::splat(44.)
        } else {
            row_size(prefs, true)
        };
        let initial = self.position.is_none();
        let mut origin = self
            .position
            .or_else(|| Some(pos2(prefs.left? as f32, prefs.top? as f32)));
        let mut builder = panel("DesktopToolbar", size).with_drag_and_drop(!cfg!(windows));
        let mut scale = units(ctx);
        if let Some(p) = origin.filter(|_| initial) {
            builder = builder.with_position(p / scale);
        }
        let mut action = None;
        let mut hover = false;
        let mut row = Row::default();
        let mut area = Rect::EVERYTHING;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("desktop-toolbar"),
            builder,
            |ui, _| {
                if initial {
                    configure("DesktopToolbar", false);
                    #[cfg(windows)]
                    {
                        self.drop_target = native_drop::Registration::new(ui.ctx());
                    }
                }
                scale = units(ui.ctx());
                let outer = ui.input(|i| i.viewport().outer_rect);
                let actual = outer.map(|r| r.min * scale);
                origin = if initial {
                    origin.or(actual)
                } else {
                    actual.or(origin)
                };
                if let Some(p) = origin {
                    #[cfg(windows)]
                    {
                        area = work_area(p);
                    }
                    #[cfg(not(windows))]
                    {
                        if !self.display.is_some_and(|(bounds, at)| {
                            bounds.contains(p) && at.elapsed() < Duration::from_secs(2)
                        }) {
                            self.display = Some((work_area(p), Instant::now()));
                        }
                        area = self.display.unwrap().0;
                    }
                    let bounded = clamp_position(p, size * scale, area);
                    if actual.is_some_and(|a| a.distance(bounded) > 1.) {
                        ui.ctx()
                            .send_viewport_cmd(V::OuterPosition(bounded / scale));
                    }
                    origin = Some(bounded);
                    if self.position.is_some_and(|old| old != bounded) || p != bounded {
                        prefs.left = Some(bounded.x.round() as i32);
                        prefs.top = Some(bounded.y.round() as i32);
                        self.moved = Some(Instant::now());
                    }
                }
                ui.add_enabled_ui(self.adjust.is_none(), |ui| {
                    surface(ui);
                    if ball {
                        row.ball(ui, icons, prefs);
                        hover = ui.rect_contains_pointer(ui.max_rect());
                    } else {
                        row.toolbar(ui, icons, prefs, true);
                    }
                    row.capture(ui);
                });
                #[cfg(windows)]
                if let Some(drop) = self.drop_target.as_ref().and_then(|d| d.receive()) {
                    if self.adjust.is_none() {
                        row.action = Some(drop);
                    }
                }
                if ui.input(|i| i.viewport().close_requested()) {
                    action = Some(Action::Mode(Mode::Disabled));
                }
            },
        );
        self.position = origin;
        if let Some(moved) = self.moved {
            let delay = Duration::from_millis(300).saturating_sub(moved.elapsed());
            if delay.is_zero() {
                self.moved = None;
                *save = true;
            } else {
                ctx.request_repaint_after(delay);
            }
        }
        let origin = origin.unwrap_or(Pos2::ZERO);
        let anchor = Rect::from_min_size(origin, size * scale);
        if ball && !row.dragging && self.menu.is_none() && self.adjust.is_none() {
            let now = Instant::now();
            if hover {
                self.flyout_until = Some(now + Duration::from_millis(200));
            }
            if self.flyout_until.is_some_and(|t| t >= now) {
                let size = row_size(prefs, false);
                let mut p = anchor.right_top();
                if p.x + size.x * scale > area.right() {
                    p.x = anchor.left() - size.x * scale;
                }
                let p = clamp_position(p, size * scale, area);
                let builder = panel("DesktopBallActions", size).with_position(p / scale);
                crate::show_viewport(
                    ctx,
                    ViewportId::from_hash_of("desktop-ball-actions"),
                    builder,
                    |ui, _| {
                        configure("DesktopBallActions", false);
                        surface(ui);
                        row.toolbar(ui, icons, prefs, false);
                        if ui.rect_contains_pointer(ui.max_rect()) {
                            self.flyout_until = Some(now + Duration::from_millis(200));
                        }
                        row.capture(ui);
                    },
                );
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        } else {
            self.flyout_until = None;
        }
        if let Some((close_only, position)) = row.menu {
            self.menu = self.menu.is_none().then_some(Menu {
                position: position.unwrap_or(anchor.left_bottom()),
                close_only,
                had_focus: false,
            });
            ctx.request_repaint();
        }
        if let Some(menu) = &mut self.menu {
            if menu.show(ctx, prefs, scale, area, &mut action) {
                self.menu = None;
                ctx.request_repaint();
            }
        } else if let Some((label, rect)) = row.hint {
            tooltip(ctx, label, rect, area, scale);
        }
        if let Some(adjust) = &mut self.adjust {
            let owner = (
                anchor.center() / scale,
                Rect::from_min_max(area.min / scale, area.max / scale),
            );
            if adjust.show(ctx, icons, prefs, save, owner) {
                self.adjust = None;
                ctx.request_repaint();
            }
        }
        row.action.or(action)
    }
}

pub(super) fn units(ctx: &Context) -> f32 {
    if cfg!(target_os = "macos") {
        ctx.zoom_factor()
    } else {
        ctx.pixels_per_point()
    }
}

fn row_size(prefs: &Preferences, handle: bool) -> Vec2 {
    vec2(
        6. + 32. * (prefs.primary.len() + 1 + usize::from(handle)) as f32,
        38.,
    )
}

fn panel(title: &str, size: Vec2) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_always_on_top()
        .with_decorations(false)
        .with_transparent(true)
        .with_taskbar(false)
        .with_resizable(false)
        .with_active(false)
}

fn surface(ui: &Ui) {
    ui.painter().rect(
        ui.max_rect(),
        6,
        ui.visuals().panel_fill,
        ui.visuals().widgets.noninteractive.bg_stroke,
        StrokeKind::Inside,
    );
}

#[derive(Default)]
struct Row {
    action: Option<Action>,
    dragging: bool,
    menu: Option<(bool, Option<Pos2>)>,
    hint: Option<(String, Rect)>,
}

impl Row {
    fn label(&mut self, response: &egui::Response, name: &'static str, drop_target: bool) {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), name)
        });
        if !response.hovered() || !egui::Tooltip::should_show_tooltip(response, false) {
            return;
        }
        let ctx = &response.ctx;
        let Some(window) = ctx.input(|i| i.viewport().outer_rect) else {
            return;
        };
        let mut text = name.to_owned();
        if drop_target && elevated() {
            text.push_str(tr!(dashboard_elevated_drag_drop_warning));
        }
        self.hint = Some((text, window.translate(vec2(response.rect.left(), 0.))));
    }

    fn open_menu(&mut self, ui: &Ui, at: Pos2, close_only: bool) {
        let origin = ui.input(|i| i.viewport().outer_rect.map(|r| r.min));
        self.menu = Some((
            close_only,
            origin.map(|p| (p + at.to_vec2()) * units(ui.ctx())),
        ));
    }

    fn capture(&mut self, ui: &Ui) {
        if !ui.is_enabled() {
            return;
        }
        if ui.input(|i| i.pointer.secondary_clicked()) {
            self.open_menu(
                ui,
                ui.ctx()
                    .pointer_interact_pos()
                    .unwrap_or(ui.max_rect().left_bottom()),
                false,
            );
        }
        if let Some(drop) = ui.input(|i| {
            if !i.raw.dropped_files.is_empty() {
                Some(Action::PinFiles(
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .collect(),
                ))
            } else {
                i.events.iter().find_map(|event| match event {
                    egui::Event::Paste(s) => Some(Action::PinText(s.clone())),
                    _ => None,
                })
            }
        }) {
            self.action = Some(drop);
        }
    }

    fn ball(&mut self, ui: &Ui, icons: &Icons, prefs: &Preferences) {
        let rect = ui.max_rect().shrink(4.);
        let action = prefs.primary.iter().chain(&prefs.more);
        let id = if action.clone().any(|id| *id == Item::Screenshot) {
            Some(Item::Screenshot)
        } else {
            action.copied().next()
        };
        let b = ui.interact(rect, ui.scope_id().with("ball"), Sense::click_and_drag());
        button(ui, &b);
        if let Some(texture) = &icons.ball {
            ui.painter().image(
                texture.id(),
                Rect::from_center_size(rect.center(), Vec2::splat(24.)),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        self.dragging = drag(ui, &b);
        if b.clicked() {
            self.action = id.map(Action::Run);
        }
        if let Some(id) = id {
            self.label(&b, label(id), true);
        }
        if ui.rect_contains_pointer(ui.max_rect()) && !self.dragging {
            let close = Rect::from_min_size(rect.right_top() - vec2(14., 0.), Vec2::splat(14.));
            let b = ui.interact(close, ui.scope_id().with("ball-close"), Sense::click());
            let color = button(ui, &b);
            icons.symbol(ui, close.center(), 32, 10., color);
            self.label(&b, tr!(disable_desktop_toolbar), false);
            if b.clicked() {
                self.open_menu(ui, b.rect.left_bottom(), true);
                self.action = None;
            }
        }
    }

    fn toolbar(&mut self, ui: &Ui, icons: &Icons, prefs: &Preferences, handle: bool) {
        let cell = |i: usize| Rect::from_min_size(pos2(4. + 32. * i as f32, 4.), Vec2::splat(30.));
        if handle {
            let b = ui
                .interact(cell(0), ui.scope_id().with("handle"), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            grip(ui, b.rect.center(), button(ui, &b));
            self.dragging = drag(ui, &b);
            self.label(&b, tr!(move_toolbar), true);
        }
        let start = usize::from(handle);
        for (i, id) in prefs.primary.iter().copied().enumerate() {
            let b = ui.interact(cell(start + i), ui.scope_id().with(i), Sense::click());
            icons.paint(ui, b.rect.center(), id, button(ui, &b));
            self.label(&b, label(id), false);
            if b.clicked() {
                self.action = Some(Action::Run(id));
            }
        }
        let b = ui.interact(
            cell(start + prefs.primary.len()),
            ui.scope_id().with("more"),
            Sense::click(),
        );
        icons.symbol(ui, b.rect.center(), 35, 18., button(ui, &b));
        self.label(&b, tr!(more), false);
        if b.clicked() {
            self.open_menu(ui, b.rect.left_bottom(), false);
        }
    }
}

fn elevated() -> bool {
    #[cfg(windows)]
    {
        static ELEVATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ELEVATED.get_or_init(|| unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 })
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// A text hint will not fit inside a 44-point floating button.
fn tooltip(ctx: &Context, label: String, window: Rect, area: Rect, scale: f32) {
    let font = FontId::proportional(13.);
    let color = ctx.global_style().visuals.text_color();
    let text = ctx.fonts_mut(|f| f.layout(label, font, color, 320.));
    let size = text.size() + vec2(16., 10.);
    let mut p = window.left_bottom() + vec2(0., 4.);
    if (p.y + size.y) * scale > area.bottom() {
        p.y = window.top() - size.y - 4.;
    }
    let p = clamp_position(p * scale, size * scale, area);
    let builder = panel("DesktopToolbarHint", size)
        .with_mouse_passthrough(true)
        .with_position(p / scale);
    crate::show_viewport(
        ctx,
        ViewportId::from_hash_of("desktop-toolbar-hint"),
        builder,
        |ui, _| {
            configure("DesktopToolbarHint", false);
            surface(ui);
            ui.painter().galley(pos2(8., 5.), text.clone(), color);
        },
    );
}

fn drag(ui: &Ui, button: &egui::Response) -> bool {
    // StartDrag is ignored for a non-activating Win32 window.
    #[cfg(windows)]
    if button.dragged() {
        if let Some(target) = ui.input(|i| {
            let offset = i.pointer.press_origin()?;
            let cursor = i.pointer.interact_pos()?;
            Some(i.viewport().outer_rect?.min + (cursor - offset))
        }) {
            ui.ctx().send_viewport_cmd(V::OuterPosition(target));
        }
    }
    #[cfg(not(windows))]
    if button.drag_started() {
        ui.ctx().send_viewport_cmd(V::StartDrag);
    }
    button.dragged()
}

fn button(ui: &Ui, response: &egui::Response) -> Color32 {
    let style = ui.style().interact(response);
    ui.painter().rect(
        response.rect,
        4,
        style.weak_bg_fill,
        style.bg_stroke,
        StrokeKind::Inside,
    );
    style.fg_stroke.color
}

fn grip(ui: &Ui, center: Pos2, color: Color32) {
    for x in [-2.5, 2.5] {
        for y in [-5., 0., 5.] {
            ui.painter().circle_filled(center + vec2(x, y), 1.3, color);
        }
    }
}

impl Icons {
    fn new(ctx: &Context) -> Self {
        let ball = image::load_from_memory(include_bytes!("../../app/Icon.ico"))
            .ok()
            .map(|img| {
                let rgba = img.thumbnail(48, 48).to_rgba8();
                let data = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    &rgba,
                );
                ctx.load_texture("desktop-ball", data, egui::TextureOptions::LINEAR)
            });
        Self {
            atlas: selection::atlas(ctx),
            ball,
        }
    }

    fn symbol(&self, ui: &Ui, center: Pos2, index: usize, size: f32, color: Color32) {
        ui.painter().image(
            self.atlas.id(),
            Rect::from_center_size(center, Vec2::splat(size)),
            selection::uv(index),
            color,
        );
    }

    fn paint(&self, ui: &Ui, c: Pos2, id: Item, color: Color32) {
        let p = ui.painter();
        let s = Stroke::new(1.35, color);
        let point = |x, y| c + vec2(x, y);
        let at = |x: f32, y: f32| c + vec2(x - 12., y - 12.) * 0.75;
        let line = |a, b| {
            p.line_segment([a, b], s);
        };
        match id {
            Item::Pin => self.symbol(ui, c, 29, 18., color),
            Item::Scroll => self.symbol(ui, c, 23, 18., color),
            Item::Record => self.symbol(ui, c, 24, 18., color),
            Item::Ocr => self.symbol(ui, c, 26, 18., color),
            Item::Screenshot | Item::Delayed => {
                for x in [-1., 1.] {
                    for y in [-1., 1.] {
                        line(point(7. * x, 6. * y), point(7. * x, 2. * y));
                        line(point(7. * x, 6. * y), point(3. * x, 6. * y));
                    }
                }
                p.circle_stroke(c, 3.5, s);
                if id == Item::Delayed {
                    line(c, point(0., -2.));
                    line(c, point(2., 1.));
                }
            }
            Item::Table => {
                p.rect_stroke(
                    Rect::from_min_max(at(4., 4.), at(20., 20.)),
                    1,
                    s,
                    StrokeKind::Middle,
                );
                line(at(4., 11.), at(20., 11.));
                line(at(11., 4.), at(11., 20.));
            }
            Item::Translate => {
                p.rect_stroke(
                    Rect::from_min_max(at(3., 5.), at(11., 10.)),
                    0,
                    s,
                    StrokeKind::Middle,
                );
                line(at(7., 2.), at(7., 14.));
                line(at(13., 20.), at(17., 9.));
                line(at(17., 9.), at(21., 20.));
                line(at(14.4, 16.), at(19.6, 16.));
                line(at(12., 4.), at(16., 4.));
                line(at(10., 20.), at(6., 20.));
                for points in [
                    [at(16., 4.), at(19., 4.), at(19., 7.)],
                    [at(6., 20.), at(3., 20.), at(3., 17.)],
                ] {
                    p.add(egui::epaint::QuadraticBezierShape::from_points_stroke(
                        points,
                        false,
                        Color32::TRANSPARENT,
                        s,
                    ));
                }
            }
            Item::Formula => {
                for points in [
                    [at(2.5, 19.), at(5.5, 19.), at(5.5, 7.), at(7.5, 5.)],
                    [at(7.5, 5.), at(8.5, 4.), at(9.5, 4.), at(10.5, 5.)],
                    [at(11., 7.), at(9., 10.), at(9., 15.), at(11., 18.)],
                    [at(21., 7.), at(23., 10.), at(23., 15.), at(21., 18.)],
                ] {
                    p.add(egui::epaint::CubicBezierShape::from_points_stroke(
                        points,
                        false,
                        Color32::TRANSPARENT,
                        s,
                    ));
                }
                line(at(3., 10.), at(9.5, 10.));
                line(at(14., 10.), at(18., 16.));
                line(at(18., 10.), at(14., 16.));
            }
        }
    }
}

impl Menu {
    fn show(
        &mut self,
        ctx: &Context,
        prefs: &Preferences,
        scale: f32,
        area: Rect,
        action: &mut Option<Action>,
    ) -> bool {
        let floating = prefs.mode == Mode::FloatingBall;
        let mut entries = Vec::new();
        if !self.close_only {
            if floating {
                entries.extend(
                    prefs
                        .primary
                        .iter()
                        .map(|id| Some((label(*id), Action::Run(*id)))),
                );
            }
            entries.extend(
                prefs
                    .more
                    .iter()
                    .map(|id| Some((label(*id), Action::Run(*id)))),
            );
            if !entries.is_empty() {
                entries.push(None);
            }
        }
        let switch = if floating {
            (tr!(toolbar), Action::Mode(Mode::Toolbar))
        } else {
            (tr!(floating_ball), Action::Mode(Mode::FloatingBall))
        };
        let hide = (tr!(hide_until_tomorrow), Action::HideToday);
        let disable = (tr!(disable_desktop_toolbar), Action::Mode(Mode::Disabled));
        if self.close_only {
            entries.extend([Some(hide), Some(disable), None, Some(switch)]);
        } else {
            entries.extend([
                Some(switch),
                Some((tr!(adjust), Action::Adjust)),
                Some((tr!(settings), Action::Settings)),
                Some(hide),
                Some(disable),
            ]);
        }
        let height = 8.
            + entries
                .iter()
                .map(|entry| if entry.is_some() { 28. } else { 9. })
                .sum::<f32>();
        let size = vec2(
            if ritsukage_locale::english() {
                244.
            } else {
                164.
            },
            height.min(area.height() / scale),
        );
        let mut pos = self.position;
        if pos.y + size.y * scale > area.bottom() {
            pos.y -= (size.y + 30.) * scale;
        }
        let pos = clamp_position(pos, size * scale, area);
        let builder = panel("DesktopToolbarMenu", size)
            .with_position(pos / scale)
            .with_active(true);
        let mut closed = false;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("desktop-toolbar-menu"),
            builder,
            |ui, _| {
                if !self.had_focus {
                    configure("DesktopToolbarMenu", true);
                }
                surface(ui);
                closed = ui.input(|i| {
                    i.viewport().close_requested()
                        || i.key_pressed(Key::Escape)
                        || self.had_focus && !i.focused
                });
                self.had_focus |= ui.input(|i| i.focused);
                let mut content =
                    ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect().shrink(4.)));
                egui::ScrollArea::vertical().show(&mut content, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    for entry in &entries {
                        if let Some((name, command)) = entry {
                            let (r, b) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 28.),
                                Sense::click(),
                            );
                            b.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, *name)
                            });
                            if b.hovered() {
                                ui.painter().rect_filled(
                                    r,
                                    4,
                                    ui.visuals().widgets.hovered.weak_bg_fill,
                                );
                            }
                            ui.painter().text(
                                r.left_center() + vec2(12., 0.),
                                Align2::LEFT_CENTER,
                                name,
                                FontId::proportional(14.),
                                ui.visuals().text_color(),
                            );
                            if b.clicked() {
                                *action = Some(command.clone());
                                closed = true;
                            }
                        } else {
                            let (r, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 9.),
                                Sense::hover(),
                            );
                            ui.painter().hline(
                                r.left() + 4.0..=r.right() - 4.,
                                r.center().y,
                                ui.visuals().widgets.noninteractive.bg_stroke,
                            );
                        }
                    }
                });
            },
        );
        closed
    }
}

impl Adjustment {
    fn show(
        &mut self,
        ctx: &Context,
        icons: &Icons,
        prefs: &mut Preferences,
        save: &mut bool,
        (center, work): (Pos2, Rect),
    ) -> bool {
        let min = vec2(540., 260.);
        let placement = self.placement.get_or_insert_with(|| {
            self.groups = [
                prefs.primary.clone(),
                prefs.more.clone(),
                prefs.hidden_items(),
            ];
            if work.is_finite() {
                let size = vec2(630., 360.).min((work.size() - vec2(24., 48.)).max(min));
                let frame = size + vec2(0., 36.);
                Rect::from_min_size(clamp_position(center - frame * 0.5, frame, work), size)
            } else {
                tool_bounds(ctx, vec2(630., 360.), min)
            }
        });
        let builder = ViewportBuilder::default()
            .with_title(tr!(adjust))
            .with_inner_size(placement.size())
            .with_position(placement.min)
            .with_min_inner_size(min)
            .with_taskbar(false)
            .with_always_on_top();
        let mut close = false;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("desktop-toolbar-adjust"),
            builder,
            |ui, _| {
                if std::mem::take(&mut self.focus) {
                    ui.ctx().send_viewport_cmd(V::Focus);
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) && self.dragging.take().is_none() {
                    close = true;
                }
                close |= ui.input(|i| i.viewport().close_requested());
                let workspace = ui.max_rect();
                ui.painter()
                    .rect_filled(workspace, 0, ui.visuals().extreme_bg_color);
                let body = workspace.shrink(10.);
                let width = (body.width() - 16.) / 3.;
                let mut target = None;
                let pointer = ui.ctx().pointer_interact_pos();
                let titles = [tr!(toolbar), tr!(more), tr!(hidden)];
                for (i, name) in titles.iter().enumerate() {
                    let start = body.min + vec2((width + 8.) * i as f32, 0.);
                    ui.painter().text(
                        start,
                        Align2::LEFT_TOP,
                        name,
                        FontId::proportional(14.),
                        ui.visuals().text_color(),
                    );
                    let card = Rect::from_min_size(
                        start + vec2(0., 24.),
                        vec2(width, body.height() - 62.),
                    );
                    let over = pointer.is_some_and(|p| card.contains(p)) && self.dragging.is_some();
                    let stroke = if over {
                        ui.visuals().selection.stroke
                    } else {
                        ui.visuals().widgets.noninteractive.bg_stroke
                    };
                    ui.painter()
                        .rect(card, 4, ui.visuals().panel_fill, stroke, StrokeKind::Inside);
                    let mut list =
                        ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(card.shrink(5.)));
                    egui::ScrollArea::vertical()
                        .id_salt(i)
                        .show(&mut list, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.;
                            let mut insert = self.groups[i].len();
                            let mut marker = ui.cursor().top();
                            for (j, id) in self.groups[i].iter().copied().enumerate() {
                                let (r, b) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 30.),
                                    Sense::drag(),
                                );
                                if b.drag_started() {
                                    self.dragging = Some(id);
                                }
                                if b.hovered() || self.dragging == Some(id) {
                                    ui.painter().rect_filled(
                                        r,
                                        3,
                                        ui.visuals().widgets.hovered.weak_bg_fill,
                                    );
                                }
                                if pointer.is_some_and(|p| p.y < r.center().y) {
                                    insert = insert.min(j);
                                } else {
                                    marker = r.bottom();
                                }
                                let color = ui.visuals().text_color();
                                grip(ui, r.left_center() + vec2(12., 0.), color);
                                icons.paint(ui, r.left_center() + vec2(35., 0.), id, color);
                                let text = Rect::from_min_max(r.min + vec2(49., 0.), r.max);
                                ui.put(
                                    text,
                                    egui::Label::new(label(id))
                                        .truncate()
                                        .selectable(false)
                                        .sense(Sense::hover()),
                                );
                                b.on_hover_cursor(egui::CursorIcon::Grab)
                                    .on_hover_text(label(id));
                            }
                            if over {
                                target = Some((i, insert));
                                ui.painter().hline(
                                    card.left() + 5.0..=card.right() - 5.,
                                    marker,
                                    ui.visuals().selection.stroke,
                                );
                            }
                        });
                }
                if ui.input(|i| i.pointer.any_released()) {
                    if let (Some(id), Some((group, mut index))) = (self.dragging.take(), target) {
                        if self.groups[group]
                            .iter()
                            .position(|a| *a == id)
                            .is_some_and(|old| old < index)
                        {
                            index -= 1;
                        }
                        for g in &mut self.groups {
                            g.retain(|a| *a != id);
                        }
                        self.groups[group].insert(index, id);
                        *save = true;
                    }
                }
                let restore =
                    Rect::from_min_size(body.left_bottom() - vec2(0., 30.), vec2(140., 30.));
                if ui
                    .put(restore, Button::new(tr!(restore_defaults)))
                    .clicked()
                {
                    let defaults = Preferences::default();
                    self.groups = [defaults.primary, defaults.more, vec![]];
                    *save = true;
                }
                let done =
                    Rect::from_min_size(body.right_bottom() - vec2(80., 30.), vec2(80., 30.));
                close |= ui.put(done, Button::new(tr!(close))).clicked();
                if *save {
                    prefs.primary.clone_from(&self.groups[0]);
                    prefs.more.clone_from(&self.groups[1]);
                    ui.ctx().request_repaint_of(ViewportId::ROOT);
                }
            },
        );
        close
    }
}

fn clamp_position(p: Pos2, size: Vec2, area: Rect) -> Pos2 {
    p.max(area.min).min((area.max - size).max(area.min))
}

#[cfg(not(windows))]
pub(super) fn work_area(point: Pos2) -> Rect {
    let Ok(displays) = ritsukage_desktop::monitor_details() else {
        return Rect::EVERYTHING;
    };
    let rect = |d: &ritsukage_desktop::MonitorInfo| {
        Rect::from_min_size(
            pos2(d.x as f32, d.y as f32),
            vec2(d.width as f32, d.height as f32),
        )
    };
    displays
        .iter()
        .find(|d| rect(d).contains(point))
        .or_else(|| displays.iter().find(|d| d.primary))
        .map(rect)
        .unwrap_or(Rect::EVERYTHING)
}

#[cfg(windows)]
pub(super) fn work_area(p: Pos2) -> Rect {
    use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::*};
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: p.x as i32,
                y: p.y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Rect::EVERYTHING;
        }
    }
    let r = info.rcWork;
    Rect::from_min_max(
        pos2(r.left as f32, r.top as f32),
        pos2(r.right as f32, r.bottom as f32),
    )
}

#[cfg(not(windows))]
fn configure(_: &str, _: bool) {}

#[cfg(windows)]
fn window(title: &str) -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let title: Vec<_> = title.encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (pid == std::process::id()).then_some(hwnd)
    }
}

#[cfg(windows)]
fn configure(title: &str, focus: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let Some(hwnd) = window(title) else { return };
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let desired = (style | WS_EX_TOOLWINDOW | if focus { 0 } else { WS_EX_NOACTIVATE })
            & !WS_EX_APPWINDOW;
        if desired != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired as isize);
        }
        let mut affinity = 0;
        if GetWindowDisplayAffinity(hwnd, &mut affinity) == 0 || affinity != WDA_EXCLUDEFROMCAPTURE
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

// The built-in Windows drop target only accepts CF_HDROP. The desktop button also pins text.
#[cfg(windows)]
mod native_drop {
    use super::{window, Action, Context, ViewportId};
    use std::{
        cell::Cell, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, sync::mpsc,
    };
    use windows::{
        core::{implement, Ref, Result},
        Win32::{
            Foundation::{HWND, POINTL},
            System::{
                Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
                Memory::{GlobalLock, GlobalSize, GlobalUnlock},
                Ole::{
                    IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize,
                    RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP, CF_UNICODETEXT,
                    CLIPBOARD_FORMAT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
                },
                SystemServices::MODIFIERKEYS_FLAGS,
            },
            UI::Shell::{DragQueryFileW, HDROP},
        },
    };

    pub(super) struct Registration {
        hwnd: HWND,
        receiver: mpsc::Receiver<Action>,
    }

    impl Registration {
        pub(super) fn new(ctx: &Context) -> Option<Self> {
            let hwnd = HWND(window("DesktopToolbar")?);
            let (sender, receiver) = mpsc::channel();
            let target: IDropTarget = Target {
                sender,
                ctx: ctx.clone(),
                format: Cell::new(None),
            }
            .into();
            unsafe {
                OleInitialize(None).ok()?;
                if RegisterDragDrop(hwnd, &target).is_err() {
                    OleUninitialize();
                    return None;
                }
            }
            Some(Self { hwnd, receiver })
        }
        pub(super) fn receive(&self) -> Option<Action> {
            self.receiver.try_recv().ok()
        }
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            unsafe {
                let _ = RevokeDragDrop(self.hwnd);
                OleUninitialize();
            }
        }
    }

    #[implement(IDropTarget)]
    struct Target {
        sender: mpsc::Sender<Action>,
        ctx: Context,
        format: Cell<Option<CLIPBOARD_FORMAT>>,
    }

    fn descriptor(format: CLIPBOARD_FORMAT) -> FORMATETC {
        FORMATETC {
            cfFormat: format.0,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
            ..Default::default()
        }
    }

    impl IDropTarget_Impl for Target_Impl {
        fn DragEnter(
            &self,
            object: Ref<IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            at: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            let object = object.ok()?;
            let format = [CF_HDROP, CF_UNICODETEXT]
                .into_iter()
                .find(|f| unsafe { object.QueryGetData(&descriptor(*f)).is_ok() });
            self.format.set(format);
            self.DragOver(keys, at, effect)
        }

        fn DragOver(
            &self,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            unsafe {
                *effect = if self.format.get().is_some()
                    && (*effect & DROPEFFECT_COPY) != DROPEFFECT_NONE
                {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
            Ok(())
        }

        fn DragLeave(&self) -> Result<()> {
            self.format.set(None);
            Ok(())
        }

        fn Drop(
            &self,
            object: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            let Some(format) = self.format.take() else {
                unsafe {
                    *effect = DROPEFFECT_NONE;
                }
                return Ok(());
            };
            let command = read(object.ok()?, format);
            let copied = command.is_some_and(|cmd| self.sender.send(cmd).is_ok());
            if copied {
                self.ctx.request_repaint_of(ViewportId::ROOT);
            }
            unsafe {
                *effect = if copied {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
            Ok(())
        }
    }

    fn read(object: &IDataObject, format: CLIPBOARD_FORMAT) -> Option<Action> {
        unsafe {
            let mut medium = object.GetData(&descriptor(format)).ok()?;
            let memory = medium.u.hGlobal;
            let command = if format == CF_HDROP {
                let files = HDROP(memory.0);
                let count = DragQueryFileW(files, u32::MAX, None);
                let paths = (0..count)
                    .filter_map(|i| {
                        let length = DragQueryFileW(files, i, None);
                        let mut path = vec![0u16; length as usize + 1];
                        let copied = DragQueryFileW(files, i, Some(&mut path));
                        (copied != 0)
                            .then(|| PathBuf::from(OsString::from_wide(&path[..copied as usize])))
                    })
                    .collect();
                Some(Action::PinFiles(paths))
            } else {
                let data = GlobalLock(memory).cast::<u16>();
                if data.is_null() {
                    None
                } else {
                    let text = std::slice::from_raw_parts(data, GlobalSize(memory) / 2);
                    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
                    let value = String::from_utf16_lossy(&text[..end]);
                    let _ = GlobalUnlock(memory);
                    Some(Action::PinText(value))
                }
            };
            ReleaseStgMedium(&mut medium);
            command
        }
    }
}
