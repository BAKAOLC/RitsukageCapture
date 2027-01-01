//! OCR result editing. Screen-space word boxes retain empty cells in a column
//! that would otherwise disappear when text is copied to a spreadsheet.
use super::*;
use ritsukage_document_output as doc;
use ritsukage_recognition_core::RecognitionItem;

pub(crate) fn table(items: Vec<RecognitionItem>) -> String {
    let mut words = items
        .into_iter()
        .map(|item| {
            let [x, y, w, h] = item.bounds;
            (item.text, Rect::from_min_size(pos2(x, y), vec2(w, h)))
        })
        .collect::<Vec<_>>();
    words.sort_by(|a, b| a.1.center().y.total_cmp(&b.1.center().y));
    let mut rows = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let first = words[start].1;
        let mut end = start + 1;
        while end < words.len()
            && words[end].1.center().y - first.center().y
                <= first.height().max(words[end].1.height()) * 0.55
        {
            end += 1;
        }
        let row = &mut words[start..end];
        row.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        let mut cells: Vec<(String, Rect)> = Vec::new();
        for (word, rect) in row {
            if let Some((last, area)) = cells.last_mut() {
                let gap = rect.left() - area.right();
                if gap < 0.8 * rect.height().max(area.height()) {
                    if gap > rect.height() * 0.22
                        || last.ends_with(|c: char| c.is_ascii_alphanumeric())
                    {
                        last.push(' ');
                    }
                    last.push_str(word);
                    *area = area.union(*rect);
                    continue;
                }
            }
            cells.push((std::mem::take(word), *rect));
        }
        rows.push(cells);
        start = end;
    }
    let Some(reference) = rows.iter().max_by_key(|r| r.len()) else {
        return String::new();
    };
    let ends = reference
        .windows(2)
        .map(|pair| (pair[0].1.right() + pair[1].1.left()) * 0.5)
        .collect::<Vec<_>>();
    let mut output = String::new();
    for row in rows {
        if !output.is_empty() {
            output.push('\n');
        }
        let mut column = 0;
        for (text, rect) in row {
            let next = ends.partition_point(|end| *end <= rect.center().x);
            if next == column && !output.ends_with(['\n', '\t']) && !output.is_empty() {
                output.push(' ');
            }
            while column < next {
                output.push('\t');
                column += 1;
            }
            output.push_str(&text);
        }
        while column < ends.len() {
            output.push('\t');
            column += 1;
        }
    }
    output
}

#[derive(Default)]
pub(crate) struct Format {
    ext: &'static str,
    raw: bool,
    fresh: bool,
    selected: Option<egui::text::CCursorRange>,
}

impl Format {
    pub fn new(operation: Action) -> Self {
        let ext = match operation {
            Action::Table => "xlsx",
            Action::Formula => "tex",
            _ => "txt",
        };
        Self {
            ext,
            fresh: true,
            ..Default::default()
        }
    }

    pub fn selected_or_all<'a>(&self, text: &'a str) -> &'a str {
        self.selected
            .map(|range| range.slice_str(text))
            .filter(|s| !s.is_empty())
            .unwrap_or(text)
    }

    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        let range = self.selected?.as_sorted_char_range();
        Some(range.start.0..range.end.0)
    }

    pub fn edit(&mut self, ui: &mut Ui, operation: Action, text: &mut String, height: f32) {
        if matches!(operation, Action::Table) {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.raw, false, tr!(table))
                    .on_hover_text(tr!(capture_table_edit_hint));
                ui.selectable_value(&mut self.raw, true, tr!(tab_separated_text));
            });
        }
        if matches!(operation, Action::Table) && !self.raw {
            self.selected = None;
            self.fresh = true;
            grid(ui, text, (height - 68.).max(55.));
        } else {
            let field = (height
                - if matches!(operation, Action::Table) {
                    68.
                } else if matches!(operation, Action::Formula) {
                    34.
                } else {
                    0.
                })
            .max(55.);
            egui::ScrollArea::vertical()
                .max_height(field)
                .min_scrolled_height(field)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let id = ui.make_persistent_id("recognition-text");
                    if self.fresh {
                        egui::TextEdit::store_state(ui.ctx(), id, Default::default());
                        self.fresh = false;
                    }
                    let editor = egui::TextEdit::multiline(text)
                        .id(id)
                        .desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .min_size(vec2(0., field - 8.))
                        .lock_focus(matches!(operation, Action::Table))
                        .show(ui);
                    if let Some(range) = editor.cursor_range {
                        self.selected = (!range.is_empty()).then_some(range);
                    }
                    if matches!(operation, Action::Formula) {
                        editor
                            .response
                            .response
                            .on_hover_text(tr!(capture_formula_review_hint));
                    }
                });
        }
        let formats: &[&'static str] = match operation {
            Action::Table => &["xlsx", "csv", "tsv", "html"],
            Action::Formula => &["tex", "txt", "asciimath", "mml", "typ"],
            _ => return,
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!(export_format));
            for &ext in formats {
                ui.selectable_value(&mut self.ext, ext, ext.to_uppercase());
            }
        });
    }

    pub fn save(&self, text: &str, dir: &std::path::Path) -> Result<Option<Outcome>, String> {
        let dialog = rfd::FileDialog::new()
            .set_title(tr!(export_results))
            .set_directory(dir)
            .set_file_name(tr!(recognition_filename, self.ext))
            .add_filter(self.ext.to_uppercase(), &[self.ext]);
        let Some(mut path) = dialog.save_file() else {
            return Ok(None);
        };
        let confirmed = path.extension().is_some();
        if !confirmed {
            path.set_extension(self.ext);
        }
        let bytes = self.encode(text).map_err(|e| e.to_string())?;
        let mut out =
            tempfile::NamedTempFile::new_in(path.parent().ok_or(tr!(invalid_export_location))?)
                .map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut out, &bytes).map_err(|e| e.to_string())?;
        if confirmed {
            out.persist(&path)
        } else {
            out.persist_noclobber(&path)
        }
        .map_err(|e| e.to_string())?;
        Ok(Some(Outcome::Saved(path)))
    }

    fn encode(&self, text: &str) -> Result<Vec<u8>, doc::DocumentError> {
        let value = match self.ext {
            "xlsx" => return doc::table_to_xlsx(text),
            "tsv" => doc::table_to_tsv(text)?,
            "csv" => doc::table_to_csv(text)?,
            "html" => doc::table_to_html(text)?,
            "tex" => doc::formula_to(text, doc::FormulaFormat::Latex)?,
            "mml" => doc::formula_to(text, doc::FormulaFormat::MathMl)?,
            "asciimath" => doc::formula_to(text, doc::FormulaFormat::AsciiMath)?,
            "typ" => doc::formula_to(text, doc::FormulaFormat::Typst)?,
            _ => text.to_owned(),
        };
        Ok(value.into_bytes())
    }
}

fn grid(ui: &mut Ui, text: &mut String, height: f32) {
    let rows = text.split('\n').collect::<Vec<_>>();
    let mut change = None;
    egui::ScrollArea::both()
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show_rows(ui, 28., rows.len(), |ui, range| {
            for r in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    ui.add_sized([36., 26.], egui::Label::new((r + 1).to_string()));
                    for (c, cell) in rows[r].split('\t').enumerate() {
                        let mut value = cell.to_owned();
                        let id = ui.make_persistent_id(("ocr-cell", r, c));
                        let response = ui
                            .add_sized([118., 26.], egui::TextEdit::singleline(&mut value).id(id));
                        if response.changed() {
                            change = Some((r, c, value));
                        }
                    }
                });
            }
        });
    if let Some((r, c, value)) = change {
        let mut cells = rows[r].split('\t').collect::<Vec<_>>();
        cells[c] = &value;
        let line = cells.join("\t");
        let mut rows = rows;
        rows[r] = &line;
        *text = rows.join("\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_keeps_missing_columns() {
        let item = |text: &str, x: f32, y: f32| RecognitionItem {
            text: text.into(),
            bounds: [x, y, 10., 10.],
            confidence: None,
        };
        let result = table(vec![
            item("x", 5., 1.),
            item("z", 100., 1.),
            item("y", 50., 0.),
            item("1", 5., 20.),
            item("3", 100., 21.),
        ]);
        assert_eq!(result, "x\ty\tz\n1\t\t3");
    }
}
