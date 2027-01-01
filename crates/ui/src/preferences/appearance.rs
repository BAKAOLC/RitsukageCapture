use super::*;
use fontdb::{Database, Family, Query, Source, Weight};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(super) struct Fonts {
    catalog: Arc<OnceLock<Catalog>>,
    loading: bool,
    current: Option<String>,
    search: String,
    request: Arc<AtomicUsize>,
}

struct Catalog {
    db: Database,
    names: Vec<(String, String)>,
}

impl Catalog {
    fn read() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();
        let mut names: Vec<_> = db
            .faces()
            .filter_map(|f| {
                f.families
                    .first()
                    .map(|(name, _)| (name.to_lowercase(), name.clone()))
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        Self { db, names }
    }

    fn matches(&self, prefix: &str) -> &[(String, String)] {
        let first = self.names.partition_point(|(key, _)| key.as_str() < prefix);
        let following = &self.names[first..];
        &following[..following.partition_point(|(key, _)| key.starts_with(prefix))]
    }
}

fn theme_fonts(db: &Database, requested: &str) -> egui::FontDefinitions {
    let mut defs = egui::FontDefinitions::default();
    let fallback = defs.families[&egui::FontFamily::Proportional].clone();
    let mut faces = std::collections::HashMap::new();
    for (family, weight) in [
        (egui::FontFamily::Proportional, Weight::NORMAL),
        (emphasis_family(), Weight::BOLD),
    ] {
        let mut chain = Vec::new();
        let mut latin = false;
        let mut cjk = false;
        for name in [
            requested,
            "Segoe UI",
            "Microsoft YaHei UI",
            "Noto Sans CJK SC",
            "PingFang SC",
            "DejaVu Sans",
        ] {
            if name.is_empty() {
                continue;
            }
            let is_cjk = matches!(
                name,
                "Microsoft YaHei UI" | "Noto Sans CJK SC" | "PingFang SC"
            );
            if (is_cjk && cjk) || (!is_cjk && latin) {
                continue;
            }
            let Some(id) = db.query(&Query {
                families: &[Family::Name(name)],
                weight,
                ..Default::default()
            }) else {
                continue;
            };
            let key = if let Some(key) = faces.get(&id) {
                String::clone(key)
            } else {
                let Some(font) = load_face(db, id) else {
                    continue;
                };
                let key = format!("theme-{}", faces.len());
                faces.insert(id, key.clone());
                defs.font_data.insert(key.clone(), Arc::new(font));
                key
            };
            if !chain.contains(&key) {
                chain.push(key);
            }
            if is_cjk {
                cjk = true;
            } else {
                latin = true;
            }
        }
        chain.extend(fallback.iter().cloned());
        defs.families.insert(family, chain);
    }
    defs
}

fn load_face(db: &Database, id: fontdb::ID) -> Option<egui::FontData> {
    let (source, index) = db.face_source(id)?;
    match source {
        Source::Binary(bytes) | Source::SharedFile(_, bytes) => {
            Some(egui::FontData::from_blob(bytes, index))
        }
        Source::File(path) => {
            let file = std::fs::File::open(path).ok()?;
            // System fonts are read-only while in use. Map CJK collections without copying them.
            let data = unsafe { memmap2::Mmap::map(&file) }.ok()?;
            Some(egui::FontData::from_blob(Arc::new(data), index))
        }
    }
}

pub(crate) fn emphasis_family() -> egui::FontFamily {
    egui::FontFamily::Name("settings-bold".into())
}

pub(super) fn configure_settings_fonts(ui: &mut Ui) {
    let bold = emphasis_family();
    let ready = ui
        .ctx()
        .fonts(|fonts| fonts.definitions().families.contains_key(&bold));
    let family = if ready {
        bold
    } else {
        egui::FontFamily::Proportional
    };
    let font = FontId::new(13., family);
    let style = emphasis_style();
    if ui.ctx().global_style().text_styles.get(&style) != Some(&font) {
        ui.ctx().all_styles_mut(|s| {
            s.text_styles.insert(style.clone(), font.clone());
        });
    }
    if ui.style().text_styles.get(&style) != Some(&font) {
        ui.style_mut().text_styles.insert(style, font);
    }
}

impl Fonts {
    pub(super) fn release(&mut self) {
        self.catalog = Default::default();
        self.loading = false;
        self.search.clear();
    }

    fn picker(&mut self, ui: &mut Ui, name: &mut String) {
        let id = ui.make_persistent_id("theme-font");
        let popup = id.with("font-list");
        let was_open = egui::Popup::is_id_open(ui.ctx(), popup);
        if !was_open && !ui.memory(|m| m.has_focus(id)) && self.search != *name {
            self.search.clone_from(name);
        }
        let follow = tr!(follow_system);
        let field = ui.add_sized(
            vec2(ui.available_width(), 28.),
            egui::TextEdit::singleline(&mut self.search)
                .id(id)
                .char_limit(256)
                .hint_text(follow),
        );
        let opening = field.gained_focus() || field.clicked() || field.changed();
        if !opening && !was_open {
            return;
        }
        if !self.loading && self.catalog.get().is_none() {
            self.loading = true;
            let catalog = self.catalog.clone();
            let ctx = ui.ctx().clone();
            let viewport = ctx.viewport_id();
            std::thread::spawn(move || {
                catalog.get_or_init(Catalog::read);
                ctx.request_repaint_of(viewport);
            });
        }
        let prefix = if self.search == *name {
            String::new()
        } else {
            self.search.trim().to_lowercase()
        };
        let matches = self.catalog.get().map(|catalog| catalog.matches(&prefix));
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.search.clone_from(name);
            egui::Popup::close_id(ui.ctx(), popup);
            return;
        }
        if !field.gained_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Tab))
        {
            if let Some((_, first)) = matches
                .and_then(|items| items.first())
                .filter(|_| !prefix.is_empty())
            {
                self.search.clone_from(first);
            }
            *name = self.search.trim().to_owned();
            egui::Popup::close_id(ui.ctx(), popup);
            return;
        }
        egui::Popup::from_response(&field)
            .id(popup)
            .width(field.rect.width())
            .open_memory(opening.then_some(egui::SetOpenCommand::Bool(true)))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if ui.selectable_label(name.is_empty(), follow).clicked() {
                    self.search.clear();
                    ui.close();
                }
                let Some(items) = matches else {
                    ui.spinner();
                    return;
                };
                let mut list = egui::ScrollArea::vertical().max_height(210.);
                if opening {
                    list = list.vertical_scroll_offset(0.);
                }
                let row = ui.spacing().interact_size.y;
                list.show_rows(ui, row, items.len(), |ui, range| {
                    for (_, item) in &items[range] {
                        let button = Button::selectable(item == name, item).truncate();
                        if ui
                            .add_sized(vec2(ui.available_width(), row), button)
                            .clicked()
                        {
                            self.search.clone_from(item);
                            ui.close();
                        }
                    }
                });
            });
        if !egui::Popup::is_id_open(ui.ctx(), popup) {
            *name = self.search.trim().to_owned();
        }
    }
}

impl CaptureApp {
    pub(crate) fn apply_dialog_styles(&self) {
        let appearance = self.settings.appearance;
        self.ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::unique("save-dialog-style"),
                appearance.save_dialog_style,
            );
            d.insert_temp(
                egui::Id::unique("color-dialog-style"),
                appearance.color_dialog_style,
            );
        });
    }
    pub(crate) fn apply_theme_font(&mut self) {
        let name = &self.settings.system.font_family;
        let fonts = &mut self.preferences.font;
        if fonts.current.as_ref() == Some(name) {
            return;
        }
        fonts.current = Some(name.clone());
        let request = fonts.request.clone();
        let generation = request.fetch_add(1, Ordering::Relaxed) + 1;
        let ctx = self.ctx.clone();
        let viewport = ctx.viewport_id();
        let name = name.clone();
        let catalog = fonts.catalog.clone();
        std::thread::spawn(move || {
            let defs = if name.is_empty() && cfg!(windows) {
                let mut db = Database::new();
                if let Some(root) = std::env::var_os("WINDIR") {
                    let dir = PathBuf::from(root).join("Fonts");
                    for file in ["segoeui.ttf", "segoeuib.ttf", "msyh.ttc", "msyhbd.ttc"] {
                        let _ = db.load_font_file(dir.join(file));
                    }
                }
                theme_fonts(&db, &name)
            } else {
                theme_fonts(&catalog.get_or_init(Catalog::read).db, &name)
            };
            if request.load(Ordering::Relaxed) == generation {
                ctx.set_fonts(defs);
                ctx.request_repaint_of(viewport);
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        });
    }

    pub(super) fn appearance_preferences(&mut self, ui: &mut Ui) {
        let defaults = ritsukage_settings_core::Appearance::default();
        let normal = self.settings.system.normal_weight;
        card(ui, |ui| {
            let s = &mut self.settings;
            field_row(
                ui,
                text_setting(tr!(theme_mode), s.theme != super::defaults().theme, normal),
                |ui| {
                    let mut mode = s.theme.as_str();
                    if choice(
                        ui,
                        "theme",
                        &mut mode,
                        &[
                            ("system", tr!(follow_system)),
                            ("light", tr!(light)),
                            ("dark", tr!(dark)),
                        ],
                    ) {
                        s.theme = mode.to_owned();
                    }
                },
            );
            field_row(
                ui,
                text_setting(tr!(theme_font), !s.system.font_family.is_empty(), normal),
                |ui| {
                    self.preferences.font.picker(ui, &mut s.system.font_family);
                },
            );
            let a = &mut s.appearance;
            field_row(
                ui,
                text_setting(tr!(theme_color), a.accent != defaults.accent, normal),
                |ui| {
                    self.preferences.accent_preview = color::edit(ui, &mut a.accent, false, true).1;
                },
            );
            for (label, value, default) in [
                (tr!(locked_window_color), &mut a.locked, defaults.locked),
                (tr!(unselected_area_color), &mut a.mask, defaults.mask),
                (
                    tr!(click_through_shade),
                    &mut a.click_through_shade,
                    defaults.click_through_shade,
                ),
            ] {
                field_row(ui, text_setting(label, *value != default, normal), |ui| {
                    color::button(ui, value, true, true);
                });
            }
            field_row(
                ui,
                text_setting(
                    tr!(tray_icon),
                    s.tray_icon != 1 || s.tray_color.unwrap_or(0xffffffff) != 0xffffffff,
                    normal,
                ),
                |ui| {
                    tray_icons(
                        ui,
                        &mut s.tray_icon,
                        &mut s.tray_color,
                        &mut self.preferences.icon,
                    );
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(toolbar_icon_size),
                    a.toolbar_size != defaults.toolbar_size,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "icon-size",
                        &mut a.toolbar_size,
                        &[(0, tr!(small)), (1, tr!(medium)), (2, tr!(large))],
                    );
                },
            );
            for (id, label, value) in [
                (
                    "color-dialog",
                    tr!(color_picker_style),
                    &mut a.color_dialog_style,
                ),
                (
                    "save-dialog",
                    tr!(save_dialog_style),
                    &mut a.save_dialog_style,
                ),
            ] {
                field_row(ui, text_setting(label, *value != 0, normal), |ui| {
                    choice(ui, id, value, &[(1, tr!(classic)), (0, tr!(modern))]);
                });
            }
        });
        section(ui, Page::Screenshot.title(), |ui| {
            let a = &mut self.settings.appearance;
            field_row(
                ui,
                text_setting(
                    tr!(selection_border_width),
                    a.width != defaults.width,
                    normal,
                ),
                |ui| {
                    let mut width = a.width.round() as u8;
                    if number(ui, &mut width, 0..=20, " px") {
                        a.width = f32::from(width);
                    }
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(selection_border_color),
                    a.custom_border().is_some(),
                    normal,
                ),
                |ui| {
                    if ui.radio(a.border.is_none(), tr!(follow_theme)).clicked() {
                        a.follow_theme_border(true);
                    }
                    if ui
                        .radio(a.border.is_some(), "")
                        .on_hover_text(tr!(custom))
                        .clicked()
                    {
                        a.follow_theme_border(false);
                    }
                    let mut border = a.custom_border().unwrap_or(a.accent);
                    ui.add_enabled_ui(a.border.is_some(), |ui| {
                        if color_field(ui, &mut border) {
                            a.border = Some(border);
                        }
                    });
                },
            );
            field_row(
                ui,
                text_setting(tr!(anchor_display), a.anchors != defaults.anchors, normal),
                |ui| {
                    choice(
                        ui,
                        "anchors",
                        &mut a.anchors,
                        &[
                            (0, tr!(hidden)),
                            (1, tr!(four_directions)),
                            (2, tr!(eight_directions)),
                        ],
                    );
                },
            );
            let text = text_setting(
                tr!(animate_selection_changes),
                a.animate != defaults.animate,
                normal,
            );
            ui.checkbox(&mut a.animate, text);
        });
        self.background_preferences(ui);
    }

    fn background_preferences(&mut self, ui: &mut Ui) {
        let r = &mut self.recorder;
        let normal = self.settings.system.normal_weight;
        let title = text_setting(tr!(show_background_image), !r.show_background, normal);
        ui.checkbox(&mut r.show_background, title);
        field_row(
            ui,
            text_setting(tr!(background_image), r.custom_background.is_some(), normal),
            |ui| {
                let mut text = r
                    .custom_background
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let reserve = if r.has_remote_background() { 152. } else { 90. };
                let w = (ui.available_width() - reserve).max(40.);
                let path_box = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .desired_width(w)
                        .hint_text(tr!(original_background)),
                );
                if path_box.changed() {
                    r.custom_background = (!text.is_empty()).then(|| PathBuf::from(&text));
                    r.background = None;
                    r.loading = None;
                }
                if !text.is_empty() {
                    path_box.on_hover_text(text);
                }
                if ui.button(tr!(browse_dialog)).clicked() {
                    if let Some(file) = rfd::FileDialog::new()
                        .set_title(tr!(choose_background))
                        .add_filter(
                            tr!(background_image),
                            &["png", "jpg", "jpeg", "webp", "bmp", "gif", "ico"],
                        )
                        .pick_file()
                    {
                        r.custom_background = Some(file);
                        r.background = None;
                        r.loading = None;
                    }
                }
                r.remote_background_button(ui, &self.settings.network);
            },
        );
        if ui.button(tr!(restore_original_background)).clicked() {
            r.custom_background = None;
            r.background = None;
            r.loading = None;
        }
    }

    pub(super) fn reset_appearance_preferences(&mut self) {
        self.settings.theme.clone_from(&defaults().theme);
        self.settings.system.font_family.clear();
        self.settings.appearance = Default::default();
        self.settings.tray_icon = 1;
        self.settings.tray_color = None;
        self.recorder.show_background = true;
        self.recorder.custom_background = None;
        self.recorder.background = None;
        self.recorder.loading = None;
    }
}

fn tray_icons(
    ui: &mut Ui,
    mode: &mut u32,
    color: &mut Option<u32>,
    icon: &mut Option<egui::TextureHandle>,
) {
    ui.spacing_mut().item_spacing.x = 4.;
    ui.radio_value(mode, 0, tr!(auto));
    let original = tr!(original_icon);
    ui.radio_value(mode, 1, "").on_hover_text(original);
    if icon.is_none() {
        if let Ok(img) = image::load_from_memory(include_bytes!("../../../app/Icon.ico")) {
            let rgba = img.thumbnail(36, 36).to_rgba8();
            *icon = Some(ui.ctx().load_texture(
                "tray-preview",
                egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    &rgba,
                ),
                egui::TextureOptions::LINEAR,
            ));
        }
    }
    if let Some(texture) = icon {
        if ui
            .add(egui::Image::new((texture.id(), vec2(18., 18.))).sense(Sense::click()))
            .on_hover_text(original)
            .clicked()
        {
            *mode = 1;
        }
    }
    ui.radio_value(mode, 2, "").on_hover_text(tr!(monochrome));
    ui.add_enabled_ui(*mode == 2, |ui| {
        let mut value = color.unwrap_or(0xffffffff);
        if color::button(ui, &mut value, false, false) {
            *color = Some(value);
        }
    });
    ui.radio_value(mode, 3, tr!(hidden));
}
