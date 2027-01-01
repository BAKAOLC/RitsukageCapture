use egui::{pos2, vec2, Color32, FontId, Pos2, Rect, TextureHandle, Ui, Vec2};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};

const CELL: Vec2 = vec2(250., 58.);

#[derive(Default)]
pub(super) struct Grid {
    cols: usize,
    slots: usize,
    entries: Vec<Entry>,
    pending: Option<Receiver<(usize, Entry)>>,
}

#[derive(Default)]
struct Entry {
    icon: Option<TextureHandle>,
    size: String,
    directory: bool,
}

impl Grid {
    pub(super) fn layout(&mut self, count: usize, monitor: Vec2) -> Vec2 {
        let max = (monitor / 3. / CELL).round().max(Vec2::splat(1.));
        self.cols = count.min(max.x as usize).max(1);
        self.slots = max.x as usize * max.y as usize;
        CELL * vec2(
            self.cols as f32,
            count.min(self.slots).div_ceil(self.cols) as f32,
        )
    }
    pub(super) fn hit(&self, uv: Pos2, count: usize) -> Option<usize> {
        if !(0.0..1.).contains(&uv.x) || !(0.0..1.).contains(&uv.y) {
            return None;
        }
        let visible = count.min(self.slots);
        let col = (uv.x * self.cols as f32) as usize;
        let row = (uv.y * visible.div_ceil(self.cols) as f32) as usize;
        let idx = row * self.cols + col;
        (idx < count && idx + 1 < self.slots).then_some(idx)
    }
    fn load(&mut self, ui: &Ui, paths: &[PathBuf]) {
        let count = paths.len().min(self.slots.saturating_sub(1));
        if self.entries.len() != count {
            self.entries.resize_with(count, Default::default);
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let paths = paths[..count].to_owned();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                for (i, path) in paths.iter().enumerate() {
                    let meta = std::fs::metadata(path).ok();
                    let directory = meta.as_ref().is_some_and(|m| m.is_dir());
                    let size = file_size(meta.filter(|m| m.is_file()).map_or(0, |m| m.len()));
                    #[cfg(windows)]
                    let icon = shell_icon(path).map(|icon| {
                        ctx.load_texture("pin-file", icon, egui::TextureOptions::LINEAR)
                    });
                    #[cfg(not(windows))]
                    let icon = None;
                    if tx
                        .send((
                            i,
                            Entry {
                                size,
                                directory,
                                icon,
                            },
                        ))
                        .is_err()
                    {
                        break;
                    }
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        }
        if let Some(rx) = &self.pending {
            while let Ok((i, entry)) = rx.try_recv() {
                self.entries[i] = entry;
            }
        }
    }
    pub(super) fn paint(
        &mut self,
        ui: &mut Ui,
        paths: &[PathBuf],
        area: Rect,
        uv: Rect,
        selected: Option<usize>,
    ) {
        self.load(ui, paths);
        let cols = self.cols;
        let scale = area.width() / (uv.width() * CELL.x * cols as f32);
        let cell = CELL * scale;
        let origin = area.min - uv.min.to_vec2() * (area.size() / uv.size());
        let accent = crate::dashboard::color(crate::selection::appearance(ui.ctx()).accent);
        ui.painter().rect_filled(area, 0., Color32::WHITE);
        for (i, path) in paths.iter().take(self.slots).enumerate() {
            let min = origin + cell * vec2((i % cols) as f32, (i / cols) as f32);
            let bounds = Rect::from_min_size(min, cell);
            if !bounds.intersects(area) {
                continue;
            }
            if i + 1 == self.slots {
                ui.painter().text(
                    bounds.center(),
                    egui::Align2::CENTER_CENTER,
                    tr!(pin_total_file_count, paths.len()),
                    FontId::proportional(20. * scale),
                    accent,
                );
                break;
            }
            let hover = ui
                .interact(
                    bounds,
                    ui.scope_id().with(("file", i)),
                    egui::Sense::hover(),
                )
                .on_hover_text(path.to_string_lossy());
            let p = ui.painter();
            if hover.hovered() || selected == Some(i) {
                p.rect_filled(bounds, 0., accent.gamma_multiply(40. / 255.));
            }
            let entry = &self.entries[i];
            let icon = Rect::from_min_size(min + Vec2::splat(5. * scale), Vec2::splat(48. * scale));
            if let Some(texture) = &entry.icon {
                p.image(
                    texture.id(),
                    icon,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
            } else if entry.directory {
                let folder = icon.shrink(3. * scale);
                p.rect_filled(
                    Rect::from_min_size(folder.min + vec2(0., 5.) * scale, vec2(18., 12.) * scale),
                    3.,
                    Color32::from_rgb(212, 149, 37),
                );
                p.rect_filled(
                    Rect::from_min_size(folder.min + vec2(0., 11.) * scale, vec2(42., 28.) * scale),
                    3.,
                    Color32::from_rgb(248, 193, 59),
                );
            } else {
                p.rect_filled(
                    icon.shrink2(vec2(6., 3.) * scale),
                    3.,
                    Color32::from_rgb(220, 231, 245),
                );
                let ext = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .chars()
                    .take(4)
                    .collect::<String>();
                p.text(
                    icon.center(),
                    egui::Align2::CENTER_CENTER,
                    ext.to_uppercase(),
                    FontId::proportional(11. * scale),
                    Color32::from_rgb(54, 98, 145),
                );
            }
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            let mut job = egui::text::LayoutJob::simple(
                name.into_owned(),
                FontId::proportional(13. * scale),
                Color32::BLACK,
                187. * scale,
            );
            job.wrap.max_rows = 2;
            job.wrap.break_anywhere = true;
            let galley = p.layout_job(job);
            let start = min + vec2(58. * scale, (cell.y - galley.size().y - 15. * scale) * 0.5);
            let line = start + vec2(0., galley.size().y);
            p.galley(start, galley, Color32::BLACK);
            p.text(
                line,
                egui::Align2::LEFT_TOP,
                &entry.size,
                FontId::proportional(12. * scale),
                Color32::from_gray(153),
            );
        }
    }
}

fn file_size(length: u64) -> String {
    let mut value = length as f64;
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    while value >= 1024. && unit + 1 < units.len() {
        value /= 1024.;
        unit += 1;
    }
    format!("{value:.2} {}", units[unit])
}

#[cfg(test)]
#[test]
fn file_grid_excludes_the_total_cell_from_file_commands() {
    let mut grid = Grid::default();
    assert_eq!(grid.layout(8, vec2(1500., 348.)), vec2(500., 116.));
    assert_eq!(grid.hit(pos2(0.25, 0.75), 8), Some(2));
    assert_eq!(grid.hit(pos2(0.75, 0.75), 8), None);
    assert_eq!(file_size(1536), "1.50 KB");
}

pub(super) fn menu(ui: &mut Ui, paths: &[PathBuf], index: Option<usize>) -> Result<(), String> {
    let hit = index.and_then(|i| paths.get(i));
    let click = |ui: &mut Ui, label: &str| {
        if ui.button(label).clicked() {
            ui.close();
            true
        } else {
            false
        }
    };
    let copy = |items: &[PathBuf]| {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.set().file_list(items))
            .map_err(|e| e.to_string())
    };
    let path_text = |path: &Path| {
        let text = path.to_string_lossy();
        if cfg!(windows) {
            text.replace('/', "\\")
        } else {
            text.into_owned()
        }
    };
    if let Some(path) = hit {
        if click(ui, tr!(open)) {
            crate::preferences::open(path).map_err(|e| e.to_string())?;
        }
        if paths.len() > 1 && click(ui, tr!(copy_this_file)) {
            copy(std::slice::from_ref(path))?;
        }
    }
    if click(
        ui,
        if paths.len() == 1 {
            tr!(copy_file)
        } else {
            tr!(copy_all_files)
        },
    ) {
        copy(paths)?;
    }
    if let Some(path) = hit {
        if paths.len() > 1 && click(ui, tr!(copy_this_path)) {
            ui.ctx().copy_text(path_text(path));
        }
    }
    if click(
        ui,
        if paths.len() == 1 {
            tr!(copy_file_path)
        } else {
            tr!(copy_all_paths)
        },
    ) {
        ui.ctx().copy_text(
            paths
                .iter()
                .map(|p| path_text(p))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    if click(ui, tr!(show_parent_folder)) {
        let path = hit.unwrap_or(&paths[0]);
        #[cfg(windows)]
        std::process::Command::new("explorer.exe")
            .arg("/select,")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(not(any(windows, target_os = "macos")))]
        crate::preferences::open(path.parent().unwrap_or(path)).map_err(|e| e.to_string())?;
    }
    ui.separator();
    Ok(())
}

#[cfg(windows)]
fn shell_icon(path: &Path) -> Option<egui::ColorImage> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Graphics::Gdi::*,
        UI::{
            Shell::{SHFILEINFOW, SHGFI_ICON},
            WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL},
        },
    };
    #[link(name = "shell32")]
    extern "system" {
        fn SHGetFileInfoW(
            path: *const u16,
            attrs: u32,
            info: *mut SHFILEINFOW,
            size: u32,
            flags: u32,
        ) -> usize;
    }
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHFILEINFOW::default();
    const SIZE: i32 = 48;
    unsafe {
        if SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON,
        ) == 0
        {
            return None;
        }
        let icon = info.hIcon;
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut bits = std::ptr::null_mut();
        let dib = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let bmp = CreateDIBSection(dc, &dib, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let mut out = None;
        if !bmp.is_null() && !dc.is_null() {
            let old = SelectObject(dc, bmp);
            if DrawIconEx(
                dc,
                0,
                0,
                icon,
                SIZE,
                SIZE,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            ) != 0
            {
                GdiFlush();
                let pixels =
                    std::slice::from_raw_parts_mut(bits.cast::<u8>(), (SIZE * SIZE * 4) as usize);
                for rgba in pixels.chunks_exact_mut(4) {
                    rgba.swap(0, 2);
                }
                if pixels.chunks_exact(4).any(|p| p[3] != 0) {
                    out = Some(egui::ColorImage::from_rgba_premultiplied(
                        [SIZE as usize; 2],
                        pixels,
                    ));
                }
            }
            SelectObject(dc, old);
        }
        DeleteObject(bmp);
        DeleteDC(dc);
        DestroyIcon(icon);
        out
    }
}
